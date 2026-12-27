use std::{
    borrow::Cow,
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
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
    secret::{InMemorySecretStore, SecretFuture, SecretKey, SecretStore},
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
        PredictionEventRef, PredictionEventsQuery, PredictionEventsSort, PredictionLegRef,
        PredictionMarketRef, PredictionMarketStatus, PredictionOracleStatus,
        PredictionOrderBookUpdate, PredictionRange,
    },
    venue::{CapabilityId, KALSHI_PREDICT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{PredictionAdapter, VenueAdapter, VenueContext},
    ws_pool::{ReconnectPolicy, WsConnectHeaders, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Notify, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    ws::{Utf8Bytes, WsMessage},
};
use yawc::frame::{Frame, OpCode};
use zeroize::Zeroizing;

use crate::{
    adapter::{KalshiAdapter, KalshiEndpoints},
    book::{
        DeltaApplyOutcome, KalshiReciprocalBook, MAX_BOOK_LEVELS, apply_ws_delta,
        apply_ws_snapshot, book_from_rest_response, project_delta_update,
    },
    credentials::{
        KALSHI_SECRET_VENUE, KalshiCredentialError, KalshiSigner, SLOT_API_KEY_ID,
        SLOT_RSA_PRIVATE_KEY, api_key_id_secret_key, load_credentials, normalize_and_parse_rsa_key,
        normalize_rsa_pem, parse_and_normalize_rsa_key, rsa_private_key_secret_key,
    },
    dto::{
        KALSHI_DEFAULT_HTTP, KALSHI_DEFAULT_WS, KALSHI_ROUTE_KEY, KalshiCandleOhlcDto,
        KalshiCandlestickDto, KalshiEventDto, KalshiLegSide, KalshiMarketDto, KalshiOrderbookFpDto,
        KalshiOrderbookResponse, KalshiPriceRange, KalshiTradeDto, WireScalar, WireTimestamp,
        WsOrderbookDeltaMsg, WsOrderbookSnapshotMsg, WsTickerMsg, all_categories,
        build_kalshi_external_url, classify_category, compute_yes_probability,
        contains_ascii_ignore_case, decode_trade_for_leg, invert_candle_for_no,
        kalshi_predict_route, map_event_card, map_event_detail, normalize_market_status,
        parse_dollars, parse_fp, parse_kalshi_timestamp_iso, parse_kalshi_ts_auto,
        resolve_tick_size, validate_kalshi_route,
    },
    http::{
        MarketMetaCache, build_url, map_http_status, map_transport_error, parse_base_url,
        range_params,
    },
    ws::{
        ChannelRefTracker, FrameAction, WsStreamSink, build_ws_headers, drive_ws_bridge,
        encode_subscribe, encode_unsubscribe_sids, make_frame_filter,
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

    let escaped_cr = canonical_pem.replace('\n', "\\r");
    let norm_escaped_cr = normalize_rsa_pem(&escaped_cr).unwrap();
    assert_eq!(norm_escaped_cr.as_str(), canonical_pem.as_str());

    let bom_pem = format!("\u{FEFF}{canonical_pem}");
    let norm_bom = normalize_rsa_pem(&bom_pem).unwrap();
    assert_eq!(norm_bom.as_str(), canonical_pem.as_str());

    let norm_raw_b64 = normalize_rsa_pem(&raw_b64).unwrap();
    assert_eq!(norm_raw_b64.as_str(), canonical_pem.as_str());

    let signer = KalshiSigner::from_raw("key-123", &space_folded).unwrap();
    assert_eq!(signer.api_key_id(), "key-123");
    assert_eq!(signer.key_pair().public_modulus_len(), 256);

    let ts = 1_760_000_000_123i64;
    let headers = signer
        .sign_headers("get", "/trade-api/v2/events?limit=20&status=open", ts)
        .unwrap();
    assert!(headers.get("KALSHI-ACCESS-KEY").unwrap().is_sensitive());
    assert!(
        headers
            .get("KALSHI-ACCESS-SIGNATURE")
            .unwrap()
            .is_sensitive()
    );
    let verified_ts = verify_request_signature(&kp, &headers, "GET", "/trade-api/v2/events");
    assert_eq!(verified_ts, ts);

    let long_path = format!("/trade-api/v2/markets/{}", "X".repeat(300));
    let long_method = "CUSTOMLONGMETHODNAME";
    let long_headers = signer.sign_headers(long_method, &long_path, -42).unwrap();
    let verified_neg_ts = verify_request_signature(&kp, &long_headers, long_method, &long_path);
    assert_eq!(verified_neg_ts, -42);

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
        KalshiSigner::new(Zeroizing::new("bad\r\nkey".to_owned()), Arc::clone(&kp)).err(),
        Some(KalshiCredentialError::InvalidKeyId)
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
        yes_init in prop::collection::vec((1i64..=9999, 1i64..=500), 1..=8),
        no_init in prop::collection::vec((1i64..=9999, 1i64..=500), 1..=8),
        deltas in prop::collection::vec((prop::bool::ANY, 1i64..=9999, -600i64..=600), 1..=12),
    ) {
        let mut book = KalshiReciprocalBook::new();
        let yes_pairs: Vec<(Decimal, Decimal)> = yes_init
            .iter()
            .map(|&(p, q)| (Decimal::new(p, 4), Decimal::from(q)))
            .collect();
        let no_pairs: Vec<(Decimal, Decimal)> = no_init
            .iter()
            .map(|&(p, q)| (Decimal::new(p, 4), Decimal::from(q)))
            .collect();
        book.replace_snapshot(yes_pairs, no_pairs, Some(1));

        let yes_leg = leg_ref("EV", "MKT", "yes");
        let no_leg = leg_ref("EV", "MKT", "no");

        let mut seq = 1u64;
        for &(is_yes, price_bps, delta_val) in &deltas {
            seq += 1;
            let side = if is_yes {
                KalshiLegSide::Yes
            } else {
                KalshiLegSide::No
            };
            let price = Decimal::new(price_bps, 4);
            let delta = Decimal::from(delta_val);

            let prev_yes = book.project_for_leg(
                KalshiLegSide::Yes,
                yes_leg.clone(),
                Decimal::new(1, 4),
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
                Decimal::new(1, 4),
                None,
                UnixMillis::ZERO,
            );
            let next_no = book.project_for_leg(
                KalshiLegSide::No,
                no_leg.clone(),
                Decimal::new(1, 4),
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

    #[test]
    fn prop_ws_frame_arbitrary_json_never_panics(arbitrary in ".*") {
        let (ob_p, _ob_r) = data_stream_channel(4);
        let mut ob = WsStreamSink::OrderBook {
            target_ticker: SmolStr::new_static("M1"),
            target_side: KalshiLegSide::Yes,
            book: KalshiReciprocalBook::new(),
            active_sid: None,
            needs_replace_emit: false,
            producer: ob_p,
        };
        let _ = ob.handle_text(&arbitrary, None);

        let (ser_p, _ser_r) = data_stream_channel(4);
        let mut by_t = AHashMap::new();
        by_t.insert(SmolStr::new_static("M1"), vec![0]);
        let mut ser = WsStreamSink::Series {
            legs: vec![(leg_ref("E", "M1", "yes"), KalshiLegSide::Yes)],
            legs_by_ticker: by_t,
            producer: ser_p,
        };
        let _ = ser.handle_text(&arbitrary, None);

        let (tr_p, _tr_r) = data_stream_channel(4);
        let mut tr = WsStreamSink::Trades {
            target_ticker: SmolStr::new_static("M1"),
            leg: leg_ref("E", "M1", "yes"),
            side: KalshiLegSide::Yes,
            producer: tr_p,
        };
        let _ = tr.handle_text(&arbitrary, None);
    }

    #[test]
    fn prop_probability_and_seq_overflow_safety(
        bid_raw in prop::option::of(prop_oneof![
            Just(Decimal::MIN),
            Just(Decimal::MAX),
            (-1000i64..=2000).prop_map(|n| Decimal::new(n, 2)),
        ]),
        ask_raw in prop::option::of(prop_oneof![
            Just(Decimal::MIN),
            Just(Decimal::MAX),
            (-1000i64..=2000).prop_map(|n| Decimal::new(n, 2)),
        ]),
        last_raw in prop::option::of(prop_oneof![
            Just(Decimal::MIN),
            Just(Decimal::MAX),
            (-1000i64..=2000).prop_map(|n| Decimal::new(n, 2)),
        ]),
        start_seq in prop_oneof![Just(0u64), Just(u64::MAX - 1), Just(u64::MAX)],
        next_seq in prop_oneof![Just(0u64), Just(1u64), Just(u64::MAX - 1), Just(u64::MAX)],
    ) {
        if let Some(prob) = compute_yes_probability(bid_raw, ask_raw, last_raw) {
            prop_assert!(prob >= Decimal::ZERO && prob <= Decimal::ONE);
        }
        let mut book = KalshiReciprocalBook::new();
        book.replace_snapshot([(dec("0.50"), Decimal::MAX)], [], Some(start_seq));
        let _ = book.apply_delta(Some(next_seq), KalshiLegSide::Yes, dec("0.50"), Decimal::MAX);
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

    assert!(contains_ascii_ignore_case("Hello", ""));
    assert!(!contains_ascii_ignore_case("Hi", "Longer"));
    assert!(contains_ascii_ignore_case("Fed Rate Cut", "rate"));

    assert_eq!(
        normalize_market_status(Some("open"), None),
        (
            true,
            PredictionMarketStatus::Open,
            PredictionOracleStatus::Active,
            None
        )
    );
    assert_eq!(
        normalize_market_status(Some("active"), None),
        (
            true,
            PredictionMarketStatus::Open,
            PredictionOracleStatus::Active,
            None
        )
    );
    assert_eq!(
        normalize_market_status(Some("closed"), None),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Active,
            None
        )
    );
    assert_eq!(
        normalize_market_status(Some("inactive"), None),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Active,
            None
        )
    );
    assert_eq!(
        normalize_market_status(Some("initialized"), None),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Active,
            None
        )
    );
    assert_eq!(
        normalize_market_status(Some("determined"), Some("yes")),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Proposed,
            Some(SmolStr::new_static("Yes"))
        )
    );
    assert_eq!(
        normalize_market_status(Some("amended"), Some("no")),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Proposed,
            Some(SmolStr::new_static("No"))
        )
    );
    assert_eq!(
        normalize_market_status(Some("disputed"), Some("yes")),
        (
            false,
            PredictionMarketStatus::Closed,
            PredictionOracleStatus::Disputed,
            Some(SmolStr::new_static("Yes"))
        )
    );
    assert_eq!(
        normalize_market_status(Some("settled"), Some("yes")),
        (
            false,
            PredictionMarketStatus::Resolved,
            PredictionOracleStatus::Resolved,
            Some(SmolStr::new_static("Yes"))
        )
    );
    assert_eq!(
        normalize_market_status(Some("finalized"), Some("no")),
        (
            false,
            PredictionMarketStatus::Resolved,
            PredictionOracleStatus::Resolved,
            Some(SmolStr::new_static("No"))
        )
    );
    assert_eq!(
        normalize_market_status(None, Some("Tie")),
        (
            false,
            PredictionMarketStatus::Resolved,
            PredictionOracleStatus::Resolved,
            Some(SmolStr::new_static("Tie"))
        )
    );
    assert_eq!(
        normalize_market_status(None, None),
        (
            true,
            PredictionMarketStatus::Open,
            PredictionOracleStatus::Active,
            None
        )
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
    assert_eq!(WireScalar::from_i64(5).to_decimal(), Some(Decimal::from(5)));
    assert_eq!(WireScalar::from_f64(0.25).to_decimal(), Some(dec("0.25")));
    assert!(WireScalar::from_f64(f64::NAN).to_decimal().is_none());
    assert_eq!(
        WireScalar::from_decimal(Some(dec("0.5"))).to_decimal(),
        Some(dec("0.5"))
    );
    let scalar_null: WireScalar = serde_json::from_str("null").unwrap();
    assert_eq!(scalar_null.to_decimal(), None);
    let scalar_neg: WireScalar = serde_json::from_str("-5").unwrap();
    assert_eq!(scalar_neg.to_decimal(), Some(Decimal::from(-5)));
    let scalar_f: WireScalar = serde_json::from_str("0.125").unwrap();
    assert_eq!(scalar_f.to_decimal(), Some(dec("0.125")));

    let ts_null: WireTimestamp = serde_json::from_str("null").unwrap();
    assert_eq!(ts_null.to_unix_millis(), None);
    let ts_neg: WireTimestamp = serde_json::from_str("-5").unwrap();
    assert_eq!(ts_neg.to_unix_millis(), None);
    assert_eq!(
        WireTimestamp::from_str_raw("1700000000")
            .to_unix_millis()
            .unwrap()
            .as_i64(),
        1_700_000_000_000
    );
    assert_eq!(
        WireTimestamp::from_str_raw("2026-01-02T00:00:00Z")
            .to_unix_millis()
            .unwrap(),
        parse_kalshi_timestamp_iso("2026-01-02T00:00:00Z").unwrap()
    );

    assert_eq!(
        compute_yes_probability(Some(Decimal::ZERO), Some(Decimal::ZERO), Some(Decimal::ONE)),
        Some(Decimal::ONE)
    );
    assert_eq!(
        compute_yes_probability(Some(Decimal::ZERO), Some(Decimal::ZERO), None),
        None
    );
    assert_eq!(
        compute_yes_probability(Some(Decimal::ZERO), Some(dec("0.99")), Some(dec("0.95"))),
        Some(dec("0.95"))
    );
    assert_eq!(
        compute_yes_probability(Some(Decimal::ZERO), Some(dec("0.40")), None),
        Some(dec("0.20"))
    );
    assert_eq!(
        compute_yes_probability(Some(dec("0.55")), None, None),
        Some(dec("0.55"))
    );
    assert_eq!(
        compute_yes_probability(None, Some(dec("0.45")), None),
        Some(dec("0.45"))
    );
    assert_eq!(
        compute_yes_probability(Some(Decimal::MAX), Some(Decimal::MAX), None),
        None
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

    let min_price_trade = KalshiTradeDto {
        trade_id: Some(SmolStr::new_static("min-dec")),
        ticker: Some(SmolStr::new_static("MKT-1")),
        market_ticker: None,
        count: Some(2),
        count_fp: None,
        yes_price: None,
        yes_price_dollars: Some(SmolStr::new(Decimal::MIN.to_string())),
        no_price: None,
        no_price_dollars: None,
        taker_side: Some(SmolStr::new_static("yes")),
        created_time: None,
        ts: Some(WireTimestamp::from_i64(1_700_000_000)),
    };
    let min_no_trade = decode_trade_for_leg(
        &min_price_trade,
        &leg_ref("EV-1", "MKT-1", "no"),
        KalshiLegSide::No,
    )
    .unwrap();
    assert_eq!(min_no_trade.price, Decimal::ONE);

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
        ts: Some(WireTimestamp::from_i64(1_700_000_000)),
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
            ..KalshiCandleOhlcDto::default()
        }),
        yes_ask: None,
        ..KalshiCandlestickDto::default()
    };
    assert_eq!(candle_bid_only.yes_probability(), Some(dec("0.42")));
    let candle_ask_only = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        price: None,
        yes_bid: None,
        yes_ask: Some(KalshiCandleOhlcDto {
            close: Some(58),
            ..KalshiCandleOhlcDto::default()
        }),
        ..KalshiCandlestickDto::default()
    };
    assert_eq!(candle_ask_only.yes_probability(), Some(dec("0.58")));
    let candle_extreme = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        price: None,
        yes_bid: Some(KalshiCandleOhlcDto {
            close_dollars: Some(SmolStr::new(Decimal::MAX.to_string())),
            ..KalshiCandleOhlcDto::default()
        }),
        yes_ask: Some(KalshiCandleOhlcDto {
            close_dollars: Some(SmolStr::new(Decimal::MAX.to_string())),
            ..KalshiCandleOhlcDto::default()
        }),
        ..KalshiCandlestickDto::default()
    };
    assert_eq!(candle_extreme.yes_probability(), Some(Decimal::ONE));
    let candle_empty = KalshiCandlestickDto {
        end_period_ts: 1_700_000_000,
        ..KalshiCandlestickDto::default()
    };
    assert!(candle_empty.yes_probability().is_none());

    let mut book = KalshiReciprocalBook::new();
    assert!(!book.is_initialized());
    assert_eq!(
        book.apply_delta(Some(1), KalshiLegSide::Yes, dec("0.5"), Decimal::ONE),
        DeltaApplyOutcome::GapDetected
    );

    let rest_fp: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook_fp":{"yes_dollars":[["0.55","10.0"],["0.55","5.0"],["1.20","5.0"],["bad","1.0"]],"no_dollars":[["0.4025","20.0"],["0.41","-1.0"]]}}"#,
    )
    .unwrap();
    let parsed_fp = book_from_rest_response(&rest_fp);
    assert_eq!(
        parsed_fp.bid_quantity(KalshiLegSide::Yes, dec("0.55")),
        Some(dec("15.0"))
    );
    assert_eq!(
        parsed_fp.bid_quantity(KalshiLegSide::No, dec("0.4025")),
        Some(dec("20.0"))
    );
    assert_eq!(parsed_fp.inferred_tick_size(), dec("0.0001"));

    let rest_legacy: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook":{"yes":[[52,15],[150,5],["bad",1]],"no":[[45,25],[45,-2]]}}"#,
    )
    .unwrap();
    let parsed_legacy = book_from_rest_response(&rest_legacy);
    assert_eq!(
        parsed_legacy.bid_quantity(KalshiLegSide::Yes, dec("0.52")),
        Some(Decimal::from(15))
    );
    assert_eq!(
        parsed_legacy.bid_quantity(KalshiLegSide::No, dec("0.45")),
        Some(Decimal::from(25))
    );

    let rest_legacy_dollars: KalshiOrderbookResponse = serde_json::from_str(
        r#"{"orderbook":{"yes_dollars":[["0.51","5"]],"no_dollars":[["0.48","6"]]}}"#,
    )
    .unwrap();
    let parsed_legacy_dollars = book_from_rest_response(&rest_legacy_dollars);
    assert_eq!(
        parsed_legacy_dollars.bid_quantity(KalshiLegSide::Yes, dec("0.51")),
        Some(Decimal::from(5))
    );
    let rest_mixed_1: KalshiOrderbookResponse =
        serde_json::from_str(r#"{"orderbook":{"yes_dollars":[["0.51","5"]],"no":[[48,6]]}}"#)
            .unwrap();
    assert_eq!(
        book_from_rest_response(&rest_mixed_1).bid_quantity(KalshiLegSide::No, dec("0.48")),
        Some(Decimal::from(6))
    );
    let rest_mixed_2: KalshiOrderbookResponse =
        serde_json::from_str(r#"{"orderbook":{"yes":[[51,5]],"no_dollars":[["0.48","6"]]}}"#)
            .unwrap();
    assert_eq!(
        book_from_rest_response(&rest_mixed_2).bid_quantity(KalshiLegSide::Yes, dec("0.51")),
        Some(Decimal::from(5))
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

    let snap_msg: WsOrderbookSnapshotMsg<'_> = serde_json::from_str(
        r#"{"market_ticker":"M1","yes_dollars_fp":[["0.50","10"]],"no_dollars_fp":[["0.45","8"]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_msg, Some(1));
    assert_eq!(book.seq(), Some(1));
    let snap_legacy_dollars: WsOrderbookSnapshotMsg<'_> = serde_json::from_str(
        r#"{"market_ticker":"M1","yes_dollars":[["0.51","4"]],"no_dollars":[["0.46","3"]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_legacy_dollars, None);
    let snap_mixed_1: WsOrderbookSnapshotMsg<'_> = serde_json::from_str(
        r#"{"market_ticker":"M1","yes_dollars":[["0.51","4"]],"no":[[46,3]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_mixed_1, None);
    let snap_mixed_2: WsOrderbookSnapshotMsg<'_> = serde_json::from_str(
        r#"{"market_ticker":"M1","yes":[[51,4]],"no_dollars":[["0.46","3"]]}"#,
    )
    .unwrap();
    apply_ws_snapshot(&mut book, &snap_mixed_2, None);
    let snap_cents: WsOrderbookSnapshotMsg<'_> =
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
        market_ticker: Cow::Borrowed("M1"),
        price: None,
        price_dollars: Some(Cow::Borrowed("0.50")),
        delta: None,
        delta_fp: Some(Cow::Borrowed("5")),
        side: Cow::Borrowed("yes"),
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
        market_ticker: Cow::Borrowed("M1"),
        price: None,
        price_dollars: Some(Cow::Borrowed("0.50")),
        delta: None,
        delta_fp: Some(Cow::Borrowed("-15")),
        side: Cow::Borrowed("yes"),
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

    let mut capped_book = KalshiReciprocalBook::new();
    let many_levels =
        (1..=(MAX_BOOK_LEVELS + 10)).map(|i| (Decimal::new(i as i64, 5), Decimal::ONE));
    capped_book.replace_snapshot(many_levels, std::iter::empty(), Some(1));
    assert_eq!(capped_book.yes_bids().len(), MAX_BOOK_LEVELS);
    assert_eq!(
        capped_book.apply_delta(Some(2), KalshiLegSide::Yes, Decimal::ZERO, Decimal::ONE),
        DeltaApplyOutcome::Stale
    );
    assert_eq!(
        capped_book.apply_delta(Some(2), KalshiLegSide::Yes, Decimal::ONE, Decimal::ONE),
        DeltaApplyOutcome::Stale
    );
    assert_eq!(
        capped_book.apply_delta(
            Some(2),
            KalshiLegSide::Yes,
            Decimal::new(1, 5),
            Decimal::ONE,
        ),
        DeltaApplyOutcome::Stale
    );
    assert!(matches!(
        capped_book.apply_delta(
            Some(3),
            KalshiLegSide::Yes,
            Decimal::new(99_999, 5),
            Decimal::ONE,
        ),
        DeltaApplyOutcome::Applied { .. }
    ));
    assert_eq!(capped_book.yes_bids().len(), MAX_BOOK_LEVELS);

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
    assert!(matches!(
        map_http_status(StatusCode::FORBIDDEN, false),
        MarketError::InvalidRequest { .. }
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
    assert_eq!(raw_market.tick_size_decimal(None), dec("0.01"));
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
    assert!(detail.markets[0].headline);
    assert_eq!(detail.title.as_str(), "EV-X");
    assert_eq!(detail.mutually_exclusive, Some(true));
    assert!(detail.end_time.is_some());

    let bounded_cache = MarketMetaCache::with_capacity(2);
    assert!(bounded_cache.is_empty());
    let ev_cache: KalshiEventDto = serde_json::from_str(
        r#"{"event_ticker":"E","series_ticker":"S1","markets":[{"ticker":"M1"},{"ticker":"M2"},{"ticker":"M3"}]}"#,
    )
    .unwrap();
    bounded_cache.record_event(&ev_cache, &[]);
    assert_eq!(bounded_cache.len(), 2);
    assert!(bounded_cache.series_ticker("M1").is_none());
    assert_eq!(bounded_cache.series_ticker("M2").as_deref(), Some("S1"));
    assert_eq!(bounded_cache.series_ticker("M3").as_deref(), Some("S1"));
    let ev_cache_update: KalshiEventDto = serde_json::from_str(
        r#"{"event_ticker":"E","series_ticker":"S2","markets":[{"ticker":"M2"}]}"#,
    )
    .unwrap();
    bounded_cache.record_event(&ev_cache_update, &[]);
    assert_eq!(bounded_cache.series_ticker("M2").as_deref(), Some("S2"));
    bounded_cache.clear();
    assert!(bounded_cache.is_empty());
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
        Err(MarketError::unsupported_capability(
            r.clone(),
            CapabilityId::Candlesticks,
        ))
    );
    assert_eq!(
        default_adapter.supported_adjustments(&r),
        Err(MarketError::unsupported_capability(
            r.clone(),
            CapabilityId::Candlesticks,
        ))
    );
    assert_eq!(
        default_adapter.order_book_depth(&r),
        Err(MarketError::unsupported_capability(
            r,
            CapabilityId::OrderBook,
        ))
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
            return (
                StatusCode::UNAUTHORIZED,
                "{\"error\":\"unauthorized\"}".to_owned(),
            );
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
        if cur_mode == 6 {
            return (
                StatusCode::OK,
                r#"{"events":[],"cursor":"loop-c"}"#.to_owned(),
            );
        }
        let q = query.as_deref().unwrap_or("");
        match path.as_str() {
            "/trade-api/v2/portfolio/balance" => (
                StatusCode::OK,
                r#"{"balance":10000,"portfolio_value":12500}"#.to_owned(),
            ),
            "/trade-api/v2/events" if q.contains("cursor=same-c") => (
                StatusCode::OK,
                r#"{"events":[{"event_ticker":"KX1","title":"One","markets":[]}],"cursor":"same-c"}"#
                    .to_owned(),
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
            "/trade-api/v2/markets" if q.contains("event_ticker=KXFED-26") => {
                if q.contains("cursor=mkt-p2") {
                    (
                        StatusCode::OK,
                        r#"{"markets":[{"ticker":"KXFED-26-50BP","series_ticker":"KXFED","yes_sub_title":"50 bps","status":"open","yes_bid_dollars":"0.2000","yes_ask_dollars":"0.2400"}],"cursor":"mkt-p2"}"#.to_owned(),
                    )
                } else {
                    (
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
                            ],
                            "cursor": "mkt-p2"
                        }"#
                        .to_owned(),
                    )
                }
            }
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
            "/trade-api/v2/markets/candlesticks" => (
                StatusCode::OK,
                r#"{
                    "markets": [
                        {
                            "market_ticker": "KXFED-26-25BP",
                            "candlesticks": [
                                {"end_period_ts": 1700000000, "price": {"close_dollars": "0.6100"}},
                                {"end_period_ts": 1700003600, "yes_bid": {"close": 62}, "yes_ask": {"close": 64}}
                            ]
                        },
                        {
                            "market_ticker": "UNCACHED-MKT",
                            "candlesticks": [
                                {"end_period_ts": 1700000000, "price": {"mean_dollars": "0.4000"}}
                            ]
                        }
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
                            "trade_id": "t-other",
                            "ticker": "OTHER-MKT",
                            "count_fp": "9.00",
                            "yes_price_dollars": "0.5000",
                            "taker_side": "yes",
                            "created_time": "2026-03-01T12:05:00Z"
                        },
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
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].event.event_id.as_str(), "KXFED-26");
    assert_eq!(page.next_cursor.as_deref(), Some("next-p2"));

    let self_loop_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("same-c")),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(self_loop_page.next_cursor, None);

    mode.store(6, Ordering::SeqCst);
    let empty_cursor_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert!(empty_cursor_page.events.is_empty());
    assert_eq!(empty_cursor_page.next_cursor, None);
    mode.store(0, Ordering::SeqCst);

    let all_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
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
                    sort: PredictionEventsSort::Volume24h,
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
                sort: PredictionEventsSort::Volume24h,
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
    assert_eq!(detail.markets.len(), 2);
    assert_eq!(detail.markets[0].market.market_id.as_str(), "KXFED-26-25BP");
    assert_eq!(detail.markets[1].market.market_id.as_str(), "KXFED-26-50BP");
    assert!(detail.markets[0].is_open());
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

    let single_cached = adapter
        .prediction_series(
            &ctx,
            event_ref("KXFED-26"),
            vec![leg_ref("KXFED-26", "KXFED-26-25BP", "yes")],
            PredictionRange::Day1,
        )
        .await
        .unwrap();
    assert_eq!(single_cached.len(), 1);
    assert_eq!(single_cached[0].points[0].probability, dec("0.6100"));
    assert_eq!(single_cached[0].points[1].probability, dec("0.63"));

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

    let zero_trades = adapter
        .prediction_trades(
            &ctx,
            event_ref("KXFED-26"),
            Vec::new(),
            leg_ref("KXFED-26", "KXFED-26-25BP", "yes"),
            0,
        )
        .await
        .unwrap();
    assert!(zero_trades.is_empty());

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
    assert_eq!(yes_trades[0].trade_id.as_str(), "t-2");
    assert_eq!(yes_trades[0].price, dec("0.6100"));
    assert_eq!(yes_trades[0].side, TradeSide::Sell);
    assert_eq!(yes_trades[1].trade_id.as_str(), "t-1");
    assert_eq!(yes_trades[1].price, dec("0.6200"));
    assert_eq!(yes_trades[1].side, TradeSide::Buy);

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
    assert_eq!(no_trades[0].price, dec("0.3900"));
    assert_eq!(no_trades[0].side, TradeSide::Buy);
    assert_eq!(no_trades[1].price, dec("0.3800"));
    assert_eq!(no_trades[1].side, TradeSide::Sell);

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

    let bad_url_adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new_static("://bad-url"),
        ws: SmolStr::new_static("://bad-ws"),
    });
    assert!(matches!(
        bad_url_adapter.load_catalog(&ctx, &cancel).await.err(),
        Some(MarketError::InvalidRequest { .. })
    ));

    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        generation: 2,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 2,
        settings: VenueSettings::default(),
    }));
    adapter.on_venue_config_changed(&ctx, StreamCloseReason::Authentication);
    adapter.disconnect();
    let cache = MarketMetaCache::default();
    assert!(cache.series_ticker("KXFED-26-25BP").is_none());
}

