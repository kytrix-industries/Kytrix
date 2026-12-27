use std::{
    borrow::Cow,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use bytes::Bytes;
use config::{
    hub::VenuesSnapshot,
    schema::{OkxRegion, VenueSettings},
    secret::InMemorySecretStore,
};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::UnixMillis,
};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use market_model::{
    error::MarketError,
    instrument::{InstrumentKind, ListingKey, ListingStatus, QuantityKind},
    market::{
        Adjustment, CandleQuery, PositionSide, StatisticsTimeFrame, StatsQuery, TimeFrame,
        TradeSide,
    },
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{CapabilityId, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute, venue_descriptor},
};
use market_runtime::{
    adapter::{MarketFeedAdapter, PerpStatsAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    hub::MarketHub,
    ws_pool::{KeepaliveSpec, ReconnectPolicy, WsConnectionPool},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::{Mutex, mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    ws::{Utf8Bytes, WsMessage},
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::{OkxAdapter, build_candles_url, decode_candles_for_scope},
    dto::{
        OkxBookAction, OkxBookLevels, OkxFundingRateDto, OkxInstrumentDto, OkxLiquidationDetailDto,
        OkxLiquidationDto, OkxMarkPriceDto, OkxOpenInterestWire, OkxPublicOpenInterestDto,
        OkxRatioWire, OkxRestBookWire, OkxSpotCandleWire, OkxSwapCandleWire, OkxTakerVolumeWire,
        OkxTickerDto, OkxTradeWire, OkxWsBookWire, StrUnixMillis,
    },
    endpoints::{
        CatalogIndex, OKX_EU_HTTP, OKX_EU_WS, OKX_GLOBAL_HTTP, OKX_GLOBAL_WS,
        OKX_HEARTBEAT_RESPONSE_TIMEOUT, OKX_ORDER_BOOK_MAX_DEPTH, OKX_ROUTE_KEY, OKX_US_AU_HTTP,
        OKX_US_AU_WS, OkxEndpoints, OkxScope, okx_bar, okx_heartbeat, okx_stats_period,
        parse_scope, require_swap_scope, resolve_listing_inst_id, resolve_swap_inst_id,
        scope_capabilities, validate_adjustment, validate_depth,
    },
    http::{
        OkxRateLimits, decode_okx_response, fetch_okx_body_with_profile, map_okx_code,
        map_transport_error, parse_http_date_millis, standard_http_profile, validate_okx_http,
    },
    parse::{
        compute_funding_interval_hours, ensure_ascending_by_key, parse_candle_slice,
        parse_funding_rate, parse_instrument, parse_liquidation, parse_mark_price,
        parse_perp_snapshot, parse_public_open_interest, parse_rest_book, parse_ticker,
        parse_ws_book,
    },
    ws::{
        BookPumpConfig, BookStep, OkxBookTracker, OkxWsDecode, OkxWsFilter, OkxWsTarget,
        TextFrameControl, connect_ws, decode_okx_ws_push, drive_book_stream, drive_text_stream,
        okx_ws_matches_filter, subscribe_session,
    },
};

fn test_context(
    region: OkxRegion,
) -> (
    VenueContext,
    watch::Sender<Arc<VenuesSnapshot>>,
    Arc<TransportHub>,
) {
    let runtime = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        runtime.clone(),
        Arc::clone(&transport),
        ReconnectPolicy {
            initial_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(50),
            max_attempts: Some(3),
        },
    ));
    let settings = VenueSettings {
        okx_region: region,
        ..VenueSettings::default()
    };
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings,
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let ctx = VenueContext {
        runtime,
        transport: Arc::clone(&transport),
        ws_pool,
        venues_config: venues_rx,
        secrets: Arc::new(InMemorySecretStore::new()),
    };
    (ctx, venues_tx, transport)
}

fn spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Okx, OKX_SPOT)
}

fn swap_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Okx, OKX_SWAP)
}

fn spot_listing(sym: &str) -> ListingKey {
    ListingKey::new(spot_route(), sym)
}

fn swap_listing(sym: &str) -> ListingKey {
    ListingKey::new(swap_route(), sym)
}

fn s(val: &str) -> SmolStr {
    SmolStr::new(val)
}

fn c(val: &'static str) -> Cow<'static, str> {
    Cow::Borrowed(val)
}

fn d(val: &str) -> Decimal {
    Decimal::from_str_exact(val).unwrap()
}

fn base_spot_instrument() -> OkxInstrumentDto<'static> {
    OkxInstrumentDto {
        inst_id: c("BTC-USDT"),
        base_ccy: c("BTC"),
        quote_ccy: c("USDT"),
        settle_ccy: c(""),
        tick_sz: c("0.1"),
        lot_sz: c("0.0001"),
        ct_val: c(""),
        ct_mult: c(""),
        ct_type: c(""),
        uly: c(""),
        inst_family: c(""),
        state: c("live"),
    }
}

fn base_swap_instrument() -> OkxInstrumentDto<'static> {
    OkxInstrumentDto {
        inst_id: c("BTC-USDT-SWAP"),
        base_ccy: c(""),
        quote_ccy: c(""),
        settle_ccy: c("USDT"),
        tick_sz: c("0.1"),
        lot_sz: c("0.01"),
        ct_val: c("0.01"),
        ct_mult: c("1"),
        ct_type: c("linear"),
        uly: c("BTC-USDT"),
        inst_family: c("BTC-USDT"),
        state: c("live"),
    }
}

async fn spawn_okx_http_server(
    captured_queries: Arc<Mutex<Vec<String>>>,
    history_mode: Arc<AtomicUsize>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let queries = Arc::clone(&captured_queries);
            let mode = Arc::clone(&history_mode);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let queries = Arc::clone(&queries);
                            let mode = Arc::clone(&mode);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().unwrap_or("").to_owned();
                                if req.method() != http::Method::HEAD {
                                    queries.lock().await.push(format!("{path}?{query}"));
                                }

                                let (status, body) = match path.as_str() {
                                    "/api/v5/public/instruments" if query.contains("instType=SPOT") => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT","baseCcy":"BTC","quoteCcy":"USDT","settleCcy":"","tickSz":"0.1","lotSz":"0.0001","state":"live"},
                                            {"instId":"TEST-USDT","baseCcy":"TEST","quoteCcy":"USDT","tickSz":"0.1","lotSz":"0.0001","state":"test"}
                                        ]}"#,
                                    ),
                                    "/api/v5/public/instruments" if query.contains("instType=SWAP") => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","ctVal":"0.01","ctMult":"1","ctType":"linear","uly":"BTC-USDT","instFamily":"BTC-USDT","state":"live"},
                                            {"instId":"BTC-USD-SWAP","settleCcy":"BTC","tickSz":"0.1","lotSz":"1","ctVal":"100","ctMult":"1","ctType":"inverse","uly":"BTC-USD","instFamily":"","state":"live"},
                                            {"instId":"BAD-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"1","ctVal":"1","ctMult":"1","ctType":"quanto","uly":"BAD-USDT","instFamily":"BAD-USDT","state":"live"}
                                        ]}"#,
                                    ),
                                    "/api/v5/market/candles" => {
                                        if query.contains("instId=ERR-USDT") {
                                            (StatusCode::TOO_MANY_REQUESTS, r#"{"code":"50011","msg":"rate"}"#)
                                        } else if query.contains("instId=BADROW-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["bad","1","1","1","1","1","1","","1"]]}"#)
                                        } else if mode.load(Ordering::SeqCst) == 1 {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000060000","102","105","101","104","20","2040","","0"],
                                                    ["1700000000000","100","103","99","102","10","1010","1015","1"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/history-candles" => {
                                        if query.contains("instId=HISTERR-USDT") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "down")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1600000060000","51","52","50","51.5","5","255","","1"],
                                                    ["1600000000000","50","51","49","50.5","4","200","202","1"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/books" => {
                                        if query.contains("instId=EMPTY-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else if query.contains("instId=ERR-USDT") {
                                            (StatusCode::BAD_GATEWAY, "bad gw")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "seqId":9001,
                                                    "ts":"1700000000000",
                                                    "bids":[["100.5","2.5","0","3"]],
                                                    "asks":[["100.6","1.5","0","2"]]
                                                }]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/trades" => {
                                        if query.contains("instId=ERR-USDT") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[{"tradeId":"x","ts":"1700000000000","px":"1","sz":"1","side":"buy"}]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"tradeId":"202","ts":"1700000002000","px":"101.2","sz":"0.5","side":"sell"},
                                                    {"tradeId":"201","ts":"1700000001000","px":"101.0","sz":"1.2","side":"buy"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/ticker" => {
                                        if query.contains("instId=MISSING-USDT") {
                                            (StatusCode::OK, r#"{"code":"0","data":[]}"#)
                                        } else if query.contains("instId=ERR-USDT") {
                                            (StatusCode::BAD_GATEWAY, "err")
                                        } else if query.contains("instId=BTC-USDT-SWAP") {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "instId":"BTC-USDT-SWAP","ts":"1700000000000",
                                                    "open24h":"50000","high24h":"52000","low24h":"49000",
                                                    "last":"51000","vol24h":"1000","volCcy24h":"10"
                                                }]}"#,
                                            )
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[{
                                                    "instId":"BTC-USDT","ts":"1700000000000",
                                                    "open24h":"50000","high24h":"","low24h":"",
                                                    "last":"51000","vol24h":"25","volCcy24h":"1275000"
                                                }]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/market/tickers" => {
                                        if mode.load(Ordering::SeqCst) == 2 {
                                            (StatusCode::SERVICE_UNAVAILABLE, "down")
                                        } else if query.contains("instType=SWAP") {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"instId":"BTC-USDT-SWAP","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"90","last":"105","vol24h":"500","volCcy24h":"5"},
                                                    {"instId":"UNINDEXED-USDT-SWAP","ts":"1700000000000","open24h":"100","last":"105","vol24h":"500","volCcy24h":"5"},
                                                    {"instId":"BROKEN-SWAP","ts":"bad","open24h":"100","last":"105","vol24h":"500","volCcy24h":"5"}
                                                ]}"#,
                                            )
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    {"instId":"BTC-USDT","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"90","last":"105","vol24h":"20","volCcy24h":"2100"},
                                                    {"instId":"UNINDEXED-USDT","ts":"1700000000000","open24h":"100","last":"105","vol24h":"20","volCcy24h":"2100"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/contracts/open-interest-history" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["bad","1","2","3"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","200","2.5","125000"],
                                                    ["1700000300000","180","2.0",""]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract-top-trader"
                                    | "/api/v5/rubik/stat/contracts/long-short-position-ratio-contract-top-trader"
                                    | "/api/v5/rubik/stat/contracts/long-short-account-ratio-contract" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["1700000300000","bad"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","1.45"],
                                                    ["1700000300000","1.25"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/rubik/stat/taker-volume-contract" => {
                                        if query.contains("instId=ERR-USDT-SWAP") {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "err")
                                        } else if query.contains("instId=BADROW-USDT-SWAP") {
                                            (StatusCode::OK, r#"{"code":"0","data":[["1700000300000","bad","1"]]}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","data":[
                                                    ["1700000600000","120.5","250.25"],
                                                    ["1700000300000","90.0","110.0"]
                                                ]}"#,
                                            )
                                        }
                                    }
                                    _ => (StatusCode::NOT_FOUND, "not found"),
                                };

                                let resp = Response::builder()
                                    .status(status)
                                    .body(body.to_owned())
                                    .unwrap();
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
    tokio::spawn(async move {
        if let Ok((mut socket, _)) = listener.accept().await {
            let mut req_buf = [0u8; 512];
            let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut req_buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n{\"code\":\"0\"")
                .await;
            let _ = socket.shutdown().await;
        }
    });
    addr
}

type WsClients = Arc<Mutex<Vec<(String, mpsc::UnboundedSender<Frame>)>>>;

