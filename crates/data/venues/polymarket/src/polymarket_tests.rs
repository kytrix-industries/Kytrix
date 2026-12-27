use std::{
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use bytes::{Bytes, BytesMut};
use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::UnixMillis,
};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::{MarketError, VenueLoadState},
    market::{OrderBookLevel, TradeSide},
    ports::{MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventRef, PredictionEventsQuery, PredictionEventsSort, PredictionLegRef,
        PredictionMarketRef, PredictionMarketStatus, PredictionOracleStatus,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange,
    },
    venue::{CapabilityId, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
    ws::{Utf8Bytes, WsMessage},
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::{
        DEFAULT_CLOB_HTTP_ORIGIN, DEFAULT_CLOB_WS_URL, DEFAULT_DATA_HTTP_ORIGIN,
        DEFAULT_GAMMA_HTTP_ORIGIN, PolymarketAdapter, PolymarketEndpoints, validate_predict_route,
    },
    categories::{all_categories, classify_tags, other_category, resolve_category_filter},
    clob::{
        ClobBookLevelDto, MAX_HISTORY_PAGES, MAX_TRADES_PAGES, decode_price_history_json,
        decode_trades_json, history_interval, parse_snapshot_levels, parse_trade_side,
    },
    gamma::{GammaTagDto, MAX_CHILD_EVENT_PAGES, decode_events_page_json},
    http_client::{
        ConditionIdCache, MAX_POLYMARKET_BODY_BYTES, WireId, WireNumber, WireTimestamp, build_url,
        extract_error_detail, f64_to_decimal, map_http_status, map_transport_error,
        normalize_condition_id, parse_iso_timestamp, polymarket_http_profile,
    },
    ws::{
        AssetRefTracker, WsStreamSink, attach_ws_session, decode_order_book_updates,
        decode_series_updates, decode_trade_updates, drive_ws_bridge, encode_subscribe,
        encode_unsubscribe, midpoint_probability,
    },
};

fn poly_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT)
}

fn event_ref(id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: poly_route(),
        event_id: SmolStr::new(id),
    }
}

fn leg_ref(event_id: &str, market_id: &str, leg_id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: PredictionMarketRef {
            event: event_ref(event_id),
            market_id: SmolStr::new(market_id),
        },
        leg_id: SmolStr::new(leg_id),
    }
}

fn make_ctx(reconnect: ReconnectPolicy) -> (VenueContext, Arc<TransportHub>) {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        reconnect,
    ));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let secrets = Arc::new(InMemorySecretStore::default());
    let ctx = VenueContext {
        runtime: rt,
        transport: Arc::clone(&transport),
        ws_pool,
        venues_config,
        secrets,
    };
    (ctx, transport)
}

async fn read_body_bytes(mut body: Incoming) -> Bytes {
    let mut out = BytesMut::new();
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
        }
    }
    out.freeze()
}

type HttpHandler = Arc<dyn Fn(String, Option<String>, Bytes) -> (StatusCode, String) + Send + Sync>;

async fn spawn_http_server(handler: HttpHandler) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let h = Arc::clone(&h);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().map(str::to_owned);
                                let body = read_body_bytes(req.into_body()).await;
                                let (status, resp_body) = h(path, query, body);
                                let resp =
                                    Response::builder().status(status).body(resp_body).unwrap();
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

async fn spawn_truncated_http_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let mut scratch = [0u8; 512];
                let _ = stream.read(&mut scratch).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"short\":1}")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

async fn spawn_oversized_header_http_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let mut scratch = [0u8; 512];
                let _ = stream.read(&mut scratch).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    MAX_POLYMARKET_BODY_BYTES + 1024
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

struct WsServerState {
    received_texts: Mutex<Vec<String>>,
    connections: AtomicU32,
    drop_after_script: u32,
    scripts_per_conn: Vec<Vec<String>>,
}

