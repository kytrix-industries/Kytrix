use std::{
    io::Write,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use config::{hub::VenuesSnapshot, schema::VenueSettings, secret::InMemorySecretStore};
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use flate2::{Compression, write::DeflateEncoder};
use futures::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode, header::RETRY_AFTER};
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidBorrowLendHealth, HyperliquidDelegatorRewardSource, HyperliquidFillDirection,
        HyperliquidLedgerDetail, HyperliquidLiquidationMethod, HyperliquidMarginMode,
        HyperliquidOrderKind, HyperliquidPortfolioPeriod, HyperliquidStakingLink,
        HyperliquidTimeInForce, HyperliquidTransferDirection, HyperliquidTwapStatusKind,
        HyperliquidUserAbstraction, HyperliquidUserRole, HyperliquidVaultRelationship,
        HyperliquidWalletUpdate,
    },
    instrument::{InstrumentKind, ListingKey, ListingStatus, QuantityKind},
    market::{Adjustment, CandleQuery, PositionSide, TimeFrame, TradeSide},
    prediction::{
        PredictionEventRef, PredictionEventsQuery, PredictionEventsSort, PredictionLegRef,
        PredictionMarketRef, PredictionMarketStatus, PredictionOracleStatus,
        PredictionOrderBookUpdate, PredictionRange,
    },
    venue::{CapabilityId, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, MarketFeedAdapter, PredictionAdapter, VenueAdapter, VenueContext,
        VenueProbeTarget,
    },
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::RouteKey,
};
use url::Url;
use yawc::frame::{Frame, OpCode};

use crate::{
    adapter::HyperliquidAdapter,
    catalog::{
        CatalogIndex, build_template_map, derive_outcome_category, encode_outcome_leg_id,
        extract_end_time, next_utc_hour_boundary, normalize_perp_coin, parse_compact_utc,
        parse_kv_description, resolve_outcome_title, resolve_side_label, substitute_template,
    },
    client::{decode_json_response, map_transport_error, register_ws_sub},
    config::{
        DEFAULT_HTTP_URL, DEFAULT_WS_URL, HL_OUTCOME_CAPS, HL_PERP_CAPS, HL_PERP_DEX_CAPS,
        HL_SPOT_CAPS, HYPERLIQUID_MAX_FILLS_WINDOW_MS, HYPERLIQUID_MAX_ORDER_BOOK_DEPTH,
        HYPERLIQUID_OUTCOME_CORE, HyperliquidEndpoints, RateLimitConfig,
        is_valid_outcome_venue_name, is_valid_perp_dex_name, parse_route, timeframe_step_ms,
        timeframe_to_hl,
    },
    perf::{
        BenchFastCtxRunner, bench_build_catalog, bench_decode_all_dexs_clearinghouse,
        bench_decode_l2_book, bench_decode_trades, bench_decode_twap_states, bench_map_user_fills,
        bench_ws_demux_filter,
    },
    prediction::infer_outcome_tick_size,
    rate_limit::RateLimiter,
    wallet::{
        advance_cursor, convert_all_dexs_clearinghouse_state, convert_clearinghouse_parts,
        derive_transfer_direction, parse_fill_direction, resolve_dex_coin,
    },
    wire::{
        FastAssetCtxDecoder, InfoDexReq, InfoTypeReq, WireClearinghouseState, WireDecimal,
        WireFastAssetCtxPatch, WireFundingLedgerEntry, WireLedgerDelta, WireLedgerUpdate,
        WireNumDecimal, WireOutcomeTemplates, WireTradeSide, WireUserFill, WsChannelHeader,
        WsDecodeResult, decode_ws_all_mids_for_targets, decode_ws_channel,
        decode_ws_channel_borrowed_str, decode_ws_channel_checked, extract_ws_channel,
        extract_ws_data_str_field, matches_ws_channel, parse_opt_tx_hash,
        ws_filter_channel_and_coin, ws_filter_channel_and_user, ws_filter_open_orders,
        ws_filter_twap_states, ws_frame_targets_other_dex, ws_frame_targets_other_user,
    },
};

fn decode_fast_asset_ctxs(
    encoded: &str,
    max_bytes: usize,
) -> Result<ahash::AHashMap<SmolStr, WireFastAssetCtxPatch>, MarketError> {
    let mut decoder = FastAssetCtxDecoder::default();
    let mut out = ahash::AHashMap::new();
    decoder.decode_each(encoded, max_bytes, |coin, patch| {
        out.insert(SmolStr::new(coin), patch);
    })?;
    Ok(out)
}