async fn spawn_okx_ws_server(
    received_frames: Arc<Mutex<Vec<(String, String)>>>,
) -> (SocketAddr, mpsc::UnboundedSender<(String, Frame)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<(String, Frame)>();
    let clients: WsClients = Arc::new(Mutex::new(Vec::new()));
    let clients_for_fanout = Arc::clone(&clients);

    tokio::spawn(async move {
        while let Some((target_path, frame)) = push_rx.recv().await {
            let mut guard = clients_for_fanout.lock().await;
            guard.retain(|(path, tx)| {
                if *path == target_path {
                    tx.send(frame.clone()).is_ok()
                } else {
                    !tx.is_closed()
                }
            });
        }
    });

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let rec = Arc::clone(&received_frames);
            let clients = Arc::clone(&clients);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let rec = Arc::clone(&rec);
                            let clients = Arc::clone(&clients);
                            async move {
                                let path = req.uri().path().to_owned();
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Frame>();
                                    clients.lock().await.push((path.clone(), out_tx));
                                    loop {
                                        tokio::select! {
                                            Some(out_frame) = out_rx.recv() => {
                                                if ws.send(out_frame).await.is_err() {
                                                    break;
                                                }
                                            }
                                            incoming = ws.next() => {
                                                let Some(frame) = incoming else {
                                                    break;
                                                };
                                                match frame.opcode() {
                                                    OpCode::Text => {
                                                        let text = String::from_utf8_lossy(frame.payload()).into_owned();
                                                        rec.lock().await.push((path.clone(), text.clone()));
                                                        if text == "ping" {
                                                            let _ = ws.send(Frame::text("pong")).await;
                                                        }
                                                    }
                                                    OpCode::Close => break,
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });

    (addr, push_tx)
}

async fn wait_for_frame(
    frames: &Arc<Mutex<Vec<(String, String)>>>,
    path: &str,
    needle: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Some(found) = frames
            .lock()
            .await
            .iter()
            .find(|(p, msg)| p == path && msg.contains(needle))
            .map(|(_, msg)| msg.clone())
        {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for ws frame on {path} containing {needle}");
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), stream.recv()).await
            && let StreamEvent::Item(item) = ev
        {
            return item;
        }
    }
    panic!("timed out waiting for stream item");
}

#[tokio::test]
async fn endpoints_regions_routes_timeframes_and_validators() {
    let global = OkxEndpoints::for_region(OkxRegion::Global);
    assert_eq!(global.http_origin, OKX_GLOBAL_HTTP);
    assert_eq!(global.ws_origin, OKX_GLOBAL_WS);
    assert_eq!(global.ws_public_url(), "wss://ws.okx.com/ws/v5/public");
    assert_eq!(global.ws_business_url(), "wss://ws.okx.com/ws/v5/business");

    let us_au = OkxEndpoints::for_region(OkxRegion::UnitedStatesAustralia);
    assert_eq!(us_au.http_origin, OKX_US_AU_HTTP);
    assert_eq!(us_au.ws_origin, OKX_US_AU_WS);

    let eu = OkxEndpoints::for_region(OkxRegion::Europe);
    assert_eq!(eu.http_origin, OKX_EU_HTTP);
    assert_eq!(eu.ws_origin, OKX_EU_WS);

    let custom = OkxEndpoints::new("http://127.0.0.1:8080/", "ws://127.0.0.1:8080/");
    let custom_copy = custom.clone();
    assert_eq!(
        custom_copy,
        OkxEndpoints::new("http://127.0.0.1:8080/", "ws://127.0.0.1:8080/")
    );
    assert_ne!(custom_copy, global);
    assert_eq!(
        custom.http_url("/api/v5/test", &[]).unwrap().as_str(),
        "http://127.0.0.1:8080/api/v5/test"
    );
    assert_eq!(
        custom
            .http_url("/api/v5/test", &[("a", "1"), ("b", "2")])
            .unwrap()
            .as_str(),
        "http://127.0.0.1:8080/api/v5/test?a=1&b=2"
    );
    assert_eq!(custom.ws_public_url(), "ws://127.0.0.1:8080/ws/v5/public");
    assert_eq!(
        custom.ws_business_url(),
        "ws://127.0.0.1:8080/ws/v5/business"
    );

    let bad = OkxEndpoints::new("://bad-url", "://bad-ws");
    assert!(matches!(
        bad.http_url("/x", &[]),
        Err(MarketError::InvalidRequest { .. })
    ));

    let (ctx, venues_tx, _transport) = test_context(OkxRegion::Global);
    let default_adapter = OkxAdapter::default();
    assert_eq!(default_adapter.venue_id(), VenueId::Okx);
    assert!(default_adapter.market_feed().is_some());
    assert!(default_adapter.perp_stats().is_some());
    assert!(default_adapter.prediction_feed().is_none());
    assert!(default_adapter.hyperliquid_wallet().is_none());
    assert_eq!(default_adapter.resolve_endpoints(&ctx), global);

    for (region, expected) in [
        (OkxRegion::UnitedStatesAustralia, us_au),
        (OkxRegion::Europe, eu),
        (OkxRegion::Global, global),
    ] {
        venues_tx
            .send(Arc::new(VenuesSnapshot {
                settings: VenueSettings {
                    okx_region: region,
                    ..VenueSettings::default()
                },
                generation: 2,
                longbridge_credentials_generation: 1,
                kalshi_credentials_generation: 1,
            }))
            .unwrap();
        assert_eq!(default_adapter.resolve_endpoints(&ctx), expected);
    }

    let injected = OkxAdapter::with_endpoints(custom.clone());
    assert_eq!(injected.resolve_endpoints(&ctx), custom);

    let desc = venue_descriptor(VenueId::Okx);
    assert_eq!(desc.scopes[0].scope, OKX_SPOT);
    assert_eq!(desc.scopes[1].scope, OKX_SWAP);
    assert_eq!(
        scope_capabilities(OkxScope::Spot),
        desc.scopes[0].capabilities
    );
    assert_eq!(
        scope_capabilities(OkxScope::Swap),
        desc.scopes[1].capabilities
    );

    let spot = spot_route();
    let swap = swap_route();
    let wrong_venue = VenueRoute::new_static(VenueId::Binance, OKX_SPOT);
    let wrong_scope = VenueRoute::new_static(VenueId::Okx, "margin");

    assert!(parse_scope(&spot).is_ok());
    assert!(parse_scope(&swap).is_ok());
    assert!(matches!(
        parse_scope(&wrong_venue),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        parse_scope(&wrong_scope),
        Err(MarketError::InvalidRequest { .. })
    ));

    assert!(require_swap_scope(&swap, CapabilityId::ForceOrder).is_ok());
    assert_eq!(
        require_swap_scope(&spot, CapabilityId::ForceOrder),
        Err(MarketError::unsupported_capability(
            spot.clone(),
            CapabilityId::ForceOrder,
        ))
    );
    assert!(require_swap_scope(&wrong_venue, CapabilityId::ForceOrder).is_err());

    assert_eq!(
        default_adapter.supported_timeframes(&spot).unwrap().len(),
        16
    );
    assert_eq!(
        default_adapter.supported_timeframes(&swap).unwrap().len(),
        16
    );
    assert!(default_adapter.supported_timeframes(&wrong_scope).is_err());

    assert_eq!(
        default_adapter.supported_adjustments(&spot).unwrap(),
        vec![Adjustment::None]
    );
    assert!(default_adapter.supported_adjustments(&wrong_venue).is_err());

    assert_eq!(
        default_adapter.order_book_depth(&spot).unwrap(),
        OKX_ORDER_BOOK_MAX_DEPTH
    );
    assert!(default_adapter.order_book_depth(&wrong_scope).is_err());

    assert!(validate_adjustment(Adjustment::None).is_ok());
    assert!(validate_adjustment(Adjustment::Forward).is_err());

    assert!(validate_depth(0).is_err());
    assert_eq!(validate_depth(5).unwrap(), 5);
    assert_eq!(validate_depth(999).unwrap(), 400);

    let expected_bars = [
        (TimeFrame::Minute1, "1m"),
        (TimeFrame::Minute3, "3m"),
        (TimeFrame::Minute5, "5m"),
        (TimeFrame::Minute15, "15m"),
        (TimeFrame::Minute30, "30m"),
        (TimeFrame::Hour1, "1H"),
        (TimeFrame::Hour2, "2H"),
        (TimeFrame::Hour4, "4H"),
        (TimeFrame::Hour6, "6H"),
        (TimeFrame::Hour12, "12H"),
        (TimeFrame::Day1, "1D"),
        (TimeFrame::Day2, "2D"),
        (TimeFrame::Day3, "3D"),
        (TimeFrame::Week1, "1W"),
        (TimeFrame::Month1, "1M"),
        (TimeFrame::Month3, "3M"),
    ];
    for (tf, bar) in expected_bars {
        assert_eq!(okx_bar(tf).unwrap(), bar);
    }
    assert!(okx_bar(TimeFrame::Second1).is_err());
    assert!(okx_bar(TimeFrame::Hour8).is_err());
    assert!(okx_bar(TimeFrame::Quarter1).is_err());

    let expected_periods = [
        (StatisticsTimeFrame::Minute5, "5m"),
        (StatisticsTimeFrame::Minute15, "15m"),
        (StatisticsTimeFrame::Minute30, "30m"),
        (StatisticsTimeFrame::Hour1, "1H"),
        (StatisticsTimeFrame::Hour2, "2H"),
        (StatisticsTimeFrame::Hour4, "4H"),
        (StatisticsTimeFrame::Hour6, "6H"),
        (StatisticsTimeFrame::Hour12, "12H"),
        (StatisticsTimeFrame::Day1, "1D"),
    ];
    for (tf, period) in expected_periods {
        assert_eq!(okx_stats_period(tf), period);
    }

    let hb: KeepaliveSpec = okx_heartbeat();
    assert_eq!(hb.interval, Duration::from_secs(20));
    assert!(!hb.send_while_active);
    assert_eq!(hb.payload, WsMessage::Text(Utf8Bytes::from_static("ping")));
    assert_eq!(
        hb.expect_response,
        Some(WsMessage::Text(Utf8Bytes::from_static("pong")))
    );
    assert_eq!(hb.response_timeout, Some(OKX_HEARTBEAT_RESPONSE_TIMEOUT));
}

#[test]
fn symbol_resolution_and_catalog_index() {
    let spot = spot_route();
    let swap = swap_route();
    let wrong_venue = VenueRoute::new_static(VenueId::Binance, OKX_SPOT);

    let empty_catalog = ArcSwap::from_pointee(CatalogIndex::default());
    assert!(
        resolve_listing_inst_id(&empty_catalog, &spot_listing("BTC/USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Spot) && id == "BTC-USDT")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &spot_listing("btc/usdt"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Spot) && id == "BTC-USDT")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &swap_listing("BTC/USDT:USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Swap) && id == "BTC-USDT-SWAP")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &swap_listing("btc/usdt:usdt"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Swap) && id == "BTC-USDT-SWAP")
    );
    assert!(
        resolve_listing_inst_id(&empty_catalog, &swap_listing("BTC/USD:BTC"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Swap) && id == "BTC-USD-SWAP")
    );
    for bad_spot in [
        "   ",
        "BTC-USDT",
        "/USDT",
        "BTC/",
        "BTC/USDT:USDT",
        "A/B/C",
        "BTC /USDT",
    ] {
        assert!(resolve_listing_inst_id(&empty_catalog, &spot_listing(bad_spot)).is_err());
    }
    for bad_swap in [
        "",
        "BTC-USDT-SWAP",
        "BTC/USDT",
        "/USDT:USDT",
        "BTC/:USDT",
        "BTC/USDT:",
        "BTC/USDT:USDT-261225",
        "BTC/USDT:A:B",
    ] {
        assert!(resolve_listing_inst_id(&empty_catalog, &swap_listing(bad_swap)).is_err());
    }
    assert!(
        resolve_listing_inst_id(&empty_catalog, &ListingKey::new(wrong_venue, "BTC/USDT")).is_err()
    );

    assert_eq!(
        resolve_swap_inst_id(
            &empty_catalog,
            &swap_listing("BTC/USDT:USDT"),
            CapabilityId::OpenInterest
        )
        .unwrap(),
        "BTC-USDT-SWAP"
    );
    assert!(
        resolve_swap_inst_id(
            &empty_catalog,
            &spot_listing("BTC/USDT"),
            CapabilityId::OpenInterest
        )
        .is_err()
    );
    assert!(
        resolve_swap_inst_id(
            &empty_catalog,
            &swap_listing(""),
            CapabilityId::OpenInterest
        )
        .is_err()
    );

    let spot_info = parse_instrument(OkxScope::Spot, &spot, &base_spot_instrument()).unwrap();
    let swap_info = parse_instrument(OkxScope::Swap, &swap, &base_swap_instrument()).unwrap();
    let populated_catalog =
        ArcSwap::from_pointee(CatalogIndex::from_listings(&[spot_info, swap_info]));
    assert_eq!(
        populated_catalog.load().resolve_listing(&spot, "BTC-USDT"),
        Some(spot_listing("BTC/USDT"))
    );
    assert_eq!(
        populated_catalog
            .load()
            .resolve_listing(&swap, "BTC-USDT-SWAP"),
        Some(swap_listing("BTC/USDT:USDT"))
    );
    assert_eq!(
        populated_catalog.load().resolve_listing(&spot, "UNKNOWN"),
        None
    );
    assert!(
        resolve_listing_inst_id(&populated_catalog, &spot_listing("BTC/USDT"))
            .is_ok_and(|(sc, id)| matches!(sc, OkxScope::Spot) && id == "BTC-USDT")
    );
    assert_eq!(
        resolve_swap_inst_id(
            &populated_catalog,
            &swap_listing("BTC/USDT:USDT"),
            CapabilityId::OpenInterest
        )
        .unwrap(),
        "BTC-USDT-SWAP"
    );
}