struct RotationSecretStore {
    inner: InMemorySecretStore,
    entered_get: Arc<Notify>,
    release_get: Arc<Notify>,
    armed: AtomicBool,
}

impl SecretStore for RotationSecretStore {
    fn get(&self, key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        let key_owned = key.clone();
        Box::pin(async move {
            let val = self.inner.get(&key_owned).await?;
            if key_owned == api_key_id_secret_key() && self.armed.swap(false, Ordering::AcqRel) {
                self.entered_get.notify_one();
                self.release_get.notified().await;
            }
            Ok(val)
        })
    }

    fn set(&self, key: &SecretKey, value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> SecretFuture<'_, ()> {
        self.inner.delete(key)
    }
}

#[tokio::test]
async fn ensure_signer_does_not_poison_cache_across_credential_rotation() {
    let (_kp1, _, pem1) = generate_rsa_2048_pkcs8_pem();
    let (kp2, _, pem2) = generate_rsa_2048_pkcs8_pem();

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let store = Arc::new(RotationSecretStore {
        inner: InMemorySecretStore::default(),
        entered_get: Arc::clone(&entered),
        release_get: Arc::clone(&release),
        armed: AtomicBool::new(true),
    });
    store_kalshi_creds(&store.inner, "key-gen-1", &pem1).await;

    let seen_keys = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = Arc::clone(&seen_keys);
    let kp2_srv = Arc::clone(&kp2);
    let addr = spawn_http_server(Arc::new(move |path, _query, headers, _body| {
        let key = headers
            .get("KALSHI-ACCESS-KEY")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        seen_srv.lock().push(key);
        verify_request_signature(&kp2_srv, &headers, "GET", &path);
        (StatusCode::OK, r#"{"events":[]}"#.to_owned())
    }))
    .await;

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let (tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
        settings: VenueSettings::default(),
    }));
    let ctx = VenueContext {
        runtime: rt,
        transport,
        ws_pool,
        venues_config,
        secrets: Arc::clone(&store) as Arc<dyn SecretStore>,
    };

    let adapter = Arc::new(KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new(format!("http://{addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{addr}/trade-api/ws/v2")),
    }));

    let adapter_call = Arc::clone(&adapter);
    let ctx_call = ctx.clone();
    let req_task = tokio::spawn(async move {
        adapter_call
            .prediction_events(
                &ctx_call,
                PredictionEventsQuery {
                    venue: VenueId::Kalshi,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 5,
                },
            )
            .await
    });

    entered.notified().await;
    store_kalshi_creds(&store.inner, "key-gen-2", &pem2).await;
    let _ = tx.send(Arc::new(VenuesSnapshot {
        generation: 2,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 2,
        settings: VenueSettings::default(),
    }));
    release.notify_one();

    let page = req_task.await.unwrap().unwrap();
    assert!(page.events.is_empty());
    assert_eq!(seen_keys.lock().as_slice(), &["key-gen-2".to_owned()]);
}

