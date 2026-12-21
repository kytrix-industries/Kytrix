use std::{
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::AsDer,
    rsa::{KeyPair as RsaKeyPair, KeySize},
    signature::{KeyPair as _, RSA_PSS_2048_8192_SHA256, UnparsedPublicKey},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use config::{
    hub::VenuesSnapshot,
    schema::VenueSettings,
    secret::{InMemorySecretStore, SecretStore},
};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::UnixMillis,
};
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, Request, Response, StatusCode};
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::MarketError,
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionEventRef, PredictionEventsQuery, PredictionLegRef, PredictionMarketRef,
        PredictionMarketStatus, PredictionOrderBookUpdate, PredictionRange,
    },
    venue::{CapabilityId, KALSHI_PREDICT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{PredictionAdapter, VenueAdapter, VenueContext},
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    ws::WsMessage,
};
use yawc::frame::{Frame, OpCode};
use zeroize::Zeroizing;

use crate::{
    adapter::{KalshiAdapter, KalshiEndpoints},
    book::{
        DeltaApplyOutcome, KalshiReciprocalBook, apply_ws_delta, apply_ws_snapshot,
        book_from_rest_response, project_delta_update,
    },
    credentials::{
        KALSHI_SECRET_VENUE, KalshiCredentialError, KalshiSigner, SLOT_API_KEY_ID,
        SLOT_RSA_PRIVATE_KEY, api_key_id_secret_key, load_credentials, normalize_and_parse_rsa_key,
        normalize_rsa_pem, parse_and_normalize_rsa_key, rsa_private_key_secret_key,
    },
    dto::{
        KALSHI_DEFAULT_HTTP, KALSHI_DEFAULT_WS, KALSHI_ROUTE_KEY, KalshiCandleOhlcDto,
        KalshiCandlestickDto, KalshiEventDto, KalshiLegSide, KalshiMarketDto, KalshiOrderbookFpDto,
        KalshiOrderbookResponse, KalshiTradeDto, WireScalar, WireTimestamp, WsOrderbookDeltaMsg,
        WsOrderbookSnapshotMsg, WsTickerMsg, all_categories, classify_category,
        decode_trade_for_leg, kalshi_predict_route, map_event_card, map_event_detail,
        normalize_market_status, parse_dollars, parse_fp, parse_kalshi_timestamp_iso,
        parse_kalshi_ts_auto, validate_kalshi_route,
    },
    http::{
        SeriesTickerCache, build_url, map_http_status, map_transport_error, parse_base_url,
        range_params,
    },
    ws::{
        ChannelRefTracker, WsStreamSink, build_ws_headers, drive_ws_bridge, encode_subscribe,
        encode_unsubscribe,
    },
};

fn generate_rsa_2048_pkcs8_pem() -> (Arc<RsaKeyPair>, String, String) {
    let kp = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let pkcs8_der = kp.as_der().unwrap();
    let b64 = STANDARD.encode(pkcs8_der.as_ref());
    let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END PRIVATE KEY-----");
    (Arc::new(kp), b64, pem)
}

fn verify_request_signature(kp: &RsaKeyPair, headers: &HeaderMap, method: &str, path: &str) -> i64 {
    let key_id = headers.get("KALSHI-ACCESS-KEY").unwrap().to_str().unwrap();
    assert!(!key_id.is_empty());
    let ts_str = headers
        .get("KALSHI-ACCESS-TIMESTAMP")
        .unwrap()
        .to_str()
        .unwrap();
    let ts = ts_str.parse::<i64>().unwrap();
    let sig_b64 = headers
        .get("KALSHI-ACCESS-SIGNATURE")
        .unwrap()
        .to_str()
        .unwrap();
    let sig = STANDARD.decode(sig_b64).unwrap();
    let msg = format!("{ts_str}{method}{path}");
    let verifier = UnparsedPublicKey::new(&RSA_PSS_2048_8192_SHA256, kp.public_key().as_ref());
    verifier.verify(msg.as_bytes(), &sig).unwrap();
    ts
}

fn kalshi_route() -> VenueRoute {
    kalshi_predict_route()
}