#[test]
fn http_envelope_and_error_mapping() {
    assert_eq!(
        validate_okx_http(StatusCode::TOO_MANY_REQUESTS, b""),
        Err(MarketError::RateLimited)
    );
    assert_eq!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"50011","msg":"limit"}"#,
        ),
        Err(MarketError::RateLimited)
    );
    assert!(matches!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"50001","msg":"busy"}"#,
        ),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"code":"0","msg":""}"#,
        ),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::SERVICE_UNAVAILABLE, b"upstream down"),
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::BAD_REQUEST, b"bad req"),
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        validate_okx_http(StatusCode::OK, b"not json"),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        validate_okx_http(StatusCode::OK, br#"{"code":"50011","msg":"rate"}"#),
        Err(MarketError::RateLimited)
    );
    assert!(validate_okx_http(StatusCode::OK, br#"{"code":"0","data":["ok"]}"#).is_ok());
    assert!(matches!(
        decode_okx_response::<SmolStr>(br#"{"code":"0","data":"not-array"}"#),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        decode_okx_response::<SmolStr>(br#"{"code":"0","data":["ok"]}"#).unwrap(),
        vec![s("ok")]
    );
    assert_eq!(
        decode_okx_response::<SmolStr>(br#"{"data":["ok"],"code":"0"}"#).unwrap(),
        vec![s("ok")]
    );
    assert!(matches!(
        decode_okx_response::<SmolStr>(br#"{"data":"bad","code":"0"}"#),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        decode_okx_response::<SmolStr>(br#"{"code":"50040","msg":"busy","data":"skip"}"#),
        Err(MarketError::RateLimited)
    );
    assert!(matches!(
        decode_okx_response::<SmolStr>(br#"{"msg":"missing code"}"#),
        Err(MarketError::Protocol { .. })
    ));
    assert_eq!(
        decode_okx_response::<SmolStr>(br#"{"code":"0"}"#).unwrap(),
        Vec::<SmolStr>::new()
    );
    assert!(matches!(
        decode_okx_response::<SmolStr>(br#"{"code":"0","data":[]} trailing"#),
        Err(MarketError::Protocol { .. })
    ));
    for retryable_code in ["50001", "50004", "50005", "50013", "50026"] {
        assert!(matches!(
            map_okx_code(retryable_code, "temporary"),
            MarketError::Network {
                retryable: true,
                ..
            }
        ));
    }
    assert_eq!(
        map_okx_code("50040", "too frequent"),
        MarketError::RateLimited
    );
    assert_eq!(
        map_okx_code("51000", ""),
        MarketError::InvalidRequest {
            reason: SmolStr::new_static("okx error 51000"),
        }
    );
    assert_eq!(
        map_okx_code("51000", "bad param"),
        MarketError::InvalidRequest {
            reason: SmolStr::new_static("okx error 51000: bad param"),
        }
    );
    assert_eq!(
        map_okx_code("60099", "unexpected"),
        MarketError::Protocol {
            reason: SmolStr::new_static("okx error 60099: unexpected"),
        }
    );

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
            reason: s("to"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead { reason: s("eof") }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

#[test]
fn parsing_all_domain_types_and_malformed_inputs() {
    let spot = spot_route();
    let swap = swap_route();

    let live_spot = parse_instrument(OkxScope::Spot, &spot, &base_spot_instrument()).unwrap();
    assert_eq!(live_spot.kind(), InstrumentKind::Spot);
    assert_eq!(live_spot.status, ListingStatus::Trading);
    assert_eq!(live_spot.settle(), None);
    assert_eq!(live_spot.description, None);
    assert_eq!(live_spot.key.symbol, "BTC/USDT");
    assert_eq!(live_spot.unified_symbol(), "BTC/USDT");
    assert_eq!(live_spot.native_symbol, "BTC-USDT");
    assert_eq!(live_spot.quantity_kind, QuantityKind::BaseUnits);
    assert_eq!(live_spot.contract_size, None);

    let mut halted = base_spot_instrument();
    halted.state = c("suspend");
    assert_eq!(
        parse_instrument(OkxScope::Spot, &spot, &halted)
            .unwrap()
            .status,
        ListingStatus::Halted
    );

    let mut preopen = base_spot_instrument();
    preopen.state = c("preopen");
    assert_eq!(
        parse_instrument(OkxScope::Spot, &spot, &preopen)
            .unwrap()
            .status,
        ListingStatus::Scheduled
    );

    let mut bad = base_spot_instrument();
    bad.state = c("test");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let mut bad = base_spot_instrument();
    bad.inst_id = c("");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let mut bad = base_spot_instrument();
    bad.tick_sz = c("0");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let mut bad = base_spot_instrument();
    bad.lot_sz = c("-1");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let mut bad = base_spot_instrument();
    bad.base_ccy = c("");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let mut bad = base_spot_instrument();
    bad.quote_ccy = c("");
    assert!(parse_instrument(OkxScope::Spot, &spot, &bad).is_none());

    let live_swap = parse_instrument(OkxScope::Swap, &swap, &base_swap_instrument()).unwrap();
    assert_eq!(live_swap.kind(), InstrumentKind::Perpetual);
    assert_eq!(live_swap.settle(), Some("USDT"));
    assert_eq!(live_swap.description, None);
    assert_eq!(live_swap.key.symbol, "BTC/USDT:USDT");
    assert_eq!(live_swap.unified_symbol(), "BTC/USDT:USDT");
    assert_eq!(live_swap.native_symbol, "BTC-USDT-SWAP");
    assert_eq!(live_swap.contract_size, Some(d("0.01")));
    assert_eq!(live_swap.quantity_kind, QuantityKind::Contracts);

    let mut mult_swap = base_swap_instrument();
    mult_swap.ct_val = c("0.5");
    mult_swap.ct_mult = c("4");
    let mult_parsed = parse_instrument(OkxScope::Swap, &swap, &mult_swap).unwrap();
    assert_eq!(mult_parsed.contract_size, Some(d("2.0")));

    let mut inv_swap = base_swap_instrument();
    inv_swap.inst_id = c("BTC-USD-SWAP");
    inv_swap.settle_ccy = c("BTC");
    inv_swap.ct_type = c("inverse");
    inv_swap.inst_family = c("");
    inv_swap.uly = c("BTC-USD");
    let inv_parsed = parse_instrument(OkxScope::Swap, &swap, &inv_swap).unwrap();
    assert_eq!(inv_parsed.base(), "BTC");
    assert_eq!(inv_parsed.quote(), "USD");
    assert_eq!(inv_parsed.settle(), Some("BTC"));
    assert_eq!(inv_parsed.key.symbol, "BTC/USD:BTC");
    assert_eq!(inv_parsed.unified_symbol(), "BTC/USD:BTC");

    let mut bad = base_swap_instrument();
    bad.ct_type = c("quanto");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.ct_mult = c("0");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.settle_ccy = c("");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.ct_val = c("0");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = c("BTCUSDT");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = c("-USDT");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let mut bad = base_swap_instrument();
    bad.inst_family = c("BTC-");
    assert!(parse_instrument(OkxScope::Swap, &swap, &bad).is_none());

    let c1 = parse_candle_slice(
        OkxScope::Spot,
        &[
            "1700000000000",
            "100",
            "105",
            "99",
            "102",
            "12.5",
            "1250",
            "1260",
            "1",
        ],
    )
    .unwrap();
    assert_eq!(c1.quote_volume, d("1260"));
    assert!(c1.is_closed);

    let c2 = parse_candle_slice(
        OkxScope::Spot,
        &[
            "1700000060000",
            "102",
            "104",
            "101",
            "103",
            "5",
            "515",
            "",
            "0",
        ],
    )
    .unwrap();
    assert_eq!(c2.quote_volume, d("515"));
    assert!(!c2.is_closed);

    let c_swap_empty_qv = parse_candle_slice(
        OkxScope::Swap,
        &[
            "1700000060000",
            "100",
            "105",
            "99",
            "103",
            "500",
            "5",
            "",
            "1",
        ],
    )
    .unwrap();
    assert_eq!(c_swap_empty_qv.quote_volume, d("515"));

    let c_swap_wire: OkxSwapCandleWire = serde_json::from_str(
        r#"["1700000060000","100","105","99","103","500","5","","1","extra_col"]"#,
    )
    .unwrap();
    assert_eq!(c_swap_wire.0.quote_volume, d("515"));
    assert!(c_swap_wire.0.is_closed);

    assert!(parse_candle_slice(OkxScope::Spot, &["1700000000000"]).is_err());
    for bad_row in [
        ["-5", "1", "1", "1", "1", "1", "1", "", "1"],
        ["1700000000000", "0", "1", "1", "1", "1", "1", "", "1"],
        ["1700000000000", "1", "1", "1", "1", "-1", "1", "", "1"],
        ["1700000000000", "1", "1", "1", "1", "1", "1", "-5", "1"],
        ["1700000000000", "1", "1", "1", "1", "1", "-1", "", "1"],
        ["1700000000000", "1", "1", "1", "1", "1", "1", "", "2"],
    ] {
        assert!(parse_candle_slice(OkxScope::Spot, &bad_row).is_err());
    }

    let lvls: OkxBookLevels =
        serde_json::from_str(r#"[["100","0","0","0","future_col"]]"#).unwrap();
    assert_eq!(lvls.0.len(), 1);
    assert!(serde_json::from_str::<OkxBookLevels>(r#"[["0","1","0","1"]]"#).is_err());
    assert!(serde_json::from_str::<OkxBookLevels>(r#"[["100","-1","0","1"]]"#).is_err());
    assert!(serde_json::from_str::<OkxBookLevels>(r#"[[]]"#).is_err());

    let rest_book: OkxRestBookWire = serde_json::from_str(
        r#"{"seqId":10,"ts":"1700000000000","bids":[["100","2","0","1"]],"asks":[["101","3","0","1"]]}"#,
    )
    .unwrap();
    assert_eq!(
        parse_rest_book(spot_listing("BTC/USDT"), rest_book).sequence,
        10
    );
    assert!(
        serde_json::from_str::<OkxRestBookWire>(r#"{"seqId":1,"ts":"bad","bids":[],"asks":[]}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<OkxRestBookWire>(
            r#"{"seqId":1,"ts":"1000","bids":[["bad","1","0","1"]],"asks":[]}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<OkxRestBookWire>(
            r#"{"seqId":1,"ts":"1000","bids":[],"asks":[["bad","1","0","1"]]}"#
        )
        .is_err()
    );

    let ws_book: OkxWsBookWire = serde_json::from_str(
        r#"{"seqId":11,"prevSeqId":-1,"ts":"1700000000000","bids":[["100","1","0","1"]],"asks":[["101","1","0","1"]]}"#,
    )
    .unwrap();
    let parsed_ws_book = parse_ws_book(spot_listing("BTC/USDT"), true, ws_book);
    assert_eq!(parsed_ws_book.previous_sequence, None);
    assert!(
        serde_json::from_str::<OkxWsBookWire>(
            r#"{"seqId":1,"prevSeqId":0,"ts":"bad","bids":[],"asks":[]}"#
        )
        .is_err()
    );

    let t_buy = serde_json::from_str::<OkxTradeWire>(
        r#"{"tradeId":"1","ts":"1700000000000","px":"100","sz":"0.5","side":"buy"}"#,
    )
    .unwrap()
    .into_market_trade();
    assert_eq!(t_buy.side, TradeSide::Buy);
    let t_sell = serde_json::from_str::<OkxTradeWire>(
        r#"{"tradeId":"2","ts":"1700000001000","px":"100","sz":"0.5","side":"sell"}"#,
    )
    .unwrap()
    .into_market_trade();
    assert_eq!(t_sell.side, TradeSide::Sell);
    for bad_trade_json in [
        r#"{"tradeId":"abc","ts":"1000","px":"1","sz":"1","side":"buy"}"#,
        r#"{"tradeId":"1","ts":"bad","px":"1","sz":"1","side":"buy"}"#,
        r#"{"tradeId":"1","ts":"1000","px":"1","sz":"1","side":"other"}"#,
        r#"{"tradeId":"1","ts":"1000","px":"0","sz":"1","side":"buy"}"#,
        r#"{"tradeId":"1","ts":"1000","px":"1","sz":"0","side":"buy"}"#,
    ] {
        assert!(serde_json::from_str::<OkxTradeWire>(bad_trade_json).is_err());
    }

    let make_ticker = || OkxTickerDto {
        inst_id: c("BTC-USDT"),
        ts: c("1700000000000"),
        open_24h: c("100"),
        high_24h: c("110"),
        low_24h: c("90"),
        last: c("105"),
        vol_24h: c("50"),
        vol_ccy_24h: c("5250"),
    };
    let tk_spot = parse_ticker(
        OkxScope::Spot,
        spot_listing("BTC/USDT"),
        None,
        &make_ticker(),
    )
    .unwrap();
    assert_eq!(tk_spot.listing, spot_listing("BTC/USDT"));
    assert_eq!(tk_spot.quote_volume, Some(d("5250")));
    let tk_swap = parse_ticker(
        OkxScope::Swap,
        swap_listing("BTC/USDT:USDT"),
        None,
        &make_ticker(),
    )
    .unwrap();
    assert_eq!(tk_swap.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(tk_swap.quote_volume, Some(d("551250")));
    let tk_inverse = parse_ticker(
        OkxScope::Swap,
        swap_listing("BTC/USD:BTC"),
        Some(d("100")),
        &make_ticker(),
    )
    .unwrap();
    assert_eq!(tk_inverse.quote_volume, Some(d("5000")));

    let mut tk_bad = make_ticker();
    tk_bad.inst_id = c("");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.ts = c("bad");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.open_24h = c("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.high_24h = c("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.low_24h = c("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.last = c("0");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.vol_24h = c("-1");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());
    let mut tk_bad = make_ticker();
    tk_bad.vol_ccy_24h = c("-1");
    assert!(parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &tk_bad).is_err());

    let swap_key = swap_listing("BTC/USDT:USDT");
    assert!(
        parse_liquidation(
            &swap_key,
            &OkxLiquidationDto {
                inst_id: c(""),
                details: Vec::new(),
            }
        )
        .is_empty()
    );
    let liqs = parse_liquidation(
        &swap_key,
        &OkxLiquidationDto {
            inst_id: c("BTC-USDT-SWAP"),
            details: vec![
                OkxLiquidationDetailDto {
                    pos_side: c("long"),
                    side: c(""),
                    bk_px: c("50000"),
                    sz: c("2"),
                    ts: c("1700000000000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("short"),
                    side: c(""),
                    bk_px: c("51000"),
                    sz: c("3"),
                    ts: c("1700000001000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("net"),
                    side: c("sell"),
                    bk_px: c("50500"),
                    sz: c("1"),
                    ts: c("1700000002000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("net"),
                    side: c("buy"),
                    bk_px: c("50600"),
                    sz: c("1"),
                    ts: c("1700000003000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("unknown"),
                    side: c(""),
                    bk_px: c("50000"),
                    sz: c("1"),
                    ts: c("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("long"),
                    side: c(""),
                    bk_px: c("0"),
                    sz: c("1"),
                    ts: c("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("long"),
                    side: c(""),
                    bk_px: c("50000"),
                    sz: c("0"),
                    ts: c("1700000004000"),
                },
                OkxLiquidationDetailDto {
                    pos_side: c("long"),
                    side: c(""),
                    bk_px: c("50000"),
                    sz: c("1"),
                    ts: c("bad"),
                },
            ],
        },
    );
    assert_eq!(liqs.len(), 4);
    assert_eq!(liqs[0].listing, swap_key);
    assert_eq!(liqs[0].position_side, PositionSide::Long);
    assert_eq!(liqs[1].position_side, PositionSide::Short);
    assert_eq!(liqs[2].position_side, PositionSide::Long);
    assert_eq!(liqs[3].position_side, PositionSide::Short);

    let oi = serde_json::from_str::<OkxOpenInterestWire>(
        r#"["1700000000000","100","1.5","75000","extra"]"#,
    )
    .unwrap()
    .0;
    assert_eq!(oi.quantity, d("1.5"));
    assert_eq!(oi.notional, Some(d("75000")));
    let oi_no_usd =
        serde_json::from_str::<OkxOpenInterestWire>(r#"["1700000000000","100","1.5",""]"#)
            .unwrap()
            .0;
    assert_eq!(oi_no_usd.notional, None);
    assert!(serde_json::from_str::<OkxOpenInterestWire>(r#"["bad","1","1","1"]"#).is_err());
    assert!(serde_json::from_str::<OkxOpenInterestWire>(r#"["1000","1","-1","1"]"#).is_err());
    assert!(serde_json::from_str::<OkxOpenInterestWire>(r#"["1000","1","1","-1"]"#).is_err());

    assert_eq!(
        serde_json::from_str::<OkxRatioWire>(r#"["1700000000000","1.23","extra"]"#)
            .unwrap()
            .0
            .ratio,
        d("1.23")
    );
    assert!(serde_json::from_str::<OkxRatioWire>(r#"["bad","1"]"#).is_err());
    assert!(serde_json::from_str::<OkxRatioWire>(r#"["1000","-1"]"#).is_err());

    let tv =
        serde_json::from_str::<OkxTakerVolumeWire>(r#"["1700000000000","33.5","77.25","extra"]"#)
            .unwrap()
            .0;
    assert_eq!(tv.sell_volume, d("33.5"));
    assert_eq!(tv.buy_volume, d("77.25"));
    assert!(serde_json::from_str::<OkxTakerVolumeWire>(r#"["bad","1","2"]"#).is_err());
    assert!(serde_json::from_str::<OkxTakerVolumeWire>(r#"["1000","-1","2"]"#).is_err());
    assert!(serde_json::from_str::<OkxTakerVolumeWire>(r#"["1000","1","-2"]"#).is_err());
}

proptest! {
    #[test]
    fn proptest_symbol_resolution_and_catalog_roundtrip(
        base in "[a-zA-Z0-9]{1,8}",
        quote in "[a-zA-Z0-9]{1,8}",
        settle in "[a-zA-Z0-9]{1,8}",
        tick_m in 1i64..=100i64,
        lot_m in 1i64..=100i64,
    ) {
        let catalog = ArcSwap::from_pointee(CatalogIndex::default());
        let base_up = base.to_ascii_uppercase();
        let quote_up = quote.to_ascii_uppercase();

        let spot_key = spot_listing(&format!("{base}/{quote}"));
        let (_, spot_id) = resolve_listing_inst_id(&catalog, &spot_key).unwrap();
        let expected_spot = format!("{base_up}-{quote_up}");
        prop_assert_eq!(spot_id.as_str(), expected_spot.as_str());

        let swap_key = swap_listing(&format!("{base}/{quote}:{settle}"));
        let (_, swap_id) = resolve_listing_inst_id(&catalog, &swap_key).unwrap();
        let expected_swap = format!("{base_up}-{quote_up}-SWAP");
        prop_assert_eq!(swap_id.as_str(), expected_swap.as_str());

        let tick = Decimal::from_i128_with_scale(i128::from(tick_m), 2);
        let lot = Decimal::from_i128_with_scale(i128::from(lot_m), 3);
        let tick_s = tick.to_string();
        let lot_s = lot.to_string();
        let upper_spot_key = spot_listing(&format!("{base_up}/{quote_up}"));
        let info = parse_instrument(
            OkxScope::Spot,
            &spot_route(),
            &OkxInstrumentDto {
                inst_id: Cow::Borrowed(spot_id.as_str()),
                base_ccy: Cow::Borrowed(base_up.as_str()),
                quote_ccy: Cow::Borrowed(quote_up.as_str()),
                settle_ccy: c(""),
                tick_sz: Cow::Borrowed(tick_s.as_str()),
                lot_sz: Cow::Borrowed(lot_s.as_str()),
                ct_val: c(""),
                ct_mult: c(""),
                ct_type: c(""),
                uly: c(""),
                inst_family: c(""),
                state: c("live"),
            },
        ).unwrap();
        let populated = ArcSwap::from_pointee(CatalogIndex::from_listings(&[info]));
        prop_assert_eq!(populated.load().resolve_listing(&spot_route(), &spot_id), Some(upper_spot_key));
    }

    #[test]
    fn proptest_endpoints_and_depth_invariants(
        depth in 1u16..=u16::MAX,
        seg in "[a-z0-9]{1,8}",
        val in "[A-Za-z0-9]{1,8}",
    ) {
        prop_assert_eq!(validate_depth(depth).unwrap(), depth.min(OKX_ORDER_BOOK_MAX_DEPTH));
        let ep = OkxEndpoints::new("https://openapi.okx.com/", "wss://ws.okx.com/");
        let path = format!("/api/v5/{seg}");
        let query = format!("k={val}");
        let url = ep.http_url(&path, &[("k", &val)]).unwrap();
        prop_assert_eq!(url.path(), path.as_str());
        prop_assert_eq!(url.query(), Some(query.as_str()));
    }

    #[test]
    fn proptest_candle_and_ticker_parsing(
        ts in 0i64..=4_000_000_000_000i64,
        px_m in 1i64..=1_000_000i64,
        vol_m in 0i64..=1_000_000i64,
        qvol_m in 0i64..=1_000_000i64,
        scale in 0u32..=4u32,
        confirmed in any::<bool>(),
    ) {
        let px = Decimal::from_i128_with_scale(i128::from(px_m), scale);
        let vol = Decimal::from_i128_with_scale(i128::from(vol_m), scale);
        let qvol = Decimal::from_i128_with_scale(i128::from(qvol_m), scale);
        let confirm_flag = if confirmed { "1" } else { "0" };
        let ts_s = ts.to_string();
        let px_s = px.to_string();
        let vol_s = vol.to_string();
        let qvol_s = qvol.to_string();
        let row = [
            ts_s.as_str(),
            px_s.as_str(),
            px_s.as_str(),
            px_s.as_str(),
            px_s.as_str(),
            vol_s.as_str(),
            qvol_s.as_str(),
            "",
            confirm_flag,
        ];
        let candle = parse_candle_slice(OkxScope::Spot, &row).unwrap();
        prop_assert_eq!(candle.open_time.as_i64(), ts);
        prop_assert_eq!(candle.close, px);
        prop_assert_eq!(candle.quote_volume, qvol);
        prop_assert_eq!(candle.is_closed, confirmed);

        let swap_candle = parse_candle_slice(OkxScope::Swap, &row).unwrap();
        prop_assert_eq!(
            swap_candle.quote_volume,
            qvol.checked_mul(px).unwrap_or(Decimal::ZERO)
        );

        let dto = OkxTickerDto {
            inst_id: c("BTC-USDT"),
            ts: Cow::Borrowed(ts_s.as_str()),
            open_24h: Cow::Borrowed(px_s.as_str()),
            high_24h: c(""),
            low_24h: c(""),
            last: Cow::Borrowed(px_s.as_str()),
            vol_24h: Cow::Borrowed(vol_s.as_str()),
            vol_ccy_24h: Cow::Borrowed(qvol_s.as_str()),
        };
        let spot_tk = parse_ticker(OkxScope::Spot, spot_listing("BTC/USDT"), None, &dto).unwrap();
        prop_assert_eq!(spot_tk.quote_volume, Some(qvol));

        let swap_tk = parse_ticker(OkxScope::Swap, swap_listing("BTC/USDT:USDT"), None, &dto).unwrap();
        prop_assert_eq!(swap_tk.quote_volume, px.checked_mul(qvol));
    }

    #[test]
    fn proptest_book_tracker_sequence_invariants(
        snap_seq in 10u64..=10_000u64,
        delta1 in 1u64..=20u64,
        gap in 2u64..=20u64,
    ) {
        let key = spot_listing("BTC/USDT");
        let mut tracker = OkxBookTracker::new(false);
        let mk_wire = |seq_id: u64, prev_seq_id: Option<i64>, with_bid: bool| OkxWsBookWire {
            seq_id,
            prev_seq_id,
            ts: StrUnixMillis(UnixMillis::new(1000).unwrap()),
            bids: OkxBookLevels(if with_bid {
                vec![market_model::market::OrderBookLevel {
                    price: d("100"),
                    quantity: d("1"),
                }]
            } else {
                Vec::new()
            }),
            asks: OkxBookLevels(Vec::new()),
        };

        let pre_snap = tracker.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(snap_seq, Some(snap_seq as i64 - 1), false),
        );
        prop_assert!(matches!(pre_snap, BookStep::Ignore));

        let snap_step = tracker.apply(
            &key,
            Some(OkxBookAction::Snapshot),
            mk_wire(snap_seq, Some(-1), true),
        );
        prop_assert!(matches!(snap_step, BookStep::Emit(u) if u.is_snapshot && u.last_sequence == snap_seq));

        let noop_step = tracker.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(snap_seq, Some(snap_seq as i64), false),
        );
        prop_assert!(matches!(noop_step, BookStep::Ignore));

        let next_seq = snap_seq + delta1;
        let emit_step = tracker.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(next_seq, Some(snap_seq as i64), true),
        );
        prop_assert!(matches!(emit_step, BookStep::Emit(u) if !u.is_snapshot && u.last_sequence == next_seq));

        let gap_step = tracker.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(next_seq + gap, Some((next_seq + gap - 1) as i64), false),
        );
        prop_assert!(matches!(gap_step, BookStep::ResyncGap));
    }

    #[test]
    fn proptest_book_tracker_arbitrary_sequences_strictly_monotonic(
        snap_seq in 100u64..=1_000_000u64,
        steps in prop::collection::vec((0u64..=100u64, 0u64..=100u64, any::<bool>(), any::<bool>()), 1..40),
    ) {
        let key = spot_listing("BTC/USDT");
        let mut tracker = OkxBookTracker::new(false);
        let mk_wire = |seq_id: u64, prev_seq_id: Option<i64>, with_bid: bool| OkxWsBookWire {
            seq_id,
            prev_seq_id,
            ts: StrUnixMillis(UnixMillis::new(1000).unwrap()),
            bids: OkxBookLevels(if with_bid {
                vec![market_model::market::OrderBookLevel {
                    price: d("100"),
                    quantity: d("1"),
                }]
            } else {
                Vec::new()
            }),
            asks: OkxBookLevels(Vec::new()),
        };

        let mut last_seq = match tracker.apply(
            &key,
            Some(OkxBookAction::Snapshot),
            mk_wire(snap_seq, Some(-1), true),
        ) {
            BookStep::Emit(u) => u.last_sequence,
            _ => unreachable!(),
        };
        let mut synced = true;

        for (prev_off, seq_off, is_snap, with_bid) in steps {
            let seq = snap_seq.saturating_sub(50).saturating_add(seq_off);
            let prev = snap_seq.saturating_sub(50).saturating_add(prev_off);
            let action = if is_snap {
                Some(OkxBookAction::Snapshot)
            } else {
                Some(OkxBookAction::Update)
            };
            match tracker.apply(&key, action, mk_wire(seq, Some(prev as i64), with_bid)) {
                BookStep::Emit(u) => {
                    if u.is_snapshot {
                        last_seq = u.last_sequence;
                        synced = true;
                    } else {
                        prop_assert!(synced);
                        prop_assert_eq!(u.previous_sequence, Some(last_seq));
                        prop_assert!(u.last_sequence > last_seq);
                        last_seq = u.last_sequence;
                    }
                }
                BookStep::Ignore => {}
                BookStep::ResyncGap => {
                    synced = false;
                }
            }
        }
    }

    #[test]
    fn proptest_ws_and_rest_decoders_never_panic_on_arbitrary_and_scientific(
        raw in "\\PC{0,256}",
        coeff in 1u64..=9999u64,
        exp in -20i32..=-1i32,
    ) {
        let flt = OkxWsFilter::Instrument {
            channel: s("trades"),
            inst_id: s("BTC-USDT"),
        };
        let _ = okx_ws_matches_filter(&raw, 1, &flt);
        let _ = decode_okx_ws_push::<OkxTradeWire>(&raw, 1, &flt);
        let _ = decode_okx_ws_push::<OkxWsBookWire>(&raw, 1, &flt);
        let _ = decode_okx_ws_push::<OkxSpotCandleWire>(&raw, 1, &flt);
        let _ = decode_okx_response::<OkxTradeWire>(raw.as_bytes());
        let _ = decode_candles_for_scope(OkxScope::Spot, raw.as_bytes());

        let px = format!("{coeff}e{exp}");
        let valid_trade = format!(
            r#"{{"tradeId":"7","ts":"1700000000000","px":"{px}","sz":"1e-4","side":"buy"}}"#
        );
        prop_assert!(serde_json::from_str::<OkxTradeWire>(&valid_trade).is_ok());

        for bad in ["NaN", "Infinity", "-Infinity", "-0.0", "0", "1e-40", "1e40"] {
            let bad_trade = format!(
                r#"{{"tradeId":"7","ts":"1700000000000","px":"{bad}","sz":"1","side":"buy"}}"#
            );
            prop_assert!(serde_json::from_str::<OkxTradeWire>(&bad_trade).is_err());
        }
    }
}

#[tokio::test]
async fn ws_classification_book_tracker_and_pump_edge_cases() {
    let inst_filter = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let type_filter = OkxWsFilter::InstType {
        channel: s("liquidation-orders"),
        inst_type: "SWAP",
    };

    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>("pong", 1, &inst_filter),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>("not-json", 1, &inst_filter),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(r#"{"event":"subscribe","id":"1"}"#, 1, &inst_filter),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"event":"error","id":"2","code":"60012"}"#,
            1,
            &inst_filter
        ),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"event":"error","id":"1","code":"60012"}"#,
            1,
            &inst_filter
        ),
        OkxWsDecode::ProtocolError
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[]}"#,
            1,
            &inst_filter,
        ),
        OkxWsDecode::Payload { .. }
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"data":[],"arg":{"channel":"trades","instId":"BTC-USDT"}}"#,
            1,
            &inst_filter,
        ),
        OkxWsDecode::Payload { .. }
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"data":"bad","arg":{"channel":"trades","instId":"BTC-USDT"}}"#,
            1,
            &inst_filter,
        ),
        OkxWsDecode::MatchedParseError
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(
            r#"{"arg":{"channel":"trades","instId":"ETH-USDT"},"data":[]}"#,
            1,
            &inst_filter,
        ),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxTradeWire>(r#"{"data":[]}"#, 1, &inst_filter),
        OkxWsDecode::Ignore
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxLiquidationDto<'_>>(
            r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[]}"#,
            1,
            &type_filter,
        ),
        OkxWsDecode::Payload { .. }
    ));
    assert!(matches!(
        decode_okx_ws_push::<OkxLiquidationDto<'_>>(
            r#"{"arg":{"channel":"liquidation-orders","instType":"FUTURES"},"data":[]}"#,
            1,
            &type_filter,
        ),
        OkxWsDecode::Ignore
    ));

    let key = spot_listing("BTC/USDT");
    let mk_wire = |seq_id: u64, prev_seq_id: Option<i64>, with_bid: bool| OkxWsBookWire {
        seq_id,
        prev_seq_id,
        ts: StrUnixMillis(UnixMillis::new(1000).unwrap()),
        bids: OkxBookLevels(if with_bid {
            vec![market_model::market::OrderBookLevel {
                price: d("100"),
                quantity: d("1"),
            }]
        } else {
            Vec::new()
        }),
        asks: OkxBookLevels(Vec::new()),
    };

    let mut b5 = OkxBookTracker::new(true);
    assert!(matches!(
        b5.apply(&key, None, mk_wire(5, None, true)),
        BookStep::Emit(u) if u.is_snapshot && u.last_sequence == 5
    ));

    let mut books = OkxBookTracker::new(false);
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(9, Some(8), false)
        ),
        BookStep::Ignore
    ));
    assert!(matches!(
        books.apply(&key, Some(OkxBookAction::Snapshot), mk_wire(10, Some(-1), true)),
        BookStep::Emit(u) if u.is_snapshot
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(10, Some(10), false)
        ),
        BookStep::Ignore
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(10, Some(10), true)
        ),
        BookStep::ResyncGap
    ));
    assert!(matches!(
        books.apply(&key, Some(OkxBookAction::Snapshot), mk_wire(10, Some(-1), true)),
        BookStep::Emit(u) if u.is_snapshot
    ));
    assert!(matches!(
        books.apply(&key, Some(OkxBookAction::Update), mk_wire(11, Some(10), true)),
        BookStep::Emit(u) if !u.is_snapshot && u.previous_sequence == Some(10)
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire(3, Some(11), true)
        ),
        BookStep::ResyncGap
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Snapshot),
            mk_wire((i64::MAX as u64) + 5, Some(-1), true)
        ),
        BookStep::Emit(u) if u.is_snapshot && u.last_sequence == (i64::MAX as u64) + 5
    ));
    assert!(matches!(
        books.apply(
            &key,
            Some(OkxBookAction::Update),
            mk_wire((i64::MAX as u64) + 6, Some(10), false)
        ),
        BookStep::ResyncGap
    ));
    books.reset();

    fn test_handler(
        text: &str,
        sub_id: u64,
        filter: &OkxWsFilter,
        producer: &data_core::stream::StreamProducer<u32>,
    ) -> TextFrameControl {
        match decode_okx_ws_push::<serde::de::IgnoredAny>(text, sub_id, filter) {
            OkxWsDecode::Ignore => TextFrameControl::Continue,
            OkxWsDecode::ProtocolError => TextFrameControl::ProtocolError,
            OkxWsDecode::MatchedParseError => {
                producer.mark_gap();
                TextFrameControl::Continue
            }
            OkxWsDecode::Payload { .. } => {
                let _ = producer.try_push(42);
                TextFrameControl::Continue
            }
        }
    }

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, mut out_rx) = data_stream_channel::<u32>(16);
    let f1 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h1 = tokio::spawn(drive_text_stream(
        raw_rx,
        out_tx,
        Arc::new(AtomicU64::new(7)),
        f1,
        test_handler,
    ));
    raw_tx.set_state(StreamState::Live);
    let mut saw_live = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_live {
        if let Ok(Some(StreamEvent::Status(StreamState::Live))) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_live = true;
        }
    }
    assert!(saw_live);
    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static("pong")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[]}"#,
    )));
    assert_eq!(next_item(&mut out_rx).await, 42);
    raw_tx.mark_gap();
    let mut saw_text_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_text_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_text_gap = true;
        }
    }
    assert!(saw_text_gap);
    drop(raw_tx);
    h1.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Disconnected)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f2 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h2 = tokio::spawn(drive_text_stream(
        raw_rx,
        out_tx,
        Arc::new(AtomicU64::new(8)),
        f2,
        test_handler,
    ));
    raw_tx.close(StreamCloseReason::Cancelled);
    h2.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f3 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let h3 = tokio::spawn(drive_text_stream(
        raw_rx,
        out_tx,
        Arc::new(AtomicU64::new(9)),
        f3,
        test_handler,
    ));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event":"error","id":"9"}"#,
    )));
    h3.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Protocol)
    );

    let (raw_tx_cancel, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel::<u32>(16);
    let f4 = OkxWsFilter::Instrument {
        channel: s("trades"),
        inst_id: s("BTC-USDT"),
    };
    let cancel_out = out_tx.cancel_token();
    let h4 = tokio::spawn(drive_text_stream(
        raw_rx,
        out_tx,
        Arc::new(AtomicU64::new(13)),
        f4,
        test_handler,
    ));
    cancel_out.cancel();
    h4.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );
    drop(raw_tx_cancel);

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, mut out_rx) = data_stream_channel(16);
    let bf1 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb1 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            active_sub_id: Arc::new(AtomicU64::new(10)),
            next_ws_id: Arc::new(AtomicU64::new(20)),
            listing: key.clone(),
            filter: bf1,
            tracker: OkxBookTracker::new(false),
        },
    ));
    raw_tx.set_state(StreamState::Live);
    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"b")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static("pong")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"data":"bad"}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":10,"prevSeqId":-1,"ts":"1000","bids":[],"asks":[]}]}"#,
    )));
    assert_eq!(next_item(&mut out_rx).await.last_sequence, 10);
    assert_eq!(out_rx.state(), StreamState::Live);
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":15,"prevSeqId":14,"ts":"1001","bids":[],"asks":[]}]}"#,
    )));
    let mut saw_resync_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_resync_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_resync_gap = true;
        }
    }
    assert!(saw_resync_gap);
    raw_tx.mark_gap();
    let mut saw_raw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_raw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), out_rx.recv()).await
        {
            saw_raw_gap = true;
        }
    }
    assert!(saw_raw_gap);
    drop(raw_tx);
    hb1.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Disconnected)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let bf2 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb2 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            active_sub_id: Arc::new(AtomicU64::new(11)),
            next_ws_id: Arc::new(AtomicU64::new(20)),
            listing: key.clone(),
            filter: bf2,
            tracker: OkxBookTracker::new(false),
        },
    ));
    raw_tx.close(StreamCloseReason::Cancelled);
    hb2.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let bf3 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let hb3 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            active_sub_id: Arc::new(AtomicU64::new(12)),
            next_ws_id: Arc::new(AtomicU64::new(20)),
            listing: key.clone(),
            filter: bf3,
            tracker: OkxBookTracker::new(false),
        },
    ));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"event":"error","id":"12"}"#,
    )));
    hb3.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Protocol)
    );

    let (raw_tx_c, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let bf4 = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    let cancel_book = out_tx.cancel_token();
    let hb4 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            active_sub_id: Arc::new(AtomicU64::new(14)),
            next_ws_id: Arc::new(AtomicU64::new(20)),
            listing: key,
            filter: bf4,
            tracker: OkxBookTracker::new(false),
        },
    ));
    cancel_book.cancel();
    hb4.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::Cancelled)
    );
    drop(raw_tx_c);
}