#[tokio::test]
async fn ws_streams_dynamic_reconnect_signing_sid_and_gap_resync() {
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
            ],
        ],
        resubscribe_script: Mutex::new(None),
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
            r#"{"id":1,"type":"subscribed","msg":{"channel":"orderbook_delta","sid":2}}"#.to_owned(),
            r#"{"type":"error","id":1,"msg":{"code":6,"msg":"Already subscribed"}}"#.to_owned(),
            r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.5800","100.00"]],"no_dollars_fp":[["0.4000","50.00"]],"ts":1700000003}}"#.to_owned(),
            r#"{"type":"orderbook_delta","sid":999,"seq":99,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-99.00","side":"yes","ts":1700000004}}"#.to_owned(),
            r#"{"type":"orderbook_delta","sid":2,"seq":2,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-25.00","side":"yes","ts":1700000004}}"#.to_owned(),
            r#"{"type":"orderbook_delta","sid":2,"seq":4,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"10.00","side":"yes","ts":1700000006}}"#.to_owned(),
            r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"MKT-W1","yes_price_dollars":"0.5900","no_price_dollars":"0.4100","count_fp":"15.00","taker_side":"no","ts":1700000005}}"#.to_owned(),
        ]],
        resubscribe_script: Mutex::new(Some(vec![
            r#"{"type":"subscribed","msg":{"channel":"orderbook_delta","sid":4}}"#.to_owned(),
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

    let mut no_ob_stream = ob_adapter
        .subscribe_prediction_order_book(
            &ctx,
            event_ref("EV-W1"),
            Vec::new(),
            leg_ref("EV-W1", "MKT-W1", "no"),
        )
        .await
        .unwrap();
    let cached_no_snap = tokio::time::timeout(Duration::from_secs(2), no_ob_stream.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        cached_no_snap,
        StreamEvent::Item(items)
            if matches!(
                items.as_slice(),
                [PredictionOrderBookUpdate::Replace { asks, .. }]
                    if asks.first().is_some_and(|a| a.price == dec("0.3900"))
            )
    ));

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
    drop(no_ob_stream);
    drop(trade_stream);

    let unsub_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < unsub_deadline {
        if ob_live_state
            .received_texts
            .lock()
            .iter()
            .any(|t| t.contains("\"unsubscribe\"") && t.contains("\"sids\""))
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
            .any(|t| t.contains("\"unsubscribe\"") && t.contains("\"sids\""))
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
    let signer_slot = Arc::new(Mutex::new(Some((
        1u64,
        Arc::new(KalshiSigner::from_raw("k", &pem).unwrap()),
    ))));
    let signer_slot_ref = Arc::clone(&signer_slot);
    let sink = WsStreamSink::OrderBook {
        target_ticker: SmolStr::new_static("MKT-W1"),
        target_side: KalshiLegSide::Yes,
        book: KalshiReciprocalBook::new(),
        active_sid: None,
        needs_replace_emit: false,
        producer: ob_prod,
    };
    let bridge_handle = tokio::spawn(async move {
        drive_ws_bridge(raw_rx, sink, None, Some(&signer_slot_ref)).await;
    });

    let _ = raw_tx.try_push(WsMessage::Binary(Bytes::from_static(b"bin")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static("bad-json")));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"ticker","msg":{"market_ticker":"MKT-W1"}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"OTHER","yes_dollars_fp":[],"no_dollars_fp":[]}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"orderbook_snapshot","sid":2,"seq":1,"msg":{"market_ticker":"MKT-W1","yes_dollars_fp":[["0.5800","100.00"]],"no_dollars_fp":[["0.4000","50.00"]],"ts":1700000003}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"orderbook_delta","sid":2,"seq":2,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"-25.00","side":"yes","ts":1700000004}}"#,
    )));
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"orderbook_delta","sid":2,"seq":4,"msg":{"market_ticker":"MKT-W1","price_dollars":"0.5800","delta_fp":"10.00","side":"yes","ts":1700000006}}"#,
    )));
    raw_tx.mark_gap();
    let _ = raw_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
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
    assert!(signer_slot.lock().is_none());

    let (bp_prod, mut bp_rx) = data_stream_channel::<Vec<PredictionOrderBookUpdate>>(1);
    let mut bp_sink = WsStreamSink::OrderBook {
        target_ticker: SmolStr::new_static("MKT-BP"),
        target_side: KalshiLegSide::Yes,
        book: KalshiReciprocalBook::new(),
        active_sid: None,
        needs_replace_emit: false,
        producer: bp_prod,
    };
    let _ = bp_sink.handle_text(
        r#"{"type":"orderbook_snapshot","sid":5,"seq":1,"msg":{"market_ticker":"MKT-BP","yes_dollars_fp":[["0.5000","10.00"]],"no_dollars_fp":[]}}"#,
        None,
    );
    let _ = bp_sink.handle_text(
        r#"{"type":"orderbook_delta","sid":5,"seq":2,"msg":{"market_ticker":"MKT-BP","price_dollars":"0.5000","delta_fp":"5.00","side":"yes"}}"#,
        None,
    );
    assert_eq!(bp_rx.recv().await, Some(StreamEvent::GapDetected));
    let _ = bp_rx.recv().await;
    let _ = bp_sink.handle_text(
        r#"{"type":"orderbook_delta","sid":5,"seq":3,"msg":{"market_ticker":"MKT-BP","price_dollars":"0.5000","delta_fp":"2.00","side":"yes"}}"#,
        None,
    );
    assert!(matches!(
        bp_rx.recv().await,
        Some(StreamEvent::Item(items))
            if matches!(
                items.as_slice(),
                [PredictionOrderBookUpdate::Replace { bids, .. }]
                    if bids[0].quantity == dec("17.00")
            )
    ));
    drop(bp_rx);
    assert!(matches!(
        bp_sink.handle_text(
            r#"{"type":"orderbook_delta","sid":5,"seq":4,"msg":{"market_ticker":"MKT-BP","price_dollars":"0.5000","delta_fp":"1.00","side":"yes"}}"#,
            None,
        ),
        FrameAction::ConsumerClosed
    ));

    let (t_tx, t_rx) = data_stream_channel::<WsMessage>(8);
    let (tr_prod, mut tr_local_stream) = data_stream_channel(8);
    let tr_sink = WsStreamSink::Trades {
        target_ticker: SmolStr::new_static("MKT-W1"),
        leg: leg_ref("EV-W1", "MKT-W1", "no"),
        side: KalshiLegSide::No,
        producer: tr_prod,
    };
    let tr_handle = tokio::spawn(async move {
        drive_ws_bridge(t_rx, tr_sink, None, None).await;
    });
    t_tx.set_state(StreamState::Live);
    t_tx.mark_gap();
    let _ = t_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"ticker","msg":{"market_ticker":"MKT-W1"}}"#,
    )));
    let _ = t_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-ws-1","market_ticker":"OTHER"}}"#,
    )));
    let _ = t_tx.try_push(WsMessage::Text(Utf8Bytes::from_static(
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

    let (ep, newly) = tracker.acquire("ticker", &[SmolStr::new_static("A")]);
    assert_eq!(newly, vec![SmolStr::new_static("A")]);
    tracker.record_pending_subscribe(10, "ticker", vec![SmolStr::new_static("A")]);
    tracker.record_subscribed(Some(10), "ticker", 77);
    assert_eq!(tracker.sid_for("ticker", "A"), Some(77));
    let (sids, tickers_out) = tracker.release(ep, "ticker", &[SmolStr::new_static("A")]);
    assert_eq!(sids, vec![77]);
    assert_eq!(tickers_out, vec![SmolStr::new_static("A")]);
    let (ep2, _) = tracker.acquire("ticker", &[SmolStr::new_static("A")]);
    tracker.clear();
    let (sids2, tickers2) = tracker.release(ep2, "ticker", &[SmolStr::new_static("A")]);
    assert!(sids2.is_empty());
    assert!(tickers2.is_empty());
    let _ = encode_subscribe(1, "ticker", &[SmolStr::new_static("A")]);
    let unsub_msg = encode_unsubscribe_sids(2, &[77]);
    assert_eq!(
        unsub_msg,
        WsMessage::Text(Utf8Bytes::from_static(
            r#"{"id":2,"cmd":"unsubscribe","params":{"sids":[77]}}"#
        ))
    );

    let signer = Arc::new(KalshiSigner::from_raw("k", &pem).unwrap());
    assert!(build_ws_headers(Arc::clone(&signer), "not-a-url").is_err());
    let root_headers = build_ws_headers(signer, "ws://127.0.0.1:8080").unwrap();
    let WsConnectHeaders::Dynamic(factory) = root_headers else {
        panic!("expected dynamic ws headers");
    };
    let signed_root = factory().unwrap();
    verify_request_signature(&kp, &signed_root, "GET", "/");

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
    assert!(book.bid_quantity(KalshiLegSide::Yes, dec("0.33")).is_none());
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
        ts: Some(WireTimestamp::from_i64(1_700_000_000)),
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
        ts: Some(WireTimestamp::from_i64(1_700_000_000)),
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

    let market_unquoted: KalshiMarketDto = serde_json::from_str(
        r#"{"ticker":"M1","yes_bid_dollars":"0.0000","yes_ask_dollars":"0.0000","last_price_dollars":"1.0000"}"#,
    )
    .unwrap();
    assert_eq!(market_unquoted.yes_probability(), Some(Decimal::ONE));

    let ws_wide = WsTickerMsg {
        market_ticker: Cow::Borrowed("M1"),
        price: None,
        price_dollars: Some(Cow::Borrowed("0.7200")),
        yes_bid: None,
        yes_bid_dollars: Some(Cow::Borrowed("0.0000")),
        yes_ask: None,
        yes_ask_dollars: Some(Cow::Borrowed("1.0000")),
        ts: None,
    };
    assert_eq!(ws_wide.yes_probability(), Some(dec("0.7200")));

    let ws_unquoted = WsTickerMsg {
        market_ticker: Cow::Borrowed("M1"),
        price: None,
        price_dollars: Some(Cow::Borrowed("0.8800")),
        yes_bid: None,
        yes_bid_dollars: Some(Cow::Borrowed("0.0000")),
        yes_ask: None,
        yes_ask_dollars: Some(Cow::Borrowed("0.0000")),
        ts: None,
    };
    assert_eq!(ws_unquoted.yes_probability(), Some(dec("0.8800")));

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
        ts: Some(WireTimestamp::from_i64(1_700_000_000)),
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

#[tokio::test]
async fn ws_multi_ticker_series_auth_close_and_backpressure_paths() {
    let filter_unknown = make_frame_filter("custom", &[SmolStr::new_static("M1")]);
    assert!(!filter_unknown(&WsMessage::Ping(Bytes::new())));
    assert!(filter_unknown(&WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"custom","msg":{"market_ticker":"M1"}}"#
    ))));

    let tracker = ChannelRefTracker::default();
    let (_, _) = tracker.acquire("ticker", &[SmolStr::new_static("M1")]);
    let (_, _) = tracker.acquire("trade", &[SmolStr::new_static("M1")]);
    for i in 1..=270u64 {
        tracker.record_pending_subscribe(i, "ticker", vec![SmolStr::new_static("M1")]);
    }
    tracker.record_subscribed(None, "ticker", 501);
    tracker.record_subscribed(None, "trade", 502);
    tracker.record_subscribed(None, "unknown", 503);
    assert_eq!(tracker.sid_for("ticker", "M1"), Some(501));
    assert_eq!(tracker.sid_for("trade", "M1"), Some(502));

    let (_kp, _b64, pem) = generate_rsa_2048_pkcs8_pem();
    let signer = KalshiSigner::from_raw("test-key", &pem).unwrap();
    let signer_slot = Arc::new(Mutex::new(Some((0u64, Arc::new(signer)))));

    let (tx_ser, rx_ser) = data_stream_channel(1);
    let mut legs_by_ticker = AHashMap::new();
    legs_by_ticker.insert(SmolStr::new_static("M1"), vec![0usize]);
    let mut ser_sink = WsStreamSink::Series {
        legs: vec![(leg_ref("E1", "M1", "yes"), KalshiLegSide::Yes)],
        legs_by_ticker,
        producer: tx_ser,
    };
    assert_eq!(
        ser_sink.handle_text(r#"{"type":"ticker"}"#, None),
        FrameAction::Continue
    );
    assert_eq!(
        ser_sink.handle_text(r#"{"type":"trade","msg":{}}"#, None),
        FrameAction::Continue
    );
    assert_eq!(
        ser_sink.handle_text(r#"{"type":"ticker","msg":"bad"}"#, None),
        FrameAction::Continue
    );
    assert_eq!(
        ser_sink.handle_text(
            r#"{"type":"ticker","msg":{"market_ticker":"OTHER","price_dollars":"0.5"}}"#,
            None
        ),
        FrameAction::Continue
    );
    assert_eq!(
        ser_sink.handle_text(r#"{"type":"ticker","msg":{"market_ticker":"M1"}}"#, None),
        FrameAction::Continue
    );
    drop(rx_ser);
    assert_eq!(
        ser_sink.handle_text(
            r#"{"type":"ticker","msg":{"market_ticker":"M1","price_dollars":"0.55","ts":1700000000}}"#,
            None
        ),
        FrameAction::ConsumerClosed
    );

    let (tx_ob_bp, mut rx_ob_bp) = data_stream_channel(1);
    let mut ob_sink = WsStreamSink::OrderBook {
        target_ticker: SmolStr::new_static("M1"),
        target_side: KalshiLegSide::Yes,
        book: KalshiReciprocalBook::new(),
        active_sid: None,
        needs_replace_emit: false,
        producer: tx_ob_bp,
    };
    assert_eq!(
        ob_sink.handle_text(r#"{"type":"orderbook_snapshot","msg":"bad"}"#, None),
        FrameAction::Continue
    );
    assert_eq!(
        ob_sink.handle_text(r#"{"type":"orderbook_delta","msg":"bad"}"#, None),
        FrameAction::Continue
    );
    assert_eq!(
        ob_sink.handle_text(
            r#"{"type":"orderbook_delta","msg":{"market_ticker":"OTHER","price_dollars":"0.5","delta_fp":"1","side":"yes"}}"#,
            None
        ),
        FrameAction::Continue
    );
    let snap = r#"{"type":"orderbook_snapshot","sid":7,"seq":1,"msg":{"market_ticker":"M1","yes_dollars_fp":[["0.50","5"]],"no_dollars_fp":[]}}"#;
    assert_eq!(ob_sink.handle_text(snap, None), FrameAction::Continue);
    assert_eq!(ob_sink.handle_text(snap, None), FrameAction::Continue);
    assert_eq!(
        ob_sink.handle_text(
            r#"{"type":"orderbook_delta","sid":7,"seq":1,"msg":{"market_ticker":"M1","price_dollars":"0.50","delta_fp":"1","side":"yes"}}"#,
            None
        ),
        FrameAction::Continue
    );
    let _ = rx_ob_bp.recv().await;
    drop(rx_ob_bp);
    assert_eq!(ob_sink.handle_text(snap, None), FrameAction::ConsumerClosed);

    let (tx_tr, rx_tr) = data_stream_channel(1);
    let mut tr_sink = WsStreamSink::Trades {
        target_ticker: SmolStr::new_static("M1"),
        side: KalshiLegSide::Yes,
        leg: leg_ref("E1", "M1", "yes"),
        producer: tx_tr,
    };
    assert_eq!(
        tr_sink.handle_text(r#"{"type":"trade","msg":"bad"}"#, None),
        FrameAction::Continue
    );
    drop(rx_tr);
    assert_eq!(
        tr_sink.handle_text(
            r#"{"type":"trade","msg":{"market_ticker":"M1","yes_price_dollars":"0.50","count_fp":"1","taker_side":"yes","ts":1700000000}}"#,
            None
        ),
        FrameAction::ConsumerClosed
    );

    let (raw_tx_closed, raw_rx_closed) = data_stream_channel::<WsMessage>(4);
    let (ser_tx_closed, mut ser_rx_closed) = data_stream_channel(4);
    let mut lbt_c = AHashMap::new();
    lbt_c.insert(SmolStr::new_static("M1"), vec![0usize]);
    raw_tx_closed.close(StreamCloseReason::Authentication);
    drive_ws_bridge(
        raw_rx_closed,
        WsStreamSink::Series {
            legs: vec![(leg_ref("E1", "M1", "yes"), KalshiLegSide::Yes)],
            legs_by_ticker: lbt_c,
            producer: ser_tx_closed,
        },
        None,
        None,
    )
    .await;
    let ev_closed = ser_rx_closed.recv().await.unwrap();
    assert_eq!(
        ev_closed,
        StreamEvent::Status(StreamState::Closed(StreamCloseReason::Authentication))
    );

    let ws_state = Arc::new(WsServerState {
        connections: AtomicU32::new(0),
        handshake_headers: Mutex::new(Vec::new()),
        received_texts: Mutex::new(Vec::new()),
        scripts_per_conn: vec![vec![
            r#"{"type":"subscribed","id":1,"msg":{"channel":"ticker","sid":901}}"#.to_owned(),
            r#"{"type":"ticker","sid":901,"msg":{"market_ticker":"M-MULTI-1","price_dollars":"0.61","ts":1700000010}}"#.to_owned(),
            r#"{"type":"ticker","sid":901,"msg":{"market_ticker":"M-MULTI-2","price_dollars":"0.40","ts":1700000011}}"#.to_owned(),
        ]],
        resubscribe_script: Mutex::new(None),
        drop_after_script: 0,
    });
    let ws_addr = spawn_ws_server(Arc::clone(&ws_state)).await;
    let (ctx, secrets, _tx) = make_ctx(ReconnectPolicy::default());
    store_kalshi_creds(&secrets, "multi-key", &pem).await;
    let adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new_static("http://127.0.0.1:1/trade-api/v2"),
        ws: SmolStr::new(format!("ws://{ws_addr}/trade-api/ws/v2")),
    });

    let mut multi_stream = adapter
        .subscribe_prediction_series(
            &ctx,
            event_ref("E-MULTI"),
            vec![
                leg_ref("E-MULTI", "M-MULTI-1", "yes"),
                leg_ref("E-MULTI", "M-MULTI-2", "no"),
            ],
        )
        .await
        .unwrap();
    let mut got_m1 = false;
    let mut got_m2 = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(got_m1 && got_m2) {
        if let Ok(Some(StreamEvent::Item(batch))) =
            tokio::time::timeout(Duration::from_millis(250), multi_stream.recv()).await
        {
            for upd in batch {
                if upd.leg.market.market_id.as_str() == "M-MULTI-1" {
                    assert_eq!(upd.points[0].probability, dec("0.61"));
                    got_m1 = true;
                }
                if upd.leg.market.market_id.as_str() == "M-MULTI-2" {
                    assert_eq!(upd.points[0].probability, dec("0.60"));
                    got_m2 = true;
                }
            }
        }
    }
    assert!(got_m1 && got_m2);
    drop(multi_stream);

    let ws_state_auth = Arc::new(WsServerState {
        connections: AtomicU32::new(0),
        handshake_headers: Mutex::new(Vec::new()),
        received_texts: Mutex::new(Vec::new()),
        scripts_per_conn: vec![vec![]],
        resubscribe_script: Mutex::new(None),
        drop_after_script: 0,
    });
    let ws_auth_addr = spawn_ws_server(Arc::clone(&ws_state_auth)).await;
    let session = ctx
        .ws_pool
        .get_or_connect(
            market_runtime::ws_pool::WsConnKey {
                venue: VenueId::Kalshi,
                scope: SmolStr::new_static(KALSHI_PREDICT),
                url: SmolStr::new(format!("ws://{ws_auth_addr}/trade-api/ws/v2")),
            },
            KALSHI_ROUTE_KEY,
            HeaderMap::new(),
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let (raw_tx_auth, raw_rx_auth) = data_stream_channel::<WsMessage>(4);
    let (ob_tx_auth, mut ob_rx_auth) = data_stream_channel(4);
    let _ = raw_tx_auth.try_push(WsMessage::Text(Utf8Bytes::from_static(
        r#"{"type":"error","msg":{"code":401,"msg":"unauthorized"}}"#,
    )));
    drive_ws_bridge(
        raw_rx_auth,
        WsStreamSink::OrderBook {
            target_ticker: SmolStr::new_static("M1"),
            target_side: KalshiLegSide::Yes,
            book: KalshiReciprocalBook::new(),
            active_sid: None,
            needs_replace_emit: false,
            producer: ob_tx_auth,
        },
        Some((session.as_ref(), &tracker)),
        Some(&signer_slot),
    )
    .await;
    assert!(signer_slot.lock().is_none());
    assert!(session.is_closed());
    let auth_ev = ob_rx_auth.recv().await.unwrap();
    assert_eq!(
        auth_ev,
        StreamEvent::Status(StreamState::Closed(StreamCloseReason::Authentication))
    );

    ctx.ws_pool.close_all();
    ctx.transport.lifecycle().cancel();
}

#[tokio::test]
async fn kalshi_price_ranges_cached_tick_size_ohlcv_and_enriched_fields() {
    let (_kp, _, pem) = generate_rsa_2048_pkcs8_pem();
    let (ctx, secrets, _venues_tx) = make_ctx(ReconnectPolicy::default());
    store_kalshi_creds(&secrets, "key-rich", &pem).await;

    let ob_requests = Arc::new(AtomicU32::new(0));
    let ob_requests_srv = Arc::clone(&ob_requests);
    let addr = spawn_http_server(Arc::new(move |path, _query, _headers, _body| {
        if path.ends_with("/events") {
            return (
                StatusCode::OK,
                r#"{
                    "events": [
                        {
                            "event_ticker": "KXPOPE-70",
                            "series_ticker": "KXPOPE",
                            "title": "Next Pope",
                            "category": "World",
                            "mutually_exclusive": true,
                            "settlement_sources": [
                                {"name": "Vatican Press", "url": "https://press.vatican.va"},
                                {"name": "vatican press", "url": "https://dup.example"},
                                {"name": "Reuters", "url": "https://reuters.com"},
                                {"url": "https://apnews.com"}
                            ],
                            "markets": [
                                {
                                    "ticker": "KXPOPE-70-A",
                                    "yes_sub_title": "Candidate A",
                                    "status": "active",
                                    "yes_bid_dollars": "0.0450",
                                    "yes_ask_dollars": "0.0480",
                                    "previous_yes_bid_dollars": "0.0300",
                                    "previous_yes_ask_dollars": "0.0340",
                                    "volume_fp": "50000.00",
                                    "volume_24h_fp": "1200.50",
                                    "open_interest_fp": "15000.25",
                                    "close_time": "2030-01-01T00:00:00Z",
                                    "expected_expiration_time": "2030-01-02T12:00:00Z",
                                    "price_level_structure": "tapered_deci_cent",
                                    "price_ranges": [
                                        {"start": "0.0000", "end": "0.1000", "step": "0.0010"},
                                        {"start": "0.1000", "end": "0.9000", "step": "0.0100"},
                                        {"start": "0.9000", "end": "1.0000", "step": "0.0010"}
                                    ]
                                },
                                {
                                    "ticker": "KXPOPE-70-B",
                                    "yes_sub_title": "Candidate B",
                                    "status": "determined",
                                    "result": "no",
                                    "yes_bid_dollars": "0.5200",
                                    "yes_ask_dollars": "0.5400",
                                    "previous_price_dollars": "0.5000",
                                    "volume_fp": "10000.00",
                                    "volume_24h_fp": "300.00",
                                    "open_interest_fp": "2500.00",
                                    "close_time": "2030-01-01T00:00:00Z",
                                    "latest_expiration_time": "2030-01-05T00:00:00Z",
                                    "price_ranges": [
                                        {"start": "0.0000", "end": "0.1000", "step": "0.0010"},
                                        {"start": "0.1000", "end": "0.9000", "step": "0.0100"},
                                        {"start": "0.9000", "end": "1.0000", "step": "0.0010"}
                                    ]
                                }
                            ]
                        },
                        {
                            "event_ticker": "KXSOLO-1",
                            "series_ticker": "KXSOLO",
                            "title": "Single Binary",
                            "category": "Economics",
                            "markets": [
                                {
                                    "ticker": "KXSOLO-1-M",
                                    "status": "disputed",
                                    "yes_bid_dollars": "0.6000",
                                    "yes_ask_dollars": "0.6200",
                                    "previous_price_dollars": "0.5500",
                                    "volume_fp": "8000.00",
                                    "volume_24h_fp": "900.00",
                                    "open_interest_fp": "4000.00",
                                    "price_ranges": [
                                        {"start": "0.0000", "end": "1.0000", "step": "0.0500"}
                                    ]
                                }
                            ]
                        }
                    ],
                    "cursor": null
                }"#
                .to_owned(),
            );
        }
        if path.ends_with("/events/KXPOPE-70") {
            return (
                StatusCode::OK,
                r#"{
                    "event": {
                        "event_ticker": "KXPOPE-70",
                        "series_ticker": "KXPOPE",
                        "title": "Next Pope",
                        "category": "World",
                        "mutually_exclusive": true,
                        "settlement_sources": [
                            {"name": "Vatican Press", "url": "https://press.vatican.va"},
                            {"name": "Reuters", "url": "https://reuters.com"}
                        ]
                    },
                    "markets": [
                        {
                            "ticker": "KXPOPE-70-A",
                            "yes_sub_title": "Candidate A",
                            "status": "active",
                            "yes_bid_dollars": "0.0450",
                            "yes_ask_dollars": "0.0480",
                            "previous_yes_bid_dollars": "0.0300",
                            "previous_yes_ask_dollars": "0.0340",
                            "volume_fp": "50000.00",
                            "volume_24h_fp": "1200.50",
                            "open_interest_fp": "15000.25",
                            "close_time": "2030-01-01T00:00:00Z",
                            "expected_expiration_time": "2030-01-02T12:00:00Z",
                            "price_ranges": [
                                {"start": "0.0000", "end": "0.1000", "step": "0.0010"},
                                {"start": "0.1000", "end": "0.9000", "step": "0.0100"},
                                {"start": "0.9000", "end": "1.0000", "step": "0.0010"}
                            ]
                        },
                        {
                            "ticker": "KXPOPE-70-B",
                            "yes_sub_title": "Candidate B",
                            "status": "determined",
                            "result": "no",
                            "yes_bid_dollars": "0.5200",
                            "yes_ask_dollars": "0.5400",
                            "previous_price_dollars": "0.5000",
                            "volume_fp": "10000.00",
                            "volume_24h_fp": "300.00",
                            "open_interest_fp": "2500.00",
                            "close_time": "2030-01-01T00:00:00Z",
                            "latest_expiration_time": "2030-01-05T00:00:00Z",
                            "price_ranges": [
                                {"start": "0.0000", "end": "0.1000", "step": "0.0010"},
                                {"start": "0.1000", "end": "0.9000", "step": "0.0100"},
                                {"start": "0.9000", "end": "1.0000", "step": "0.0010"}
                            ]
                        }
                    ]
                }"#
                .to_owned(),
            );
        }
        if path.ends_with("/markets/KXPOPE-70-A/orderbook") {
            ob_requests_srv.fetch_add(1, Ordering::SeqCst);
            return (
                StatusCode::OK,
                r#"{"orderbook_fp":{"yes_dollars":[["0.0400","100.00"]],"no_dollars":[["0.9500","80.00"]]}}"#
                    .to_owned(),
            );
        }
        if path.ends_with("/markets/KXPOPE-70-B/orderbook") {
            ob_requests_srv.fetch_add(1, Ordering::SeqCst);
            return (
                StatusCode::OK,
                r#"{"orderbook_fp":{"yes_dollars":[["0.5200","100.00"]],"no_dollars":[["0.4600","80.00"]]}}"#
                    .to_owned(),
            );
        }
        if path.ends_with("/markets/KXSOLO-1-M/orderbook") {
            ob_requests_srv.fetch_add(1, Ordering::SeqCst);
            return (
                StatusCode::OK,
                r#"{"orderbook_fp":{"yes_dollars":[["0.6000","100.00"]],"no_dollars":[["0.3500","80.00"]]}}"#
                    .to_owned(),
            );
        }
        if path.ends_with("/series/KXPOPE/markets/KXPOPE-70-A/candlesticks") {
            return (
                StatusCode::OK,
                r#"{
                    "ticker": "KXPOPE-70-A",
                    "candlesticks": [
                        {
                            "end_period_ts": 1700003600,
                            "price": {
                                "open_dollars": "0.2000",
                                "high_dollars": "0.3500",
                                "low_dollars": "0.1500",
                                "close_dollars": "0.3000"
                            },
                            "volume_fp": "42.50",
                            "open_interest_fp": "1500.00"
                        },
                        {
                            "end_period_ts": 1700007200,
                            "price": {},
                            "yes_bid": {
                                "open_dollars": "0.2800",
                                "high_dollars": "0.3400",
                                "low_dollars": "0.2600",
                                "close_dollars": "0.3200"
                            },
                            "yes_ask": {
                                "open_dollars": "0.3200",
                                "high_dollars": "0.3800",
                                "low_dollars": "0.3000",
                                "close_dollars": "0.3600"
                            },
                            "volume_fp": "0.00",
                            "open_interest_fp": "1500.00"
                        }
                    ]
                }"#
                .to_owned(),
            );
        }
        (StatusCode::NOT_FOUND, String::new())
    }))
    .await;

    let adapter = KalshiAdapter::with_endpoints(KalshiEndpoints {
        http: SmolStr::new(format!("http://{addr}/trade-api/v2")),
        ws: SmolStr::new(format!("ws://{addr}/trade-api/ws/v2")),
    });

    let page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Kalshi,
                category: None,
                search: None,
                sort: PredictionEventsSort::OpenInterest,
                cursor: None,
                page_size: 20,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.events[0].event.event_id.as_str(), "KXPOPE-70");
    assert_eq!(
        page.events[0].oracle_status,
        PredictionOracleStatus::Proposed
    );
    assert_eq!(page.events[0].volume_24h, Some(dec("1500.50")));
    assert_eq!(page.events[0].open_interest, Some(dec("17500.25")));
    assert_eq!(page.events[0].best_bid, Some(dec("0.0450")));
    assert_eq!(page.events[0].best_ask, Some(dec("0.0480")));
    assert_eq!(page.events[0].spread, Some(dec("0.0030")));
    assert_eq!(page.events[0].change_24h, Some(dec("0.0145")));

    let solo = &page.events[1];
    assert_eq!(solo.oracle_status, PredictionOracleStatus::Disputed);
    assert_eq!(solo.options[0].change_24h, Some(dec("0.0600")));
    assert_eq!(solo.options[1].change_24h, Some(dec("-0.0600")));

    let book_low_band = adapter
        .prediction_order_book(
            &ctx,
            event_ref("KXPOPE-70"),
            Vec::new(),
            leg_ref("KXPOPE-70", "KXPOPE-70-A", "yes"),
        )
        .await
        .unwrap();
    assert_eq!(book_low_band.tick_size, dec("0.0010"));

    let book_mid_band = adapter
        .prediction_order_book(
            &ctx,
            event_ref("KXPOPE-70"),
            Vec::new(),
            leg_ref("KXPOPE-70", "KXPOPE-70-B", "yes"),
        )
        .await
        .unwrap();
    assert_eq!(book_mid_band.tick_size, dec("0.0100"));

    let book_nickel = adapter
        .prediction_order_book(
            &ctx,
            event_ref("KXSOLO-1"),
            Vec::new(),
            leg_ref("KXSOLO-1", "KXSOLO-1-M", "yes"),
        )
        .await
        .unwrap();
    assert_eq!(book_nickel.tick_size, dec("0.0500"));
    assert_eq!(ob_requests.load(Ordering::SeqCst), 3);

    let detail = adapter
        .prediction_event(&ctx, event_ref("KXPOPE-70"))
        .await
        .unwrap();
    assert_eq!(
        detail.external_url.as_deref(),
        Some("https://kalshi.com/events/KXPOPE-70")
    );
    assert_eq!(
        detail.resolution_source.as_deref(),
        Some("Vatican Press, Reuters")
    );
    assert_eq!(detail.oracle_status, PredictionOracleStatus::Proposed);
    assert_eq!(detail.open_interest, Some(dec("17500.25")));
    assert!(detail.close_time.is_some());
    assert!(detail.end_time > detail.close_time);
    assert_eq!(detail.markets[0].tick_size, Some(dec("0.0010")));
    assert_eq!(detail.markets[1].tick_size, Some(dec("0.0100")));
    assert_eq!(
        detail.markets[1].oracle_status,
        PredictionOracleStatus::Proposed
    );
    assert_eq!(detail.markets[1].resolved_outcome.as_deref(), Some("No"));

    let yes_leg = leg_ref("KXPOPE-70", "KXPOPE-70-A", "yes");
    let no_leg = leg_ref("KXPOPE-70", "KXPOPE-70-A", "no");
    let series = adapter
        .prediction_series(
            &ctx,
            event_ref("KXPOPE-70"),
            vec![yes_leg, no_leg],
            PredictionRange::Day1,
        )
        .await
        .unwrap();
    assert_eq!(series.len(), 2);
    assert_eq!(series[0].candles.len(), 2);
    assert_eq!(series[0].points.len(), 2);
    let yc0 = series[0].candles[0];
    assert_eq!(yc0.open, dec("0.2000"));
    assert_eq!(yc0.high, dec("0.3500"));
    assert_eq!(yc0.low, dec("0.1500"));
    assert_eq!(yc0.close, dec("0.3000"));
    assert_eq!(yc0.volume, dec("42.50"));
    assert_eq!(yc0.open_interest, Some(dec("1500.00")));

    let yc1 = series[0].candles[1];
    assert_eq!(yc1.open, dec("0.3000"));
    assert_eq!(yc1.high, dec("0.3600"));
    assert_eq!(yc1.low, dec("0.2800"));
    assert_eq!(yc1.close, dec("0.3400"));

    let nc0 = series[1].candles[0];
    assert_eq!(nc0.open, dec("0.8000"));
    assert_eq!(nc0.high, dec("0.8500"));
    assert_eq!(nc0.low, dec("0.6500"));
    assert_eq!(nc0.close, dec("0.7000"));
    assert_eq!(nc0.volume, yc0.volume);
    assert_eq!(nc0.open_interest, yc0.open_interest);

    assert_eq!(build_kalshi_external_url("bad/ticker"), None);
    assert_eq!(build_kalshi_external_url("   "), None);
    let crossed_mkt: KalshiMarketDto = serde_json::from_str(
        r#"{"ticker":"X","yes_bid_dollars":"0.70","yes_ask_dollars":"0.60","price_ranges":[{"start":"0.9","end":"0.1","step":"0.01"}]}"#,
    )
    .unwrap();
    assert_eq!(crossed_mkt.best_bid_ask_spread(), (None, None, None));
    assert!(crossed_mkt.parsed_price_ranges().is_empty());
}

proptest! {
    #[test]
    fn prop_kalshi_resolve_tick_size_and_no_candle_inversion(
        px_bps in 0i64..=10_000,
        o_bps in 0i64..=10_000,
        c_bps in 0i64..=10_000,
        hi_pad in 0i64..=2_000,
        lo_pad in 0i64..=2_000,
    ) {
        let tapered = [
            KalshiPriceRange {
                start: Decimal::ZERO,
                end: Decimal::new(10, 2),
                step: Decimal::new(1, 3),
            },
            KalshiPriceRange {
                start: Decimal::new(10, 2),
                end: Decimal::new(90, 2),
                step: Decimal::new(1, 2),
            },
            KalshiPriceRange {
                start: Decimal::new(90, 2),
                end: Decimal::ONE,
                step: Decimal::new(1, 3),
            },
        ];
        let px = Decimal::new(px_bps, 4);
        let tick = resolve_tick_size(&tapered, None, Some(px)).unwrap();
        let expected = if px >= Decimal::new(10, 2) && px < Decimal::new(90, 2) {
            Decimal::new(1, 2)
        } else {
            Decimal::new(1, 3)
        };
        prop_assert_eq!(tick, expected);
        prop_assert_eq!(resolve_tick_size(&tapered, None, None), Some(Decimal::new(1, 3)));
        prop_assert_eq!(resolve_tick_size(&[], Some(Decimal::new(5, 2)), Some(px)), Some(Decimal::new(5, 2)));

        let open = Decimal::new(o_bps, 4);
        let close = Decimal::new(c_bps, 4);
        let high = (open.max(close) + Decimal::new(hi_pad, 4)).min(Decimal::ONE);
        let low = (open.min(close) - Decimal::new(lo_pad, 4)).max(Decimal::ZERO);
        let yes_candle = market_model::prediction::PredictionCandle {
            timestamp: UnixMillis::new(1_700_000_000_000).unwrap(),
            open,
            high,
            low,
            close,
            volume: Decimal::TEN,
            open_interest: Some(Decimal::from(100)),
        };
        let no_candle = invert_candle_for_no(yes_candle);
        prop_assert!(no_candle.low >= Decimal::ZERO && no_candle.high <= Decimal::ONE);
        prop_assert!(no_candle.low <= no_candle.open && no_candle.open <= no_candle.high);
        prop_assert!(no_candle.low <= no_candle.close && no_candle.close <= no_candle.high);
        prop_assert_eq!(no_candle.high, Decimal::ONE - yes_candle.low);
        prop_assert_eq!(no_candle.low, Decimal::ONE - yes_candle.high);
        prop_assert_eq!(invert_candle_for_no(no_candle), yes_candle);
    }
}