fn build_venue_ctx(reconnect: ReconnectPolicy) -> VenueContext {
    let runtime = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let ws_pool = Arc::new(WsConnectionPool::new(
        runtime.clone(),
        Arc::clone(&transport),
        reconnect,
    ));
    let (_, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings::default(),
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    VenueContext {
        runtime,
        transport,
        ws_pool,
        venues_config,
        secrets: Arc::new(InMemorySecretStore::new()),
    }
}

fn fast_rate_limit() -> RateLimitConfig {
    RateLimitConfig {
        capacity: 100_000,
        refill_interval: Duration::from_secs(1),
        max_retries: 2,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(20),
    }
}

fn deflate_b64(json: &str) -> String {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(json.as_bytes()).unwrap();
    let compressed = enc.finish().unwrap();
    STANDARD.encode(&compressed)
}

async fn read_incoming_body(mut body: Incoming) -> Bytes {
    let mut buf = BytesMut::new();
    while let Some(frame_res) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
    {
        if let Ok(frame) = frame_res
            && let Ok(data) = frame.into_data()
        {
            buf.extend_from_slice(&data);
        }
    }
    buf.freeze()
}

async fn spawn_http_server<F>(handler: F) -> SocketAddr
where
    F: Fn(serde_json::Value) -> (StatusCode, Option<&'static str>, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let h = Arc::clone(&h);
                            async move {
                                let bytes = read_incoming_body(req.into_body()).await;
                                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                                    .unwrap_or(serde_json::Value::Null);
                                let (status, retry_after, body) = h(parsed);
                                let mut builder = Response::builder().status(status);
                                if let Some(ra) = retry_after {
                                    builder = builder.header(RETRY_AFTER, ra);
                                }
                                Ok::<_, hyper::Error>(builder.body(body).unwrap())
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    addr
}

enum MockWsCmd {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

struct MockWsServer {
    addr: SocketAddr,
    received: Arc<Mutex<Vec<String>>>,
    tx: mpsc::UnboundedSender<MockWsCmd>,
}

async fn spawn_mock_ws_server() -> MockWsServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::unbounded_channel::<MockWsCmd>();
    let rx = Arc::new(tokio::sync::Mutex::new(rx));
    let recv_clone = Arc::clone(&received);
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let recv_inner = Arc::clone(&recv_clone);
            let rx_inner = Arc::clone(&rx);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let recv_inner = Arc::clone(&recv_inner);
                            let rx_inner = Arc::clone(&rx_inner);
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                let ws_rt = tokio::runtime::Handle::try_current().unwrap();
                                ws_rt.spawn(async move {
                                    let mut ws = fut.await.unwrap();
                                    let mut cmd_rx = rx_inner.lock().await;
                                    loop {
                                        tokio::select! {
                                            biased;
                                            cmd = cmd_rx.recv() => {
                                                match cmd {
                                                    Some(MockWsCmd::Text(t)) => {
                                                        if ws.send(Frame::text(t)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Some(MockWsCmd::Binary(b)) => {
                                                        if ws.send(Frame::binary(b)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Some(MockWsCmd::Close) | None => {
                                                        let _ = ws.send(Frame::close(yawc::close::CloseCode::Normal, [])).await;
                                                        break;
                                                    }
                                                }
                                            }
                                            frame = ws.next() => {
                                                match frame {
                                                    Some(f) if f.opcode() == OpCode::Text => {
                                                        let text = String::from_utf8_lossy(f.payload()).into_owned();
                                                        recv_inner.lock().push(text.clone());
                                                        if text.contains(r#""ping""#) {
                                                            let _ = ws.send(Frame::text(r#"{"channel":"pong"}"#)).await;
                                                        }
                                                    }
                                                    Some(f) if f.opcode() == OpCode::Close => break,
                                                    None => break,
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
    MockWsServer { addr, received, tx }
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), stream.recv()).await
            && let StreamEvent::Item(item) = ev
        {
            return item;
        }
    }
    panic!("timed out waiting for stream item");
}

fn mock_catalog_response(req: &serde_json::Value) -> Option<String> {
    let kind = req.get("type")?.as_str()?;
    let dex = req.get("dex").and_then(|v| v.as_str());
    match (kind, dex) {
        ("meta", None) => Some(
            serde_json::json!({
                "universe": [
                    { "name": "BTC", "szDecimals": 5, "isDelisted": false },
                    { "name": "kPEPE", "szDecimals": 0, "isDelisted": false },
                    { "name": "OLD", "szDecimals": 2, "isDelisted": true }
                ]
            })
            .to_string(),
        ),
        ("meta", Some("xyz")) => Some(
            serde_json::json!({
                "universe": [
                    { "name": "xyz:NVDA", "szDecimals": 2, "isDelisted": false },
                    { "name": "TSLA", "szDecimals": 3, "isDelisted": false }
                ]
            })
            .to_string(),
        ),
        ("spotMeta", _) => Some(
            serde_json::json!({
                "tokens": [
                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                    { "name": "PURR", "szDecimals": 0, "index": 1 },
                    { "name": "HYPE", "szDecimals": 2, "index": 150 }
                ],
                "universe": [
                    { "tokens": [1, 0], "name": "PURR/USDC", "index": 0 },
                    { "tokens": [150, 0], "name": "@107", "index": 107 },
                    { "tokens": [150, 0], "name": "@108", "index": 108 },
                    { "tokens": [999, 0], "name": "@999", "index": 999 },
                    { "tokens": [1, 998], "name": "@998", "index": 998 }
                ]
            })
            .to_string(),
        ),
        ("perpDexs", _) => Some(
            serde_json::json!([
                null,
                { "name": "xyz" },
                { "name": "xyz" },
                { "name": "BAD!" },
                { "name": "a" },
                { "name": "toolong" }
            ])
            .to_string(),
        ),
        ("outcomeMeta", _) => Some(
            serde_json::json!({
                "outcomes": [
                    {
                        "outcome": 30011,
                        "name": "Recurring",
                        "description": "class:priceBinary|underlying:BTC|expiry:20261110-0600|targetPrice:74456",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC"
                    },
                    {
                        "outcome": 27037,
                        "name": "template:sportsContestWinner",
                        "description": "competition:NBA|participantA:Pistons|participantB:Wizards|resolutionDeadline:20261117-0000|shortNameA:DET|shortNameB:WAS",
                        "sideSpecs": [
                            { "name": "template:{shortNameA}" },
                            { "name": "template:{shortNameB}" }
                        ],
                        "quoteToken": "USDC",
                        "venue": "out"
                    },
                    {
                        "outcome": 29102,
                        "name": "Team A Wins",
                        "description": "venueNote:group",
                        "sideSpecs": [],
                        "venue": "out"
                    },
                    {
                        "outcome": 29103,
                        "name": "Team B Wins",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "venue": "out"
                    },
                    {
                        "outcome": 29101,
                        "name": "Draw",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "venue": "out"
                    },
                    {
                        "outcome": 40001,
                        "name": "Plain Market",
                        "description": "tag:misc",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": 40002,
                        "name": "Plain Market",
                        "description": "tag:dup",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": 50001,
                        "name": "No Fallback Child",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    }
                ],
                "questions": [
                    {
                        "question": 620,
                        "name": "template:unknownTpl",
                        "description": "competition:UEFA|expiry:20261120-1830",
                        "fallbackOutcome": 29101,
                        "namedOutcomes": [29102, 29103, 99999],
                        "settledNamedOutcomes": [29103]
                    },
                    {
                        "question": 621,
                        "name": "Simple Question",
                        "description": "resolutionDeadline:20261201-1200",
                        "fallbackOutcome": null,
                        "namedOutcomes": [50001],
                        "settledNamedOutcomes": []
                    }
                ]
            })
            .to_string(),
        ),
        ("outcomeTemplates", _) => Some(
            serde_json::json!([
                {
                    "id": "sportsContestWinner",
                    "role": { "standaloneOutcome": { "sideNames": ["{shortNameA}", "{shortNameB}"] } },
                    "name": "{participantA} vs {participantB}",
                    "description": "Resolves to winning participant.",
                    "keywords": [["participantA", "string"], ["participantB", "string"]]
                },
                {
                    "id": "priceTouch",
                    "role": { "standaloneOutcome": { "sideNames": ["Yes", "No"] } },
                    "name": "{perp} touches {target} by {time}",
                    "description": "Resolves to Yes if mark price touches target.",
                    "keywords": [["perp", "string"], ["target", "string"], ["time", "dateTime"]]
                }
            ])
            .to_string(),
        ),
        _ => None,
    }
}

#[test]
fn config_and_route_capabilities() {
    let ep = HyperliquidEndpoints::default();
    assert_eq!(ep.info_url.as_str(), DEFAULT_HTTP_URL);
    assert_eq!(ep.ws_url.as_str(), DEFAULT_WS_URL);
    assert_eq!(ep.heartbeat_interval, Duration::from_secs(20));

    let rl = RateLimitConfig::default();
    assert_eq!(rl.capacity, 1_000);
    assert_eq!(rl.refill_interval, Duration::from_secs(60));
    assert_eq!(rl.max_retries, 3);
    assert_eq!(rl.base_retry_delay, Duration::from_millis(250));
    assert_eq!(rl.max_retry_delay, Duration::from_secs(30));

    let adapter = HyperliquidAdapter::default();
    assert_eq!(adapter.venue_id(), VenueId::Hyperliquid);
    assert!(adapter.market_feed().is_some());
    assert!(adapter.perp_stats().is_none());
    assert!(adapter.prediction_feed().is_some());
    assert!(adapter.hyperliquid_wallet().is_some());

    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let core_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_dex = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let outcome_core = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_venue = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out");
    let bad_venue = VenueRoute::new_static(VenueId::Binance, "spot");
    let bad_scope = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/INVALID");

    assert!(HL_PERP_CAPS.contains(CapabilityId::PerpSnapshots));
    assert!(HL_PERP_CAPS.contains(CapabilityId::PredictionEvents));
    assert!(HL_PERP_CAPS.contains(CapabilityId::PredictionOrderBook));
    assert!(HL_PERP_CAPS.contains(CapabilityId::PredictionTrades));
    assert!(HL_PERP_DEX_CAPS.contains(CapabilityId::PerpSnapshots));
    assert!(!HL_SPOT_CAPS.contains(CapabilityId::PerpSnapshots));
    assert!(!HL_OUTCOME_CAPS.contains(CapabilityId::PerpSnapshots));
    assert!(HL_OUTCOME_CAPS.contains(CapabilityId::PredictionEvents));
    assert!(HL_OUTCOME_CAPS.contains(CapabilityId::PredictionOrderBook));
    assert!(HL_OUTCOME_CAPS.contains(CapabilityId::PredictionTrades));

    assert_eq!(adapter.supported_timeframes(&core_perp).unwrap().len(), 14);
    assert_eq!(
        adapter.supported_adjustments(&core_spot).unwrap(),
        vec![Adjustment::None]
    );
    assert_eq!(
        adapter.order_book_depth(&perp_dex).unwrap(),
        HYPERLIQUID_MAX_ORDER_BOOK_DEPTH
    );
    assert!(adapter.supported_timeframes(&outcome_core).is_ok());
    assert!(adapter.supported_timeframes(&outcome_venue).is_ok());
    assert!(adapter.supported_timeframes(&bad_venue).is_err());
    assert!(adapter.supported_adjustments(&bad_scope).is_err());
    assert!(adapter.order_book_depth(&bad_scope).is_err());

    assert!(is_valid_perp_dex_name("xy"));
    assert!(is_valid_perp_dex_name("abcd"));
    assert!(!is_valid_perp_dex_name("a"));
    assert!(!is_valid_perp_dex_name("abcde"));
    assert!(!is_valid_perp_dex_name("AB"));
    assert!(is_valid_outcome_venue_name("out_1-a"));
    assert!(!is_valid_outcome_venue_name(""));
    assert!(!is_valid_outcome_venue_name("bad/name"));
    assert!(parse_route(&bad_venue).is_err());
    assert!(parse_route(&bad_scope).is_err());

    for tf in [
        TimeFrame::Minute1,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute15,
        TimeFrame::Minute30,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour4,
        TimeFrame::Hour8,
        TimeFrame::Hour12,
        TimeFrame::Day1,
        TimeFrame::Day3,
        TimeFrame::Week1,
        TimeFrame::Month1,
    ] {
        assert!(timeframe_to_hl(tf).is_ok());
        assert!(timeframe_step_ms(tf) > 0);
    }
    assert!(timeframe_to_hl(TimeFrame::Second1).is_err());
}

#[test]
fn cold_catalog_index_resolution_and_outcome_helpers() {
    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let core_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_dex = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let outcome_core = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_venue = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out");
    let bad_venue = VenueRoute::new_static(VenueId::Binance, "spot");

    let empty_index = CatalogIndex::default();
    assert!(
        empty_index
            .resolve_listing_for_coin("#300110", std::slice::from_ref(&core_perp))
            .is_none()
    );
    assert!(
        empty_index
            .resolve_listing_for_coin("@107", std::slice::from_ref(&core_spot))
            .is_none()
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("kPEPE", std::slice::from_ref(&core_perp)),
        Some(ListingKey::new(core_perp.clone(), "kPEPE/USDC:USDC"))
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("xyz:NVDA", std::slice::from_ref(&perp_dex)),
        Some(ListingKey::new(perp_dex.clone(), "NVDA/USDC:USDC"))
    );
    assert_eq!(
        empty_index.resolve_listing_for_coin("PURR/USDC", std::slice::from_ref(&core_spot)),
        Some(ListingKey::new(core_spot.clone(), "PURR/USDC"))
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(core_perp.clone(), "kPEPE/USDC:USDC"))
            .unwrap()
            .as_str(),
        "kPEPE"
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(perp_dex, "NVDA/USDC:USDC"))
            .unwrap()
            .as_str(),
        "xyz:NVDA"
    );
    assert_eq!(
        empty_index
            .resolve_wire_coin(&ListingKey::new(core_spot.clone(), "PURR/USDC"))
            .unwrap()
            .as_str(),
        "PURR/USDC"
    );
    for bad_cold_key in [
        ListingKey::new(core_perp.clone(), "BTC"),
        ListingKey::new(core_perp.clone(), "BTC/USDT:USDT"),
        ListingKey::new(core_perp.clone(), "/USDC:USDC"),
        ListingKey::new(core_perp, "BTC /USDC:USDC"),
        ListingKey::new(core_spot.clone(), "HYPE/USDC#108"),
        ListingKey::new(core_spot.clone(), "PURR"),
        ListingKey::new(core_spot, "PURR/"),
        ListingKey::new(outcome_core, "BTC > 74456 (Yes)"),
        ListingKey::new(outcome_venue, "Team A Wins (Yes)"),
        ListingKey::new(bad_venue, "BTC/USDT"),
    ] {
        assert!(matches!(
            empty_index.resolve_wire_coin(&bad_cold_key),
            Err(MarketError::ListingNotFound(_))
        ));
    }

    assert_eq!(
        normalize_perp_coin("xyz:NVDA", Some("xyz")),
        (SmolStr::new_static("NVDA"), SmolStr::new_static("xyz:NVDA"))
    );
    assert_eq!(
        normalize_perp_coin("TSLA", Some("xyz")),
        (SmolStr::new_static("TSLA"), SmolStr::new_static("xyz:TSLA"))
    );
    assert_eq!(
        normalize_perp_coin("BTC", None),
        (SmolStr::new_static("BTC"), SmolStr::new_static("BTC"))
    );

    let kv = parse_kv_description("a:1|bad|empty:|b:hello");
    assert_eq!(kv.get("a"), Some(&"1"));
    assert_eq!(kv.get("b"), Some(&"hello"));
    assert_eq!(
        substitute_template("{a}-{missing}-{unclosed", &kv).as_str(),
        "1-{missing}-{unclosed"
    );
    let mut tpls = ahash::AHashMap::new();
    tpls.insert(
        SmolStr::new_static("priceTouch"),
        SmolStr::new_static("{perp} touches {target} by {time}"),
    );
    let kv_touch =
        parse_kv_description("perp:HYPE|target:80|time:20270101-0000|priceDescription:HYPE mark");
    assert_eq!(
        resolve_outcome_title("template:priceTouch", &kv_touch, &tpls).as_str(),
        "HYPE touches 80 by 20270101-0000"
    );
    assert_eq!(
        resolve_outcome_title("template:nope", &kv, &tpls).as_str(),
        "nope"
    );
    let kv_rec_only = parse_kv_description("underlying:ETH");
    assert_eq!(
        resolve_outcome_title("Recurring", &kv_rec_only, &tpls).as_str(),
        "ETH"
    );
    assert_eq!(resolve_side_label("template:{b}", &kv).as_str(), "hello");
    assert_eq!(resolve_side_label("Yes", &kv).as_str(), "Yes");

    let empty_kv = parse_kv_description("");
    assert_eq!(
        derive_outcome_category(&empty_kv, Some("ven")).key.as_str(),
        "ven"
    );
    assert_eq!(
        derive_outcome_category(&empty_kv, None).key.as_str(),
        "other"
    );
    let kv_sport = parse_kv_description("sport:Basketball");
    assert_eq!(
        derive_outcome_category(&kv_sport, Some("out")).key.as_str(),
        "sports"
    );
    let kv_bucket = parse_kv_description("class:priceBucket|underlying:BTC");
    assert_eq!(
        derive_outcome_category(&kv_bucket, None).key.as_str(),
        "crypto"
    );

    for (key, ts) in [
        ("expiry", "20261110-0600"),
        ("resolutionDeadline", "20261117-0000"),
        ("time", "20270101-0000"),
        ("decisionDeadline", "20270317-1900"),
        ("dateTime", "20270201-1200"),
        ("listingDeadline", "20270601-0000"),
        ("deadline", "20270701-1800"),
    ] {
        let desc = format!("{key}:{ts}");
        let parsed_kv = parse_kv_description(&desc);
        assert_eq!(extract_end_time(&parsed_kv), parse_compact_utc(ts));
    }

    assert_eq!(parse_compact_utc("19700101-0000"), Some(UnixMillis::ZERO));
    assert!(parse_compact_utc("20261110-0600").is_some());
    assert!(parse_compact_utc("20260201-0000").is_some());
    for bad_ts in [
        "short",
        "abcd0101-0000",
        "2026aa01-0000",
        "202601aa-0000",
        "20260101-aa00",
        "20260101-00aa",
        "20261301-0000",
        "20260132-0000",
        "20260101-2400",
        "20260101-0060",
    ] {
        assert!(parse_compact_utc(bad_ts).is_none());
    }
}

#[test]
fn wire_dto_parsing_and_malformed_payload_defense() {
    assert_eq!(
        serde_json::from_str::<WireDecimal>(r#""12.34""#).unwrap().0,
        Decimal::new(1234, 2)
    );
    assert!(serde_json::from_str::<WireDecimal>(r#""not-a-dec""#).is_err());
    assert!(serde_json::from_str::<WireDecimal>("123").is_err());
    assert_eq!(
        serde_json::from_str::<WireTradeSide>(r#""B""#)
            .unwrap()
            .into_trade_side(),
        TradeSide::Buy
    );
    assert_eq!(
        serde_json::from_str::<WireTradeSide>(r#""A""#)
            .unwrap()
            .into_trade_side(),
        TradeSide::Sell
    );
    assert!(serde_json::from_str::<WireTradeSide>(r#""X""#).is_err());

    let dirs = [
        ("Open Long", HyperliquidFillDirection::OpenLong),
        ("Close Long", HyperliquidFillDirection::CloseLong),
        ("Open Short", HyperliquidFillDirection::OpenShort),
        ("Close Short", HyperliquidFillDirection::CloseShort),
        ("Long > Short", HyperliquidFillDirection::LongToShort),
        ("Short > Long", HyperliquidFillDirection::ShortToLong),
        (
            "Liquidated Cross Long",
            HyperliquidFillDirection::LiquidatedCrossLong,
        ),
        (
            "Liquidated Cross Short",
            HyperliquidFillDirection::LiquidatedCrossShort,
        ),
        (
            "Liquidated Isolated Long",
            HyperliquidFillDirection::LiquidatedIsolatedLong,
        ),
        (
            "Liquidated Isolated Short",
            HyperliquidFillDirection::LiquidatedIsolatedShort,
        ),
        (
            "Partial Borrow Liquidation",
            HyperliquidFillDirection::PartialBorrowLiquidation,
        ),
        (
            "Backstop Borrow Liquidation",
            HyperliquidFillDirection::BackstopBorrowLiquidation,
        ),
        (
            "Auto-Deleveraging",
            HyperliquidFillDirection::AutoDeleveraging,
        ),
        ("Settlement", HyperliquidFillDirection::Settlement),
        ("Net Child Vaults", HyperliquidFillDirection::NetChildVaults),
        ("Buy", HyperliquidFillDirection::Buy),
        ("Sell", HyperliquidFillDirection::Sell),
        (
            "Spot Dust Conversion",
            HyperliquidFillDirection::SpotDustConversion,
        ),
    ];
    for (raw, expected) in dirs {
        assert_eq!(parse_fill_direction(raw), Some(expected));
    }
    assert_eq!(parse_fill_direction("Unknown"), None);

    assert_eq!(
        map_transport_error(TransportError::Cancelled),
        MarketError::Cancelled
    );
    assert_eq!(
        map_transport_error(TransportError::Request {
            reason: SmolStr::new_static("to"),
            is_connect: false,
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));

    assert!(decode_ws_channel::<u64>("not-json", &["x"]).is_none());
    assert!(decode_ws_channel::<u64>(r#"{"channel":"pong"}"#, &["x"]).is_none());
    assert!(decode_ws_channel::<u64>(r#"{"channel":"x","data":"bad"}"#, &["x"]).is_none());
    assert_eq!(
        decode_ws_channel::<u64>(r#"{"channel":"x","data":7}"#, &["x"]),
        Some(7)
    );

    assert!(decode_fast_asset_ctxs("!!!not-base64!!!", 1024).is_err());
    assert!(decode_fast_asset_ctxs(&STANDARD.encode(b"not-deflate"), 1024).is_err());
    let oversized = deflate_b64(&"a".repeat(2048));
    assert!(decode_fast_asset_ctxs(&oversized, 64).is_err());
    let bad_json = deflate_b64("not-json");
    assert!(decode_fast_asset_ctxs(&bad_json, 1024).is_err());
}

#[tokio::test]
async fn probe_target_resolves_valid_and_rejects_invalid_ws_url() {
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::default();
    let target = adapter.probe_target(&ctx).unwrap();
    assert_eq!(
        target,
        VenueProbeTarget {
            route_key: RouteKey::new_static("venue:hyperliquid"),
            url: Url::parse(DEFAULT_WS_URL).unwrap(),
            label: SmolStr::new_static("Hyperliquid"),
            short_label: SmolStr::new_static("HL"),
        }
    );

    let custom_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(DEFAULT_HTTP_URL),
            ws_url: SmolStr::new_static("ws://127.0.0.1:9001/ws"),
            heartbeat_interval: Duration::from_secs(15),
        },
        fast_rate_limit(),
    );
    let custom_target = custom_adapter.probe_target(&ctx).unwrap();
    assert_eq!(custom_target.url.as_str(), "ws://127.0.0.1:9001/ws");

    let bad_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(DEFAULT_HTTP_URL),
            ws_url: SmolStr::new_static("://not-a-valid-url"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    assert!(bad_adapter.probe_target(&ctx).is_none());
}

#[tokio::test]
async fn rate_limiter_refill_cancel_and_http_retries() {
    let limiter = RateLimiter::new(RateLimitConfig {
        capacity: 4,
        refill_interval: Duration::from_millis(40),
        max_retries: 2,
        base_retry_delay: Duration::from_millis(10),
        max_retry_delay: Duration::from_millis(50),
    });
    assert_eq!(
        limiter.retry_delay(0, Some("10")),
        Duration::from_millis(50)
    );
    assert!(limiter.retry_delay(0, Some("invalid")) >= Duration::from_millis(10));
    assert!(limiter.retry_delay(1, None) >= Duration::from_millis(20));

    let cancel = CancellationToken::new();
    limiter.acquire(4, &cancel).await.unwrap();
    limiter.acquire(2, &cancel).await.unwrap();

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        limiter.acquire(2, &pre_cancelled).await,
        Err(MarketError::Cancelled)
    );

    let slow_limiter = RateLimiter::new(RateLimitConfig {
        capacity: 2,
        refill_interval: Duration::from_secs(60),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(10),
        max_retry_delay: Duration::from_millis(50),
    });
    let mid_cancel = CancellationToken::new();
    slow_limiter.acquire(2, &mid_cancel).await.unwrap();
    let trigger = mid_cancel.clone();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        trigger.cancel();
    });
    assert_eq!(
        slow_limiter.acquire(2, &mid_cancel).await,
        Err(MarketError::Cancelled)
    );

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let bad_url_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static(":::bad-url"),
            ..HyperliquidEndpoints::default()
        },
        fast_rate_limit(),
    );
    assert!(matches!(
        bad_url_adapter
            .load_catalog(&ctx, &CancellationToken::new())
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));

    let attempts = Arc::new(AtomicU32::new(0));
    let attempts_srv = Arc::clone(&attempts);
    let addr = spawn_http_server(move |req| {
        let n = attempts_srv.fetch_add(1, Ordering::SeqCst) + 1;
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "spotMeta" => {
                if n == 1 {
                    (StatusCode::TOO_MANY_REQUESTS, Some("0"), String::new())
                } else {
                    (
                        StatusCode::OK,
                        None,
                        serde_json::json!({ "tokens": [], "universe": [] }).to_string(),
                    )
                }
            }
            "meta" => {
                if req.get("dex").and_then(|v| v.as_str()) == Some("xyz") {
                    (StatusCode::OK, None, "not-json".to_owned())
                } else if req.get("dex").and_then(|v| v.as_str()) == Some("flx") {
                    (StatusCode::INTERNAL_SERVER_ERROR, None, String::new())
                } else {
                    (StatusCode::TOO_MANY_REQUESTS, None, String::new())
                }
            }
            "perpDexs" => (StatusCode::INTERNAL_SERVER_ERROR, None, String::new()),
            "l2Book" => (StatusCode::BAD_REQUEST, None, String::new()),
            "recentTrades" => (StatusCode::OK, None, "not-json".to_owned()),
            "outcomeTemplates" => (StatusCode::OK, None, r#"{"templates":[]}"#.to_owned()),
            _ => (StatusCode::OK, None, "[]".to_owned()),
        }
    })
    .await;

    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 1000,
            refill_interval: Duration::from_secs(1),
            max_retries: 1,
            base_retry_delay: Duration::from_millis(5),
            max_retry_delay: Duration::from_millis(20),
        },
    );

    assert_eq!(
        adapter
            .load_catalog(&ctx, &pre_cancelled)
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let pairs = adapter.spot_pairs(&ctx, spot_route.clone()).await.unwrap();
    assert!(pairs.is_empty());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    let cancel_retry = CancellationToken::new();
    let slow_retry_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 1000,
            refill_interval: Duration::from_secs(1),
            max_retries: 3,
            base_retry_delay: Duration::from_secs(10),
            max_retry_delay: Duration::from_secs(10),
        },
    );
    let c2 = cancel_retry.clone();
    rt.spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    assert_eq!(
        slow_retry_adapter
            .client()
            .post_info::<_, serde_json::Value>(
                &ctx,
                &InfoTypeReq { kind: "meta" },
                2,
                &cancel_retry,
            )
            .await
            .unwrap_err(),
        MarketError::Cancelled
    );

    assert_eq!(
        adapter
            .client()
            .post_info::<_, serde_json::Value>(
                &ctx,
                &InfoTypeReq { kind: "meta" },
                2,
                &CancellationToken::new(),
            )
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );

    let err_500 = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "perpDexs" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    match err_500 {
        MarketError::Network { reason, retryable } => {
            assert!(retryable);
            assert_eq!(reason.as_str(), "hyperliquid perpDexs http 500");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let err_dex_500 = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoDexReq {
                kind: "meta",
                dex: Some("flx"),
            },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    match err_dex_500 {
        MarketError::Network { reason, retryable } => {
            assert!(retryable);
            assert_eq!(reason.as_str(), "hyperliquid meta(flx) http 500");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let err_400 = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "l2Book" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    match err_400 {
        MarketError::Protocol { reason } => {
            assert_eq!(reason.as_str(), "hyperliquid l2Book http 400");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let err_json = adapter
        .client()
        .post_info::<_, Vec<serde_json::Value>>(
            &ctx,
            &InfoTypeReq {
                kind: "recentTrades",
            },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    match err_json {
        MarketError::Protocol { reason } => {
            assert!(
                reason.starts_with("hyperliquid recentTrades decode: "),
                "unexpected decode error: {reason}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let err_dex_json = adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoDexReq {
                kind: "meta",
                dex: Some("xyz"),
            },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    match err_dex_json {
        MarketError::Protocol { reason } => {
            assert!(
                reason.starts_with("hyperliquid meta(xyz) decode: "),
                "unexpected dex decode error: {reason}"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let err_legacy_templates = adapter
        .client()
        .post_info::<_, WireOutcomeTemplates>(
            &ctx,
            &InfoTypeReq {
                kind: "outcomeTemplates",
            },
            2,
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
    match err_legacy_templates {
        MarketError::Protocol { reason } => {
            assert!(
                reason.starts_with("hyperliquid outcomeTemplates decode: "),
                "unexpected outcomeTemplates decode error: {reason}"
            );
            assert!(reason.contains("invalid type: map, expected a sequence"));
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let raw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let raw_addr = raw_listener.local_addr().unwrap();
    rt.spawn(async move {
        if let Ok((mut stream, _)) = raw_listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n")
                .await;
        }
    });
    let big_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{raw_addr}/info")),
            ..HyperliquidEndpoints::default()
        },
        fast_rate_limit(),
    );
    let err_too_large = big_adapter
        .client()
        .post_info::<_, serde_json::Value>(
            &ctx,
            &InfoTypeReq { kind: "allMids" },
            2,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err_too_large, MarketError::Network { .. }));

    let dead_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new_static("http://127.0.0.1:1/info"),
            ws_url: SmolStr::new_static("ws://:::bad"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    assert!(matches!(
        dead_adapter
            .load_catalog(&ctx, &CancellationToken::new())
            .await
            .unwrap_err(),
        MarketError::Network { .. }
    ));
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    assert!(
        dead_adapter
            .subscribe_fast_contexts(&ctx, vec![perp_route])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn catalog_stage_and_endpoint_error_propagation() {
    let fail_stage = Arc::new(Mutex::new(SmolStr::new_static("")));
    let fail_srv = Arc::clone(&fail_stage);
    let addr = spawn_http_server(move |req| {
        let target = fail_srv.lock().clone();
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let has_dex = req.get("dex").and_then(|v| v.as_str()).is_some();
        let stage_key = if kind == "meta" && has_dex {
            "meta_dex"
        } else {
            kind
        };
        if target.as_str() == stage_key || target.as_str() == "ALL" {
            return (StatusCode::INTERNAL_SERVER_ERROR, None, String::new());
        }
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://:::bad"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    for stage in [
        "spotMeta",
        "perpDexs",
        "outcomeMeta",
        "outcomeTemplates",
        "meta_dex",
    ] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        assert!(
            adapter
                .load_catalog(&ctx, &CancellationToken::new())
                .await
                .is_err()
        );
    }

    *fail_stage.lock() = SmolStr::new_static("");
    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let perp_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == perp_route)
        .expect("core perp listing");
    assert_eq!(perp_listing.settle(), Some("USDC"));
    assert_eq!(perp_listing.description, None);
    assert_eq!(
        perp_listing.unified_symbol(),
        format!("{}/USDC:USDC", perp_listing.base())
    );
    let spot_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == spot_route)
        .expect("core spot listing");
    assert_eq!(spot_listing.settle(), None);
    assert_eq!(spot_listing.description, None);
    assert_eq!(
        spot_listing.unified_symbol(),
        format!("{}/{}", spot_listing.base(), spot_listing.quote())
    );
    let dex_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == dex_route)
        .expect("dex perp listing");
    assert_eq!(dex_listing.settle(), Some("USDC"));
    assert_eq!(
        dex_listing.unified_symbol(),
        format!("{}/USDC:USDC", dex_listing.base())
    );
    let out_listing = loaded
        .listings
        .iter()
        .find(|l| l.key.route == out_route)
        .expect("outcome listing");
    assert_eq!(out_listing.settle(), None);
    assert_eq!(out_listing.unified_symbol(), out_listing.key.symbol);

    let bad_route = VenueRoute::new_static(VenueId::Binance, "spot");
    let btc = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");
    let unknown = ListingKey::new(perp_route.clone(), "UNKNOWN");
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();

    let bad_event = PredictionEventRef {
        route: bad_route.clone(),
        event_id: SmolStr::new_static("o:30011"),
    };
    let ok_event = PredictionEventRef {
        route: out_route.clone(),
        event_id: SmolStr::new_static("o:30011"),
    };
    let ok_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ok_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let bad_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ok_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("bad"),
    };

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Second1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(&ctx, btc.clone(), TimeFrame::Second1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(&ctx, unknown.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(adapter.order_book(&ctx, unknown.clone(), 5).await.is_err());
    assert!(
        adapter
            .subscribe_order_book(&ctx, unknown.clone(), 5)
            .await
            .is_err()
    );
    assert!(adapter.trades(&ctx, unknown.clone(), 5).await.is_err());
    assert!(
        adapter
            .subscribe_trades(&ctx, unknown.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_ticker(&ctx, unknown.clone())
            .await
            .is_err()
    );
    assert!(adapter.all_tickers(&ctx, bad_route.clone()).await.is_err());
    assert!(
        adapter
            .ticker(&ctx, ListingKey::new(bad_route.clone(), "BTC"))
            .await
            .is_err()
    );

    assert!(
        adapter
            .prediction_event(&ctx, bad_event.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_series(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                PredictionRange::Day1
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, bad_event.clone(), vec![ok_leg.clone()])
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, ok_event.clone(), vec![bad_leg.clone()])
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone()
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone()
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_order_book(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_order_book(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone(),
            )
            .await
            .is_err()
    );
    let bad_route_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: bad_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    assert!(
        adapter
            .prediction_trades(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone(),
                10,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_trades(
                &ctx,
                ok_event.clone(),
                vec![bad_route_leg.clone()],
                bad_route_leg.clone(),
                10,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_trades(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone(),
                10,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_trades(
                &ctx,
                bad_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_trades(
                &ctx,
                ok_event.clone(),
                vec![bad_route_leg.clone()],
                bad_route_leg,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_trades(
                &ctx,
                ok_event.clone(),
                vec![bad_leg.clone()],
                bad_leg.clone(),
            )
            .await
            .is_err()
    );

    assert!(
        adapter
            .spot_state(&ctx, bad_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .perpetual_state(&ctx, bad_route.clone(), user)
            .await
            .is_err()
    );
    assert!(adapter.spot_pairs(&ctx, bad_route.clone()).await.is_err());
    assert!(
        adapter
            .open_orders(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills(&ctx, vec![bad_route.clone()], user, false)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![bad_route.clone()],
                user,
                UnixMillis::ZERO,
                UnixMillis::ZERO,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_ledger(&ctx, vec![bad_route.clone()], user, UnixMillis::ZERO, None)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_user_fills(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_user_ledger(&ctx, vec![bad_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_fast_contexts(&ctx, vec![bad_route.clone()])
            .await
            .is_err()
    );

    let cold_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://:::bad"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    for stage in ["outcomeMeta", "outcomeTemplates", "spotMetaAndAssetCtxs"] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        cold_adapter.disconnect();
        assert!(
            cold_adapter
                .prediction_events(
                    &ctx,
                    PredictionEventsQuery {
                        venue: VenueId::Hyperliquid,
                        category: None,
                        search: None,
                        sort: PredictionEventsSort::Volume24h,
                        cursor: None,
                        page_size: 5,
                    },
                )
                .await
                .is_err()
        );
    }
    for stage in ["outcomeMeta", "outcomeTemplates", "spotMetaAndAssetCtxs"] {
        *fail_stage.lock() = SmolStr::new_static(stage);
        cold_adapter.disconnect();
        assert!(
            cold_adapter
                .prediction_event(&ctx, ok_event.clone())
                .await
                .is_err()
        );
    }

    *fail_stage.lock() = SmolStr::new_static("ALL");
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(adapter.order_book(&ctx, btc.clone(), 5).await.is_err());
    assert!(adapter.trades(&ctx, btc.clone(), 5).await.is_err());
    assert!(adapter.all_tickers(&ctx, perp_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, dex_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, spot_route.clone()).await.is_err());
    assert!(adapter.all_tickers(&ctx, out_route.clone()).await.is_err());
    assert!(
        adapter
            .all_perp_snapshots(&ctx, perp_route.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .all_perp_snapshots(&ctx, dex_route.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_series(
                &ctx,
                ok_event.clone(),
                vec![ok_leg.clone()],
                PredictionRange::Day1
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_order_book(&ctx, ok_event.clone(), vec![ok_leg.clone()], ok_leg.clone())
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_trades(
                &ctx,
                ok_event.clone(),
                vec![ok_leg.clone()],
                ok_leg.clone(),
                10
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .spot_state(&ctx, spot_route.clone(), user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .perpetual_state(&ctx, perp_route.clone(), user)
            .await
            .is_err()
    );
    assert!(adapter.spot_pairs(&ctx, spot_route.clone()).await.is_err());
    assert!(
        adapter
            .open_orders(&ctx, vec![perp_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![perp_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills(&ctx, vec![perp_route.clone()], user, false)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::ZERO,
                UnixMillis::new(1000).unwrap(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_ledger(&ctx, vec![perp_route.clone()], user, UnixMillis::ZERO, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn catalog_market_feed_and_prediction_rest_end_to_end() {
    let addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match kind {
            "candleSnapshot" => {
                let coin = req["req"]["coin"].as_str().unwrap_or("");
                if coin == "#300110" {
                    serde_json::json!([
                        { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": "#300110", "i": "1m", "o": "0.60", "h": "0.65", "l": "0.59", "c": "0.62", "v": "100" },
                        { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "#300110", "i": "1m", "o": "0.55", "h": "0.60", "l": "0.54", "c": "0.60", "v": "50" }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        { "t": 1_700_000_120_000i64, "T": 1_700_000_179_999i64, "s": coin, "i": "1m", "o": "102", "h": "103", "l": "101", "c": "102.5", "v": "3" },
                        { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": coin, "i": "1m", "o": "100", "h": "101", "l": "99", "c": "100.5", "v": "1" },
                        { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": coin, "i": "1m", "o": "100.5", "h": "102", "l": "100", "c": "102", "v": "2" }
                    ])
                    .to_string()
                }
            }
            "l2Book" => {
                let coin = req["coin"].as_str().unwrap_or("");
                serde_json::json!({
                    "coin": coin,
                    "time": 1_700_000_500_000i64,
                    "levels": [
                        [
                            { "px": "99.5", "sz": "10.0", "n": 2 },
                            { "px": "99.0", "sz": "20.0", "n": 3 }
                        ],
                        [
                            { "px": "100.5", "sz": "5.0", "n": 1 },
                            { "px": "101.0", "sz": "8.0", "n": 4 }
                        ]
                    ]
                })
                .to_string()
            }
            "recentTrades" => {
                let coin = req["coin"].as_str().unwrap_or("");
                serde_json::json!([
                    { "coin": coin, "side": "B", "px": "100.2", "sz": "1.5", "time": 1_700_000_600_000i64, "tid": 101 },
                    { "coin": coin, "side": "A", "px": "100.1", "sz": "2.0", "time": 1_700_000_601_000i64, "tid": 102 }
                ])
                .to_string()
            }
            "metaAndAssetCtxs" if dex == Some("xyz") => serde_json::json!([
                {
                    "universe": [
                        { "name": "xyz:NVDA", "szDecimals": 2 },
                        { "name": "TSLA", "szDecimals": 3 }
                    ]
                },
                [
                    { "prevDayPx": "140.0", "markPx": "145.0", "midPx": "145.1", "oraclePx": "144.9", "dayBaseVlm": "500", "dayNtlVlm": "72500" },
                    { "prevDayPx": "250.0", "markPx": "255.0", "dayBaseVlm": "100", "dayNtlVlm": "25500" }
                ]
            ])
            .to_string(),
            "metaAndAssetCtxs" => serde_json::json!([
                {
                    "universe": [
                        { "name": "BTC", "szDecimals": 5 }
                    ]
                },
                [
                    { "prevDayPx": "65000.0", "markPx": "68000.5", "midPx": "68001.0", "oraclePx": "68000.0", "dayBaseVlm": "1200", "dayNtlVlm": "81600000" }
                ]
            ])
            .to_string(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                {
                    "tokens": [
                        { "name": "USDC", "szDecimals": 8, "index": 0 },
                        { "name": "PURR", "szDecimals": 0, "index": 1 },
                        { "name": "HYPE", "szDecimals": 2, "index": 150 }
                    ],
                    "universe": [
                        { "tokens": [1, 0], "name": "PURR/USDC", "index": 0 },
                        { "tokens": [150, 0], "name": "@107", "index": 107 },
                        { "tokens": [150, 0], "name": "@108", "index": 108 },
                        { "tokens": [999, 0], "name": "@999", "index": 999 }
                    ]
                },
                [
                    { "prevDayPx": "0.1", "markPx": "0.2" },
                    { "coin": "PURR/USDC", "prevDayPx": "0.10", "markPx": "0.12", "midPx": "0.121", "dayBaseVlm": "1000", "dayNtlVlm": "120" },
                    { "coin": "@107", "prevDayPx": "20.0", "markPx": "22.0", "dayBaseVlm": "500", "dayNtlVlm": "11000" },
                    { "coin": "@108", "prevDayPx": "20.0", "markPx": "22.1", "dayBaseVlm": "100", "dayNtlVlm": "2210" },
                    { "coin": "@999", "prevDayPx": "1.0", "markPx": "1.1" },
                    { "coin": "#300110", "prevDayPx": "0.50", "markPx": "0.61", "midPx": "0.62", "dayBaseVlm": "100", "dayNtlVlm": "6200" },
                    { "coin": "#300111", "prevDayPx": "0.50", "markPx": "0.39", "dayBaseVlm": "100", "dayNtlVlm": "3800" },
                    { "coin": "#291020", "prevDayPx": "0.40", "markPx": "0.45", "dayNtlVlm": "1500" }
                ]
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loaded.scopes.len(), 5);
    let perp_scope = loaded
        .scopes
        .iter()
        .find(|s| s.route.scope.as_str() == HYPERLIQUID_CORE_PERP)
        .unwrap();
    assert!(
        perp_scope
            .capabilities
            .contains(CapabilityId::PerpSnapshots)
    );
    assert!(
        perp_scope
            .capabilities
            .contains(CapabilityId::PredictionOrderBook)
    );
    assert!(
        perp_scope
            .capabilities
            .contains(CapabilityId::PredictionTrades)
    );
    let dex_scope = loaded
        .scopes
        .iter()
        .find(|s| s.route.scope.as_str() == "perp-dex/xyz")
        .unwrap();
    assert!(dex_scope.capabilities.contains(CapabilityId::PerpSnapshots));
    let spot_scope = loaded
        .scopes
        .iter()
        .find(|s| s.route.scope.as_str() == HYPERLIQUID_CORE_SPOT)
        .unwrap();
    assert!(
        !spot_scope
            .capabilities
            .contains(CapabilityId::PerpSnapshots)
    );
    let outcome_scope = loaded
        .scopes
        .iter()
        .find(|s| s.route.scope.as_str() == HYPERLIQUID_OUTCOME_CORE)
        .unwrap();
    assert!(
        !outcome_scope
            .capabilities
            .contains(CapabilityId::PerpSnapshots)
    );
    assert!(
        outcome_scope
            .capabilities
            .contains(CapabilityId::PredictionOrderBook)
    );
    assert!(
        outcome_scope
            .capabilities
            .contains(CapabilityId::PredictionTrades)
    );
    let outcome_venue_scope = loaded
        .scopes
        .iter()
        .find(|s| s.route.scope.as_str() == "outcome-venue/out")
        .unwrap();
    assert!(
        !outcome_venue_scope
            .capabilities
            .contains(CapabilityId::PerpSnapshots)
    );
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_SPOT
            && l.key.symbol.as_str() == "HYPE/USDC"
            && l.kind() == InstrumentKind::Spot
            && l.description.is_none()
            && l.unified_symbol() == "HYPE/USDC"
            && l.price_decimals() == 6
            && l.qty_decimals() == 2
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_SPOT
            && l.key.symbol.as_str() == "HYPE/USDC#108"
            && l.unified_symbol() == "HYPE/USDC#108"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "BTC/USDC:USDC"
            && l.native_symbol.as_str() == "BTC"
            && l.price_decimals() == 1
            && l.qty_decimals() == 5
            && l.status == ListingStatus::Trading
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "kPEPE/USDC:USDC"
            && l.native_symbol.as_str() == "kPEPE"
            && l.base() == "kPEPE"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_CORE_PERP
            && l.key.symbol.as_str() == "OLD/USDC:USDC"
            && l.status == ListingStatus::Expired
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == "perp-dex/xyz"
            && l.key.symbol.as_str() == "NVDA/USDC:USDC"
            && l.native_symbol.as_str() == "xyz:NVDA"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == "outcome-venue/out"
            && l.key.symbol.as_str() == "Pistons vs Wizards (DET)"
            && l.base() == "DET"
            && l.native_symbol.as_str() == "#270370"
            && l.kind() == InstrumentKind::Outcome
            && l.quantity_kind == QuantityKind::OutcomeShares
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_OUTCOME_CORE
            && l.key.symbol.as_str() == "BTC > 74456 (Yes)"
            && l.native_symbol.as_str() == "#300110"
    }));
    assert!(loaded.listings.iter().any(|l| {
        l.key.route.scope.as_str() == HYPERLIQUID_OUTCOME_CORE
            && l.key.symbol.as_str() == "Plain Market (Yes)#40002"
            && l.native_symbol.as_str() == "#400020"
    }));

    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "BTC/USDC:USDC",
    );
    let hype = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        "HYPE/USDC",
    );
    let nvda = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz"),
        "NVDA/USDC:USDC",
    );
    let unknown = ListingKey::new(
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        "UNKNOWN",
    );

    let candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: hype.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: UnixMillis::new(1_700_000_200_000),
                limit: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles.len(), 2);
    assert_eq!(
        candles[0].open_time,
        UnixMillis::new(1_700_000_060_000).unwrap()
    );
    assert_eq!(
        candles[1].open_time,
        UnixMillis::new(1_700_000_120_000).unwrap()
    );

    let candles_explicit = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: btc.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: UnixMillis::new(1_700_000_000_000),
                end: UnixMillis::new(1_700_000_200_000),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(candles_explicit.len(), 3);

    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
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
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::Forward,
                    start: None,
                    end: None,
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: btc.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: UnixMillis::new(2000),
                    end: UnixMillis::new(1000),
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: unknown.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 10,
                },
            )
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(_)
    ));

    let ob = adapter.order_book(&ctx, nvda.clone(), 1).await.unwrap();
    assert_eq!(ob.bids.len(), 1);
    assert_eq!(ob.asks.len(), 1);
    assert_eq!(ob.bids[0].price, Decimal::new(995, 1));

    let trades = adapter.trades(&ctx, btc.clone(), 1).await.unwrap();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert!(
        adapter
            .trades(&ctx, btc.clone(), 0)
            .await
            .unwrap()
            .is_empty()
    );

    let fo_err = adapter
        .subscribe_force_orders(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(
        fo_err,
        MarketError::UnsupportedCapability(ref err) if err.capability == CapabilityId::ForceOrder
    ));

    let t_btc = adapter.ticker(&ctx, btc.clone()).await.unwrap();
    assert_eq!(t_btc.last, Decimal::new(680010, 1));
    assert_eq!(t_btc.index_price, Some(Decimal::new(680000, 1)));
    assert!(matches!(
        adapter.ticker(&ctx, unknown.clone()).await.unwrap_err(),
        MarketError::ListingNotFound(_)
    ));

    let dex_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz"),
        )
        .await
        .unwrap();
    assert_eq!(dex_tickers.len(), 2);
    assert_eq!(dex_tickers[0].listing, nvda);

    let spot_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        )
        .await
        .unwrap();
    assert!(spot_tickers.iter().any(|t| t.listing == hype));

    let fresh_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    let fresh_spot_tickers = fresh_adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        )
        .await
        .unwrap();
    assert!(fresh_spot_tickers.iter().any(|t| t.listing == hype));
    assert!(
        fresh_spot_tickers
            .iter()
            .any(|t| t.listing.symbol.as_str() == "HYPE/USDC#108")
    );
    assert!(
        !fresh_spot_tickers
            .iter()
            .any(|t| t.listing.symbol.as_str() == "@999")
    );

    let out_tickers = adapter
        .all_tickers(
            &ctx,
            VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        )
        .await
        .unwrap();
    assert_eq!(out_tickers.len(), 2);

    let page1 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.events.len(), 2);
    assert_eq!(page1.next_cursor, Some(SmolStr::new_static("2")));
    assert!(page1.categories.len() >= 2);

    let page2 = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: page1.next_cursor.clone(),
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page2.events.len(), 4);
    assert!(page2.next_cursor.is_none());

    let page_oob = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: Some(SmolStr::new_static("crypto")),
                search: Some(SmolStr::new_static("yes")),
                sort: PredictionEventsSort::Volume24h,
                cursor: Some(SmolStr::new_static("99")),
                page_size: 5,
            },
        )
        .await
        .unwrap();
    assert!(page_oob.events.is_empty());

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
                    page_size: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Hyperliquid,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: Some(SmolStr::new_static("bad")),
                    page_size: 5,
                },
            )
            .await
            .is_err()
    );

    let q_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out"),
        event_id: SmolStr::new_static("q:620"),
    };
    let q_detail = adapter.prediction_event(&ctx, q_ref).await.unwrap();
    assert_eq!(q_detail.markets.len(), 3);
    assert!(q_detail.markets[0].is_open());
    assert_eq!(q_detail.markets[0].status, PredictionMarketStatus::Open);
    assert_eq!(q_detail.markets[0].resolved_outcome, None);
    assert_eq!(
        q_detail.markets[0].legs[0].probability,
        Some(Decimal::new(45, 2))
    );
    assert_eq!(q_detail.markets[0].volume, Some(Decimal::new(1500, 0)));
    assert_eq!(q_detail.markets[0].volume_24h, Some(Decimal::new(1500, 0)));
    assert_eq!(
        q_detail.markets[0].description.as_deref(),
        Some("venueNote:group")
    );
    assert_eq!(
        q_detail.markets[0].end_time,
        parse_compact_utc("20261120-1830")
    );
    assert!(!q_detail.markets[1].is_open());
    assert_eq!(q_detail.markets[1].status, PredictionMarketStatus::Resolved);
    assert_eq!(q_detail.markets[1].resolved_outcome, None);
    assert_eq!(
        q_detail.description.as_deref(),
        Some("competition:UEFA|expiry:20261120-1830")
    );
    assert_eq!(q_detail.end_time, parse_compact_utc("20261120-1830"));
    assert_eq!(q_detail.volume, Some(Decimal::new(1500, 0)));
    assert_eq!(q_detail.volume_24h, Some(Decimal::new(1500, 0)));
    assert_eq!(q_detail.liquidity, None);

    let q2_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        event_id: SmolStr::new_static("q:621"),
    };
    let q2_detail = adapter.prediction_event(&ctx, q2_ref).await.unwrap();
    assert_eq!(q2_detail.markets.len(), 1);
    assert_eq!(q2_detail.volume, None);
    assert_eq!(q2_detail.end_time, parse_compact_utc("20261201-1200"));

    let o_ref = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
        event_id: SmolStr::new_static("o:30011"),
    };
    let o_detail = adapter.prediction_event(&ctx, o_ref.clone()).await.unwrap();
    assert_eq!(o_detail.markets.len(), 1);
    assert_eq!(o_detail.markets[0].legs[0].leg.leg_id.as_str(), "300110");
    assert_eq!(
        o_detail.markets[0].legs[0].probability,
        Some(Decimal::new(62, 2))
    );
    assert_eq!(
        o_detail.markets[0].legs[1].probability,
        Some(Decimal::new(39, 2))
    );
    assert_eq!(o_detail.markets[0].status, PredictionMarketStatus::Open);
    assert_eq!(o_detail.markets[0].volume, Some(Decimal::new(10000, 0)));
    assert_eq!(o_detail.markets[0].volume_24h, Some(Decimal::new(10000, 0)));
    assert_eq!(o_detail.markets[0].liquidity, None);
    assert_eq!(
        o_detail.markets[0].end_time,
        parse_compact_utc("20261110-0600")
    );
    assert_eq!(
        o_detail.markets[0].description.as_deref(),
        Some("class:priceBinary|underlying:BTC|expiry:20261110-0600|targetPrice:74456")
    );
    assert_eq!(o_detail.volume, Some(Decimal::new(10000, 0)));
    assert_eq!(o_detail.volume_24h, Some(Decimal::new(10000, 0)));
    assert_eq!(o_detail.end_time, parse_compact_utc("20261110-0600"));
    assert_eq!(o_detail.description, o_detail.markets[0].description);

    for bad_id in ["q:bad", "q:9999", "o:bad", "o:9999", "x:1"] {
        assert!(
            adapter
                .prediction_event(
                    &ctx,
                    PredictionEventRef {
                        route: o_ref.route.clone(),
                        event_id: SmolStr::new(bad_id),
                    },
                )
                .await
                .is_err()
        );
    }

    let leg_ref = o_detail.markets[0].legs[0].leg.clone();
    for range in PredictionRange::ALL {
        let series = adapter
            .prediction_series(&ctx, o_ref.clone(), vec![leg_ref.clone()], range)
            .await
            .unwrap();
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].points.len(), 2);
        assert_eq!(series[0].candles.len(), 2);
        assert_eq!(series[0].points[0].probability, Decimal::new(60, 2));
        assert_eq!(series[0].candles[0].close, Decimal::new(60, 2));
    }

    let bad_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: o_ref.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("not-a-num"),
    };
    assert!(
        adapter
            .prediction_series(&ctx, o_ref.clone(), vec![bad_leg], PredictionRange::Day1)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_prediction_series(&ctx, o_ref.clone(), Vec::new())
            .await
            .is_err()
    );

    let pred_ob = adapter
        .prediction_order_book(&ctx, o_ref.clone(), vec![leg_ref.clone()], leg_ref.clone())
        .await
        .unwrap();
    assert_eq!(pred_ob.tick_size, Decimal::new(1, 4));
    assert_eq!(pred_ob.bids.len(), 2);

    assert!(
        adapter
            .prediction_trades(
                &ctx,
                o_ref.clone(),
                vec![leg_ref.clone()],
                leg_ref.clone(),
                0
            )
            .await
            .unwrap()
            .is_empty()
    );
    let pred_trades_one = adapter
        .prediction_trades(
            &ctx,
            o_ref.clone(),
            vec![leg_ref.clone()],
            leg_ref.clone(),
            1,
        )
        .await
        .unwrap();
    assert_eq!(pred_trades_one.len(), 1);
    assert_eq!(pred_trades_one[0].trade_id.as_str(), "101");
    assert_eq!(pred_trades_one[0].leg, leg_ref);
    assert_eq!(pred_trades_one[0].side, TradeSide::Buy);
    assert_eq!(pred_trades_one[0].price, Decimal::new(1002, 1));
    assert_eq!(pred_trades_one[0].size, Decimal::new(15, 1));
    assert_eq!(pred_trades_one[0].notional, Decimal::new(15030, 2));

    let pred_trades = adapter
        .prediction_trades(&ctx, o_ref, vec![leg_ref.clone()], leg_ref, 10)
        .await
        .unwrap();
    assert_eq!(pred_trades.len(), 2);
    assert_eq!(pred_trades[1].trade_id.as_str(), "102");
    assert_eq!(pred_trades[1].side, TradeSide::Sell);
    assert_eq!(pred_trades[1].notional, Decimal::new(2002, 1));
}

#[tokio::test]
async fn cold_start_spot_collision_disambiguation_matches_loaded_catalog() {
    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let body = match kind {
            "meta" => serde_json::json!({ "universe": [] }).to_string(),
            "perpDexs" => serde_json::json!([null]).to_string(),
            "outcomeMeta" => serde_json::json!({ "outcomes": [], "questions": [] }).to_string(),
            "outcomeTemplates" => serde_json::json!([]).to_string(),
            "spotMeta" => serde_json::json!({
                "tokens": [
                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                    { "name": "HYPE", "szDecimals": 2, "index": 150 }
                ],
                "universe": [
                    { "tokens": [150, 0], "name": "@107", "index": 107 },
                    { "tokens": [150, 0], "name": "HYPE/USDC", "index": 108 }
                ]
            })
            .to_string(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                {
                    "tokens": [
                        { "name": "USDC", "szDecimals": 8, "index": 0 },
                        { "name": "HYPE", "szDecimals": 2, "index": 150 }
                    ],
                    "universe": [
                        { "tokens": [150, 0], "name": "@107", "index": 107 },
                        { "tokens": [150, 0], "name": "HYPE/USDC", "index": 108 }
                    ]
                },
                [
                    { "coin": "@107", "prevDayPx": "20.0", "markPx": "22.0", "midPx": "22.0" },
                    { "coin": "HYPE/USDC", "prevDayPx": "20.0", "markPx": "23.0", "midPx": "23.0" }
                ]
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let cold_tickers = adapter.all_tickers(&ctx, spot_route.clone()).await.unwrap();
    let cold_symbols: Vec<&str> = cold_tickers
        .iter()
        .map(|t| t.listing.symbol.as_str())
        .collect();
    assert_eq!(cold_symbols, vec!["HYPE/USDC", "HYPE/USDC#108"]);

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    let loaded_symbols: Vec<&str> = loaded
        .listings
        .iter()
        .filter(|l| l.key.route == spot_route)
        .map(|l| l.key.symbol.as_str())
        .collect();
    assert_eq!(loaded_symbols, vec!["HYPE/USDC", "HYPE/USDC#108"]);
}

#[tokio::test]
async fn wallet_rest_endpoints_and_funding_since_open() {
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let other = "0x2222222222222222222222222222222222222222";
    let user_hex = user.to_hex();
    let user_hex_srv = user_hex.clone();

    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match kind {
            "spotClearinghouseState" => serde_json::json!({
                "balances": [
                    { "coin": "USDC", "total": "1250.50", "hold": "50.25" },
                    { "coin": "HYPE", "total": "10.0", "hold": "0.0" }
                ]
            })
            .to_string(),
            "clearinghouseState" if dex == Some("xyz") => serde_json::json!({
                "assetPositions": [
                    {
                        "position": {
                            "coin": "xyz:NVDA",
                            "szi": "-5.0",
                            "entryPx": "150.0",
                            "positionValue": "725.0",
                            "unrealizedPnl": "25.0",
                            "liquidationPx": "190.0",
                            "marginUsed": "100.0"
                        }
                    }
                ]
            })
            .to_string(),
            "clearinghouseState" => serde_json::json!({
                "assetPositions": [
                    {
                        "position": {
                            "coin": "BTC",
                            "szi": "0.5",
                            "entryPx": "60000.0",
                            "positionValue": "34000.0",
                            "unrealizedPnl": "4000.0",
                            "liquidationPx": "50000.0",
                            "marginUsed": "3400.0",
                            "cumFunding": {
                                "allTime": "123.45",
                                "sinceOpen": "-14.7525",
                                "sinceChange": "-2.0"
                            }
                        }
                    },
                    {
                        "position": {
                            "coin": "ETH",
                            "szi": "0.0",
                            "unrealizedPnl": "0.0"
                        }
                    },
                    {
                        "position": {
                            "coin": "xyz:NVDA",
                            "szi": "2.0",
                            "unrealizedPnl": "1.0"
                        }
                    }
                ]
            })
            .to_string(),
            "frontendOpenOrders" if dex == Some("xyz") => serde_json::json!([
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "140.0", "sz": "1.0", "oid": 10, "timestamp": 1_700_000_000_000i64, "orderType": "Market", "reduceOnly": false },
                { "coin": "xyz:NVDA", "side": "A", "limitPx": "160.0", "sz": "1.0", "oid": 11, "timestamp": 1_700_000_001_000i64, "orderType": "Stop Market", "triggerPx": "159.0", "reduceOnly": true },
                { "coin": "xyz:NVDA", "side": "A", "limitPx": "161.0", "sz": "1.0", "oid": 12, "timestamp": 1_700_000_002_000i64, "orderType": "Stop Limit", "triggerPx": "160.5", "reduceOnly": false },
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "130.0", "sz": "1.0", "oid": 13, "timestamp": 1_700_000_003_000i64, "orderType": "Take Profit Market", "triggerPx": "131.0", "reduceOnly": true },
                { "coin": "xyz:NVDA", "side": "B", "limitPx": "129.0", "sz": "1.0", "oid": 14, "timestamp": 1_700_000_004_000i64, "orderType": "Take Profit Limit", "triggerPx": "129.5", "reduceOnly": false }
            ])
            .to_string(),
            "frontendOpenOrders" => {
                if req["user"].as_str() == Some(other) {
                    serde_json::json!([
                        { "coin": "BTC", "side": "B", "limitPx": "60000", "sz": "1", "oid": 99, "timestamp": 1_700_000_000_000i64, "orderType": "Stop Market" }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        { "coin": "BTC", "side": "B", "limitPx": "65000.0", "sz": "0.25", "oid": 1, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                        { "coin": "@107", "side": "A", "limitPx": "25.0", "sz": "10.0", "oid": 2, "timestamp": 1_700_000_000_500i64, "reduceOnly": false }
                    ])
                    .to_string()
                }
            }
            "historicalOrders" => {
                if req["user"].as_str() == Some(other) {
                    serde_json::json!([
                        {
                            "order": { "coin": "BTC", "side": "B", "limitPx": "66000.0", "sz": "0.5", "oid": 59, "timestamp": 1_700_000_000_000i64, "orderType": "Stop Limit" },
                            "status": "canceled",
                            "statusTimestamp": 1_700_000_010_000i64
                        }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        {
                            "order": { "coin": "BTC", "side": "B", "limitPx": "66000.0", "sz": "0.0", "origSz": "0.5", "oid": 50, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                            "status": "filled",
                            "statusTimestamp": 1_700_000_010_000i64
                        },
                        {
                            "order": { "coin": "@107", "side": "A", "limitPx": "24.0", "sz": "5.0", "oid": 51, "timestamp": 1_700_000_000_000i64, "orderType": "Limit", "reduceOnly": false },
                            "status": "canceled",
                            "statusTimestamp": 1_700_000_020_000i64
                        }
                    ])
                    .to_string()
                }
            }
            "userFills" | "userFillsByTime" => serde_json::json!([
                {
                    "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "B", "time": 1_700_000_100_000i64,
                    "startPosition": "0.0", "dir": "Open Long", "closedPnl": "0.0", "fee": "1.5", "feeToken": "USDC", "tid": 500
                },
                {
                    "coin": "xyz:NVDA", "px": "145.0", "sz": "1.0", "side": "A", "time": 1_700_000_200_000i64,
                    "startPosition": "1.0", "dir": "Liquidated Cross Long", "closedPnl": "-50.0", "fee": "0.2", "feeToken": "USDC", "tid": 501,
                    "liquidation": { "liquidatedUser": user_hex_srv.as_str(), "markPx": "145.0", "method": "market" }
                },
                {
                    "coin": "#300110", "px": "0.60", "sz": "10.0", "side": "B", "time": 1_700_000_300_000i64,
                    "startPosition": "0.0", "dir": "Buy", "closedPnl": "0.0", "fee": "0.01", "feeToken": "USDC", "tid": 502
                },
                {
                    "coin": "@107", "px": "22.0", "sz": "2.0", "side": "B", "time": 1_700_000_400_000i64,
                    "startPosition": "0.0", "dir": "Buy", "closedPnl": "0.0", "fee": "0.05", "feeToken": "USDC", "tid": 503
                }
            ])
            .to_string(),
            "userNonFundingLedgerUpdates" => serde_json::json!([
                { "time": 1_700_000_001_000i64, "hash": "0x1", "delta": { "type": "deposit", "usdc": "1000.0" } },
                { "time": 1_700_000_002_000i64, "hash": "0x2", "delta": { "type": "withdraw", "usdc": "200.0" } },
                { "time": 1_700_000_003_000i64, "hash": "0x3", "delta": { "type": "spotTransfer", "token": "HYPE", "amount": "5.0", "usdcValue": "110.0", "user": other, "destination": user_hex_srv.as_str() } },
                { "time": 1_700_000_004_000i64, "hash": "0x4", "delta": { "type": "send", "coin": "PURR", "amount": "50.0", "usdcValue": "6.0", "user": user_hex_srv.as_str(), "destination": other } },
                { "time": 1_700_000_005_000i64, "hash": "0x5", "delta": { "type": "accountClassTransfer", "usdc": "300.0", "toPerp": true } },
                { "time": 1_700_000_006_000i64, "hash": "0x6", "delta": { "type": "accountClassTransfer", "usdc": "150.0", "toPerp": false } },
                { "time": 1_700_000_007_000i64, "hash": "0x7", "delta": { "type": "vaultWithdraw", "netWithdrawnUsd": "400.0" } },
                { "time": 1_700_000_008_000i64, "hash": "0x8", "delta": { "type": "vaultWithdraw", "requestedUsd": "410.0" } },
                { "time": 1_700_000_009_000i64, "hash": "0x9", "delta": { "type": "liquidation" } }
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);

    let uncached_fills = adapter
        .user_fills(
            &ctx,
            vec![
                perp_route.clone(),
                dex_route.clone(),
                spot_route.clone(),
                out_route.clone(),
            ],
            user,
            false,
        )
        .await
        .unwrap();
    assert_eq!(uncached_fills.items.len(), 2);
    assert_eq!(
        uncached_fills.items[0].listing.symbol.as_str(),
        "BTC/USDC:USDC"
    );
    assert_eq!(
        uncached_fills.items[1].listing.symbol.as_str(),
        "NVDA/USDC:USDC"
    );

    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let spot_st = adapter
        .spot_state(&ctx, spot_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(spot_st.balances.len(), 2);
    assert_eq!(spot_st.balances[0].total, Decimal::new(125050, 2));
    assert!(
        adapter
            .spot_state(&ctx, perp_route.clone(), user)
            .await
            .is_err()
    );

    let perp_st = adapter
        .perpetual_state(&ctx, perp_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(perp_st.positions.len(), 1);
    assert_eq!(perp_st.positions[0].side, PositionSide::Long);
    assert_eq!(perp_st.positions[0].size, Decimal::new(5, 1));
    assert_eq!(
        perp_st.positions[0].mark_price,
        Some(Decimal::new(68000, 0))
    );
    assert_eq!(
        perp_st.positions[0].funding_since_open,
        Decimal::new(-147525, 4)
    );

    let dex_st = adapter
        .perpetual_state(&ctx, dex_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(dex_st.positions.len(), 1);
    assert_eq!(dex_st.positions[0].side, PositionSide::Short);
    assert_eq!(dex_st.positions[0].size, Decimal::new(50, 1));
    assert_eq!(dex_st.positions[0].funding_since_open, Decimal::ZERO);
    assert!(
        adapter
            .perpetual_state(&ctx, spot_route.clone(), user)
            .await
            .is_err()
    );

    let pairs = adapter.spot_pairs(&ctx, spot_route.clone()).await.unwrap();
    assert_eq!(pairs.len(), 3);
    assert!(adapter.spot_pairs(&ctx, perp_route.clone()).await.is_err());

    let core_orders = adapter
        .open_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(core_orders.len(), 1);
    assert_eq!(core_orders[0].kind, HyperliquidOrderKind::Limit);

    let combined_orders = adapter
        .open_orders(
            &ctx,
            vec![perp_route.clone(), spot_route.clone(), dex_route.clone()],
            user,
        )
        .await
        .unwrap();
    assert_eq!(combined_orders.len(), 7);
    assert!(
        combined_orders
            .iter()
            .any(|o| o.listing.symbol.as_str() == "HYPE/USDC" && o.dex.is_none())
    );
    assert!(
        combined_orders
            .iter()
            .any(|o| o.listing.symbol.as_str() == "NVDA/USDC:USDC"
                && o.dex.as_deref() == Some("xyz"))
    );

    let dex_orders = adapter
        .open_orders(&ctx, vec![dex_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(dex_orders.len(), 5);
    assert_eq!(dex_orders[0].kind, HyperliquidOrderKind::Market);
    assert!(matches!(
        dex_orders[1].kind,
        HyperliquidOrderKind::StopMarket { .. }
    ));
    assert!(matches!(
        dex_orders[2].kind,
        HyperliquidOrderKind::StopLimit { .. }
    ));
    assert!(matches!(
        dex_orders[3].kind,
        HyperliquidOrderKind::TakeProfitMarket { .. }
    ));
    assert!(matches!(
        dex_orders[4].kind,
        HyperliquidOrderKind::TakeProfitLimit { .. }
    ));

    let other_addr = EvmAddress::parse(other).unwrap();
    assert!(
        adapter
            .open_orders(&ctx, vec![perp_route.clone()], other_addr)
            .await
            .is_err()
    );
    assert!(
        adapter
            .open_orders(&ctx, vec![out_route.clone()], user)
            .await
            .is_err()
    );
    assert!(
        adapter
            .historical_orders(&ctx, vec![perp_route.clone()], other_addr)
            .await
            .is_err()
    );

    let hist = adapter
        .historical_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert!(!hist.truncated);
    assert_eq!(hist.items.len(), 1);
    assert_eq!(hist.items[0].status.as_str(), "filled");
    assert_eq!(hist.items[0].quantity, Decimal::new(5, 1));
    assert!(
        adapter
            .historical_orders(&ctx, Vec::new(), user)
            .await
            .is_err()
    );

    let fills = adapter
        .user_fills(&ctx, vec![perp_route.clone(), dex_route], user, true)
        .await
        .unwrap();
    assert!(!fills.truncated);
    assert_eq!(fills.items.len(), 2);
    assert_eq!(fills.items[0].listing.symbol.as_str(), "BTC/USDC:USDC");
    assert_eq!(fills.items[1].listing.symbol.as_str(), "NVDA/USDC:USDC");
    assert!(!fills.items[0].is_liquidation());
    assert_eq!(
        fills.items[0].direction,
        Some(HyperliquidFillDirection::OpenLong)
    );
    assert!(fills.items[1].is_liquidation());
    assert_eq!(
        fills.items[1].direction,
        Some(HyperliquidFillDirection::LiquidatedCrossLong)
    );

    let out_fills = adapter
        .user_fills(&ctx, vec![out_route], user, false)
        .await
        .unwrap();
    assert_eq!(out_fills.items.len(), 1);
    assert_eq!(
        out_fills.items[0].listing.symbol.as_str(),
        "BTC > 74456 (Yes)"
    );

    let fills_win = adapter
        .user_fills_by_time(
            &ctx,
            vec![spot_route],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            UnixMillis::new(1_700_001_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert!(!fills_win.truncated);
    assert_eq!(fills_win.items.len(), 1);
    assert_eq!(fills_win.items[0].listing.symbol.as_str(), "HYPE/USDC");

    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(2000).unwrap(),
                UnixMillis::new(1000).unwrap(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_fills_by_time(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(0).unwrap(),
                UnixMillis::new(HYPERLIQUID_MAX_FILLS_WINDOW_MS + 1).unwrap(),
            )
            .await
            .is_err()
    );

    let ledger_page = adapter
        .user_ledger(&ctx, vec![perp_route], user, UnixMillis::ZERO, None)
        .await
        .unwrap();
    assert!(!ledger_page.truncated);
    let ledger = ledger_page.items;
    assert_eq!(ledger.len(), 9);
    assert_eq!(
        ledger[0].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(ledger[0].asset.as_deref(), Some("USDC"));
    assert_eq!(
        ledger[1].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(
        ledger[2].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(ledger[2].asset.as_deref(), Some("HYPE"));
    assert_eq!(
        ledger[3].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(ledger[3].asset.as_deref(), Some("PURR"));
    assert_eq!(
        ledger[4].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(
        ledger[5].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(ledger[6].amount, Some(Decimal::new(4000, 1)));
    assert_eq!(ledger[7].amount, Some(Decimal::new(4100, 1)));
    assert_eq!(ledger[8].transfer_direction, None);
    assert!(ledger[8].asset.is_none());
}

#[tokio::test]
async fn websocket_streams_heartbeat_fast_ctxs_tristate_and_gap_clear() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;

    let ctx = build_venue_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(4),
    });
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_millis(40),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let btc = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");
    let hype = ListingKey::new(spot_route.clone(), "HYPE/USDC");
    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other_user = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    assert!(
        adapter
            .subscribe_candles(&ctx, btc.clone(), TimeFrame::Minute1, Adjustment::Forward)
            .await
            .is_err()
    );

    let mut candle_s = adapter
        .subscribe_candles(&ctx, btc.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut ob_s = adapter
        .subscribe_order_book(&ctx, btc.clone(), 5)
        .await
        .unwrap();
    let mut trade_s = adapter.subscribe_trades(&ctx, btc.clone()).await.unwrap();
    let mut ticker_s = adapter.subscribe_ticker(&ctx, hype.clone()).await.unwrap();

    let pred_event = PredictionEventRef {
        route: out_route,
        event_id: SmolStr::new_static("o:30011"),
    };
    let pred_leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: pred_event.clone(),
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let mut pred_series_s = adapter
        .subscribe_prediction_series(&ctx, pred_event.clone(), vec![pred_leg.clone()])
        .await
        .unwrap();
    let mut pred_ob_s = adapter
        .subscribe_prediction_order_book(
            &ctx,
            pred_event.clone(),
            vec![pred_leg.clone()],
            pred_leg.clone(),
        )
        .await
        .unwrap();
    let mut pred_trades_s = adapter
        .subscribe_prediction_trades(&ctx, pred_event, vec![pred_leg.clone()], pred_leg.clone())
        .await
        .unwrap();
    let mut fills_s = adapter
        .subscribe_user_fills(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    let mut ledger_s = adapter
        .subscribe_user_ledger(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    let mut fast_s = adapter
        .subscribe_fast_contexts(
            &ctx,
            vec![perp_route.clone(), spot_route.clone(), dex_route.clone()],
        )
        .await
        .unwrap();
    let fast_s_drop = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route, spot_route, dex_route])
        .await
        .unwrap();
    drop(fast_s_drop);

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        ws.received
            .lock()
            .iter()
            .any(|msg| msg.contains(r#""method":"ping""#))
    );

    let _ = ws.tx.send(MockWsCmd::Binary(vec![1, 2, 3]));
    let _ = ws
        .tx
        .send(MockWsCmd::Text(r#"{"channel":"pong"}"#.to_owned()));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "candle",
            "data": { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "ETH", "i": "1m", "o": "1", "h": "1", "l": "1", "c": "1", "v": "1" }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "candle",
            "data": { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "BTC", "i": "1m", "o": "68000", "h": "68100", "l": "67900", "c": "68050", "v": "12.5" }
        })
        .to_string(),
    ));
    let c = next_item(&mut candle_s).await;
    assert_eq!(c.close, Decimal::new(68050, 0));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": { "coin": "ETH", "time": 1_700_000_000_000i64, "levels": [[], []] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": {
                "coin": "BTC",
                "time": 1_700_000_000_123i64,
                "levels": [
                    [{ "px": "68000.0", "sz": "2.0" }],
                    [{ "px": "68001.0", "sz": "3.0" }]
                ]
            }
        })
        .to_string(),
    ));
    let ob = next_item(&mut ob_s).await;
    assert!(ob.is_snapshot);
    assert_eq!(ob.bids[0].price, Decimal::new(680000, 1));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "trades",
            "data": [
                { "coin": "ETH", "side": "B", "px": "1", "sz": "1", "time": 1_700_000_000_000i64, "tid": 1 },
                { "coin": "BTC", "side": "A", "px": "68002.5", "sz": "0.5", "time": 1_700_000_000_200i64, "tid": 42 }
            ]
        })
        .to_string(),
    ));
    let tr = next_item(&mut trade_s).await;
    assert_eq!(tr.id, 42);
    assert_eq!(tr.side, TradeSide::Sell);

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "activeAssetCtx",
            "data": {
                "coin": "OTHER",
                "ctx": { "prevDayPx": "1.0", "markPx": "1.0" }
            }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "activeSpotAssetCtx",
            "data": {
                "coin": "@107",
                "ctx": { "prevDayPx": "20.0", "markPx": "23.5", "midPx": "23.6", "dayBaseVlm": "500", "dayNtlVlm": "11750" }
            }
        })
        .to_string(),
    ));
    let tk = next_item(&mut ticker_s).await;
    assert_eq!(tk.listing, hype);
    assert_eq!(tk.last, Decimal::new(236, 1));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allMids",
            "data": { "mids": { "BTC": "68000", "#300110": "not-dec" } }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allMids",
            "data": { "mids": { "BTC": "68000", "#300110": "0.735" } }
        })
        .to_string(),
    ));
    let ps = next_item(&mut pred_series_s).await;
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].points[0].probability, Decimal::new(735, 3));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "l2Book",
            "data": {
                "coin": "#300110",
                "time": 1_700_000_000_500i64,
                "levels": [
                    [{ "px": "0.73", "sz": "50" }],
                    [{ "px": "0.74", "sz": "40" }]
                ]
            }
        })
        .to_string(),
    ));
    let pob = next_item(&mut pred_ob_s).await;
    assert!(matches!(pob[0], PredictionOrderBookUpdate::Replace { .. }));

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "trades",
            "data": [
                { "coin": "#999990", "side": "B", "px": "0.50", "sz": "10", "time": 1_700_000_000_550i64, "tid": 800 }
            ]
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "trades",
            "data": [
                { "coin": "#999990", "side": "A", "px": "0.51", "sz": "5", "time": 1_700_000_000_560i64, "tid": 801 },
                { "coin": "#300110", "side": "B", "px": "0.65", "sz": "20", "time": 1_700_000_000_600i64, "tid": 802 },
                { "coin": "#300110", "side": "A", "px": "0.64", "sz": "12.5", "time": 1_700_000_000_610i64, "tid": 803 }
            ]
        })
        .to_string(),
    ));
    let pt = next_item(&mut pred_trades_s).await;
    assert_eq!(pt.len(), 2);
    assert_eq!(pt[0].trade_id.as_str(), "802");
    assert_eq!(pt[0].leg, pred_leg);
    assert_eq!(pt[0].side, TradeSide::Buy);
    assert_eq!(pt[0].price, Decimal::new(65, 2));
    assert_eq!(pt[0].size, Decimal::new(20, 0));
    assert_eq!(pt[0].notional, Decimal::new(1300, 2));
    assert_eq!(pt[1].trade_id.as_str(), "803");
    assert_eq!(pt[1].side, TradeSide::Sell);
    assert_eq!(pt[1].notional, Decimal::new(8000, 3));
    assert!(
        ws.received
            .lock()
            .iter()
            .any(|msg| msg.contains(r#""type":"trades""#) && msg.contains(r##""coin":"#300110""##))
    );

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": { "isSnapshot": false, "user": other_user, "fills": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": {
                "isSnapshot": false,
                "user": user.to_hex().as_str(),
                "fills": [
                    { "coin": "@107", "px": "22", "sz": "1", "side": "B", "time": 1_700_000_000_900i64, "startPosition": "0", "dir": "Buy", "closedPnl": "0", "fee": "0", "feeToken": "USDC", "tid": 76 }
                ]
            }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFills",
            "data": {
                "isSnapshot": true,
                "user": user.to_hex().as_str(),
                "fills": [
                    { "coin": "BTC", "px": "68000", "sz": "0.2", "side": "B", "time": 1_700_000_001_000i64, "startPosition": "0", "dir": "Open Long", "closedPnl": "0", "fee": "1", "feeToken": "USDC", "tid": 77 }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut fills_s).await {
        HyperliquidWalletUpdate::UserFills { is_snapshot, fills } => {
            assert!(is_snapshot);
            assert_eq!(fills.len(), 1);
            assert_eq!(fills[0].tid, 77);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": { "isSnapshot": false, "user": other_user, "nonFundingLedgerUpdates": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": { "isSnapshot": false, "user": user.to_hex().as_str(), "nonFundingLedgerUpdates": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userNonFundingLedgerUpdates",
            "data": {
                "isSnapshot": false,
                "user": user.to_hex().as_str(),
                "nonFundingLedgerUpdates": [
                    { "time": 1_700_000_002_000i64, "hash": "0xabc", "delta": { "type": "deposit", "usdc": "500.0" } }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut ledger_s).await {
        HyperliquidWalletUpdate::UserLedger {
            is_snapshot,
            events,
        } => {
            assert!(!is_snapshot);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].amount, Some(Decimal::new(5000, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": "!!!bad-base64!!!" }).to_string(),
    ));

    let unmatched_b64 = deflate_b64(r##"{"#300110":{"markPx":"bad"}}"##);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": unmatched_b64 }).to_string(),
    ));

    let snap_b64 = deflate_b64(
        r#"{"BTC":{"markPx":"68000.0","midPx":"68001.5"},"@107":{"markPx":"22.5","midPx":"22.6"},"xyz:NVDA":{"markPx":"145.0","midPx":"145.2"}}"#,
    );
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": snap_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 3);
            let btc_ctx = contexts.iter().find(|c| c.listing == btc).unwrap();
            assert_eq!(btc_ctx.mark_price, Some(Decimal::new(680000, 1)));
            assert_eq!(btc_ctx.mid_price, Some(Decimal::new(680015, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let delta1_b64 = deflate_b64(r#"{"BTC":{"markPx":"68100.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": delta1_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(681000, 1)));
            assert_eq!(contexts[0].mid_price, Some(Decimal::new(680015, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let delta2_b64 = deflate_b64(r#"{"BTC":{"midPx":null}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": delta2_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(681000, 1)));
            assert_eq!(contexts[0].mid_price, None);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Close);
    let mut saw_gap = false;
    let gap_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < gap_deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(500), fast_s.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    let after_gap_b64 = deflate_b64(r#"{"BTC":{"midPx":"69000.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": after_gap_b64 }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, None);
            assert_eq!(contexts[0].mid_price, Some(Decimal::new(690000, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let session = adapter.client().ws_session(&ctx).await.unwrap();
    drop(candle_s);
    drop(ob_s);
    drop(trade_s);
    drop(ticker_s);
    drop(pred_series_s);
    drop(pred_ob_s);
    drop(pred_trades_s);
    drop(fills_s);
    drop(ledger_s);
    tokio::time::sleep(Duration::from_millis(20)).await;

    ctx.ws_pool.close_all();
    assert!(register_ws_sub(&session, "{}".to_owned(), "{}".to_owned(), None).is_err());

    let mut saw_closed = false;
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < close_deadline && !saw_closed {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(StreamCloseReason::Cancelled)))) =
            tokio::time::timeout(Duration::from_millis(300), fast_s.recv()).await
        {
            saw_closed = true;
        }
    }
    assert!(saw_closed);
}

#[tokio::test]
async fn disconnect_clears_catalog_caches_and_allows_reload() {
    let addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_listing = ListingKey::new(out_route, "BTC > 74456 (Yes)");

    assert!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_none()
    );
    assert!(matches!(
        adapter.resolve_wire_coin(&outcome_listing),
        Err(MarketError::ListingNotFound(_))
    ));

    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!loaded.listings.is_empty());
    assert!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_some()
    );
    assert_eq!(
        adapter
            .resolve_wire_coin(&outcome_listing)
            .unwrap()
            .as_str(),
        "#300110"
    );

    adapter.disconnect();
    adapter.disconnect();

    assert!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_none()
    );
    assert!(matches!(
        adapter.resolve_wire_coin(&outcome_listing),
        Err(MarketError::ListingNotFound(_))
    ));

    let reloaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!reloaded.listings.is_empty());
    assert!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_some()
    );
    assert_eq!(
        adapter
            .resolve_wire_coin(&outcome_listing)
            .unwrap()
            .as_str(),
        "#300110"
    );
}

#[tokio::test]
async fn wallet_extended_rest_endpoints_and_2k_pagination() {
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let vault = "0x3333333333333333333333333333333333333333";
    let bad_vault = EvmAddress::parse("0x4444444444444444444444444444444444444444").unwrap();
    let bad_vault_hex = bad_vault.to_hex();

    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let req_user = req.get("user").and_then(|v| v.as_str()).unwrap_or("");
        let start_time = req.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
        let body = match kind {
            "spotClearinghouseState" => serde_json::json!({
                "balances": [
                    { "coin": "HYPE", "total": "10.0", "hold": "2.0", "entryNtl": "200.0" }
                ]
            })
            .to_string(),
            "clearinghouseState" => serde_json::json!({
                "marginSummary": { "accountValue": "5000.0", "totalNtlPos": "10000.0", "totalRawUsd": "4000.0", "totalMarginUsed": "1000.0" },
                "crossMarginSummary": { "accountValue": "4900.0", "totalNtlPos": "9000.0", "totalRawUsd": "3900.0", "totalMarginUsed": "900.0" },
                "crossMaintenanceMarginUsed": "250.0",
                "withdrawable": "4000.0",
                "assetPositions": [
                    {
                        "position": {
                            "coin": "BTC",
                            "szi": "0.5",
                            "entryPx": "60000.0",
                            "positionValue": "34000.0",
                            "unrealizedPnl": "4000.0",
                            "returnOnEquity": "0.25",
                            "liquidationPx": "50000.0",
                            "marginUsed": "3400.0",
                            "maxLeverage": 50,
                            "leverage": { "type": "cross", "value": 20 }
                        }
                    },
                    {
                        "position": {
                            "coin": "kPEPE",
                            "szi": "-100.0",
                            "unrealizedPnl": "10.0",
                            "leverage": { "type": "isolated", "value": 5 }
                        }
                    }
                ]
            })
            .to_string(),
            "portfolio" => serde_json::json!([
                ["day", { "accountValueHistory": [[1_700_000_000_000i64, "1000.0"]], "pnlHistory": [[1_700_000_000_000i64, "10.0"]], "vlm": "5000.0" }],
                ["week", { "accountValueHistory": [], "pnlHistory": [], "vlm": "10000.0" }],
                ["month", { "accountValueHistory": [], "pnlHistory": [] }],
                ["allTime", { "accountValueHistory": [], "pnlHistory": [], "vlm": "99999.0" }],
                ["perpDay", { "accountValueHistory": [], "pnlHistory": [], "vlm": "1.0" }],
                ["perpWeek", { "accountValueHistory": [], "pnlHistory": [], "vlm": "2.0" }],
                ["perpMonth", { "accountValueHistory": [], "pnlHistory": [], "vlm": "3.0" }],
                ["perpAllTime", { "accountValueHistory": [], "pnlHistory": [], "vlm": "4.0" }],
                ["futureUnknownPeriod", { "accountValueHistory": [], "pnlHistory": [] }]
            ])
            .to_string(),
            "userVaultEquities" => {
                if req_user == bad_vault_hex.as_str() {
                    serde_json::json!([
                        { "vaultAddress": "not-an-evm-addr", "equity": "10.0" }
                    ])
                    .to_string()
                } else {
                    serde_json::json!([
                        { "vaultAddress": vault, "equity": "1234.5", "lockedUntilTimestamp": 1_700_500_000_000i64 },
                        { "vaultAddress": vault, "equity": "50.0" }
                    ])
                    .to_string()
                }
            }
            "userTwapSliceFills" => serde_json::json!([
                {
                    "twapId": 77,
                    "fill": {
                        "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "B",
                        "time": 1_700_000_100_000i64, "startPosition": "0.0", "dir": "Open Long",
                        "closedPnl": "0.0", "hash": "0x0000000000000000000000000000000000000000000000000000000000000077", "oid": 88, "crossed": true,
                        "fee": "0.5", "feeToken": "USDC", "tid": 700
                    }
                },
                {
                    "twapId": 78,
                    "fill": {
                        "coin": "@999", "px": "1.0", "sz": "1.0", "side": "B",
                        "time": 1_700_000_100_000i64, "startPosition": "0.0", "closedPnl": "0.0",
                        "fee": "0.0", "tid": 701
                    }
                }
            ])
            .to_string(),
            "userFillsByTime" => {
                if start_time < 1_700_000_002_000 {
                    let batch: Vec<serde_json::Value> = (0..2_000)
                        .map(|i| {
                            serde_json::json!({
                                "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                                "time": 1_700_000_000_000i64 + i as i64, "startPosition": "0.0",
                                "closedPnl": "0.0", "hash": "0xf", "oid": i as u64, "crossed": false,
                                "fee": "0.01", "feeToken": "USDC", "tid": i as u64
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    serde_json::json!([
                        {
                            "coin": "BTC", "px": "67500.0", "sz": "0.02", "side": "A",
                            "time": 1_700_000_002_500i64, "startPosition": "0.01",
                            "closedPnl": "5.0", "hash": "0xf2", "oid": 2001, "crossed": true,
                            "fee": "0.02", "feeToken": "USDC", "tid": 2000
                        }
                    ])
                    .to_string()
                }
            }
            "userFunding" => {
                if start_time == 1_700_000_000_000 {
                    let batch: Vec<serde_json::Value> = (0..2_000)
                        .map(|_| {
                            serde_json::json!({
                                "time": 1_700_000_000_000i64,
                                "hash": "0xfund_dup",
                                "delta": { "type": "funding", "coin": "BTC", "usdc": "-0.1", "szi": "1.0", "fundingRate": "0.0001" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    serde_json::json!([
                        {
                            "time": 1_700_000_000_001i64,
                            "hash": "0xfund2",
                            "delta": { "type": "funding", "coin": "BTC", "usdc": "0.5", "szi": "1.0", "fundingRate": "-0.0002" }
                        },
                        {
                            "time": 1_700_000_000_002i64,
                            "hash": "0xfund_skip",
                            "delta": { "type": "funding", "coin": "@999", "usdc": "0.1", "szi": "1.0", "fundingRate": "0.0" }
                        }
                    ])
                    .to_string()
                }
            }
            "userNonFundingLedgerUpdates" => {
                if start_time < 1_700_000_001_999 {
                    let batch: Vec<serde_json::Value> = (0..2_000)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_700_000_000_000i64 + i as i64,
                                "hash": format!("0xl{i}"),
                                "delta": { "type": "deposit", "usdc": "1.0" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    serde_json::json!([
                        {
                            "time": 1_700_000_002_100i64,
                            "hash": "0xl_last",
                            "delta": { "type": "withdraw", "usdc": "2.0" }
                        }
                    ])
                    .to_string()
                }
            }
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

    let spot_st = adapter.spot_state(&ctx, spot_route, user).await.unwrap();
    assert_eq!(spot_st.balances[0].entry_ntl, Some(Decimal::new(2000, 1)));

    let perp_st = adapter
        .perpetual_state(&ctx, perp_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(perp_st.margin_summary.account_value, Decimal::new(50000, 1));
    assert_eq!(
        perp_st.cross_margin_summary.account_value,
        Decimal::new(49000, 1)
    );
    assert_eq!(perp_st.cross_maintenance_margin_used, Decimal::new(2500, 1));
    assert_eq!(perp_st.withdrawable, Decimal::new(40000, 1));
    assert_eq!(perp_st.positions.len(), 2);
    assert_eq!(
        perp_st.positions[0].leverage.unwrap().mode,
        HyperliquidMarginMode::Cross
    );
    assert_eq!(perp_st.positions[0].leverage.unwrap().value, 20);
    assert_eq!(perp_st.positions[0].max_leverage, Some(50));
    assert_eq!(
        perp_st.positions[0].return_on_equity,
        Some(Decimal::new(25, 2))
    );
    assert_eq!(
        perp_st.positions[1].leverage.unwrap().mode,
        HyperliquidMarginMode::Isolated
    );

    let portfolio = adapter
        .user_portfolio(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(portfolio.periods.len(), 8);
    assert_eq!(portfolio.periods[0].period, HyperliquidPortfolioPeriod::Day);
    assert_eq!(portfolio.periods[2].volume, Decimal::ZERO);
    assert_eq!(
        portfolio.periods[7].period,
        HyperliquidPortfolioPeriod::PerpAllTime
    );

    let vaults = adapter
        .user_vault_equities(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(vaults.len(), 2);
    assert!(vaults[0].locked_until.is_some());
    assert!(vaults[1].locked_until.is_none());
    assert!(matches!(
        adapter
            .user_vault_equities(&ctx, vec![perp_route.clone()], bad_vault)
            .await
            .unwrap_err(),
        MarketError::Protocol { .. }
    ));

    let twap = adapter
        .user_twap_slice_fills(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(twap.len(), 1);
    assert_eq!(twap[0].twap_id, 77);
    assert_eq!(twap[0].fill.oid, 88);
    assert_eq!(
        twap[0].fill.hash,
        Some(
            EvmTxHash::parse("0x0000000000000000000000000000000000000000000000000000000000000077")
                .unwrap()
        )
    );
    assert!(twap[0].fill.crossed);

    let paginated_fills = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            UnixMillis::new(1_700_000_010_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paginated_fills.items.len(), 2_001);
    assert!(paginated_fills.truncated);

    let paginated_fundings = adapter
        .user_funding(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            UnixMillis::new(1_700_000_010_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paginated_fundings.items.len(), 2);
    assert!(paginated_fundings.truncated);
    assert!(
        adapter
            .user_funding(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(2000).unwrap(),
                UnixMillis::new(1000).unwrap(),
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_funding(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(0).unwrap(),
                UnixMillis::new(HYPERLIQUID_MAX_FILLS_WINDOW_MS + 1).unwrap(),
            )
            .await
            .is_err()
    );

    let paginated_ledger = adapter
        .user_ledger(
            &ctx,
            vec![perp_route],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(paginated_ledger.items.len(), 2_001);
    assert!(!paginated_ledger.truncated);
}

#[tokio::test]
async fn wallet_extended_ws_channels_all_dexs_spot_orders_fundings_twap() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;

    let ctx = build_venue_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(3),
    });
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_secs(10),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other_user = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    assert!(
        adapter
            .subscribe_open_orders(&ctx, vec![out_route], user)
            .await
            .is_err()
    );

    let all_routes = vec![perp_route, spot_route, dex_route];
    let mut ch_s = adapter
        .subscribe_clearinghouse_state(&ctx, all_routes.clone(), user)
        .await
        .unwrap();
    let mut spot_s = adapter
        .subscribe_spot_state(&ctx, all_routes.clone(), user)
        .await
        .unwrap();
    let mut orders_s = adapter
        .subscribe_open_orders(&ctx, all_routes.clone(), user)
        .await
        .unwrap();
    let mut fundings_s = adapter
        .subscribe_user_fundings(&ctx, all_routes.clone(), user)
        .await
        .unwrap();
    let mut twap_s = adapter
        .subscribe_user_twap_slice_fills(&ctx, all_routes, user)
        .await
        .unwrap();

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allDexsClearinghouseState",
            "data": { "user": other_user, "clearinghouseStates": [] }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allDexsClearinghouseState",
            "data": {
                "user": user.to_hex().as_str(),
                "clearinghouseStates": [
                    ["", {
                        "marginSummary": { "accountValue": "10000.0", "totalNtlPos": "5000.0", "totalRawUsd": "5000.0", "totalMarginUsed": "500.0" },
                        "crossMarginSummary": { "accountValue": "10000.0", "totalNtlPos": "5000.0", "totalRawUsd": "5000.0", "totalMarginUsed": "500.0" },
                        "crossMaintenanceMarginUsed": "100.0",
                        "withdrawable": "9500.0",
                        "assetPositions": [
                            { "position": { "coin": "BTC", "szi": "0.1", "unrealizedPnl": "50.0", "leverage": { "type": "unknownMode", "value": 3 } } }
                        ]
                    }],
                    ["xyz", {
                        "marginSummary": { "accountValue": "2000.0", "totalNtlPos": "1000.0", "totalRawUsd": "1000.0", "totalMarginUsed": "200.0" },
                        "crossMarginSummary": { "accountValue": "2000.0", "totalNtlPos": "1000.0", "totalRawUsd": "1000.0", "totalMarginUsed": "200.0" },
                        "crossMaintenanceMarginUsed": "40.0",
                        "withdrawable": "1800.0",
                        "assetPositions": [
                            { "position": { "coin": "NVDA", "szi": "-2.0", "unrealizedPnl": "20.0" } },
                            { "position": { "coin": "BTC", "szi": "1.0", "unrealizedPnl": "15.0" } }
                        ]
                    }]
                ]
            }
        })
        .to_string(),
    ));
    let xyz_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let core_perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    match next_item(&mut ch_s).await {
        HyperliquidWalletUpdate::ClearinghouseState { address, state } => {
            assert_eq!(address, user);
            assert_eq!(state.margin_summary.account_value, Decimal::new(100000, 1));
            assert_eq!(state.withdrawable, Decimal::new(95000, 1));
            assert_eq!(state.dex_states.len(), 1);
            assert_eq!(state.dex_states[0].dex.as_str(), "xyz");
            assert_eq!(state.dex_states[0].positions.len(), 2);
            assert_eq!(state.dex_states[0].positions[0].listing.route, xyz_route);
            assert_eq!(state.dex_states[0].positions[1].listing.route, xyz_route);
            assert_eq!(state.positions.len(), 3);
            assert!(state.positions[0].dex.is_none());
            assert_eq!(state.positions[0].listing.route, core_perp_route);
            assert!(state.positions[0].leverage.is_none());
            assert_eq!(state.positions[1].dex.as_deref(), Some("xyz"));
            assert_eq!(state.positions[1].listing.route, xyz_route);
            assert_eq!(state.positions[1].listing.symbol.as_str(), "NVDA/USDC:USDC");
            assert_eq!(state.positions[2].dex.as_deref(), Some("xyz"));
            assert_eq!(state.positions[2].listing.route, xyz_route);
            assert_eq!(state.positions[2].listing.symbol.as_str(), "BTC/USDC:USDC");
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let cat_idx = CatalogIndex::default();
    assert_eq!(
        resolve_dex_coin(
            &cat_idx,
            "BTC",
            Some("xyz"),
            std::slice::from_ref(&core_perp_route)
        ),
        None
    );
    assert_eq!(
        resolve_dex_coin(
            &cat_idx,
            "BTC",
            Some("xyz"),
            &[core_perp_route, xyz_route.clone()]
        ),
        Some(ListingKey::new(xyz_route, "BTC/USDC:USDC"))
    );
    assert_eq!(advance_cursor(100, Some(50)), Some(101));
    assert_eq!(advance_cursor(100, Some(100)), Some(101));
    assert_eq!(advance_cursor(100, Some(150)), Some(150));
    assert_eq!(advance_cursor(100, None), None);

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "spotState",
            "data": { "user": other_user, "spotState": { "balances": [] } }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "spotState",
            "data": { "user": user.to_hex().as_str() }
        })
        .to_string(),
    ));
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "spotState",
            "data": {
                "user": user.to_hex().as_str(),
                "spotState": {
                    "balances": [
                        { "coin": "HYPE", "total": "5.0", "hold": "1.0", "entryNtl": "100.0" }
                    ]
                }
            }
        })
        .to_string(),
    ));
    match next_item(&mut spot_s).await {
        HyperliquidWalletUpdate::SpotState { address, state } => {
            assert_eq!(address, user);
            assert_eq!(state.balances.len(), 1);
            assert_eq!(state.balances[0].entry_ntl, Some(Decimal::new(1000, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "spotState",
            "data": {
                "balances": [
                    { "coin": "USDC", "total": "500.0", "hold": "0.0" }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut spot_s).await {
        HyperliquidWalletUpdate::SpotState { state, .. } => {
            assert_eq!(state.balances[0].asset.as_str(), "USDC");
            assert_eq!(state.balances[0].entry_ntl, None);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "openOrders",
            "data": {
                "dex": "xyz",
                "user": user.to_hex().as_str(),
                "orders": [
                    {
                        "coin": "xyz:NVDA", "side": "B", "limitPx": "140.0", "sz": "2.0", "origSz": "3.0",
                        "oid": 500, "timestamp": 1_700_000_000_000i64, "orderType": "Limit",
                        "reduceOnly": false, "isTrigger": true, "isPositionTpsl": true
                    }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut orders_s).await {
        HyperliquidWalletUpdate::OpenOrders {
            address,
            dex,
            is_snapshot,
            orders,
        } => {
            assert_eq!(address, user);
            assert_eq!(dex.as_deref(), Some("xyz"));
            assert!(is_snapshot);
            assert_eq!(orders.len(), 1);
            assert_eq!(orders[0].orig_quantity, Some(Decimal::new(30, 1)));
            assert!(orders[0].is_trigger);
            assert!(orders[0].is_position_tpsl);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "openOrders",
            "data": { "user": user.to_hex().as_str(), "orders": [] }
        })
        .to_string(),
    ));
    match next_item(&mut orders_s).await {
        HyperliquidWalletUpdate::OpenOrders { orders, .. } => {
            assert!(orders.is_empty());
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let flat_hash_hex = "0x1111111111111111111111111111111111111111111111111111111111111111";
    let nest_hash_hex = "0x2222222222222222222222222222222222222222222222222222222222222222";
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userFundings",
            "data": {
                "isSnapshot": false,
                "user": user.to_hex().as_str(),
                "fundings": [
                    {
                        "time": 1_700_000_000_000i64,
                        "hash": flat_hash_hex,
                        "coin": "BTC",
                        "usdc": "-1.25",
                        "szi": "0.5",
                        "fundingRate": "0.0001"
                    },
                    {
                        "time": 1_700_000_001_000i64,
                        "hash": nest_hash_hex,
                        "delta": { "type": "funding", "coin": "BTC", "usdc": "0.75", "szi": "0.5", "fundingRate": "-0.0001" }
                    },
                    {
                        "time": 1_700_000_002_000i64,
                        "hash": "0xshort",
                        "coin": "BTC",
                        "usdc": "0.25",
                        "szi": "0.5",
                        "fundingRate": "0.0001"
                    }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut fundings_s).await {
        HyperliquidWalletUpdate::UserFundings {
            is_snapshot,
            events,
        } => {
            assert!(!is_snapshot);
            assert_eq!(events.len(), 3);
            assert_eq!(
                events[0].hash,
                Some(EvmTxHash::parse(flat_hash_hex).unwrap())
            );
            assert_eq!(
                events[1].hash,
                Some(EvmTxHash::parse(nest_hash_hex).unwrap())
            );
            assert_eq!(events[2].hash, None);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userTwapSliceFills",
            "data": {
                "isSnapshot": true,
                "user": user.to_hex().as_str(),
                "twapSliceFills": [
                    {
                        "twapId": 12,
                        "fill": {
                            "coin": "BTC", "px": "68000.0", "sz": "0.05", "side": "B",
                            "time": 1_700_000_000_000i64, "startPosition": "0.0", "closedPnl": "0.0",
                            "hash": "0xt", "oid": 33, "crossed": false, "fee": "0.1", "feeToken": "USDC", "tid": 900
                        }
                    }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut twap_s).await {
        HyperliquidWalletUpdate::UserTwapSliceFills { is_snapshot, fills } => {
            assert!(is_snapshot);
            assert_eq!(fills.len(), 1);
            assert_eq!(fills[0].twap_id, 12);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    assert_eq!(extract_ws_channel(r#"{"channel":"bad" "x":1}"#), None);
    assert_eq!(extract_ws_channel(r#"{"channel":"unterminated"#), None);
    assert_eq!(extract_ws_channel(r#"{"channel":123}"#), None);
    assert_eq!(extract_ws_channel(r#"not-an-object"#), None);
    assert_eq!(extract_ws_channel(r#"{"channel":"ok\n"}"#), None);

    let _ = ws.tx.send(MockWsCmd::Close);
    let mut saw_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_gap {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(300), orders_s.recv()).await
        {
            saw_gap = true;
        }
    }
    assert!(saw_gap);

    drop(ch_s);
    drop(spot_s);
    drop(orders_s);
    drop(fundings_s);
    drop(twap_s);
    ctx.ws_pool.close_all();
}

#[tokio::test]
async fn prediction_event_resolved_outcome_and_trades_fault_matrix() {
    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "outcomeMeta" => (
                StatusCode::OK,
                None,
                serde_json::json!({
                    "outcomes": [
                        {
                            "outcome": 70001,
                            "name": "Settled Yes",
                            "description": "",
                            "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                        },
                        {
                            "outcome": 70002,
                            "name": "Child With Expiry",
                            "description": "expiry:20261215-0800",
                            "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                        }
                    ],
                    "questions": [
                        {
                            "question": 701,
                            "name": "Mixed Question",
                            "description": "",
                            "fallbackOutcome": null,
                            "namedOutcomes": [70001, 70002],
                            "settledNamedOutcomes": [70001]
                        }
                    ]
                })
                .to_string(),
            ),
            "outcomeTemplates" => (StatusCode::OK, None, "[]".to_owned()),
            "spotMetaAndAssetCtxs" => (
                StatusCode::OK,
                None,
                serde_json::json!([
                    { "tokens": [], "universe": [] },
                    [
                        { "coin": "#700010", "prevDayPx": "0.50", "markPx": "0.0", "dayNtlVlm": "500" },
                        { "coin": "#700011", "prevDayPx": "0.50", "markPx": "1.0", "dayNtlVlm": "500" },
                        { "coin": "#700020", "prevDayPx": "0.40", "markPx": "0.42", "midPx": "0.43", "dayNtlVlm": "1200" }
                    ]
                ])
                .to_string(),
            ),
            "recentTrades" => {
                let coin = req.get("coin").and_then(|v| v.as_str()).unwrap_or("");
                match coin {
                    "#700010" => (StatusCode::BAD_REQUEST, None, String::new()),
                    "#700011" => (StatusCode::TOO_MANY_REQUESTS, Some("0"), String::new()),
                    _ => (StatusCode::OK, None, "not-json".to_owned()),
                }
            }
            _ => (StatusCode::OK, None, "[]".to_owned()),
        }
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 1000,
            refill_interval: Duration::from_secs(1),
            max_retries: 0,
            base_retry_delay: Duration::from_millis(5),
            max_retry_delay: Duration::from_millis(20),
        },
    );

    let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let q_ref = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("q:701"),
    };
    let detail = adapter.prediction_event(&ctx, q_ref.clone()).await.unwrap();
    assert_eq!(detail.description, None);
    assert_eq!(detail.volume, Some(Decimal::new(2200, 0)));
    assert_eq!(detail.volume_24h, Some(Decimal::new(2200, 0)));
    assert_eq!(detail.end_time, parse_compact_utc("20261215-0800"));
    assert_eq!(detail.markets.len(), 2);

    assert_eq!(detail.markets[0].status, PredictionMarketStatus::Resolved);
    assert!(!detail.markets[0].is_open());
    assert_eq!(detail.markets[0].resolved_outcome.as_deref(), Some("No"));
    assert_eq!(detail.markets[0].description, None);
    assert_eq!(detail.markets[0].legs[0].probability, Some(Decimal::ZERO));
    assert_eq!(detail.markets[0].legs[1].probability, Some(Decimal::ONE));

    assert_eq!(detail.markets[1].status, PredictionMarketStatus::Open);
    assert_eq!(detail.markets[1].resolved_outcome, None);
    assert_eq!(
        detail.markets[1].end_time,
        parse_compact_utc("20261215-0800")
    );
    assert_eq!(
        detail.markets[1].legs[0].probability,
        Some(Decimal::new(43, 2))
    );

    let leg_400 = detail.markets[0].legs[0].leg.clone();
    let leg_429 = detail.markets[0].legs[1].leg.clone();
    let leg_bad_json = detail.markets[1].legs[0].leg.clone();

    assert!(matches!(
        adapter
            .prediction_trades(&ctx, q_ref.clone(), vec![leg_400.clone()], leg_400, 5)
            .await
            .unwrap_err(),
        MarketError::Protocol { .. }
    ));
    assert_eq!(
        adapter
            .prediction_trades(&ctx, q_ref.clone(), vec![leg_429.clone()], leg_429, 5)
            .await
            .unwrap_err(),
        MarketError::RateLimited
    );
    assert!(matches!(
        adapter
            .prediction_trades(&ctx, q_ref, vec![leg_bad_json.clone()], leg_bad_json, 5)
            .await
            .unwrap_err(),
        MarketError::Protocol { .. }
    ));
}

proptest! {
    #[test]
    fn prop_extract_ws_channel_matches_serde_json(
        ws_before in "[ \t\n\r]{0,3}",
        ws_after_brace in "[ \t\n\r]{0,3}",
        ws_before_colon in "[ \t\n\r]{0,2}",
        ws_after_colon in "[ \t\n\r]{0,2}",
        ws_after_val in "[ \t\n\r]{0,2}",
        channel in "[A-Za-z0-9_]{1,20}",
        channel_first in any::<bool>(),
        escaped in any::<bool>(),
        extra_val in any::<i64>(),
    ) {
        let ch_json_str = if escaped {
            format!(r#""a\"b\\{}""#, channel)
        } else {
            format!(r#""{channel}""#)
        };
        let payload = if channel_first {
            format!(
                "{ws_before}{{{ws_after_brace}\"channel\"{ws_before_colon}:{ws_after_colon}{ch_json_str}{ws_after_val},\"data\":{extra_val}}}"
            )
        } else {
            format!(
                "{ws_before}{{{ws_after_brace}\"data\":{extra_val},\"channel\"{ws_before_colon}:{ws_after_colon}{ch_json_str}{ws_after_val}}}"
            )
        };
        let parsed: WsChannelHeader = serde_json::from_str(&payload).unwrap();
        let expected_match = [parsed.channel.as_str()];
        prop_assert!(matches_ws_channel(&payload, &expected_match));
        prop_assert!(!matches_ws_channel(&payload, &["__never_matches__"]));
        if channel_first && !escaped {
            prop_assert_eq!(extract_ws_channel(&payload), Some(channel.as_str()));
        } else {
            prop_assert_eq!(extract_ws_channel(&payload), None);
        }
    }

    #[test]
    fn prop_wire_decimal_and_compact_utc_invariants(
        mantissa in -10_000_000_000i64..=10_000_000_000i64,
        scale in 0u32..=8u32,
        year in 1970i64..=2100i64,
        month in 1u32..=12u32,
        day in 1u32..=28u32,
        hour in 0u32..=23u32,
        minute in 0u32..=59u32,
    ) {
        let dec = Decimal::new(mantissa, scale);
        let json = format!("\"{dec}\"");
        let parsed: WireDecimal = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(parsed.0, dec);

        let compact = format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}");
        let ts = parse_compact_utc(&compact);
        prop_assert!(ts.is_some());
        prop_assert!(ts.unwrap().as_i64() >= 0);
    }

    #[test]
    fn prop_cold_catalog_roundtrip_invariants(
        base in "[A-Z]{2,8}",
        quote in "[A-Z]{2,6}",
        dex in "[a-z]{2,4}",
    ) {
        let index = CatalogIndex::default();
        let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
        let dex_route = VenueRoute::new(VenueId::Hyperliquid, SmolStr::new(format!("perp-dex/{dex}")));

        let perp_listing = index.resolve_listing_for_coin(&base, std::slice::from_ref(&perp_route)).unwrap();
        let perp_wire = index.resolve_wire_coin(&perp_listing).unwrap();
        prop_assert_eq!(perp_wire.as_str(), base.as_str());

        let dex_coin = format!("{dex}:{base}");
        let dex_listing = index.resolve_listing_for_coin(&dex_coin, std::slice::from_ref(&dex_route)).unwrap();
        let dex_wire = index.resolve_wire_coin(&dex_listing).unwrap();
        prop_assert_eq!(dex_wire.as_str(), dex_coin.as_str());

        let spot_coin = format!("{base}/{quote}");
        let spot_listing = index.resolve_listing_for_coin(&spot_coin, std::slice::from_ref(&spot_route)).unwrap();
        let spot_wire = index.resolve_wire_coin(&spot_listing).unwrap();
        prop_assert_eq!(spot_wire.as_str(), spot_coin.as_str());
    }

    #[test]
    fn prop_template_substitution_and_rate_limiter_invariants(
        key in "[a-z]{1,6}",
        val in "[A-Za-z0-9 ]{1,12}",
        attempt in 0u32..32u32,
        retry_after_secs in 0u64..120u64,
        arbitrary in ".*",
    ) {
        let desc = format!("{key}:{val}");
        let kv = parse_kv_description(&desc);
        let rendered = substitute_template(&format!("{{{key}}}"), &kv);
        let expected = if val.trim().is_empty() {
            format!("{{{key}}}")
        } else {
            val.trim().to_owned()
        };
        prop_assert_eq!(rendered.as_str(), expected.as_str());
        let _ = parse_compact_utc(&arbitrary);

        let max_delay = Duration::from_secs(30);
        let limiter = RateLimiter::new(RateLimitConfig {
            capacity: 100,
            refill_interval: Duration::from_secs(1),
            max_retries: 3,
            base_retry_delay: Duration::from_millis(25),
            max_retry_delay: max_delay,
        });
        let backoff = limiter.retry_delay(attempt, None);
        prop_assert!(backoff <= max_delay);
        let header = retry_after_secs.to_string();
        let header_delay = limiter.retry_delay(attempt, Some(&header));
        prop_assert_eq!(header_delay, Duration::from_secs(retry_after_secs).min(max_delay));
    }

    #[test]
    fn prop_next_utc_hour_boundary_invariants(ts_ms in 0i64..=4_102_444_800_000i64) {
        let now = UnixMillis::new(ts_ms).unwrap();
        let next = next_utc_hour_boundary(now).unwrap();
        prop_assert!(next.as_i64() > ts_ms);
        prop_assert_eq!(next.as_i64() % 3_600_000, 0);
        prop_assert!(next.as_i64() - ts_ms <= 3_600_000);
    }
}

#[test]
fn next_utc_hour_boundary_edge_cases() {
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::ZERO),
        UnixMillis::new(3_600_000)
    );
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::new(3_599_999).unwrap()),
        UnixMillis::new(3_600_000)
    );
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::new(3_600_000).unwrap()),
        UnixMillis::new(7_200_000)
    );
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::new(3_600_001).unwrap()),
        UnixMillis::new(7_200_000)
    );
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::new(1_700_000_000_000).unwrap()),
        UnixMillis::new(1_700_002_800_000)
    );
    assert_eq!(
        next_utc_hour_boundary(UnixMillis::new(i64::MAX).unwrap()),
        None
    );
}

#[tokio::test]
async fn all_perp_snapshots_core_perp_dex_delisted_and_rejections() {
    let request_count = Arc::new(AtomicU32::new(0));
    let count_srv = Arc::clone(&request_count);
    let addr = spawn_http_server(move |req| {
        count_srv.fetch_add(1, Ordering::SeqCst);
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        match (kind, dex) {
            ("metaAndAssetCtxs", None) => (
                StatusCode::OK,
                None,
                serde_json::json!([
                    {
                        "universe": [
                            { "name": "BTC", "szDecimals": 5, "isDelisted": false },
                            { "name": "OLD", "szDecimals": 2, "isDelisted": true },
                            { "name": "ETH", "szDecimals": 4, "isDelisted": false },
                            { "name": "ZERO", "szDecimals": 2, "isDelisted": false },
                            { "name": "HUGE", "szDecimals": 2, "isDelisted": false }
                        ]
                    },
                    [
                        {
                            "prevDayPx": "65000.0",
                            "markPx": "68000.5",
                            "midPx": "68001.0",
                            "oraclePx": "68000.0",
                            "dayBaseVlm": "1200",
                            "dayNtlVlm": "81600000",
                            "funding": "0.0000125",
                            "openInterest": "1500.5"
                        },
                        {
                            "prevDayPx": "1.0",
                            "markPx": "1.0",
                            "midPx": "1.0",
                            "oraclePx": "1.0",
                            "dayBaseVlm": "10",
                            "dayNtlVlm": "10",
                            "funding": "0.0001",
                            "openInterest": "100"
                        },
                        {
                            "prevDayPx": "3100.0",
                            "markPx": "3200.25",
                            "midPx": null,
                            "funding": "-0.00005"
                        },
                        {
                            "prevDayPx": "12.0",
                            "markPx": "0",
                            "midPx": "12.5",
                            "funding": null,
                            "openInterest": "200"
                        },
                        {
                            "prevDayPx": "1.0",
                            "markPx": "79228162514264337593543950335",
                            "openInterest": "10"
                        }
                    ]
                ])
                .to_string(),
            ),
            ("metaAndAssetCtxs", Some("xyz")) => (
                StatusCode::OK,
                None,
                serde_json::json!([
                    {
                        "universe": [
                            { "name": "xyz:NVDA", "szDecimals": 2, "isDelisted": false },
                            { "name": "xyz:DEAD", "szDecimals": 2, "isDelisted": true },
                            { "name": "TSLA", "szDecimals": 3, "isDelisted": false }
                        ]
                    },
                    [
                        {
                            "prevDayPx": "140.0",
                            "markPx": "145.0",
                            "midPx": "145.1",
                            "oraclePx": "144.9",
                            "dayBaseVlm": "500",
                            "dayNtlVlm": "72500",
                            "funding": "0.00002",
                            "openInterest": "300"
                        },
                        {
                            "prevDayPx": "10.0",
                            "markPx": "10.0",
                            "funding": "0.0",
                            "openInterest": "1"
                        },
                        {
                            "prevDayPx": "250.0",
                            "markPx": "255.0",
                            "dayBaseVlm": "100",
                            "dayNtlVlm": "25500",
                            "funding": "-0.00001",
                            "openInterest": "40"
                        }
                    ]
                ])
                .to_string(),
            ),
            _ => (StatusCode::BAD_REQUEST, None, String::new()),
        }
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let snaps = adapter
        .all_perp_snapshots(&ctx, core_perp.clone())
        .await
        .unwrap();
    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(snaps.len(), 4);
    assert!(
        snaps
            .iter()
            .all(|s| s.listing.symbol.as_str() != "OLD/USDC:USDC")
    );

    let btc = &snaps[0];
    assert_eq!(
        btc.listing,
        ListingKey::new(core_perp.clone(), "BTC/USDC:USDC")
    );
    assert_eq!(btc.open, Decimal::new(650000, 1));
    assert_eq!(btc.high, None);
    assert_eq!(btc.low, None);
    assert_eq!(btc.last, Decimal::new(680010, 1));
    assert_eq!(btc.volume, Decimal::new(1200, 0));
    assert_eq!(btc.quote_volume, Some(Decimal::new(81600000, 0)));
    assert_eq!(btc.mark_price, Some(Decimal::new(680005, 1)));
    assert_eq!(btc.index_price, Some(Decimal::new(680000, 1)));
    assert_eq!(btc.funding_rate, Some(Decimal::new(125, 7)));
    assert_eq!(btc.funding_interval_hours, Some(1));
    assert_eq!(btc.next_funding_time, next_utc_hour_boundary(btc.timestamp));
    assert_eq!(btc.open_interest, Some(Decimal::new(15005, 1)));
    assert_eq!(
        btc.open_interest_notional,
        Some(Decimal::new(15005, 1) * Decimal::new(680005, 1))
    );

    let eth = &snaps[1];
    assert_eq!(
        eth.listing,
        ListingKey::new(core_perp.clone(), "ETH/USDC:USDC")
    );
    assert_eq!(eth.open, Decimal::new(31000, 1));
    assert_eq!(eth.last, Decimal::new(320025, 2));
    assert_eq!(eth.volume, Decimal::ZERO);
    assert_eq!(eth.quote_volume, None);
    assert_eq!(eth.mark_price, Some(Decimal::new(320025, 2)));
    assert_eq!(eth.index_price, None);
    assert_eq!(eth.funding_rate, Some(Decimal::new(-5, 5)));
    assert_eq!(eth.funding_interval_hours, Some(1));
    assert_eq!(eth.next_funding_time, btc.next_funding_time);
    assert_eq!(eth.open_interest, None);
    assert_eq!(eth.open_interest_notional, None);

    let zero = &snaps[2];
    assert_eq!(
        zero.listing,
        ListingKey::new(core_perp.clone(), "ZERO/USDC:USDC")
    );
    assert_eq!(zero.last, Decimal::new(125, 1));
    assert_eq!(zero.mark_price, Some(Decimal::ZERO));
    assert_eq!(zero.funding_rate, None);
    assert_eq!(zero.open_interest, Some(Decimal::new(200, 0)));
    assert_eq!(zero.open_interest_notional, Some(Decimal::new(25000, 1)));

    let huge = &snaps[3];
    assert_eq!(huge.listing, ListingKey::new(core_perp, "HUGE/USDC:USDC"));
    assert_eq!(huge.open_interest, Some(Decimal::new(10, 0)));
    assert_eq!(huge.open_interest_notional, None);

    let perp_dex = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let dex_snaps = adapter
        .all_perp_snapshots(&ctx, perp_dex.clone())
        .await
        .unwrap();
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    assert_eq!(dex_snaps.len(), 2);
    assert_eq!(
        dex_snaps[0].listing,
        ListingKey::new(perp_dex.clone(), "NVDA/USDC:USDC")
    );
    assert_eq!(dex_snaps[0].funding_rate, Some(Decimal::new(2, 5)));
    assert_eq!(dex_snaps[0].funding_interval_hours, Some(1));
    assert_eq!(dex_snaps[0].open_interest, Some(Decimal::new(300, 0)));
    assert_eq!(
        dex_snaps[0].open_interest_notional,
        Some(Decimal::new(435000, 1))
    );
    assert_eq!(
        dex_snaps[1].listing,
        ListingKey::new(perp_dex, "TSLA/USDC:USDC")
    );
    assert_eq!(dex_snaps[1].last, Decimal::new(2550, 1));
    assert_eq!(dex_snaps[1].funding_rate, Some(Decimal::new(-1, 5)));
    assert_eq!(dex_snaps[1].open_interest, Some(Decimal::new(40, 0)));
    assert_eq!(
        dex_snaps[1].open_interest_notional,
        Some(Decimal::new(102000, 1))
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let outcome_core = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let outcome_venue = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-venue/out");
    for rejected in [spot_route, outcome_core, outcome_venue] {
        let err = adapter
            .all_perp_snapshots(&ctx, rejected.clone())
            .await
            .unwrap_err();
        assert_eq!(
            err,
            MarketError::unsupported_capability(rejected, CapabilityId::PerpSnapshots)
        );
    }

    let bad_venue = VenueRoute::new_static(VenueId::Binance, "usd-m-perp");
    let bad_scope = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/INVALID");
    assert!(matches!(
        adapter
            .all_perp_snapshots(&ctx, bad_venue)
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert!(matches!(
        adapter
            .all_perp_snapshots(&ctx, bad_scope)
            .await
            .unwrap_err(),
        MarketError::InvalidRequest { .. }
    ));
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn gate2_probe_multi_outcome_vs_standalone_trades_and_overflow() {
    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match kind {
            "outcomeMeta" => (
                StatusCode::OK,
                None,
                serde_json::json!({
                    "outcomes": [
                        { "outcome": 80001, "name": "Team A", "description": "", "sideSpecs": [{ "name": "Yes" }, { "name": "No" }] },
                        { "outcome": 80002, "name": "Standalone", "description": "expiry:20261231-2359", "sideSpecs": [{ "name": "Yes" }, { "name": "No" }] }
                    ],
                    "questions": [
                        {
                            "question": 801,
                            "name": "Multi Winner",
                            "description": "",
                            "fallbackOutcome": null,
                            "namedOutcomes": [80001],
                            "settledNamedOutcomes": []
                        }
                    ]
                })
                .to_string(),
            ),
            "outcomeTemplates" => (StatusCode::OK, None, "[]".to_owned()),
            "spotMetaAndAssetCtxs" => (
                StatusCode::OK,
                None,
                serde_json::json!([
                    { "tokens": [], "universe": [] },
                    [
                        { "coin": "#800010", "prevDayPx": "0.50", "markPx": "0.52", "midPx": "0.53", "dayNtlVlm": "500" },
                        { "coin": "#800011", "prevDayPx": "0.50", "markPx": "0.48", "midPx": "0.47", "dayNtlVlm": "500" },
                        { "coin": "#800020", "prevDayPx": "0.60", "markPx": "0.61", "dayNtlVlm": "200" }
                    ]
                ])
                .to_string(),
            ),
            "recentTrades" => {
                let coin = req.get("coin").and_then(|v| v.as_str()).unwrap_or("");
                (
                    StatusCode::OK,
                    None,
                    serde_json::json!([
                        { "coin": coin, "side": "B", "px": "0.53", "sz": "10", "time": 1_700_000_000_000i64, "tid": 1 },
                        { "coin": coin, "side": "A", "px": "79228162514264337593543950335", "sz": "10", "time": 1_700_000_000_100i64, "tid": 2 }
                    ])
                    .to_string(),
                )
            }
            _ => (StatusCode::OK, None, "[]".to_owned()),
        }
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let q_ev = PredictionEventRef {
        route: route.clone(),
        event_id: SmolStr::new_static("q:801"),
    };
    let o_ev = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("o:80002"),
    };
    let q_detail = adapter.prediction_event(&ctx, q_ev.clone()).await.unwrap();
    let o_detail = adapter.prediction_event(&ctx, o_ev.clone()).await.unwrap();

    assert_eq!(q_detail.markets[0].legs[1].leg.leg_id.as_str(), "800011");
    assert_eq!(o_detail.markets[0].legs[0].leg.leg_id.as_str(), "800020");

    let q_no_leg = q_detail.markets[0].legs[1].leg.clone();
    let q_trades = adapter
        .prediction_trades(&ctx, q_ev, vec![q_no_leg.clone()], q_no_leg, 10)
        .await
        .unwrap();
    assert_eq!(q_trades.len(), 2);
    assert_eq!(q_trades[0].notional, Decimal::new(530, 2));
    assert_eq!(q_trades[1].notional, Decimal::ZERO);

    let o_yes_leg = o_detail.markets[0].legs[0].leg.clone();
    let o_trades = adapter
        .prediction_trades(&ctx, o_ev, vec![o_yes_leg.clone()], o_yes_leg, 1)
        .await
        .unwrap();
    assert_eq!(o_trades.len(), 1);
    assert_eq!(o_trades[0].side, TradeSide::Buy);
}

#[tokio::test]
async fn ws_topic_refcounting_unsub_and_active_stream_keepalive() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;

    let ctx = build_venue_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(3),
    });
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_millis(45),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let btc = ListingKey::new(perp_route.clone(), "BTC/USDC:USDC");

    let mut fast1 = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route.clone()])
        .await
        .unwrap();
    let mut fast2 = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route])
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(40)).await;
    let sub_count = ws
        .received
        .lock()
        .iter()
        .filter(|m| m.contains(r#""method":"subscribe""#) && m.contains(r#""fastAssetCtxs""#))
        .count();
    assert_eq!(sub_count, 1);

    let b64_1 = deflate_b64(r#"{"BTC":{"markPx":"68000.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_1 }).to_string(),
    ));
    let _ = next_item(&mut fast1).await;
    let _ = next_item(&mut fast2).await;

    drop(fast1);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let unsub_after_first_drop = ws
        .received
        .lock()
        .iter()
        .filter(|m| m.contains(r#""method":"unsubscribe""#) && m.contains(r#""fastAssetCtxs""#))
        .count();
    assert_eq!(unsub_after_first_drop, 0);

    let b64_2 = deflate_b64(r#"{"BTC":{"markPx":"68050.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_2 }).to_string(),
    ));
    match next_item(&mut fast2).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(680500, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    drop(fast2);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw_unsub = false;
    while tokio::time::Instant::now() < deadline {
        if ws
            .received
            .lock()
            .iter()
            .any(|m| m.contains(r#""method":"unsubscribe""#) && m.contains(r#""fastAssetCtxs""#))
        {
            saw_unsub = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(saw_unsub);

    ws.received.lock().clear();
    let mut ob_s = adapter.subscribe_order_book(&ctx, btc, 5).await.unwrap();
    for i in 0..14u64 {
        let _ = ws.tx.send(MockWsCmd::Text(
            serde_json::json!({
                "channel": "l2Book",
                "data": {
                    "coin": "BTC",
                    "time": 1_700_000_000_000i64 + (i as i64) * 10,
                    "levels": [
                        [{ "px": "68000.0", "sz": "1.0" }],
                        [{ "px": "68001.0", "sz": "1.0" }]
                    ]
                }
            })
            .to_string(),
        ));
        tokio::time::sleep(Duration::from_millis(12)).await;
    }
    let _ = next_item(&mut ob_s).await;
    assert!(
        ws.received
            .lock()
            .iter()
            .any(|m| m.contains(r#""method":"ping""#))
    );
    drop(ob_s);
    ctx.ws_pool.close_all();
}

#[tokio::test]
async fn rate_limiter_gcra_fairness_cancel_refund_penalize_and_max_interval() {
    let extreme = RateLimiter::new(RateLimitConfig {
        capacity: 0,
        refill_interval: Duration::MAX,
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(20),
    });
    let cancel = CancellationToken::new();
    extreme.acquire(0, &cancel).await.unwrap();
    extreme.acquire(1, &cancel).await.unwrap();

    let refund_limiter = Arc::new(RateLimiter::new(RateLimitConfig {
        capacity: 10,
        refill_interval: Duration::from_millis(1000),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(50),
    }));
    refund_limiter.acquire(10, &cancel).await.unwrap();
    let cancel_heavy = CancellationToken::new();
    let lim_bg = Arc::clone(&refund_limiter);
    let cancel_bg = cancel_heavy.clone();
    let handle = tokio::spawn(async move { lim_bg.acquire(10, &cancel_bg).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    cancel_heavy.cancel();
    assert_eq!(handle.await.unwrap(), Err(MarketError::Cancelled));

    let t0 = tokio::time::Instant::now();
    refund_limiter.acquire(1, &cancel).await.unwrap();
    assert!(t0.elapsed() < Duration::from_millis(500));

    let fair_limiter = Arc::new(RateLimiter::new(RateLimitConfig {
        capacity: 20,
        refill_interval: Duration::from_millis(120),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(50),
    }));
    fair_limiter.acquire(20, &cancel).await.unwrap();
    let heavy_lim = Arc::clone(&fair_limiter);
    let heavy_cancel = cancel.clone();
    let heavy_task = tokio::spawn(async move { heavy_lim.acquire(20, &heavy_cancel).await });
    let mut light_tasks = Vec::new();
    for _ in 0..5 {
        let lim = Arc::clone(&fair_limiter);
        let c = cancel.clone();
        light_tasks.push(tokio::spawn(async move { lim.acquire(2, &c).await }));
    }
    tokio::time::timeout(Duration::from_secs(2), heavy_task)
        .await
        .expect("heavy request must not starve")
        .unwrap()
        .unwrap();
    for t in light_tasks {
        t.await.unwrap().unwrap();
    }

    let pen_limiter = RateLimiter::new(RateLimitConfig {
        capacity: 100,
        refill_interval: Duration::from_millis(100),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(50),
    });
    pen_limiter.penalize_for(Duration::from_millis(60));
    let t_pen = tokio::time::Instant::now();
    pen_limiter.acquire(1, &cancel).await.unwrap();
    assert!(t_pen.elapsed() >= Duration::from_millis(40));
}

#[tokio::test]
async fn wallet_edge_cases_dex_unprefixed_self_trade_ledger_multiplicity_and_transfers() {
    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let user_hex = user.to_hex();
    let fills_page = Arc::new(AtomicU32::new(0));
    let ledger_page = Arc::new(AtomicU32::new(0));
    let fp_srv = Arc::clone(&fills_page);
    let lp_srv = Arc::clone(&ledger_page);

    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match kind {
            "clearinghouseState" if dex == Some("xyz") => serde_json::json!({
                "assetPositions": [
                    {
                        "position": {
                            "coin": "NVDA",
                            "szi": "-5.0",
                            "entryPx": "150.0",
                            "positionValue": "-725.0",
                            "unrealizedPnl": "25.0"
                        }
                    }
                ]
            })
            .to_string(),
            "userFillsByTime" => {
                let n = fp_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let mut batch: Vec<serde_json::Value> = (0..1_998)
                        .map(|i| {
                            serde_json::json!({
                                "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                                "time": 1_700_000_000_000i64 + i as i64, "startPosition": "0.0",
                                "closedPnl": "0.0", "hash": "", "oid": i as u64, "crossed": false,
                                "fee": "0.01", "feeToken": "USDC", "tid": i as u64
                            })
                        })
                        .collect();
                    batch.push(serde_json::json!({
                        "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "B",
                        "time": 1_700_000_002_000i64, "startPosition": "0.0",
                        "closedPnl": "0.0", "hash": "", "oid": 9001, "crossed": true,
                        "fee": "0.01", "feeToken": "USDC", "tid": 777_777
                    }));
                    batch.push(serde_json::json!({
                        "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "A",
                        "time": 1_700_000_002_000i64, "startPosition": "0.1",
                        "closedPnl": "0.0", "hash": "", "oid": 9002, "crossed": false,
                        "fee": "0.01", "feeToken": "USDC", "tid": 777_777
                    }));
                    serde_json::to_string(&batch).unwrap()
                } else {
                    serde_json::json!([
                        {
                            "coin": "BTC", "px": "67000.0", "sz": "0.1", "side": "A",
                            "time": 1_700_000_002_000i64, "startPosition": "0.1",
                            "closedPnl": "0.0", "hash": "", "oid": 9002, "crossed": false,
                            "fee": "0.01", "feeToken": "USDC", "tid": 777_777
                        },
                        {
                            "coin": "BTC", "px": "67100.0", "sz": "0.2", "side": "B",
                            "time": 1_700_000_002_500i64, "startPosition": "0.0",
                            "closedPnl": "0.0", "hash": "", "oid": 9003, "crossed": true,
                            "fee": "0.01", "feeToken": "USDC", "tid": 777_778
                        }
                    ])
                    .to_string()
                }
            }
            "userNonFundingLedgerUpdates" => {
                let n = lp_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let mut batch: Vec<serde_json::Value> = (0..1_998)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_700_000_000_000i64 + i as i64,
                                "hash": "",
                                "delta": { "type": "deposit", "usdc": "1.0" }
                            })
                        })
                        .collect();
                    batch.push(serde_json::json!({
                        "time": 1_700_000_005_000i64,
                        "hash": "",
                        "delta": { "type": "deposit", "usdc": "10.0" }
                    }));
                    batch.push(serde_json::json!({
                        "time": 1_700_000_005_000i64,
                        "hash": "",
                        "delta": { "type": "deposit", "usdc": "10.0" }
                    }));
                    serde_json::to_string(&batch).unwrap()
                } else {
                    serde_json::json!([
                        {
                            "time": 1_700_000_005_000i64,
                            "hash": "",
                            "delta": { "type": "deposit", "usdc": "10.0" }
                        },
                        {
                            "time": 1_700_000_005_000i64,
                            "hash": "",
                            "delta": { "type": "deposit", "usdc": "10.0" }
                        },
                        {
                            "time": 1_700_000_005_000i64,
                            "hash": "",
                            "delta": { "type": "deposit", "usdc": "10.0" }
                        }
                    ])
                    .to_string()
                }
            }
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");

    let dex_st = adapter
        .perpetual_state(&ctx, dex_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(dex_st.positions.len(), 1);
    assert_eq!(
        dex_st.positions[0].listing,
        ListingKey::new(dex_route.clone(), "NVDA/USDC:USDC")
    );
    assert_eq!(dex_st.positions[0].mark_price, Some(Decimal::new(145, 0)));

    let fills = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            UnixMillis::new(1_700_000_010_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fills.items.len(), 2_001);
    let self_trades: Vec<_> = fills.items.iter().filter(|f| f.tid == 777_777).collect();
    assert_eq!(self_trades.len(), 2);

    let ledger = adapter
        .user_ledger(
            &ctx,
            vec![perp_route],
            user,
            UnixMillis::new(1_700_000_000_000).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(ledger.items.len(), 2_001);
    let at_boundary = ledger
        .items
        .iter()
        .filter(|e| e.timestamp == UnixMillis::new(1_700_000_005_000).unwrap())
        .count();
    assert_eq!(at_boundary, 3);

    let core_raw: WireClearinghouseState = serde_json::from_str(
        r#"{"marginSummary":{"accountValue":"9999.0"},"assetPositions":[{"position":{"coin":"BTC","szi":"1.0","unrealizedPnl":"5.0"}}]}"#,
    )
    .unwrap();
    let dex_raw: WireClearinghouseState = serde_json::from_str(
        r#"{"marginSummary":{"accountValue":"200.0"},"assetPositions":[{"position":{"coin":"NVDA","szi":"2.0","unrealizedPnl":"1.0"}}]}"#,
    )
    .unwrap();
    let idx = CatalogIndex::default();
    let dex_only = convert_all_dexs_clearinghouse_state(
        &idx,
        std::slice::from_ref(&dex_route),
        &[
            (SmolStr::new_static(""), core_raw),
            (SmolStr::new_static("xyz"), dex_raw),
        ],
    );
    assert_eq!(dex_only.margin_summary.account_value, Decimal::ZERO);
    assert_eq!(dex_only.positions.len(), 1);
    assert_eq!(dex_only.positions[0].listing.route, dex_route);

    let self_xfer: WireLedgerDelta = serde_json::from_value(serde_json::json!({
        "type": "spotTransfer",
        "user": user_hex.as_str(),
        "destination": user_hex.as_str()
    }))
    .unwrap();
    assert_eq!(derive_transfer_direction(user, &self_xfer), None);

    let usd_to_perp: WireLedgerDelta = serde_json::from_value(serde_json::json!({
        "type": "usdClassTransfer",
        "toPerp": true
    }))
    .unwrap();
    assert_eq!(
        derive_transfer_direction(user, &usd_to_perp),
        Some(HyperliquidTransferDirection::Incoming)
    );

    let usd_to_spot: WireLedgerDelta = serde_json::from_value(serde_json::json!({
        "type": "usdClassTransfer",
        "toPerp": false
    }))
    .unwrap();
    assert_eq!(
        derive_transfer_direction(user, &usd_to_spot),
        Some(HyperliquidTransferDirection::Outgoing)
    );

    let vault_dep: WireLedgerDelta = serde_json::from_value(serde_json::json!({
        "type": "vaultDeposit"
    }))
    .unwrap();
    assert_eq!(
        derive_transfer_direction(user, &vault_dep),
        Some(HyperliquidTransferDirection::Outgoing)
    );

    let rewards: WireLedgerDelta = serde_json::from_value(serde_json::json!({
        "type": "rewardsClaim"
    }))
    .unwrap();
    assert_eq!(
        derive_transfer_direction(user, &rewards),
        Some(HyperliquidTransferDirection::Incoming)
    );

    assert_eq!(parse_opt_tx_hash(""), None);
    assert_eq!(parse_opt_tx_hash("0x1234"), None);
    assert!(
        parse_opt_tx_hash("0xABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
            .is_some()
    );
}

#[tokio::test]
async fn load_catalog_vs_disconnect_race_and_market_feed_edge_cases() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let gate_srv = Arc::clone(&gate);
    let started_srv = Arc::clone(&started);
    let block_meta = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let block_srv = Arc::clone(&block_meta);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();
    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let g = Arc::clone(&gate_srv);
            let s = Arc::clone(&started_srv);
            let b = Arc::clone(&block_srv);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let g = Arc::clone(&g);
                            let s = Arc::clone(&s);
                            let b = Arc::clone(&b);
                            async move {
                                let bytes = read_incoming_body(req.into_body()).await;
                                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                                    .unwrap_or(serde_json::Value::Null);
                                let kind =
                                    parsed.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                let dex = parsed.get("dex").and_then(|v| v.as_str());
                                if kind == "meta"
                                    && dex.is_none()
                                    && b.swap(false, Ordering::SeqCst)
                                {
                                    s.notify_one();
                                    g.notified().await;
                                }
                                let body = if let Some(cat) = mock_catalog_response(&parsed) {
                                    cat
                                } else {
                                    match kind {
                                        "candleSnapshot" => serde_json::json!([
                                            { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": "BTC", "i": "1m", "o": "100", "h": "101", "l": "99", "c": "100.5", "v": "1" },
                                            { "t": 1_700_000_060_000i64, "T": 1_700_000_119_999i64, "s": "BTC", "i": "1m", "o": "100", "h": "102", "l": "99", "c": "101.5", "v": "2" },
                                            { "t": 1_700_000_000_000i64, "T": 1_700_000_059_999i64, "s": "BTC", "i": "1m", "o": "98", "h": "100", "l": "97", "c": "100", "v": "1" }
                                        ])
                                        .to_string(),
                                        "l2Book" => serde_json::json!({
                                            "coin": "BTC",
                                            "time": 1_700_000_500_000i64,
                                            "levels": [
                                                [
                                                    { "px": "0.0", "sz": "5.0" },
                                                    { "px": "99.5", "sz": "0.0" },
                                                    { "px": "-1.0", "sz": "2.0" },
                                                    { "px": "99.0", "sz": "10.0" }
                                                ],
                                                [
                                                    { "px": "100.5", "sz": "-3.0" },
                                                    { "px": "101.0", "sz": "4.0" }
                                                ]
                                            ]
                                        })
                                        .to_string(),
                                        "metaAndAssetCtxs" if dex == Some("xyz") => {
                                            serde_json::json!([
                                                { "universe": [{ "name": "xyz:NVDA", "szDecimals": 2 }] },
                                                [{ "prevDayPx": "140.0", "markPx": "145.0", "midPx": "145.2" }]
                                            ])
                                            .to_string()
                                        }
                                        "metaAndAssetCtxs" => serde_json::json!([
                                            { "universe": [{ "name": "BTC", "szDecimals": 5 }] },
                                            [{ "prevDayPx": "65000.0", "markPx": "68000.0", "midPx": "68001.0" }]
                                        ])
                                        .to_string(),
                                        "spotMetaAndAssetCtxs" => serde_json::json!([
                                            {
                                                "tokens": [
                                                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                                                    { "name": "HYPE", "szDecimals": 2, "index": 150 }
                                                ],
                                                "universe": [
                                                    { "tokens": [150, 0], "name": "@107", "index": 107 }
                                                ]
                                            },
                                            [
                                                { "coin": "@107", "prevDayPx": "20.0", "markPx": "22.5", "midPx": "22.6" },
                                                { "coin": "#300110", "prevDayPx": "0.50", "markPx": "0.61", "midPx": "0.62" }
                                            ]
                                        ])
                                        .to_string(),
                                        _ => "[]".to_owned(),
                                    }
                                };
                                Ok::<_, hyper::Error>(
                                    Response::builder().status(StatusCode::OK).body(body).unwrap(),
                                )
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = Arc::new(HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    ));

    let adapter_load = Arc::clone(&adapter);
    let ctx_load = ctx.clone();
    let load_task = tokio::spawn(async move {
        adapter_load
            .load_catalog(&ctx_load, &CancellationToken::new())
            .await
    });
    started.notified().await;
    adapter.disconnect();
    gate.notify_one();
    assert_eq!(
        load_task.await.unwrap().unwrap_err(),
        MarketError::Cancelled
    );

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    assert!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("@107", std::slice::from_ref(&spot_route))
            .is_none()
    );

    let hype = ListingKey::new(spot_route.clone(), "HYPE/USDC");
    let cold_hype_ticker = adapter.ticker(&ctx, hype.clone()).await.unwrap();
    assert_eq!(cold_hype_ticker.last, Decimal::new(226, 1));

    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);

    let btc = ListingKey::new(perp_route, "BTC/USDC:USDC");
    let nvda = ListingKey::new(dex_route.clone(), "NVDA/USDC:USDC");
    let outcome = ListingKey::new(out_route.clone(), "BTC > 74456 (Yes)");

    let dedup_candles = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: btc.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: UnixMillis::new(1_700_000_200_000),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(dedup_candles.len(), 2);

    let book_full = adapter.order_book(&ctx, btc, 0).await.unwrap();
    assert_eq!(book_full.bids.len(), 1);
    assert_eq!(book_full.bids[0].price, Decimal::new(990, 1));
    assert_eq!(book_full.asks.len(), 1);
    assert_eq!(book_full.asks[0].price, Decimal::new(1010, 1));

    assert_eq!(
        adapter.ticker(&ctx, nvda).await.unwrap().last,
        Decimal::new(1452, 1)
    );
    assert_eq!(
        adapter.ticker(&ctx, hype).await.unwrap().last,
        Decimal::new(226, 1)
    );
    assert_eq!(
        adapter.ticker(&ctx, outcome).await.unwrap().last,
        Decimal::new(62, 2)
    );
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(dex_route, "MISSING/USDC:USDC"))
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(_)
    ));
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(spot_route, "MISSING/USDC"))
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(_)
    ));
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(out_route, "Missing Outcome (Yes)"))
            .await
            .unwrap_err(),
        MarketError::ListingNotFound(_)
    ));
}

#[tokio::test]
async fn prediction_volume_parity_overflow_and_dedup() {
    assert_eq!(encode_outcome_leg_id(30011, 0), Some(300110));
    assert_eq!(encode_outcome_leg_id(u64::MAX, 0), None);
    assert_eq!(encode_outcome_leg_id(u64::MAX / 10, 9), None);

    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let body = match kind {
            "outcomeMeta" => serde_json::json!({
                "outcomes": [
                    {
                        "outcome": 90001,
                        "name": "Market A",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": 90002,
                        "name": "Overflow Market",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    },
                    {
                        "outcome": u64::MAX,
                        "name": "Huge ID Market",
                        "description": "",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }]
                    }
                ],
                "questions": [
                    {
                        "question": 901,
                        "name": "Dup Fallback Question",
                        "description": "",
                        "fallbackOutcome": 90001,
                        "namedOutcomes": [90001, 90002],
                        "settledNamedOutcomes": []
                    }
                ]
            })
            .to_string(),
            "outcomeTemplates" => "[]".to_owned(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                { "tokens": [], "universe": [] },
                [
                    { "coin": "#900010", "prevDayPx": "0.5", "markPx": "0.6", "dayNtlVlm": "400" },
                    { "coin": "#900011", "prevDayPx": "0.5", "markPx": "0.4", "dayNtlVlm": "600" },
                    { "coin": "#900020", "prevDayPx": "0.5", "markPx": "0.5", "dayNtlVlm": "79228162514264337593543950335" },
                    { "coin": "#900021", "prevDayPx": "0.5", "markPx": "0.5", "dayNtlVlm": "100" }
                ]
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: Some(SmolStr::new_static("dup fallback")),
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].options.len(), 2);
    assert_eq!(page.events[0].volume, Some(Decimal::MAX));

    let detail = adapter
        .prediction_event(&ctx, page.events[0].event.clone())
        .await
        .unwrap();
    assert_eq!(detail.markets.len(), 2);
    assert_eq!(detail.markets[0].volume, Some(Decimal::new(1000, 0)));
    assert_eq!(detail.volume, page.events[0].volume);
}

#[tokio::test]
async fn ws_single_pass_filters_fast_ctx_decode_gap_and_single_dex_open_orders() {
    assert_eq!(
        decode_ws_channel::<u64>(r#"{"data":42,"channel":"num"}"#, &["num"]),
        Some(42)
    );
    assert_eq!(
        decode_ws_channel::<u64>(r#"{"data":42,"channel":"other"}"#, &["num"]),
        None
    );
    assert_eq!(
        decode_ws_channel_borrowed_str(
            r#"{"data":"abc","channel":"fastAssetCtxs"}"#,
            &["fastAssetCtxs"]
        )
        .as_deref(),
        Some("abc")
    );
    assert_eq!(
        decode_ws_channel_borrowed_str(r#"{"data":"abc","channel":"other"}"#, &["fastAssetCtxs"]),
        None
    );

    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: PredictionEventRef {
                route: out_route,
                event_id: SmolStr::new_static("o:30011"),
            },
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let targets = vec![(SmolStr::new_static("#300110"), leg)];
    let non_first_mids = decode_ws_all_mids_for_targets(
        r##"{"data":{"mids":{"#300110":"0.42","OTHER":"1.0"}},"channel":"allMids"}"##,
        &targets,
        UnixMillis::ZERO,
    )
    .unwrap();
    assert_eq!(non_first_mids.len(), 1);
    assert_eq!(non_first_mids[0].points[0].probability, Decimal::new(42, 2));
    assert!(
        decode_ws_all_mids_for_targets(
            r#"{"data":{"mids":{}},"channel":"wrong"}"#,
            &targets,
            UnixMillis::ZERO,
        )
        .is_none()
    );

    assert_eq!(
        extract_ws_data_str_field(
            r#"{"channel":"l2Book","data":{"coin":"BTC","time":1}}"#,
            "coin"
        ),
        Some("BTC")
    );
    assert_eq!(
        extract_ws_data_str_field(
            r#"{"channel":"l2Book","data":{"time":1,"coin":"BTC"}}"#,
            "coin"
        ),
        Some("BTC")
    );
    assert_eq!(
        extract_ws_data_str_field(
            r#"{"channel":"l2Book","data":{"levels":[],"coin":"BTC"}}"#,
            "coin"
        ),
        None
    );
    assert!(ws_filter_channel_and_coin(
        r#"{"channel":"l2Book","data":{"coin":"BTC"}}"#,
        &["l2Book"],
        "coin",
        "BTC"
    ));
    assert!(!ws_filter_channel_and_coin(
        r#"{"channel":"l2Book","data":{"coin":"ETH"}}"#,
        &["l2Book"],
        "coin",
        "BTC"
    ));
    assert!(ws_filter_channel_and_coin(
        r#"{"channel":"l2Book","data":{"coin":"\u0042TC"}}"#,
        &["l2Book"],
        "coin",
        "BTC"
    ));

    let u_hex = "0x1111111111111111111111111111111111111111";
    assert!(ws_filter_channel_and_user(
        &format!(r#"{{"channel":"userFills","data":{{"fills":[],"user":"{u_hex}"}}}}"#),
        &["userFills"],
        u_hex,
        false
    ));
    assert!(!ws_filter_channel_and_user(
        r#"{"channel":"userFills","data":{"fills":[],"user":"0x2222222222222222222222222222222222222222"}}"#,
        &["userFills"],
        u_hex,
        false
    ));
    assert!(ws_filter_channel_and_user(
        r#"{"channel":"spotState","data":{"balances":[]}}"#,
        &["spotState"],
        u_hex,
        true
    ));
    assert!(ws_filter_open_orders(
        &format!(
            r#"{{"channel":"openOrders","data":{{"user":"{u_hex}","dex":"xyz","orders":[]}}}}"#
        ),
        u_hex,
        Some("xyz")
    ));
    assert!(!ws_filter_open_orders(
        &format!(
            r#"{{"channel":"openOrders","data":{{"user":"{u_hex}","dex":"xyz","orders":[]}}}}"#
        ),
        u_hex,
        None
    ));
    assert!(!ws_filter_open_orders(
        &format!(r#"{{"channel":"openOrders","data":{{"user":"{u_hex}","orders":[]}}}}"#),
        u_hex,
        Some("xyz")
    ));

    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_secs(10),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let user = EvmAddress::parse(u_hex).unwrap();
    let mut single_orders = adapter
        .subscribe_open_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "openOrders",
            "data": {
                "dex": "",
                "user": u_hex,
                "orders": [
                    {
                        "coin": "@107",
                        "side": "B",
                        "limitPx": "22.0",
                        "sz": "1.0",
                        "origSz": "1.0",
                        "oid": 700,
                        "timestamp": 1_700_000_000_000i64,
                        "orderType": "Limit",
                        "reduceOnly": false,
                        "isTrigger": false,
                        "isPositionTpsl": false
                    }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut single_orders).await {
        HyperliquidWalletUpdate::OpenOrders {
            dex,
            is_snapshot,
            orders,
            ..
        } => {
            assert!(dex.is_none());
            assert!(is_snapshot);
            assert!(orders.is_empty());
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let mut fast_s = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route])
        .await
        .unwrap();
    let b64_ok = deflate_b64(r#"{"BTC":{"markPx":"68000.0","midPx":"68001.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_ok }).to_string(),
    ));
    let _ = next_item(&mut fast_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": "!!!corrupt!!!" }).to_string(),
    ));
    let mut saw_decode_gap = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::GapDetected)) =
            tokio::time::timeout(Duration::from_millis(300), fast_s.recv()).await
        {
            saw_decode_gap = true;
            break;
        }
    }
    assert!(saw_decode_gap);

    let b64_after = deflate_b64(r#"{"BTC":{"midPx":"68050.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_after }).to_string(),
    ));
    match next_item(&mut fast_s).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts[0].mark_price, None);
            assert_eq!(contexts[0].mid_price, Some(Decimal::new(680500, 1)));
        }
        other => panic!("unexpected update: {other:?}"),
    }

    drop(single_orders);
    drop(fast_s);
    ctx.ws_pool.close_all();
}

#[test]
fn perf_module_helpers_exercise() {
    let mut runner = BenchFastCtxRunner::default();
    assert_eq!(runner.apply_ws_frame(r#"{"channel":"pong"}"#), 0);
    let b64_1 = deflate_b64(r#"{"BTC":{"markPx":"68000.0","midPx":"68001.0"}}"#);
    let f1 = serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_1 }).to_string();
    assert_eq!(runner.apply_ws_frame(&f1), 1);
    let b64_2 = deflate_b64(r#"{"BTC":{"markPx":null,"midPx":"bad"}}"#);
    let f2 = serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_2 }).to_string();
    assert_eq!(runner.apply_ws_frame(&f2), 1);
    let b64_3 = deflate_b64(r#"{"BTC":{"midPx":null}}"#);
    let f3 = serde_json::json!({ "channel": "fastAssetCtxs", "data": b64_3 }).to_string();
    assert_eq!(runner.apply_ws_frame(&f3), 1);

    let frames = [
        r#"{"channel":"l2Book","data":{"coin":"BTC"}}"#,
        r#"{"channel":"trades","data":[{"coin":"BTC"}]}"#,
        r#"{"channel":"activeAssetCtx","data":{"coin":"BTC"}}"#,
        r#"{"channel":"candle","data":{"s":"BTC"}}"#,
        r#"{"channel":"pong"}"#,
    ];
    assert_eq!(bench_ws_demux_filter(&frames, "BTC"), 4);

    assert!(bench_decode_l2_book(r#"{"channel":"pong"}"#, 5).is_none());
    let l2 = r#"{"channel":"l2Book","data":{"coin":"BTC","time":1700000000000,"levels":[[{"px":"100","sz":"1"}],[{"px":"101","sz":"2"}]]}}"#;
    let (bids, asks) = bench_decode_l2_book(l2, 5).unwrap();
    assert_eq!(bids.len(), 1);
    assert_eq!(asks.len(), 1);

    assert!(bench_decode_trades(r#"{"channel":"pong"}"#).is_empty());
    let tr = r#"{"channel":"trades","data":[{"coin":"BTC","side":"B","px":"100","sz":"1","time":1700000000000,"tid":1}]}"#;
    assert_eq!(bench_decode_trades(tr).len(), 1);

    assert!(bench_build_catalog("bad", "{}", &[], "{}", "{}").is_none());
    let (count, catalog) = bench_build_catalog(
        r#"{"universe":[{"name":"BTC","szDecimals":5}]}"#,
        r#"{"tokens":[{"name":"USDC","szDecimals":8,"index":0}],"universe":[]}"#,
        &[(
            "xyz",
            r#"{"universe":[{"name":"xyz:NVDA","szDecimals":2}]}"#,
        )],
        r#"{"outcomes":[],"questions":[]}"#,
        r#"[]"#,
    )
    .unwrap();
    assert_eq!(count, 2);

    let user = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let routes = vec![
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz"),
    ];
    assert!(bench_map_user_fills(&catalog, user, &routes, "bad").is_none());
    let fills_json = r#"[{"coin":"BTC","px":"100","sz":"1","side":"B","time":1700000000000,"startPosition":"0","closedPnl":"0","fee":"0","tid":1},{"coin":"@999","px":"1","sz":"1","side":"B","time":1700000000000,"startPosition":"0","closedPnl":"0","fee":"0","tid":2}]"#;
    assert_eq!(
        bench_map_user_fills(&catalog, user, &routes, fills_json)
            .unwrap()
            .len(),
        1
    );

    assert!(
        bench_decode_all_dexs_clearinghouse(&catalog, &routes, r#"{"channel":"pong"}"#).is_none()
    );
    let ch = r#"{"channel":"allDexsClearinghouseState","data":{"user":"0x1111111111111111111111111111111111111111","clearinghouseStates":[["",{"assetPositions":[{"position":{"coin":"BTC","szi":"1.0","unrealizedPnl":"0"}}]}]]}}"#;
    let st = bench_decode_all_dexs_clearinghouse(&catalog, &routes, ch).unwrap();
    assert_eq!(st.positions.len(), 1);
}

proptest! {
    #[test]
    fn prop_advance_cursor_invariants(
        cursor_start in -1_000_000i64..=1_000_000i64,
        max_ts in proptest::option::of(-1_000_000i64..=1_000_000i64),
    ) {
        let next = advance_cursor(cursor_start, max_ts);
        match max_ts {
            None => prop_assert_eq!(next, None),
            Some(ts) => {
                let n = next.unwrap();
                prop_assert!(n > cursor_start);
                if ts > cursor_start {
                    prop_assert_eq!(n, ts);
                } else {
                    prop_assert_eq!(n, cursor_start + 1);
                }
            }
        }
    }

    #[test]
    fn prop_fast_asset_ctxs_roundtrip_and_fuzz(
        coin in "[A-Z]{2,6}",
        mark_m in 1i64..=1_000_000i64,
        mid_m in 1i64..=1_000_000i64,
        garbage in proptest::collection::vec(any::<u8>(), 0..128),
    ) {
        let mark = Decimal::new(mark_m, 2);
        let mid = Decimal::new(mid_m, 2);
        let json = format!(r#"{{"{coin}":{{"markPx":"{mark}","midPx":"{mid}"}}}}"#);
        let encoded = deflate_b64(&json);
        let decoded = decode_fast_asset_ctxs(&encoded, 4096).unwrap();
        prop_assert!(decoded.contains_key(coin.as_str()));

        let bomb_json = " ".repeat(4096);
        let bomb_b64 = deflate_b64(&bomb_json);
        prop_assert!(decode_fast_asset_ctxs(&bomb_b64, 256).is_err());

        let fuzz_b64 = STANDARD.encode(&garbage);
        let _ = decode_fast_asset_ctxs(&fuzz_b64, 1024);
    }

    #[test]
    fn prop_compact_utc_gregorian_calendar(
        year in 1970u32..=2100u32,
        month in 1u32..=12u32,
        day in 1u32..=31u32,
    ) {
        let compact = format!("{year:04}{month:02}{day:02}-0000");
        let parsed = parse_compact_utc(&compact);
        let is_leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if is_leap => 29,
            2 => 28,
            _ => 0,
        };
        prop_assert_eq!(parsed.is_some(), day <= max_day);
        let signed = format!("+{:03}{month:02}{day:02}-0000", year % 1000);
        prop_assert_eq!(parse_compact_utc(&signed), None);
    }

    #[test]
    fn prop_clearinghouse_mark_price_and_transfer_direction(
        szi_m in -100_000i64..=100_000i64,
        pv_m in -100_000_000i64..=100_000_000i64,
    ) {
        prop_assume!(szi_m != 0);
        let szi = Decimal::new(szi_m, 2);
        let pv = Decimal::new(pv_m, 2);
        let raw: WireClearinghouseState = serde_json::from_str(&format!(
            r#"{{"assetPositions":[{{"position":{{"coin":"BTC","szi":"{szi}","positionValue":"{pv}","unrealizedPnl":"0"}}}}]}}"#
        ))
        .unwrap();
        let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
        let (_, _, _, _, positions) = convert_clearinghouse_parts(&raw, None, |_| {
            Some(ListingKey::new(route.clone(), "BTC/USDC:USDC"))
        });
        prop_assert_eq!(positions.len(), 1);
        prop_assert!(positions[0].size > Decimal::ZERO);
        prop_assert!(positions[0].mark_price.unwrap() >= Decimal::ZERO);
    }
}

#[test]
fn wire_malformed_edge_cases_and_visitors() {
    for bad in [
        "",
        "not-obj",
        "{}",
        r#"{"other":"x"}"#,
        r#"{"channel":1}"#,
        r#"{"channel":"a"}"#,
        r#"{"channel":"a","other":1}"#,
        r#"{"channel":"a","data":[]}"#,
        r#"{"channel":"a","data":{}}"#,
        r#"{"channel":"a","data":{"k":"v"}}"#,
        r#"{"channel":"a","data":{"k":"unterminated"#,
        r#"{"channel":"a","data":{"k":"a\nb","target":"ok"}}"#,
        r#"{"channel":"a","data":{"n":123"#,
        r#"{"channel":"a","data":{"n":123}}"#,
        r#"{"channel":"a","data":{"k":1,"target":2}}"#,
        r#"{"channel":"a","data":{1:2}}"#,
        r#"{"channel":"a","data":{"k" 1}}"#,
        r#"{"channel":"a" "data":{"k":"v"}}"#,
        r#"{"channel" 1}"#,
        r#"{"channel":"a","data" 1}"#,
    ] {
        assert_eq!(extract_ws_data_str_field(bad, "target"), None);
    }

    assert!(!ws_filter_open_orders(
        r#"{"channel":"pong"}"#,
        "0x1111111111111111111111111111111111111111",
        None
    ));
    assert!(!ws_filter_open_orders(
        r#"{"channel":"openOrders","data":{"user":"0x2222222222222222222222222222222222222222","orders":[]}}"#,
        "0x1111111111111111111111111111111111111111",
        None
    ));

    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: PredictionEventRef {
                route: out_route,
                event_id: SmolStr::new_static("o:30011"),
            },
            market_id: SmolStr::new_static("30011"),
        },
        leg_id: SmolStr::new_static("300110"),
    };
    let targets = vec![(SmolStr::new_static("#300110"), leg)];
    assert!(
        decode_ws_all_mids_for_targets(
            r#"{"channel":"pong","data":{}}"#,
            &targets,
            UnixMillis::ZERO
        )
        .is_none()
    );
    assert!(
        decode_ws_all_mids_for_targets(
            r#"{"channel":"allMids","data":123}"#,
            &targets,
            UnixMillis::ZERO
        )
        .is_none()
    );
    assert!(
        decode_ws_all_mids_for_targets(
            r#"{"channel":"allMids","data":{"mids":123}}"#,
            &targets,
            UnixMillis::ZERO
        )
        .is_none()
    );
    let extra_mids = decode_ws_all_mids_for_targets(
        r##"{"channel":"allMids","data":{"extra":1,"mids":{"#300110":"0.51"}}}"##,
        &targets,
        UnixMillis::ZERO,
    )
    .unwrap();
    assert_eq!(extra_mids.len(), 1);
    assert!(
        decode_ws_all_mids_for_targets(
            r#"{"data":{"mids":[]},"channel":"allMids"}"#,
            &targets,
            UnixMillis::ZERO
        )
        .is_none()
    );

    for bad_funding in [
        "123",
        r#"{}"#,
        r#"{"time":1}"#,
        r#"{"time":1,"coin":"BTC"}"#,
        r#"{"time":1,"coin":"BTC","usdc":"1"}"#,
        r#"{"time":1,"coin":"BTC","usdc":"1","szi":"1"}"#,
    ] {
        assert!(serde_json::from_str::<crate::wire::WireWsFundingItem>(bad_funding).is_err());
    }
    let with_extra: crate::wire::WireWsFundingItem = serde_json::from_str(
        r#"{"time":1,"coin":"BTC","usdc":"1","szi":"1","fundingRate":"0.01","unknownField":[1,2]}"#,
    )
    .unwrap();
    assert!(matches!(
        with_extra,
        crate::wire::WireWsFundingItem::Flat { .. }
    ));

    let bad_patch_type = deflate_b64(r#"{"BTC":{"markPx":123}}"#);
    assert!(decode_fast_asset_ctxs(&bad_patch_type, 1024).is_err());
    let non_map_fast = deflate_b64("[1,2,3]");
    assert!(decode_fast_asset_ctxs(&non_map_fast, 1024).is_err());

    let mut huge_json = String::with_capacity(2_300_000);
    huge_json.push_str(r#"{"BTC":{"markPx":"1.0"}}"#);
    huge_json.extend(std::iter::repeat_n(' ', 2_200_000));
    let huge_b64 = deflate_b64(&huge_json);
    let mut decoder = FastAssetCtxDecoder::default();
    let mut count = 0usize;
    decoder
        .decode_each(&huge_b64, 3_000_000, |_, _| {
            count += 1;
        })
        .unwrap();
    assert_eq!(count, 1);

    let huge_bad = STANDARD.encode(vec![0u8; 2_200_000]);
    assert!(decoder.decode_each(&huge_bad, 1024, |_, _| {}).is_err());

    let bad_fast_json = deflate_b64("{not-json}");
    match decode_fast_asset_ctxs(&bad_fast_json, 1024) {
        Err(MarketError::Protocol { reason }) => {
            assert!(
                reason.starts_with("hyperliquid fastAssetCtxs decode: "),
                "unexpected fastAssetCtxs error: {reason}"
            );
        }
        Err(other) => panic!("unexpected fastAssetCtxs decode error: {other:?}"),
        Ok(_) => panic!("expected fastAssetCtxs decode error"),
    }
}

#[test]
fn live_outcome_templates_nullable_wire_fields_and_decode_diagnostics() {
    let raw_templates = serde_json::json!([
        {
            "id": "priceTouch",
            "role": { "standaloneOutcome": { "sideNames": ["Yes", "No"] } },
            "name": "{perp} touches {target} by {time}",
            "description": "Resolves to Yes if mark touches target.",
            "keywords": [["perp", "string"], ["target", "string"], ["time", "dateTime"]]
        },
        {
            "id": "binaryPrice",
            "role": { "standaloneOutcome": { "sideNames": ["Yes", "No"] } },
            "name": "{perp} above {threshold} at {time}?",
            "description": "Binary perp price outcome.",
            "keywords": [["perp", "string"], ["threshold", "string"], ["time", "dateTime"]]
        },
        {
            "id": "policyRateDecision",
            "role": "question",
            "name": "{institution} {decisionLabel} rate decision",
            "description": "Policy rate decision.",
            "keywords": [["institution", "string"], ["decisionLabel", "string"], ["decisionDeadline", "dateTime"]]
        }
    ])
    .to_string();
    let templates: WireOutcomeTemplates =
        decode_json_response(raw_templates.as_bytes(), "outcomeTemplates", None).unwrap();
    let map = build_template_map(&templates);
    assert_eq!(map.len(), 3);

    let kv_touch = parse_kv_description(
        "perp:HYPE|priceDescription:HYPE-USDC perp mark|seconds:3|target:80|time:20270101-0000",
    );
    assert_eq!(
        resolve_outcome_title("template:priceTouch", &kv_touch, &map).as_str(),
        "HYPE touches 80 by 20270101-0000"
    );
    assert_eq!(
        extract_end_time(&kv_touch),
        parse_compact_utc("20270101-0000")
    );

    let kv_bin = parse_kv_description(
        "perp:xyz:SP500|priceDescription:the Hyperliquid xyz:SP500 perp trade|seconds:90|threshold:7460|time:20261230-2100",
    );
    assert_eq!(
        resolve_outcome_title("template:binaryPrice", &kv_bin, &map).as_str(),
        "xyz:SP500 above 7460 at 20261230-2100?"
    );

    let kv_rate = parse_kv_description(
        "decisionDeadline:20270317-1900|decisionLabel:January 2027|institution:Federal Open Market Committee |scheduledDecision:20270127-1900",
    );
    assert_eq!(
        resolve_outcome_title("template:policyRateDecision", &kv_rate, &map).as_str(),
        "Federal Open Market Committee January 2027 rate decision"
    );
    assert_eq!(
        extract_end_time(&kv_rate),
        parse_compact_utc("20270317-1900")
    );

    let fill_with_null_hash_and_liq: WireUserFill = serde_json::from_str(
        r#"{"coin":"ONDO","px":"0.1524","sz":"1380.0","side":"B","time":1798320040446,"startPosition":"15108.0","dir":"Open Long","closedPnl":"0.0","hash":null,"oid":643530042907,"crossed":false,"fee":"0.0","tid":652755963382500,"liquidation":{"liquidatedUser":"0xb667bf12667bbc22324d33a9b7a2ccd8169f4662","markPx":"0.15251","method":null},"feeToken":"USDC","twapId":null}"#,
    )
    .unwrap();
    assert!(fill_with_null_hash_and_liq.hash.is_none());
    assert!(fill_with_null_hash_and_liq.liquidation.is_some());

    let fill_with_null_liq: WireUserFill = serde_json::from_str(
        r#"{"coin":"BTC","px":"50000.0","sz":"0.1","side":"A","time":1798320040446,"startPosition":"0.1","closedPnl":"0.0","fee":"0.0","tid":1,"liquidation":null}"#,
    )
    .unwrap();
    assert!(fill_with_null_liq.liquidation.is_none());

    let ledger_null_hash: WireLedgerUpdate = serde_json::from_str(
        r#"{"time":1798320040446,"hash":null,"delta":{"type":"deposit","usdc":"100.0"}}"#,
    )
    .unwrap();
    assert!(ledger_null_hash.hash.is_none());

    let funding_null_hash: WireFundingLedgerEntry = serde_json::from_str(
        r#"{"time":1798320040446,"hash":null,"delta":{"type":"funding","coin":"BTC","usdc":"0.1","szi":"0.2","fundingRate":"0.0001","nSamples":null}}"#,
    )
    .unwrap();
    assert!(funding_null_hash.hash.is_none());

    let ws_funding_null_hash: crate::wire::WireWsFundingItem = serde_json::from_str(
        r#"{"time":1798320040446,"hash":null,"coin":"HYPE","usdc":"-1.0","szi":"10.0","fundingRate":"0.0000125","nSamples":null}"#,
    )
    .unwrap();
    assert!(matches!(
        ws_funding_null_hash,
        crate::wire::WireWsFundingItem::Flat { hash: None, .. }
    ));

    let decode_err = decode_json_response::<WireOutcomeTemplates>(
        br#"{"templates":[]}"#,
        "outcomeTemplates",
        None,
    )
    .err()
    .unwrap();
    match decode_err {
        MarketError::Protocol { reason } => {
            assert!(reason.starts_with("hyperliquid outcomeTemplates decode: "));
        }
        other => panic!("unexpected decode error: {other:?}"),
    }

    let dex_decode_err =
        decode_json_response::<serde_json::Value>(b"bad", "metaAndAssetCtxs", Some("xyz"))
            .unwrap_err();
    match dex_decode_err {
        MarketError::Protocol { reason } => {
            assert!(reason.starts_with("hyperliquid metaAndAssetCtxs(xyz) decode: "));
        }
        other => panic!("unexpected dex decode error: {other:?}"),
    }
}

#[tokio::test]
async fn outcome_snapshot_cache_two_tier_singleflight_cancellation_and_epoch() {
    let meta_hits = Arc::new(AtomicU32::new(0));
    let tpl_hits = Arc::new(AtomicU32::new(0));
    let spot_hits = Arc::new(AtomicU32::new(0));
    let fail_spot = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let include_extra = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate_spot = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let spot_entered = Arc::new(tokio::sync::Notify::new());
    let spot_release = Arc::new(tokio::sync::Notify::new());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rt = tokio::runtime::Handle::try_current().unwrap();

    let meta_srv = Arc::clone(&meta_hits);
    let tpl_srv = Arc::clone(&tpl_hits);
    let spot_srv = Arc::clone(&spot_hits);
    let fail_srv = Arc::clone(&fail_spot);
    let extra_srv = Arc::clone(&include_extra);
    let gate_srv = Arc::clone(&gate_spot);
    let entered_srv = Arc::clone(&spot_entered);
    let release_srv = Arc::clone(&spot_release);

    rt.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let meta_c = Arc::clone(&meta_srv);
            let tpl_c = Arc::clone(&tpl_srv);
            let spot_c = Arc::clone(&spot_srv);
            let fail_c = Arc::clone(&fail_srv);
            let extra_c = Arc::clone(&extra_srv);
            let gate_c = Arc::clone(&gate_srv);
            let entered_c = Arc::clone(&entered_srv);
            let release_c = Arc::clone(&release_srv);
            let inner_rt = tokio::runtime::Handle::try_current().unwrap();
            inner_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let meta_c = Arc::clone(&meta_c);
                            let tpl_c = Arc::clone(&tpl_c);
                            let spot_c = Arc::clone(&spot_c);
                            let fail_c = Arc::clone(&fail_c);
                            let extra_c = Arc::clone(&extra_c);
                            let gate_c = Arc::clone(&gate_c);
                            let entered_c = Arc::clone(&entered_c);
                            let release_c = Arc::clone(&release_c);
                            async move {
                                let bytes = read_incoming_body(req.into_body()).await;
                                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                                    .unwrap_or(serde_json::Value::Null);
                                let kind = parsed
                                    .get("type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let (status, body) = match kind {
                                    "outcomeMeta" => {
                                        meta_c.fetch_add(1, Ordering::SeqCst);
                                        let mut outcomes = vec![serde_json::json!({
                                            "outcome": 30011,
                                            "name": "BTC Above 100k",
                                            "description": "class:priceBinary|underlying:BTC|expiry:20261215-0000",
                                            "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                                            "quoteToken": "USDC"
                                        })];
                                        if extra_c.load(Ordering::SeqCst) {
                                            outcomes.push(serde_json::json!({
                                                "outcome": 77777,
                                                "name": "Freshly Launched Market",
                                                "description": "class:priceBinary|underlying:ETH|expiry:20261220-0000",
                                                "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                                                "quoteToken": "USDC"
                                            }));
                                        }
                                        (
                                            StatusCode::OK,
                                            serde_json::json!({
                                                "outcomes": outcomes,
                                                "questions": []
                                            })
                                            .to_string(),
                                        )
                                    }
                                    "outcomeTemplates" => {
                                        tpl_c.fetch_add(1, Ordering::SeqCst);
                                        (StatusCode::OK, "[]".to_owned())
                                    }
                                    "spotMetaAndAssetCtxs" => {
                                        spot_c.fetch_add(1, Ordering::SeqCst);
                                        if gate_c.load(Ordering::SeqCst) {
                                            entered_c.notify_waiters();
                                            release_c.notified().await;
                                        }
                                        if fail_c.load(Ordering::SeqCst) {
                                            (StatusCode::INTERNAL_SERVER_ERROR, String::new())
                                        } else {
                                            (
                                                StatusCode::OK,
                                                serde_json::json!([
                                                    { "tokens": [], "universe": [] },
                                                    [
                                                        {
                                                            "coin": "#300110",
                                                            "prevDayPx": "0.50",
                                                            "markPx": "0.60",
                                                            "midPx": "0.62",
                                                            "dayNtlVlm": "1200",
                                                            "circulatingSupply": "500"
                                                        },
                                                        {
                                                            "coin": "#300111",
                                                            "prevDayPx": "0.50",
                                                            "markPx": "0.38",
                                                            "midPx": "0.38",
                                                            "dayNtlVlm": "800",
                                                            "circulatingSupply": "500"
                                                        },
                                                        {
                                                            "coin": "#777770",
                                                            "prevDayPx": "0.40",
                                                            "markPx": "0.55",
                                                            "midPx": "0.55",
                                                            "dayNtlVlm": "300",
                                                            "circulatingSupply": "200"
                                                        }
                                                    ]
                                                ])
                                                .to_string(),
                                            )
                                        }
                                    }
                                    _ => {
                                        let fallback = mock_catalog_response(&parsed)
                                            .unwrap_or_else(|| "[]".to_owned());
                                        (StatusCode::OK, fallback)
                                    }
                                };
                                Ok::<_, hyper::Error>(
                                    Response::builder().status(status).body(body).unwrap(),
                                )
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let endpoints = HyperliquidEndpoints {
        info_url: SmolStr::new(format!("http://{addr}/info")),
        ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
        heartbeat_interval: Duration::from_secs(20),
    };
    let seeded_adapter = HyperliquidAdapter::with_config(endpoints.clone(), fast_rate_limit())
        .with_outcome_cache_ttls(
            Duration::from_millis(60),
            Duration::from_secs(60),
            Duration::from_secs(60),
        );

    let _ = seeded_adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(meta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 0);

    let page = seeded_adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(meta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 1);

    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);
    for sort in PredictionEventsSort::ALL {
        let p = seeded_adapter
            .prediction_events(
                &ctx,
                PredictionEventsQuery {
                    venue: VenueId::Hyperliquid,
                    category: Some(SmolStr::new_static("Crypto")),
                    search: Some(SmolStr::new_static("btc")),
                    sort,
                    cursor: None,
                    page_size: 10,
                },
            )
            .await
            .unwrap();
        assert_eq!(p.events.len(), 1);
    }
    let _ = seeded_adapter
        .prediction_event(
            &ctx,
            PredictionEventRef {
                route: out_route.clone(),
                event_id: SmolStr::new_static("o:30011"),
            },
        )
        .await
        .unwrap();
    assert_eq!(meta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 1);

    include_extra.store(true, Ordering::SeqCst);
    let newly_discovered = seeded_adapter
        .prediction_event(
            &ctx,
            PredictionEventRef {
                route: out_route.clone(),
                event_id: SmolStr::new_static("o:77777"),
            },
        )
        .await
        .unwrap();
    assert_eq!(newly_discovered.title.as_str(), "Freshly Launched Market");
    assert_eq!(meta_hits.load(Ordering::SeqCst), 2);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 2);

    let missing_q = seeded_adapter
        .prediction_event(
            &ctx,
            PredictionEventRef {
                route: out_route.clone(),
                event_id: SmolStr::new_static("q:99999"),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(missing_q, MarketError::InvalidRequest { .. }));
    assert_eq!(meta_hits.load(Ordering::SeqCst), 2);

    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = seeded_adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(meta_hits.load(Ordering::SeqCst), 2);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 3);

    let cold = Arc::new(HyperliquidAdapter::with_config(
        endpoints.clone(),
        fast_rate_limit(),
    ));
    meta_hits.store(0, Ordering::SeqCst);
    tpl_hits.store(0, Ordering::SeqCst);
    spot_hits.store(0, Ordering::SeqCst);
    gate_spot.store(true, Ordering::SeqCst);

    let c1 = Arc::clone(&cold);
    let ctx1 = ctx.clone();
    let leader = tokio::spawn(async move {
        c1.prediction_events(
            &ctx1,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
    });
    spot_entered.notified().await;

    let mut followers = Vec::new();
    for _ in 0..3 {
        let cf = Arc::clone(&cold);
        let ctxf = ctx.clone();
        let route_f = out_route.clone();
        followers.push(tokio::spawn(async move {
            cf.prediction_event(
                &ctxf,
                PredictionEventRef {
                    route: route_f,
                    event_id: SmolStr::new_static("o:30011"),
                },
            )
            .await
        }));
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    leader.abort();
    gate_spot.store(false, Ordering::SeqCst);
    spot_release.notify_waiters();

    for f in followers {
        let detail = f.await.unwrap().unwrap();
        assert_eq!(detail.title.as_str(), "BTC Above 100k");
    }
    assert_eq!(meta_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tpl_hits.load(Ordering::SeqCst), 1);
    assert_eq!(spot_hits.load(Ordering::SeqCst), 1);

    cold.disconnect();
    fail_spot.store(true, Ordering::SeqCst);
    assert!(
        cold.prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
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
    fail_spot.store(false, Ordering::SeqCst);
    let recovered = cold
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(recovered.events.len(), 2);

    cold.disconnect();
    gate_spot.store(true, Ordering::SeqCst);
    let inflight_before_disconnect = {
        let cc = Arc::clone(&cold);
        let ctxc = ctx.clone();
        tokio::spawn(async move {
            cc.prediction_events(
                &ctxc,
                PredictionEventsQuery {
                    venue: VenueId::Hyperliquid,
                    category: None,
                    search: None,
                    sort: PredictionEventsSort::Volume24h,
                    cursor: None,
                    page_size: 10,
                },
            )
            .await
        })
    };
    spot_entered.notified().await;
    cold.disconnect();
    gate_spot.store(false, Ordering::SeqCst);
    spot_release.notify_waiters();
    let _ = inflight_before_disconnect.await.unwrap().unwrap();
    let hits_before_post_disconnect = spot_hits.load(Ordering::SeqCst);
    let _ = cold
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        spot_hits.load(Ordering::SeqCst),
        hits_before_post_disconnect + 1
    );

    let cancel_ctx = build_venue_ctx(ReconnectPolicy::default());
    cancel_ctx.transport.lifecycle().token().cancel();
    assert!(matches!(
        cold.prediction_events(
            &cancel_ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await,
        Err(MarketError::Cancelled)
    ));
}

#[tokio::test]
async fn prediction_enriched_fields_oi_anti_double_count_ohlcv_and_tick_size() {
    let addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let body = match kind {
            "outcomeMeta" => serde_json::json!({
                "outcomes": [
                    {
                        "outcome": 80001,
                        "name": "BTC 100k",
                        "description": "class:priceBinary|underlying:BTC|expiry:20261201-0000",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC",
                        "venue": "out"
                    },
                    {
                        "outcome": 80002,
                        "name": "Zero Prev Day",
                        "description": "class:priceBinary|underlying:ETH|expiry:20261205-0000",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC"
                    },
                    {
                        "outcome": 80010,
                        "name": "Candidate A",
                        "description": "competition:Cup|sport:Football",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC",
                        "venue": "out"
                    },
                    {
                        "outcome": 80011,
                        "name": "Candidate B",
                        "description": "competition:Cup|sport:Football",
                        "sideSpecs": [{ "name": "Yes" }, { "name": "No" }],
                        "quoteToken": "USDC",
                        "venue": "out"
                    }
                ],
                "questions": [
                    {
                        "question": 700,
                        "name": "Cup Winner",
                        "description": "competition:Cup|sport:Football|expiry:20261220-1800",
                        "fallbackOutcome": null,
                        "namedOutcomes": [80010, 80011],
                        "settledNamedOutcomes": [80011]
                    }
                ]
            })
            .to_string(),
            "outcomeTemplates" => "[]".to_owned(),
            "spotMetaAndAssetCtxs" => serde_json::json!([
                { "tokens": [], "universe": [] },
                [
                    {
                        "coin": "#800010",
                        "prevDayPx": "0.52",
                        "markPx": "0.60",
                        "midPx": "0.61",
                        "dayNtlVlm": "500",
                        "circulatingSupply": "1149.5"
                    },
                    {
                        "coin": "#800011",
                        "prevDayPx": "0.48",
                        "markPx": "0.39",
                        "midPx": "0.39",
                        "dayNtlVlm": "500",
                        "circulatingSupply": "1149.5"
                    },
                    {
                        "coin": "#800020",
                        "prevDayPx": "0",
                        "markPx": "0.50",
                        "midPx": "0.50",
                        "dayNtlVlm": "100",
                        "circulatingSupply": "250"
                    },
                    {
                        "coin": "#800100",
                        "prevDayPx": "0.30",
                        "markPx": "0.45",
                        "midPx": "0.45",
                        "dayNtlVlm": "400",
                        "circulatingSupply": "300"
                    },
                    {
                        "coin": "#800101",
                        "prevDayPx": "0.70",
                        "markPx": "0.55",
                        "midPx": "0.55",
                        "dayNtlVlm": "300",
                        "circulatingSupply": "350"
                    },
                    {
                        "coin": "#800110",
                        "prevDayPx": "0.90",
                        "markPx": "1.0",
                        "midPx": "1.0",
                        "dayNtlVlm": "50",
                        "circulatingSupply": "200"
                    },
                    {
                        "coin": "#800111",
                        "prevDayPx": "0.10",
                        "markPx": "0.0",
                        "midPx": "0.0",
                        "dayNtlVlm": "50",
                        "circulatingSupply": "200"
                    }
                ]
            ])
            .to_string(),
            "candleSnapshot" => serde_json::json!([
                { "t": 1700003600000u64, "T": 1700007199999u64, "s": "#800010", "i": "15m", "o": "0.55", "h": "1.20", "l": "0.50", "c": "0.62", "v": "15" },
                { "t": 1700000000000u64, "T": 1700003599999u64, "s": "#800010", "i": "15m", "o": "0.48", "h": "0.60", "l": "-0.10", "c": "0.55", "v": "10" },
                { "t": 1700000000000u64, "T": 1700003599999u64, "s": "#800010", "i": "15m", "o": "0.49", "h": "0.61", "l": "0.45", "c": "0.56", "v": "12" }
            ])
            .to_string(),
            "l2Book" => serde_json::json!({
                "coin": "#800010",
                "time": 1700003600000u64,
                "levels": [
                    [{ "px": "0.11617", "sz": "100", "n": 1 }],
                    [{ "px": "0.12000", "sz": "50", "n": 1 }]
                ]
            })
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );

    let page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: None,
                sort: PredictionEventsSort::OpenInterest,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 3);
    assert_eq!(page.events[0].event.event_id.as_str(), "o:80001");
    assert_eq!(page.events[0].open_interest, Some(Decimal::new(11495, 1)));
    assert_eq!(page.events[0].change_24h, Some(Decimal::new(9, 2)));
    assert_eq!(page.events[0].volume_24h, Some(Decimal::new(1000, 0)));
    assert_eq!(page.events[0].oracle_status, PredictionOracleStatus::Active);
    assert!(page.events[0].tags.iter().any(|t| t.as_str() == "BTC"));
    assert!(page.events[0].tags.iter().any(|t| t.as_str() == "out"));

    assert_eq!(page.events[1].event.event_id.as_str(), "q:700");
    assert_eq!(page.events[1].open_interest, Some(Decimal::new(550, 0)));
    assert_eq!(page.events[1].oracle_status, PredictionOracleStatus::Active);

    assert_eq!(page.events[2].event.event_id.as_str(), "o:80002");
    assert_eq!(page.events[2].change_24h, None);

    let tag_page = adapter
        .prediction_events(
            &ctx,
            PredictionEventsQuery {
                venue: VenueId::Hyperliquid,
                category: None,
                search: Some(SmolStr::new_static("football")),
                sort: PredictionEventsSort::Volume24h,
                cursor: None,
                page_size: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(tag_page.events.len(), 1);
    assert_eq!(tag_page.events[0].event.event_id.as_str(), "q:700");

    let q_detail = adapter
        .prediction_event(&ctx, page.events[1].event.clone())
        .await
        .unwrap();
    assert_eq!(
        q_detail.external_url.as_deref(),
        Some("https://app.hyperliquid.xyz/trade")
    );
    assert_eq!(q_detail.open_interest, Some(Decimal::new(550, 0)));
    assert_eq!(q_detail.oracle_status, PredictionOracleStatus::Active);
    assert_eq!(
        q_detail.markets[0].open_interest,
        Some(Decimal::new(350, 0))
    );
    assert_eq!(
        q_detail.markets[1].oracle_status,
        PredictionOracleStatus::Resolved
    );
    assert_eq!(q_detail.markets[1].resolved_outcome.as_deref(), Some("Yes"));

    let o_detail = adapter
        .prediction_event(&ctx, page.events[0].event.clone())
        .await
        .unwrap();
    assert_eq!(
        o_detail.external_url.as_deref(),
        Some("https://app.hyperliquid.xyz/trade")
    );
    assert_eq!(o_detail.open_interest, Some(Decimal::new(11495, 1)));
    assert_eq!(o_detail.markets[0].change_24h, Some(Decimal::new(9, 2)));
    assert_eq!(o_detail.markets[0].tick_size, Some(Decimal::new(1, 4)));

    let leg_ref = o_detail.markets[0].legs[0].leg.clone();
    let series = adapter
        .prediction_series(
            &ctx,
            o_detail.event.clone(),
            vec![leg_ref.clone()],
            PredictionRange::Day1,
        )
        .await
        .unwrap();
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].candles.len(), 2);
    assert_eq!(series[0].points.len(), 2);
    assert_eq!(series[0].candles[0].timestamp.as_i64(), 1700000000000);
    assert_eq!(series[0].candles[0].low, Decimal::ZERO);
    assert_eq!(series[0].candles[1].timestamp.as_i64(), 1700003600000);
    assert_eq!(series[0].candles[1].high, Decimal::ONE);
    assert_eq!(series[0].candles[1].close, series[0].points[1].probability);

    let ob = adapter
        .prediction_order_book(&ctx, o_detail.event.clone(), vec![leg_ref.clone()], leg_ref)
        .await
        .unwrap();
    assert_eq!(ob.tick_size, Decimal::new(1, 5));

    assert_eq!(infer_outcome_tick_size(&[], &[]), Decimal::new(1, 4));
    assert_eq!(
        infer_outcome_tick_size(
            &[market_model::market::OrderBookLevel {
                price: Decimal::new(123456, 6),
                quantity: Decimal::ONE,
            }],
            &[]
        ),
        Decimal::new(1, 6)
    );
    assert_eq!(
        infer_outcome_tick_size(
            &[],
            &[market_model::market::OrderBookLevel {
                price: Decimal::new(12345678, 8),
                quantity: Decimal::ONE,
            }]
        ),
        Decimal::new(1, 6)
    );
}

async fn expect_gap<T>(stream: &mut data_core::stream::DataStream<T>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), stream.recv()).await
            && matches!(ev, StreamEvent::GapDetected)
        {
            return;
        }
    }
    panic!("timed out waiting for StreamEvent::GapDetected");
}

async fn assert_no_event<T: std::fmt::Debug>(
    stream: &mut data_core::stream::DataStream<T>,
    wait: Duration,
) {
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, stream.recv()).await {
            Ok(Some(StreamEvent::Status(_))) => continue,
            Ok(Some(other)) => panic!("unexpected stream event: {other:?}"),
            Ok(None) => panic!("stream unexpectedly closed"),
            Err(_) => return,
        }
    }
}

#[tokio::test]
async fn wallet_pagination_500_threshold_and_truncation_matrix() {
    let scenario = Arc::new(Mutex::new(SmolStr::new_static("funding_500_500_120")));
    let last_ledger_end = Arc::new(Mutex::new(None::<i64>));
    let scenario_srv = Arc::clone(&scenario);
    let end_srv = Arc::clone(&last_ledger_end);

    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let start_time = req.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
        let end_time = req.get("endTime").and_then(|v| v.as_i64());
        let mode = scenario_srv.lock().clone();

        let body = match (kind, mode.as_str()) {
            ("userFunding", "funding_500_500_120") => {
                if start_time == 1_000_000 {
                    let batch: Vec<serde_json::Value> = (0..500)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_000_000i64 + i as i64,
                                "hash": format!("0x{:064x}", i + 1),
                                "delta": { "type": "funding", "coin": "BTC", "usdc": "0.1", "szi": "1.0", "fundingRate": "0.0001" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else if start_time == 1_000_499 {
                    let batch: Vec<serde_json::Value> = (0..500)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_000_500i64 + i as i64,
                                "hash": format!("0x{:064x}", 1_000 + i),
                                "delta": { "type": "funding", "coin": "BTC", "usdc": "0.2", "szi": "1.0", "fundingRate": "0.0001" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    let batch: Vec<serde_json::Value> = (0..120)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_001_000i64 + i as i64,
                                "hash": format!("0x{:064x}", 2_000 + i),
                                "delta": { "type": "funding", "coin": "BTC", "usdc": "0.3", "szi": "1.0", "fundingRate": "0.0001" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                }
            }
            ("userFunding", "funding_same_ms_500") => {
                if start_time == 1_000_000 {
                    let batch: Vec<serde_json::Value> = (0..500)
                        .map(|i| {
                            serde_json::json!({
                                "time": 1_000_000i64,
                                "hash": format!("0x{:064x}", i + 1),
                                "delta": { "type": "funding", "coin": "BTC", "usdc": "0.1", "szi": "1.0", "fundingRate": "0.0001" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    "[]".to_owned()
                }
            }
            ("userFunding", "funding_64_pages") => {
                let batch: Vec<serde_json::Value> = (0..500)
                    .map(|i| {
                        let ts = start_time + i as i64 + 1;
                        serde_json::json!({
                            "time": ts,
                            "hash": format!("0x{:064x}", ts as u64),
                            "delta": { "type": "funding", "coin": "BTC", "usdc": "0.1", "szi": "1.0", "fundingRate": "0.0001" }
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userNonFundingLedgerUpdates", "ledger_500_200") => {
                *end_srv.lock() = end_time;
                if start_time == 2_000_000 {
                    let batch: Vec<serde_json::Value> = (0..500)
                        .map(|i| {
                            serde_json::json!({
                                "time": 2_000_000i64 + i as i64,
                                "hash": format!("0x{:064x}", i + 1),
                                "delta": { "type": "deposit", "usdc": "10.0" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else {
                    let batch: Vec<serde_json::Value> = (0..200)
                        .map(|i| {
                            serde_json::json!({
                                "time": 2_000_500i64 + i as i64,
                                "hash": format!("0x{:064x}", 1_000 + i),
                                "delta": { "type": "deposit", "usdc": "10.0" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                }
            }
            ("userNonFundingLedgerUpdates", "ledger_2000_650_overlap") => {
                *end_srv.lock() = end_time;
                if start_time == 3_000_000 {
                    let batch: Vec<serde_json::Value> = (0..2_000)
                        .map(|i| {
                            serde_json::json!({
                                "time": 3_000_000i64 + i as i64,
                                "hash": format!("0x{:064x}", i + 1),
                                "delta": { "type": "deposit", "usdc": "5.0" }
                            })
                        })
                        .collect();
                    serde_json::to_string(&batch).unwrap()
                } else if start_time == 3_001_999 {
                    let mut batch: Vec<serde_json::Value> = Vec::with_capacity(650);
                    batch.push(serde_json::json!({
                        "time": 3_001_999i64,
                        "hash": format!("0x{:064x}", 2_000),
                        "delta": { "type": "deposit", "usdc": "5.0" }
                    }));
                    for i in 0..649 {
                        batch.push(serde_json::json!({
                            "time": 3_002_000i64 + i as i64,
                            "hash": format!("0x{:064x}", 3_000 + i),
                            "delta": { "type": "deposit", "usdc": "5.0" }
                        }));
                    }
                    serde_json::to_string(&batch).unwrap()
                } else {
                    "[]".to_owned()
                }
            }
            ("userNonFundingLedgerUpdates", "ledger_end_stop") => {
                *end_srv.lock() = end_time;
                let batch: Vec<serde_json::Value> = (0..500)
                    .map(|i| {
                        serde_json::json!({
                            "time": 4_000_000i64 + i as i64,
                            "hash": format!("0x{:064x}", i + 1),
                            "delta": { "type": "deposit", "usdc": "1.0" }
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userNonFundingLedgerUpdates", "ledger_64_pages") => {
                let batch: Vec<serde_json::Value> = (0..500)
                    .map(|i| {
                        let ts = start_time + i as i64 + 1;
                        serde_json::json!({
                            "time": ts,
                            "hash": format!("0x{:064x}", ts as u64),
                            "delta": { "type": "deposit", "usdc": "1.0" }
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userFillsByTime", "fills_crosses_10k") => {
                let offset = (start_time - 1_000_000).max(0) as usize;
                let total = 12_500usize;
                let count = total.saturating_sub(offset).min(2_000);
                let batch: Vec<serde_json::Value> = (0..count)
                    .map(|i| {
                        let ts = start_time + i as i64 + 1;
                        serde_json::json!({
                            "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                            "time": ts, "startPosition": "0.0", "closedPnl": "0.0",
                            "oid": ts as u64, "crossed": false, "fee": "0.01",
                            "feeToken": "USDC", "tid": ts as u64
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userFillsByTime", "fills_8_page_cap") => {
                let batch: Vec<serde_json::Value> = (0..2_000)
                    .map(|i| {
                        let ts = start_time + i as i64 + 1;
                        let coin = if i % 2 == 0 { "BTC" } else { "HYPE/USDC" };
                        serde_json::json!({
                            "coin": coin, "px": "67000.0", "sz": "0.01", "side": "B",
                            "time": ts, "startPosition": "0.0", "closedPnl": "0.0",
                            "oid": ts as u64, "crossed": false, "fee": "0.01",
                            "feeToken": "USDC", "tid": ts as u64
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userFillsByTime", "fills_same_ms_then_short") => {
                let batch: Vec<serde_json::Value> = if start_time == 1_000_000 {
                    (0..2_000)
                        .map(|i| {
                            serde_json::json!({
                                "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                                "time": 1_000_000i64, "startPosition": "0.0", "closedPnl": "0.0",
                                "oid": i as u64 + 1, "crossed": false, "fee": "0.01",
                                "feeToken": "USDC", "tid": i as u64 + 1
                            })
                        })
                        .collect()
                } else {
                    (0..10)
                        .map(|i| {
                            let ts = start_time + i as i64 + 1;
                            serde_json::json!({
                                "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                                "time": ts, "startPosition": "0.0", "closedPnl": "0.0",
                                "oid": ts as u64, "crossed": false, "fee": "0.01",
                                "feeToken": "USDC", "tid": ts as u64
                            })
                        })
                        .collect()
                };
                serde_json::to_string(&batch).unwrap()
            }
            ("userFillsByTime", "fills_route_filtered_end_repeat") => {
                let batch: Vec<serde_json::Value> = (0..2_000)
                    .map(|i| {
                        let ts = if i + 1 == 2_000 {
                            1_002_000i64
                        } else {
                            1_000_000i64 + i as i64 + 1
                        };
                        serde_json::json!({
                            "coin": "HYPE/USDC", "px": "20.0", "sz": "1.0", "side": "B",
                            "time": ts, "startPosition": "0.0", "closedPnl": "0.0",
                            "oid": i as u64 + 10_000, "crossed": false, "fee": "0.01",
                            "feeToken": "USDC", "tid": i as u64 + 10_000
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("historicalOrders", "hist_2k_cap") => {
                let batch: Vec<serde_json::Value> = (0..2_000)
                    .map(|i| {
                        serde_json::json!({
                            "order": {
                                "coin": "BTC", "side": "B", "limitPx": "67000.0", "sz": "0.1",
                                "oid": i as u64, "timestamp": 1_700_000_000_000i64 + i as i64
                            },
                            "status": "filled",
                            "statusTimestamp": 1_700_000_000_000i64 + i as i64
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            ("userFills", "fills_2k_cap") => {
                let batch: Vec<serde_json::Value> = (0..2_000)
                    .map(|i| {
                        serde_json::json!({
                            "coin": "BTC", "px": "67000.0", "sz": "0.01", "side": "B",
                            "time": 1_700_000_000_000i64 + i as i64, "startPosition": "0.0",
                            "closedPnl": "0.0", "oid": i as u64, "crossed": false,
                            "fee": "0.01", "feeToken": "USDC", "tid": i as u64
                        })
                    })
                    .collect();
                serde_json::to_string(&batch).unwrap()
            }
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();

    let f_page = adapter
        .user_funding(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(2_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(f_page.items.len(), 1_120);
    assert!(!f_page.truncated);

    *scenario.lock() = SmolStr::new_static("funding_same_ms_500");
    let f_same = adapter
        .user_funding(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(2_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(f_same.items.len(), 500);
    assert!(f_same.truncated);

    *scenario.lock() = SmolStr::new_static("funding_64_pages");
    let f_cap = adapter
        .user_funding(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(50_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(f_cap.items.len(), 64 * 500);
    assert!(f_cap.truncated);

    assert!(
        adapter
            .user_ledger(
                &ctx,
                vec![perp_route.clone()],
                user,
                UnixMillis::new(2_000).unwrap(),
                Some(UnixMillis::new(1_000).unwrap()),
            )
            .await
            .is_err()
    );

    *scenario.lock() = SmolStr::new_static("ledger_500_200");
    let l_page = adapter
        .user_ledger(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(2_000_000).unwrap(),
            Some(UnixMillis::new(3_000_000).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(l_page.items.len(), 700);
    assert!(!l_page.truncated);
    assert_eq!(*last_ledger_end.lock(), Some(3_000_000));

    *scenario.lock() = SmolStr::new_static("ledger_2000_650_overlap");
    let l_overlap = adapter
        .user_ledger(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(3_000_000).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(l_overlap.items.len(), 2_649);
    assert!(!l_overlap.truncated);
    assert_eq!(*last_ledger_end.lock(), None);

    *scenario.lock() = SmolStr::new_static("ledger_end_stop");
    let l_stop = adapter
        .user_ledger(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(4_000_000).unwrap(),
            Some(UnixMillis::new(4_000_100).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(l_stop.items.len(), 500);
    assert!(!l_stop.truncated);

    *scenario.lock() = SmolStr::new_static("ledger_64_pages");
    let l_cap = adapter
        .user_ledger(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(l_cap.items.len(), 64 * 500);
    assert!(l_cap.truncated);

    *scenario.lock() = SmolStr::new_static("fills_crosses_10k");
    let fills_12k = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(90_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fills_12k.items.len(), 12_500);
    assert!(!fills_12k.truncated);

    *scenario.lock() = SmolStr::new_static("fills_8_page_cap");
    let fills_cap = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(90_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fills_cap.items.len(), 8_000);
    assert!(fills_cap.truncated);

    *scenario.lock() = SmolStr::new_static("fills_same_ms_then_short");
    let fills_same_ms = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(90_000_000).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fills_same_ms.items.len(), 2_010);
    assert!(fills_same_ms.truncated);

    *scenario.lock() = SmolStr::new_static("fills_route_filtered_end_repeat");
    let fills_filtered = adapter
        .user_fills_by_time(
            &ctx,
            vec![perp_route.clone()],
            user,
            UnixMillis::new(1_000_000).unwrap(),
            UnixMillis::new(1_002_000).unwrap(),
        )
        .await
        .unwrap();
    assert!(fills_filtered.items.is_empty());
    assert!(fills_filtered.truncated);

    *scenario.lock() = SmolStr::new_static("hist_2k_cap");
    let hist_2k = adapter
        .historical_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(hist_2k.items.len(), 2_000);
    assert!(hist_2k.truncated);

    *scenario.lock() = SmolStr::new_static("fills_2k_cap");
    let fills_2k = adapter
        .user_fills(&ctx, vec![perp_route], user, false)
        .await
        .unwrap();
    assert_eq!(fills_2k.items.len(), 2_000);
    assert!(fills_2k.truncated);
}

#[tokio::test]
async fn rate_limiter_dynamic_debit_weights_and_inflight_semaphore() {
    let cancel = CancellationToken::new();
    let limiter = RateLimiter::new(RateLimitConfig {
        capacity: 100,
        refill_interval: Duration::from_millis(200),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(20),
    });

    limiter.debit_returned_items(0);
    limiter.debit_returned_items(19);
    let t0 = tokio::time::Instant::now();
    limiter.acquire(100, &cancel).await.unwrap();
    assert!(t0.elapsed() < Duration::from_millis(80));

    let limiter2 = RateLimiter::new(RateLimitConfig {
        capacity: 100,
        refill_interval: Duration::from_millis(200),
        max_retries: 1,
        base_retry_delay: Duration::from_millis(5),
        max_retry_delay: Duration::from_millis(20),
    });
    limiter2.acquire(100, &cancel).await.unwrap();
    limiter2.debit_returned_items(400);
    let t1 = tokio::time::Instant::now();
    limiter2.acquire(1, &cancel).await.unwrap();
    assert!(t1.elapsed() >= Duration::from_millis(25));

    limiter2.debit_returned_items(usize::MAX);

    let inflight = Arc::new(AtomicU32::new(0));
    let peak = Arc::new(AtomicU32::new(0));
    let inflight_srv = Arc::clone(&inflight);
    let peak_srv = Arc::clone(&peak);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let inf = Arc::clone(&inflight_srv);
            let pk = Arc::clone(&peak_srv);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |req: Request<Incoming>| {
                            let inf = Arc::clone(&inf);
                            let pk = Arc::clone(&pk);
                            async move {
                                let bytes = read_incoming_body(req.into_body()).await;
                                let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                                    .unwrap_or(serde_json::Value::Null);
                                let cur = inf.fetch_add(1, Ordering::AcqRel) + 1;
                                pk.fetch_max(cur, Ordering::AcqRel);
                                tokio::time::sleep(Duration::from_millis(25)).await;
                                inf.fetch_sub(1, Ordering::AcqRel);
                                let kind =
                                    parsed.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                let body = match kind {
                                    "userRole" => r#"{"role":"user"}"#.to_owned(),
                                    "userVaultEquities" => "[]".to_owned(),
                                    _ => r#""default""#.to_owned(),
                                };
                                Ok::<_, hyper::Error>(
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .body(body)
                                        .unwrap(),
                                )
                            }
                        }),
                    )
                    .await;
            });
        }
    });

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = Arc::new(HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    ));
    let route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let mut futs = Vec::with_capacity(24);
    for i in 0u8..24 {
        let ad = Arc::clone(&adapter);
        let c = ctx.clone();
        let r = route.clone();
        futs.push(async move {
            let user = EvmAddress::from_bytes([i + 1; 20]);
            ad.user_abstraction(&c, r, user).await.unwrap()
        });
    }
    let results = futures::future::join_all(futs).await;
    assert_eq!(results.len(), 24);
    let observed_peak = peak.load(Ordering::Acquire);
    assert!(
        observed_peak <= 8,
        "peak inflight {observed_peak} exceeded 8"
    );
    assert!(observed_peak >= 2, "expected concurrent requests");

    let tight_adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        RateLimitConfig {
            capacity: 60,
            refill_interval: Duration::from_millis(120),
            max_retries: 1,
            base_retry_delay: Duration::from_millis(5),
            max_retry_delay: Duration::from_millis(20),
        },
    );
    let u1 = EvmAddress::from_bytes([0x51; 20]);
    let u2 = EvmAddress::from_bytes([0x52; 20]);
    assert_eq!(
        tight_adapter
            .user_role(&ctx, route.clone(), u1)
            .await
            .unwrap(),
        HyperliquidUserRole::User
    );
    let t_role = tokio::time::Instant::now();
    assert!(
        tight_adapter
            .user_vault_equities(&ctx, vec![route.clone()], u2)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(t_role.elapsed() >= Duration::from_millis(30));

    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert_eq!(
        tight_adapter
            .client()
            .post_info_bytes(
                &ctx,
                "userRole",
                None,
                Bytes::from_static(b"{}"),
                2,
                &pre_cancel
            )
            .await
            .err(),
        Some(MarketError::Cancelled)
    );

    let mut holders = Vec::with_capacity(8);
    for _ in 0..8 {
        let ad = Arc::clone(&adapter);
        let c = ctx.clone();
        let r = route.clone();
        holders.push(tokio::spawn(async move {
            let _ = ad
                .user_abstraction(&c, r, EvmAddress::from_bytes([0x61; 20]))
                .await;
        }));
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
    let mid_cancel = CancellationToken::new();
    let cancel_trigger = mid_cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        cancel_trigger.cancel();
    });
    let blocked_res = adapter
        .client()
        .post_info_bytes(
            &ctx,
            "userAbstraction",
            None,
            Bytes::from_static(br#"{"type":"userAbstraction","user":"0x1111111111111111111111111111111111111111"}"#),
            2,
            &mid_cancel,
        )
        .await;
    assert_eq!(blocked_res.err(), Some(MarketError::Cancelled));
    for h in holders {
        let _ = h.await;
    }
}

#[tokio::test]
async fn wire_extended_fields_and_num_decimal() {
    assert_eq!(
        serde_json::from_str::<WireNumDecimal>(r#""12.34""#)
            .unwrap()
            .0,
        Decimal::new(1234, 2)
    );
    assert_eq!(
        serde_json::from_str::<WireNumDecimal>("-5").unwrap().0,
        Decimal::from(-5)
    );
    assert_eq!(
        serde_json::from_str::<WireNumDecimal>("42").unwrap().0,
        Decimal::from(42)
    );
    assert!(
        serde_json::from_str::<WireNumDecimal>("0.077345")
            .unwrap()
            .0
            > Decimal::ZERO
    );
    assert!(serde_json::from_str::<WireNumDecimal>(r#""bad""#).is_err());
    assert!(serde_json::from_str::<WireNumDecimal>("1e100").is_err());
    assert!(serde_json::from_str::<WireNumDecimal>("false").is_err());

    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other = EvmAddress::parse("0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap();
    let vault = EvmAddress::parse("0xcccccccccccccccccccccccccccccccccccccccc").unwrap();

    let mut nested_order = serde_json::json!({
        "coin": "BTC", "side": "B", "limitPx": "60000.0", "sz": "0.1", "oid": 606,
        "timestamp": 1_700_000_000_006i64, "orderType": "Limit", "tif": "LiquidationMarket",
        "triggerCondition": "", "cloid": ""
    });
    for depth in (1..=5).rev() {
        let tif = match depth {
            1 => "Gtc",
            2 => "Ioc",
            3 => "Alo",
            4 => "FrontendMarket",
            _ => "UnknownTif",
        };
        let cond = if depth == 1 {
            "Price above 65000"
        } else {
            "N/A"
        };
        nested_order = serde_json::json!({
            "coin": "BTC", "side": "B", "limitPx": "60000.0", "sz": "0.1", "oid": 600 + depth,
            "timestamp": 1_700_000_000_000i64 + depth as i64, "orderType": "Limit",
            "tif": tif, "triggerCondition": cond, "cloid": format!("0xcloid{depth}"),
            "children": [nested_order]
        });
    }

    let user_hex = user.to_hex();
    let other_hex = other.to_hex();
    let vault_hex = vault.to_hex();
    let addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let body = match kind {
            "spotClearinghouseState" => serde_json::json!({
                "balances": [
                    { "coin": "USDC", "token": 0, "total": "1000.0", "hold": "50.0", "entryNtl": "1000.0" },
                    { "coin": "HYPE", "token": 150, "total": "10.0", "hold": "0.0" }
                ],
                "portfolioMarginEnabled": true,
                "portfolioMarginRatio": "0.18",
                "tokenToAvailableAfterMaintenance": [
                    [0, "800.0"],
                    [150, "9.5"],
                    [1, "20.0"],
                    [999, "1.25"]
                ]
            })
            .to_string(),
            "clearinghouseState" => serde_json::json!({
                "marginSummary": { "accountValue": "5000.0", "totalNtlPos": "10000.0", "totalRawUsd": "4000.0", "totalMarginUsed": "500.0" },
                "crossMarginSummary": { "accountValue": "5000.0", "totalNtlPos": "10000.0", "totalRawUsd": "4000.0", "totalMarginUsed": "500.0" },
                "crossMaintenanceMarginUsed": "250.0",
                "withdrawable": "4500.0",
                "assetPositions": [{
                    "position": {
                        "coin": "BTC", "szi": "0.1", "entryPx": "60000.0", "positionValue": "6500.0",
                        "unrealizedPnl": "500.0", "marginUsed": "650.0",
                        "leverage": { "type": "isolated", "value": 10, "rawUsd": "-5350.0" },
                        "cumFunding": { "allTime": "-12.5", "sinceOpen": "-3.25", "sinceChange": "-0.75" }
                    }
                }]
            })
            .to_string(),
            "frontendOpenOrders" => serde_json::json!([nested_order]).to_string(),
            "historicalOrders" => serde_json::json!([{
                "order": {
                    "coin": "BTC", "side": "A", "limitPx": "70000.0", "sz": "0.2", "origSz": "0.2",
                    "oid": 901, "timestamp": 1_700_000_000_000i64, "orderType": "Limit",
                    "tif": "Alo", "triggerCondition": "Price below 70000", "cloid": "0xhist1"
                },
                "status": "filled",
                "statusTimestamp": 1_700_000_001_000i64
            }])
            .to_string(),
            "userFills" => serde_json::json!([
                {
                    "coin": "BTC", "px": "65000.0", "sz": "0.1", "side": "B",
                    "time": 1_700_000_000_000i64, "startPosition": "0.0", "closedPnl": "0.0",
                    "oid": 1, "crossed": true, "fee": "2.0", "feeToken": "USDC",
                    "builderFee": "0.15", "twapId": 77, "tid": 1,
                    "liquidation": { "liquidatedUser": other_hex.as_str(), "markPx": "64950.0", "method": "backstop" }
                },
                {
                    "coin": "BTC", "px": "64900.0", "sz": "0.1", "side": "A",
                    "time": 1_700_000_001_000i64, "startPosition": "0.1", "closedPnl": "-10.0",
                    "oid": 2, "crossed": true, "fee": "2.0", "feeToken": "USDC", "tid": 2,
                    "liquidation": {}
                }
            ])
            .to_string(),
            "userNonFundingLedgerUpdates" => serde_json::json!([
                {
                    "time": 1_700_000_000_000i64, "hash": "0x0000000000000000000000000000000000000000000000000000000000000001",
                    "delta": {
                        "type": "liquidation", "leverageType": "Cross", "accountValue": "100.0",
                        "liquidatedNtlPos": "5000.0", "liquidatedPositions": [{ "coin": "BTC", "szi": "0.1" }]
                    }
                },
                {
                    "time": 1_700_000_000_000i64, "hash": "0x0000000000000000000000000000000000000000000000000000000000000001",
                    "delta": {
                        "type": "liquidation", "leverageType": "Isolated", "accountValue": "50.0",
                        "liquidatedNtlPos": "2000.0", "liquidatedPositions": [{ "coin": "ETH", "szi": "-1.0" }]
                    }
                },
                {
                    "time": 1_700_000_000_100i64,
                    "delta": { "type": "borrowLend", "operation": "supply", "interestAmount": "1.25", "token": "USDC", "amount": "100.0" }
                },
                {
                    "time": 1_700_000_000_200i64,
                    "delta": { "type": "cStakingTransfer", "isDeposit": true, "token": "HYPE", "amount": "50.0" }
                },
                {
                    "time": 1_700_000_000_300i64,
                    "delta": { "type": "cStakingTransfer", "isDeposit": false, "token": "HYPE", "amount": "25.0" }
                },
                {
                    "time": 1_700_000_000_400i64,
                    "delta": { "type": "vaultWithdraw", "vault": vault_hex.as_str(), "commission": "3.5", "netWithdrawnUsd": "500.0" }
                },
                {
                    "time": 1_700_000_000_500i64,
                    "delta": { "type": "customVaultEvent", "vault": vault_hex.as_str(), "usdc": "10.0" }
                },
                {
                    "time": 1_700_000_000_600i64,
                    "delta": { "type": "send", "user": user_hex.as_str(), "destination": other_hex.as_str(), "fee": "0.1", "amount": "100.0", "token": "USDC" }
                },
                {
                    "time": 1_700_000_000_700i64,
                    "delta": { "type": "deposit", "usdc": "100.0" }
                }
            ])
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{addr}/info")),
            ws_url: SmolStr::new_static("ws://127.0.0.1:1/ws"),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);

    let spot = adapter.spot_state(&ctx, spot_route, user).await.unwrap();
    assert!(spot.portfolio_margin_enabled);
    assert_eq!(spot.portfolio_margin_ratio, Some(Decimal::new(18, 2)));
    assert_eq!(spot.balances[0].token_index, Some(0));
    assert_eq!(spot.available_after_maintenance.len(), 4);
    assert_eq!(spot.available_after_maintenance[0].asset.as_str(), "USDC");
    assert_eq!(spot.available_after_maintenance[1].asset.as_str(), "HYPE");
    assert_eq!(spot.available_after_maintenance[2].asset.as_str(), "PURR");
    assert_eq!(
        spot.available_after_maintenance[3].asset.as_str(),
        "TOKEN#999"
    );

    let perp = adapter
        .perpetual_state(&ctx, perp_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(perp.collateral_token_index, 0);
    assert_eq!(perp.collateral_token.as_str(), "USDC");
    let pos = &perp.positions[0];
    assert_eq!(pos.funding_all_time, Some(Decimal::new(-125, 1)));
    assert_eq!(pos.funding_since_open, Decimal::new(-325, 2));
    assert_eq!(pos.funding_since_change, Some(Decimal::new(-75, 2)));
    assert_eq!(pos.leverage.unwrap().raw_usd, Some(Decimal::new(-5350, 0)));

    let open = adapter
        .open_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].tif, Some(HyperliquidTimeInForce::Gtc));
    assert_eq!(
        open[0].trigger_condition.as_deref(),
        Some("Price above 65000")
    );
    assert_eq!(open[0].cloid.as_deref(), Some("0xcloid1"));
    let c1 = &open[0].children[0];
    assert_eq!(c1.tif, Some(HyperliquidTimeInForce::Ioc));
    assert_eq!(c1.trigger_condition, None);
    let c2 = &c1.children[0];
    assert_eq!(c2.tif, Some(HyperliquidTimeInForce::Alo));
    let c3 = &c2.children[0];
    assert_eq!(c3.tif, Some(HyperliquidTimeInForce::FrontendMarket));
    let c4 = &c3.children[0];
    assert_eq!(c4.tif, None);
    assert!(c4.children.is_empty());

    let hist = adapter
        .historical_orders(&ctx, vec![perp_route.clone()], user)
        .await
        .unwrap();
    assert_eq!(hist.items[0].tif, Some(HyperliquidTimeInForce::Alo));
    assert_eq!(
        hist.items[0].trigger_condition.as_deref(),
        Some("Price below 70000")
    );
    assert_eq!(hist.items[0].cloid.as_deref(), Some("0xhist1"));

    let fills = adapter
        .user_fills(&ctx, vec![perp_route.clone()], user, false)
        .await
        .unwrap();
    assert_eq!(fills.items[0].builder_fee, Some(Decimal::new(15, 2)));
    assert_eq!(fills.items[0].twap_id, Some(77));
    let liq0 = fills.items[0].liquidation.unwrap();
    assert_eq!(liq0.liquidated_user, Some(other));
    assert_eq!(liq0.mark_price, Some(Decimal::new(64950, 0)));
    assert_eq!(liq0.method, HyperliquidLiquidationMethod::Backstop);
    let liq1 = fills.items[1].liquidation.unwrap();
    assert!(fills.items[1].is_liquidation());
    assert_eq!(liq1.liquidated_user, None);
    assert_eq!(liq1.method, HyperliquidLiquidationMethod::Other);

    let ledger = adapter
        .user_ledger(&ctx, vec![perp_route], user, UnixMillis::ZERO, None)
        .await
        .unwrap();
    assert_eq!(ledger.items.len(), 9);
    assert_eq!(ledger.items[0].transfer_direction, None);
    assert!(matches!(
        ledger.items[0].detail,
        Some(HyperliquidLedgerDetail::Liquidation {
            leverage_mode: Some(HyperliquidMarginMode::Cross),
            ..
        })
    ));
    assert!(matches!(
        ledger.items[1].detail,
        Some(HyperliquidLedgerDetail::Liquidation {
            leverage_mode: Some(HyperliquidMarginMode::Isolated),
            ..
        })
    ));
    assert_eq!(ledger.items[2].transfer_direction, None);
    assert!(matches!(
        ledger.items[2].detail,
        Some(HyperliquidLedgerDetail::BorrowLend { .. })
    ));
    assert_eq!(
        ledger.items[3].transfer_direction,
        Some(HyperliquidTransferDirection::Outgoing)
    );
    assert_eq!(
        ledger.items[3].detail,
        Some(HyperliquidLedgerDetail::StakingTransfer { is_deposit: true })
    );
    assert_eq!(
        ledger.items[4].transfer_direction,
        Some(HyperliquidTransferDirection::Incoming)
    );
    assert_eq!(
        ledger.items[4].detail,
        Some(HyperliquidLedgerDetail::StakingTransfer { is_deposit: false })
    );
    assert_eq!(
        ledger.items[5].detail,
        Some(HyperliquidLedgerDetail::Vault {
            vault: Some(vault),
            commission: Some(Decimal::new(35, 1)),
        })
    );
    assert_eq!(
        ledger.items[6].detail,
        Some(HyperliquidLedgerDetail::Vault {
            vault: Some(vault),
            commission: None,
        })
    );
    assert_eq!(
        ledger.items[7].detail,
        Some(HyperliquidLedgerDetail::Transfer {
            source: Some(user),
            destination: Some(other),
            fee: Some(Decimal::new(1, 1)),
        })
    );
    assert_eq!(ledger.items[8].detail, None);
}

#[tokio::test]
async fn hip3_collateral_token_end_to_end() {
    let http_addr = spawn_http_server(|req| {
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let dex = req.get("dex").and_then(|v| v.as_str());
        let body = match (kind, dex) {
            ("meta", None) => serde_json::json!({
                "universe": [{ "name": "BTC", "szDecimals": 4, "isDelisted": false }],
                "collateralToken": 0
            })
            .to_string(),
            ("spotMeta", None) => serde_json::json!({
                "tokens": [
                    { "name": "USDC", "szDecimals": 8, "index": 0 },
                    { "name": "USDE", "szDecimals": 6, "index": 235 },
                    { "name": "USDT0", "szDecimals": 6, "index": 268 },
                    { "name": "USDH", "szDecimals": 6, "index": 360 }
                ],
                "universe": [
                    { "tokens": [360, 0], "name": "USDH/USDC", "index": 1 }
                ]
            })
            .to_string(),
            ("perpDexs", None) => serde_json::json!([
                null,
                { "name": "flx" },
                { "name": "hyna", "collateralToken": 235 },
                { "name": "xyz" },
                { "name": "unk", "collateralToken": 999 }
            ])
            .to_string(),
            ("meta", Some("flx")) => serde_json::json!({
                "universe": [{ "name": "flx:TSLA", "szDecimals": 2, "isDelisted": false }],
                "collateralToken": 360
            })
            .to_string(),
            ("meta", Some("hyna")) => serde_json::json!({
                "universe": [{ "name": "hyna:BTC", "szDecimals": 4, "isDelisted": false }]
            })
            .to_string(),
            ("meta", Some("xyz")) => serde_json::json!({
                "universe": [{ "name": "xyz:NVDA", "szDecimals": 2, "isDelisted": false }],
                "collateralToken": 0
            })
            .to_string(),
            ("meta", Some("unk")) => serde_json::json!({
                "universe": [{ "name": "unk:FOO", "szDecimals": 2, "isDelisted": false }],
                "collateralToken": 999
            })
            .to_string(),
            ("outcomeMeta", None) => r#"{"outcomes":[],"questions":[]}"#.to_owned(),
            ("outcomeTemplates", None) => "[]".to_owned(),
            ("metaAndAssetCtxs", Some("flx")) => serde_json::json!([
                {
                    "universe": [{ "name": "flx:TSLA", "szDecimals": 2, "isDelisted": false }],
                    "collateralToken": 360
                },
                [{
                    "prevDayPx": "240.0", "markPx": "250.0", "midPx": "250.1",
                    "oraclePx": "250.0", "dayBaseVlm": "100.0", "dayNtlVlm": "25000.0",
                    "funding": "0.0001", "openInterest": "50.0"
                }]
            ])
            .to_string(),
            ("metaAndAssetCtxs", Some("hyna")) => serde_json::json!([
                {
                    "universe": [{ "name": "hyna:BTC", "szDecimals": 4, "isDelisted": false }]
                },
                [{
                    "prevDayPx": "67000.0", "markPx": "68000.0", "midPx": "68001.0",
                    "oraclePx": "68000.0", "dayBaseVlm": "10.0", "dayNtlVlm": "680000.0",
                    "funding": "0.0001", "openInterest": "2.0"
                }]
            ])
            .to_string(),
            ("clearinghouseState", Some("flx")) => serde_json::json!({
                "marginSummary": { "accountValue": "1000.0", "totalNtlPos": "2500.0", "totalRawUsd": "800.0", "totalMarginUsed": "200.0" },
                "crossMarginSummary": { "accountValue": "1000.0", "totalNtlPos": "2500.0", "totalRawUsd": "800.0", "totalMarginUsed": "200.0" },
                "crossMaintenanceMarginUsed": "100.0",
                "withdrawable": "800.0",
                "assetPositions": [{
                    "position": { "coin": "flx:TSLA", "szi": "10.0", "entryPx": "245.0", "positionValue": "2500.0", "unrealizedPnl": "50.0" }
                }]
            })
            .to_string(),
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ws = spawn_mock_ws_server().await;
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    let loaded = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let flx_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/flx");
    let hyna_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/hyna");
    let xyz_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let unk_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/unk");
    let tsla_key = ListingKey::new(flx_route.clone(), "TSLA/USDH:USDH");
    let hyna_btc = ListingKey::new(hyna_route.clone(), "BTC/USDE:USDE");

    assert!(loaded.listings.iter().any(|l| l.key == tsla_key));
    assert!(loaded.listings.iter().any(|l| l.key == hyna_btc));
    assert!(
        loaded
            .listings
            .iter()
            .any(|l| l.key == ListingKey::new(xyz_route.clone(), "NVDA/USDC:USDC"))
    );
    let unk_key = ListingKey::new(unk_route, "FOO/USDC:USDC");
    assert!(loaded.listings.iter().any(|l| l.key == unk_key));

    assert_eq!(
        adapter.resolve_wire_coin(&tsla_key).unwrap().as_str(),
        "flx:TSLA"
    );
    assert_eq!(
        CatalogIndex::default()
            .resolve_wire_coin(&tsla_key)
            .unwrap()
            .as_str(),
        "flx:TSLA"
    );
    assert!(
        CatalogIndex::default()
            .resolve_wire_coin(&ListingKey::new(flx_route.clone(), "TSLA/USDH:USDC"))
            .is_err()
    );
    assert_eq!(
        adapter
            .catalog()
            .load()
            .resolve_listing_for_coin("flx:NEWCOIN", std::slice::from_ref(&flx_route)),
        Some(ListingKey::new(flx_route.clone(), "NEWCOIN/USDH:USDH"))
    );

    let flx_tickers = adapter.all_tickers(&ctx, flx_route.clone()).await.unwrap();
    assert_eq!(flx_tickers.len(), 1);
    assert_eq!(flx_tickers[0].listing, tsla_key);

    let hyna_tickers = adapter.all_tickers(&ctx, hyna_route.clone()).await.unwrap();
    assert_eq!(hyna_tickers.len(), 1);
    assert_eq!(hyna_tickers[0].listing, hyna_btc);

    let flx_ticker = adapter.ticker(&ctx, tsla_key.clone()).await.unwrap();
    assert_eq!(flx_ticker.listing, tsla_key);

    let flx_snaps = adapter
        .all_perp_snapshots(&ctx, flx_route.clone())
        .await
        .unwrap();
    assert_eq!(flx_snaps.len(), 1);
    assert_eq!(flx_snaps[0].listing, tsla_key);

    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let perp = adapter
        .perpetual_state(&ctx, flx_route.clone(), user)
        .await
        .unwrap();
    assert_eq!(perp.collateral_token_index, 360);
    assert_eq!(perp.collateral_token.as_str(), "USDH");
    assert_eq!(perp.positions[0].listing, tsla_key);

    let core_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let mut ch_s = adapter
        .subscribe_clearinghouse_state(&ctx, vec![core_perp, flx_route.clone()], user)
        .await
        .unwrap();
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "allDexsClearinghouseState",
            "data": {
                "user": user.to_hex().as_str(),
                "clearinghouseStates": [
                    ["flx", {
                        "marginSummary": { "accountValue": "1000.0" },
                        "assetPositions": [{ "position": { "coin": "TSLA", "szi": "5.0", "unrealizedPnl": "20.0" } }]
                    }]
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut ch_s).await {
        HyperliquidWalletUpdate::ClearinghouseState { state, .. } => {
            assert_eq!(state.dex_states.len(), 1);
            assert_eq!(state.dex_states[0].collateral_token_index, 360);
            assert_eq!(state.dex_states[0].collateral_token.as_str(), "USDH");
            assert_eq!(state.dex_states[0].positions[0].listing, tsla_key);
        }
        other => panic!("unexpected update: {other:?}"),
    }
}

#[tokio::test]
async fn wallet_new_endpoints_and_caches() {
    let vault_hits = Arc::new(AtomicU32::new(0));
    let role_hits = Arc::new(AtomicU32::new(0));
    let mode_state = Arc::new(Mutex::new(SmolStr::new_static("default")));
    let health_state = Arc::new(Mutex::new(SmolStr::new_static("healthy")));
    let sub_mode = Arc::new(Mutex::new(SmolStr::new_static("null")));

    let v_hits = Arc::clone(&vault_hits);
    let r_hits = Arc::clone(&role_hits);
    let m_srv = Arc::clone(&mode_state);
    let h_srv = Arc::clone(&health_state);
    let s_srv = Arc::clone(&sub_mode);

    let vault_parent = EvmAddress::from_bytes([0x10; 20]);
    let vault_child = EvmAddress::from_bytes([0x11; 20]);
    let vault_normal = EvmAddress::from_bytes([0x12; 20]);
    let vault_none = EvmAddress::from_bytes([0x13; 20]);
    let vault_bad_addr = EvmAddress::from_bytes([0x14; 20]);
    let vault_bad_leader = EvmAddress::from_bytes([0x15; 20]);
    let vault_unknown_rel = EvmAddress::from_bytes([0x16; 20]);

    let role_user = EvmAddress::from_bytes([0x21; 20]);
    let role_vault = EvmAddress::from_bytes([0x22; 20]);
    let role_sub = EvmAddress::from_bytes([0x23; 20]);
    let role_agent = EvmAddress::from_bytes([0x24; 20]);
    let role_missing = EvmAddress::from_bytes([0x25; 20]);
    let role_unknown = EvmAddress::from_bytes([0x26; 20]);
    let role_bad_sub = EvmAddress::from_bytes([0x27; 20]);
    let role_bad_agent = EvmAddress::from_bytes([0x28; 20]);

    let master_hex = role_user.to_hex();
    let child_hex = vault_child.to_hex();
    let parent_hex = vault_parent.to_hex();
    let normal_hex = vault_normal.to_hex();
    let unk_rel_hex = vault_unknown_rel.to_hex();
    let bad_leader_hex = vault_bad_leader.to_hex();

    let http_addr = spawn_http_server(move |req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        let kind = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let user_arg = req.get("user").and_then(|v| v.as_str()).unwrap_or("");
        let vault_arg = req
            .get("vaultAddress")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let body = match kind {
            "userAbstraction" => format!(r#""{}""#, m_srv.lock().as_str()),
            "borrowLendUserState" => serde_json::json!({
                "tokenToState": [
                    [0, { "borrow": { "basis": "10.0", "value": "10.5" }, "supply": { "basis": "0.0", "value": "0.0" } }],
                    [1, { "borrow": { "basis": "0.0", "value": "0.0" }, "supply": { "basis": "5.0", "value": "5.2" } }],
                    [999, { "borrow": { "basis": "0.0", "value": "0.0" }, "supply": { "basis": "1.0", "value": "1.0" } }]
                ],
                "health": h_srv.lock().as_str(),
                "healthFactor": 2.45
            })
            .to_string(),
            "delegatorSummary" => serde_json::json!({
                "delegated": "500.5", "undelegated": "10.0",
                "totalPendingWithdrawal": "25.0", "nPendingWithdrawals": 2
            })
            .to_string(),
            "delegations" => {
                if user_arg.eq_ignore_ascii_case(role_bad_sub.to_hex().as_str()) {
                    r#"[{"validator":"not-an-addr","amount":"1.0","lockedUntilTimestamp":1700000000000}]"#.to_owned()
                } else {
                    serde_json::json!([{
                        "validator": master_hex.as_str(),
                        "amount": "500.5",
                        "lockedUntilTimestamp": 1_700_000_000_000i64
                    }])
                    .to_string()
                }
            }
            "delegatorRewards" => serde_json::json!([
                { "time": 1_700_000_000_000i64, "source": "delegation", "totalAmount": "1.5" },
                { "time": 1_700_000_001_000i64, "source": "commission", "totalAmount": "0.5" },
                { "time": 1_700_000_002_000i64, "source": "bonus", "totalAmount": "0.1" }
            ])
            .to_string(),
            "vaultDetails" => {
                v_hits.fetch_add(1, Ordering::AcqRel);
                if vault_arg.eq_ignore_ascii_case(parent_hex.as_str()) {
                    serde_json::json!({
                        "vaultAddress": parent_hex.as_str(),
                        "name": "HLP",
                        "leader": master_hex.as_str(),
                        "description": "Community vault",
                        "apr": 0.085,
                        "leaderFraction": 0.01,
                        "leaderCommission": 0.0,
                        "maxDistributable": 5000000.5,
                        "maxWithdrawable": 0,
                        "portfolio": [
                            ["week", { "accountValueHistory": [[1000, "100.0"], [2000, "200.0"]], "pnlHistory": [], "vlm": "50.0" }],
                            ["day", { "accountValueHistory": [[1000, "140000000.0"], [2000, "141234567.89"]], "pnlHistory": [[1000, "1.0"]], "vlm": "99.0" }]
                        ],
                        "followers": [{"user":"0x1"}, {"user":"0x2"}, {"user":"0x3"}],
                        "isClosed": false,
                        "allowDeposits": true,
                        "alwaysCloseOnWithdraw": false,
                        "relationship": { "type": "parent", "data": { "childAddresses": [child_hex.as_str(), "invalid"] } }
                    })
                    .to_string()
                } else if vault_arg.eq_ignore_ascii_case(child_hex.as_str()) {
                    serde_json::json!({
                        "vaultAddress": child_hex.as_str(),
                        "name": "HLP Child",
                        "leader": master_hex.as_str(),
                        "apr": 0.05,
                        "portfolio": [
                            ["week", { "accountValueHistory": [[1000, "50000.0"]] }]
                        ],
                        "followers": [],
                        "relationship": { "type": "child", "data": { "parent": parent_hex.as_str() } }
                    })
                    .to_string()
                } else if vault_arg.eq_ignore_ascii_case(normal_hex.as_str()) {
                    serde_json::json!({
                        "vaultAddress": normal_hex.as_str(),
                        "name": "Normal Vault",
                        "leader": master_hex.as_str(),
                        "relationship": { "type": "normal" }
                    })
                    .to_string()
                } else if vault_arg.eq_ignore_ascii_case(vault_none.to_hex().as_str()) {
                    "null".to_owned()
                } else if vault_arg.eq_ignore_ascii_case(vault_bad_addr.to_hex().as_str()) {
                    serde_json::json!({
                        "vaultAddress": "bad-vault",
                        "name": "Bad",
                        "leader": master_hex.as_str()
                    })
                    .to_string()
                } else if vault_arg.eq_ignore_ascii_case(bad_leader_hex.as_str()) {
                    serde_json::json!({
                        "vaultAddress": bad_leader_hex.as_str(),
                        "name": "Bad Leader",
                        "leader": "bad-leader"
                    })
                    .to_string()
                } else if vault_arg.eq_ignore_ascii_case(unk_rel_hex.as_str()) {
                    serde_json::json!({
                        "vaultAddress": unk_rel_hex.as_str(),
                        "name": "Unknown Rel",
                        "leader": master_hex.as_str(),
                        "relationship": { "type": "child", "data": {} }
                    })
                    .to_string()
                } else {
                    "null".to_owned()
                }
            }
            "subAccounts" => match s_srv.lock().as_str() {
                "null" => "null".to_owned(),
                "empty" => "[]".to_owned(),
                "bad_sub" => serde_json::json!([{
                    "name": "Bad",
                    "subAccountUser": "bad",
                    "master": master_hex.as_str(),
                    "clearinghouseState": {},
                    "spotState": { "balances": [] }
                }])
                .to_string(),
                "bad_master" => serde_json::json!([{
                    "name": "BadM",
                    "subAccountUser": child_hex.as_str(),
                    "master": "bad",
                    "clearinghouseState": {},
                    "spotState": { "balances": [] }
                }])
                .to_string(),
                _ => serde_json::json!([{
                    "name": "Alpha Sub",
                    "subAccountUser": child_hex.as_str(),
                    "master": master_hex.as_str(),
                    "clearinghouseState": {
                        "marginSummary": { "accountValue": "2500.0" },
                        "assetPositions": [{ "position": { "coin": "BTC", "szi": "0.05", "unrealizedPnl": "12.0" } }]
                    },
                    "spotState": {
                        "balances": [{ "coin": "USDC", "token": 0, "total": "300.0", "hold": "0.0" }]
                    }
                }])
                .to_string(),
            },
            "userRole" => {
                r_hits.fetch_add(1, Ordering::AcqRel);
                if user_arg.eq_ignore_ascii_case(role_user.to_hex().as_str()) {
                    r#"{"role":"user"}"#.to_owned()
                } else if user_arg.eq_ignore_ascii_case(role_vault.to_hex().as_str()) {
                    r#"{"role":"vault"}"#.to_owned()
                } else if user_arg.eq_ignore_ascii_case(role_sub.to_hex().as_str()) {
                    serde_json::json!({ "role": "subAccount", "data": { "master": master_hex.as_str() } }).to_string()
                } else if user_arg.eq_ignore_ascii_case(role_agent.to_hex().as_str()) {
                    serde_json::json!({ "role": "agent", "data": { "user": master_hex.as_str() } }).to_string()
                } else if user_arg.eq_ignore_ascii_case(role_missing.to_hex().as_str()) {
                    r#"{"role":"missing"}"#.to_owned()
                } else if user_arg.eq_ignore_ascii_case(role_unknown.to_hex().as_str()) {
                    r#"{"role":"validator"}"#.to_owned()
                } else if user_arg.eq_ignore_ascii_case(role_bad_sub.to_hex().as_str()) {
                    r#"{"role":"subAccount","data":{"master":"bad"}}"#.to_owned()
                } else if user_arg.eq_ignore_ascii_case(role_bad_agent.to_hex().as_str()) {
                    r#"{"role":"agent"}"#.to_owned()
                } else {
                    r#"{"role":"user"}"#.to_owned()
                }
            }
            "userFees" => {
                if user_arg.eq_ignore_ascii_case(role_vault.to_hex().as_str()) {
                    serde_json::json!({
                        "dailyUserVlm": [{ "date": "bad-date", "userCross": "100.0", "userAdd": "50.0", "exchange": "1000.0" }],
                        "stakingLink": { "type": "stakingUser", "tradingUser": master_hex.as_str() }
                    })
                    .to_string()
                } else {
                    serde_json::json!({
                        "dailyUserVlm": [
                            { "date": "2026-12-27", "userCross": "15000000.0", "userAdd": "5000000.0", "exchange": "5000000000.0" },
                            { "date": "2026-12-28", "userCross": "10000000.0", "userAdd": "1000000.0", "exchange": "6000000000.0" }
                        ],
                        "feeSchedule": {
                            "tiers": {
                                "vip": [
                                    { "ntlCutoff": "5000000.0" },
                                    { "ntlCutoff": "25000000.0" },
                                    { "ntlCutoff": "100000000.0" }
                                ]
                            }
                        },
                        "userCrossRate": "0.00035",
                        "userAddRate": "0.00008",
                        "userSpotCrossRate": "0.0005",
                        "userSpotAddRate": "0.0002",
                        "activeReferralDiscount": "0.04",
                        "activeStakingDiscount": { "bpsOfMaxSupply": "5.0", "discount": "0.4" },
                        "stakingLink": { "type": "tradingUser", "stakingUser": child_hex.as_str() }
                    })
                    .to_string()
                }
            }
            _ => "[]".to_owned(),
        };
        (StatusCode::OK, None, body)
    })
    .await;

    let ws = spawn_mock_ws_server().await;
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = Arc::new(
        HyperliquidAdapter::with_config(
            HyperliquidEndpoints {
                info_url: SmolStr::new(format!("http://{http_addr}/info")),
                ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
                heartbeat_interval: Duration::from_secs(20),
            },
            fast_rate_limit(),
        )
        .with_wallet_cache_configs(
            Duration::from_millis(80),
            Duration::from_millis(60),
            2,
            Duration::from_millis(200),
            Duration::from_millis(40),
            2,
        ),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let out_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE);

    for (wire_val, expected) in [
        ("default", HyperliquidUserAbstraction::Default),
        ("disabled", HyperliquidUserAbstraction::Disabled),
        ("unifiedAccount", HyperliquidUserAbstraction::UnifiedAccount),
        (
            "portfolioMargin",
            HyperliquidUserAbstraction::PortfolioMargin,
        ),
        ("dexAbstraction", HyperliquidUserAbstraction::DexAbstraction),
        ("otherMode", HyperliquidUserAbstraction::Unknown),
    ] {
        *mode_state.lock() = SmolStr::new(wire_val);
        assert_eq!(
            adapter
                .user_abstraction(&ctx, perp_route.clone(), role_user)
                .await
                .unwrap(),
            expected
        );
    }

    for (wire_h, expected_h) in [
        ("healthy", HyperliquidBorrowLendHealth::Healthy),
        ("atRisk", HyperliquidBorrowLendHealth::AtRisk),
        (
            "marketLiquidatable",
            HyperliquidBorrowLendHealth::MarketLiquidatable,
        ),
        (
            "liquidatable",
            HyperliquidBorrowLendHealth::MarketLiquidatable,
        ),
        (
            "backstopLiquidatable",
            HyperliquidBorrowLendHealth::BackstopLiquidatable,
        ),
        ("unexpected", HyperliquidBorrowLendHealth::Unknown),
    ] {
        *health_state.lock() = SmolStr::new(wire_h);
        let bl = adapter
            .borrow_lend_user_state(&ctx, perp_route.clone(), role_user)
            .await
            .unwrap();
        assert_eq!(bl.health, expected_h);
        assert_eq!(bl.tokens.len(), 3);
        assert_eq!(bl.tokens[0].asset.as_str(), "USDC");
        assert_eq!(bl.tokens[1].asset.as_str(), "PURR");
        assert_eq!(bl.tokens[2].asset.as_str(), "TOKEN#999");
        assert!(bl.health_factor.is_some());
    }

    let summary = adapter
        .delegator_summary(&ctx, perp_route.clone(), role_user)
        .await
        .unwrap();
    assert_eq!(summary.delegated, Decimal::new(5005, 1));
    assert_eq!(summary.pending_withdrawals_count, 2);

    let dels = adapter
        .delegations(&ctx, perp_route.clone(), role_user)
        .await
        .unwrap();
    assert_eq!(dels.len(), 1);
    assert_eq!(dels[0].validator, role_user);
    assert!(
        adapter
            .delegations(&ctx, perp_route.clone(), role_bad_sub)
            .await
            .is_err()
    );

    let rewards = adapter
        .delegator_rewards(&ctx, perp_route.clone(), role_user)
        .await
        .unwrap();
    assert_eq!(rewards.len(), 3);
    assert_eq!(
        rewards[0].source,
        HyperliquidDelegatorRewardSource::Delegation
    );
    assert_eq!(
        rewards[1].source,
        HyperliquidDelegatorRewardSource::Commission
    );
    assert_eq!(rewards[2].source, HyperliquidDelegatorRewardSource::Other);

    let mut sf_futs = Vec::with_capacity(50);
    for _ in 0..50 {
        let ad = Arc::clone(&adapter);
        let c = ctx.clone();
        let r = perp_route.clone();
        sf_futs.push(async move { ad.vault_details(&c, r, vault_parent).await.unwrap() });
    }
    let sf_res = futures::future::join_all(sf_futs).await;
    assert_eq!(vault_hits.load(Ordering::Acquire), 1);
    let hlp_vd = sf_res[0].as_ref().unwrap();
    assert_eq!(hlp_vd.name.as_str(), "HLP");
    assert_eq!(hlp_vd.follower_count, 3);
    assert_eq!(hlp_vd.tvl, Some(Decimal::new(14123456789, 2)));
    assert_eq!(
        hlp_vd.relationship,
        HyperliquidVaultRelationship::Parent {
            child_addresses: vec![vault_child]
        }
    );

    let child_vd = adapter
        .vault_details(&ctx, perp_route.clone(), vault_child)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(child_vd.tvl, Some(Decimal::new(50000, 0)));
    assert_eq!(
        child_vd.relationship,
        HyperliquidVaultRelationship::Child {
            parent: vault_parent
        }
    );

    let normal_vd = adapter
        .vault_details(&ctx, perp_route.clone(), vault_normal)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(normal_vd.relationship, HyperliquidVaultRelationship::Normal);

    assert!(
        adapter
            .vault_details(&ctx, perp_route.clone(), vault_none)
            .await
            .unwrap()
            .is_none()
    );
    let hits_after_none = vault_hits.load(Ordering::Acquire);
    assert!(
        adapter
            .vault_details(&ctx, perp_route.clone(), vault_none)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(vault_hits.load(Ordering::Acquire), hits_after_none);

    assert!(
        adapter
            .vault_details(&ctx, perp_route.clone(), vault_bad_addr)
            .await
            .is_err()
    );
    assert!(
        adapter
            .vault_details(&ctx, perp_route.clone(), vault_bad_leader)
            .await
            .is_err()
    );
    let unk_vd = adapter
        .vault_details(&ctx, perp_route.clone(), vault_unknown_rel)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unk_vd.relationship, HyperliquidVaultRelationship::Unknown);

    tokio::time::sleep(Duration::from_millis(100)).await;
    let hits_before_expiry = vault_hits.load(Ordering::Acquire);
    let _ = adapter
        .vault_details(&ctx, perp_route.clone(), vault_parent)
        .await
        .unwrap();
    assert_eq!(vault_hits.load(Ordering::Acquire), hits_before_expiry + 1);

    assert!(
        adapter
            .sub_accounts(&ctx, vec![perp_route.clone()], role_user)
            .await
            .unwrap()
            .is_empty()
    );
    *sub_mode.lock() = SmolStr::new_static("empty");
    assert!(
        adapter
            .sub_accounts(&ctx, vec![perp_route.clone()], role_user)
            .await
            .unwrap()
            .is_empty()
    );
    *sub_mode.lock() = SmolStr::new_static("bad_sub");
    assert!(
        adapter
            .sub_accounts(&ctx, vec![perp_route.clone()], role_user)
            .await
            .is_err()
    );
    *sub_mode.lock() = SmolStr::new_static("bad_master");
    assert!(
        adapter
            .sub_accounts(&ctx, vec![perp_route.clone()], role_user)
            .await
            .is_err()
    );
    *sub_mode.lock() = SmolStr::new_static("populated");
    let subs = adapter
        .sub_accounts(&ctx, vec![perp_route.clone()], role_user)
        .await
        .unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].name.as_str(), "Alpha Sub");
    assert_eq!(subs[0].sub_account_user, vault_child);
    assert_eq!(subs[0].master, role_user);
    assert_eq!(subs[0].clearinghouse_state.positions.len(), 1);
    assert_eq!(subs[0].spot_state.balances.len(), 1);

    let mut role_sf = Vec::with_capacity(16);
    for _ in 0..16 {
        let ad = Arc::clone(&adapter);
        let c = ctx.clone();
        let r = perp_route.clone();
        role_sf.push(async move { ad.user_role(&c, r, role_user).await.unwrap() });
    }
    let role_res = futures::future::join_all(role_sf).await;
    assert!(role_res.iter().all(|&r| r == HyperliquidUserRole::User));
    assert_eq!(role_hits.load(Ordering::Acquire), 1);

    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_vault)
            .await
            .unwrap(),
        HyperliquidUserRole::Vault
    );
    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_sub)
            .await
            .unwrap(),
        HyperliquidUserRole::SubAccount { master: role_user }
    );
    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_agent)
            .await
            .unwrap(),
        HyperliquidUserRole::Agent { user: role_user }
    );
    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_missing)
            .await
            .unwrap(),
        HyperliquidUserRole::Missing
    );
    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_unknown)
            .await
            .unwrap(),
        HyperliquidUserRole::Unknown
    );
    assert!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_bad_sub)
            .await
            .is_err()
    );
    assert!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_bad_agent)
            .await
            .is_err()
    );

    let hits_before_missing = role_hits.load(Ordering::Acquire);
    tokio::time::sleep(Duration::from_millis(55)).await;
    assert_eq!(
        adapter
            .user_role(&ctx, perp_route.clone(), role_missing)
            .await
            .unwrap(),
        HyperliquidUserRole::Missing
    );
    assert_eq!(role_hits.load(Ordering::Acquire), hits_before_missing + 1);

    let fees = adapter
        .user_fees(&ctx, perp_route.clone(), role_user)
        .await
        .unwrap();
    assert_eq!(fees.daily_user_volume.len(), 2);
    assert_eq!(fees.daily_user_volume[0].date_ymd, 20261227);
    assert_eq!(fees.volume_14d, Decimal::new(31_000_000, 0));
    assert_eq!(fees.maker_volume_14d, Decimal::new(6_000_000, 0));
    assert_eq!(fees.vip_tier, 2);
    assert_eq!(
        fees.active_staking_discount.unwrap().discount,
        Decimal::new(4, 1)
    );
    assert_eq!(
        fees.staking_link,
        Some(HyperliquidStakingLink::TradingUser {
            staking_user: vault_child
        })
    );

    let fees_staking = adapter
        .user_fees(&ctx, perp_route.clone(), role_vault)
        .await
        .unwrap();
    assert_eq!(fees_staking.daily_user_volume[0].date_ymd, 0);
    assert_eq!(
        fees_staking.staking_link,
        Some(HyperliquidStakingLink::StakingUser {
            trading_user: role_user
        })
    );

    assert!(
        adapter
            .subscribe_twap_states(&ctx, vec![out_route], role_user)
            .await
            .is_err()
    );
    assert!(ws_filter_twap_states(
        &serde_json::json!({
            "channel": "twapStates",
            "data": { "user": role_user.to_hex().as_str(), "dex": "xyz", "states": [] }
        })
        .to_string(),
        role_user.to_hex().as_str(),
        Some("xyz"),
    ));
    assert!(!ws_filter_twap_states(
        &serde_json::json!({
            "channel": "twapStates",
            "data": { "user": role_vault.to_hex().as_str(), "dex": "xyz", "states": [] }
        })
        .to_string(),
        role_user.to_hex().as_str(),
        Some("xyz"),
    ));

    let mut twap_single = adapter
        .subscribe_twap_states(&ctx, vec![perp_route.clone()], role_user)
        .await
        .unwrap();
    let mut twap_multi = adapter
        .subscribe_twap_states(&ctx, vec![perp_route.clone(), dex_route.clone()], role_user)
        .await
        .unwrap();
    let mut twap_hist = adapter
        .subscribe_user_twap_history(&ctx, vec![perp_route.clone()], role_user)
        .await
        .unwrap();

    let twap_frame = serde_json::json!({
        "channel": "twapStates",
        "data": {
            "dex": "",
            "user": role_user.to_hex().as_str(),
            "states": [[42, {
                "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "B",
                "sz": "2.0", "executedSz": "0.5", "executedNtl": "34000.0",
                "minutes": 30, "reduceOnly": false, "randomize": true,
                "timestamp": 1_700_000_000_000i64
            }]]
        }
    })
    .to_string();
    let _ = ws.tx.send(MockWsCmd::Text(twap_frame.clone()));
    match next_item(&mut twap_single).await {
        HyperliquidWalletUpdate::TwapStates {
            address,
            dex,
            states,
        } => {
            assert_eq!(address, role_user);
            assert_eq!(dex, None);
            assert_eq!(states.len(), 1);
            assert_eq!(states[0].twap_id, 42);
            assert!(states[0].randomize);
        }
        other => panic!("unexpected update: {other:?}"),
    }
    match next_item(&mut twap_multi).await {
        HyperliquidWalletUpdate::TwapStates { states, .. } => assert_eq!(states.len(), 1),
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "twapStates",
            "data": {
                "dex": "xyz",
                "user": role_user.to_hex().as_str(),
                "states": [[43, {
                    "coin": "xyz:NVDA", "user": role_user.to_hex().as_str(), "side": "A",
                    "sz": "5.0", "executedSz": "1.0", "executedNtl": "140.0",
                    "minutes": 15, "reduceOnly": true, "randomize": false,
                    "timestamp": 1_700_000_001_000i64
                }]]
            }
        })
        .to_string(),
    ));
    match next_item(&mut twap_multi).await {
        HyperliquidWalletUpdate::TwapStates { dex, states, .. } => {
            assert_eq!(dex.as_deref(), Some("xyz"));
            assert_eq!(states[0].listing.symbol.as_str(), "NVDA/USDC:USDC");
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({
            "channel": "userTwapHistory",
            "data": {
                "isSnapshot": true,
                "user": role_user.to_hex().as_str(),
                "history": [
                    {
                        "time": 1_700_000_000i64,
                        "status": { "status": "activated", "description": "" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "B",
                            "sz": "1.0", "executedSz": "0.0", "executedNtl": "0.0",
                            "minutes": 10, "reduceOnly": false, "randomize": true,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_600_000i64,
                        "status": { "status": "terminated", "description": "user cancelled" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "B",
                            "sz": "1.0", "executedSz": "0.4", "executedNtl": "27000.0",
                            "minutes": 10, "reduceOnly": false, "randomize": true,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_700i64,
                        "status": { "status": "finished", "description": null },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "A",
                            "sz": "1.0", "executedSz": "1.0", "executedNtl": "68000.0",
                            "minutes": 10, "reduceOnly": true, "randomize": false,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_701i64,
                        "status": { "status": "waitingForTrigger" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "A",
                            "sz": "1.0", "executedSz": "0.0", "executedNtl": "0.0",
                            "minutes": 10, "reduceOnly": false, "randomize": false,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_702i64,
                        "status": { "status": "stopped" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "A",
                            "sz": "1.0", "executedSz": "0.0", "executedNtl": "0.0",
                            "minutes": 10, "reduceOnly": false, "randomize": false,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_703i64,
                        "status": { "status": "error", "description": "insufficient margin" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "A",
                            "sz": "1.0", "executedSz": "0.0", "executedNtl": "0.0",
                            "minutes": 10, "reduceOnly": false, "randomize": false,
                            "timestamp": 1_700_000_000_123i64
                        }
                    },
                    {
                        "time": 1_700_000_704i64,
                        "status": { "status": "futureStatus" },
                        "state": {
                            "coin": "BTC", "user": role_user.to_hex().as_str(), "side": "A",
                            "sz": "1.0", "executedSz": "0.0", "executedNtl": "0.0",
                            "minutes": 10, "reduceOnly": false, "randomize": false,
                            "timestamp": 1_700_000_000_123i64
                        }
                    }
                ]
            }
        })
        .to_string(),
    ));
    match next_item(&mut twap_hist).await {
        HyperliquidWalletUpdate::UserTwapHistory {
            is_snapshot,
            history,
        } => {
            assert!(is_snapshot);
            assert_eq!(history.len(), 7);
            assert_eq!(history[0].timestamp.as_i64(), 1_700_000_000_000);
            assert_eq!(history[0].status, HyperliquidTwapStatusKind::Activated);
            assert_eq!(history[0].status_description, None);
            assert_eq!(history[0].started_at.as_i64(), 1_700_000_000_123);
            assert_eq!(history[1].timestamp.as_i64(), 1_700_000_600_000);
            assert_eq!(history[1].status, HyperliquidTwapStatusKind::Terminated);
            assert_eq!(
                history[1].status_description.as_deref(),
                Some("user cancelled")
            );
            assert_eq!(history[2].status, HyperliquidTwapStatusKind::Finished);
            assert_eq!(
                history[3].status,
                HyperliquidTwapStatusKind::WaitingForTrigger
            );
            assert_eq!(history[4].status, HyperliquidTwapStatusKind::Stopped);
            assert_eq!(history[5].status, HyperliquidTwapStatusKind::Error);
            assert_eq!(history[6].status, HyperliquidTwapStatusKind::Unknown);
        }
        other => panic!("unexpected update: {other:?}"),
    }

    let (_, bench_cat) = bench_build_catalog(
        r#"{"universe":[{"name":"BTC","szDecimals":4}]}"#,
        r#"{"tokens":[{"name":"USDC","szDecimals":8,"index":0}],"universe":[]}"#,
        &[],
        r#"{"outcomes":[],"questions":[]}"#,
        "[]",
    )
    .unwrap();
    let decoded_twap = bench_decode_twap_states(
        &bench_cat,
        std::slice::from_ref(&perp_route),
        role_user,
        &twap_frame,
    )
    .unwrap();
    assert_eq!(decoded_twap.len(), 1);

    let hits_before_disconnect = vault_hits.load(Ordering::Acquire);
    let role_hits_before_disconnect = role_hits.load(Ordering::Acquire);
    adapter.disconnect();
    let _ = adapter
        .vault_details(&ctx, perp_route.clone(), vault_parent)
        .await
        .unwrap();
    let _ = adapter
        .user_role(&ctx, perp_route, role_user)
        .await
        .unwrap();
    assert_eq!(
        vault_hits.load(Ordering::Acquire),
        hits_before_disconnect + 1
    );
    assert_eq!(
        role_hits.load(Ordering::Acquire),
        role_hits_before_disconnect + 1
    );
}

#[tokio::test]
async fn wallet_all_10_ws_streams_gap_detected_matrix() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;
    let ctx = build_venue_ctx(ReconnectPolicy {
        initial_delay: Duration::from_millis(15),
        max_delay: Duration::from_millis(30),
        max_attempts: Some(3),
    });
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let dex_route = VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyz");
    let routes = vec![perp_route.clone()];
    let multi_routes = vec![perp_route.clone(), dex_route];
    let user = EvmAddress::parse("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other = EvmAddress::parse("0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap();
    let u_hex = user.to_hex();
    let o_hex = other.to_hex();

    assert!(ws_frame_targets_other_user(
        &format!(r#"{{"data":{{"user":"{o_hex}"}}}}"#),
        user
    ));
    assert!(!ws_frame_targets_other_user(
        &format!(r#"{{"data":{{"user":"{u_hex}"}}}}"#),
        user
    ));
    assert!(ws_frame_targets_other_dex(
        r#"{"data":{"dex":"xyz"}}"#,
        None
    ));
    assert!(!ws_frame_targets_other_dex(r#"{"data":{"dex":""}}"#, None));
    assert!(matches!(
        decode_ws_channel_checked::<serde_json::Value>("not-json", &["userFills"]),
        WsDecodeResult::Malformed
    ));
    assert!(matches!(
        decode_ws_channel_checked::<serde_json::Value>(
            r#"{"data":{},"channel":"other"}"#,
            &["userFills"]
        ),
        WsDecodeResult::WrongChannel
    ));
    assert!(matches!(
        decode_ws_channel_checked::<serde_json::Value>(
            r#"{"channel":"userFills"}"#,
            &["userFills"]
        ),
        WsDecodeResult::Malformed
    ));

    let mut ch_s = adapter
        .subscribe_clearinghouse_state(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut spot_s = adapter
        .subscribe_spot_state(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut orders_s = adapter
        .subscribe_open_orders(&ctx, multi_routes.clone(), user)
        .await
        .unwrap();
    let mut fills_s = adapter
        .subscribe_user_fills(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut ledger_s = adapter
        .subscribe_user_ledger(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut fundings_s = adapter
        .subscribe_user_fundings(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut twap_fills_s = adapter
        .subscribe_user_twap_slice_fills(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut twap_states_s = adapter
        .subscribe_twap_states(&ctx, multi_routes, user)
        .await
        .unwrap();
    let mut twap_hist_s = adapter
        .subscribe_user_twap_history(&ctx, routes.clone(), user)
        .await
        .unwrap();
    let mut fast_s = adapter.subscribe_fast_contexts(&ctx, routes).await.unwrap();

    for ch in [
        "allDexsClearinghouseState",
        "spotState",
        "openOrders",
        "userFills",
        "userNonFundingLedgerUpdates",
        "userFundings",
        "userTwapSliceFills",
        "twapStates",
        "userTwapHistory",
    ] {
        let _ = ws.tx.send(MockWsCmd::Text(format!(
            r#"{{"channel":"{ch}","data":{{"user":"{o_hex}","badField":[1,2],"fills":123,"orders":123,"states":123,"history":123,"clearinghouseStates":123,"nonFundingLedgerUpdates":123,"fundings":123,"twapSliceFills":123,"balances":123}}}}"#
        )));
    }
    assert_no_event(&mut fills_s, Duration::from_millis(60)).await;
    assert_no_event(&mut ch_s, Duration::from_millis(20)).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"allDexsClearinghouseState","data":{{"user":"{u_hex}","clearinghouseStates":"BAD"}}}}"#
    )));
    expect_gap(&mut ch_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"spotState","data":{{"user":"{u_hex}","balances":"BAD"}}}}"#
    )));
    expect_gap(&mut spot_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"openOrders","data":{{"user":"{u_hex}","dex":"","orders":"BAD"}}}}"#
    )));
    expect_gap(&mut orders_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"userFills","data":{{"user":"{u_hex}","fills":"BAD"}}}}"#
    )));
    expect_gap(&mut fills_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"userNonFundingLedgerUpdates","data":{{"user":"{u_hex}","nonFundingLedgerUpdates":"BAD"}}}}"#
    )));
    expect_gap(&mut ledger_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"userFundings","data":{{"user":"{u_hex}","fundings":"BAD"}}}}"#
    )));
    expect_gap(&mut fundings_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"userTwapSliceFills","data":{{"user":"{u_hex}","twapSliceFills":"BAD"}}}}"#
    )));
    expect_gap(&mut twap_fills_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"twapStates","data":{{"user":"{u_hex}","dex":"","states":"BAD"}}}}"#
    )));
    expect_gap(&mut twap_states_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(format!(
        r#"{{"channel":"userTwapHistory","data":{{"user":"{u_hex}","history":"BAD"}}}}"#
    )));
    expect_gap(&mut twap_hist_s).await;

    let _ = ws.tx.send(MockWsCmd::Text(
        r#"{"channel":"fastAssetCtxs","data":12345}"#.to_owned(),
    ));
    expect_gap(&mut fast_s).await;

    let _ = ws.tx.send(MockWsCmd::Binary(vec![0xaa, 0xbb]));
    let _ = ws.tx.send(MockWsCmd::Close);
    expect_gap(&mut ch_s).await;
    expect_gap(&mut spot_s).await;
    expect_gap(&mut orders_s).await;
    expect_gap(&mut fills_s).await;
    expect_gap(&mut ledger_s).await;
    expect_gap(&mut fundings_s).await;
    expect_gap(&mut twap_fills_s).await;
    expect_gap(&mut twap_states_s).await;
    expect_gap(&mut twap_hist_s).await;
    expect_gap(&mut fast_s).await;

    drop(twap_states_s);
    tokio::time::sleep(Duration::from_millis(20)).await;
    ctx.ws_pool.close_venue(VenueId::Hyperliquid);
    let mut saw_orders_closed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(StreamEvent::Status(StreamState::Closed(_)))) =
            tokio::time::timeout(Duration::from_millis(300), orders_s.recv()).await
        {
            saw_orders_closed = true;
            break;
        }
    }
    assert!(saw_orders_closed);
}

#[tokio::test]
async fn fast_ctx_hub_shared_decode_noop_gating_late_joiner_gap_and_teardown() {
    let http_addr = spawn_http_server(|req| {
        if let Some(body) = mock_catalog_response(&req) {
            return (StatusCode::OK, None, body);
        }
        (StatusCode::OK, None, "[]".to_owned())
    })
    .await;
    let ws = spawn_mock_ws_server().await;
    let ctx = build_venue_ctx(ReconnectPolicy::default());
    let adapter = HyperliquidAdapter::with_config(
        HyperliquidEndpoints {
            info_url: SmolStr::new(format!("http://{http_addr}/info")),
            ws_url: SmolStr::new(format!("ws://{}/ws", ws.addr)),
            heartbeat_interval: Duration::from_secs(20),
        },
        fast_rate_limit(),
    );
    adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();

    let perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let mut sub1 = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route.clone()])
        .await
        .unwrap();

    let tick1 = deflate_b64(r#"{"BTC":{"markPx":"68000.0","midPx":"68001.0"}}"#);
    let frame1 = serde_json::json!({ "channel": "fastAssetCtxs", "data": tick1 }).to_string();
    let _ = ws.tx.send(MockWsCmd::Text(frame1.clone()));

    match next_item(&mut sub1).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(68000, 0)));
        }
        other => panic!("unexpected: {other:?}"),
    }
    assert_eq!(adapter.fast_ctx_hub().decode_passes(), 1);

    let _ = ws.tx.send(MockWsCmd::Text(frame1.clone()));
    assert_no_event(&mut sub1, Duration::from_millis(80)).await;
    assert_eq!(adapter.fast_ctx_hub().decode_passes(), 2);

    let mut sub2 = adapter
        .subscribe_fast_contexts(&ctx, vec![perp_route.clone()])
        .await
        .unwrap();
    match next_item(&mut sub2).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(68000, 0)));
        }
        other => panic!("late joiner expected snapshot, got: {other:?}"),
    }

    let mut sub_spot = adapter
        .subscribe_fast_contexts(&ctx, vec![spot_route])
        .await
        .unwrap();

    let tick2 = deflate_b64(
        r#"{"BTC":{"markPx":"68500.0","midPx":"68501.0"},"HYPE/USDC":{"markPx":"25.0","midPx":"25.1"}}"#,
    );
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": tick2 }).to_string(),
    ));

    let ptr1 = match next_item(&mut sub1).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(68500, 0)));
            Arc::as_ptr(&contexts) as *const () as usize
        }
        other => panic!("unexpected: {other:?}"),
    };
    let ptr2 = match next_item(&mut sub2).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            Arc::as_ptr(&contexts) as *const () as usize
        }
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!(adapter.fast_ctx_hub().decode_passes(), 3);
    assert_ne!(ptr1, 0);
    assert_ne!(ptr2, 0);

    match next_item(&mut sub_spot).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts.len(), 1);
            assert_eq!(contexts[0].listing.symbol.as_str(), "HYPE/USDC");
        }
        other => panic!("unexpected: {other:?}"),
    }

    let tick2b = deflate_b64(r#"{"BTC":{"markPx":"68600.0","midPx":"68601.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": tick2b }).to_string(),
    ));
    let shared_ptr1 = match next_item(&mut sub1).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            Arc::as_ptr(&contexts) as *const () as usize
        }
        other => panic!("unexpected: {other:?}"),
    };
    let shared_ptr2 = match next_item(&mut sub2).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            Arc::as_ptr(&contexts) as *const () as usize
        }
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!(shared_ptr1, shared_ptr2);
    assert_eq!(adapter.fast_ctx_hub().decode_passes(), 4);

    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": "!!!corrupt!!!" }).to_string(),
    ));
    expect_gap(&mut sub1).await;
    expect_gap(&mut sub2).await;
    expect_gap(&mut sub_spot).await;

    drop(sub1);
    drop(sub_spot);
    let tick3 = deflate_b64(r#"{"BTC":{"markPx":"69000.0","midPx":"69001.0"}}"#);
    let _ = ws.tx.send(MockWsCmd::Text(
        serde_json::json!({ "channel": "fastAssetCtxs", "data": tick3 }).to_string(),
    ));
    match next_item(&mut sub2).await {
        HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
            assert_eq!(contexts[0].mark_price, Some(Decimal::new(69000, 0)));
        }
        other => panic!("unexpected: {other:?}"),
    }

    drop(sub2);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw_unsub = false;
    while tokio::time::Instant::now() < deadline {
        if ws
            .received
            .lock()
            .iter()
            .any(|m| m.contains(r#""method":"unsubscribe""#) && m.contains(r#""fastAssetCtxs""#))
        {
            saw_unsub = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(saw_unsub);

    let (_, bench_cat) = bench_build_catalog(
        r#"{"universe":[{"name":"BTC","szDecimals":4}]}"#,
        r#"{"tokens":[{"name":"USDC","szDecimals":8,"index":0}],"universe":[]}"#,
        &[],
        r#"{"outcomes":[],"questions":[]}"#,
        "[]",
    )
    .unwrap();
    let mut runner = BenchFastCtxRunner::new();
    assert_eq!(runner.apply_ws_frame_gated(&bench_cat, &frame1), 1);
    assert_eq!(runner.apply_ws_frame_gated(&bench_cat, &frame1), 0);
    assert_eq!(
        runner.apply_ws_frame_gated(&bench_cat, r#"{"channel":"pong"}"#),
        0
    );
}

proptest! {
    #[test]
    fn prop_debit_returned_items_monotonic_and_overflow_safe(
        a in 0usize..50_000,
        b in 0usize..50_000,
    ) {
        let cfg = RateLimitConfig {
            capacity: 1_000,
            refill_interval: Duration::from_secs(60),
            max_retries: 1,
            base_retry_delay: Duration::from_millis(5),
            max_retry_delay: Duration::from_millis(20),
        };
        let l1 = RateLimiter::new(cfg);
        let l2 = RateLimiter::new(cfg);
        let lo = a.min(b);
        let hi = a.max(b);
        l1.debit_returned_items(lo);
        l2.debit_returned_items(hi);
        prop_assert!(lo / 20 <= hi / 20);
        l2.debit_returned_items(usize::MAX);
    }
}