#[tokio::test]
async fn rest_end_to_end_and_fault_matrix_loopback() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let addr = spawn_okx_http_server(Arc::clone(&queries), Arc::clone(&mode)).await;
    let endpoints = OkxEndpoints::new(format!("http://{addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _tx, transport) = test_context(OkxRegion::Global);
    let cancel = CancellationToken::new();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(catalog.scopes.len(), 2);
    assert_eq!(catalog.listings.len(), 3);
    assert_eq!(catalog.listings[0].key.symbol, "BTC/USDT");
    assert_eq!(catalog.listings[0].unified_symbol(), "BTC/USDT");
    assert_eq!(catalog.listings[0].native_symbol, "BTC-USDT");
    assert_eq!(catalog.listings[0].description, None);
    assert_eq!(catalog.listings[1].key.symbol, "BTC/USDT:USDT");
    assert_eq!(catalog.listings[1].unified_symbol(), "BTC/USDT:USDT");
    assert_eq!(catalog.listings[1].native_symbol, "BTC-USDT-SWAP");
    assert_eq!(catalog.listings[2].key.symbol, "BTC/USD:BTC");
    assert_eq!(catalog.listings[2].unified_symbol(), "BTC/USD:BTC");
    assert_eq!(catalog.listings[2].native_symbol, "BTC-USD-SWAP");

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &cancelled).await.unwrap_err(),
        MarketError::Cancelled
    );

    let trunc_addr = spawn_truncated_http_server().await;
    let trunc_url = url::Url::parse(&format!("http://{trunc_addr}/trunc")).unwrap();
    let trunc_limits = OkxRateLimits::default();
    assert!(matches!(
        fetch_okx_body_with_profile(
            &ctx,
            trunc_url,
            standard_http_profile(),
            &cancel,
            &trunc_limits
        )
        .await,
        Err(MarketError::Network { .. })
    ));

    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("://bad", "://bad"));
    assert!(bad_adapter.load_catalog(&ctx, &cancel).await.is_err());

    let hub = MarketHub::new(
        ctx.runtime.clone(),
        Arc::clone(&transport),
        ctx.venues_config.clone(),
        Arc::clone(&ctx.secrets),
        vec![Arc::new(OkxAdapter::with_endpoints(OkxEndpoints::new(
            format!("http://{addr}"),
            format!("ws://{addr}"),
        )))],
        ReconnectPolicy::default(),
    );
    hub.load(VenueId::Okx).await.unwrap();
    assert_eq!(hub.snapshot().listings().len(), 3);

    let candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_listing("BTC/USDT"),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: UnixMillis::new(1_700_000_000_000),
                end: UnixMillis::new(1_700_000_060_000),
                limit: 500,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles.len(), 2);
    assert_eq!(candles[0].open_time.as_i64(), 1_700_000_000_000);
    assert_eq!(candles[1].open_time.as_i64(), 1_700_000_060_000);
    let last_q = queries.lock().await.last().unwrap().clone();
    assert!(last_q.contains("before=1699999999999"));
    assert!(last_q.contains("after=1700000060001"));
    assert!(last_q.contains("limit=300"));

    mode.store(1, Ordering::SeqCst);
    let hist = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_listing("BTC/USDT"),
                timeframe: TimeFrame::Hour1,
                adjustment: Adjustment::None,
                start: None,
                end: UnixMillis::new(1_600_000_060_000),
                limit: 200,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].open_time.as_i64(), 1_600_000_000_000);
    let hist_q = queries.lock().await.last().unwrap().clone();
    assert!(hist_q.starts_with("/api/v5/market/history-candles?"));
    assert!(hist_q.contains("limit=100"));

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("HISTERR/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: UnixMillis::new(1_600_000_060_000),
                    limit: 10,
                },
            )
            .await
            .is_err()
    );
    mode.store(0, Ordering::SeqCst);

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC-USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::Forward,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Second1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: UnixMillis::new(2000),
                    end: UnixMillis::new(1000),
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert_eq!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("ERR/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BADROW/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 1,
                },
            )
            .await
            .is_err()
    );

    let book = adapter
        .order_book(&ctx, spot_listing("BTC/USDT"), 500)
        .await
        .unwrap();
    assert_eq!(book.listing, spot_listing("BTC/USDT"));
    assert_eq!(book.sequence, 9001);
    assert_eq!(book.bids[0].price, d("100.5"));
    assert_eq!(book.asks[0].price, d("100.6"));
    assert_eq!(
        adapter
            .order_book(&ctx, spot_listing("EMPTY/USDT"), 10)
            .await
            .unwrap_err(),
        MarketError::NoOrderBook
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing("ERR/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing(""), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .order_book(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let trades = adapter
        .trades(&ctx, spot_listing("BTC/USDT"), 100)
        .await
        .unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(trades[0].id, 201);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert_eq!(trades[1].id, 202);
    assert_eq!(trades[1].side, TradeSide::Sell);
    assert!(
        adapter
            .trades(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(adapter.trades(&ctx, spot_listing(""), 10).await.is_err());
    assert!(
        adapter
            .trades(&ctx, spot_listing("ERR/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .trades(&ctx, spot_listing("BADROW/USDT"), 10)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .trades(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let t_spot = adapter
        .ticker(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    assert_eq!(t_spot.listing, spot_listing("BTC/USDT"));
    assert_eq!(t_spot.high, None);
    assert_eq!(t_spot.quote_volume, Some(d("1275000")));
    let t_swap = adapter
        .ticker(&ctx, swap_listing("BTC/USDT:USDT"))
        .await
        .unwrap();
    assert_eq!(t_swap.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(t_swap.quote_volume, Some(d("510000")));
    assert_eq!(
        adapter
            .ticker(&ctx, spot_listing("MISSING/USDT"))
            .await
            .unwrap_err(),
        MarketError::listing_not_found(spot_listing("MISSING/USDT"))
    );
    assert!(adapter.ticker(&ctx, spot_listing("")).await.is_err());
    assert!(
        adapter
            .ticker(&ctx, spot_listing("ERR/USDT"))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .ticker(&ctx, spot_listing("BTC/USDT"))
            .await
            .is_err()
    );

    let all_spot = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(all_spot.len(), 1);
    assert_eq!(all_spot[0].listing, spot_listing("BTC/USDT"));
    let all_swap = adapter.all_tickers(&ctx, swap_route()).await.unwrap();
    assert_eq!(all_swap.len(), 1);
    assert_eq!(all_swap[0].listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(all_swap[0].quote_volume, Some(d("525")));
    assert!(
        adapter
            .all_tickers(&ctx, VenueRoute::new_static(VenueId::Binance, OKX_SPOT))
            .await
            .is_err()
    );
    assert!(bad_adapter.all_tickers(&ctx, spot_route()).await.is_err());
    mode.store(2, Ordering::SeqCst);
    assert!(adapter.all_tickers(&ctx, spot_route()).await.is_err());
    mode.store(0, Ordering::SeqCst);

    let oi = adapter
        .open_interest(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Minute5,
                limit: 20,
            },
        )
        .await
        .unwrap();
    assert_eq!(oi.len(), 2);
    assert_eq!(oi[0].timestamp.as_i64(), 1_700_000_300_000);
    assert_eq!(oi[0].notional, None);
    assert_eq!(oi[1].quantity, d("2.5"));
    assert_eq!(oi[1].notional, Some(d("125000")));
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .unwrap_err(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::OpenInterest)
    );
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .open_interest(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute5,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );

    let r1 = adapter
        .top_trader_account_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Hour1,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r1.len(), 2);
    assert_eq!(r1[0].ratio, d("1.25"));
    assert_eq!(r1[1].ratio, d("1.45"));

    let r2 = adapter
        .top_trader_position_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Hour4,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r2.len(), 2);

    let r3 = adapter
        .long_short_account_ratio(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Day1,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(r3.len(), 2);

    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .unwrap_err(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::LongShortAccountRatio)
    );
    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .long_short_account_ratio(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Day1,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );

    let tv = adapter
        .taker_volume(
            &ctx,
            StatsQuery {
                listing: swap_listing("BTC/USDT:USDT"),
                timeframe: StatisticsTimeFrame::Minute15,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(tv.len(), 2);
    assert_eq!(tv[0].sell_volume, d("90.0"));
    assert_eq!(tv[0].buy_volume, d("110.0"));
    assert_eq!(tv[1].sell_volume, d("120.5"));
    assert_eq!(tv[1].buy_volume, d("250.25"));
    let tv_q = queries.lock().await.last().unwrap().clone();
    assert!(tv_q.contains("unit=0"));

    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 0,
                },
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: spot_listing("BTC/USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .unwrap_err(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::TakerVolume)
    );
    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("ERR/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BADROW/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .taker_volume(
                &ctx,
                StatsQuery {
                    listing: swap_listing("BTC/USDT:USDT"),
                    timeframe: StatisticsTimeFrame::Minute15,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ws_end_to_end_fault_matrix_and_resync_loopback() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let http_addr = spawn_okx_http_server(queries, mode).await;
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (addr, push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{http_addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints.clone());
    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("://bad", "://bad"));
    let (ctx, _tx, _transport) = test_context(OkxRegion::Global);
    let _ = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    assert!(
        adapter
            .subscribe_candles(&ctx, spot_listing(""), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Minute1,
                Adjustment::Forward
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Second1,
                Adjustment::None
            )
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_candles(
                &ctx,
                spot_listing("BTC/USDT"),
                TimeFrame::Minute1,
                Adjustment::None
            )
            .await
            .is_err()
    );

    let mut candle_stream = adapter
        .subscribe_candles(
            &ctx,
            spot_listing("BTC/USDT"),
            TimeFrame::Minute1,
            Adjustment::None,
        )
        .await
        .unwrap();
    let sub_frame = wait_for_frame(&frames, "/ws/v5/business", "candle1m").await;
    assert!(sub_frame.contains(r#""op":"subscribe""#));

    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT"},"data":[["1700000000000","100","105","99","103","10","1010","1020","1"]]}"#,
            ),
        ))
        .unwrap();
    let candle = next_item(&mut candle_stream).await;
    assert_eq!(candle.close, d("103"));
    assert_eq!(candle.quote_volume, d("1020"));
    assert!(candle.is_closed);
    drop(candle_stream);
    wait_for_frame(&frames, "/ws/v5/business", r#""op":"unsubscribe""#).await;

    assert!(
        adapter
            .subscribe_order_book(&ctx, spot_listing(""), 10)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 0)
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 10)
            .await
            .is_err()
    );

    let mut book5_stream = adapter
        .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 5)
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"books5""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books5","instId":"BTC-USDT"},"data":[{"seqId":50,"ts":"1700000000000","bids":[["100","1","0","1"]],"asks":[["101","2","0","1"]]}]}"#,
            ),
        ))
        .unwrap();
    let b5_upd = next_item(&mut book5_stream).await;
    assert_eq!(b5_upd.listing, spot_listing("BTC/USDT"));
    assert!(b5_upd.is_snapshot);
    assert_eq!(b5_upd.last_sequence, 50);
    drop(book5_stream);

    let mut book_stream = adapter
        .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 50)
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"books""#).await;

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":99,"prevSeqId":98,"ts":"1700000000000","bids":[],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":100,"prevSeqId":-1,"ts":"1700000000000","bids":[["100","5","0","1"]],"asks":[["101","4","0","1"]]}]}"#,
            ),
        ))
        .unwrap();
    let snap = next_item(&mut book_stream).await;
    assert_eq!(snap.listing, spot_listing("BTC/USDT"));
    assert!(snap.is_snapshot);
    assert_eq!(snap.last_sequence, 100);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":101,"prevSeqId":100,"ts":"1700000001000","bids":[["100","6","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let delta = next_item(&mut book_stream).await;
    assert!(!delta.is_snapshot);
    assert_eq!(delta.previous_sequence, Some(100));
    assert_eq!(delta.last_sequence, 101);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":105,"prevSeqId":104,"ts":"1700000002000","bids":[],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(200), book_stream.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":200,"prevSeqId":-1,"ts":"1700000003000","bids":[["100","7","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    let resynced = next_item(&mut book_stream).await;
    assert!(resynced.is_snapshot);
    assert_eq!(resynced.last_sequence, 200);
    drop(book_stream);

    assert!(
        adapter
            .subscribe_trades(&ctx, spot_listing(""))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
            .await
            .is_err()
    );
    let mut trade_stream = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[{"tradeId":"77","ts":"1700000000000","px":"100.5","sz":"0.25","side":"buy"}]}"#,
            ),
        ))
        .unwrap();
    let trade = next_item(&mut trade_stream).await;
    assert_eq!(trade.id, 77);
    assert_eq!(trade.side, TradeSide::Buy);
    drop(trade_stream);

    assert!(
        adapter
            .subscribe_ticker(&ctx, spot_listing(""))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .subscribe_ticker(&ctx, swap_listing("BTC/USDT:USDT"))
            .await
            .is_err()
    );
    let mut ticker_stream = adapter
        .subscribe_ticker(&ctx, swap_listing("BTC/USDT:USDT"))
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"tickers""#).await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(r#"{"arg":{"channel":"tickers","instId":"BTC-USDT-SWAP"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"tickers","instId":"BTC-USDT-SWAP"},"data":[{"instId":"OTHER-USDT-SWAP","ts":"1700000000000","open24h":"100","last":"102","vol24h":"500","volCcy24h":"5"},{"instId":"BTC-USDT-SWAP","ts":"1700000000000","open24h":"100","high24h":"110","low24h":"95","last":"102","vol24h":"500","volCcy24h":"5"}]}"#,
            ),
        ))
        .unwrap();
    let ticker = next_item(&mut ticker_stream).await;
    assert_eq!(ticker.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(ticker.quote_volume, Some(d("510")));
    drop(ticker_stream);

    assert_eq!(
        adapter
            .subscribe_force_orders(&ctx, spot_route())
            .await
            .err()
            .unwrap(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::ForceOrder)
    );
    assert!(
        bad_adapter
            .subscribe_force_orders(&ctx, swap_route())
            .await
            .is_err()
    );
    let mut liq_stream = adapter
        .subscribe_force_orders(&ctx, swap_route())
        .await
        .unwrap();
    wait_for_frame(
        &frames,
        "/ws/v5/public",
        r#""channel":"liquidation-orders""#,
    )
    .await;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":"bad"}"#,
            ),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[{"instId":"UNINDEXED-USDT-SWAP","details":[{"posSide":"long","bkPx":"10","sz":"1","ts":"1700000000000"}]},{"instId":"BTC-USDT-SWAP","details":[{"posSide":"short","bkPx":"65000","sz":"4","ts":"1700000000000"}]}]}"#,
            ),
        ))
        .unwrap();
    let liq = next_item(&mut liq_stream).await;
    assert_eq!(liq.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(liq.position_side, PositionSide::Short);
    assert_eq!(liq.price, d("65000"));
    drop(liq_stream);
    wait_for_frame(
        &frames,
        "/ws/v5/public",
        r#""op":"unsubscribe","args":[{"channel":"liquidation-orders""#,
    )
    .await;

    let mut err_stream = adapter
        .subscribe_trades(&ctx, spot_listing("ETH/USDT"))
        .await
        .unwrap();
    let sub_req = wait_for_frame(&frames, "/ws/v5/public", "ETH-USDT").await;
    let parsed_req: serde_json::Value = serde_json::from_str(&sub_req).unwrap();
    let latest_id = parsed_req["id"].as_str().unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(format!(
                r#"{{"event":"error","id":"{latest_id}","code":"60012","msg":"invalid"}}"#
            )),
        ))
        .unwrap();
    let mut saw_proto_close = false;
    let err_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < err_deadline {
        match tokio::time::timeout(Duration::from_millis(200), err_stream.recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Protocol)))) => {
                saw_proto_close = true;
            }
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(saw_proto_close);

    let session = connect_ws(&ctx, &endpoints, OkxWsTarget::Public)
        .await
        .unwrap();
    session.close();
    assert_eq!(
        subscribe_session(
            session,
            99,
            100,
            &OkxWsFilter::Instrument {
                channel: s("trades"),
                inst_id: s("BTC-USDT"),
            },
        )
        .err()
        .unwrap(),
        MarketError::ServiceClosed
    );
}