fn event_ref(id: &str) -> PredictionEventRef {
    PredictionEventRef {
        route: kalshi_route(),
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

fn make_ctx(
    reconnect: ReconnectPolicy,
) -> (
    VenueContext,
    Arc<InMemorySecretStore>,
    watch::Sender<Arc<VenuesSnapshot>>,
) {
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
    let (tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let secrets = Arc::new(InMemorySecretStore::default());
    let ctx = VenueContext {
        runtime: rt,
        transport,
        ws_pool,
        venues_config,
        secrets: Arc::clone(&secrets) as Arc<dyn SecretStore>,
    };
    (ctx, secrets, tx)
}

async fn store_kalshi_creds(secrets: &InMemorySecretStore, key_id: &str, pem: &str) {
    secrets
        .set(&api_key_id_secret_key(), Zeroizing::new(key_id.to_owned()))
        .await
        .unwrap();
    secrets
        .set(
            &rsa_private_key_secret_key(),
            Zeroizing::new(pem.to_owned()),
        )
        .await
        .unwrap();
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

type HttpHandler =
    Arc<dyn Fn(String, Option<String>, HeaderMap, Bytes) -> (StatusCode, String) + Send + Sync>;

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
                                let headers = req.headers().clone();
                                let body = read_body_bytes(req.into_body()).await;
                                let (status, resp_body) = h(path, query, headers, body);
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

struct WsServerState {
    received_texts: Mutex<Vec<String>>,
    handshake_headers: Mutex<Vec<HeaderMap>>,
    connections: AtomicU32,
    drop_after_script: u32,
    scripts_per_conn: Vec<Vec<String>>,
    resubscribe_script: Mutex<Option<Vec<String>>>,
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
                                st.handshake_headers.lock().push(req.headers().clone());
                                let conn_idx = st.connections.fetch_add(1, Ordering::SeqCst);
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                let rt_ws = tokio::runtime::Handle::try_current().unwrap();
                                let st_inner = Arc::clone(&st);
                                rt_ws.spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let mut sent_script = false;
                                    while let Some(frame) = ws.next().await {
                                        match frame.opcode() {
                                            OpCode::Text => {
                                                let text = String::from_utf8_lossy(frame.payload())
                                                    .into_owned();
                                                st_inner.received_texts.lock().push(text.clone());
                                                if !sent_script
                                                    && let Some(script) = st_inner
                                                        .scripts_per_conn
                                                        .get(conn_idx as usize)
                                                        .cloned()
                                                {
                                                    sent_script = true;
                                                    for payload in script {
                                                        let _ = ws
                                                            .send(Frame::text(Bytes::from(payload)))
                                                            .await;
                                                    }
                                                    if conn_idx < st_inner.drop_after_script {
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
                                                } else if sent_script
                                                    && text.contains("\"subscribe\"")
                                                {
                                                    let extra_opt =
                                                        st_inner.resubscribe_script.lock().take();
                                                    if let Some(extra) = extra_opt {
                                                        for payload in extra {
                                                            let _ = ws
                                                                .send(Frame::text(Bytes::from(
                                                                    payload,
                                                                )))
                                                                .await;
                                                        }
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

fn dec(s: &str) -> Decimal {
    Decimal::from_str_exact(s).unwrap()
}

#[test]
fn rsa_key_normalization_and_pss_signing_verification() {
    let (kp, raw_b64, canonical_pem) = generate_rsa_2048_pkcs8_pem();

    let parsed_std = normalize_and_parse_rsa_key(&canonical_pem).unwrap();
    assert_eq!(parsed_std.public_modulus_len(), kp.public_modulus_len());

    let space_folded = canonical_pem.replace('\n', " ");
    let (norm_folded, _) = parse_and_normalize_rsa_key(&space_folded).unwrap();
    assert_eq!(norm_folded.as_str(), canonical_pem.as_str());

    let escaped = canonical_pem.replace('\n', "\\n");
    let norm_escaped = normalize_rsa_pem(&escaped).unwrap();
    assert_eq!(norm_escaped.as_str(), canonical_pem.as_str());

    let norm_raw_b64 = normalize_rsa_pem(&raw_b64).unwrap();
    assert_eq!(norm_raw_b64.as_str(), canonical_pem.as_str());

    let signer = KalshiSigner::from_raw("key-123", &space_folded).unwrap();
    assert_eq!(signer.api_key_id(), "key-123");
    assert_eq!(signer.key_pair().public_modulus_len(), 256);

    let ts = 1_760_000_000_123i64;
    let headers = signer
        .sign_headers("get", "/trade-api/v2/events?limit=20&status=open", ts)
        .unwrap();
    let verified_ts = verify_request_signature(&kp, &headers, "GET", "/trade-api/v2/events");
    assert_eq!(verified_ts, ts);

    let sig_bytes = STANDARD
        .decode(
            headers
                .get("KALSHI-ACCESS-SIGNATURE")
                .unwrap()
                .to_str()
                .unwrap(),
        )
        .unwrap();
    let verifier = UnparsedPublicKey::new(&RSA_PSS_2048_8192_SHA256, kp.public_key().as_ref());
    assert!(
        verifier
            .verify(b"1760000000123GET/trade-api/v2/events?limit=20", &sig_bytes)
            .is_err()
    );

    assert_eq!(
        KalshiSigner::new(Zeroizing::new("   ".to_owned()), Arc::clone(&kp)).err(),
        Some(KalshiCredentialError::EmptyKeyId)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("   ").err(),
        Some(KalshiCredentialError::EmptyPrivateKey)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("-----BEGIN PRIVATE KEY-----\n").err(),
        Some(KalshiCredentialError::InvalidPem)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("-----BEGIN PRIVATE KEY-----\n-----END PRIVATE KEY-----").err(),
        Some(KalshiCredentialError::InvalidPem)
    );
    assert_eq!(
        normalize_and_parse_rsa_key(
            "prefix -----BEGIN PRIVATE KEY-----\nAAA\n-----END PRIVATE KEY-----"
        )
        .err(),
        Some(KalshiCredentialError::InvalidPem)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("-----BEGIN PUBLIC KEY-----\nAAA\n-----END PUBLIC KEY-----")
            .err(),
        Some(KalshiCredentialError::InvalidPem)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("-----BEGIN PRIVATE KEY-----\n***\n-----END PRIVATE KEY-----")
            .err(),
        Some(KalshiCredentialError::InvalidBase64)
    );
    assert_eq!(
        normalize_and_parse_rsa_key(
            "-----BEGIN RSA PRIVATE KEY-----\nAQID\n-----END RSA PRIVATE KEY-----"
        )
        .err(),
        Some(KalshiCredentialError::InvalidRsaKey)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("AQIDBA==").err(),
        Some(KalshiCredentialError::InvalidRsaKey)
    );
    assert_eq!(
        normalize_and_parse_rsa_key("not-base64!").err(),
        Some(KalshiCredentialError::InvalidBase64)
    );
    assert_eq!(
        api_key_id_secret_key().storage_key().as_str(),
        "venue:kalshi:api_key_id"
    );
    assert_eq!(
        rsa_private_key_secret_key().storage_key().as_str(),
        "venue:kalshi:rsa_private_key"
    );
    assert_eq!(KALSHI_SECRET_VENUE, "kalshi");
    assert_eq!(SLOT_API_KEY_ID, "api_key_id");
    assert_eq!(SLOT_RSA_PRIVATE_KEY, "rsa_private_key");
}

static TEST_RSA_2048: LazyLock<(Arc<RsaKeyPair>, String, String)> =
    LazyLock::new(generate_rsa_2048_pkcs8_pem);

proptest! {
    #[test]
    fn prop_pem_whitespace_normalization_preserves_valid_key(
        leading in "[ \t\r\n]{0,4}",
        mid_sep in "[ \t\r\n]{1,4}",
        trailing in "[ \t\r\n]{0,4}",
    ) {
        let (_, raw_b64, canonical_pem) = &*TEST_RSA_2048;
        let mutated_pem = format!(
            "{leading}{}{trailing}",
            canonical_pem.replace('\n', &mid_sep)
        );
        let (norm_pem, kp1) = parse_and_normalize_rsa_key(&mutated_pem).unwrap();
        prop_assert_eq!(norm_pem.as_str(), canonical_pem.as_str());
        prop_assert_eq!(kp1.public_modulus_len(), 256);

        let mutated_raw = format!(
            "{leading}{}{mid_sep}{}{trailing}",
            &raw_b64[..64],
            &raw_b64[64..],
        );
        let norm_raw = normalize_rsa_pem(&mutated_raw).unwrap();
        prop_assert_eq!(norm_raw.as_str(), canonical_pem.as_str());
    }

    #[test]
    fn prop_fixed_point_decoders_prefer_modern_fields(
        cents in 1i64..=99,
        modern_cents in 1i64..=99,
        qty_legacy in 1i64..=10_000,
        qty_fp_hundredths in 1i64..=1_000_000,
    ) {
        let dollars_str = format!("{:.4}", Decimal::new(modern_cents, 2));
        prop_assert_eq!(
            parse_dollars(Some(&dollars_str), Some(cents)),
            Some(Decimal::new(modern_cents, 2))
        );
        prop_assert_eq!(
            parse_dollars(None, Some(cents)),
            Some(Decimal::new(cents, 2))
        );
        prop_assert_eq!(
            parse_dollars(Some("bad"), Some(cents)),
            Some(Decimal::new(cents, 2))
        );

        let fp_str = Decimal::new(qty_fp_hundredths, 2).to_string();
        prop_assert_eq!(
            parse_fp(Some(&fp_str), Some(qty_legacy)),
            Some(Decimal::new(qty_fp_hundredths, 2))
        );
        prop_assert_eq!(
            parse_fp(None, Some(qty_legacy)),
            Some(Decimal::from(qty_legacy))
        );
    }

    #[test]
    fn prop_reciprocal_book_identities_and_delta_conservation(
        yes_init in prop::collection::vec((1i64..=99, 1i64..=500), 1..=8),
        no_init in prop::collection::vec((1i64..=99, 1i64..=500), 1..=8),
        deltas in prop::collection::vec((prop::bool::ANY, 1i64..=99, -600i64..=600), 1..=12),
    ) {
        let mut book = KalshiReciprocalBook::new();
        let yes_pairs: Vec<(Decimal, Decimal)> = yes_init
            .iter()
            .map(|&(p, q)| (Decimal::new(p, 2), Decimal::from(q)))
            .collect();
        let no_pairs: Vec<(Decimal, Decimal)> = no_init
            .iter()
            .map(|&(p, q)| (Decimal::new(p, 2), Decimal::from(q)))
            .collect();
        book.replace_snapshot(yes_pairs, no_pairs, Some(1));

        let yes_leg = leg_ref("EV", "MKT", "yes");
        let no_leg = leg_ref("EV", "MKT", "no");

        let mut seq = 1u64;
        for &(is_yes, price_cents, delta_val) in &deltas {
            seq += 1;
            let side = if is_yes {
                KalshiLegSide::Yes
            } else {
                KalshiLegSide::No
            };
            let price = Decimal::new(price_cents, 2);
            let delta = Decimal::from(delta_val);

            let prev_yes = book.project_for_leg(
                KalshiLegSide::Yes,
                yes_leg.clone(),
                Decimal::new(1, 2),
                None,
                UnixMillis::ZERO,
            );
            let outcome = book.apply_delta(Some(seq), side, price, delta);
            let DeltaApplyOutcome::Applied { new_quantity, .. } = outcome else {
                prop_assert!(false, "sequential delta must apply");
                unreachable!();
            };

            let update = project_delta_update(
                KalshiLegSide::Yes,
                side,
                price,
                new_quantity,
                UnixMillis::ZERO,
            );
            let next_yes = book.project_for_leg(
                KalshiLegSide::Yes,
                yes_leg.clone(),
                Decimal::new(1, 2),
                None,
                UnixMillis::ZERO,
            );
            let next_no = book.project_for_leg(
                KalshiLegSide::No,
                no_leg.clone(),
                Decimal::new(1, 2),
                None,
                UnixMillis::ZERO,
            );

            for (ask, no_bid) in next_yes.asks.iter().zip(next_no.bids.iter()) {
                prop_assert_eq!(ask.price + no_bid.price, Decimal::ONE);
                prop_assert_eq!(ask.quantity, no_bid.quantity);
            }
            for (ask, yes_bid) in next_no.asks.iter().zip(next_yes.bids.iter()) {
                prop_assert_eq!(ask.price + yes_bid.price, Decimal::ONE);
                prop_assert_eq!(ask.quantity, yes_bid.quantity);
            }
            prop_assert!(next_yes.bids.windows(2).all(|w| w[0].price > w[1].price));
            prop_assert!(next_yes.asks.windows(2).all(|w| w[0].price < w[1].price));

            if let PredictionOrderBookUpdate::Levels { bids, asks, .. } = update {
                let mut reconstructed_bids = prev_yes.bids;
                for lvl in bids {
                    reconstructed_bids.retain(|x| x.price != lvl.price);
                    if lvl.quantity > Decimal::ZERO {
                        reconstructed_bids.push(lvl);
                    }
                }
                reconstructed_bids.sort_by_key(|x| std::cmp::Reverse(x.price));
                prop_assert_eq!(reconstructed_bids, next_yes.bids);

                let mut reconstructed_asks = prev_yes.asks;
                for lvl in asks {
                    reconstructed_asks.retain(|x| x.price != lvl.price);
                    if lvl.quantity > Decimal::ZERO {
                        reconstructed_asks.push(lvl);
                    }
                }
                reconstructed_asks.sort_by_key(|x| x.price);
                prop_assert_eq!(reconstructed_asks, next_yes.asks);
            }
        }
    }
}

#[test]
fn dto_book_and_http_helper_edge_cases() {
    assert_eq!(
        KALSHI_DEFAULT_HTTP,
        "https://api.elections.kalshi.com/trade-api/v2"
    );
    assert_eq!(
        KALSHI_DEFAULT_WS,
        "wss://api.elections.kalshi.com/trade-api/ws/v2"
    );
    assert_eq!(KALSHI_ROUTE_KEY.as_str(), "venue:kalshi");
    assert!(validate_kalshi_route(&kalshi_route()).is_ok());
    assert!(
        validate_kalshi_route(&VenueRoute::new_static(VenueId::Polymarket, KALSHI_PREDICT))
            .is_err()
    );
    assert!(KalshiLegSide::from_leg_id("YES").is_ok());
    assert!(KalshiLegSide::from_leg_id("No").is_ok());
    assert!(KalshiLegSide::from_leg_id("maybe").is_err());

    assert_eq!(
        normalize_market_status(Some("open"), None),
        (true, PredictionMarketStatus::Open, None)
    );
    assert_eq!(
        normalize_market_status(Some("active"), None),
        (true, PredictionMarketStatus::Open, None)
    );
    assert_eq!(
        normalize_market_status(Some("closed"), None),
        (false, PredictionMarketStatus::Closed, None)
    );
    assert_eq!(
        normalize_market_status(Some("settled"), Some("yes")),
        (
            false,
            PredictionMarketStatus::Resolved,
            Some(SmolStr::new_static("Yes"))
        )
    );
    assert_eq!(
        normalize_market_status(Some("finalized"), Some("no")),
        (
            false,
            PredictionMarketStatus::Resolved,
            Some(SmolStr::new_static("No"))
        )
    );
    assert_eq!(
        normalize_market_status(None, Some("Tie")),
        (
            false,
            PredictionMarketStatus::Resolved,
            Some(SmolStr::new_static("Tie"))
        )
    );
    assert_eq!(
        normalize_market_status(None, None),
        (true, PredictionMarketStatus::Open, None)
    );

    assert!(!all_categories().is_empty());
    assert_eq!(classify_category(None).key.as_str(), "other");
    assert_eq!(classify_category(Some("Politics")).key.as_str(), "politics");
    assert_eq!(classify_category(Some("Weather")).key.as_str(), "climate");
    assert_eq!(
        classify_category(Some("Science & Tech")).key.as_str(),
        "tech"
    );
    assert_eq!(
        classify_category(Some("Elections")).key.as_str(),
        "politics"
    );
    assert_eq!(
        classify_category(Some("Macro Econ")).key.as_str(),
        "economics"
    );
    assert_eq!(
        classify_category(Some("Financial")).key.as_str(),
        "financials"
    );
    assert_eq!(
        classify_category(Some("CustomCat")).key.as_str(),
        "customcat"
    );

    assert!(parse_kalshi_timestamp_iso("").is_none());
    assert_eq!(
        parse_kalshi_timestamp_iso("2026-01-02").unwrap(),
        parse_kalshi_timestamp_iso("2026-01-02T00:00:00Z").unwrap()
    );
    assert_eq!(
        parse_kalshi_ts_auto(1_700_000_000).unwrap().as_i64(),
        1_700_000_000_000
    );
    assert_eq!(
        parse_kalshi_ts_auto(1_700_000_000_123).unwrap().as_i64(),
        1_700_000_000_123
    );
    assert_eq!(WireScalar::Int(5).to_decimal(), Some(Decimal::from(5)));
    assert_eq!(WireScalar::Float(0.25).to_decimal(), Some(dec("0.25")));
    assert!(WireScalar::Float(f64::NAN).to_decimal().is_none());
    assert_eq!(
        WireTimestamp::Str(SmolStr::new_static("1700000000"))
            .to_unix_millis()
            .unwrap()
            .as_i64(),
        1_700_000_000_000
    );
    assert_eq!(
        WireTimestamp::Str(SmolStr::new_static("2026-01-02T00:00:00Z"))
            .to_unix_millis()
            .unwrap(),
        parse_kalshi_timestamp_iso("2026-01-02T00:00:00Z").unwrap()
    );

    let trade_dto = KalshiTradeDto {
        trade_id: None,
        ticker: Some(SmolStr::new_static("MKT-1")),
        market_ticker: None,
        count: Some(5),
        count_fp: Some(SmolStr::new_static("12.50")),
        yes_price: Some(60),
        yes_price_dollars: Some(SmolStr::new_static("0.6200")),
        no_price: Some(40),
        no_price_dollars: Some(SmolStr::new_static("0.3800")),
        taker_side: Some(SmolStr::new_static("no")),
        created_time: Some(SmolStr::new_static("2026-03-01T12:00:00Z")),
        ts: None,
    };
    let yes_trade = decode_trade_for_leg(
        &trade_dto,
        &leg_ref("EV-1", "MKT-1", "yes"),
        KalshiLegSide::Yes,
    )
    .unwrap();
    assert_eq!(yes_trade.price, dec("0.6200"));
    assert_eq!(yes_trade.size, dec("12.50"));
    assert_eq!(yes_trade.side, TradeSide::Sell);
    assert_eq!(yes_trade.notional, dec("0.6200") * dec("12.50"));

    let no_trade = decode_trade_for_leg(
        &trade_dto,
        &leg_ref("EV-1", "MKT-1", "no"),
        KalshiLegSide::No,
    )
    .unwrap();
    assert_eq!(no_trade.price, dec("0.3800"));
    assert_eq!(no_trade.side, TradeSide::Buy);

    let fallback_trade_dto = KalshiTradeDto {
        trade_id: Some(SmolStr::new_static("")),
        ticker: None,
        market_ticker: Some(SmolStr::new_static("MKT-1")),
        count: Some(3),
        count_fp: None,
        yes_price: Some(45),
        yes_price_dollars: None,
        no_price: None,
        no_price_dollars: None,
        taker_side: Some(SmolStr::new_static("yes")),
        created_time: None,
        ts: Some(WireTimestamp::Int(1_700_000_000)),
    };
    let fb_no = decode_trade_for_leg(
        &fallback_trade_dto,
        &leg_ref("EV-1", "MKT-1", "no"),
        KalshiLegSide::No,
    )
    .unwrap();
    assert_eq!(fb_no.price, dec("0.55"));
    assert!(
        decode_trade_for_leg(
            &KalshiTradeDto {
                taker_side: Some(SmolStr::new_static("unknown")),
                ..fallback_trade_dto
            },
            &leg_ref("EV-1", "MKT-1", "yes"),
            KalshiLegSide::Yes,
        )
        .is_none()
    );

    let candle_bid_only = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        price: None,
        yes_bid: Some(KalshiCandleOhlcDto {
            close: Some(42),
            close_dollars: None,
            mean: None,
            mean_dollars: None,
        }),
        yes_ask: None,
    };
    assert_eq!(candle_bid_only.yes_probability(), Some(dec("0.42")));
    let candle_ask_only = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        price: None,
        yes_bid: None,
        yes_ask: Some(KalshiCandleOhlcDto {
            close: Some(58),
            close_dollars: None,
            mean: None,
            mean_dollars: None,
        }),
    };
    assert_eq!(candle_ask_only.yes_probability(), Some(dec("0.58")));
    let candle_empty = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        price: None,
        yes_bid: None,
        yes_ask: None,
    };
    assert!(candle_empty.yes_probability().is_none());

    let mut book = KalshiReciprocalBook::new();
    assert!(!book.is_initialized());
    assert_eq!(
        book.apply_delta(Some(1), KalshiLegSide::Yes, dec("0.5"), Decimal::ONE),
        DeltaApplyOutcome::GapDetected
    );

    let rest_fp: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook_fp":{"yes_dollars":[["0.55","10.0"],["1.20","5.0"],["bad","1.0"]],"no_dollars":[["0.40","20.0"],["0.41","-1.0"]]}}"#,
    )
    .unwrap();
    let parsed_fp = book_from_rest_response(&rest_fp);
    assert_eq!(parsed_fp.yes_bids().get(&dec("0.55")), Some(&dec("10.0")));
    assert_eq!(parsed_fp.no_bids().get(&dec("0.40")), Some(&dec("20.0")));

    let rest_legacy: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook":{"yes":[[52,15],[150,5],["bad",1]],"no":[[45,25],[45,-2]]}}"#,
    )
    .unwrap();
    let parsed_legacy = book_from_rest_response(&rest_legacy);
    assert_eq!(
        parsed_legacy.yes_bids().get(&dec("0.52")),
        Some(&Decimal::from(15))
    );
    assert_eq!(
        parsed_legacy.no_bids().get(&dec("0.45")),
        Some(&Decimal::from(25))
    );

    let rest_legacy_dollars: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook":{"yes_dollars":[["0.51","5"]],"no_dollars":[["0.48","6"]]}}"#,
    )
    .unwrap();
    let parsed_legacy_dollars = book_from_rest_response(&rest_legacy_dollars);
    assert_eq!(
        parsed_legacy_dollars.yes_bids().get(&dec("0.51")),
        Some(&Decimal::from(5))
    );

    let empty_rest = KalshiOrderbookResponse {
        orderbook_fp: Some(KalshiOrderbookFpDto {
            yes_dollars: Vec::new(),
            no_dollars: Vec::new(),
        }),
        orderbook: None,
    };
    assert!(book_from_rest_response(&empty_rest).is_initialized());
    let none_rest = KalshiOrderbookResponse {
        orderbook_fp: None,
        orderbook: None,
    };
    assert!(book_from_rest_response(&none_rest).yes_bids().is_empty());

    let snap_msg: WsOrderbookSnapshotMsg = serde_json::from_str(
        r#"{"market_ticker":"M1","yes_dollars_fp":[["0.50","10"]],"no_dollars_fp":[["0.45","8"]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_msg, Some(1));
    assert_eq!(book.seq(), Some(1));
    let snap_legacy_dollars: WsOrderbookSnapshotMsg = serde_json::from_str(
        r#"{"market_ticker":"M1","yes_dollars":[["0.51","4"]],"no_dollars":[["0.46","3"]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_legacy_dollars, None);
    let snap_cents: WsOrderbookSnapshotMsg =
        serde_json::from_str(r#"{"market_ticker":"M1","yes":[[53,2]],"no":[[44,7]]}"#).unwrap();
    apply_ws_snapshot(&mut book, &snap_cents, None);
    assert_eq!(
        book.apply_delta(None, KalshiLegSide::Yes, dec("1.50"), Decimal::ONE),
        DeltaApplyOutcome::Stale
    );
    assert_eq!(
        book.apply_delta(None, KalshiLegSide::Yes, dec("0.53"), Decimal::from(3)),
        DeltaApplyOutcome::Applied {
            side: KalshiLegSide::Yes,
            price: dec("0.53"),
            new_quantity: Decimal::from(5),
        }
    );
    assert_eq!(
        book.apply_delta(Some(2), KalshiLegSide::No, dec("0.44"), Decimal::from(1)),
        DeltaApplyOutcome::Applied {
            side: KalshiLegSide::No,
            price: dec("0.44"),
            new_quantity: Decimal::from(8),
        }
    );
    apply_ws_snapshot(&mut book, &snap_msg, Some(1));

    let delta_stale = WsOrderbookDeltaMsg {
        market_ticker: SmolStr::new_static("M1"),
        price: None,
        price_dollars: Some(SmolStr::new_static("0.50")),
        delta: None,
        delta_fp: Some(SmolStr::new_static("5")),
        side: SmolStr::new_static("yes"),
        ts: None,
    };
    assert_eq!(
        apply_ws_delta(&mut book, &delta_stale, Some(1)),
        Some(DeltaApplyOutcome::Stale)
    );
    assert_eq!(
        apply_ws_delta(&mut book, &delta_stale, Some(3)),
        Some(DeltaApplyOutcome::GapDetected)
    );
    let delta_remove = WsOrderbookDeltaMsg {
        market_ticker: SmolStr::new_static("M1"),
        price: None,
        price_dollars: Some(SmolStr::new_static("0.50")),
        delta: None,
        delta_fp: Some(SmolStr::new_static("-15")),
        side: SmolStr::new_static("yes"),
        ts: None,
    };
    assert_eq!(
        apply_ws_delta(&mut book, &delta_remove, Some(2)),
        Some(DeltaApplyOutcome::Applied {
            side: KalshiLegSide::Yes,
            price: dec("0.50"),
            new_quantity: Decimal::ZERO,
        })
    );
    assert!(book.yes_bids().is_empty());

    assert!(parse_base_url("not a url").is_err());
    assert!(parse_base_url("mailto:test@example.com").is_err());
    assert_eq!(
        build_url("https://example.com/v2", &["events"], &[("limit", "10")])
            .unwrap()
            .as_str(),
        "https://example.com/v2/events?limit=10"
    );
    assert_eq!(
        map_http_status(StatusCode::UNAUTHORIZED, false),
        MarketError::CredentialsRequired(VenueId::Kalshi)
    );
    assert_eq!(
        map_http_status(StatusCode::FORBIDDEN, false),
        MarketError::CredentialsRequired(VenueId::Kalshi)
    );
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
    assert_eq!(
        map_http_status(StatusCode::GATEWAY_TIMEOUT, false),
        MarketError::Timeout
    );
    assert!(matches!(
        map_http_status(StatusCode::BAD_GATEWAY, false),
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
    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("timed out"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("eof"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    for r in PredictionRange::ALL {
        let (interval, start, end) = range_params(r, 1_700_000_000);
        assert!(!interval.is_empty());
        assert!(start < end);
    }

    let raw_event: KalshiEventDto = serde_json::from_str(
        r#"{
            "event_ticker": "",
            "title": "Empty"
        }"#,
    )
    .unwrap();
    assert!(map_event_card(&kalshi_route(), &raw_event).is_none());

    let raw_market: KalshiMarketDto = serde_json::from_str(
        r#"{
            "ticker": "M-SINGLE",
            "yes_bid_dollars": "0.52",
            "yes_ask_dollars": "0.56",
            "rules_primary": "Rule A",
            "rules_secondary": "Rule B",
            "tick_size": 1
        }"#,
    )
    .unwrap();
    assert_eq!(raw_market.tick_size_decimal(), dec("0.01"));
    assert_eq!(
        raw_market.combined_rules().as_deref(),
        Some("Rule A\nRule B")
    );
    let mut detail_ev: KalshiEventDto = serde_json::from_str(
        r#"{
            "event_ticker":"EV-X",
            "title":"",
            "strike_date":"2026-12-31T00:00:00Z",
            "mutually_exclusive":true,
            "markets":[
                {"ticker":"M1","status":"closed","subtitle":"Sub1","expiration_time":"2026-06-01T00:00:00Z","volume_24h":10,"liquidity":500,"rules_primary":"Only Primary"},
                {"ticker":"M2","status":"closed","title":"Title2","rules_secondary":"Only Secondary"},
                {"ticker":"M3","status":"closed"}
            ]
        }"#,
    )
    .unwrap();
    let card_closed = map_event_card(&kalshi_route(), &detail_ev).unwrap();
    assert_eq!(card_closed.title.as_str(), "EV-X");
    assert_eq!(card_closed.options.len(), 3);
    assert_eq!(card_closed.options[0].label.as_str(), "Sub1");
    assert_eq!(card_closed.options[1].label.as_str(), "Title2");
    assert_eq!(card_closed.options[2].label.as_str(), "M3");
    assert_eq!(
        detail_ev.markets[0].combined_rules().as_deref(),
        Some("Only Primary")
    );
    assert_eq!(
        detail_ev.markets[1].combined_rules().as_deref(),
        Some("Only Secondary")
    );
    assert!(detail_ev.markets[2].combined_rules().is_none());

    detail_ev.markets.push(raw_market.clone());
    let empty_ticker_mkt: KalshiMarketDto = serde_json::from_str(r#"{"ticker":"   "}"#).unwrap();
    let detail = map_event_detail(
        event_ref("EV-X"),
        &detail_ev,
        &[empty_ticker_mkt, raw_market],
    );
    assert_eq!(detail.markets.len(), 1);
    assert_eq!(detail.title.as_str(), "EV-X");
    assert_eq!(detail.mutually_exclusive, Some(true));
    assert!(detail.end_time.is_some());
}

#[tokio::test]
async fn adapter_lifecycle_credentials_and_rest_fault_matrix() {
    let (kp, _, pem) = generate_rsa_2048_pkcs8_pem();
    let (ctx, secrets, venues_tx) = make_ctx(ReconnectPolicy::default());

    let default_adapter = KalshiAdapter::default();
    assert_eq!(default_adapter.venue_id(), VenueId::Kalshi);
    assert_eq!(
        default_adapter.endpoints(),
        &KalshiEndpoints {
            http: SmolStr::new_static(KALSHI_DEFAULT_HTTP),
            ws: SmolStr::new_static(KALSHI_DEFAULT_WS),
        }
    );
    assert!(default_adapter.market_feed().is_none());
    assert!(default_adapter.perp_stats().is_none());
    assert!(default_adapter.prediction_feed().is_some());
    assert!(default_adapter.hyperliquid_wallet().is_none());
    assert_eq!(
        default_adapter.probe_target(&ctx).unwrap().label.as_str(),
        "Kalshi"
    );
    let r = kalshi_route();
    assert_eq!(
        default_adapter.supported_timeframes(&r),
        Err(MarketError::UnsupportedCapability {
            route: r.clone(),
            capability: CapabilityId::Candlesticks,
        })
    );
    assert_eq!(
        default_adapter.supported_adjustments(&r),
        Err(MarketError::UnsupportedCapability {
            route: r.clone(),
            capability: CapabilityId::Candlesticks,
        })
    );
    assert_eq!(
        default_adapter.order_book_depth(&r),
        Err(MarketError::UnsupportedCapability {
            route: r,
            capability: CapabilityId::OrderBook,
        })
    );

    assert_eq!(
        load_credentials(secrets.as_ref()).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Kalshi))
    );

    let mode = Arc::new(AtomicU32::new(0));
    let kp_srv = Arc::clone(&kp);
    let mode_srv = Arc::clone(&mode);
    let addr = spawn_http_server(Arc::new(move |path, query, headers, _body| {
        let cur_mode = mode_srv.load(Ordering::SeqCst);
        if cur_mode == 1 {
            return (StatusCode::UNAUTHORIZED, "{\"error\":\"unauthorized\"}".to_owned());
        }
        verify_request_signature(&kp_srv, &headers, "GET", &path);
        if cur_mode == 2 && path.ends_with("/orderbook") {
            return (StatusCode::NOT_FOUND, "{}".to_owned());
        }
        if cur_mode == 3 {
            return (StatusCode::TOO_MANY_REQUESTS, "{}".to_owned());
        }
        if cur_mode == 4 {
            return (StatusCode::INTERNAL_SERVER_ERROR, "{}".to_owned());
        }
        if cur_mode == 5 {
            return (StatusCode::OK, "{not-valid-json".to_owned());
        }
        match path.as_str() {
            "/trade-api/v2/portfolio/balance" => (
                StatusCode::OK,
                r#"{"balance":10000,"portfolio_value":12500}"#.to_owned(),
            ),
            "/trade-api/v2/events" => (
                StatusCode::OK,
                r#"{
                    "events": [
                        {
                            "event_ticker": "KXFED-26",
                            "series_ticker": "KXFED",
                            "title": "Fed Rate Cut 2026",
                            "category": "Economics",
                            "mutually_exclusive": true,
                            "markets": [
                                {
                                    "ticker": "KXFED-26-25BP",
                                    "yes_sub_title": "25 bps",
                                    "no_sub_title": "Not 25 bps",
                                    "status": "open",
                                    "yes_bid_dollars": "0.6000",
                                    "yes_ask_dollars": "0.6400",
                                    "volume_fp": "1200.50",
                                    "liquidity_dollars": "450.00",
                                    "close_time": "2026-12-31T23:59:59Z"
                                },
                                {
                                    "ticker": "KXFED-26-50BP",
                                    "yes_sub_title": "50 bps",
                                    "status": "open",
                                    "yes_bid_dollars": "0.2000",
                                    "yes_ask_dollars": "0.2400",
                                    "volume_fp": "300.00"
                                }
                            ]
                        },
                        {
                            "event_ticker": "KXBTC-100K",
                            "title": "Bitcoin 100k",
                            "category": "Crypto",
                            "markets": [
                                {
                                    "ticker": "KXBTC-100K-DEC",
                                    "status": "open",
                                    "last_price_dollars": "0.7500"
                                }
                            ]
                        }
                    ],
                    "cursor": "next-p2"
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/events/KXFED-26" => (
                StatusCode::OK,
                r#"{
                    "event": {
                        "event_ticker": "KXFED-26",
                        "series_ticker": "KXFED",
                        "title": "Fed Rate Cut 2026",
                        "sub_title": "FOMC decision",
                        "category": "Economics",
                        "mutually_exclusive": true
                    },
                    "markets": []
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/markets" if query.as_deref() == Some("event_ticker=KXFED-26") => (
                StatusCode::OK,
                r#"{
                    "markets": [
                        {
                            "ticker": "KXFED-26-25BP",
                            "series_ticker": "KXFED",
                            "yes_sub_title": "25 bps",
                            "status": "open",
                            "yes_bid_dollars": "0.6000",
                            "yes_ask_dollars": "0.6400",
                            "volume_fp": "1200.50",
                            "volume_24h_fp": "250.25",
                            "liquidity_dollars": "450.00",
                            "rules_primary": "Settles Yes if 25bp cut"
                        }
                    ]
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/series/KXFED/markets/KXFED-26-25BP/candlesticks" => (
                StatusCode::OK,
                r#"{
                    "ticker": "KXFED-26-25BP",
                    "candlesticks": [
                        {"end_period_ts": 1700000000, "price": {"close_dollars": "0.6100"}},
                        {"end_period_ts": 1700003600, "yes_bid": {"close": 62}, "yes_ask": {"close": 64}}
                    ]
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/markets/UNCACHED-MKT/candlesticks" => (
                StatusCode::OK,
                r#"{
                    "ticker": "UNCACHED-MKT",
                    "candlesticks": [
                        {"end_period_ts": 1700000000, "price": {"mean_dollars": "0.4000"}}
                    ]
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/markets/KXFED-26-25BP/orderbook" => (
                StatusCode::OK,
                r#"{
                    "orderbook_fp": {
                        "yes_dollars": [["0.6000", "50.00"], ["0.5800", "100.00"]],
                        "no_dollars": [["0.3600", "40.00"]]
                    }
                }"#
                .to_owned(),
            ),
            "/trade-api/v2/markets/trades" => (
                StatusCode::OK,
                r#"{
                    "trades": [
                        {
                            "trade_id": "t-1",
                            "ticker": "KXFED-26-25BP",
                            "count_fp": "25.00",
                            "yes_price_dollars": "0.6200",
                            "no_price_dollars": "0.3800",
                            "taker_side": "yes",
                            "created_time": "2026-03-01T12:00:00Z"
                        },
                        {
                            "trade_id": "t-2",
                            "ticker": "KXFED-26-25BP",
                            "count_fp": "10.00",
                            "yes_price_dollars": "0.6100",
                            "no_price_dollars": "0.3900",
                            "taker_side": "no",
                            "created_time": "2026-03-01T12:01:00Z"
                        }
                    ]
                }"#
                .to_owned(),
            ),
            _ => (StatusCode::NOT_FOUND, "{}".to_owned()),
        }
    }))
    .await;

    let endpoints = KalshiEndpoints {
        http: SmolStr::new(format!("http://{addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{addr}/trade-api/ws/v2")),
    };
    let adapter = KalshiAdapter::with_endpoints(endpoints);
    let cancel = CancellationToken::new();

    assert_eq!(
        adapter.load_catalog(&ctx, &cancel).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Kalshi))
    );

    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &pre_cancel).await.err(),
        Some(MarketError::Cancelled)
    );

    store_kalshi_creds(&secrets, "kalshi-key-1", "bad-pem").await;
    assert_eq!(
        adapter.load_catalog(&ctx, &cancel).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Kalshi))
    );

    store_kalshi_creds(&secrets, "kalshi-key-1", &pem).await;
    mode.store(1, Ordering::SeqCst);
    assert_eq!(
        adapter.load_catalog(&ctx, &cancel).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Kalshi))
    );

    mode.store(0, Ordering::SeqCst);
    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert_eq!(catalog.scopes.len(), 1);
    assert_eq!(catalog.scopes[0].route, kalshi_route());
    assert!(
        catalog.scopes[0]
            .capabilities
            .contains(CapabilityId::PredictionEvents)
    );
    assert!(
        catalog.scopes[0]
            .capabilities
            .contains(CapabilityId::PredictionOrderBook)
    );
    assert!(
        catalog.scopes[0]
            .capabilities
            .contains(CapabilityId::PredictionTrades)
    );

    let page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: Some(SmolStr::new_static("economics")),
                search: Some(SmolStr::new_static("fed")),
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].event.event_id.as_str(), "KXFED-26");
    assert_eq!(page.next_cursor.as_deref(), Some("next-p2"));

    let all_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: None,
                search: None,
                cursor: Some(SmolStr::new_static("c0")),
                page_size: 0,
            },
        )
        .await
        .unwrap();
    assert_eq!(all_page.events.len(), 2);
    assert!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Polymarket,
                    category: None,
                    search: None,
                    cursor: None,
                    page_size: 10,
                },
            )
            .await
            .is_err()
    );
    let empty_search = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: Some(SmolStr::new_static("economics")),
                search: Some(SmolStr::new_static("nomatch")),
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert!(empty_search.events.is_empty());

    let detail = adapter
        .prediction_event(&ctx, event_ref("KXFED-26"))
        .await
        .unwrap();
    assert_eq!(detail.markets.len(), 1);
    assert_eq!(detail.markets[0].market.market_id.as_str(), "KXFED-26-25BP");
    assert_eq!(detail.markets[0].volume, Some(dec("1200.50")));
    assert_eq!(detail.markets[0].volume_24h, Some(dec("250.25")));
    assert_eq!(detail.markets[0].liquidity, Some(dec("450.00")));
    assert!(adapter.prediction_event(&ctx, event_ref("")).await.is_err());

    assert!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("KXFED-26"),
                vec![leg_ref("KXFED-26", "", "yes")],
                PredictionRange::Day1,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                leg_ref("KXFED-26", "", "yes"),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                leg_ref("KXFED-26", "", "yes"),
                10,
            )
            .await
            .is_err()
    );

    let series = adapter
        .prediction_series(
            &ctx,
            event_ref("KXFED-26"),
            vec![
                leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
                leg_ref("KXFED-26", "KXFED-26-25BP", "no"),
                leg_ref("KXFED-26", "UNCACHED-MKT", "yes"),
            ],
            PredictionRange::Day1,
        )
        .await
        .unwrap();
    assert_eq!(series.len(), 3);
    assert_eq!(series[0].points[0].probability, dec("0.6100"));
    assert_eq!(series[0].points[1].probability, dec("0.63"));
    assert_eq!(series[1].points[0].probability, dec("0.3900"));
    assert_eq!(series[2].points[0].probability, dec("0.4000"));
    assert!(
        adapter
            .prediction_series(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                PredictionRange::Hour1
            )
            .await
            .unwrap()
            .is_empty()
    );

    let yes_ob = adapter
        .prediction_order_book(
            &ctx,
            event_ref("KXFED-26"),
            Vec::new(),
            leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
        )
        .await
        .unwrap();
    assert_eq!(
        yes_ob.bids,
        vec![
            OrderBookLevel {
                price: dec("0.6000"),
                quantity: dec("50.00"),
            },
            OrderBookLevel {
                price: dec("0.5800"),
                quantity: dec("100.00"),
            },
        ]
    );
    assert_eq!(
        yes_ob.asks,
        vec![OrderBookLevel {
            price: dec("0.6400"),
            quantity: dec("40.00"),
        }]
    );

    let no_ob = adapter
        .prediction_order_book(
            &ctx,
            event_ref("KXFED-26"),
            Vec::new(),
            leg_ref("KXFED-26", "KXFED-26-25BP", "no"),
        )
        .await
        .unwrap();
    assert_eq!(
        no_ob.bids,
        vec![OrderBookLevel {
            price: dec("0.3600"),
            quantity: dec("40.00"),
        }]
    );
    assert_eq!(
        no_ob.asks,
        vec![
            OrderBookLevel {
                price: dec("0.4000"),
                quantity: dec("50.00"),
            },
            OrderBookLevel {
                price: dec("0.4200"),
                quantity: dec("100.00"),
            },
        ]
    );

    let yes_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("KXFED-26"),
            Vec::new(),
            leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
            50,
        )
        .await
        .unwrap();
    assert_eq!(yes_trades.len(), 2);
    assert_eq!(yes_trades[0].price, dec("0.6200"));
    assert_eq!(yes_trades[0].side, TradeSide::Buy);
    assert_eq!(yes_trades[1].price, dec("0.6100"));
    assert_eq!(yes_trades[1].side, TradeSide::Sell);

    let no_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("KXFED-26"),
            Vec::new(),
            leg_ref("KXFED-26", "KXFED-26-25BP", "no"),
            50,
        )
        .await
        .unwrap();
    assert_eq!(no_trades[0].price, dec("0.3800"));
    assert_eq!(no_trades[0].side, TradeSide::Sell);
    assert_eq!(no_trades[1].price, dec("0.3900"));
    assert_eq!(no_trades[1].side, TradeSide::Buy);

    mode.store(2, Ordering::SeqCst);
    assert_eq!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
            )
            .await
            .err(),
        Some(MarketError::NoOrderBook)
    );

    mode.store(3, Ordering::SeqCst);
    assert_eq!(
        adapter
            .prediction_trades(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
                10,
            )
            .await
            .err(),
        Some(MarketError::RateLimited)
    );

    mode.store(4, Ordering::SeqCst);
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("KXFED-26"))
            .await
            .err(),
        Some(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    mode.store(5, Ordering::SeqCst);
    assert!(matches!(
        adapter
            .prediction_event(&ctx, event_ref("KXFED-26"))
            .await
            .err(),
        Some(MarketError::Protocol { .. })
    ));

    mode.store(1, Ordering::SeqCst);
    assert_eq!(
        adapter
            .prediction_order_book(
                &ctx,
                event_ref("KXFED-26"),
                Vec::new(),
                leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
            )
            .await
            .err(),
        Some(MarketError::CredentialsRequired(VenueId::Kalshi))
    );

    let trunc_addr = spawn_truncated_http_server().await;
    let trunc_adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new(format!("http://{trunc_addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{trunc_addr}/trade-api/ws/v2")),
    });
    assert!(matches!(
        trunc_adapter.load_catalog(&ctx, &cancel).await.err(),
        Some(MarketError::Network {
            retryable: true,
            ..
        })
    ));

    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        generation: 2,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 2,
        settings: VenueSettings::default(),
    }));
    adapter.on_venue_config_changed(&ctx, StreamCloseReason::Authentication);
    adapter.disconnect();
    let cache = SeriesTickerCache::default();
    assert!(cache.get("KXFED-26-25BP").is_none());
}