async fn spawn_ws_server(state: Arc<WsServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let st = Arc::clone(&state);
            let rt_inner = tokio::runtime::Handle::try_current().unwrap();
            rt_inner.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let st = Arc::clone(&st);
                            async move {
                                if req.method() == http::Method::HEAD
                                    || !req.headers().contains_key(http::header::SEC_WEBSOCKET_KEY)
                                {
                                    return Ok::<_, hyper::Error>(
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(String::new())
                                            .unwrap(),
                                    );
                                }
                                let conn_idx = st.connections.fetch_add(1, Ordering::SeqCst);
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                let rt_ws = tokio::runtime::Handle::try_current().unwrap();
                                rt_ws.spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let mut sent_script = false;
                                    while let Some(frame) = ws.next().await {
                                        match frame.opcode() {
                                            OpCode::Text => {
                                                let text = String::from_utf8_lossy(frame.payload())
                                                    .into_owned();
                                                st.received_texts.lock().push(text.clone());
                                                if text == "PING" {
                                                    let _ = ws
                                                        .send(Frame::text(Bytes::from_static(
                                                            b"PONG",
                                                        )))
                                                        .await;
                                                    continue;
                                                }
                                                if !sent_script
                                                    && let Some(script) =
                                                        st.scripts_per_conn.get(conn_idx as usize)
                                                {
                                                    sent_script = true;
                                                    for payload in script {
                                                        let _ = ws
                                                            .send(Frame::text(Bytes::from(
                                                                payload.clone(),
                                                            )))
                                                            .await;
                                                    }
                                                    if conn_idx < st.drop_after_script {
                                                        let _ = ws
                                                            .send(Frame::close(
                                                                yawc::close::CloseCode::Normal,
                                                                [],
                                                            ))
                                                            .await;
                                                        while let Some(next) = ws.next().await {
                                                            if next.opcode() == OpCode::Close {
                                                                break;
                                                            }
                                                        }
                                                        break;
                                                    }
                                                }
                                            }
                                            OpCode::Close => break,
                                            _ => {}
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp.map(|_| String::new()))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    addr
}

#[test]
fn endpoints_adapter_capabilities_and_categories() {
    let defaults = PolymarketEndpoints::default();
    assert_eq!(defaults.gamma_http.as_str(), DEFAULT_GAMMA_HTTP_ORIGIN);
    assert_eq!(defaults.clob_http.as_str(), DEFAULT_CLOB_HTTP_ORIGIN);
    assert_eq!(defaults.data_http.as_str(), DEFAULT_DATA_HTTP_ORIGIN);
    assert_eq!(defaults.clob_ws.as_str(), DEFAULT_CLOB_WS_URL);

    let adapter = PolymarketAdapter::default();
    assert_eq!(adapter.endpoints(), &defaults);
    assert_eq!(adapter.venue_id(), VenueId::Polymarket);
    assert!(adapter.market_feed().is_none());
    assert!(adapter.perp_stats().is_none());
    assert!(adapter.prediction_feed().is_some());
    assert!(adapter.hyperliquid_wallet().is_none());

    let hb = adapter.keepalive_spec();
    assert_eq!(hb.interval, Duration::from_secs(10));
    assert!(hb.send_while_active);
    assert_eq!(hb.payload, WsMessage::Text(Utf8Bytes::from_static("PING")));
    assert_eq!(
        hb.expect_response,
        Some(WsMessage::Text(Utf8Bytes::from_static("PONG")))
    );
    assert_eq!(hb.response_timeout, Some(Duration::from_secs(10)));

    let route = poly_route();
    assert!(validate_predict_route(&route).is_ok());
    assert!(matches!(
        validate_predict_route(&VenueRoute::new_static(
            VenueId::Binance,
            POLYMARKET_PREDICT
        )),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        validate_predict_route(&VenueRoute::new_static(VenueId::Polymarket, "spot")),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert_eq!(
        adapter.supported_timeframes(&route),
        Err(MarketError::unsupported_capability(
            route.clone(),
            CapabilityId::Candlesticks,
        ))
    );
    assert_eq!(
        adapter.supported_adjustments(&route),
        Err(MarketError::unsupported_capability(
            route.clone(),
            CapabilityId::Candlesticks,
        ))
    );
    assert_eq!(
        adapter.order_book_depth(&route),
        Err(MarketError::unsupported_capability(
            route,
            CapabilityId::OrderBook,
        ))
    );

    let cats = all_categories();
    assert_eq!(cats.len(), 8);
    assert_eq!(cats[0].key.as_str(), "politics");
    assert_eq!(cats[7].key.as_str(), "world");
    assert_eq!(other_category().key.as_str(), "other");

    assert!(resolve_category_filter(None).unwrap().is_none());
    assert!(resolve_category_filter(Some("  ")).unwrap().is_none());
    assert!(resolve_category_filter(Some("ALL")).unwrap().is_none());
    let crypto = resolve_category_filter(Some("Crypto")).unwrap().unwrap();
    assert_eq!(crypto.tag_id, "21");
    let econ = resolve_category_filter(Some("100328")).unwrap().unwrap();
    assert_eq!(econ.key, "economy");
    assert!(matches!(
        resolve_category_filter(Some("nonexistent")),
        Err(MarketError::InvalidRequest { .. })
    ));

    let tag_by_str_id: GammaTagDto = serde_json::from_str(r#"{"id":"2","slug":"x"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_str_id]).key.as_str(), "politics");
    let tag_by_int_id: GammaTagDto = serde_json::from_str(r#"{"id":1401}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_int_id]).key.as_str(), "tech");
    let tag_by_slug: GammaTagDto =
        serde_json::from_str(r#"{"id":"999999","slug":"Culture"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_by_slug]).key.as_str(), "culture");
    let tag_unknown: GammaTagDto = serde_json::from_str(r#"{"id":"999","slug":"misc"}"#).unwrap();
    assert_eq!(classify_tags(&[tag_unknown]).key.as_str(), "other");
    assert_eq!(classify_tags(&[]).key.as_str(), "other");
}

#[tokio::test]
async fn probe_target_resolves_valid_and_rejects_invalid_ws_url() {
    let (ctx, _transport) = make_ctx(ReconnectPolicy::default());
    let adapter = PolymarketAdapter::default();
    assert_eq!(
        adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: RouteKey::new_static("venue:polymarket"),
            url: Url::parse(DEFAULT_CLOB_WS_URL).unwrap(),
            label: SmolStr::new_static("Polymarket"),
            short_label: SmolStr::new_static("PM"),
        })
    );

    let custom_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static(DEFAULT_GAMMA_HTTP_ORIGIN),
        clob_http: SmolStr::new_static(DEFAULT_CLOB_HTTP_ORIGIN),
        data_http: SmolStr::new_static(DEFAULT_DATA_HTTP_ORIGIN),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:9002/ws/market"),
    });
    assert_eq!(
        custom_adapter.probe_target(&ctx).unwrap().url.as_str(),
        "ws://127.0.0.1:9002/ws/market"
    );

    let bad_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static(DEFAULT_GAMMA_HTTP_ORIGIN),
        clob_http: SmolStr::new_static(DEFAULT_CLOB_HTTP_ORIGIN),
        data_http: SmolStr::new_static(DEFAULT_DATA_HTTP_ORIGIN),
        clob_ws: SmolStr::new_static("://bad-ws-url"),
    });
    assert!(bad_adapter.probe_target(&ctx).is_none());
}

#[test]
fn wire_primitives_url_builder_and_error_mapping() {
    let wn_str: WireNumber = serde_json::from_str(r#""0.54""#).unwrap();
    assert_eq!(wn_str.to_decimal(), Some(Decimal::new(54, 2)));
    let wn_num: WireNumber = serde_json::from_str(r#"0.25"#).unwrap();
    assert_eq!(wn_num.to_decimal(), Some(Decimal::new(25, 2)));
    assert_eq!(f64_to_decimal(f64::NAN), None);
    assert_eq!(f64_to_decimal(f64::INFINITY), None);
    assert_eq!(f64_to_decimal(1e40), None);

    let wt_str: WireTimestamp = serde_json::from_str(r#""1713398400000""#).unwrap();
    assert_eq!(wt_str.to_unix_millis(), UnixMillis::new(1_713_398_400_000));
    let wt_int: WireTimestamp = serde_json::from_str(r#"1713398400000"#).unwrap();
    assert_eq!(wt_int.to_unix_millis(), UnixMillis::new(1_713_398_400_000));
    let wt_bad: WireTimestamp = serde_json::from_str(r#""not-a-ts""#).unwrap();
    assert_eq!(wt_bad.to_unix_millis(), None);
    let wt_neg: WireTimestamp = serde_json::from_str(r#"-1"#).unwrap();
    assert_eq!(wt_neg.to_unix_millis(), None);

    let wt_secs_int: WireTimestamp = serde_json::from_str("1713398400").unwrap();
    assert_eq!(
        wt_secs_int.to_trade_unix_millis(),
        UnixMillis::new(1_713_398_400_000)
    );
    let wt_secs_str: WireTimestamp = serde_json::from_str(r#""1713398400""#).unwrap();
    assert_eq!(
        wt_secs_str.to_trade_unix_millis(),
        UnixMillis::new(1_713_398_400_000)
    );
    assert_eq!(
        wt_str.to_trade_unix_millis(),
        UnixMillis::new(1_713_398_400_000)
    );
    assert_eq!(
        wt_int.to_trade_unix_millis(),
        UnixMillis::new(1_713_398_400_000)
    );
    let wt_iso: WireTimestamp = serde_json::from_str(r#""2026-12-31T00:00:00Z""#).unwrap();
    assert_eq!(
        wt_iso.to_trade_unix_millis(),
        parse_iso_timestamp("2026-12-31T00:00:00Z")
    );
    assert_eq!(wt_neg.to_trade_unix_millis(), None);
    assert_eq!(wt_bad.to_trade_unix_millis(), None);

    assert_eq!(parse_trade_side(Some("buy")), Some(TradeSide::Buy));
    assert_eq!(parse_trade_side(Some(" SELL ")), Some(TradeSide::Sell));
    assert_eq!(parse_trade_side(Some("hold")), None);
    assert_eq!(parse_trade_side(None), None);

    let wid_str: WireId = serde_json::from_str(r#""ev-1""#).unwrap();
    assert_eq!(wid_str.to_smol_str().as_str(), "ev-1");
    let wid_int: WireId = serde_json::from_str(r#"42"#).unwrap();
    assert_eq!(wid_int.to_smol_str().as_str(), "42");

    assert!(parse_iso_timestamp("2026-12-31T23:59:59Z").is_some());
    assert!(parse_iso_timestamp("2026-12-31").is_some());
    assert!(parse_iso_timestamp("").is_none());
    assert!(parse_iso_timestamp("not-a-date").is_none());
    assert!(parse_iso_timestamp("1960-01-01T00:00:00Z").is_none());

    let url = build_url(
        "https://gamma-api.polymarket.com/",
        &["events", "a/b"],
        &[("q", "btc 100k")],
    )
    .unwrap();
    assert_eq!(
        url.as_str(),
        "https://gamma-api.polymarket.com/events/a%2Fb?q=btc+100k"
    );
    assert!(matches!(
        build_url("://invalid", &["events"], &[]),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        build_url("data:text/plain,abc", &["events"], &[]),
        Err(MarketError::InvalidRequest { .. })
    ));

    let profile = polymarket_http_profile();
    assert_eq!(profile.max_body_bytes, MAX_POLYMARKET_BODY_BYTES);
    assert!(profile.max_body_bytes >= 32 * 1024 * 1024);

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Closed),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("t"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    match map_transport_error(TransportError::ResponseBodyTooLarge {
        limit: 8_388_608,
        actual: Some(11_560_000),
    }) {
        MarketError::Protocol { reason } => {
            assert!(reason.contains("11560000"));
            assert!(reason.contains("8388608"));
        }
        other => panic!("expected Protocol for ResponseBodyTooLarge, got {other:?}"),
    }
    match map_transport_error(TransportError::ResponseBodyTooLarge {
        limit: 8_388_608,
        actual: None,
    }) {
        MarketError::Protocol { reason } => {
            assert!(reason.contains("8388608"));
        }
        other => panic!("expected Protocol for ResponseBodyTooLarge without actual, got {other:?}"),
    }
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("eof"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));

    assert_eq!(
        map_http_status(StatusCode::TOO_MANY_REQUESTS, false),
        MarketError::RateLimited
    );
    assert_eq!(
        map_http_status(StatusCode::NOT_FOUND, true),
        MarketError::NoOrderBook
    );
    assert!(matches!(
        map_http_status(StatusCode::NOT_FOUND, false),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        map_http_status(StatusCode::GONE, false),
        MarketError::Protocol { .. }
    ));
    assert_eq!(
        map_http_status(StatusCode::REQUEST_TIMEOUT, false),
        MarketError::Timeout
    );
    assert_eq!(
        map_http_status(StatusCode::GATEWAY_TIMEOUT, false),
        MarketError::Timeout
    );
    assert!(matches!(
        map_http_status(StatusCode::INTERNAL_SERVER_ERROR, false),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    assert!(matches!(
        map_http_status(StatusCode::BAD_REQUEST, false),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        map_http_status(StatusCode::FOUND, false),
        MarketError::Protocol { .. }
    ));

    assert_eq!(extract_error_detail(b""), None);
    assert_eq!(extract_error_detail(b"   "), None);
    assert_eq!(extract_error_detail(&[0xff, 0xfe]), None);
    assert_eq!(
        extract_error_detail(br#"{"error":"  CLOB price history has been retired  "}"#),
        Some(SmolStr::new_static("CLOB price history has been retired"))
    );
    assert_eq!(
        extract_error_detail(br#"{"error":"   "}"#),
        Some(SmolStr::new_static(r#"{"error":"   "}"#))
    );
    assert_eq!(
        extract_error_detail(b"plain text error"),
        Some(SmolStr::new_static("plain text error"))
    );
    let long_utf8 = format!("{}{}", "a".repeat(239), "€€€");
    let truncated_detail = extract_error_detail(long_utf8.as_bytes()).unwrap();
    assert_eq!(truncated_detail.len(), 239);

    let valid_64 = "0x01471AAE5379796E82E11F351B5BD8C2DE000000000000000000000000000000";
    let valid_62 = "0X01471aae5379796e82e11f351b5bd8c2de0000000000000000000000000000";
    assert_eq!(
        normalize_condition_id(valid_64).as_deref(),
        Some("0x01471aae5379796e82e11f351b5bd8c2de000000000000000000000000000000")
    );
    assert_eq!(
        normalize_condition_id(valid_62).as_deref(),
        Some("0x01471aae5379796e82e11f351b5bd8c2de0000000000000000000000000000")
    );
    assert_eq!(normalize_condition_id("0xdeadbeef"), None);
    assert_eq!(normalize_condition_id("not-hex"), None);
    assert_eq!(
        normalize_condition_id(
            "0xzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        ),
        None
    );

    let cache = ConditionIdCache::with_capacity(2);
    let cid_a = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let cid_b = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    cache.insert("  ", cid_a);
    cache.insert("t1", "invalid-cid");
    cache.insert_many(["t1"], "invalid-cid");
    assert_eq!(cache.get("t1"), None);
    cache.insert("t1", cid_a);
    cache.insert("t1", cid_a);
    cache.insert("t1", cid_b);
    assert_eq!(cache.get("t1").as_deref(), Some(cid_b));
    cache.insert_many(["t2", "t3"], cid_a);
    assert_eq!(cache.get("t1"), None);
    assert_eq!(cache.get("t2").as_deref(), Some(cid_a));
    assert_eq!(cache.get("t3").as_deref(), Some(cid_a));
    cache.clear();
    assert_eq!(cache.get("t2"), None);

    assert_eq!(history_interval(PredictionRange::Hour1), "1h");
    assert_eq!(history_interval(PredictionRange::Hour6), "6h");
    assert_eq!(history_interval(PredictionRange::Day1), "1d");
    assert_eq!(history_interval(PredictionRange::Week1), "1w");
    assert_eq!(history_interval(PredictionRange::Month1), "1m");
    assert_eq!(history_interval(PredictionRange::All), "max");
}

#[test]
fn ws_decoders_and_ref_tracker_cover_all_event_variants() {
    let sub = encode_subscribe(&[SmolStr::new_static("t1"), SmolStr::new_static("t2")]);
    assert_eq!(
        sub,
        WsMessage::Text(Utf8Bytes::from_static(
            r#"{"assets_ids":["t1","t2"],"type":"market","operation":"subscribe","custom_feature_enabled":true}"#
        ))
    );
    let unsub = encode_unsubscribe(&[SmolStr::new_static("t1")]);
    assert_eq!(
        unsub,
        WsMessage::Text(Utf8Bytes::from_static(
            r#"{"assets_ids":["t1"],"operation":"unsubscribe"}"#
        ))
    );

    assert!(decode_order_book_updates("PONG", "tok1").is_empty());
    assert!(decode_order_book_updates("   ", "tok1").is_empty());
    assert!(decode_order_book_updates("{invalid", "tok1").is_empty());
    assert!(decode_order_book_updates("[invalid", "tok1").is_empty());
    assert!(decode_order_book_updates(r#"{"event_type":"book"}"#, "tok1").is_empty());

    assert_eq!(
        midpoint_probability(Some(Decimal::new(40, 2)), Some(Decimal::new(60, 2))),
        Some(Decimal::new(50, 2))
    );
    assert_eq!(
        midpoint_probability(Some(Decimal::new(40, 2)), None),
        Some(Decimal::new(40, 2))
    );
    assert_eq!(
        midpoint_probability(None, Some(Decimal::new(60, 2))),
        Some(Decimal::new(60, 2))
    );
    assert_eq!(midpoint_probability(None, None), None);

    let tracker = AssetRefTracker::default();
    let a = SmolStr::new_static("a");
    let b = SmolStr::new_static("b");
    let c = SmolStr::new_static("c");
    let epoch_1 = tracker.acquire(&[a.clone(), b.clone()]);
    let epoch_2 = tracker.acquire(std::slice::from_ref(&a));
    assert_eq!(epoch_1, epoch_2);
    assert!(
        tracker
            .release(epoch_1, std::slice::from_ref(&a))
            .is_empty()
    );
    assert_eq!(
        tracker.release(epoch_1, &[a.clone(), b.clone(), c]),
        vec![a.clone(), b]
    );
    let epoch_3 = tracker.acquire(std::slice::from_ref(&a));
    tracker.clear();
    assert!(
        tracker
            .release(epoch_3, std::slice::from_ref(&a))
            .is_empty()
    );
    let epoch_4 = tracker.acquire(std::slice::from_ref(&a));
    assert_ne!(epoch_4, epoch_3);
    assert_eq!(tracker.release(epoch_4, std::slice::from_ref(&a)), vec![a]);

    let book_batch = r#"[
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398400000","bids":[{"price":"0.45","size":"10"},{"price":"0.49","size":"20"},{"price":"0.41","size":"0"},{"price":"-0.1","size":"5"}],"asks":[{"price":"0.55","size":"15"},{"price":"0.51","size":"25"}],"last_trade_price":"0.50"},
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398400500","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"other","timestamp":"1713398400000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok1","bids":[],"asks":[]},
        {"event_type":"price_change","timestamp":"1713398401000","price_changes":[
            {"asset_id":"other","price":"0.5","size":"1","side":"BUY"},
            {"asset_id":"tok1","price":"bad","size":"1","side":"BUY"},
            {"asset_id":"tok1","price":"0.5","size":"-2","side":"BUY"},
            {"asset_id":"tok1","price":"0.5","size":"1","side":"UNKNOWN"},
            {"asset_id":"tok1","price":"0.48","size":"0","side":"BUY"},
            {"asset_id":"tok1","price":"0.52","size":"30","side":"SELL"}
        ]},
        {"event_type":"price_change","timestamp":"1713398401500","price_changes":[{"asset_id":"other","price":"0.5","size":"1","side":"BUY"}]},
        {"event_type":"tick_size_change","asset_id":"other","timestamp":"1713398402000","new_tick_size":"0.001"},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398402000","new_tick_size":"0"},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398402000","new_tick_size":"0.001"},
        {"event_type":"last_trade_price","asset_id":"other","timestamp":"1713398403000","price":"0.53"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398403000","price":"-0.1"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398403000","price":"0.53"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398404000","best_bid":"0.49","best_ask":"0.51"}
    ]"#;
    let book_updates = decode_order_book_updates(book_batch, "tok1");
    assert_eq!(book_updates.len(), 6);
    assert_eq!(
        book_updates[0],
        PredictionOrderBookUpdate::Replace {
            bids: vec![
                OrderBookLevel {
                    price: Decimal::new(49, 2),
                    quantity: Decimal::new(20, 0),
                },
                OrderBookLevel {
                    price: Decimal::new(45, 2),
                    quantity: Decimal::new(10, 0),
                },
            ],
            asks: vec![
                OrderBookLevel {
                    price: Decimal::new(51, 2),
                    quantity: Decimal::new(25, 0),
                },
                OrderBookLevel {
                    price: Decimal::new(55, 2),
                    quantity: Decimal::new(15, 0),
                },
            ],
            timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[1],
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(50, 2),
            timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[2],
        PredictionOrderBookUpdate::Replace {
            bids: Vec::new(),
            asks: Vec::new(),
            timestamp: UnixMillis::new(1_713_398_400_500).unwrap(),
        }
    );
    assert_eq!(
        book_updates[3],
        PredictionOrderBookUpdate::Levels {
            bids: vec![OrderBookLevel {
                price: Decimal::new(48, 2),
                quantity: Decimal::ZERO,
            }],
            asks: vec![OrderBookLevel {
                price: Decimal::new(52, 2),
                quantity: Decimal::new(30, 0),
            }],
            timestamp: UnixMillis::new(1_713_398_401_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[4],
        PredictionOrderBookUpdate::TickSize {
            tick_size: Decimal::new(1, 3),
            timestamp: UnixMillis::new(1_713_398_402_000).unwrap(),
        }
    );
    assert_eq!(
        book_updates[5],
        PredictionOrderBookUpdate::LastTrade {
            price: Decimal::new(53, 2),
            timestamp: UnixMillis::new(1_713_398_403_000).unwrap(),
        }
    );

    let legs = vec![leg_ref("e1", "m1", "tok1"), leg_ref("e1", "m1", "tok2")];
    let mut leg_index = AHashMap::with_capacity(2);
    leg_index.insert(SmolStr::new_static("tok1"), 0);
    leg_index.insert(SmolStr::new_static("tok2"), 1);

    assert!(decode_series_updates("PONG", &legs, &leg_index).is_empty());

    let series_batch = r#"[
        {"event_type":"best_bid_ask","asset_id":"tok1","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"best_bid_ask","asset_id":"unknown","timestamp":"1713398400000","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398400000"},
        {"event_type":"best_bid_ask","asset_id":"tok1","timestamp":"1713398400000","best_bid":"0.40","best_ask":"0.60"},
        {"event_type":"price_change","timestamp":"1713398401000","price_changes":[
            {"asset_id":"unknown","best_bid":"0.30","best_ask":"0.50"},
            {"asset_id":"tok2"},
            {"asset_id":"tok2","best_bid":"0.20","best_ask":"0.40"}
        ]},
        {"event_type":"last_trade_price","asset_id":"unknown","timestamp":"1713398402000","price":"0.55"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398402000","price":"bad"},
        {"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398402000","price":"0.55"},
        {"event_type":"book","asset_id":"unknown","timestamp":"1713398403000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok2","timestamp":"1713398403000","bids":[],"asks":[]},
        {"event_type":"book","asset_id":"tok2","timestamp":"1713398403000","bids":[],"asks":[],"last_trade_price":"0.35"},
        {"event_type":"book","asset_id":"tok1","timestamp":"1713398404000","bids":[{"price":"0.56","size":"10"}],"asks":[{"price":"0.60","size":"10"}]},
        {"event_type":"tick_size_change","asset_id":"tok1","timestamp":"1713398405000","new_tick_size":"0.01"}
    ]"#;
    let series = decode_series_updates(series_batch, &legs, &leg_index);
    assert_eq!(series.len(), 2);
    assert_eq!(series[0].leg, legs[0]);
    assert_eq!(
        series[0].points,
        vec![
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_400_000).unwrap(),
                probability: Decimal::new(50, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_402_000).unwrap(),
                probability: Decimal::new(55, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_404_000).unwrap(),
                probability: Decimal::new(58, 2),
            },
        ]
    );
    assert_eq!(series[1].leg, legs[1]);
    assert_eq!(
        series[1].points,
        vec![
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_401_000).unwrap(),
                probability: Decimal::new(30, 2),
            },
            PredictionPricePoint {
                timestamp: UnixMillis::new(1_713_398_403_000).unwrap(),
                probability: Decimal::new(35, 2),
            },
        ]
    );
}

#[tokio::test]
async fn ws_bridge_direct_lifecycle_and_edge_cases() {
    let rt = tokio::runtime::Handle::try_current().unwrap();

    let leg = leg_ref("e1", "m1", "tok1");
    let mut leg_index = AHashMap::with_capacity(1);
    leg_index.insert(SmolStr::new_static("tok1"), 0);

    let (raw_tx, raw_rx) = data_stream_channel(8);
    let (out_tx, mut out_rx) = data_stream_channel(8);
    let handle = rt.spawn(drive_ws_bridge(
        raw_rx,
        WsStreamSink::Series {
            legs: vec![leg.clone()],
            leg_index: leg_index.clone(),
            producer: out_tx,
        },
        None,
    ));

    raw_tx.set_state(StreamState::Live);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static("PONG")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398400000","price":"0.55"}"#,
    )));
    assert!(matches!(out_rx.recv().await, Some(StreamEvent::Item(v)) if v.len() == 1));

    raw_tx.mark_gap();
    assert_eq!(out_rx.recv().await, Some(StreamEvent::GapDetected));

    raw_tx.close(StreamCloseReason::Protocol);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Protocol
        )))
    );
    handle.await.unwrap();

    let (raw_tx2, raw_rx2) = data_stream_channel(8);
    let (out_tx2, mut out_rx2) = data_stream_channel(8);
    let handle2 = rt.spawn(drive_ws_bridge(
        raw_rx2,
        WsStreamSink::OrderBook {
            target_asset: SmolStr::new_static("tok1"),
            producer: out_tx2,
        },
        None,
    ));
    raw_tx2.set_state(StreamState::Live);
    assert_eq!(
        out_rx2.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );
    let _ = raw_tx2.try_push(WsMessage::Text(Utf8Bytes::from_static("PONG")));
    let _ = raw_tx2.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok1","timestamp":"1713398400000","price":"0.55"}"#,
    )));
    assert!(matches!(out_rx2.recv().await, Some(StreamEvent::Item(v)) if v.len() == 1));
    raw_tx2.mark_gap();
    assert_eq!(out_rx2.recv().await, Some(StreamEvent::GapDetected));
    drop(raw_tx2);
    assert_eq!(
        out_rx2.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Disconnected
        )))
    );
    handle2.await.unwrap();

    let (raw_tx3, raw_rx3) = data_stream_channel(8);
    let (out_tx3, out_rx3) = data_stream_channel(8);
    let handle3 = rt.spawn(drive_ws_bridge(
        raw_rx3,
        WsStreamSink::Series {
            legs: vec![leg],
            leg_index,
            producer: out_tx3,
        },
        None,
    ));
    out_rx3.cancel();
    handle3.await.unwrap();
    drop(raw_tx3);
}

#[tokio::test]
async fn load_catalog_and_gamma_events_search_and_detail_loopback() {
    let seen_requests = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let seen_clone = Arc::clone(&seen_requests);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        seen_clone.lock().push((path.clone(), query.clone()));
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/events/keyset" if q.contains("parent_event_id=ev-parent") => {
                if q.contains("after_cursor=child-p2") {
                    (
                        StatusCode::OK,
                        r#"{"events":[{"id":"child-2","title":"Child Event 2","markets":[{"id":"m-child-2","question":"Q child 2","version":"v2","positionIds":["pos-c2-a","pos-c2-b"],"outcomes":["Alpha",""]}]}],"next_cursor":"child-p2"}"#.to_owned(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        r#"{"events":[{"id":"child-1","slug":"child-slug-1","markets":[
                            {"id":"m-v1","question":"Duplicate","version":"v1","clobTokenIds":"[\"dup\"]","outcomes":"[\"Yes\"]"},
                            {"id":"m-child-1","groupItemTitle":"Child Opt 1","version":"v1","clobTokenIds":["tok-c1-yes","tok-c1-no"],"outcomes":["Yes","No"],"active":true,"closed":false}
                        ]}],"next_cursor":"child-p2"}"#.to_owned(),
                    )
                }
            }
            "/events/keyset" if q.contains("parent_event_id=ev-child-err") => {
                (StatusCode::INTERNAL_SERVER_ERROR, String::new())
            }
            "/events/keyset" if q.contains("parent_event_id=ev-child-bad-tokens") => (
                StatusCode::OK,
                r#"{"events":[{"id":"child-bad","title":"Child Bad","markets":[{"id":"m-cb","version":"v1","clobTokenIds":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("parent_event_id=ev-no-children") => (
                StatusCode::OK,
                r#"{"events":[],"next_cursor":"unused-on-empty"}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=err429") => {
                (StatusCode::TOO_MANY_REQUESTS, String::new())
            }
            "/events/keyset" if q.contains("after_cursor=badjson") => {
                (StatusCode::OK, "{not-json".to_owned())
            }
            "/events/keyset" if q.contains("after_cursor=badoutcomes") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-bad","title":"Bad","markets":[{"id":"m1","outcomes":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=badprices") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-bad","title":"Bad","markets":[{"id":"m1","outcomes":"[\"Yes\"]","outcomePrices":"[broken"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=multibadoutcomes") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-mb","title":"MultiBad","markets":[{"id":"m1","outcomes":"[broken"},{"id":"m2","outcomes":"[\"Yes\"]"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=multibadprices") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-mbp","title":"MultiBadP","markets":[{"id":"m1","outcomes":"[\"Yes\"]","outcomePrices":"[broken"},{"id":"m2","outcomes":"[\"Yes\"]"}]}]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=allclosed") => (
                StatusCode::OK,
                r#"{"events":[
                    {"id":"","title":"Blank Id"},
                    {"id":"e-closed","markets":[
                        {"id":"m1","question":"Q1","closed":true,"active":true,"outcomes":["Alpha","Beta"],"outcomePrices":[0.3,0.7]},
                        {"id":"m2","closed":true,"active":false,"outcomes":"","outcomePrices":""},
                        {"id":"m3","question":"NoPrices","closed":true,"active":false,"outcomes":["Yes"]}
                    ]},
                    {"id":"e-v3-only","slug":"v3-only","markets":[{"id":"m3","version":"v3"}]}
                ],"next_cursor":"   "}"#.to_owned(),
            ),
            "/events/keyset" => (
                StatusCode::OK,
                r#"{"events":[
                    {"id":"ev-1","title":"BTC > 100k","volume":"12345.67","liquidity":5000.5,"endDate":"2026-12-31T00:00:00Z","tags":[{"id":"21","slug":"crypto"}],"markets":[
                        {"id":"m-1","question":"BTC > 100k?","version":null,"outcomes":"[\"Yes\",\"No\"]","outcomePrices":"[\"0.62\",\"0.38\"]","clobTokenIds":"[\"t-yes\",\"t-no\"]"}
                    ]},
                    {"id":"ev-2","slug":"election-2028","volume24hr":987.5,"endDate":"2028-11-05","tags":[{"id":"999","slug":"politics"}],"markets":[
                        {"id":"m-a","groupItemTitle":"Candidate A","version":"v1","active":true,"closed":false,"outcomes":["Yes","No"],"outcomePrices":["0.35","0.65"]},
                        {"id":"m-b","groupItemTitle":"Candidate B","version":"v2","active":true,"closed":false,"outcomes":["Yes","No"],"outcomePrices":["0.55","0.45"]},
                        {"id":"m-c","groupItemTitle":"Closed C","version":"v1","active":true,"closed":true,"outcomes":["Yes","No"],"outcomePrices":["0.99","0.01"]},
                        {"id":"m-d","groupItemTitle":"Skip V3","version":"v3","active":true,"closed":false}
                    ]}
                ],"next_cursor":"cursor-2"}"#.to_owned(),
            ),
            "/public-search" if q.contains("q=searcherr") => {
                (StatusCode::INTERNAL_SERVER_ERROR, String::new())
            }
            "/public-search" if q.contains("page=2") => (
                StatusCode::OK,
                r#"{"events":[{"id":"ev-s2","title":"Search Page 2","tags":[],"markets":[]}],"pagination":{"hasMore":false}}"#.to_owned(),
            ),
            "/public-search" => (
                StatusCode::OK,
                r#"{"events":[{"id":"ev-s1","title":"Search Match","tags":[{"id":"120"}],"markets":[{"id":"ms1","outcomes":["Yes","No"],"outcomePrices":["0.7","0.3"]}]}],"pagination":{"hasMore":true}}"#.to_owned(),
            ),
            "/events/ev-parent" => (
                StatusCode::OK,
                r#"{"id":"ev-parent","title":"Parent Event","markets":[
                    {"id":"m-v1","groupItemTitle":"V1 Market","version":"v1","clobTokenIds":"[\"tok-yes\",\"tok-no\",\" \"]","outcomes":"[\"Yes\",\"No\"]","active":true,"closed":false},
                    {"id":"m-v2","question":"V2 Market","version":"v2","positionIds":"[\"pos-1\",\"pos-2\"]","outcomes":"[\"Team A\",\"Team B\"]","active":false,"closed":false},
                    {"id":"m-v3","question":"Unsupported","version":"v3","clobTokenIds":"[\"x\"]"},
                    {"id":"m-notok","question":"No tokens","version":""},
                    {"id":"m-blanktok","question":"Blank tokens","version":null,"clobTokenIds":["  "]},
                    {"id":"","question":"Blank id","version":"v1","clobTokenIds":["t"]}
                ]}"#.to_owned(),
            ),
            "/events/ev-child-err" | "/events/ev-child-bad-tokens" | "/events/ev-no-children" => (
                StatusCode::OK,
                r#"{"id":"ev-no-children","markets":[]}"#.to_owned(),
            ),
            "/events/ev-bad-tokens" => (
                StatusCode::OK,
                r#"{"id":"ev-bad-tokens","title":"Bad","markets":[{"id":"m1","version":"v1","clobTokenIds":"[broken"}]}"#.to_owned(),
            ),
            "/events/ev-bad-outcomes" => (
                StatusCode::OK,
                r#"{"id":"ev-bad-outcomes","title":"BadO","markets":[{"id":"m1","version":"v1","clobTokenIds":["tok1"],"outcomes":"[broken"}]}"#.to_owned(),
            ),
            "/events/ev-missing" => (StatusCode::NOT_FOUND, String::new()),
            _ => (StatusCode::BAD_REQUEST, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, transport) = make_ctx(ReconnectPolicy::default());

    let cancel = CancellationToken::new();
    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(catalog.scopes.len(), 1);
    assert_eq!(catalog.scopes[0].route, poly_route());
    assert!(!catalog.scopes[0].has_catalog);
    assert!(catalog.listings.is_empty());

    cancel.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &cancel).await.unwrap_err(),
        MarketError::Cancelled
    );

    let page1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: Some(SmolStr::new_static("crypto")),
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("c0")),
                page_size: 0,
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.categories.len(), 8);
    assert_eq!(page1.next_cursor, Some(SmolStr::new_static("cursor-2")));
    assert_eq!(page1.events.len(), 2);
    assert_eq!(page1.events[0].title.as_str(), "BTC > 100k");
    assert_eq!(page1.events[0].category.key.as_str(), "crypto");
    assert_eq!(page1.events[0].volume, Some(Decimal::new(1234567, 2)));
    assert_eq!(page1.events[0].liquidity, Some(Decimal::new(50005, 1)));
    assert!(page1.events[0].end_time.is_some());
    assert_eq!(page1.events[0].options.len(), 2);
    assert_eq!(
        page1.events[0].options[0].probability,
        Some(Decimal::new(62, 2))
    );

    assert_eq!(page1.events[1].title.as_str(), "election-2028");
    assert_eq!(page1.events[1].category.key.as_str(), "politics");
    assert_eq!(page1.events[1].volume, Some(Decimal::new(9875, 1)));
    assert_eq!(page1.events[1].options.len(), 2);
    assert_eq!(page1.events[1].options[0].label.as_str(), "Candidate B");
    assert_eq!(page1.events[1].options[1].label.as_str(), "Candidate A");

    let page_closed = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("allclosed")),
                page_size: 500,
            },
        )
        .await
        .unwrap();
    assert_eq!(page_closed.next_cursor, None);
    assert_eq!(page_closed.events.len(), 2);
    assert_eq!(page_closed.events[0].title.as_str(), "e-closed");
    assert_eq!(page_closed.events[0].options.len(), 3);
    assert_eq!(page_closed.events[0].options[0].label.as_str(), "Q1");
    assert_eq!(page_closed.events[0].options[1].label.as_str(), "m2");
    assert_eq!(page_closed.events[0].options[2].label.as_str(), "NoPrices");
    assert!(page_closed.events[1].options.is_empty());

    let search1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: Some(SmolStr::new_static("finance")),
                search: Some(SmolStr::new_static("bitcoin")),
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 25,
            },
        )
        .await
        .unwrap();
    assert_eq!(search1.events.len(), 1);
    assert_eq!(search1.next_cursor, Some(SmolStr::new_static("2")));

    let search2 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: Some(SmolStr::new_static("bitcoin")),
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("2")),
                page_size: 25,
            },
        )
        .await
        .unwrap();
    assert_eq!(search2.events.len(), 1);
    assert_eq!(search2.next_cursor, None);

    let detail = adapter
        .prediction_event(&ctx, event_ref("ev-parent"))
        .await
        .unwrap();
    assert_eq!(detail.title.as_str(), "Parent Event");
    assert_eq!(detail.markets.len(), 4);
    assert!(detail.markets[0].headline);
    assert!(detail.markets[0].is_open());
    assert_eq!(detail.markets[0].legs.len(), 2);
    assert_eq!(
        detail.markets[0]
            .default_leg
            .as_ref()
            .unwrap()
            .leg_id
            .as_str(),
        "tok-yes"
    );
    assert!(detail.markets[1].headline);
    assert!(!detail.markets[1].is_open());
    assert_eq!(
        detail.markets[1]
            .default_leg
            .as_ref()
            .unwrap()
            .leg_id
            .as_str(),
        "pos-1"
    );
    assert!(!detail.markets[2].headline);
    assert_eq!(detail.markets[2].group_key.as_str(), "child-1");
    assert_eq!(detail.markets[2].group_label.as_str(), "child-slug-1");
    assert!(!detail.markets[3].headline);
    assert_eq!(detail.markets[3].legs[1].label.as_str(), "Outcome 2");

    let empty_detail = adapter
        .prediction_event(&ctx, event_ref("ev-no-children"))
        .await
        .unwrap();
    assert!(empty_detail.markets.is_empty());

    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Binance,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: Some(SmolStr::new_static("bad-cat")),
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("btc")),
                    sort: PredictionEventsSort::Volume24h,
                    cursor: Some(SmolStr::new_static("0")),
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert_eq!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: Some(SmolStr::new_static("err429")),
                    page_size: 10,
                }
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    for bad_cursor in [
        "badjson",
        "badoutcomes",
        "badprices",
        "multibadoutcomes",
        "multibadprices",
    ] {
        assert!(matches!(
            adapter
                .prediction_events(
                    &ctx,
                    PredictionEventsQuery {
                        venue: VenueId::Polymarket,
                        category: None,
                        search: None,
                        sort: PredictionEventsSort::Volume24h,
                        cursor: Some(SmolStr::new(bad_cursor)),
                        page_size: 10,
                    }
                )
                .await,
            Err(MarketError::Protocol { .. })
        ));
    }
    assert!(matches!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("searcherr")),
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    assert!(matches!(
        adapter
            .prediction_event(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Okx, "spot"),
                    event_id: SmolStr::new_static("ev-parent"),
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter.prediction_event(&ctx, event_ref("   ")).await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("ev-missing"))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    for bad_ev in ["ev-bad-tokens", "ev-bad-outcomes", "ev-child-bad-tokens"] {
        assert!(matches!(
            adapter.prediction_event(&ctx, event_ref(bad_ev)).await,
            Err(MarketError::Protocol { .. })
        ));
    }
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("ev-child-err"))
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    let bad_url_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static("://bad"),
        clob_http: SmolStr::new_static("://bad"),
        data_http: SmolStr::new_static("://bad"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        bad_url_adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_url_adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: Some(SmolStr::new_static("btc")),
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                }
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_url_adapter
            .prediction_event(&ctx, event_ref("ev-1"))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let trunc_addr = spawn_truncated_http_server().await;
    let trunc_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{trunc_addr}"),
        clob_http: format_smolstr!("http://{trunc_addr}"),
        data_http: format_smolstr!("http://{trunc_addr}"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        trunc_adapter
            .prediction_event(&ctx, event_ref("ev-1"))
            .await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    let oversized_addr = spawn_oversized_header_http_server().await;
    let oversized_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{oversized_addr}"),
        clob_http: format_smolstr!("http://{oversized_addr}"),
        data_http: format_smolstr!("http://{oversized_addr}"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    match oversized_adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 12,
            },
        )
        .await
    {
        Err(MarketError::Protocol { reason }) => {
            assert!(reason.contains("GET /events/keyset"));
            assert!(reason.contains("too large"));
        }
        other => panic!("expected Protocol on oversized body, got {other:?}"),
    }

    let large_body_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => {
            let pad = " ".repeat(9 * 1024 * 1024);
            (
                StatusCode::OK,
                format!(
                    r#"{{"events":[{{"id":"ev-big","title":"Big Sports Page","markets":[]}}],"next_cursor":null}}{pad}"#
                ),
            )
        }
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let large_addr = spawn_http_server(large_body_handler).await;
    let large_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{large_addr}"),
        clob_http: format_smolstr!("http://{large_addr}"),
        data_http: format_smolstr!("http://{large_addr}"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let large_page = large_adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 12,
            },
        )
        .await
        .unwrap();
    assert_eq!(large_page.events.len(), 1);
    assert_eq!(large_page.events[0].title.as_str(), "Big Sports Page");

    transport.lifecycle().cancel();
    assert_eq!(
        adapter
            .prediction_event(&ctx, event_ref("ev-parent"))
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    let reqs = seen_requests.lock();
    assert!(
        reqs.iter()
            .any(|(p, q)| p == "/events/keyset" && q.as_deref().unwrap_or("").contains("limit=20"))
    );
    assert!(
        reqs.iter()
            .any(|(p, q)| p == "/events/keyset" && q.as_deref().unwrap_or("").contains("limit=100"))
    );
    assert!(
        reqs.iter().any(|(p, q)| p == "/public-search"
            && q.as_deref().unwrap_or("").contains("events_tag=finance"))
    );
}