#[tokio::test]
async fn disconnect_clears_catalog_and_resets_sub_id() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let mode = Arc::new(AtomicUsize::new(0));
    let http_addr = spawn_okx_http_server(Arc::clone(&queries), Arc::clone(&mode)).await;
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (ws_addr, _push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{http_addr}"), format!("ws://{ws_addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _, _) = test_context(OkxRegion::Global);
    let cancel = CancellationToken::new();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    let loaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!loaded.listings.is_empty());
    let spot_tickers = adapter.all_tickers(&ctx, spot_route()).await.unwrap();
    assert_eq!(spot_tickers.len(), 1);
    assert_eq!(spot_tickers[0].listing, spot_listing("BTC/USDT"));

    let sub1 = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    let frame1 = wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    assert!(frame1.contains(r#""id":"1""#));
    drop(sub1);
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"unsubscribe""#).await;

    adapter.disconnect();
    adapter.disconnect();

    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );

    frames.lock().await.clear();
    let sub_after = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    let frame_after = wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    assert!(frame_after.contains(r#""id":"1""#));
    drop(sub_after);

    let reloaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!reloaded.listings.is_empty());
    assert_eq!(
        adapter.all_tickers(&ctx, spot_route()).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn probe_target_tracks_region_and_endpoint_override() {
    let default_adapter = OkxAdapter::new();
    let (ctx, venues_tx, _) = test_context(OkxRegion::Global);
    assert_eq!(
        default_adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url: Url::parse("wss://ws.okx.com/ws/v5/public").unwrap(),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    );

    for (region, expected_url) in [
        (
            OkxRegion::UnitedStatesAustralia,
            "wss://wsus.okx.com/ws/v5/public",
        ),
        (OkxRegion::Europe, "wss://wseea.okx.com/ws/v5/public"),
        (OkxRegion::Global, "wss://ws.okx.com/ws/v5/public"),
    ] {
        venues_tx
            .send(Arc::new(VenuesSnapshot {
                settings: VenueSettings {
                    okx_region: region,
                    ..VenueSettings::default()
                },
                generation: 2,
                longbridge_credentials_generation: 1,
                kalshi_credentials_generation: 1,
            }))
            .unwrap();
        assert_eq!(
            default_adapter.probe_target(&ctx),
            Some(VenueProbeTarget {
                route_key: OKX_ROUTE_KEY,
                url: Url::parse(expected_url).unwrap(),
                label: SmolStr::new_static("OKX"),
                short_label: SmolStr::new_static("OKX"),
            })
        );
    }

    let override_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new(
        "http://127.0.0.1:8080",
        "ws://127.0.0.1:8080",
    ));
    assert_eq!(
        override_adapter.probe_target(&ctx),
        Some(VenueProbeTarget {
            route_key: OKX_ROUTE_KEY,
            url: Url::parse("ws://127.0.0.1:8080/ws/v5/public").unwrap(),
            label: SmolStr::new_static("OKX"),
            short_label: SmolStr::new_static("OKX"),
        })
    );

    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("http://127.0.0.1", "://bad"));
    assert_eq!(bad_adapter.probe_target(&ctx), None);
}

#[test]
fn perp_snapshot_dto_parsing_funding_intervals_and_linear_filtering() {
    assert!(!scope_capabilities(OkxScope::Spot).contains(CapabilityId::PerpSnapshots));
    assert!(scope_capabilities(OkxScope::Swap).contains(CapabilityId::PerpSnapshots));

    let spot = spot_route();
    let swap = swap_route();
    let spot_info = parse_instrument(OkxScope::Spot, &spot, &base_spot_instrument()).unwrap();
    let usdt_swap_info = parse_instrument(OkxScope::Swap, &swap, &base_swap_instrument()).unwrap();

    let mut usdc_swap_dto = base_swap_instrument();
    usdc_swap_dto.inst_id = c("ETH-USDC-SWAP");
    usdc_swap_dto.settle_ccy = c("USDC");
    usdc_swap_dto.uly = c("ETH-USDC");
    usdc_swap_dto.inst_family = c("ETH-USDC");
    let usdc_swap_info = parse_instrument(OkxScope::Swap, &swap, &usdc_swap_dto).unwrap();

    let mut inv_swap_dto = base_swap_instrument();
    inv_swap_dto.inst_id = c("BTC-USD-SWAP");
    inv_swap_dto.settle_ccy = c("BTC");
    inv_swap_dto.ct_type = c("inverse");
    inv_swap_dto.uly = c("BTC-USD");
    inv_swap_dto.inst_family = c("");
    let inv_swap_info = parse_instrument(OkxScope::Swap, &swap, &inv_swap_dto).unwrap();

    let mut mismatch_settle_dto = base_swap_instrument();
    mismatch_settle_dto.inst_id = c("SOL-USDT-BTC-SWAP");
    mismatch_settle_dto.settle_ccy = c("BTC");
    mismatch_settle_dto.ct_type = c("inverse");
    mismatch_settle_dto.uly = c("SOL-USDT");
    mismatch_settle_dto.inst_family = c("SOL-USDT");
    let mismatch_settle_info =
        parse_instrument(OkxScope::Swap, &swap, &mismatch_settle_dto).unwrap();

    let catalog = CatalogIndex::from_listings(&[
        spot_info,
        usdt_swap_info,
        usdc_swap_info,
        inv_swap_info,
        mismatch_settle_info,
    ]);
    assert_eq!(
        catalog.resolve_linear_perp_listing(&swap, "BTC-USDT-SWAP"),
        Some(swap_listing("BTC/USDT:USDT"))
    );
    assert_eq!(
        catalog.resolve_linear_perp_listing(&swap, "ETH-USDC-SWAP"),
        Some(swap_listing("ETH/USDC:USDC"))
    );
    assert_eq!(
        catalog.resolve_listing(&swap, "BTC-USD-SWAP"),
        Some(swap_listing("BTC/USD:BTC"))
    );
    assert_eq!(
        catalog.resolve_linear_perp_listing(&swap, "BTC-USD-SWAP"),
        None
    );
    assert_eq!(
        catalog.resolve_linear_perp_listing(&swap, "SOL-USDT-BTC-SWAP"),
        None
    );
    assert_eq!(
        catalog.swap_inverse_contract_size("BTC-USD-SWAP"),
        Some(d("0.01"))
    );
    assert_eq!(catalog.swap_inverse_contract_size("BTC-USDT-SWAP"), None);
    assert_eq!(catalog.resolve_linear_perp_listing(&spot, "BTC-USDT"), None);
    assert_eq!(catalog.resolve_linear_perp_listing(&swap, "UNKNOWN"), None);

    let oi_dto: OkxPublicOpenInterestDto<'_> = serde_json::from_str(
        r#"{"instType":"SWAP","instId":"BTC-USDT-SWAP","oi":"5000","oiCcy":"50.25","oiUsd":"2562750.5","ts":"1700000000000"}"#,
    )
    .unwrap();
    let oi_parsed = parse_public_open_interest(&oi_dto);
    assert_eq!(oi_parsed.quantity, Some(d("50.25")));
    assert_eq!(oi_parsed.notional, Some(d("2562750.5")));

    let oi_partial: OkxPublicOpenInterestDto<'_> =
        serde_json::from_str(r#"{"instId":"SOL-USDT-SWAP","oiCcy":"0","oiUsd":""}"#).unwrap();
    let oi_partial_parsed = parse_public_open_interest(&oi_partial);
    assert_eq!(oi_partial_parsed.quantity, Some(d("0")));
    assert_eq!(oi_partial_parsed.notional, None);

    let oi_invalid: OkxPublicOpenInterestDto<'_> =
        serde_json::from_str(r#"{"instId":"BAD-USDT-SWAP","oiCcy":"-1","oiUsd":"bad"}"#).unwrap();
    let oi_invalid_parsed = parse_public_open_interest(&oi_invalid);
    assert_eq!(oi_invalid_parsed.quantity, None);
    assert_eq!(oi_invalid_parsed.notional, None);

    let t0 = UnixMillis::new(1_700_000_000_000).unwrap();
    let t_1h = UnixMillis::new(1_700_003_600_000).unwrap();
    let t_4h = UnixMillis::new(1_700_014_400_000).unwrap();
    let t_8h = UnixMillis::new(1_700_028_800_000).unwrap();
    let t_8h_minus_1ms = UnixMillis::new(1_700_028_799_999).unwrap();
    let t_8h_plus_1ms = UnixMillis::new(1_700_028_800_001).unwrap();
    let t_24h = UnixMillis::new(1_700_086_400_000).unwrap();
    let t_25h = UnixMillis::new(1_700_090_000_000).unwrap();
    let t_sub_1h_jitter = UnixMillis::new(1_700_003_599_999).unwrap();
    let t_sub_half_h = UnixMillis::new(1_700_001_799_999).unwrap();

    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t_1h)), 1);
    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t_4h)), 4);
    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t_8h)), 8);
    assert_eq!(
        compute_funding_interval_hours(Some(t0), Some(t_8h_minus_1ms)),
        8
    );
    assert_eq!(
        compute_funding_interval_hours(Some(t0), Some(t_8h_plus_1ms)),
        8
    );
    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t_24h)), 24);
    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t_25h)), 8);
    assert_eq!(
        compute_funding_interval_hours(Some(t0), Some(t_sub_1h_jitter)),
        1
    );
    assert_eq!(
        compute_funding_interval_hours(Some(t0), Some(t_sub_half_h)),
        8
    );
    assert_eq!(compute_funding_interval_hours(Some(t_4h), Some(t0)), 8);
    assert_eq!(compute_funding_interval_hours(Some(t0), Some(t0)), 8);
    assert_eq!(compute_funding_interval_hours(None, Some(t_8h)), 8);
    assert_eq!(compute_funding_interval_hours(Some(t0), None), 8);
    assert_eq!(compute_funding_interval_hours(None, None), 8);

    let fr_pos: OkxFundingRateDto<'_> = serde_json::from_str(
        r#"{"instType":"SWAP","instId":"BTC-USDT-SWAP","fundingRate":"0.0001","fundingTime":"1700000000000","nextFundingTime":"1700028800000"}"#,
    )
    .unwrap();
    let fr_pos_parsed = parse_funding_rate(&fr_pos);
    assert_eq!(fr_pos_parsed.rate, Some(d("0.0001")));
    assert_eq!(fr_pos_parsed.interval_hours, 8);
    assert_eq!(fr_pos_parsed.next_funding_time, Some(t0));

    let fr_neg_sci: OkxFundingRateDto<'_> = serde_json::from_str(
        r#"{"instId":"ETH-USDC-SWAP","fundingRate":"-1.5e-4","fundingTime":"1700000000000","nextFundingTime":"1700014400000"}"#,
    )
    .unwrap();
    let fr_neg_parsed = parse_funding_rate(&fr_neg_sci);
    assert_eq!(fr_neg_parsed.rate, Some(d("-0.00015")));
    assert_eq!(fr_neg_parsed.interval_hours, 4);
    assert_eq!(fr_neg_parsed.next_funding_time, Some(t0));

    let fr_only_next: OkxFundingRateDto<'_> = serde_json::from_str(
        r#"{"instId":"SOL-USDT-SWAP","fundingRate":"","fundingTime":"","nextFundingTime":"1700028800000"}"#,
    )
    .unwrap();
    let fr_only_next_parsed = parse_funding_rate(&fr_only_next);
    assert_eq!(fr_only_next_parsed.rate, None);
    assert_eq!(fr_only_next_parsed.interval_hours, 8);
    assert_eq!(fr_only_next_parsed.next_funding_time, Some(t_8h));

    let fr_empty: OkxFundingRateDto<'_> =
        serde_json::from_str(r#"{"instId":"DOGE-USDT-SWAP"}"#).unwrap();
    let fr_empty_parsed = parse_funding_rate(&fr_empty);
    assert_eq!(fr_empty_parsed.rate, None);
    assert_eq!(fr_empty_parsed.interval_hours, 8);
    assert_eq!(fr_empty_parsed.next_funding_time, None);

    let mp_ok: OkxMarkPriceDto<'_> = serde_json::from_str(
        r#"{"instType":"SWAP","instId":"BTC-USDT-SWAP","markPx":"51250.5","ts":"1700000000000"}"#,
    )
    .unwrap();
    assert_eq!(parse_mark_price(&mp_ok), Some(d("51250.5")));

    for bad_mp in ["", "0", "-10", "bad"] {
        let dto = OkxMarkPriceDto {
            inst_id: c("BTC-USDT-SWAP"),
            mark_px: c(bad_mp),
        };
        assert_eq!(parse_mark_price(&dto), None);
    }

    let ticker_dto = OkxTickerDto {
        inst_id: c("BTC-USDT-SWAP"),
        ts: c("1700000000000"),
        open_24h: c("50000"),
        high_24h: c("52000"),
        low_24h: c("49000"),
        last: c("51000"),
        vol_24h: c("1000"),
        vol_ccy_24h: c("10"),
    };
    let full = parse_perp_snapshot(
        swap_listing("BTC/USDT:USDT"),
        &ticker_dto,
        Some(&oi_parsed),
        Some(&fr_pos_parsed),
        Some(d("51250.5")),
    )
    .unwrap();
    assert_eq!(full.listing, swap_listing("BTC/USDT:USDT"));
    assert_eq!(full.timestamp, t0);
    assert_eq!(full.open, d("50000"));
    assert_eq!(full.high, Some(d("52000")));
    assert_eq!(full.low, Some(d("49000")));
    assert_eq!(full.last, d("51000"));
    assert_eq!(full.volume, d("1000"));
    assert_eq!(full.quote_volume, Some(d("512505.0")));
    assert_eq!(full.mark_price, Some(d("51250.5")));
    assert_eq!(full.index_price, None);
    assert_eq!(full.funding_rate, Some(d("0.0001")));
    assert_eq!(full.funding_interval_hours, Some(8));
    assert_eq!(full.next_funding_time, Some(t0));
    assert_eq!(full.open_interest, Some(d("50.25")));
    assert_eq!(full.open_interest_notional, Some(d("2562750.5")));

    let sparse =
        parse_perp_snapshot(swap_listing("BTC/USDT:USDT"), &ticker_dto, None, None, None).unwrap();
    assert_eq!(sparse.quote_volume, Some(d("510000")));
    assert_eq!(sparse.mark_price, None);
    assert_eq!(sparse.index_price, None);
    assert_eq!(sparse.funding_rate, None);
    assert_eq!(sparse.funding_interval_hours, Some(8));
    assert_eq!(sparse.next_funding_time, None);
    assert_eq!(sparse.open_interest, None);
    assert_eq!(sparse.open_interest_notional, None);

    let mut broken_ticker = ticker_dto;
    broken_ticker.ts = c("invalid");
    assert!(
        parse_perp_snapshot(
            swap_listing("BTC/USDT:USDT"),
            &broken_ticker,
            None,
            None,
            None,
        )
        .is_err()
    );
}