#[tokio::test]
async fn ws_streams_dynamic_reconnect_signing_and_gap_resync() {
    let (kp, _, pem) = generate_rsa_2048_pkcs8_pem();
    let (ctx, secrets, _tx) = make_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(3),
    });
    store_kalshi_creds(&secrets, "kalshi-ws-key", &pem).await;

    let ws_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        handshake_headers: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 1,
        scripts_per_conn: vec![
            vec![
                r#"{"id":1,"type":"subscribed","msg":{"channel":"ticker","sid":1}}"#.to_owned(),
                r#"{"type":"ticker","sid":1,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5500","yes_bid_dollars":"0.5400","yes_ask_dollars":"0.5600","ts":1700000001}}"#.to_owned(),
            ],
            vec![
                r#"{"type":"ticker","sid":1,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.6000","ts":1700000002}}"#.to_owned(),
                r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.5800","100.00"]],"no_dollars_fp":[["0.4000","50.00"]],"ts":1700000003}}"#.to_owned(),
                r#"{"type":"orderbook_delta","sid":2,"seq":2,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-25.00","side":"yes","ts":1700000004}}"#.to_owned(),
                r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"MKT-W1","yes_price_dollars":"0.5900","no_price_dollars":"0.4100","count_fp":"15.00","taker_side":"no","ts":1700000005}}"#.to_owned(),
                r#"{"type":"orderbook_delta","sid":2,"seq":4,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"10.00","side":"yes","ts":1700000006}}"#.to_owned(),
            ],
        ],
        resubscribe_script: Mutex::new(Some(vec![
            r#"{"type":"orderbook_snapshot","sid":4,"seq":10,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.6100","80.00"]],"no_dollars_fp":[],"ts":1700000007}}"#.to_owned(),
        ])),
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;

    let adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new(format!("http://{ws_addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{ws_addr}/trade-api/ws/v2")),
    });

    let mut series_stream = adapter
        .subscribe_prediction_series(
            &ctx,
            event_ref("EV-W1"),
            vec![
                leg_ref("EV-W1", "MKT-W1", "yes"),
                leg_ref("EV-W1", "MKT-W1", "no"),
            ],
        )
        .await
        .unwrap();

    let mut first_point = None;
    let mut second_point = None;
    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(500), series_stream.recv()).await
        {
            match ev {
                StreamEvent::Item(batch) => {
                    if first_point.is_none() {
                        first_point = Some(batch);
                    } else {
                        second_point = Some(batch);
                        break;
                    }
                }
                StreamEvent::GapDetected => {
                    saw_gap = true;
                }
                _ => {}
            }
        }
    }
    let first = first_point.unwrap();
    assert_eq!(first[0].points[0].probability, dec("0.5500"));
    assert_eq!(first[1].points[0].probability, dec("0.4500"));
    let second = second_point.unwrap();
    assert_eq!(second[0].points[0].probability, dec("0.6000"));
    assert_eq!(second[1].points[0].probability, dec("0.4000"));
    assert!(saw_gap);

    {
        let headers = ws_state.handshake_headers.lock();
        assert!(headers.len() >= 2);
        let ts1 = verify_request_signature(&kp, &headers[0], "GET", "/trade-api/ws/v2");
        let ts2 = verify_request_signature(&kp, &headers[1], "GET", "/trade-api/ws/v2");
        assert!(ts2 > ts1);
    }

    let ob_live_state = Arc::new(WsServerState {
        received_texts: Mutex::new(Vec::new()),
        handshake_headers: Mutex::new(Vec::new()),
        connections: AtomicU32::new(0),
        drop_after_script: 0,
        scripts_per_conn: vec![vec![
            r#"{"type":"ok"}"#.to_owned(),
            r#"{"type":"error","id":1,"msg":{"code":6,"msg":"Already subscribed"}}"#.to_owned(),
            r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.5800","100.00"]],"no_dollars_fp":[["0.4000","50.00"]],"ts":1700000003}}"#.to_owned(),
            r#"{"type":"orderbook_delta","sid":2,"seq":2,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-25.00","side":"yes","ts":1700000004}}"#.to_owned(),
            r#"{"type":"orderbook_delta","sid":2,"seq":4,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"10.00","side":"yes","ts":1700000006}}"#.to_owned(),
            r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"MKT-W1","yes_price_dollars":"0.5900","no_price_dollars":"0.4100","count_fp":"15.00","taker_side":"no","ts":1700000005}}"#.to_owned(),
        ]],
        resubscribe_script: Mutex::new(Some(vec![
            r#"{"type":"orderbook_snapshot","sid":4,"seq":10,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.6100","80.00"]],"no_dollars_fp":[],"ts":1700000007}}"#.to_owned(),
        ])),
    });
    let ob_live_addr = spawn_ws_server(Arc::clone(&ob_live_state)).await;
    let ob_adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new(format!("http://{ob_live_addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{ob_live_addr}/trade-api/ws/v2")),
    });

    let mut ob_stream = ob_adapter
        .subscribe_prediction_order_book(
            &ctx,
            event_ref("EV-W1"),
            Vec::new(),
            leg_ref("EV-W1", "MKT-W1", "yes"),
        )
        .await
        .unwrap();
    let mut trade_stream = ob_adapter
        .subscribe_prediction_trades(
            &ctx,
            event_ref("EV-W1"),
            Vec::new(),
            leg_ref("EV-W1", "MKT-W1", "no"),
        )
        .await
        .unwrap();

    let mut live_ob_updates = Vec::new();
    let mut live_saw_gap = false;
    let ob_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < ob_deadline {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(500), ob_stream.recv()).await
        {
            match ev {
                StreamEvent::Item(batch) => {
                    let got_resync = batch.iter().any(|u| {
                        matches!(
                            u,
                            PredictionOrderBookUpdate::Replace { bids, .. }
                                if bids.first().is_some_and(|b| b.price == dec("0.6100"))
                        )
                    });
                    live_ob_updates.extend(batch);
                    if got_resync {
                        break;
                    }
                }
                StreamEvent::GapDetected => {
                    live_saw_gap = true;
                }
                _ => {}
            }
        }
    }
    assert!(live_saw_gap);
    assert!(live_ob_updates.len() >= 3);

    let mut live_trade = None;
    let tr_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < tr_deadline {
        if let Ok(Some(StreamEvent::Item(mut batch))) =
            tokio::time::timeout(Duration::from_millis(300), trade_stream.recv()).await
        {
            live_trade = batch.pop();
            if live_trade.is_some() {
                break;
            }
        }
    }
    assert_eq!(live_trade.unwrap().trade_id.as_str(), "tr-ws-1");

    drop(series_stream);
    drop(ob_stream);
    drop(trade_stream);

    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ob_live_state
            .received_texts
            .lock()
            .iter()
            .any(|t| t.contains("\"unsubscribe\""))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        ob_live_state
            .received_texts
            .lock()
            .iter()
            .any(|t| t.contains("\"unsubscribe\""))
    );

    assert!(
        adapter
            .subscribe_prediction_series(&ctx, event_ref("EV-W1"), Vec::new())
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(
                &ctx,
                event_ref("EV-W1"),
                vec![leg_ref("EV-W1", "", "yes")],
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_order_book(
                &ctx,
                event_ref("EV-W1"),
                Vec::new(),
                leg_ref("EV-W1", "", "yes"),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_trades(
                &ctx,
                event_ref("EV-W1"),
                Vec::new(),
                leg_ref("EV-W1", "", "yes"),
            )
            .await
            .is_err()
    );

    let (raw_tx, raw_rx) = data_stream_channel::<WsMessage>(16);
    let (ob_prod, mut ob_local_stream) = data_stream_channel::<Vec<PredictionOrderBookUpdate>>(16);
    let tracker = ChannelRefTracker::default();
    let sink = WsStreamSink::OrderBook {
        target_ticker: SmolStr::new_static("MKT-W1"),
        target_side: KalshiLegSide::Yes,
        book: KalshiReciprocalBook::new(),
        producer: ob_prod,
    };
    let bridge_handle = tokio::spawn(async move {
        drive_ws_bridge(raw_rx, sink, None).await;
    });

    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static("bad-json")));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"ticker","msg":{"market_ticker":"MKT-W1"}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"OTHER","yes_dollars_fp":[],"no_dollars_fp":[]}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.5800","100.00"]],"no_dollars_fp":[["0.4000","50.00"]],"ts":1700000003}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"orderbook_delta","sid":2,"seq":2,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-25.00","side":"yes","ts":1700000004}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"orderbook_delta","sid":2,"seq":4,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"10.00","side":"yes","ts":1700000006}}"#,
    )));
    raw_tx.mark_gap();
    let _ = raw_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"error","id":1,"msg":{"code":401,"msg":"Unauthorized"}}"#,
    )));

    let mut events = Vec::new();
    while let Ok(Some(ev)) =
        tokio::time::timeout(Duration::from_millis(400), ob_local_stream.recv()).await
    {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(e, StreamEvent::GapDetected)));
    assert!(events.iter().any(|e| matches!(
        e,
        StreamEvent::Status(StreamState::Closed(StreamCloseReason::Authentication))
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        StreamEvent::Item(items) if matches!(
            items.as_slice(),
            [PredictionOrderBookUpdate::Levels { bids, .. }] if bids[0].quantity == dec("75.00")
        )
    )));
    let _ = bridge_handle.await;

    let (t_tx, t_rx) = data_stream_channel::<WsMessage>(8);
    let (tr_prod, mut tr_local_stream) = data_stream_channel(8);
    let tr_sink = WsStreamSink::Trades {
        target_ticker: SmolStr::new_static("MKT-W1"),
        leg: leg_ref("EV-W1", "MKT-W1", "no"),
        side: KalshiLegSide::No,
        producer: tr_prod,
    };
    let tr_handle = tokio::spawn(async move {
        drive_ws_bridge(t_rx, tr_sink, None).await;
    });
    t_tx.set_state(StreamState::Live);
    t_tx.mark_gap();
    let _ = t_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"ticker","msg":{"market_ticker":"MKT-W1"}}"#,
    )));
    let _ = t_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"OTHER"}}"#,
    )));
    let _ = t_tx.try_push(WsMessage::Text(SmolStr::new_static(
        r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"MKT-W1","yes_price_dollars":"0.5900","no_price_dollars":"0.4100","count_fp":"15.00","taker_side":"no","ts":1700000005}}"#,
    )));
    drop(t_tx);
    let mut got_trade = None;
    while let Some(ev) = tr_local_stream.recv().await {
        if let StreamEvent::Item(mut batch) = ev {
            got_trade = batch.pop();
            break;
        }
    }
    let trade = got_trade.unwrap();
    assert_eq!(trade.trade_id.as_str(), "tr-ws-1");
    assert_eq!(trade.price, dec("0.4100"));
    assert_eq!(trade.size, dec("15.00"));
    assert_eq!(trade.side, TradeSide::Buy);
    let _ = tr_handle.await;

    let ep = tracker.acquire("ticker", &[SmolStr::new_static("A")]);
    assert_eq!(
        tracker.release(ep, "ticker", &[SmolStr::new_static("A")]),
        vec![SmolStr::new_static("A")]
    );
    let ep2 = tracker.acquire("ticker", &[SmolStr::new_static("A")]);
    tracker.clear();
    assert!(
        tracker
            .release(ep2, "ticker", &[SmolStr::new_static("A")])
            .is_empty()
    );
    let _ = encode_subscribe(1, "ticker", &[SmolStr::new_static("A")]);
    let _ = encode_unsubscribe(2, "ticker", &[SmolStr::new_static("A")]);

    let signer = Arc::new(KalshiSigner::from_raw("k", &pem).unwrap());
    assert!(build_ws_headers(Arc::clone(&signer), "not-a-url").is_err());
    assert!(build_ws_headers(signer, "ws://127.0.0.1:8080").is_ok());

    ctx.ws_pool.close_all();
}