#[tokio::test]
async fn data_api_v2_price_history_and_clob_order_book_loopback() {
    let seen_history: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_history);
    let paged_hits = Arc::new(AtomicU32::new(0));
    let paged_srv = Arc::clone(&paged_hits);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/v2/prices-history" => {
                seen_clone.lock().push((path.clone(), query.clone()));
                let params: AHashMap<String, String> = url::form_urlencoded::parse(q.as_bytes())
                    .into_owned()
                    .collect();
                let token = params.get("token_id").map(String::as_str).unwrap_or("");
                let cursor = params.get("cursor").map(String::as_str);
                match token {
                    "err-tok" => (StatusCode::TOO_MANY_REQUESTS, String::new()),
                    "gone-tok" => (
                        StatusCode::GONE,
                        r#"{"error":"endpoint retired"}"#.to_owned(),
                    ),
                    "tok-missing" => (
                        StatusCode::OK,
                        r#"{"data":[],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.to_owned(),
                    ),
                    "tok-null" => (
                        StatusCode::OK,
                        r#"{"data":null,"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.to_owned(),
                    ),
                    "tok-paged" => match cursor {
                        None => (
                            StatusCode::OK,
                            r#"{"data":[{"timestamp":1700000060,"price":0.52,"resolution_seconds":60}],"pagination":{"limit":1,"offset":0,"has_more":true,"next_cursor":" cur-2 "}}"#.to_owned(),
                        ),
                        Some("cur-2") => (
                            StatusCode::OK,
                            r#"{"data":[{"timestamp":1700000060,"price":0.52,"resolution_seconds":60},{"timestamp":1700000000,"price":0.48,"resolution_seconds":60},{"timestamp":1700000120,"price":0.58,"resolution_seconds":0}],"pagination":{"limit":3,"offset":1,"has_more":true,"next_cursor":"cur-2"}}"#.to_owned(),
                        ),
                        _ => (StatusCode::BAD_REQUEST, String::new()),
                    },
                    "tok-infinite" => {
                        let n = paged_srv.fetch_add(1, Ordering::SeqCst) + 1;
                        (
                            StatusCode::OK,
                            format!(
                                r#"{{"data":[{{"timestamp":{},"price":0.5,"resolution_seconds":60}}],"pagination":{{"limit":1,"offset":0,"has_more":true,"next_cursor":"c-{n}"}}}}"#,
                                1_700_000_000i64 + i64::from(n) * 60
                            ),
                        )
                    }
                    other => {
                        let offset = other
                            .strip_prefix("tok-")
                            .and_then(|n| n.parse::<i64>().ok())
                            .unwrap_or(0);
                        let resp = serde_json::json!({
                            "data": [
                                {"timestamp": 1700000120 + offset, "price": 0.65, "resolution_seconds": 60},
                                {"timestamp": 1700000060 + offset, "price": 0.55, "resolution_seconds": 60},
                                {"timestamp": -10, "price": 0.5, "resolution_seconds": 60},
                                {"timestamp": 1700000180, "price": -0.2, "resolution_seconds": 60}
                            ],
                            "pagination": {
                                "limit": 10000,
                                "offset": 0,
                                "has_more": false,
                                "next_cursor": null
                            }
                        });
                        (StatusCode::OK, resp.to_string())
                    }
                }
            }
            "/book" if q == "token_id=tok-ok" => (
                StatusCode::OK,
                r#"{"timestamp":"1713398400000","bids":[{"price":"0.45","size":"10"},{"price":"0.50","size":"20"},{"price":"0.40","size":"0"}],"asks":[{"price":"0.55","size":"15"},{"price":"0.52","size":"25"}],"tick_size":"0.001","last_trade_price":"0.51"}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-defaults" => (
                StatusCode::OK,
                r#"{"timestamp":1713398400000,"bids":[],"asks":[]}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-404" => (
                StatusCode::NOT_FOUND,
                r#"{"error":"No orderbook exists for the requested token id"}"#.to_owned(),
            ),
            "/book" if q == "token_id=tok-no-ts" => {
                (StatusCode::OK, r#"{"bids":[],"asks":[]}"#.to_owned())
            }
            "/book" if q == "token_id=tok-bad-tick" => (
                StatusCode::OK,
                r#"{"timestamp":"1713398400000","tick_size":"0","bids":[],"asks":[]}"#.to_owned(),
            ),
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, _transport) = make_ctx(ReconnectPolicy::default());

    let empty = adapter
        .prediction_series(&ctx, event_ref("e1"), Vec::new(), PredictionRange::Day1)
        .await
        .unwrap();
    assert!(empty.is_empty());

    let mut legs = Vec::new();
    for i in 0..10 {
        legs.push(leg_ref("e1", "m1", &format!("tok-{i}")));
    }
    legs.push(leg_ref("e1", "m1", "tok-0"));
    legs.push(leg_ref("e1", "m1", "tok-missing"));
    legs.push(leg_ref("e1", "m1", "tok-null"));

    let series = adapter
        .prediction_series(&ctx, event_ref("e1"), legs, PredictionRange::Day1)
        .await
        .unwrap();
    assert_eq!(series.len(), 13);
    assert_eq!(series[0].points.len(), 2);
    assert!(series[0].points[0].timestamp < series[0].points[1].timestamp);
    assert_eq!(series[0].points[0].probability, Decimal::new(55, 2));
    assert_eq!(series[10].points, series[0].points);
    assert!(series[11].points.is_empty());
    assert!(series[12].points.is_empty());

    {
        let reqs = seen_history.lock();
        assert_eq!(reqs.len(), 12);
        assert!(reqs.iter().all(|(p, q)| p == "/v2/prices-history"
            && q.as_deref().unwrap_or("").contains("interval=1d")));
    }

    let paged = adapter
        .prediction_series(
            &ctx,
            event_ref("e1"),
            vec![leg_ref("e1", "m1", "tok-paged")],
            PredictionRange::All,
        )
        .await
        .unwrap();
    assert_eq!(paged.len(), 1);
    assert_eq!(paged[0].points.len(), 3);
    assert_eq!(
        paged[0].points[0].timestamp,
        UnixMillis::from_secs(1_700_000_000).unwrap()
    );
    assert_eq!(
        paged[0].points[1].timestamp,
        UnixMillis::from_secs(1_700_000_060).unwrap()
    );
    assert_eq!(
        paged[0].points[2].timestamp,
        UnixMillis::from_secs(1_700_000_120).unwrap()
    );
    {
        let reqs = seen_history.lock();
        assert!(reqs.iter().any(|(p, q)| p == "/v2/prices-history"
            && q.as_deref() == Some("token_id=tok-paged&interval=max&cursor=cur-2")));
    }

    let capped = adapter
        .prediction_series(
            &ctx,
            event_ref("e1"),
            vec![leg_ref("e1", "m1", "tok-infinite")],
            PredictionRange::Week1,
        )
        .await
        .unwrap();
    assert_eq!(
        paged_hits.load(Ordering::SeqCst) as usize,
        MAX_HISTORY_PAGES
    );
    assert_eq!(capped[0].points.len(), MAX_HISTORY_PAGES);

    assert_eq!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "err-tok")],
                PredictionRange::Hour1,
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    match adapter
        .prediction_series(
            &ctx,
            event_ref("e1"),
            vec![leg_ref("e1", "m1", "gone-tok")],
            PredictionRange::Hour1,
        )
        .await
    {
        Err(MarketError::Protocol { reason }) => {
            assert!(reason.contains("GET /v2/prices-history"));
            assert!(reason.contains("endpoint retired"));
        }
        other => panic!("expected Protocol on HTTP 410, got {other:?}"),
    }
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Binance, "spot"),
                    event_id: SmolStr::new_static("e1"),
                },
                vec![leg_ref("e1", "m1", "tok-0")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![PredictionLegRef {
                    market: PredictionMarketRef {
                        event: PredictionEventRef {
                            route: VenueRoute::new_static(VenueId::Binance, "spot"),
                            event_id: SmolStr::new_static("e1"),
                        },
                        market_id: SmolStr::new_static("m1"),
                    },
                    leg_id: SmolStr::new_static("tok-0"),
                }],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "  ")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let book = adapter
        .prediction_order_book(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-ok"),
        )
        .await
        .unwrap();
    assert_eq!(book.tick_size, Decimal::new(1, 3));
    assert_eq!(book.last_trade_price, Some(Decimal::new(51, 2)));
    assert_eq!(book.bids.len(), 2);
    assert_eq!(book.bids[0].price, Decimal::new(50, 2));
    assert_eq!(book.asks.len(), 2);
    assert_eq!(book.asks[0].price, Decimal::new(52, 2));

    let book_def = adapter
        .prediction_order_book(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-defaults"),
        )
        .await
        .unwrap();
    assert_eq!(book_def.tick_size, Decimal::new(1, 2));
    assert_eq!(book_def.last_trade_price, None);

    assert_eq!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-404"),
            )
            .await
            .unwrap_err(),
        MarketError::NoOrderBook
    );
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-no-ts"),
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-bad-tick"),
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Okx, "spot"),
                    event_id: SmolStr::new_static("e1"),
                },
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                PredictionLegRef {
                    market: PredictionMarketRef {
                        event: PredictionEventRef {
                            route: VenueRoute::new_static(VenueId::Okx, "spot"),
                            event_id: SmolStr::new_static("e1"),
                        },
                        market_id: SmolStr::new_static("m1"),
                    },
                    leg_id: SmolStr::new_static("tok-ok"),
                },
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_order_book(&ctx, event_ref("e1"), Vec::new(), leg_ref("e1", "m1", " "))
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let bad_clob = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static("://bad"),
        clob_http: SmolStr::new_static("://bad"),
        data_http: SmolStr::new_static("://bad"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        bad_clob
            .prediction_series(
                &ctx,
                event_ref("e1"),
                vec![leg_ref("e1", "m1", "tok-0")],
                PredictionRange::Hour1,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_clob
            .prediction_order_book(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
}

#[tokio::test]
async fn ws_loopback_heartbeat_multiplex_reconnect_gap_and_hub_integration() {
    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 1,
        scripts_per_conn: vec![
            vec![
                r#"{"event_type":"book","asset_id":"tok-a","timestamp":"1713398400000","bids":[{"price":"0.48","size":"10"}],"asks":[{"price":"0.52","size":"12"}],"last_trade_price":"0.50"}"#.to_owned(),
                r#"{"event_type":"best_bid_ask","asset_id":"tok-b","timestamp":"1713398401000","best_bid":"0.20","best_ask":"0.30"}"#.to_owned(),
            ],
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-a","timestamp":"1713398405000","price":"0.61"}"#.to_owned(),
            ],
        ],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;

    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(
        PolymarketAdapter::with_endpoints(PolymarketEndpoints {
            gamma_http: format_smolstr!("http://{http_addr}"),
            clob_http: format_smolstr!("http://{http_addr}"),
            data_http: format_smolstr!("http://{http_addr}"),
            clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
        })
        .with_heartbeat_interval(Duration::from_millis(35)),
    );

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![adapter],
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(40),
            max_attempts: Some(5),
        },
    );

    hub.load(VenueId::Polymarket).await.unwrap();
    assert_eq!(hub.venue_state(VenueId::Polymarket), VenueLoadState::Loaded);
    let page = hub
        .prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: None,
            sort: PredictionEventsSort::Volume24h,
            cursor: None,
            page_size: 10,
        })
        .await
        .unwrap();
    assert!(page.events.is_empty());

    let leg_a = leg_ref("ev-1", "m-1", "tok-a");
    let leg_b = leg_ref("ev-1", "m-1", "tok-b");
    let mut series_stream = hub
        .subscribe_prediction_series(event_ref("ev-1"), vec![leg_a.clone(), leg_a.clone(), leg_b])
        .await
        .unwrap();
    let mut book_stream = hub
        .subscribe_prediction_order_book(event_ref("ev-1"), Vec::new(), leg_a.clone())
        .await
        .unwrap();

    let mut saw_series_initial = false;
    let mut saw_series_gap = false;
    let mut saw_series_after_reconnect = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline
        && !(saw_series_initial && saw_series_gap && saw_series_after_reconnect)
    {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(400), series_stream.recv()).await
        {
            match ev {
                StreamEvent::GapDetected => saw_series_gap = true,
                StreamEvent::Item(batch) => {
                    for s in batch {
                        if s.leg == leg_a
                            && s.points
                                .iter()
                                .any(|p| p.probability == Decimal::new(50, 2))
                        {
                            saw_series_initial = true;
                        }
                        if s.leg == leg_a
                            && s.points
                                .iter()
                                .any(|p| p.probability == Decimal::new(61, 2))
                        {
                            saw_series_after_reconnect = true;
                        }
                    }
                }
                StreamEvent::Status(_) => {}
            }
        }
    }
    assert!(saw_series_initial);
    assert!(saw_series_gap);
    assert!(saw_series_after_reconnect);

    let mut saw_book_update = false;
    let book_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < book_deadline && !saw_book_update {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(300), book_stream.recv()).await
            && updates
                .iter()
                .any(|u| matches!(u, PredictionOrderBookUpdate::LastTrade { .. }))
        {
            saw_book_update = true;
        }
    }
    assert!(saw_book_update);

    let ping_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < ping_deadline {
        if ws_state.received_texts.lock().iter().any(|m| m == "PING") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ws_state.received_texts.lock().iter().any(|m| m == "PING"));

    drop(book_stream);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    drop(series_stream);
    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    assert!(matches!(
        hub.subscribe_prediction_series(event_ref("ev-1"), Vec::new())
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(
            PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                event_id: SmolStr::new_static("ev-1"),
            },
            vec![leg_a.clone()],
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(
            event_ref("ev-1"),
            vec![PredictionLegRef {
                market: PredictionMarketRef {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                        event_id: SmolStr::new_static("ev-1"),
                    },
                    market_id: SmolStr::new_static("m-1"),
                },
                leg_id: SmolStr::new_static("tok-a"),
            }],
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_series(event_ref("ev-1"), vec![leg_ref("ev-1", "m-1", " ")])
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                event_id: SmolStr::new_static("ev-1"),
            },
            Vec::new(),
            leg_a.clone(),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            event_ref("ev-1"),
            Vec::new(),
            PredictionLegRef {
                market: PredictionMarketRef {
                    event: PredictionEventRef {
                        route: VenueRoute::new_static(VenueId::Polymarket, "spot"),
                        event_id: SmolStr::new_static("ev-1"),
                    },
                    market_id: SmolStr::new_static("m-1"),
                },
                leg_id: SmolStr::new_static("tok-a"),
            },
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        hub.subscribe_prediction_order_book(
            event_ref("ev-1"),
            Vec::new(),
            leg_ref("ev-1", "m-1", ""),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let no_recon_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 1,
        scripts_per_conn: vec![vec![
            r#"{"event_type":"last_trade_price","asset_id":"tok-z","timestamp":"1713398400000","price":"0.42"}"#.to_owned(),
        ]],
    });
    let no_recon_addr = spawn_ws_server(no_recon_state).await;
    let (ctx_no_recon, _tr_no_recon) = make_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(5),
        max_attempts: Some(0),
    });
    let adapter_no_recon = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{no_recon_addr}/ws/market"),
    });
    let mut closed_stream = adapter_no_recon
        .subscribe_prediction_order_book(
            &ctx_no_recon,
            event_ref("ev-z"),
            Vec::new(),
            leg_ref("ev-z", "m-z", "tok-z"),
        )
        .await
        .unwrap();
    let mut saw_disconnected = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_disconnected {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Disconnected)))) =
            tokio::time::timeout(Duration::from_millis(300), closed_stream.recv()).await
        {
            saw_disconnected = true;
        }
    }
    assert!(saw_disconnected);

    let bad_ws_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: SmolStr::new_static("://bad-ws"),
    });
    assert!(matches!(
        bad_ws_adapter
            .subscribe_prediction_series(&ctx_no_recon, event_ref("e"), vec![leg_a.clone()])
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad_ws_adapter
            .subscribe_prediction_order_book(&ctx_no_recon, event_ref("e"), Vec::new(), leg_a)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let closed_session = ctx_no_recon
        .ws_pool
        .get_or_connect(
            market_runtime::ws_pool::WsConnKey {
                venue: VenueId::Polymarket,
                scope: SmolStr::new_static(POLYMARKET_PREDICT),
                url: format_smolstr!("ws://{ws_addr}/ws/market"),
            },
            transport::proxy::router::RouteKey::new_static("venue:polymarket"),
            http::HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    closed_session.close();
    let (closed_prod, _closed_rx) = data_stream_channel(4);
    assert_eq!(
        attach_ws_session(
            &ctx_no_recon.runtime,
            closed_session,
            Arc::new(AssetRefTracker::default()),
            vec![SmolStr::new_static("tok-x")],
            WsStreamSink::OrderBook {
                target_asset: SmolStr::new_static("tok-x"),
                producer: closed_prod,
            },
        ),
        Err(MarketError::ServiceClosed)
    );
}

#[tokio::test]
async fn adapter_and_hub_disconnect_resets_tracker_closes_ws_and_allows_reconnect() {
    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-d","timestamp":"1713398400000","price":"0.45"}"#.to_owned(),
            ],
            vec![
                r#"{"event_type":"last_trade_price","asset_id":"tok-d","timestamp":"1713398401000","price":"0.55"}"#.to_owned(),
            ],
        ],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
    }));
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![Arc::clone(&adapter) as Arc<dyn VenueAdapter>],
        ReconnectPolicy::default(),
    );
    let metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Polymarket).await.unwrap();
    let leg_d = leg_ref("ev-d", "m-d", "tok-d");
    let mut stream_1 = hub
        .subscribe_prediction_order_book(event_ref("ev-d"), Vec::new(), leg_d.clone())
        .await
        .unwrap();

    let mut saw_first = false;
    let deadline_1 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_1 && !saw_first {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(200), stream_1.recv()).await
            && updates
                .iter()
                .any(|u| matches!(u, PredictionOrderBookUpdate::LastTrade { .. }))
        {
            saw_first = true;
        }
    }
    assert!(saw_first);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == "polymarket:predict")
    );

    hub.disconnect(VenueId::Polymarket).await;
    assert!(!hub.is_loaded(VenueId::Polymarket));
    assert_eq!(
        hub.venue_state(VenueId::Polymarket),
        VenueLoadState::Unloaded
    );
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == "polymarket:predict")
    );
    assert!(matches!(
        hub.prediction_events(PredictionEventsQuery {
            venue: VenueId::Polymarket,
            category: None,
            search: None,
            sort: PredictionEventsSort::Volume24h,
            cursor: None,
            page_size: 10,
        })
        .await,
        Err(MarketError::VenueNotLoaded(VenueId::Polymarket))
    ));

    let mut saw_closed = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_closed {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(_))) | None) =
            tokio::time::timeout(Duration::from_millis(200), stream_1.recv()).await
        {
            saw_closed = true;
        }
    }
    assert!(saw_closed);

    hub.load(VenueId::Polymarket).await.unwrap();
    let mut stream_2 = hub
        .subscribe_prediction_order_book(event_ref("ev-d"), Vec::new(), leg_d)
        .await
        .unwrap();
    let mut saw_second = false;
    let deadline_2 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline_2 && !saw_second {
        if let Ok(Some(StreamEvent::Item(updates))) =
            tokio::time::timeout(Duration::from_millis(200), stream_2.recv()).await
            && updates.iter().any(|u| {
                matches!(
                    u,
                    PredictionOrderBookUpdate::LastTrade { price, .. }
                        if *price == Decimal::new(55, 2)
                )
            })
        {
            saw_second = true;
        }
    }
    assert!(saw_second);
    assert!(ws_state.connections.load(Ordering::SeqCst) >= 2);
}