proptest! {
    #[test]
    fn proptest_funding_interval_hours_bounds(
        base_ms in 0i64..=4_000_000_000_000i64,
        valid_hours in 1u8..=24u8,
        jitter_ms in -10_000i64..=10_000i64,
        invalid_hours in 25i64..=200i64,
    ) {
        let current = UnixMillis::new(base_ms).unwrap();
        let next_valid = UnixMillis::new(
            base_ms + i64::from(valid_hours) * 3_600_000 + jitter_ms
        )
        .unwrap();
        prop_assert_eq!(
            compute_funding_interval_hours(Some(current), Some(next_valid)),
            valid_hours
        );

        let next_invalid = UnixMillis::new(base_ms + invalid_hours * 3_600_000).unwrap();
        prop_assert_eq!(
            compute_funding_interval_hours(Some(current), Some(next_invalid)),
            8
        );
    }
}

async fn spawn_okx_perp_snapshots_server(
    captured_queries: Arc<Mutex<Vec<String>>>,
    fail_mode: Arc<AtomicUsize>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let queries = Arc::clone(&captured_queries);
            let mode = Arc::clone(&fail_mode);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let queries = Arc::clone(&queries);
                            let mode = Arc::clone(&mode);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().unwrap_or("").to_owned();
                                if req.method() != http::Method::HEAD {
                                    queries.lock().await.push(format!("{path}?{query}"));
                                }
                                let active_fail = mode.load(Ordering::SeqCst);
                                let (status, body) = match path.as_str() {
                                    "/api/v5/public/instruments" if query == "instType=SPOT" => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT","baseCcy":"BTC","quoteCcy":"USDT","tickSz":"0.1","lotSz":"0.0001","state":"live"}
                                        ]}"#,
                                    ),
                                    "/api/v5/public/instruments" if query == "instType=SWAP" => (
                                        StatusCode::OK,
                                        r#"{"code":"0","msg":"","data":[
                                            {"instId":"BTC-USDT-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","ctVal":"0.01","ctMult":"1","ctType":"linear","uly":"BTC-USDT","instFamily":"BTC-USDT","state":"live"},
                                            {"instId":"ETH-USDC-SWAP","settleCcy":"USDC","tickSz":"0.01","lotSz":"0.01","ctVal":"0.1","ctMult":"1","ctType":"linear","uly":"ETH-USDC","instFamily":"ETH-USDC","state":"live"},
                                            {"instId":"SOL-USDT-SWAP","settleCcy":"USDT","tickSz":"0.01","lotSz":"1","ctVal":"1","ctMult":"1","ctType":"linear","uly":"SOL-USDT","instFamily":"SOL-USDT","state":"live"},
                                            {"instId":"DOGE-USDT-SWAP","settleCcy":"USDT","tickSz":"0.0001","lotSz":"1","ctVal":"1000","ctMult":"1","ctType":"linear","uly":"DOGE-USDT","instFamily":"DOGE-USDT","state":"live"},
                                            {"instId":"XRP-USDT-SWAP","settleCcy":"USDT","tickSz":"0.0001","lotSz":"1","ctVal":"100","ctMult":"1","ctType":"linear","uly":"XRP-USDT","instFamily":"XRP-USDT","state":"live"},
                                            {"instId":"BROKEN-USDT-SWAP","settleCcy":"USDT","tickSz":"0.01","lotSz":"1","ctVal":"1","ctMult":"1","ctType":"linear","uly":"BROKEN-USDT","instFamily":"BROKEN-USDT","state":"live"},
                                            {"instId":"BTC-USD-SWAP","settleCcy":"BTC","tickSz":"0.1","lotSz":"1","ctVal":"100","ctMult":"1","ctType":"inverse","uly":"BTC-USD","instFamily":"","state":"live"}
                                        ]}"#,
                                    ),
                                    "/api/v5/market/tickers" if query == "instType=SWAP" => {
                                        if active_fail == 1 {
                                            (StatusCode::SERVICE_UNAVAILABLE, "tickers down")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","msg":"","data":[
                                                    {"instId":"BTC-USDT-SWAP","ts":"1700000000000","open24h":"50000","high24h":"52000","low24h":"49000","last":"51000","vol24h":"1000","volCcy24h":"10"},
                                                    {"instId":"ETH-USDC-SWAP","ts":"1700000000000","open24h":"3000","high24h":"3150","low24h":"2950","last":"3050","vol24h":"2000","volCcy24h":"200"},
                                                    {"instId":"SOL-USDT-SWAP","ts":"1700000000000","open24h":"100","high24h":"","low24h":"","last":"105","vol24h":"500","volCcy24h":"500"},
                                                    {"instId":"DOGE-USDT-SWAP","ts":"1700000000000","open24h":"0.1","high24h":"0.12","low24h":"0.09","last":"0.11","vol24h":"100","volCcy24h":"100000"},
                                                    {"instId":"XRP-USDT-SWAP","ts":"1700000000000","open24h":"0.5","high24h":"0.55","low24h":"0.48","last":"0.52","vol24h":"0","volCcy24h":"0"},
                                                    {"instId":"BROKEN-USDT-SWAP","ts":"bad","open24h":"10","last":"11","vol24h":"1","volCcy24h":"1"},
                                                    {"instId":"BTC-USD-SWAP","ts":"1700000000000","open24h":"50000","high24h":"52000","low24h":"49000","last":"51000","vol24h":"800","volCcy24h":"8"},
                                                    {"instId":"UNINDEXED-USDT-SWAP","ts":"1700000000000","open24h":"1","last":"1.1","vol24h":"10","volCcy24h":"10"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/public/open-interest" if query == "instType=SWAP" => {
                                        if active_fail == 2 {
                                            (StatusCode::TOO_MANY_REQUESTS, r#"{"code":"50011","msg":"rate"}"#)
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","msg":"","data":[
                                                    {"instType":"SWAP","instId":"BTC-USDT-SWAP","oi":"5000","oiCcy":"50","oiUsd":"2560000","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"ETH-USDC-SWAP","oi":"10000","oiCcy":"1000","oiUsd":"3100000","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"SOL-USDT-SWAP","oi":"1200","oiCcy":"1200","oiUsd":"","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"XRP-USDT-SWAP","oi":"0","oiCcy":"0","oiUsd":"0","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"BTC-USD-SWAP","oi":"9000","oiCcy":"18","oiUsd":"900000","ts":"1700000000000"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/public/funding-rate" if query == "instId=ANY" => {
                                        if active_fail == 3 {
                                            (StatusCode::INTERNAL_SERVER_ERROR, "funding down")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","msg":"","data":[
                                                    {"instType":"SWAP","instId":"BTC-USDT-SWAP","fundingRate":"0.0001","fundingTime":"1700000000000","nextFundingTime":"1700028800000"},
                                                    {"instType":"SWAP","instId":"ETH-USDC-SWAP","fundingRate":"-0.00025","fundingTime":"1700000000000","nextFundingTime":"1700014400000"},
                                                    {"instType":"SWAP","instId":"SOL-USDT-SWAP","fundingRate":"0.00005","fundingTime":"1700000000000","nextFundingTime":"1700003600000"},
                                                    {"instType":"SWAP","instId":"XRP-USDT-SWAP","fundingRate":"","fundingTime":"1700000000000","nextFundingTime":"1700090000000"},
                                                    {"instType":"SWAP","instId":"BTC-USD-SWAP","fundingRate":"0.0002","fundingTime":"1700000000000","nextFundingTime":"1700028800000"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    "/api/v5/public/mark-price" if query == "instType=SWAP" => {
                                        if active_fail == 4 {
                                            (StatusCode::BAD_GATEWAY, "mark down")
                                        } else {
                                            (
                                                StatusCode::OK,
                                                r#"{"code":"0","msg":"","data":[
                                                    {"instType":"SWAP","instId":"BTC-USDT-SWAP","markPx":"51200","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"ETH-USDC-SWAP","markPx":"3100","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"SOL-USDT-SWAP","markPx":"","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"XRP-USDT-SWAP","markPx":"0","ts":"1700000000000"},
                                                    {"instType":"SWAP","instId":"BTC-USD-SWAP","markPx":"51200","ts":"1700000000000"}
                                                ]}"#,
                                            )
                                        }
                                    }
                                    _ => (StatusCode::NOT_FOUND, "not found"),
                                };
                                let resp = Response::builder()
                                    .status(status)
                                    .body(body.to_owned())
                                    .unwrap();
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

#[tokio::test]
async fn all_perp_snapshots_end_to_end_filtering_joins_and_errors() {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let fail_mode = Arc::new(AtomicUsize::new(0));
    let addr = spawn_okx_perp_snapshots_server(Arc::clone(&queries), Arc::clone(&fail_mode)).await;
    let endpoints = OkxEndpoints::new(format!("http://{addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints.clone());
    let bad_adapter = OkxAdapter::with_endpoints(OkxEndpoints::new("://bad", "://bad"));
    let (ctx, _tx, transport) = test_context(OkxRegion::Global);
    let cancel = CancellationToken::new();

    assert_eq!(
        adapter
            .all_perp_snapshots(&ctx, spot_route())
            .await
            .unwrap_err(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::PerpSnapshots)
    );
    assert!(
        adapter
            .all_perp_snapshots(&ctx, VenueRoute::new_static(VenueId::Binance, OKX_SWAP))
            .await
            .is_err()
    );
    assert!(
        adapter
            .all_perp_snapshots(&ctx, VenueRoute::new_static(VenueId::Okx, "margin"))
            .await
            .is_err()
    );
    assert!(
        bad_adapter
            .all_perp_snapshots(&ctx, swap_route())
            .await
            .is_err()
    );

    assert!(
        adapter
            .all_perp_snapshots(&ctx, swap_route())
            .await
            .unwrap()
            .is_empty()
    );

    let loaded = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(loaded.listings.len(), 8);

    queries.lock().await.clear();
    let snapshots = adapter
        .all_perp_snapshots(&ctx, swap_route())
        .await
        .unwrap();

    let recorded = queries.lock().await.clone();
    assert_eq!(recorded.len(), 4);
    assert!(recorded.contains(&"/api/v5/market/tickers?instType=SWAP".to_owned()));
    assert!(recorded.contains(&"/api/v5/public/open-interest?instType=SWAP".to_owned()));
    assert!(recorded.contains(&"/api/v5/public/funding-rate?instId=ANY".to_owned()));
    assert!(recorded.contains(&"/api/v5/public/mark-price?instType=SWAP".to_owned()));

    assert_eq!(snapshots.len(), 5);
    assert!(
        snapshots
            .iter()
            .all(|s| s.listing != swap_listing("BTC/USD:BTC"))
    );

    let t0 = UnixMillis::new(1_700_000_000_000).unwrap();

    let btc = snapshots
        .iter()
        .find(|s| s.listing == swap_listing("BTC/USDT:USDT"))
        .unwrap();
    assert_eq!(btc.timestamp, t0);
    assert_eq!(btc.open, d("50000"));
    assert_eq!(btc.high, Some(d("52000")));
    assert_eq!(btc.low, Some(d("49000")));
    assert_eq!(btc.last, d("51000"));
    assert_eq!(btc.volume, d("1000"));
    assert_eq!(btc.mark_price, Some(d("51200")));
    assert_eq!(btc.quote_volume, Some(d("512000")));
    assert_eq!(btc.index_price, None);
    assert_eq!(btc.funding_rate, Some(d("0.0001")));
    assert_eq!(btc.funding_interval_hours, Some(8));
    assert_eq!(btc.next_funding_time, Some(t0));
    assert_eq!(btc.open_interest, Some(d("50")));
    assert_eq!(btc.open_interest_notional, Some(d("2560000")));

    let eth = snapshots
        .iter()
        .find(|s| s.listing == swap_listing("ETH/USDC:USDC"))
        .unwrap();
    assert_eq!(eth.mark_price, Some(d("3100")));
    assert_eq!(eth.quote_volume, Some(d("620000")));
    assert_eq!(eth.funding_rate, Some(d("-0.00025")));
    assert_eq!(eth.funding_interval_hours, Some(4));
    assert_eq!(eth.next_funding_time, Some(t0));
    assert_eq!(eth.open_interest, Some(d("1000")));
    assert_eq!(eth.open_interest_notional, Some(d("3100000")));

    let sol = snapshots
        .iter()
        .find(|s| s.listing == swap_listing("SOL/USDT:USDT"))
        .unwrap();
    assert_eq!(sol.high, None);
    assert_eq!(sol.low, None);
    assert_eq!(sol.mark_price, None);
    assert_eq!(sol.quote_volume, Some(d("52500")));
    assert_eq!(sol.funding_rate, Some(d("0.00005")));
    assert_eq!(sol.funding_interval_hours, Some(1));
    assert_eq!(sol.open_interest, Some(d("1200")));
    assert_eq!(sol.open_interest_notional, None);

    let doge = snapshots
        .iter()
        .find(|s| s.listing == swap_listing("DOGE/USDT:USDT"))
        .unwrap();
    assert_eq!(doge.mark_price, None);
    assert_eq!(doge.quote_volume, Some(d("11000.00")));
    assert_eq!(doge.funding_rate, None);
    assert_eq!(doge.funding_interval_hours, Some(8));
    assert_eq!(doge.next_funding_time, None);
    assert_eq!(doge.open_interest, None);
    assert_eq!(doge.open_interest_notional, None);

    let xrp = snapshots
        .iter()
        .find(|s| s.listing == swap_listing("XRP/USDT:USDT"))
        .unwrap();
    assert_eq!(xrp.volume, d("0"));
    assert_eq!(xrp.quote_volume, Some(d("0.00")));
    assert_eq!(xrp.mark_price, None);
    assert_eq!(xrp.funding_rate, None);
    assert_eq!(xrp.funding_interval_hours, Some(8));
    assert_eq!(xrp.next_funding_time, Some(t0));
    assert_eq!(xrp.open_interest, Some(d("0")));
    assert_eq!(xrp.open_interest_notional, Some(d("0")));

    for mode in 1..=4 {
        fail_mode.store(mode, Ordering::SeqCst);
        assert!(
            adapter
                .all_perp_snapshots(&ctx, swap_route())
                .await
                .is_err()
        );
    }
    fail_mode.store(0, Ordering::SeqCst);

    let hub = MarketHub::new(
        ctx.runtime.clone(),
        Arc::clone(&transport),
        ctx.venues_config.clone(),
        Arc::clone(&ctx.secrets),
        vec![Arc::new(OkxAdapter::with_endpoints(endpoints))],
        ReconnectPolicy::default(),
    );
    hub.load(VenueId::Okx).await.unwrap();
    let hub_snaps = hub.all_perp_snapshots(swap_route()).await.unwrap();
    assert_eq!(hub_snaps, snapshots);
    assert_eq!(
        hub.all_perp_snapshots(spot_route()).await.unwrap_err(),
        MarketError::unsupported_capability(spot_route(), CapabilityId::PerpSnapshots)
    );
}

#[tokio::test]
async fn shared_ws_refcount_backpressure_resync_and_sub_id_isolation() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let (ws_addr, push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{ws_addr}"), format!("ws://{ws_addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _tx, _transport) = test_context(OkxRegion::Global);

    let sub_a = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    let mut sub_b = adapter
        .subscribe_trades(&ctx, spot_listing("BTC/USDT"))
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"trades""#).await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    let sub_count = frames
        .lock()
        .await
        .iter()
        .filter(|(p, m)| p == "/ws/v5/public" && m.contains(r#""op":"subscribe""#))
        .count();
    assert_eq!(sub_count, 1);

    drop(sub_a);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let unsub_after_first = frames
        .lock()
        .await
        .iter()
        .filter(|(p, m)| p == "/ws/v5/public" && m.contains(r#""op":"unsubscribe""#))
        .count();
    assert_eq!(unsub_after_first, 0);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[{"tradeId":"901","ts":"1700000000100","px":"60000","sz":"0.5","side":"buy"}]}"#,
            ),
        ))
        .unwrap();
    assert_eq!(next_item(&mut sub_b).await.id, 901);

    let sub_frame_json = frames
        .lock()
        .await
        .iter()
        .find(|(p, m)| p == "/ws/v5/public" && m.contains(r#""op":"subscribe""#))
        .map(|(_, m)| m.clone())
        .unwrap();
    let parsed_sub: serde_json::Value = serde_json::from_str(&sub_frame_json).unwrap();
    let sub_id_val: u64 = parsed_sub["id"].as_str().unwrap().parse().unwrap();
    let unsub_id_val = sub_id_val + 1;
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(format!(
                r#"{{"event":"error","id":"{unsub_id_val}","code":"60018","msg":"not subscribed"}}"#
            )),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":[{"tradeId":"902","ts":"1700000000200","px":"60001","sz":"0.25","side":"sell"}]}"#,
            ),
        ))
        .unwrap();
    assert_eq!(next_item(&mut sub_b).await.id, 902);

    drop(sub_b);
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"unsubscribe""#).await;

    frames.lock().await.clear();
    let mut book = adapter
        .subscribe_order_book(&ctx, spot_listing("BTC/USDT"), 50)
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""channel":"books""#).await;

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":500,"prevSeqId":-1,"ts":"1700000000000","bids":[["100","1","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    assert_eq!(next_item(&mut book).await.last_sequence, 500);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"update","data":[{"seqId":20,"prevSeqId":500,"ts":"1700000000100","bids":[["100","2","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"unsubscribe""#).await;
    let resub_count = frames
        .lock()
        .await
        .iter()
        .filter(|(p, m)| p == "/ws/v5/public" && m.contains(r#""op":"subscribe""#))
        .count();
    assert!(resub_count >= 2);

    push_tx
        .send((
            "/ws/v5/public".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":600,"prevSeqId":-1,"ts":"1700000000200","bids":[["100","3","0","1"]],"asks":[]}]}"#,
            ),
        ))
        .unwrap();
    assert_eq!(next_item(&mut book).await.last_sequence, 600);
    assert_eq!(book.state(), StreamState::Live);

    frames.lock().await.clear();
    for i in 1..=300u64 {
        let prev = 599 + i;
        let seq = 600 + i;
        let _ = push_tx.send((
            "/ws/v5/public".to_owned(),
            Frame::text(format!(
                r#"{{"arg":{{"channel":"books","instId":"BTC-USDT"}},"action":"update","data":[{{"seqId":{seq},"prevSeqId":{prev},"ts":"1700000000300","bids":[["100","4","0","1"]],"asks":[]}}]}}"#
            )),
        ));
    }
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"unsubscribe""#).await;
    wait_for_frame(&frames, "/ws/v5/public", r#""op":"subscribe""#).await;
    drop(book);
}

#[tokio::test]
async fn rest_partial_history_candles_zero_start_rate_limit_and_disconnect_race() {
    let base = Url::parse("https://openapi.okx.com").unwrap();
    let zero_url = build_candles_url(
        &base,
        "/api/v5/market/candles",
        "BTC-USDT",
        "1m",
        10,
        Some(UnixMillis::ZERO),
        None,
    );
    assert!(!zero_url.as_str().contains("before="));

    let mut asc = vec![1i64, 2, 3];
    ensure_ascending_by_key(&mut asc, |&x| x);
    assert_eq!(asc, vec![1, 2, 3]);
    let mut desc = vec![3i64, 2, 1];
    ensure_ascending_by_key(&mut desc, |&x| x);
    assert_eq!(desc, vec![1, 2, 3]);
    let mut mixed = vec![2i64, 5, 1, 4];
    ensure_ascending_by_key(&mut mixed, |&x| x);
    assert_eq!(mixed, vec![1, 2, 4, 5]);
    let mut single = vec![7i64];
    ensure_ascending_by_key(&mut single, |&x| x);
    assert_eq!(single, vec![7]);

    assert!(parse_http_date_millis("bad").is_none());
    assert!(parse_http_date_millis("Wed, 99 Oct 2025 07:28:00 GMT").is_none());
    assert!(parse_http_date_millis("Wed, 21 Xyz 2025 07:28:00 GMT").is_none());
    assert!(parse_http_date_millis("Wed, 21 Oct 2025 25:00:00 GMT").is_none());
    assert!(parse_http_date_millis("Wed, 21 Oct 2025 07:28:00 UTC").is_none());
    assert!(parse_http_date_millis("Wed, 21 Oct abcd 07:28:00 GMT").is_none());
    assert!(parse_http_date_millis("Wed, ab Oct 2025 07:28:00 GMT").is_none());

    let limits = OkxRateLimits::default();
    let mut hdr = http::HeaderMap::new();
    hdr.insert(
        http::header::RETRY_AFTER,
        http::HeaderValue::from_static("5"),
    );
    limits.record_retry_after(&hdr, 1_000);
    assert_eq!(limits.check(5_999), Err(MarketError::RateLimited));
    assert!(limits.check(6_000).is_ok());
    limits.clear();
    assert!(limits.check(2_000).is_ok());

    let mut hdr_date = http::HeaderMap::new();
    hdr_date.insert(
        http::header::RETRY_AFTER,
        http::HeaderValue::from_static("Wed, 21 Oct 2099 07:28:00 GMT"),
    );
    limits.record_retry_after(&hdr_date, 1_700_000_000_000);
    assert_eq!(
        limits.check(1_700_000_000_500),
        Err(MarketError::RateLimited)
    );
    limits.clear();

    let flt = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC-USDT"),
    };
    assert!(okx_ws_matches_filter(
        " { \"extra\" : [1, {\"k\":\"v\\\"x\"}] , \"arg\" : { \"channel\" : \"books\" , \"instId\" : \"BTC-USDT\" , \"extra\" : 1 } } ",
        1,
        &flt
    ));
    assert!(okx_ws_matches_filter(
        r#"{"id":"7","event":"error"}"#,
        7,
        &flt
    ));
    assert!(!okx_ws_matches_filter(
        r#"{"id":"8","event":"error"}"#,
        7,
        &flt
    ));
    assert!(!okx_ws_matches_filter(
        r#"{"event":"subscribe","id":"7"}"#,
        7,
        &flt
    ));
    assert!(!okx_ws_matches_filter(
        r#"{"id":123,"other":true}"#,
        7,
        &flt
    ));
    assert!(okx_ws_matches_filter(r#"{"\u0065vent":"error"}"#, 7, &flt));
    assert!(okx_ws_matches_filter(r#"{123:456}"#, 7, &flt));
    assert!(okx_ws_matches_filter(r#"{"arg":"not-obj"}"#, 7, &flt));
    assert!(okx_ws_matches_filter(
        r#"{"arg":{"channel":"books\"x"}}"#,
        7,
        &flt
    ));
    assert!(okx_ws_matches_filter(
        r#"{"arg":{"\u0063hannel":"books"}}"#,
        7,
        &flt
    ));
    assert!(okx_ws_matches_filter(
        r#"{"arg":{"channel":"books" "bad"}}"#,
        7,
        &flt
    ));
    assert!(okx_ws_matches_filter(r#"{"a":"unterminated"#, 7, &flt));
    assert!(okx_ws_matches_filter(r#"{"a":{"unclosed":1"#, 7, &flt));
    let type_flt = OkxWsFilter::InstType {
        channel: s("liquidation-orders"),
        inst_type: "SWAP",
    };
    assert!(okx_ws_matches_filter(
        r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"}}"#,
        1,
        &type_flt
    ));
    let escaped_req = OkxWsFilter::Instrument {
        channel: s("books"),
        inst_id: s("BTC\"\\USDT"),
    }
    .to_request(0, "subscribe");
    assert!(
        matches!(escaped_req, WsMessage::Text(t) if t.as_str().contains(r#"\"id\":\"0\""#) || t.as_str().contains(r#""id":"0""#))
    );

    let mode = Arc::new(AtomicUsize::new(0));
    let mode_clone = Arc::clone(&mode);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let m = Arc::clone(&mode_clone);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let m = Arc::clone(&m);
                            async move {
                                let path = req.uri().path().to_owned();
                                let query = req.uri().query().unwrap_or("").to_owned();
                                let cur = m.load(Ordering::SeqCst);
                                let resp = match path.as_str() {
                                    "/api/v5/public/instruments" if query == "instType=SPOT" => {
                                        if cur == 3 {
                                            tokio::time::sleep(Duration::from_millis(80)).await;
                                        }
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(
                                                r#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT","baseCcy":"BTC","quoteCcy":"USDT","tickSz":"0.1","lotSz":"0.0001","state":"live"}]}"#
                                                    .to_owned(),
                                            )
                                            .unwrap()
                                    }
                                    "/api/v5/public/instruments" if query == "instType=SWAP" => {
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(
                                                r#"{"code":"0","msg":"","data":[{"instId":"BTC-USD-SWAP","settleCcy":"BTC","tickSz":"0.1","lotSz":"1","ctVal":"100","ctMult":"1","ctType":"inverse","uly":"BTC-USD","instFamily":"BTC-USD","state":"live"}]}"#
                                                    .to_owned(),
                                            )
                                            .unwrap()
                                    }
                                    "/api/v5/market/candles" => Response::builder()
                                        .status(StatusCode::OK)
                                        .body(
                                            r#"{"code":"0","msg":"","data":[["1700000120000","102","105","101","104","10","1040","1040","1"],["1700000060000","101","103","100","102","10","1020","1020","1"]]}"#
                                                .to_owned(),
                                        )
                                        .unwrap(),
                                    "/api/v5/market/history-candles" => Response::builder()
                                        .status(StatusCode::OK)
                                        .body(
                                            r#"{"code":"0","msg":"","data":[["1700000060000","101","103","100","102","10","1020","1020","1"],["1700000000000","100","102","99","101","10","1010","1010","1"]]}"#
                                                .to_owned(),
                                        )
                                        .unwrap(),
                                    "/api/v5/market/ticker" => {
                                        if cur == 1 {
                                            Response::builder()
                                                .status(StatusCode::TOO_MANY_REQUESTS)
                                                .header(http::header::RETRY_AFTER, "60")
                                                .body(r#"{"code":"50011","msg":"rate"}"#.to_owned())
                                                .unwrap()
                                        } else {
                                            Response::builder()
                                                .status(StatusCode::OK)
                                                .body(
                                                    r#"{"code":"0","msg":"","data":[{"instId":"BTC-USD-SWAP","ts":"1700000000000","open24h":"50000","last":"51000","vol24h":"250","volCcy24h":"0.5"}]}"#
                                                        .to_owned(),
                                                )
                                                .unwrap()
                                        }
                                    }
                                    "/api/v5/market/tickers" => Response::builder()
                                        .status(StatusCode::OK)
                                        .body(
                                            r#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT","ts":"bad","open24h":"100","last":"105","vol24h":"1","volCcy24h":"100"}]}"#
                                                .to_owned(),
                                        )
                                        .unwrap(),
                                    _ => Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(String::new())
                                        .unwrap(),
                                };
                                Ok::<_, hyper::Error>(resp)
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let endpoints = OkxEndpoints::new(format!("http://{addr}"), format!("ws://{addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints);
    let (ctx, _tx, _transport) = test_context(OkxRegion::Global);
    let cancel = CancellationToken::new();
    adapter.load_catalog(&ctx, &cancel).await.unwrap();

    let merged = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: spot_listing("BTC/USDT"),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: UnixMillis::new(1_700_000_000_000),
                end: UnixMillis::new(1_700_000_120_000),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].open_time.as_i64(), 1_700_000_000_000);
    assert_eq!(merged[1].open_time.as_i64(), 1_700_000_060_000);
    assert_eq!(merged[2].open_time.as_i64(), 1_700_000_120_000);

    let inv_tk = adapter
        .ticker(&ctx, swap_listing("BTC/USD:BTC"))
        .await
        .unwrap();
    assert_eq!(inv_tk.quote_volume, Some(d("25000")));

    assert!(matches!(
        adapter.all_tickers(&ctx, spot_route()).await,
        Err(MarketError::Protocol { .. })
    ));

    mode.store(1, Ordering::SeqCst);
    assert_eq!(
        adapter
            .ticker(&ctx, swap_listing("BTC/USD:BTC"))
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    mode.store(0, Ordering::SeqCst);
    assert_eq!(
        adapter
            .ticker(&ctx, swap_listing("BTC/USD:BTC"))
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    adapter.disconnect();

    mode.store(3, Ordering::SeqCst);
    let adapter = Arc::new(adapter);
    let adapter_for_load = Arc::clone(&adapter);
    let ctx_for_load = ctx.clone();
    let load_task = tokio::spawn(async move {
        let tok = CancellationToken::new();
        adapter_for_load.load_catalog(&ctx_for_load, &tok).await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    adapter.disconnect();
    assert_eq!(
        load_task.await.unwrap().unwrap_err(),
        MarketError::Cancelled
    );
    assert!(
        adapter
            .all_tickers(&ctx, spot_route())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn dto_error_paths_swap_ws_candles_and_closed_session_resync() {
    use crate::{
        adapter::build_perp_snapshots_from_bodies,
        dto::{OptStrNonNegDecimal, StrNonNegDecimal, StrPositiveDecimal, StrU64, TradeSideWire},
    };

    assert!(serde_json::from_str::<StrPositiveDecimal>("123").is_err());
    assert!(serde_json::from_str::<StrNonNegDecimal>("123").is_err());
    assert!(serde_json::from_str::<OptStrNonNegDecimal>("123").is_err());
    assert_eq!(
        serde_json::from_str::<OptStrNonNegDecimal>("null")
            .unwrap()
            .0,
        None
    );
    assert!(serde_json::from_str::<StrUnixMillis>("123").is_err());
    assert!(serde_json::from_str::<StrU64>("123").is_err());
    assert!(serde_json::from_str::<TradeSideWire>("123").is_err());
    assert!(serde_json::from_str::<OkxBookLevels>("123").is_err());
    assert!(serde_json::from_str::<OkxBookLevels>("[123]").is_err());
    assert!(serde_json::from_str::<OkxSpotCandleWire>("123").is_err());
    assert!(serde_json::from_str::<OkxSwapCandleWire>("123").is_err());
    assert!(
        serde_json::from_str::<OkxSwapCandleWire>(
            r#"["1700000000000","1","1","1","1","1","1","","2"]"#
        )
        .is_err()
    );
    assert!(serde_json::from_str::<OkxOpenInterestWire>("123").is_err());
    assert!(serde_json::from_str::<OkxRatioWire>("123").is_err());
    assert!(serde_json::from_str::<OkxTakerVolumeWire>("123").is_err());

    assert!(decode_okx_response::<SmolStr>(br#"{"code":123}"#).is_err());
    assert_eq!(
        decode_okx_response::<SmolStr>(br#"{"code":"0","msg":"a\"b","extra":1,"data":["x"]}"#)
            .unwrap(),
        vec![s("x")]
    );
    let swap_candles = decode_candles_for_scope(
        OkxScope::Swap,
        br#"{"code":"0","data":[["1700000000000","100","105","99","103","10","5","","1"]]}"#,
    )
    .unwrap();
    assert_eq!(swap_candles.len(), 1);
    assert_eq!(swap_candles[0].quote_volume, d("515"));

    let swap = swap_route();
    let swap_info = parse_instrument(OkxScope::Swap, &swap, &base_swap_instrument()).unwrap();
    let cat = CatalogIndex::from_listings(&[swap_info]);
    let all_bad_snaps = build_perp_snapshots_from_bodies(
        &cat,
        &swap,
        br#"{"code":"0","data":[{"instId":"BTC-USDT-SWAP","ts":"bad","open24h":"1","last":"1","vol24h":"1","volCcy24h":"1"}]}"#,
        br#"{"code":"0","data":[]}"#,
        br#"{"code":"0","data":[]}"#,
        br#"{"code":"0","data":[]}"#,
    );
    assert!(matches!(all_bad_snaps, Err(MarketError::Protocol { .. })));

    let empty_cat = ArcSwap::from_pointee(CatalogIndex::default());
    let long_base = "a".repeat(40);
    let long_quote = "b".repeat(30);
    let (_, long_inst) = resolve_listing_inst_id(
        &empty_cat,
        &spot_listing(&format!("{long_base}/{long_quote}")),
    )
    .unwrap();
    assert_eq!(
        long_inst.as_str(),
        format!("{}-{}", "A".repeat(40), "B".repeat(30))
    );

    for month in [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ] {
        let dt = format!("Wed, 15 {month} 2025 12:30:45 GMT");
        assert!(parse_http_date_millis(&dt).is_some());
    }
    let mut empty_ra = http::HeaderMap::new();
    empty_ra.insert(
        http::header::RETRY_AFTER,
        http::HeaderValue::from_static(""),
    );
    let lim = OkxRateLimits::default();
    lim.record_retry_after(&empty_ra, 1000);
    assert!(lim.check(1000).is_ok());

    let frames = Arc::new(Mutex::new(Vec::new()));
    let (ws_addr, push_tx) = spawn_okx_ws_server(Arc::clone(&frames)).await;
    let endpoints = OkxEndpoints::new(format!("http://{ws_addr}"), format!("ws://{ws_addr}"));
    let adapter = OkxAdapter::with_endpoints(endpoints.clone());
    let (ctx, _tx, _transport) = test_context(OkxRegion::Global);

    let mut swap_c_stream = adapter
        .subscribe_candles(
            &ctx,
            swap_listing("BTC/USDT:USDT"),
            TimeFrame::Minute1,
            Adjustment::None,
        )
        .await
        .unwrap();
    wait_for_frame(&frames, "/ws/v5/business", r#""instId":"BTC-USDT-SWAP""#).await;
    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT-SWAP"},"data":"bad"}"#),
        ))
        .unwrap();
    push_tx
        .send((
            "/ws/v5/business".to_owned(),
            Frame::text(
                r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT-SWAP"},"data":[["1700000000000","100","105","99","103","10","5","","1"]]}"#,
            ),
        ))
        .unwrap();
    let sc = next_item(&mut swap_c_stream).await;
    assert_eq!(sc.quote_volume, d("515"));
    drop(swap_c_stream);

    let session = connect_ws(&ctx, &endpoints, OkxWsTarget::Public)
        .await
        .unwrap();
    session.close();
    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, out_rx) = data_stream_channel(16);
    let h_closed = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: Some(session),
            active_sub_id: Arc::new(AtomicU64::new(1)),
            next_ws_id: Arc::new(AtomicU64::new(2)),
            listing: spot_listing("BTC/USDT"),
            filter: OkxWsFilter::Instrument {
                channel: s("books"),
                inst_id: s("BTC-USDT"),
            },
            tracker: OkxBookTracker::new(false),
        },
    ));
    raw_tx.mark_gap();
    h_closed.await.unwrap();
    assert_eq!(
        out_rx.state(),
        StreamState::Closed(StreamCloseReason::ResyncFailed)
    );
    drop(raw_tx);

    let (raw_tx, raw_rx) = data_stream_channel(16);
    let (out_tx, mut out_rx) = data_stream_channel(16);
    let h_b5 = tokio::spawn(drive_book_stream(
        raw_rx,
        out_tx,
        BookPumpConfig {
            session: None,
            active_sub_id: Arc::new(AtomicU64::new(1)),
            next_ws_id: Arc::new(AtomicU64::new(2)),
            listing: spot_listing("BTC/USDT"),
            filter: OkxWsFilter::Instrument {
                channel: s("books5"),
                inst_id: s("BTC-USDT"),
            },
            tracker: OkxBookTracker::new(true),
        },
    ));
    raw_tx.mark_gap();
    let mut saw_b5_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && !saw_b5_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(100), out_rx.recv()).await
        {
            saw_b5_gap = true;
        }
    }
    assert!(saw_b5_gap);
    drop(raw_tx);
    h_b5.await.unwrap();
}