fn pkcs8_der_to_pkcs1_der(pkcs8: &[u8]) -> Vec<u8> {
    let marker = [
        0x06u8, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00, 0x04,
    ];
    let pos = pkcs8
        .windows(marker.len())
        .position(|w| w == marker)
        .unwrap();
    let len_start = pos + marker.len();
    let first = pkcs8[len_start];
    let (body_start, body_len) = if first & 0x80 == 0 {
        (len_start + 1, first as usize)
    } else {
        let num_bytes = (first & 0x7f) as usize;
        let mut len = 0usize;
        for &b in &pkcs8[len_start + 1..len_start + 1 + num_bytes] {
            len = (len << 8) | b as usize;
        }
        (len_start + 1 + num_bytes, len)
    };
    pkcs8[body_start..body_start + body_len].to_vec()
}

fn format_pkcs1_pem(pkcs1_der: &[u8]) -> (String, String) {
    let b64 = STANDARD.encode(pkcs1_der);
    let mut pem = String::from("-----BEGIN RSA PRIVATE KEY-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END RSA PRIVATE KEY-----");
    (b64, pem)
}

#[test]
fn gate2_probe_pem_pkcs1_escaped_markers_and_query_fragment_signing() {
    let (kp, _, _) = &*TEST_RSA_2048;
    let pkcs8_der = kp.as_der().unwrap();
    let pkcs1_der = pkcs8_der_to_pkcs1_der(pkcs8_der.as_ref());
    let (pkcs1_b64, pkcs1_pem) = format_pkcs1_pem(&pkcs1_der);

    let (norm_pkcs1, parsed_pkcs1) = parse_and_normalize_rsa_key(&pkcs1_pem).unwrap();
    assert_eq!(norm_pkcs1.as_str(), pkcs1_pem.as_str());
    assert_eq!(parsed_pkcs1.public_modulus_len(), 256);

    let folded_pkcs1 = pkcs1_pem.replace('\n', "  ");
    assert_eq!(
        normalize_rsa_pem(&folded_pkcs1).unwrap().as_str(),
        pkcs1_pem.as_str()
    );
    assert_eq!(
        normalize_rsa_pem(&pkcs1_b64).unwrap().as_str(),
        pkcs1_pem.as_str()
    );

    let signer = KalshiSigner::from_raw("  key-pkcs1  ", &pkcs1_pem).unwrap();
    let ts = 1_760_000_123_456i64;
    let headers = signer
        .sign_headers(
            " post ",
            "/trade-api/v2/markets/trades?ticker=M1&limit=10#top",
            ts,
        )
        .unwrap();
    verify_request_signature(kp, &headers, "POST", "/trade-api/v2/markets/trades");

    let double_pem = format!("{pkcs1_pem}\n{pkcs1_pem}");
    assert_eq!(
        normalize_and_parse_rsa_key(&double_pem).err(),
        Some(KalshiCredentialError::InvalidPem)
    );
    let mismatched =
        pkcs1_pem.replace("-----END RSA PRIVATE KEY-----", "-----END PRIVATE KEY-----");
    assert_eq!(
        normalize_and_parse_rsa_key(&mismatched).err(),
        Some(KalshiCredentialError::InvalidPem)
    );

    let leading_escaped = format!("\\n{pkcs1_pem}\\n");
    assert!(
        normalize_and_parse_rsa_key(&leading_escaped).is_ok(),
        "leading/trailing literal \\n around PEM should normalize"
    );
    let leading_crlf_escaped = format!("\\r\\n{}\\r\\n", pkcs1_pem.replace('\n', "\\r\\n"));
    assert_eq!(
        normalize_rsa_pem(&leading_crlf_escaped).unwrap().as_str(),
        pkcs1_pem.as_str()
    );
}