proptest! {
    #[test]
    fn prop_midpoint_probability_invariants(
        bid_bps in 0i64..=10_000i64,
        ask_bps in 0i64..=10_000i64,
    ) {
        let bid = Decimal::new(bid_bps, 4);
        let ask = Decimal::new(ask_bps, 4);

        let mid = midpoint_probability(Some(bid), Some(ask)).unwrap();
        let sym = midpoint_probability(Some(ask), Some(bid)).unwrap();
        prop_assert_eq!(mid, sym);
        prop_assert!(mid >= bid.min(ask) && mid <= bid.max(ask));
        prop_assert!(mid >= Decimal::ZERO && mid <= Decimal::ONE);

        prop_assert_eq!(midpoint_probability(Some(bid), None), Some(bid));
        prop_assert_eq!(midpoint_probability(None, Some(ask)), Some(ask));
        prop_assert_eq!(midpoint_probability(None, None), None);
    }

    #[test]
    fn prop_snapshot_levels_sorting_and_filtering_invariants(
        raw in prop::collection::vec((-100i64..=10_000i64, -100i64..=10_000i64), 0..24),
    ) {
        let dtos: Vec<ClobBookLevelDto> = raw
            .iter()
            .map(|&(p, s)| ClobBookLevelDto {
                price: WireNumber::from_str_raw(&Decimal::new(p, 4).to_string()),
                size: WireNumber::from_str_raw(&Decimal::new(s, 2).to_string()),
            })
            .collect();

        let bids = parse_snapshot_levels(&dtos, true);
        let asks = parse_snapshot_levels(&dtos, false);
        let expected_count = raw.iter().filter(|&&(p, s)| p >= 0 && s > 0).count();

        prop_assert_eq!(bids.len(), expected_count);
        prop_assert_eq!(asks.len(), expected_count);

        for pair in bids.windows(2) {
            prop_assert!(pair[0].price >= pair[1].price);
        }
        for pair in asks.windows(2) {
            prop_assert!(pair[0].price <= pair[1].price);
        }
        for lvl in bids.iter().chain(asks.iter()) {
            prop_assert!(lvl.price >= Decimal::ZERO);
            prop_assert!(lvl.quantity > Decimal::ZERO);
        }
    }

    #[test]
    fn prop_ws_decoder_tick_probability_and_wire_invariants(
        tick_bps in -100i64..=10_000i64,
        price_bps in -100i64..=10_000i64,
        size_cents in -100i64..=10_000i64,
        ts in 0i64..=4_000_000_000_000i64,
        arbitrary in ".*",
    ) {
        let _ = decode_order_book_updates(&arbitrary, "tok1");
        let legs = [leg_ref("e", "m", "tok1")];
        let mut idx = AHashMap::new();
        idx.insert(SmolStr::new_static("tok1"), 0);
        let _ = decode_series_updates(&arbitrary, &legs, &idx);

        let tick = Decimal::new(tick_bps, 4);
        let tick_payload = format!(
            r#"{{"event_type":"tick_size_change","asset_id":"tok1","timestamp":"{ts}","new_tick_size":"{tick}"}}"#
        );
        let tick_updates = decode_order_book_updates(&tick_payload, "tok1");
        if tick > Decimal::ZERO {
            prop_assert_eq!(tick_updates.len(), 1);
        } else {
            prop_assert!(tick_updates.is_empty());
        }

        let price = Decimal::new(price_bps, 4);
        let size = Decimal::new(size_cents, 2);
        let delta_payload = format!(
            r#"{{"event_type":"price_change","timestamp":{ts},"price_changes":[{{"asset_id":"tok1","price":"{price}","size":"{size}","side":"BUY"}}]}}"#
        );
        let delta_updates = decode_order_book_updates(&delta_payload, "tok1");
        if !price.is_sign_negative() && !size.is_sign_negative() {
            prop_assert_eq!(delta_updates.len(), 1);
        } else {
            prop_assert!(delta_updates.is_empty());
        }

        let ts_wire: WireTimestamp = serde_json::from_str(&ts.to_string()).unwrap();
        prop_assert_eq!(ts_wire.to_unix_millis(), UnixMillis::new(ts));
    }
}

#[tokio::test]
async fn asset_ref_tracker_rapid_disconnect_reconnect_epoch_isolation() {
    let tracker = Arc::new(AssetRefTracker::default());
    let tok_a = SmolStr::new_static("tok-a");
    let tok_b = SmolStr::new_static("tok-b");

    let e0 = tracker.acquire(&[tok_a.clone(), tok_b.clone()]);
    assert_eq!(e0, 0);
    tracker.clear();
    let e1 = tracker.acquire(std::slice::from_ref(&tok_a));
    assert_eq!(e1, 1);

    assert!(
        tracker
            .release(e0, &[tok_a.clone(), tok_b.clone()])
            .is_empty()
    );

    assert_eq!(
        tracker.release(e1, std::slice::from_ref(&tok_a)),
        vec![tok_a.clone()]
    );

    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![vec![]; 6],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
    }));
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![adapter],
        ReconnectPolicy::default(),
    );

    let leg_a = leg_ref("ev-epoch", "m-epoch", "tok-epoch-a");
    let leg_b = leg_ref("ev-epoch", "m-epoch", "tok-epoch-b");
    let mut old_streams = Vec::new();
    for _ in 0..4 {
        hub.load(VenueId::Polymarket).await.unwrap();
        let s = hub
            .subscribe_prediction_order_book(event_ref("ev-epoch"), Vec::new(), leg_a.clone())
            .await
            .unwrap();
        old_streams.push(s);
        hub.disconnect(VenueId::Polymarket).await;
    }

    hub.load(VenueId::Polymarket).await.unwrap();
    let live_series = hub
        .subscribe_prediction_series(event_ref("ev-epoch"), vec![leg_a.clone(), leg_b])
        .await
        .unwrap();
    let live_book = hub
        .subscribe_prediction_order_book(event_ref("ev-epoch"), Vec::new(), leg_a)
        .await
        .unwrap();

    drop(old_streams);
    tokio::time::sleep(Duration::from_millis(60)).await;
    ws_state.received_texts.lock().clear();

    drop(live_book);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    drop(live_series);
    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains("tok-epoch-a"))
    );

    hub.disconnect(VenueId::Polymarket).await;
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn gamma_event_detail_enriched_metadata_and_resolution_status_loopback() {
    let handler: HttpHandler = Arc::new(|path, query, _body| {
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/events/ev-rich" => (
                StatusCode::OK,
                r#"{
                    "id": "ev-rich",
                    "title": "US Election 2028",
                    "description": "  Resolves based on official AP call.  ",
                    "resolutionSource": "  https://apnews.com  ",
                    "negRisk": true,
                    "volume": "2500000.5",
                    "volume24hr": 125000.25,
                    "liquidity": "420000.75",
                    "endDate": "2028-11-05T23:59:59Z",
                    "markets": [
                        {
                            "id": "m-open",
                            "conditionId": "0xcond_open",
                            "groupItemTitle": "Candidate A",
                            "description": "Candidate A wins",
                            "version": "v1",
                            "clobTokenIds": "[\"tok-a-yes\",\"tok-a-no\"]",
                            "outcomes": "[\"Yes\",\"No\"]",
                            "outcomePrices": "[\"0.63\",\"0.37\"]",
                            "volume": "1500000",
                            "volume24hr": "75000.5",
                            "liquidity": "210000",
                            "endDate": "2028-11-05T23:59:59Z",
                            "active": true,
                            "closed": false
                        },
                        {
                            "id": "m-closed",
                            "conditionId": "0xcond_closed",
                            "question": "Candidate B",
                            "description": "   ",
                            "version": "v1",
                            "clobTokenIds": ["tok-b-yes", "tok-b-no"],
                            "outcomes": ["Yes", "No"],
                            "outcomePrices": [0.25, 0.75],
                            "umaResolutionStatus": "proposed",
                            "active": true,
                            "closed": true
                        },
                        {
                            "id": "m-resolved",
                            "conditionId": "0xcond_res",
                            "groupItemTitle": "Candidate C",
                            "version": "v1",
                            "clobTokenIds": ["tok-c-yes", "tok-c-no"],
                            "outcomes": ["Yes", "No"],
                            "outcomePrices": ["0", "1.0"],
                            "umaResolutionStatus": "Resolved",
                            "active": true,
                            "closed": true
                        },
                        {
                            "id": "m-resolved-noprice",
                            "conditionId": "0xcond_res_np",
                            "groupItemTitle": "Candidate D",
                            "version": "v1",
                            "clobTokenIds": ["tok-d-yes", "tok-d-no"],
                            "outcomes": ["Yes", "No"],
                            "umaResolutionStatus": "resolved",
                            "closed": true
                        }
                    ]
                }"#
                .to_owned(),
            ),
            "/events/ev-bad-prices" => (
                StatusCode::OK,
                r#"{"id":"ev-bad-prices","title":"BadP","markets":[{"id":"m1","version":"v1","clobTokenIds":["tok1"],"outcomePrices":"[broken"}]}"#
                    .to_owned(),
            ),
            "/events/keyset" if q.contains("parent_event_id=") => {
                (StatusCode::OK, r#"{"events":[]}"#.to_owned())
            }
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, _transport) = make_ctx(ReconnectPolicy::default());

    let detail = adapter
        .prediction_event(&ctx, event_ref("ev-rich"))
        .await
        .unwrap();
    assert_eq!(detail.title.as_str(), "US Election 2028");
    assert_eq!(
        detail.description.as_deref(),
        Some("Resolves based on official AP call.")
    );
    assert_eq!(
        detail.resolution_source.as_deref(),
        Some("https://apnews.com")
    );
    assert_eq!(detail.mutually_exclusive, Some(true));
    assert_eq!(detail.volume, Some(Decimal::new(25000005, 1)));
    assert_eq!(detail.volume_24h, Some(Decimal::new(12500025, 2)));
    assert_eq!(detail.liquidity, Some(Decimal::new(42000075, 2)));
    assert_eq!(detail.end_time, parse_iso_timestamp("2028-11-05T23:59:59Z"));
    assert_eq!(detail.markets.len(), 4);

    let m0 = &detail.markets[0];
    assert!(m0.is_open());
    assert_eq!(m0.status, PredictionMarketStatus::Open);
    assert_eq!(m0.resolved_outcome, None);
    assert_eq!(m0.condition_id.as_deref(), Some("0xcond_open"));
    assert_eq!(m0.description.as_deref(), Some("Candidate A wins"));
    assert_eq!(m0.volume, Some(Decimal::new(1_500_000, 0)));
    assert_eq!(m0.volume_24h, Some(Decimal::new(750_005, 1)));
    assert_eq!(m0.liquidity, Some(Decimal::new(210_000, 0)));
    assert_eq!(m0.end_time, parse_iso_timestamp("2028-11-05T23:59:59Z"));
    assert_eq!(m0.legs[0].probability, Some(Decimal::new(63, 2)));
    assert_eq!(m0.legs[1].probability, Some(Decimal::new(37, 2)));

    let m1 = &detail.markets[1];
    assert!(!m1.is_open());
    assert_eq!(m1.status, PredictionMarketStatus::Closed);
    assert_eq!(m1.resolved_outcome, None);
    assert_eq!(m1.description, None);
    assert_eq!(m1.condition_id.as_deref(), Some("0xcond_closed"));
    assert_eq!(m1.legs[0].probability, Some(Decimal::new(25, 2)));
    assert_eq!(m1.legs[1].probability, Some(Decimal::new(75, 2)));

    let m2 = &detail.markets[2];
    assert!(!m2.is_open());
    assert_eq!(m2.status, PredictionMarketStatus::Resolved);
    assert_eq!(m2.resolved_outcome.as_deref(), Some("No"));
    assert_eq!(m2.legs[0].probability, Some(Decimal::ZERO));
    assert_eq!(m2.legs[1].probability, Some(Decimal::ONE));

    let m3 = &detail.markets[3];
    assert!(!m3.is_open());
    assert_eq!(m3.status, PredictionMarketStatus::Resolved);
    assert_eq!(m3.resolved_outcome, None);

    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("ev-bad-prices"))
            .await,
        Err(MarketError::Protocol { .. })
    ));
}