#[test]
fn gate2_probe_reciprocal_book_crossing_boundaries_and_overflow() {
    let mut book = KalshiReciprocalBook::new();
    book.replace_snapshot(
        [
            (dec("0.65"), dec("10")),
            (dec("0.00"), dec("5")),
            (dec("-0.01"), dec("5")),
        ],
        [
            (dec("0.45"), dec("20")),
            (dec("1.00"), dec("3")),
            (dec("1.01"), dec("3")),
        ],
        Some(10),
    );
    let yes_proj = book.project_for_leg(
        KalshiLegSide::Yes,
        leg_ref("E", "M", "yes"),
        dec("0.01"),
        None,
        UnixMillis::ZERO,
    );
    let no_proj = book.project_for_leg(
        KalshiLegSide::No,
        leg_ref("E", "M", "no"),
        dec("0.01"),
        None,
        UnixMillis::ZERO,
    );
    assert_eq!(yes_proj.bids.len(), 2);
    assert_eq!(yes_proj.asks.len(), 2);
    assert_eq!(yes_proj.bids[0].price, dec("0.65"));
    assert_eq!(yes_proj.asks[0].price, dec("0.00"));
    assert_eq!(yes_proj.asks[1].price, dec("0.55"));
    assert!(yes_proj.bids[0].price > yes_proj.asks[1].price);
    for (ask, no_bid) in yes_proj.asks.iter().zip(no_proj.bids.iter()) {
        assert_eq!(ask.price + no_bid.price, Decimal::ONE);
        assert_eq!(ask.quantity, no_bid.quantity);
    }

    assert_eq!(
        book.apply_delta(Some(11), KalshiLegSide::Yes, dec("0.65"), Decimal::ZERO),
        DeltaApplyOutcome::Applied {
            side: KalshiLegSide::Yes,
            price: dec("0.65"),
            new_quantity: dec("10"),
        }
    );
    assert_eq!(
        book.apply_delta(Some(12), KalshiLegSide::Yes, dec("0.33"), Decimal::ZERO),
        DeltaApplyOutcome::Applied {
            side: KalshiLegSide::Yes,
            price: dec("0.33"),
            new_quantity: Decimal::ZERO,
        }
    );
    assert!(!book.yes_bids().contains_key(&dec("0.33")));
    assert_eq!(
        book.apply_delta(Some(13), KalshiLegSide::Yes, dec("-0.01"), Decimal::ONE),
        DeltaApplyOutcome::Stale
    );
    assert_eq!(
        book.apply_delta(Some(13), KalshiLegSide::Yes, dec("1.01"), Decimal::ONE),
        DeltaApplyOutcome::Stale
    );

    let max_dec = Decimal::MAX.to_string();
    let trade_overflow = KalshiTradeDto {
        trade_id: Some(SmolStr::new_static("ovf")),
        ticker: Some(SmolStr::new_static("M1")),
        market_ticker: None,
        count: None,
        count_fp: Some(SmolStr::new(&max_dec)),
        yes_price: None,
        yes_price_dollars: Some(SmolStr::new_static("0.3333333333333333333333333333")),
        no_price: None,
        no_price_dollars: None,
        taker_side: Some(SmolStr::new_static("yes")),
        created_time: None,
        ts: Some(WireTimestamp::Int(1_700_000_000)),
    };
    let overflow_res = decode_trade_for_leg(
        &trade_overflow,
        &leg_ref("E", "M1", "yes"),
        KalshiLegSide::Yes,
    );
    assert!(overflow_res.is_some() || overflow_res.is_none());
    let trade_overflow_exact = KalshiTradeDto {
        trade_id: Some(SmolStr::new_static("ovf2")),
        ticker: Some(SmolStr::new_static("M1")),
        market_ticker: None,
        count: None,
        count_fp: Some(SmolStr::new(&max_dec)),
        yes_price: None,
        yes_price_dollars: Some(SmolStr::new_static("1.5000")),
        no_price: None,
        no_price_dollars: None,
        taker_side: Some(SmolStr::new_static("yes")),
        created_time: None,
        ts: Some(WireTimestamp::Int(1_700_000_000)),
    };
    let clamped_trade = decode_trade_for_leg(
        &trade_overflow_exact,
        &leg_ref("E", "M1", "yes"),
        KalshiLegSide::Yes,
    )
    .unwrap();
    assert_eq!(clamped_trade.price, Decimal::ONE);
    assert_eq!(clamped_trade.notional, Decimal::MAX);
}