#[tokio::test]
async fn data_api_prediction_trades_loopback_and_fault_matrix() {
    const CID_OK: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";
    const CID_OTHER: &str = "0x2222222222222222222222222222222222222222222222222222222222222222";
    const CID_PAGED: &str = "0x3333333333333333333333333333333333333333333333333333333333333333";
    const CID_EMPTY: &str = "0x4444444444444444444444444444444444444444444444444444444444444444";
    const CID_429: &str = "0x5555555555555555555555555555555555555555555555555555555555555555";
    const CID_500: &str = "0x6666666666666666666666666666666666666666666666666666666666666666";
    const CID_BAD: &str = "0x7777777777777777777777777777777777777777777777777777777777777777";
    const CID_CACHED: &str = "0x8888888888888888888888888888888888888888888888888888888888888888";
    const CID_INF: &str = "0x9999999999999999999999999999999999999999999999999999999999999999";

    let seen_queries: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_queries);
    let inf_hits = Arc::new(AtomicU32::new(0));
    let inf_srv = Arc::clone(&inf_hits);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        seen_clone.lock().push((path.clone(), query.clone()));
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/events/ev-cached" => (
                StatusCode::OK,
                format!(
                    r#"{{"id":"ev-cached","title":"Cached Event","markets":[{{"id":"m-cached","conditionId":"{CID_CACHED}","version":"v2","positionIds":["tok-cached-yes","tok-cached-no"],"outcomes":["Yes","No"]}}]}}"#
                ),
            ),
            "/events/keyset" if q.contains("parent_event_id=ev-cached") => {
                (StatusCode::OK, r#"{"events":[]}"#.to_owned())
            }
            "/v2/tokens" if q == "token_id=tok-ok" => (
                StatusCode::OK,
                format!(
                    r#"{{"data":[{{"token_id":"tok-ok","condition_id":"{CID_OK}","opposite_token_id":"tok-opp"}}]}}"#
                ),
            ),
            "/v2/tokens" if q == "token_id=tok-unknown" => {
                (StatusCode::OK, r#"{"data":[]}"#.to_owned())
            }
            "/v2/tokens" if q == "token_id=tok-null-envelope" => {
                (StatusCode::OK, r#"{"data":null}"#.to_owned())
            }
            "/v2/tokens" if q == "token_id=tok-bad-cid" => (
                StatusCode::OK,
                r#"{"data":[{"token_id":"tok-bad-cid","condition_id":"not-a-cid"}]}"#.to_owned(),
            ),
            "/v2/tokens" if q == "token_id=tok-400" => (
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid token id: tok-400","code":"invalid_request"}"#.to_owned(),
            ),
            "/v2/trades" if q.contains(CID_OK) => (
                StatusCode::OK,
                format!(
                    r#"{{"data":[
                        {{"token_id":"tok-other","condition_id":"{CID_OK}","price":0.9,"size":10,"side":"BUY","timestamp":1713398500,"transaction_hash":"0xskip1"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OTHER}","price":0.9,"size":10,"side":"BUY","timestamp":1713398500,"transaction_hash":"0xskip2"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.55,"size":100,"side":"BUY","timestamp":1713398400,"transaction_hash":"0xtx1"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.60,"size":25.5,"side":"sell","timestamp":"1713398450000","transaction_hash":"0xtx2"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.42,"size":10,"side":"BUY","timestamp":"2026-01-01T00:00:00Z","transaction_hash":""}},
                        {{"token_id":"tok-opp","condition_id":"{CID_OK}","price":0.45,"size":30,"side":"SELL","timestamp":1713398460,"transaction_hash":"0xopp1"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":-0.1,"size":5,"side":"BUY","timestamp":1713398410,"transaction_hash":"0xbad1"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":1.5,"size":5,"side":"BUY","timestamp":1713398410,"transaction_hash":"0xbad2"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.5,"size":0,"side":"BUY","timestamp":1713398410,"transaction_hash":"0xbad3"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.5,"size":5,"side":"HOLD","timestamp":1713398410,"transaction_hash":"0xbad4"}},
                        {{"token_id":"tok-ok","condition_id":"{CID_OK}","price":0.5,"size":5,"side":"BUY","timestamp":"bad-ts","transaction_hash":"0xbad5"}}
                    ],"pagination":{{"limit":1000,"offset":0,"has_more":false,"next_cursor":null}}}}"#
                ),
            ),
            "/v2/trades" if q.contains(CID_CACHED) => (
                StatusCode::OK,
                format!(
                    r#"{{"data":[{{"token_id":"tok-cached-yes","condition_id":"{CID_CACHED}","price":0.64,"size":50,"side":"BUY","timestamp":1713398600,"transaction_hash":"0xcached1"}}],"pagination":{{"limit":40,"offset":0,"has_more":false,"next_cursor":null}}}}"#
                ),
            ),
            "/v2/trades" if q.contains(CID_PAGED) => {
                if q.contains("cursor=tr-p2") {
                    (
                        StatusCode::OK,
                        format!(
                            r#"{{"data":[{{"token_id":"tok-paged","condition_id":"{CID_PAGED}","price":0.58,"size":12,"side":"SELL","timestamp":1713398390,"transaction_hash":"0xp2"}}],"pagination":{{"limit":4,"offset":4,"has_more":false,"next_cursor":null}}}}"#
                        ),
                    )
                } else {
                    (
                        StatusCode::OK,
                        format!(
                            r#"{{"data":[
                                {{"token_id":"tok-other-side","condition_id":"{CID_PAGED}","price":0.42,"size":10,"side":"BUY","timestamp":1713398410,"transaction_hash":"0xother"}},
                                {{"token_id":"tok-paged","condition_id":"{CID_PAGED}","price":0.55,"size":8,"side":"BUY","timestamp":1713398400,"transaction_hash":"0xp1"}}
                            ],"pagination":{{"limit":4,"offset":0,"has_more":true,"next_cursor":"tr-p2"}}}}"#
                        ),
                    )
                }
            }
            "/v2/trades" if q.contains(CID_INF) => {
                let n = inf_srv.fetch_add(1, Ordering::SeqCst) + 1;
                (
                    StatusCode::OK,
                    format!(
                        r#"{{"data":[{{"token_id":"tok-other","condition_id":"{CID_INF}","price":0.5,"size":1,"side":"BUY","timestamp":1713398400,"transaction_hash":"0xinf{n}"}}],"pagination":{{"limit":2,"offset":0,"has_more":true,"next_cursor":"tr-inf-{n}"}}}}"#
                    ),
                )
            }
            "/v2/trades" if q.contains(CID_EMPTY) => (
                StatusCode::OK,
                r#"{"data":null,"pagination":{"limit":20,"offset":0,"has_more":false,"next_cursor":null}}"#.to_owned(),
            ),
            "/v2/trades" if q.contains(CID_429) => (StatusCode::TOO_MANY_REQUESTS, String::new()),
            "/v2/trades" if q.contains(CID_500) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "upstream database timeout".to_owned(),
            ),
            "/v2/trades" if q.contains(CID_BAD) => (StatusCode::OK, "{broken".to_owned()),
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, transport) = make_ctx(ReconnectPolicy::default());

    let zero_limit = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-ok"),
            0,
        )
        .await
        .unwrap();
    assert!(zero_limit.is_empty());
    assert!(seen_queries.lock().is_empty());

    let trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-ok"),
            1_500,
        )
        .await
        .unwrap();
    assert_eq!(trades.len(), 3);
    assert_eq!(
        trades[0].timestamp,
        parse_iso_timestamp("2026-01-01T00:00:00Z").unwrap()
    );
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert_eq!(trades[0].notional, Decimal::new(42, 1));
    assert_eq!(
        trades[0].trade_id.as_str(),
        format!(
            "tok-ok:{}:0.42:10",
            parse_iso_timestamp("2026-01-01T00:00:00Z")
                .unwrap()
                .as_i64()
        )
    );
    assert_eq!(trades[1].trade_id.as_str(), "0xtx2");
    assert_eq!(trades[1].side, TradeSide::Sell);
    assert_eq!(trades[1].price, Decimal::new(60, 2));
    assert_eq!(trades[1].size, Decimal::new(255, 1));
    assert_eq!(trades[1].notional, Decimal::new(1530, 2));
    assert_eq!(
        trades[1].timestamp,
        UnixMillis::new(1_713_398_450_000).unwrap()
    );
    assert_eq!(trades[2].trade_id.as_str(), "0xtx1");
    assert_eq!(trades[2].side, TradeSide::Buy);
    assert_eq!(trades[2].notional, Decimal::new(55, 0));
    assert_eq!(
        trades[2].timestamp,
        UnixMillis::new(1_713_398_400_000).unwrap()
    );

    {
        let reqs = seen_queries.lock();
        assert!(
            reqs.iter()
                .any(|(p, q)| p == "/v2/tokens" && q.as_deref() == Some("token_id=tok-ok"))
        );
        assert!(reqs.iter().any(|(p, q)| p == "/v2/trades"
            && q.as_deref() == Some(&format!("condition={CID_OK}&limit=1000"))));
    }

    seen_queries.lock().clear();
    let opp_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-opp"),
            10,
        )
        .await
        .unwrap();
    assert_eq!(opp_trades.len(), 1);
    assert_eq!(opp_trades[0].trade_id.as_str(), "0xopp1");
    assert!(!seen_queries.lock().iter().any(|(p, _)| p == "/v2/tokens"));

    let truncated = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-ok"),
            2,
        )
        .await
        .unwrap();
    assert_eq!(truncated.len(), 2);
    assert_eq!(truncated[0].trade_id, trades[0].trade_id);
    assert_eq!(truncated[1].trade_id, trades[1].trade_id);

    let detail = adapter
        .prediction_event(&ctx, event_ref("ev-cached"))
        .await
        .unwrap();
    assert_eq!(detail.markets.len(), 1);
    seen_queries.lock().clear();
    let cached_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("ev-cached"),
            Vec::new(),
            detail.markets[0].legs[0].leg.clone(),
            20,
        )
        .await
        .unwrap();
    assert_eq!(cached_trades.len(), 1);
    assert_eq!(cached_trades[0].trade_id.as_str(), "0xcached1");
    assert!(!seen_queries.lock().iter().any(|(p, _)| p == "/v2/tokens"));

    let paged_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_PAGED, "tok-paged"),
            2,
        )
        .await
        .unwrap();
    assert_eq!(paged_trades.len(), 2);
    assert_eq!(paged_trades[0].trade_id.as_str(), "0xp1");
    assert_eq!(paged_trades[1].trade_id.as_str(), "0xp2");

    let inf_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_INF, "tok-never"),
            5,
        )
        .await
        .unwrap();
    assert!(inf_trades.is_empty());
    assert_eq!(inf_hits.load(Ordering::SeqCst) as usize, MAX_TRADES_PAGES);

    let empty = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_EMPTY, "tok-empty"),
            20,
        )
        .await
        .unwrap();
    assert!(empty.is_empty());

    let unknown = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-unknown"),
            20,
        )
        .await
        .unwrap();
    assert!(unknown.is_empty());

    let null_env = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-null-envelope"),
            20,
        )
        .await
        .unwrap();
    assert!(null_env.is_empty());

    assert!(matches!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-bad-cid"),
                20,
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    match adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", "m1", "tok-400"),
            20,
        )
        .await
    {
        Err(MarketError::InvalidRequest { reason }) => {
            assert!(reason.contains("GET /v2/tokens"));
            assert!(reason.contains("invalid token id: tok-400"));
        }
        other => panic!("expected InvalidRequest on 400, got {other:?}"),
    }

    assert_eq!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", CID_429, "tok-429"),
                20,
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    match adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_500, "tok-500"),
            20,
        )
        .await
    {
        Err(MarketError::Network {
            reason,
            retryable: true,
        }) => {
            assert!(reason.contains("GET /v2/trades"));
            assert!(reason.contains("upstream database timeout"));
        }
        other => panic!("expected retryable Network on 500, got {other:?}"),
    }
    match adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_BAD, "tok-malformed"),
            20,
        )
        .await
    {
        Err(MarketError::Protocol { reason }) => {
            assert!(reason.contains("GET /v2/trades"));
        }
        other => panic!("expected Protocol on malformed json, got {other:?}"),
    }
    assert!(matches!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "  "),
                20,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        adapter
            .prediction_trades(
                &ctx,
                PredictionEventRef {
                    route: VenueRoute::new_static(VenueId::Binance, "spot"),
                    event_id: SmolStr::new_static("e1"),
                },
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
                20,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let bad_data = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: SmolStr::new_static("://bad"),
        clob_http: SmolStr::new_static("://bad"),
        data_http: SmolStr::new_static("://bad"),
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    assert!(matches!(
        bad_data
            .prediction_trades(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
                10,
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    transport.lifecycle().cancel();
    assert_eq!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("e1"),
                Vec::new(),
                leg_ref("e1", "m1", "tok-ok"),
                10,
            )
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );
}

#[tokio::test]
async fn ws_trades_decoder_bridge_loopback_and_connection_reuse() {
    let leg = leg_ref("ev-t", "m-t", "tok-t");
    let trade_batch = r#"[
        {"event_type":"book","asset_id":"tok-t","timestamp":"1713398400000","bids":[],"asks":[]},
        {"event_type":"last_trade_price","asset_id":"other","timestamp":"1713398400000","price":"0.55","size":"10","side":"BUY"},
        {"event_type":"last_trade_price","asset_id":"tok-t","price":"0.55","size":"10","side":"BUY"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398400000","price":"-0.1","size":"10","side":"BUY"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398400000","price":"0.55","size":"0","side":"BUY"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398400000","price":"0.55","size":"10","side":"UNKNOWN"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398400000","price":"79228162514264337593543950335","size":"10","side":"BUY"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398401000","price":"0.55","size":"20","side":"BUY","transaction_hash":"0xhash1"},
        {"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398402000","price":"0.45","size":"12.5","side":"sell"}
    ]"#;
    let decoded = decode_trade_updates(trade_batch, "tok-t", &leg);
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].trade_id.as_str(), "0xhash1");
    assert_eq!(decoded[0].leg, leg);
    assert_eq!(decoded[0].price, Decimal::new(55, 2));
    assert_eq!(decoded[0].size, Decimal::new(20, 0));
    assert_eq!(decoded[0].notional, Decimal::new(11, 0));
    assert_eq!(decoded[0].side, TradeSide::Buy);
    assert_eq!(
        decoded[0].timestamp,
        UnixMillis::new(1_713_398_401_000).unwrap()
    );
    assert_eq!(
        decoded[1].trade_id.as_str(),
        "tok-t:1713398402000:0.45:12.5"
    );
    assert_eq!(decoded[1].side, TradeSide::Sell);
    assert_eq!(decoded[1].notional, Decimal::new(5625, 3));

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let (raw_tx, raw_rx) = data_stream_channel(8);
    let (out_tx, mut out_rx) = data_stream_channel(8);
    let bridge = rt.spawn(drive_ws_bridge(
        raw_rx,
        WsStreamSink::Trades {
            target_asset: SmolStr::new_static("tok-t"),
            leg: leg.clone(),
            producer: out_tx,
        },
        None,
    ));
    raw_tx.set_state(StreamState::Live);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );
    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static("PONG")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok-t","timestamp":"1713398403000","price":"0.62","size":"50","side":"BUY","transaction_hash":"0xbridge"}"#,
    )));
    match out_rx.recv().await {
        Some(StreamEvent::Item(items)) => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].trade_id.as_str(), "0xbridge");
            assert_eq!(items[0].notional, Decimal::new(31, 0));
        }
        other => panic!("unexpected trade bridge event: {other:?}"),
    }
    raw_tx.mark_gap();
    assert_eq!(out_rx.recv().await, Some(StreamEvent::GapDetected));
    raw_tx.close(StreamCloseReason::Protocol);
    assert_eq!(
        out_rx.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Protocol
        )))
    );
    bridge.await.unwrap();

    let (raw_tx_cancel, raw_rx_cancel) = data_stream_channel(4);
    let (out_tx_cancel, out_rx_cancel) = data_stream_channel(4);
    let bridge_cancel = rt.spawn(drive_ws_bridge(
        raw_rx_cancel,
        WsStreamSink::Trades {
            target_asset: SmolStr::new_static("tok-t"),
            leg: leg.clone(),
            producer: out_tx_cancel,
        },
        None,
    ));
    out_rx_cancel.cancel();
    bridge_cancel.await.unwrap();
    drop(raw_tx_cancel);

    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![vec![
            r#"{"event_type":"last_trade_price","asset_id":"tok-shared","timestamp":"1713398410000","price":"0.64","size":"150","side":"BUY","transaction_hash":"0xws1"}"#.to_owned(),
        ]],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let http_handler: HttpHandler = Arc::new(|path, _query, _body| match path.as_str() {
        "/events/keyset" => (StatusCode::OK, r#"{"events":[]}"#.to_owned()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    });
    let http_addr = spawn_http_server(http_handler).await;

    let adapter = Arc::new(PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: format_smolstr!("ws://{ws_addr}/ws/market"),
    }));
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        Arc::new(InMemorySecretStore::default()),
        vec![adapter],
        ReconnectPolicy::default(),
    );
    hub.load(VenueId::Polymarket).await.unwrap();

    let shared_leg = leg_ref("ev-shared", "m-shared", "tok-shared");
    let series_stream = hub
        .subscribe_prediction_series(event_ref("ev-shared"), vec![shared_leg.clone()])
        .await
        .unwrap();
    let book_stream = hub
        .subscribe_prediction_order_book(event_ref("ev-shared"), Vec::new(), shared_leg.clone())
        .await
        .unwrap();
    let mut trade_stream = hub
        .subscribe_prediction_trades(event_ref("ev-shared"), Vec::new(), shared_leg.clone())
        .await
        .unwrap();

    let mut saw_trade = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_trade {
        if let Ok(Some(StreamEvent::Item(trades))) =
            tokio::time::timeout(Duration::from_millis(250), trade_stream.recv()).await
            && let Some(t) = trades.first()
        {
            assert_eq!(t.trade_id.as_str(), "0xws1");
            assert_eq!(t.leg, shared_leg);
            assert_eq!(t.price, Decimal::new(64, 2));
            assert_eq!(t.size, Decimal::new(150, 0));
            assert_eq!(t.notional, Decimal::new(96, 0));
            assert_eq!(t.side, TradeSide::Buy);
            saw_trade = true;
        }
    }
    assert!(saw_trade);
    assert_eq!(ws_state.connections.load(Ordering::SeqCst), 1);

    drop(trade_stream);
    drop(book_stream);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
    );

    drop(series_stream);
    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains(r#""operation":"unsubscribe""#))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains("tok-shared"))
    );

    assert!(matches!(
        hub.subscribe_prediction_trades(
            event_ref("ev-shared"),
            Vec::new(),
            leg_ref("ev-shared", "m", " ")
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    let bad_ws_adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: format_smolstr!("http://{http_addr}"),
        clob_http: format_smolstr!("http://{http_addr}"),
        data_http: format_smolstr!("http://{http_addr}"),
        clob_ws: SmolStr::new_static("://bad-ws"),
    });
    let (ctx, _) = make_ctx(ReconnectPolicy::default());
    assert!(matches!(
        bad_ws_adapter
            .subscribe_prediction_trades(&ctx, event_ref("e"), Vec::new(), shared_leg)
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    hub.disconnect(VenueId::Polymarket).await;
    transport.lifecycle().cancel();
}

proptest! {
    #[test]
    fn prop_ws_trade_decoder_notional_and_arbitrary_invariants(
        price_bps in -100i64..=10_000i64,
        size_cents in -100i64..=100_000i64,
        buy in any::<bool>(),
        ts in 0i64..=4_000_000_000_000i64,
        arbitrary in ".*",
    ) {
        let leg = leg_ref("e", "m", "tok1");
        let _ = decode_trade_updates(&arbitrary, "tok1", &leg);

        let price = Decimal::new(price_bps, 4);
        let size = Decimal::new(size_cents, 2);
        let side = if buy { "BUY" } else { "SELL" };
        let payload = format!(
            r#"{{"event_type":"last_trade_price","asset_id":"tok1","timestamp":"{ts}","price":"{price}","size":"{size}","side":"{side}","transaction_hash":"0xprop"}}"#
        );
        let decoded = decode_trade_updates(&payload, "tok1", &leg);
        if !price.is_sign_negative() && size > Decimal::ZERO {
            prop_assert_eq!(decoded.len(), 1);
            prop_assert_eq!(decoded[0].notional, price * size);
            prop_assert_eq!(decoded[0].side, if buy { TradeSide::Buy } else { TradeSide::Sell });
            prop_assert_eq!(decoded[0].trade_id.as_str(), "0xprop");
            prop_assert_eq!(decoded[0].timestamp, UnixMillis::new(ts).unwrap());
        } else {
            prop_assert!(decoded.is_empty());
        }
    }
}

#[tokio::test]
async fn gate2_probe_trades_timestamp_boundaries_uppercase_cid_and_ws_zero_price() {
    const CID_EDGE_LOWER: &str =
        "0xdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
    const CID_EDGE_UPPER: &str =
        "0XDEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEFDEADBEEF";
    const CID_WRONG: &str = "0x0000000000000000000000000000000000000000000000000000000000000000";

    let handler: HttpHandler = Arc::new(|path, query, _body| {
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/v2/trades" if q.contains(CID_EDGE_LOWER) => (
                StatusCode::OK,
                format!(
                    r#"{{"data":[
                        {{"token_id":"tok-edge","condition_id":"{CID_EDGE_LOWER}","price":0,"size":10,"side":"BUY","timestamp":0,"transaction_hash":"0xzero"}},
                        {{"token_id":"tok-edge","condition_id":"{CID_EDGE_LOWER}","price":0.5,"size":2,"side":"BUY","timestamp":-1,"transaction_hash":"0xneg"}},
                        {{"token_id":"tok-edge","condition_id":"{CID_EDGE_LOWER}","price":0.5,"size":2,"side":"BUY","timestamp":99999999999,"transaction_hash":"0xsecbound"}},
                        {{"token_id":"tok-edge","condition_id":"{CID_EDGE_LOWER}","price":0.5,"size":2,"side":"SELL","timestamp":100000000000,"transaction_hash":"0xmsbound"}},
                        {{"token_id":"tok-edge","condition_id":"{CID_EDGE_LOWER}","price":0.5,"size":2,"side":"BUY","timestamp":"2026-01-01","transaction_hash":"0xdateonly"}},
                        {{"token_id":"tok-edge","condition_id":"{CID_WRONG}","price":0.9,"size":5,"side":"BUY","timestamp":"2026-02-01T00:00:00Z","transaction_hash":"0xwrongcid"}}
                    ],"pagination":{{"limit":100,"offset":0,"has_more":false,"next_cursor":null}}}}"#
                ),
            ),
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });
    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, transport) = make_ctx(ReconnectPolicy::default());

    let trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("e1"),
            Vec::new(),
            leg_ref("e1", CID_EDGE_UPPER, "tok-edge"),
            50,
        )
        .await
        .unwrap();
    assert!(!trades.iter().any(|t| t.trade_id.as_str() == "0xneg"));
    assert!(
        !trades.iter().any(|t| t.trade_id.as_str() == "0xwrongcid"),
        "uppercase 0X condition_id should still filter mismatching condition_id"
    );
    assert!(
        trades
            .iter()
            .any(|t| t.trade_id.as_str() == "0xzero" && t.notional == Decimal::ZERO)
    );
    assert!(
        trades
            .iter()
            .any(|t| t.trade_id.as_str() == "0xsecbound"
                && t.timestamp.as_i64() == 99_999_999_999_000)
    );
    assert!(
        trades
            .iter()
            .any(|t| t.trade_id.as_str() == "0xmsbound" && t.timestamp.as_i64() == 100_000_000_000)
    );
    assert!(trades.iter().any(|t| t.trade_id.as_str() == "0xdateonly"));

    let leg = leg_ref("e1", "m1", "tok-ws");
    let ws_zero = r#"{"event_type":"last_trade_price","asset_id":"tok-ws","timestamp":"1713398400000","price":"0","size":"10","side":"BUY","transactionHash":"0xcamel"}"#;
    let decoded = decode_trade_updates(ws_zero, "tok-ws", &leg);
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].trade_id.as_str(), "0xcamel");
    assert_eq!(decoded[0].notional, Decimal::ZERO);
    transport.lifecycle().cancel();
}

#[tokio::test]
async fn wave3_overflow_bounds_pagination_cap_and_backpressure_resync() {
    assert_eq!(
        midpoint_probability(Some(Decimal::MAX), Some(Decimal::MAX)),
        Some(Decimal::MAX)
    );
    assert_eq!(
        midpoint_probability(Some(Decimal::MIN), Some(Decimal::MIN)),
        Some(Decimal::MIN)
    );
    assert_eq!(
        midpoint_probability(Some(Decimal::MAX), Some(Decimal::ONE)),
        Some(Decimal::ONE + (Decimal::MAX - Decimal::ONE) / Decimal::TWO)
    );

    let wn_null: WireNumber = serde_json::from_str("null").unwrap();
    assert_eq!(wn_null.to_decimal(), None);
    let wn_i64: WireNumber = serde_json::from_str("-5").unwrap();
    assert_eq!(wn_i64.to_decimal(), Some(Decimal::from(-5)));
    let wn_u64: WireNumber = serde_json::from_str("5").unwrap();
    assert_eq!(wn_u64.to_decimal(), Some(Decimal::from(5)));
    assert_eq!(
        WireNumber::from_decimal(Some(Decimal::ONE)).to_decimal(),
        Some(Decimal::ONE)
    );
    let wt_null: WireTimestamp = serde_json::from_str("null").unwrap();
    assert_eq!(wt_null.to_unix_millis(), None);
    let wid_neg: WireId = serde_json::from_str("-7").unwrap();
    assert_eq!(wid_neg.to_smol_str().as_str(), "-7");

    let cards = decode_events_page_json(
        br#"{"events":[{"id":"e1","title":"Ev1","tags":[{"id":" 2 "}],"markets":[{"id":"m1","outcomes":"[\" Yes \",\" \"]","outcomePrices":"[\"0.5\",\"1.5\"]"}]}]}"#,
    )
    .unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].category.key.as_str(), "politics");
    assert_eq!(cards[0].options[0].label.as_str(), "Yes");
    assert_eq!(cards[0].options[1].label.as_str(), "Outcome 2");
    assert_eq!(cards[0].options[1].probability, None);
    assert!(decode_events_page_json(b"{broken").is_err());

    let tok1_hist = decode_price_history_json(
        br#"{"extra":true,"data":[{"timestamp":1700000060,"price":"0.6","resolution_seconds":60},{"timestamp":1700000000,"price":0.4,"resolution_seconds":60},{"timestamp":1700000000,"price":"0.4\u0030","resolution_seconds":60},{"timestamp":1700000120,"price":null,"resolution_seconds":60},{"timestamp":1700000180,"price":0.1234567890123456789012345678901,"resolution_seconds":60},{"timestamp":1700000240,"price":1.8,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert_eq!(tok1_hist.len(), 3);
    assert_eq!(tok1_hist[0].probability, Decimal::new(4, 1));
    assert_eq!(tok1_hist[1].probability, Decimal::new(6, 1));
    assert!(
        decode_price_history_json(br#"{"data":null}"#)
            .unwrap()
            .is_empty()
    );
    assert!(decode_price_history_json(b"{}").is_err());
    assert!(decode_price_history_json(b"{broken").is_err());
    assert!(decode_price_history_json(br#"{"data":[]} trailing"#).is_err());

    let leg = leg_ref("e1", "m1", "tok1");
    let trs = decode_trades_json(
        br#"{"data":[{"token_id":"tok1","price":0.5,"size":2,"side":"BUY","timestamp":1700000000,"transaction_hash":"0x1"}],"pagination":{"limit":10,"offset":0,"has_more":false,"next_cursor":null}}"#,
        &leg,
        10,
    )
    .unwrap();
    assert_eq!(trs.len(), 1);
    assert!(
        decode_trades_json(br#"{"data":null}"#, &leg, 10)
            .unwrap()
            .is_empty()
    );
    assert!(decode_trades_json(b"{}", &leg, 10).is_err());
    assert!(decode_trades_json(b"{broken", &leg, 10).is_err());

    let empty_series = decode_series_updates("{}", &[], &AHashMap::new());
    assert!(empty_series.is_empty());

    let child_pages_hit = Arc::new(AtomicU32::new(0));
    let child_pages_srv = Arc::clone(&child_pages_hit);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/public-search" if q.contains("page=4294967295") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-max","title":"Max Page","tags":[],"markets":[]}],"pagination":{"hasMore":true}}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=self-loop") => (
                StatusCode::OK,
                r#"{"events":[{"id":"e-loop","title":"Loop","tags":[],"markets":[]}],"next_cursor":"self-loop"}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("after_cursor=empty-page") => (
                StatusCode::OK,
                r#"{"events":[],"next_cursor":"should-drop"}"#.to_owned(),
            ),
            "/events/ev-inf-children" => (
                StatusCode::OK,
                r#"{"id":"ev-inf-children","title":"Infinite Children","markets":[]}"#.to_owned(),
            ),
            "/events/keyset" if q.contains("parent_event_id=ev-inf-children") => {
                let n = child_pages_srv.fetch_add(1, Ordering::SeqCst) + 1;
                (
                    StatusCode::OK,
                    format!(
                        r#"{{"events":[{{"id":"ch-{n}","title":"C{n}","markets":[{{"id":"m-{n}","clobTokenIds":["t-{n}"],"outcomes":["Yes"]}}]}}],"next_cursor":"cur-{n}"}}"#
                    ),
                )
            }
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, _tr) = make_ctx(ReconnectPolicy::default());

    let max_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: Some(SmolStr::new_static("q")),
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("4294967295")),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(max_page.next_cursor, None);

    let loop_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("self-loop")),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(loop_page.next_cursor, None);

    let empty_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("empty-page")),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(empty_page.next_cursor, None);

    let bounded = adapter
        .prediction_event(&ctx, event_ref("ev-inf-children"))
        .await
        .unwrap();
    assert_eq!(
        child_pages_hit.load(Ordering::SeqCst) as usize,
        MAX_CHILD_EVENT_PAGES
    );
    assert_eq!(bounded.markets.len(), MAX_CHILD_EVENT_PAGES);

    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![vec![]],
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let session = ctx
        .ws_pool
        .get_or_connect(
            market_runtime::ws_pool::WsConnKey {
                venue: VenueId::Polymarket,
                scope: SmolStr::new_static(POLYMARKET_PREDICT),
                url: format_smolstr!("ws://{ws_addr}/ws/market"),
            },
            RouteKey::new_static("venue:polymarket"),
            http::HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let (raw_tx, raw_rx) = data_stream_channel::<WsMessage>(8);
    let (out_tx, mut out_rx) = data_stream_channel::<Vec<PredictionOrderBookUpdate>>(1);
    let sess_clone = Arc::clone(&session);
    let bridge = tokio::spawn(async move {
        drive_ws_bridge(
            raw_rx,
            WsStreamSink::OrderBook {
                target_asset: SmolStr::new_static("tok-bp"),
                producer: out_tx,
            },
            Some(sess_clone.as_ref()),
        )
        .await;
    });
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok-bp","timestamp":"1713398400000","price":"0.50"}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok-bp","timestamp":"1713398401000","price":"0.51"}"#,
    )));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains("tok-bp") && m.contains("\"subscribe\""))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        ws_state
            .received_texts
            .lock()
            .iter()
            .any(|m| m.contains("tok-bp") && m.contains("\"subscribe\""))
    );
    let _ = out_rx.recv().await;
    drop(out_rx);
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event_type":"last_trade_price","asset_id":"tok-bp","timestamp":"1713398402000","price":"0.52"}"#,
    )));
    let _ = bridge.await;
    ctx.ws_pool.close_all();
}