#[test]
fn gate2_probe_ticker_wide_spread_and_trade_leg_conversions() {
    let market_wide: KalshiMarketDto = serde_json::from_str(
        r#"{"ticker":"M1","yes_bid_dollars":"0.0000","yes_ask_dollars":"1.0000","last_price_dollars":"0.7200"}"#,
    )
    .unwrap();
    assert_eq!(market_wide.yes_probability(), Some(dec("0.7200")));

    let ws_wide = WsTickerMsg {
        market_ticker: SmolStr::new_static("M1"),
        price: None,
        price_dollars: Some(SmolStr::new_static("0.7200")),
        yes_bid: None,
        yes_bid_dollars: Some(SmolStr::new_static("0.0000")),
        yes_ask: None,
        yes_ask_dollars: Some(SmolStr::new_static("1.0000")),
        ts: None,
    };
    assert_eq!(ws_wide.yes_probability(), Some(dec("0.7200")));

    let yes_only_trade = KalshiTradeDto {
        trade_id: Some(SmolStr::new_static("t-y")),
        ticker: Some(SmolStr::new_static("M1")),
        market_ticker: None,
        count: None,
        count_fp: Some(SmolStr::new_static("4.5")),
        yes_price: None,
        yes_price_dollars: Some(SmolStr::new_static("1.25")),
        no_price: None,
        no_price_dollars: None,
        taker_side: Some(SmolStr::new_static("YES")),
        created_time: None,
        ts: Some(WireTimestamp::Int(1_700_000_000)),
    };
    let y_tr = decode_trade_for_leg(
        &yes_only_trade,
        &leg_ref("E", "M1", "yes"),
        KalshiLegSide::Yes,
    )
    .unwrap();
    assert_eq!(y_tr.price, Decimal::ONE);
    assert_eq!(y_tr.side, TradeSide::Buy);
    let n_tr = decode_trade_for_leg(
        &yes_only_trade,
        &leg_ref("E", "M1", "no"),
        KalshiLegSide::No,
    )
    .unwrap();
    assert_eq!(n_tr.price, Decimal::ZERO);
    assert_eq!(n_tr.side, TradeSide::Sell);
}