proptest! {
    #[test]
    fn prop_gamma_mismatched_stringified_arrays_and_bounds(
        n_outcomes in 0usize..=5,
        n_prices in 0usize..=5,
        price_bps in prop::collection::vec(-500i64..=15_000i64, 0..=5),
        encoded in any::<bool>(),
    ) {
        let outcomes: Vec<String> = (0..n_outcomes).map(|i| format!("Out{i}")).collect();
        let prices: Vec<String> = price_bps
            .iter()
            .take(n_prices)
            .map(|&b| Decimal::new(b, 4).to_string())
            .collect();
        let payload = if encoded {
            let o_str = serde_json::to_string(&outcomes).unwrap();
            let p_str = serde_json::to_string(&prices).unwrap();
            serde_json::json!({
                "events": [{
                    "id": "ev-prop",
                    "title": "Prop Event",
                    "markets": [{
                        "id": "m-prop",
                        "outcomes": o_str,
                        "outcomePrices": p_str
                    }]
                }]
            })
        } else {
            serde_json::json!({
                "events": [{
                    "id": "ev-prop",
                    "title": "Prop Event",
                    "markets": [{
                        "id": "m-prop",
                        "outcomes": outcomes,
                        "outcomePrices": prices
                    }]
                }]
            })
        };
        let bytes = serde_json::to_vec(&payload).unwrap();
        let cards = decode_events_page_json(&bytes).unwrap();
        prop_assert_eq!(cards.len(), 1);
        for opt in &cards[0].options {
            if let Some(p) = opt.probability {
                prop_assert!(p >= Decimal::ZERO && p <= Decimal::ONE);
            }
        }
    }

    #[test]
    fn prop_series_book_streaming_matches_best_bid_ask(
        bids in prop::collection::vec((-100i64..=12_000i64, -10i64..=500i64), 0..16),
        asks in prop::collection::vec((-100i64..=12_000i64, -10i64..=500i64), 0..16),
    ) {
        let bid_json: Vec<serde_json::Value> = bids
            .iter()
            .map(|&(p, s)| serde_json::json!({"price": Decimal::new(p, 4).to_string(), "size": s.to_string()}))
            .collect();
        let ask_json: Vec<serde_json::Value> = asks
            .iter()
            .map(|&(p, s)| serde_json::json!({"price": Decimal::new(p, 4).to_string(), "size": s.to_string()}))
            .collect();
        let frame = serde_json::json!({
            "event_type": "book",
            "asset_id": "tok-p",
            "timestamp": "1713398400000",
            "bids": bid_json,
            "asks": ask_json,
        })
        .to_string();

        let legs = [leg_ref("e", "m", "tok-p")];
        let mut leg_index = AHashMap::new();
        leg_index.insert(SmolStr::new_static("tok-p"), 0);
        let res = decode_series_updates(&frame, &legs, &leg_index);

        let expected_bid = bids
            .iter()
            .filter(|&&(p, s)| (0..=10_000).contains(&p) && s > 0)
            .map(|&(p, _)| Decimal::new(p, 4))
            .max();
        let expected_ask = asks
            .iter()
            .filter(|&&(p, s)| (0..=10_000).contains(&p) && s > 0)
            .map(|&(p, _)| Decimal::new(p, 4))
            .min();
        let expected = midpoint_probability(expected_bid, expected_ask);
        match expected {
            Some(prob) => {
                prop_assert_eq!(res.len(), 1);
                prop_assert_eq!(res[0].points[0].probability, prob);
            }
            None => prop_assert!(res.is_empty()),
        }
    }

    #[test]
    fn prop_v2_price_history_fast_and_serde_equivalence(
        points in prop::collection::vec((1_700_000_000i64..=1_700_050_000i64, 0i64..=10_000i64), 0..24),
    ) {
        let mut compact = String::from(r#"{"data":["#);
        let mut spaced = String::from(r#"{ "extra": 1, "data": ["#);
        for (i, &(ts, bps)) in points.iter().enumerate() {
            if i > 0 {
                compact.push(',');
                spaced.push(',');
            }
            let prob = Decimal::new(bps, 4);
            let entry = format!(r#"{{"timestamp":{ts},"price":{prob},"resolution_seconds":60}}"#);
            compact.push_str(&entry);
            spaced.push_str(&entry);
        }
        compact.push_str(
            r#"],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
        );
        spaced.push_str(
            r#"], "pagination": {"limit":10000,"offset":0,"has_more":false,"next_cursor":null} }"#,
        );
        let fast = decode_price_history_json(compact.as_bytes()).unwrap();
        let serde_res = decode_price_history_json(spaced.as_bytes()).unwrap();
        prop_assert_eq!(fast, serde_res);
    }
}

#[test]
fn clob_v2_fast_path_and_streaming_edge_cases() {
    let fast_sorted = decode_price_history_json(
        br#"{"data":[{"timestamp":1700000000,"price":0.25,"resolution_seconds":60},{"timestamp":1700000060,"price":1,"resolution_seconds":0}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert_eq!(fast_sorted.len(), 2);
    assert_eq!(fast_sorted[0].probability, Decimal::new(25, 2));
    assert_eq!(fast_sorted[1].probability, Decimal::ONE);

    let fast_unsorted = decode_price_history_json(
        br#"{"data":[{"timestamp":1700000120,"price":0.7,"resolution_seconds":60},{"timestamp":1700000060,"price":0.3,"resolution_seconds":60},{"timestamp":1700000060,"price":0.3,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert_eq!(fast_unsorted.len(), 2);
    assert_eq!(fast_unsorted[0].probability, Decimal::new(3, 1));
    assert_eq!(fast_unsorted[1].probability, Decimal::new(7, 1));

    let fast_empty = decode_price_history_json(
        br#"{"data":[],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert!(fast_empty.is_empty());

    let sci_fallback = decode_price_history_json(
        br#"{"data":[{"timestamp":1700000000,"price":1e-2,"resolution_seconds":60},{"timestamp":1700000060,"price":0.1234567890123456789,"resolution_seconds":60},{"timestamp":1700000120,"price":1.2,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert_eq!(sci_fallback.len(), 2);
    assert_eq!(sci_fallback[0].probability, Decimal::new(1, 2));

    let overflow_ts = decode_price_history_json(
        br#"{"data":[{"timestamp":999999999999999999,"price":0.5,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#,
    )
    .unwrap();
    assert!(overflow_ts.is_empty());

    assert!(decode_price_history_json(br#"{"data":[{"price":0.5}]}"#).is_err());
    assert!(decode_price_history_json(br#"{"data":[{"timestamp":1700000000}]}"#).is_err());
    for invalid_json in [
        br#"{"data":[{"timestamp":1700000000,"price":.5,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":1700000000,"price":1.,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":1700000000,"price":0.,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":1700000000,"price":00.5,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":01700000000,"price":0.5,"resolution_seconds":60}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":1700000000,"price":0.5,"resolution_seconds":060}],"pagination":{"limit":10000,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
        br#"{"data":[{"timestamp":1700000000,"price":0.5,"resolution_seconds":60}],"pagination":{"limit":010,"offset":0,"has_more":false,"next_cursor":null}}"#.as_slice(),
    ] {
        assert!(matches!(
            decode_price_history_json(invalid_json),
            Err(MarketError::Protocol { .. })
        ));
    }

    let leg = leg_ref("e1", "m1", "tok1");
    let trades_asc = decode_trades_json(
        br#"{"extra":true,"data":[{"proxy_wallet":"0x1","token_id":"tok1","price":0.4,"size":5,"side":"BUY","timestamp":1700000000,"transaction_hash":"0x1"},{"proxy_wallet":"0x2","token_id":"tok1","price":0.6,"size":5,"side":"SELL","timestamp":1700000100,"transaction_hash":"0x2"}],"pagination":{"limit":10,"offset":0,"has_more":false,"next_cursor":null}}"#,
        &leg,
        10,
    )
    .unwrap();
    assert_eq!(trades_asc.len(), 2);
    assert_eq!(trades_asc[0].trade_id.as_str(), "0x2");
    assert_eq!(trades_asc[1].trade_id.as_str(), "0x1");

    let trades_desc = decode_trades_json(
        br#"{"data":[{"token_id":"tok1","price":0.6,"size":5,"side":"SELL","timestamp":1700000100,"transaction_hash":"0x2"},{"token_id":"tok1","price":0.4,"size":5,"side":"BUY","timestamp":1700000000,"transaction_hash":"0x1"}]}"#,
        &leg,
        10,
    )
    .unwrap();
    assert_eq!(trades_desc.len(), 2);
    assert_eq!(trades_desc[0].trade_id.as_str(), "0x2");

    let trades_unsorted_and_edge = decode_trades_json(
        br#"{"data":[
            {"token_id":"tok1","price":0.5,"size":2,"side":"BUY","timestamp":1700000050,"transaction_hash":"0xmid"},
            {"token_id":"tok1","price":0.1234567890123456,"size":0.1234567890123456,"side":"BUY","timestamp":1700000200,"transaction_hash":"0xhi_scale"},
            {"token_id":"tok1","price":"0.25","size":"4","side":"SELL","timestamp":1700000010,"transaction_hash":"0xquoted"},
            {"token_id":"tok1","price":1e-2,"size":1e2,"side":"BUY","timestamp":1700000090,"transaction_hash":"0xsci"},
            {"token_id":"tok1","price":0.5,"side":"BUY","timestamp":1700000030,"transaction_hash":"0xnosize"},
            {"price":0.5,"size":2,"side":"BUY","timestamp":1700000040,"transaction_hash":"0xnotok"}
        ]}"#,
        &leg,
        10,
    )
    .unwrap();
    assert_eq!(trades_unsorted_and_edge.len(), 4);
    assert_eq!(trades_unsorted_and_edge[0].trade_id.as_str(), "0xhi_scale");
    assert_eq!(trades_unsorted_and_edge[1].trade_id.as_str(), "0xsci");
    assert_eq!(trades_unsorted_and_edge[1].notional, Decimal::ONE);
    assert_eq!(trades_unsorted_and_edge[2].trade_id.as_str(), "0xmid");
    assert_eq!(trades_unsorted_and_edge[3].trade_id.as_str(), "0xquoted");
    assert_eq!(trades_unsorted_and_edge[3].notional, Decimal::ONE);
}

#[tokio::test]
async fn gamma_v1_v2_oracle_status_keyset_sorts_and_enriched_fields_loopback() {
    let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let queries_ref = Arc::clone(&seen_queries);
    let handler: HttpHandler = Arc::new(move |path, query, _body| {
        let q = query.unwrap_or_default();
        queries_ref.lock().push(format!("{path}?{q}"));
        match path.as_str() {
            "/events/keyset" if q.contains("parent_event_id=") => {
                (StatusCode::OK, r#"{"events":[]}"#.to_owned())
            }
            "/events/keyset" => (
                StatusCode::OK,
                r#"{"events":[
                    {
                        "id": "ev-v2-single",
                        "slug": "nba-mem-lac-2026-12-26",
                        "title": "Grizzlies vs Clippers",
                        "volume": 3282885.5,
                        "volume24hr": 3273019.25,
                        "liquidity": 2571916.5,
                        "openInterest": 2547113.75,
                        "endDate": "2026-12-27T03:30:00Z",
                        "tags": [
                            {"id":"1","label":"Sports","slug":"sports"},
                            {"id":"745","label":"NBA","slug":"nba"},
                            {"id":"746","label":"nba","slug":"nba-dup"},
                            {"id":"2","slug":"games"},
                            {"id":"3","label":"T3"},
                            {"id":"4","label":"T4"},
                            {"id":"5","label":"T5"},
                            {"id":"6","label":"T6"}
                        ],
                        "markets": [{
                            "id": "m-v2-1",
                            "version": "v2",
                            "resolutionStatus": "active",
                            "umaResolutionStatuses": "[]",
                            "active": true,
                            "closed": false,
                            "bestBid": 0.61,
                            "bestAsk": 0.63,
                            "oneDayPriceChange": 0.125,
                            "orderPriceMinTickSize": 0.001,
                            "outcomes": "[\"Yes\",\"No\"]",
                            "outcomePrices": "[\"0.62\",\"0.38\"]",
                            "positionIds": "[\"p1\",\"p2\"]"
                        }]
                    },
                    {
                        "id": "ev-v1-disputed",
                        "slug": "bad slug/with spaces",
                        "title": "Disputed Event",
                        "volume": 1000,
                        "markets": [
                            {
                                "id": "m-d1",
                                "version": "v1",
                                "active": true,
                                "closed": false,
                                "openInterest": 400.5,
                                "umaResolutionStatuses": "[\"proposed\",\"disputed\"]",
                                "bestBid": 0.70,
                                "bestAsk": 0.60,
                                "spread": 0.02,
                                "oneDayPriceChange": -0.05,
                                "outcomes": ["Yes", "No"],
                                "outcomePrices": ["0.55", "0.45"]
                            },
                            {
                                "id": "m-d2",
                                "version": "v2",
                                "resolutionStatus": "resolved",
                                "active": true,
                                "closed": true,
                                "openInterest": 100.5,
                                "outcomes": ["Yes", "No"],
                                "outcomePrices": ["1", "0"]
                            }
                        ]
                    },
                    {
                        "id": "ev-3leg",
                        "title": "Three Way",
                        "markets": [{
                            "id": "m-3",
                            "version": "v2",
                            "resolutionStatus": "proposed",
                            "umaResolutionStatuses": "[broken",
                            "oneDayPriceChange": 0.03,
                            "outcomes": ["A", "B", "C"],
                            "outcomePrices": ["0.5", "0.3", "0.2"]
                        }]
                    }
                ],"next_cursor":null}"#
                    .to_owned(),
            ),
            "/events/ev-v2-detail" => (
                StatusCode::OK,
                r#"{
                    "id": "ev-v2-detail",
                    "slug": "nba-phx-dal-2026-12-26",
                    "title": "Suns vs Mavericks",
                    "volume": 1763612.0,
                    "volume24hr": 1737762.5,
                    "liquidity": 16287.2,
                    "tags": [{"id":"1","label":"Sports","slug":"sports"},{"id":"745","label":"NBA","slug":"nba"}],
                    "markets": [
                        {
                            "id": "m-res-v2",
                            "version": "v2",
                            "resolutionStatus": "resolved",
                            "active": true,
                            "closed": true,
                            "closedTime": "2026-12-27 03:56:41.122916+00",
                            "endDate": "2026-12-27T01:00:00Z",
                            "openInterest": 12000.5,
                            "bestBid": 0.999,
                            "bestAsk": 1.0,
                            "spread": 0.001,
                            "oneDayPriceChange": 0.2545,
                            "orderPriceMinTickSize": 0.001,
                            "outcomes": ["Suns", "Mavericks"],
                            "outcomePrices": ["1", "0"],
                            "positionIds": ["pos-suns", "pos-mavs"]
                        },
                        {
                            "id": "m-disp-v1",
                            "version": "v1",
                            "umaResolutionStatus": "disputed",
                            "active": false,
                            "closed": true,
                            "closedTime": "2026-02-03 07:51:36+00",
                            "openInterest": 500.25,
                            "outcomes": ["Yes", "No"],
                            "outcomePrices": ["0.5", "0.5"],
                            "clobTokenIds": ["tok-y", "tok-n"]
                        }
                    ]
                }"#
                .to_owned(),
            ),
            _ => (StatusCode::NOT_FOUND, String::new()),
        }
    });

    let addr = spawn_http_server(handler).await;
    let base = format_smolstr!("http://{addr}");
    let adapter = PolymarketAdapter::with_endpoints(PolymarketEndpoints {
        gamma_http: base.clone(),
        clob_http: base.clone(),
        data_http: base,
        clob_ws: SmolStr::new_static("ws://127.0.0.1:1/ws/market"),
    });
    let (ctx, _tr) = make_ctx(ReconnectPolicy::default());

    for (sort, expected_fragment) in [
        (
            PredictionEventsSort::Volume24h,
            "order=volume24hr&ascending=false",
        ),
        (
            PredictionEventsSort::Liquidity,
            "order=liquidity&ascending=false",
        ),
        (
            PredictionEventsSort::OpenInterest,
            "order=openInterest&ascending=false",
        ),
        (
            PredictionEventsSort::EndTime,
            "order=endDate&ascending=true",
        ),
        (
            PredictionEventsSort::Change24h,
            "order=volume24hr&ascending=false",
        ),
        (
            PredictionEventsSort::Spread,
            "order=volume24hr&ascending=false",
        ),
        (
            PredictionEventsSort::ImpliedApy,
            "order=volume24hr&ascending=false",
        ),
    ] {
        let page = adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    sort,
                    cursor: None,
                    page_size: 10,
                },
            )
            .await
            .unwrap();
        assert_eq!(page.events.len(), 3);
        let last_q = seen_queries.lock().last().cloned().unwrap();
        assert!(last_q.contains(expected_fragment), "query={last_q}");
        if sort == PredictionEventsSort::EndTime {
            assert!(last_q.contains("end_date_min="), "query={last_q}");
        }
    }

    let page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Polymarket,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();

    let c0 = &page.events[0];
    assert_eq!(c0.oracle_status, PredictionOracleStatus::Active);
    assert_eq!(c0.volume_24h, Some(Decimal::new(327301925, 2)));
    assert_eq!(c0.open_interest, Some(Decimal::new(254711375, 2)));
    assert_eq!(c0.best_bid, Some(Decimal::new(61, 2)));
    assert_eq!(c0.best_ask, Some(Decimal::new(63, 2)));
    assert_eq!(c0.spread, Some(Decimal::new(2, 2)));
    assert_eq!(c0.change_24h, Some(Decimal::new(125, 3)));
    assert_eq!(c0.options[0].change_24h, Some(Decimal::new(125, 3)));
    assert_eq!(c0.options[1].change_24h, Some(Decimal::new(-125, 3)));
    assert_eq!(c0.tags.len(), 6);
    assert_eq!(c0.tags[0].as_str(), "Sports");
    assert_eq!(c0.tags[1].as_str(), "NBA");
    assert_eq!(c0.tags[2].as_str(), "games");

    let c1 = &page.events[1];
    assert_eq!(c1.oracle_status, PredictionOracleStatus::Disputed);
    assert_eq!(c1.open_interest, Some(Decimal::new(501, 0)));
    assert_eq!(c1.best_bid, None);
    assert_eq!(c1.best_ask, None);
    assert_eq!(c1.spread, Some(Decimal::new(2, 2)));
    assert_eq!(c1.change_24h, Some(Decimal::new(-5, 2)));

    let c2 = &page.events[2];
    assert_eq!(c2.oracle_status, PredictionOracleStatus::Proposed);
    assert_eq!(c2.options[0].change_24h, Some(Decimal::new(3, 2)));
    assert_eq!(c2.options[1].change_24h, None);
    assert_eq!(c2.options[2].change_24h, None);

    let detail = adapter
        .prediction_event(&ctx, event_ref("ev-v2-detail"))
        .await
        .unwrap();
    assert_eq!(
        detail.external_url.as_deref(),
        Some("https://polymarket.com/event/nba-phx-dal-2026-12-26")
    );
    assert_eq!(detail.oracle_status, PredictionOracleStatus::Disputed);
    assert_eq!(detail.open_interest, Some(Decimal::new(1250075, 2)));
    assert!(detail.close_time.is_some());
    assert_eq!(
        detail.tags,
        vec![SmolStr::new_static("Sports"), SmolStr::new_static("NBA")]
    );

    let dm0 = &detail.markets[0];
    assert_eq!(dm0.status, PredictionMarketStatus::Resolved);
    assert_eq!(dm0.oracle_status, PredictionOracleStatus::Resolved);
    assert_eq!(dm0.resolved_outcome.as_deref(), Some("Suns"));
    assert_eq!(dm0.tick_size, Some(Decimal::new(1, 3)));
    assert_eq!(dm0.best_bid, Some(Decimal::new(999, 3)));
    assert_eq!(dm0.best_ask, Some(Decimal::ONE));
    assert_eq!(dm0.change_24h, Some(Decimal::new(2545, 4)));
    assert!(dm0.close_time.is_some());

    let dm1 = &detail.markets[1];
    assert_eq!(dm1.status, PredictionMarketStatus::Closed);
    assert_eq!(dm1.oracle_status, PredictionOracleStatus::Disputed);
    assert!(dm1.close_time.is_some());

    assert!(parse_iso_timestamp("2026-12-27 03:56:41.122916+00").is_some());
    assert!(parse_iso_timestamp("2026-02-03 07:51:36+00").is_some());
    assert!(parse_iso_timestamp("2026-02-03 07:51:36-05").is_some());
}
