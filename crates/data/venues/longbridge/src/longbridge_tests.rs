use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use bytes::{BufMut, Bytes, BytesMut};
use config::{
    error::SecretError,
    hub::VenuesSnapshot,
    schema::{LongbridgeRegion, VenueSettings},
    secret::{InMemorySecretStore, SecretFuture, SecretKey, SecretStore},
};
use data_core::{
    decimal::Decimal,
    stream::{StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
    ws_metrics::{WsConnectionState, WsMetricKind},
};
use flate2::{Compression, write::GzEncoder};
use futures::{SinkExt, StreamExt};
use hmac::{Hmac, KeyInit, Mac};
use http::{Method, Request, Response, StatusCode};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use longbridge_proto::{
    control::{AuthRequest, AuthResponse, Command as ControlCommand, Heartbeat},
    quote::{
        AdjustType, CalcIndex, Candlestick, Command as QuoteCommand, Depth, Direction,
        HistoryCandlestickQueryType, MarketTradeDayRequest, MarketTradeDayResponse,
        MultiSecurityRequest, Period, PrePostQuote, PushDepth, PushQuote, PushTrade, RateLimit,
        SecurityCalcIndex, SecurityCalcQuoteRequest, SecurityCalcQuoteResponse,
        SecurityCandlestickRequest, SecurityCandlestickResponse, SecurityDepthResponse,
        SecurityHistoryCandlestickRequest, SecurityQuote, SecurityQuoteResponse, SecurityRequest,
        SecurityTradeRequest, SecurityTradeResponse, SubType, Trade, TradeStatus,
        UserQuoteLevelDetail, UserQuoteProfileRequest, UserQuoteProfileResponse,
        user_quote_level_detail::{MarketPackageDetail, PackageDetail},
    },
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentKind, ListingKey},
    market::{Adjustment, CandleQuery, EquityTradeStatus, TimeFrame, TradeSide},
    ports::{MarketDataSource, VenueDirectory},
    venue::{CapabilityId, LONGBRIDGE_US, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{MarketFeedAdapter, VenueAdapter, VenueContext, VenueProbeTarget},
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use parking_lot::Mutex;
use proptest::prelude::*;
use prost::Message;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use smol_str::SmolStr;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    hub::{TransportHub, TransportPolicy},
    proxy::router::{
        ProxyEndpoint, ProxyRule, ProxyTable, ResolvedProxy, RouteKey, SystemProxyProvider,
    },
    rtt::WsRttConfig,
};
use url::Url;
use yawc::frame::{Frame, OpCode};
use zeroize::Zeroizing;

use crate::{
    adapter::{
        LongbridgeAdapter, map_trade_status, merge_equity_snapshots, parse_candlestick,
        parse_equity_snapshot, parse_extended_hours_quote, parse_push_quote, parse_security_quote,
        parse_trade,
    },
    auth::{fetch_socket_token, sign_request},
    candle_synth::{
        CandleEmit, CandleSynthesizer, MarketCalendar, TradeEffect, UsSession, adjustment_to_proto,
        bucket_open_time_ms, classify_us_trade_type, format_ny_offset_query, format_yyyymmdd,
        parse_yyyymmdd, timeframe_to_period,
    },
    catalog::{SymDirEntry, parse_nasdaq_listed, parse_other_listed},
    credentials::{
        LONGBRIDGE_SECRET_VENUE, LongbridgeCredentials, SLOT_ACCESS_TOKEN, SLOT_APP_KEY,
        SLOT_APP_SECRET, access_token_secret_key, app_key_secret_key, app_secret_secret_key,
        load_credentials,
    },
    endpoints::{
        LongbridgeEndpoints, longbridge_route_key, map_transport_error,
        normalize_us_listing_symbol, validate_us_route,
    },
    protocol::{
        DecodedFrame, FLAG_GZIP, FLAG_RESERVED_MASK, FLAG_VERIFY, MAX_BODY_BYTES, PACKET_TYPE_PUSH,
        PACKET_TYPE_REQUEST, PACKET_TYPE_RESPONSE, VERIFY_TAIL_BYTES, decode_frame,
        decode_frame_bytes, decode_frame_bytes_into, decode_frame_with_limit, encode_proto_request,
        encode_proto_request_with_limit, encode_request, encode_request_with_limit,
        map_proto_error, peek_proto_symbol,
    },
    session::{
        CommandRateLimiter, LONGBRIDGE_METRIC_ID, PushDelivery, QuoteSession, UserQuoteProfile,
        decode_close_reason, encode_timeout_ms, handshake_rpc,
    },
};

struct FailingSecretStore;

impl SecretStore for FailingSecretStore {
    fn get(&self, _key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        Box::pin(async {
            Err(SecretError::Unavailable {
                reason: SmolStr::new_static("locked"),
            })
        })
    }

    fn set(&self, _key: &SecretKey, _value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn delete(&self, _key: &SecretKey) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn make_creds(prefix: &str) -> LongbridgeCredentials {
    LongbridgeCredentials {
        app_key: Zeroizing::new(format!("{prefix}key")),
        app_secret: Zeroizing::new("test_secret_123".to_owned()),
        access_token: Zeroizing::new("tok_abc_999".to_owned()),
    }
}

async fn populated_secrets(prefix: &str) -> Arc<InMemorySecretStore> {
    let store = Arc::new(InMemorySecretStore::new());
    store
        .set(
            &app_key_secret_key(),
            Zeroizing::new(format!("{prefix}app_key")),
        )
        .await
        .unwrap();
    store
        .set(
            &app_secret_secret_key(),
            Zeroizing::new("secret_key_val".to_owned()),
        )
        .await
        .unwrap();
    store
        .set(
            &access_token_secret_key(),
            Zeroizing::new("access_tok_val".to_owned()),
        )
        .await
        .unwrap();
    store
}

struct StubSysProxy {
    fp: AtomicU64,
    proxy: Mutex<ResolvedProxy>,
}

impl StubSysProxy {
    fn new(fp: u64, proxy: ResolvedProxy) -> Self {
        Self {
            fp: AtomicU64::new(fp),
            proxy: Mutex::new(proxy),
        }
    }

    fn set(&self, fp: u64, proxy: ResolvedProxy) {
        *self.proxy.lock() = proxy;
        self.fp.store(fp, Ordering::SeqCst);
    }
}

impl SystemProxyProvider for StubSysProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        Ok(self.proxy.lock().clone())
    }

    fn fingerprint(&self) -> u64 {
        self.fp.load(Ordering::Acquire)
    }
}

async fn spawn_http_connect_proxy() -> (SocketAddr, Arc<AtomicU32>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connects = Arc::new(AtomicU32::new(0));
    let cancel = CancellationToken::new();
    let task_connects = Arc::clone(&connects);
    let task_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            let mut client = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let cnt = Arc::clone(&task_connects);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(512);
                let mut b = [0u8; 1];
                while client.read(&mut b).await.ok().is_some_and(|n| n == 1) {
                    buf.push(b[0]);
                    if buf.ends_with(b"\r\n\r\n") || buf.len() > 8192 {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let Some((first_line, rest_headers)) = head.split_once("\r\n") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                if let Some(target) = first_line
                    .strip_prefix("CONNECT ")
                    .and_then(|r| r.split_ascii_whitespace().next())
                {
                    let Ok(mut upstream) = TcpStream::connect(target).await else {
                        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    };
                    cnt.fetch_add(1, Ordering::AcqRel);
                    if client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = client.flush().await;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    return;
                }
                let mut parts = first_line.split_ascii_whitespace();
                let (Some(method), Some(uri), Some(version)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let Some(after_scheme) = uri.strip_prefix("http://") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let (authority, path) = match after_scheme.split_once('/') {
                    Some((auth, p)) => (auth, format!("/{p}")),
                    None => (after_scheme, "/".to_owned()),
                };
                let Ok(mut upstream) = TcpStream::connect(authority).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                cnt.fetch_add(1, Ordering::AcqRel);
                let forwarded = format!("{method} {path} {version}\r\n{rest_headers}");
                if upstream.write_all(forwarded.as_bytes()).await.is_err() {
                    return;
                }
                let _ = upstream.flush().await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (addr, connects, cancel)
}

fn build_context(
    secrets: Arc<dyn SecretStore>,
    region: LongbridgeRegion,
) -> (VenueContext, watch::Sender<Arc<VenuesSnapshot>>) {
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
    let (tx, rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: region,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let ctx = VenueContext {
        runtime: rt,
        transport,
        ws_pool,
        venues_config: rx,
        secrets,
    };
    (ctx, tx)
}

fn build_context_with_proxy(
    secrets: Arc<dyn SecretStore>,
    region: LongbridgeRegion,
    initial_table: ProxyTable,
    system: Arc<dyn SystemProxyProvider>,
) -> (VenueContext, watch::Sender<Arc<VenuesSnapshot>>) {
    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        initial_table,
        system,
    ));
    let ws_pool = Arc::new(WsConnectionPool::new(
        rt.clone(),
        Arc::clone(&transport),
        ReconnectPolicy::default(),
    ));
    let (tx, rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: region,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let ctx = VenueContext {
        runtime: rt,
        transport,
        ws_pool,
        venues_config: rx,
        secrets,
    };
    (ctx, tx)
}

fn encode_response_frame(
    flags_extra: u8,
    cmd: u8,
    req_id: u32,
    status: u8,
    raw_body: &[u8],
) -> Bytes {
    let body = if (flags_extra & FLAG_GZIP) != 0 {
        gzip_bytes(raw_body)
    } else {
        raw_body.to_vec()
    };
    let tail = if (flags_extra & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let len = body.len();
    let mut buf = BytesMut::with_capacity(10 + len + tail);
    buf.put_u8(PACKET_TYPE_RESPONSE | flags_extra);
    buf.put_u8(cmd);
    buf.put_u32(req_id);
    buf.put_u8(status);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(&body);
    if tail > 0 {
        buf.extend_from_slice(&[0xAB; VERIFY_TAIL_BYTES]);
    }
    buf.freeze()
}

fn encode_push_frame(flags_extra: u8, cmd: u8, raw_body: &[u8]) -> Bytes {
    let body = if (flags_extra & FLAG_GZIP) != 0 {
        gzip_bytes(raw_body)
    } else {
        raw_body.to_vec()
    };
    let tail = if (flags_extra & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let len = body.len();
    let mut buf = BytesMut::with_capacity(5 + len + tail);
    buf.put_u8(PACKET_TYPE_PUSH | flags_extra);
    buf.put_u8(cmd);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(&body);
    if tail > 0 {
        buf.extend_from_slice(&[0xCD; VERIFY_TAIL_BYTES]);
    }
    buf.freeze()
}

fn gzip_bytes(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn active_us_profile(
    subscribe_limit: i32,
    history_candlestick_limit: i32,
    rate_limit: Vec<RateLimit>,
) -> UserQuoteProfileResponse {
    let mut by_market_code = HashMap::new();
    by_market_code.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "US_BASIC".to_owned(),
                name: "US Basic".to_owned(),
                description: "US real-time".to_owned(),
                start: 1_700_000_000,
                end: 0,
            }],
            warning_msg: String::new(),
        },
    );
    UserQuoteProfileResponse {
        member_id: 42,
        quote_level: "US_LV1".to_owned(),
        subscribe_limit,
        history_candlestick_limit,
        rate_limit,
        quote_level_detail: Some(UserQuoteLevelDetail {
            by_package_key: HashMap::new(),
            by_market_code,
        }),
    }
}

fn us_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US)
}

fn ny_ts(year: i16, month: i8, day: i8, hour: i8, min: i8) -> i64 {
    jiff::civil::Date::new(year, month, day)
        .unwrap()
        .at(hour, min, 0, 0)
        .to_zoned(jiff::tz::TimeZone::get("America/New_York").unwrap())
        .unwrap()
        .timestamp()
        .as_second()
}

fn compute_expected_signature(
    method: &Method,
    path: &str,
    query: &str,
    body: &[u8],
    creds: &LongbridgeCredentials,
    ts: i64,
) -> String {
    let body_hash = if body.is_empty() {
        String::new()
    } else {
        const_hex::encode(Sha1::digest(body))
    };
    let canonical = format!(
        "{}|{}|{}|authorization:{}\nx-api-key:{}\nx-timestamp:{}\n|authorization;x-api-key;x-timestamp|{}",
        method.as_str(),
        path,
        query,
        creds.access_token.as_str(),
        creds.app_key.as_str(),
        ts,
        body_hash
    );
    let sha1_hex = const_hex::encode(Sha1::digest(canonical.as_bytes()));
    let mut mac = Hmac::<Sha256>::new_from_slice(creds.app_secret.as_bytes()).unwrap();
    mac.update(format!("HMAC-SHA256|{sha1_hex}").as_bytes());
    let sig_hex = const_hex::encode(mac.finalize().into_bytes());
    format!("HMAC-SHA256 SignedHeaders=authorization;x-api-key;x-timestamp, Signature={sig_hex}")
}

#[derive(Clone)]
struct MockHttpState {
    token_status: StatusCode,
    token_body: String,
    nasdaq_status: StatusCode,
    nasdaq_body: Vec<u8>,
    other_status: StatusCode,
    other_body: Vec<u8>,
    saw_symdir_auth: bool,
    saw_token_sig: bool,
}

impl Default for MockHttpState {
    fn default() -> Self {
        Self {
            token_status: StatusCode::OK,
            token_body: r#"{"code":0,"data":{"otp":"otp-valid-123","limit":2,"online":0}}"#
                .to_owned(),
            nasdaq_status: StatusCode::OK,
            nasdaq_body: b"Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares\nAAPL|Apple Inc.|Q|N|N|100|N|N\nEMPTY||Q|N|N|100|N|N\nFile Creation Time: 070220261800|||||||\n".to_vec(),
            other_status: StatusCode::OK,
            other_body: b"ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol\nAAPL|Apple Dup|N|AAPL|N|100|N|AAPL\nBRK-B|Berkshire B|N|BRK.B|N|100|N|BRK-B\nFile Creation Time: 070220261800|||||||\n".to_vec(),
            saw_symdir_auth: false,
            saw_token_sig: false,
        }
    }
}

async fn spawn_http_server(state: Arc<Mutex<MockHttpState>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&state);
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |req: Request<Incoming>| {
                                    let st = Arc::clone(&st);
                                    async move {
                                        let path = req.uri().path().to_owned();
                                        let has_auth = req.headers().contains_key("authorization");
                                        let has_sig = req.headers().contains_key("x-api-signature");
                                        let (status, body) = {
                                            let mut guard = st.lock();
                                            match path.as_str() {
                                                "/v1/socket/token" => {
                                                    if has_auth && has_sig {
                                                        guard.saw_token_sig = true;
                                                    }
                                                    (
                                                        guard.token_status,
                                                        guard.token_body.as_bytes().to_vec(),
                                                    )
                                                }
                                                "/nasdaqlisted.txt" => {
                                                    if has_auth {
                                                        guard.saw_symdir_auth = true;
                                                    }
                                                    (guard.nasdaq_status, guard.nasdaq_body.clone())
                                                }
                                                "/otherlisted.txt" => {
                                                    if has_auth {
                                                        guard.saw_symdir_auth = true;
                                                    }
                                                    (guard.other_status, guard.other_body.clone())
                                                }
                                                _ => (StatusCode::NOT_FOUND, Vec::new()),
                                            }
                                        };
                                        let resp = Response::builder()
                                            .status(status)
                                            .body(String::from_utf8_lossy(&body).into_owned())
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

async fn spawn_raw_http_server(raw: &'static [u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                        let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, raw).await;
                        let _ = tokio::io::AsyncWriteExt::flush(&mut stream).await;
                    });
            }
        });
    addr
}

#[derive(Clone, Copy)]
enum WsServerMode {
    Normal,
    HandshakeAuthFail,
    HandshakeAuthBadProto,
    HandshakeAuthOverLimit,
    HandshakeProfileError,
    HandshakeProfileEmptyUs,
    HandshakeProfileBadProto,
    HandshakeBadFrame,
    HandshakeClosePush,
    HandshakeDisconnect,
    HandshakeHang,
    ClosePushOnRpc,
    DisconnectOnRpc,
    HangOnRpc,
    ErrorOnRpc,
    SlowRateLimitProfile,
    CorruptRpcResponses,
    CorruptCalcIndex,
    CorruptCalendar,
    LimitOneSub,
    ZeroHistoryLimit,
}

struct WsServerLog {
    connect_count: AtomicU32,
    heartbeats: AtomicU32,
    trade_day_calls: AtomicU32,
    subscribes: Mutex<Vec<(Vec<String>, Vec<i32>)>>,
    unsubscribes: Mutex<Vec<(Vec<String>, Vec<i32>)>>,
    batch_quote_sizes: Mutex<Vec<usize>>,
    batch_calc_sizes: Mutex<Vec<usize>>,
    last_history_req: Mutex<Option<SecurityHistoryCandlestickRequest>>,
    last_candlestick_req: Mutex<Option<SecurityCandlestickRequest>>,
}

impl Default for WsServerLog {
    fn default() -> Self {
        Self {
            connect_count: AtomicU32::new(0),
            heartbeats: AtomicU32::new(0),
            trade_day_calls: AtomicU32::new(0),
            subscribes: Mutex::new(Vec::new()),
            unsubscribes: Mutex::new(Vec::new()),
            batch_quote_sizes: Mutex::new(Vec::new()),
            batch_calc_sizes: Mutex::new(Vec::new()),
            last_history_req: Mutex::new(None),
            last_candlestick_req: Mutex::new(None),
        }
    }
}

async fn spawn_longbridge_ws_server(
    mode: Arc<Mutex<WsServerMode>>,
    log: Arc<WsServerLog>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let mode = Arc::clone(&mode);
                let log = Arc::clone(&log);
                tokio::runtime::Handle::try_current()
                    .unwrap()
                    .spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |mut req: Request<Incoming>| {
                                    let mode = Arc::clone(&mode);
                                    let log = Arc::clone(&log);
                                    async move {
                                        let (resp, fut) =
                                            yawc::WebSocket::upgrade(&mut req).unwrap();
                                        tokio::runtime::Handle::try_current().unwrap().spawn(
                                            async move {
                                                let mut ws = fut.await.unwrap();
                                                log.connect_count.fetch_add(1, Ordering::SeqCst);
                                                drive_mock_ws(&mut ws, mode, log).await;
                                            },
                                        );
                                        Ok::<_, hyper::Error>(resp)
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

async fn drive_mock_ws(
    ws: &mut yawc::HttpWebSocket,
    mode: Arc<Mutex<WsServerMode>>,
    log: Arc<WsServerLog>,
) {
    while let Some(frame) = ws.next().await {
        if frame.opcode() == OpCode::Close {
            break;
        }
        if frame.opcode() != OpCode::Binary {
            continue;
        }
        let Ok(DecodedFrame::Request {
            cmd, req_id, body, ..
        }) = decode_frame(&frame.into_payload())
        else {
            continue;
        };
        let cur_mode = *mode.lock();
        match cmd {
            x if x == ControlCommand::CmdHeartbeat as u8 => {
                let _ = Heartbeat::decode(body);
                log.heartbeats.fetch_add(1, Ordering::SeqCst);
                let ack = encode_response_frame(0, cmd, req_id, 0, &[]);
                let _ = ws.send(Frame::binary(ack)).await;
            }
            x if x == ControlCommand::CmdAuth as u8 => {
                let auth_req = AuthRequest::decode(body).unwrap();
                assert_eq!(auth_req.token, "otp-valid-123");
                assert_eq!(
                    auth_req
                        .metadata
                        .get("need_over_night_quote")
                        .map(String::as_str),
                    Some("true")
                );
                match cur_mode {
                    WsServerMode::HandshakeAuthFail => {
                        let resp = encode_response_frame(0, cmd, req_id, 1, &[]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeAuthBadProto => {
                        let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeAuthOverLimit => {
                        let out = AuthResponse {
                            session_id: "s1".to_owned(),
                            expires: 9999,
                            limit: 1,
                            online: 2,
                        };
                        let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeBadFrame => {
                        let _ = ws.send(Frame::binary(Bytes::from_static(&[0xFF]))).await;
                        return;
                    }
                    WsServerMode::HandshakeClosePush => {
                        let push = encode_push_frame(0, ControlCommand::CmdClose as u8, &[]);
                        let _ = ws.send(Frame::binary(push)).await;
                        return;
                    }
                    WsServerMode::HandshakeDisconnect => {
                        let _ = ws
                            .send(Frame::close(yawc::close::CloseCode::Normal, []))
                            .await;
                        return;
                    }
                    WsServerMode::HandshakeHang => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        return;
                    }
                    _ => {
                        let _ = ws.send(Frame::text("welcome")).await;
                        let stray = encode_push_frame(0, QuoteCommand::PushQuoteData as u8, &[]);
                        let _ = ws.send(Frame::binary(stray)).await;
                        let out = AuthResponse {
                            session_id: "sess-1".to_owned(),
                            expires: 2_000_000_000,
                            limit: 2,
                            online: 1,
                        };
                        let resp = encode_response_frame(
                            FLAG_VERIFY,
                            cmd,
                            req_id,
                            0,
                            &out.encode_to_vec(),
                        );
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                }
            }
            x if x == QuoteCommand::QueryUserQuoteProfile as u8 => {
                let _ = UserQuoteProfileRequest::decode(body).unwrap();
                match cur_mode {
                    WsServerMode::HandshakeProfileError => {
                        let err = longbridge_proto::Error {
                            code: 301604,
                            msg: "profile denied".to_owned(),
                        };
                        let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeProfileEmptyUs => {
                        let prof = UserQuoteProfileResponse::default();
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::HandshakeProfileBadProto => {
                        let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                        let _ = ws.send(Frame::binary(resp)).await;
                        return;
                    }
                    WsServerMode::SlowRateLimitProfile => {
                        let prof = active_us_profile(
                            50,
                            500,
                            vec![RateLimit {
                                command: QuoteCommand::QuerySecurityQuote as i32,
                                limit: 1,
                                burst: 1,
                            }],
                        );
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    WsServerMode::LimitOneSub => {
                        let prof = active_us_profile(1, 100, Vec::new());
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    WsServerMode::ZeroHistoryLimit => {
                        let prof = active_us_profile(0, 0, Vec::new());
                        let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                    _ => {
                        let prof = active_us_profile(
                            50,
                            500,
                            vec![RateLimit {
                                command: QuoteCommand::QueryCandlestick as i32,
                                limit: 100,
                                burst: 10,
                            }],
                        );
                        let resp = encode_response_frame(
                            FLAG_GZIP | FLAG_VERIFY,
                            cmd,
                            req_id,
                            0,
                            &prof.encode_to_vec(),
                        );
                        let _ = ws.send(Frame::binary(resp)).await;
                    }
                }
            }
            _ => {
                if matches!(cur_mode, WsServerMode::ClosePushOnRpc) {
                    let push = encode_push_frame(0, ControlCommand::CmdClose as u8, &[]);
                    let _ = ws.send(Frame::binary(push)).await;
                    return;
                }
                if matches!(cur_mode, WsServerMode::DisconnectOnRpc) {
                    let _ = ws
                        .send(Frame::close(yawc::close::CloseCode::Normal, []))
                        .await;
                    return;
                }
                if matches!(cur_mode, WsServerMode::HangOnRpc) {
                    continue;
                }
                if matches!(cur_mode, WsServerMode::ErrorOnRpc) {
                    let err = longbridge_proto::Error {
                        code: 301604,
                        msg: "rpc denied".to_owned(),
                    };
                    let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                    let _ = ws.send(Frame::binary(resp)).await;
                    continue;
                }
                if matches!(cur_mode, WsServerMode::CorruptRpcResponses) {
                    let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                    let _ = ws.send(Frame::binary(resp)).await;
                    continue;
                }
                handle_data_rpc(ws, cur_mode, &log, cmd, req_id, body).await;
            }
        }
    }
}

async fn handle_data_rpc(
    ws: &mut yawc::HttpWebSocket,
    cur_mode: WsServerMode,
    log: &Arc<WsServerLog>,
    cmd: u8,
    req_id: u32,
    body: Bytes,
) {
    match cmd {
        x if x == QuoteCommand::QueryMarketTradeDay as u8 => {
            let _ = MarketTradeDayRequest::decode(body).unwrap();
            log.trade_day_calls.fetch_add(1, Ordering::SeqCst);
            if matches!(cur_mode, WsServerMode::CorruptCalendar) {
                let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                let _ = ws.send(Frame::binary(resp)).await;
                return;
            }
            let out = MarketTradeDayResponse {
                trade_day: vec!["20260702".to_owned()],
                half_trade_day: vec!["20260703".to_owned()],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryCandlestick as u8 => {
            let req = SecurityCandlestickRequest::decode(body).unwrap();
            if req.symbol == "RATELIMIT.US" {
                let err = longbridge_proto::Error {
                    code: 301606,
                    msg: "too fast".to_owned(),
                };
                let resp = encode_response_frame(0, cmd, req_id, 1, &err.encode_to_vec());
                let _ = ws.send(Frame::binary(resp)).await;
                return;
            }
            *log.last_candlestick_req.lock() = Some(req.clone());
            let t1 = ny_ts(2026, 7, 2, 9, 30);
            let t2 = ny_ts(2026, 7, 2, 9, 31);
            let t3 = ny_ts(2026, 7, 2, 9, 32);
            let out = SecurityCandlestickResponse {
                symbol: req.symbol,
                candlesticks: vec![
                    Candlestick {
                        open: "100.0".to_owned(),
                        high: "102.0".to_owned(),
                        low: "99.5".to_owned(),
                        close: "101.0".to_owned(),
                        volume: 500,
                        turnover: "50500.0".to_owned(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "100.0".to_owned(),
                        high: "102.0".to_owned(),
                        low: "99.5".to_owned(),
                        close: "101.0".to_owned(),
                        volume: 500,
                        turnover: String::new(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "101.0".to_owned(),
                        high: "103.0".to_owned(),
                        low: "100.5".to_owned(),
                        close: "102.5".to_owned(),
                        volume: 300,
                        turnover: String::new(),
                        timestamp: t2,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "102.5".to_owned(),
                        high: "104.0".to_owned(),
                        low: "102.0".to_owned(),
                        close: "103.5".to_owned(),
                        volume: 400,
                        turnover: "41400.0".to_owned(),
                        timestamp: t3,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "bad".to_owned(),
                        high: "104.0".to_owned(),
                        low: "102.0".to_owned(),
                        close: "103.5".to_owned(),
                        volume: 10,
                        turnover: "1000".to_owned(),
                        timestamp: t3 + 60,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(FLAG_GZIP, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryHistoryCandlestick as u8 => {
            let req = SecurityHistoryCandlestickRequest::decode(body).unwrap();
            *log.last_history_req.lock() = Some(req.clone());
            let t1 = ny_ts(2026, 7, 2, 9, 30);
            let t2 = ny_ts(2026, 7, 2, 9, 35);
            let out = SecurityCandlestickResponse {
                symbol: req.symbol,
                candlesticks: vec![
                    Candlestick {
                        open: "100".to_owned(),
                        high: "101".to_owned(),
                        low: "99".to_owned(),
                        close: "100.5".to_owned(),
                        volume: 100,
                        turnover: "10050".to_owned(),
                        timestamp: t1,
                        trade_session: 0,
                    },
                    Candlestick {
                        open: "100.5".to_owned(),
                        high: "102".to_owned(),
                        low: "100".to_owned(),
                        close: "101.5".to_owned(),
                        volume: 200,
                        turnover: "20300".to_owned(),
                        timestamp: t2,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryDepth as u8 => {
            let req = SecurityRequest::decode(body).unwrap();
            let out = SecurityDepthResponse {
                symbol: req.symbol,
                bid: vec![
                    Depth {
                        position: 1,
                        price: "150.00".to_owned(),
                        volume: 100,
                        order_num: 2,
                    },
                    Depth {
                        position: 2,
                        price: "149.90".to_owned(),
                        volume: 0,
                        order_num: 0,
                    },
                    Depth {
                        position: 3,
                        price: "149.80".to_owned(),
                        volume: 50,
                        order_num: 1,
                    },
                ],
                ask: vec![
                    Depth {
                        position: 1,
                        price: "150.10".to_owned(),
                        volume: 80,
                        order_num: 1,
                    },
                    Depth {
                        position: 2,
                        price: "bad".to_owned(),
                        volume: 10,
                        order_num: 1,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QueryTrade as u8 => {
            let req = SecurityTradeRequest::decode(body).unwrap();
            let ts = ny_ts(2026, 7, 2, 10, 0);
            let out = SecurityTradeResponse {
                symbol: req.symbol,
                trades: vec![
                    Trade {
                        price: "150.25".to_owned(),
                        volume: 20,
                        timestamp: ts,
                        trade_type: String::new(),
                        direction: 2,
                        trade_session: 0,
                    },
                    Trade {
                        price: "150.20".to_owned(),
                        volume: 10,
                        timestamp: ts + 1,
                        trade_type: String::new(),
                        direction: 1,
                        trade_session: 0,
                    },
                    Trade {
                        price: "150.20".to_owned(),
                        volume: 0,
                        timestamp: ts + 2,
                        trade_type: String::new(),
                        direction: 0,
                        trade_session: 0,
                    },
                ],
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QuerySecurityQuote as u8 => {
            let req = MultiSecurityRequest::decode(body).unwrap();
            log.batch_quote_sizes.lock().push(req.symbol.len());
            let ts = ny_ts(2026, 7, 2, 10, 0);
            let mut quotes = Vec::with_capacity(req.symbol.len());
            for sym in req.symbol {
                match sym.as_str() {
                    "MISSING.US" => {}
                    "BADQUOTE.US" => quotes.push(SecurityQuote {
                        symbol: sym,
                        last_done: "not-a-number".to_owned(),
                        timestamp: ts,
                        ..SecurityQuote::default()
                    }),
                    "NOPREV.US" => quotes.push(SecurityQuote {
                        symbol: sym,
                        last_done: "50.00".to_owned(),
                        prev_close: String::new(),
                        open: "49.50".to_owned(),
                        high: "51.00".to_owned(),
                        low: "49.00".to_owned(),
                        timestamp: ts,
                        volume: 1200,
                        turnover: String::new(),
                        trade_status: TradeStatus::Normal as i32,
                        ..SecurityQuote::default()
                    }),
                    "HALTED.US" => quotes.push(SecurityQuote {
                        symbol: sym,
                        last_done: "12.00".to_owned(),
                        prev_close: "10.00".to_owned(),
                        open: "11.00".to_owned(),
                        high: "12.00".to_owned(),
                        low: "11.00".to_owned(),
                        timestamp: ts,
                        volume: 300,
                        turnover: "3600".to_owned(),
                        trade_status: TradeStatus::Halted as i32,
                        ..SecurityQuote::default()
                    }),
                    "EXT.US" => {
                        quotes.push(SecurityQuote {
                            symbol: sym,
                            last_done: "150.00".to_owned(),
                            prev_close: "148.00".to_owned(),
                            open: String::new(),
                            high: "151.00".to_owned(),
                            low: "149.00".to_owned(),
                            timestamp: ts,
                            volume: 1000,
                            turnover: "150000".to_owned(),
                            trade_status: 0,
                            pre_market_quote: Some(PrePostQuote {
                                last_done: "149.50".to_owned(),
                                timestamp: ts - 100,
                                volume: 10,
                                turnover: "1495".to_owned(),
                                high: "149.50".to_owned(),
                                low: "149.00".to_owned(),
                                prev_close: "148.00".to_owned(),
                            }),
                            post_market_quote: Some(PrePostQuote {
                                last_done: "152.00".to_owned(),
                                timestamp: ts + 200,
                                volume: 200,
                                turnover: "30400".to_owned(),
                                high: "152.50".to_owned(),
                                low: "151.00".to_owned(),
                                prev_close: "150.00".to_owned(),
                            }),
                            over_night_quote: Some(PrePostQuote {
                                last_done: "153.00".to_owned(),
                                timestamp: ts + 400,
                                volume: 50,
                                turnover: "7650".to_owned(),
                                high: "153.20".to_owned(),
                                low: "152.00".to_owned(),
                                prev_close: "150.00".to_owned(),
                            }),
                        });
                        quotes.push(SecurityQuote {
                            symbol: "UNREQUESTED.US".to_owned(),
                            last_done: "99.00".to_owned(),
                            timestamp: ts,
                            ..SecurityQuote::default()
                        });
                    }
                    _ => quotes.push(SecurityQuote {
                        symbol: sym,
                        last_done: "150.50".to_owned(),
                        prev_close: "149.00".to_owned(),
                        open: "150.00".to_owned(),
                        high: "151.00".to_owned(),
                        low: "149.50".to_owned(),
                        timestamp: ts,
                        volume: 5000,
                        turnover: "752500".to_owned(),
                        ..SecurityQuote::default()
                    }),
                }
            }
            let out = SecurityQuoteResponse { secu_quote: quotes };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::QuerySecurityCalcIndex as u8 => {
            let req = SecurityCalcQuoteRequest::decode(body).unwrap();
            log.batch_calc_sizes.lock().push(req.symbols.len());
            if matches!(cur_mode, WsServerMode::CorruptCalcIndex) {
                let resp = encode_response_frame(0, cmd, req_id, 0, &[0xFF, 0xFF, 0xFF]);
                let _ = ws.send(Frame::binary(resp)).await;
                return;
            }
            assert!(
                req.calc_index
                    .contains(&(CalcIndex::CalcindexTotalMarketValue as i32))
            );
            assert!(
                req.calc_index
                    .contains(&(CalcIndex::CalcindexVolumeRatio as i32))
            );
            let mut items = Vec::with_capacity(req.symbols.len());
            for sym in req.symbols {
                if sym == "NOCALC.US" {
                    continue;
                }
                items.push(SecurityCalcIndex {
                    symbol: sym,
                    last_done: "150.50".to_owned(),
                    change_rate: "3.25".to_owned(),
                    volume: 5000,
                    turnover: "900000".to_owned(),
                    turnover_rate: "0.012".to_owned(),
                    total_market_value: "3400000000000".to_owned(),
                    volume_ratio: "1.45".to_owned(),
                    ..SecurityCalcIndex::default()
                });
            }
            let out = SecurityCalcQuoteResponse {
                security_calc_index: items,
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            let _ = ws.send(Frame::binary(resp)).await;
        }
        x if x == QuoteCommand::Subscribe as u8 => {
            let req = longbridge_proto::quote::SubscribeRequest::decode(body).unwrap();
            log.subscribes
                .lock()
                .push((req.symbol.clone(), req.sub_type.clone()));
            let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
            let _ = ws.send(Frame::binary(resp)).await;

            let _ = ws.send(Frame::ping(Bytes::from_static(b"hi"))).await;
            let _ = ws.send(Frame::pong(Bytes::from_static(b"ok"))).await;
            let _ = ws.send(Frame::text("note")).await;
            let stray_req = encode_request(1, 777, 1000, &[]).unwrap();
            let _ = ws.send(Frame::binary(stray_req)).await;

            let sym = req.symbol.first().cloned().unwrap_or_default();
            let ts1 = ny_ts(2026, 7, 2, 9, 30);
            let ts2 = ny_ts(2026, 7, 2, 9, 31);
            if req.sub_type.contains(&(SubType::Quote as i32)) {
                let wrong = PushQuote {
                    symbol: "OTHER.US".to_owned(),
                    last_done: "10".to_owned(),
                    timestamp: ts1,
                    ..PushQuote::default()
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushQuoteData as u8,
                        &wrong.encode_to_vec(),
                    )))
                    .await;
                let pq = PushQuote {
                    symbol: sym.clone(),
                    sequence: 11,
                    last_done: "151.00".to_owned(),
                    open: "150.00".to_owned(),
                    high: "151.50".to_owned(),
                    low: "149.80".to_owned(),
                    timestamp: ts1,
                    volume: 1000,
                    turnover: "151000".to_owned(),
                    current_volume: 10,
                    current_turnover: "1510".to_owned(),
                    ..PushQuote::default()
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_GZIP | FLAG_VERIFY,
                        QuoteCommand::PushQuoteData as u8,
                        &pq.encode_to_vec(),
                    )))
                    .await;
            }
            if req.sub_type.contains(&(SubType::Trade as i32)) {
                let wrong_t = PushTrade {
                    symbol: "OTHER.US".to_owned(),
                    sequence: 21,
                    trade: vec![],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushTradeData as u8,
                        &wrong_t.encode_to_vec(),
                    )))
                    .await;
                let pt = PushTrade {
                    symbol: sym.clone(),
                    sequence: 22,
                    trade: vec![
                        Trade {
                            price: "bad".to_owned(),
                            volume: 1,
                            timestamp: ts1,
                            trade_type: String::new(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "151.10".to_owned(),
                            volume: 0,
                            timestamp: ts1,
                            trade_type: "M".to_owned(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "151.20".to_owned(),
                            volume: 5,
                            timestamp: ts1 + 10,
                            trade_type: String::new(),
                            direction: 2,
                            trade_session: 0,
                        },
                        Trade {
                            price: "152.00".to_owned(),
                            volume: 8,
                            timestamp: ts2,
                            trade_type: "A".to_owned(),
                            direction: 1,
                            trade_session: 0,
                        },
                    ],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_VERIFY,
                        QuoteCommand::PushTradeData as u8,
                        &pt.encode_to_vec(),
                    )))
                    .await;
            }
            if req.sub_type.contains(&(SubType::Depth as i32)) {
                let wrong_d = PushDepth {
                    symbol: "OTHER.US".to_owned(),
                    sequence: 32,
                    bid: vec![],
                    ask: vec![],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        0,
                        QuoteCommand::PushDepthData as u8,
                        &wrong_d.encode_to_vec(),
                    )))
                    .await;
                let pd = PushDepth {
                    symbol: sym,
                    sequence: 33,
                    bid: vec![Depth {
                        position: 1,
                        price: "150.90".to_owned(),
                        volume: 40,
                        order_num: 1,
                    }],
                    ask: vec![Depth {
                        position: 1,
                        price: "151.10".to_owned(),
                        volume: 60,
                        order_num: 2,
                    }],
                };
                let _ = ws
                    .send(Frame::binary(encode_push_frame(
                        FLAG_GZIP,
                        QuoteCommand::PushDepthData as u8,
                        &pd.encode_to_vec(),
                    )))
                    .await;
            }
        }
        x if x == QuoteCommand::Unsubscribe as u8 => {
            let req = longbridge_proto::quote::UnsubscribeRequest::decode(body).unwrap();
            log.unsubscribes.lock().push((req.symbol, req.sub_type));
            let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
            let _ = ws.send(Frame::binary(resp)).await;
        }
        _ => {}
    }
}

async fn next_item<T>(stream: &mut data_core::stream::DataStream<T>) -> T {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .unwrap()
            .unwrap()
        {
            StreamEvent::Item(item) => return item,
            StreamEvent::Status(_) | StreamEvent::GapDetected => {}
        }
    }
}

async fn wait_closed<T>(stream: &mut data_core::stream::DataStream<T>) -> StreamCloseReason {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.recv())
            .await
            .unwrap()
        {
            Some(StreamEvent::Status(StreamState::Closed(reason))) => return reason,
            Some(_) => {}
            None => panic!("stream ended without closed status"),
        }
    }
}

#[test]
fn endpoints_region_urls_and_error_paths() {
    let global = LongbridgeEndpoints::for_region(LongbridgeRegion::Global);
    let global_again = LongbridgeEndpoints::for_region(LongbridgeRegion::Global);
    let china = LongbridgeEndpoints::for_region(LongbridgeRegion::China);
    assert_eq!(global, global_again);
    assert_ne!(global, china);
    assert_eq!(
        global.socket_token_url().unwrap().as_str(),
        "https://openapi.longbridge.com/v1/socket/token"
    );
    assert_eq!(
        china.socket_token_url().unwrap().as_str(),
        "https://openapi.longbridge.cn/v1/socket/token"
    );
    assert_eq!(
        global.quote_ws_url().unwrap().as_str(),
        "wss://openapi-quote.longbridge.com/v2?version=1&codec=1&platform=9"
    );
    assert_eq!(
        china.quote_ws_url().unwrap().as_str(),
        "wss://openapi-quote.longbridge.cn/v2?version=1&codec=1&platform=9"
    );

    let trailing = LongbridgeEndpoints {
        http_origin: SmolStr::new_static("https://openapi.longbridge.com///"),
        ..global.clone()
    };
    assert_eq!(
        trailing.socket_token_url().unwrap().as_str(),
        "https://openapi.longbridge.com/v1/socket/token"
    );

    let bad = LongbridgeEndpoints {
        http_origin: SmolStr::new_static(":::bad"),
        ws_origin: SmolStr::new_static(":::bad"),
        ..global
    };
    assert!(matches!(
        bad.socket_token_url(),
        Err(MarketError::InvalidRequest { .. })
    ));
    assert!(matches!(
        bad.quote_ws_url(),
        Err(MarketError::InvalidRequest { .. })
    ));
}

#[test]
fn route_validation_and_symbol_normalization() {
    assert!(validate_us_route(&us_route(), CapabilityId::Candlesticks).is_ok());
    assert!(matches!(
        validate_us_route(
            &VenueRoute::new_static(VenueId::Binance, LONGBRIDGE_US),
            CapabilityId::Candlesticks
        ),
        Err(MarketError::UnsupportedCapability(_))
    ));
    assert!(matches!(
        validate_us_route(
            &VenueRoute::new_static(VenueId::Longbridge, "hk"),
            CapabilityId::Candlesticks
        ),
        Err(MarketError::UnsupportedCapability(_))
    ));

    assert_eq!(normalize_us_listing_symbol("aapl/USD").unwrap(), "AAPL.US");
    assert_eq!(normalize_us_listing_symbol("AAPL/USD").unwrap(), "AAPL.US");
    assert_eq!(
        normalize_us_listing_symbol("  brk-b/USD  ").unwrap(),
        "BRK.B.US"
    );
    assert_eq!(
        normalize_us_listing_symbol("BRK.B/USD").unwrap(),
        "BRK.B.US"
    );
    for bad_sym in [
        "AAPL",
        "AAPL.US",
        "AAPL/usd",
        "AAPL/HKD",
        "AAPL/EUR/USD",
        "AAPL/USD:USD",
        "AAPL/USD-261225",
        "   /USD",
        ".US/USD",
        "BAC$B/USD",
        "A..B/USD",
        "A--B/USD",
        "A./USD",
        "A-/USD",
        ".A/USD",
        "-A/USD",
    ] {
        assert!(
            matches!(
                normalize_us_listing_symbol(bad_sym),
                Err(MarketError::InvalidRequest { .. })
            ),
            "expected invalid symbol error for {bad_sym:?}"
        );
    }
}

#[test]
fn transport_error_mapping() {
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
    assert!(matches!(
        map_transport_error(TransportError::ResponseRead {
            reason: SmolStr::new_static("io"),
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

proptest! {
    #[test]
    fn symbol_normalization_invariants(
        segments in proptest::collection::vec("[A-Za-z0-9]{1,5}", 1..=3),
        use_dash in any::<bool>(),
        lead_spaces in 0usize..3,
        trail_spaces in 0usize..3,
        bad_suffix in prop_oneof![Just("HKD"), Just("usd"), Just("EUR"), Just("")],
    ) {
        let sep = if use_dash { "-" } else { "." };
        let joined = segments.join(sep);
        let pad_l = " ".repeat(lead_spaces);
        let pad_r = " ".repeat(trail_spaces);
        let input = format!("{pad_l}{joined}/USD{pad_r}");
        let expected = format!("{}.US", segments.join(".").to_ascii_uppercase());
        let normalized = normalize_us_listing_symbol(&input).unwrap();
        prop_assert_eq!(normalized.as_str(), expected.as_str());

        let bad_input = format!("{joined}/{bad_suffix}");
        let bad_res = normalize_us_listing_symbol(&bad_input);
        prop_assert!(matches!(bad_res, Err(MarketError::InvalidRequest { .. })), "expected InvalidRequest");
    }
}

#[tokio::test]
async fn credentials_secret_keys_loading_and_dc_region() {
    assert_eq!(LONGBRIDGE_SECRET_VENUE, "longbridge");
    assert_eq!(SLOT_APP_KEY, "app_key");
    assert_eq!(SLOT_APP_SECRET, "app_secret");
    assert_eq!(SLOT_ACCESS_TOKEN, "access_token");
    assert_eq!(
        app_key_secret_key().storage_key(),
        "venue:longbridge:app_key"
    );
    assert_eq!(
        app_secret_secret_key().storage_key(),
        "venue:longbridge:app_secret"
    );
    assert_eq!(
        access_token_secret_key().storage_key(),
        "venue:longbridge:access_token"
    );

    assert_eq!(
        load_credentials(&FailingSecretStore).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    let store = InMemorySecretStore::new();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_key_secret_key(), Zeroizing::new("   ".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_key_secret_key(), Zeroizing::new("k1".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&app_secret_secret_key(), Zeroizing::new("s1".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        load_credentials(&store).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    store
        .set(&access_token_secret_key(), Zeroizing::new("t1".to_owned()))
        .await
        .unwrap();
    let loaded = load_credentials(&store).await.unwrap();
    assert_eq!(loaded.dc_region(), "ap");
    assert_eq!(loaded.base_headers().get("accept-language").unwrap(), "en");
    assert_eq!(loaded.base_headers().get("x-dc-region").unwrap(), "ap");

    let c_key = LongbridgeCredentials {
        app_key: Zeroizing::new("us_k".to_owned()),
        app_secret: Zeroizing::new("s".to_owned()),
        access_token: Zeroizing::new("t".to_owned()),
    };
    assert_eq!(c_key.dc_region(), "us");
    let c_sec = LongbridgeCredentials {
        app_key: Zeroizing::new("k".to_owned()),
        app_secret: Zeroizing::new("us_s".to_owned()),
        access_token: Zeroizing::new("t".to_owned()),
    };
    assert_eq!(c_sec.dc_region(), "us");
    let c_tok = LongbridgeCredentials {
        app_key: Zeroizing::new("k".to_owned()),
        app_secret: Zeroizing::new("s".to_owned()),
        access_token: Zeroizing::new("us_t".to_owned()),
    };
    assert_eq!(c_tok.dc_region(), "us");
}

#[test]
fn auth_hmac_signing_vectors_and_header_validation() {
    let creds = make_creds("us_");
    let ts = 1_700_000_123i64;
    let headers = sign_request(&Method::GET, "/v1/socket/token", "", &[], &creds, ts).unwrap();
    assert_eq!(headers.get("accept-language").unwrap(), "en");
    assert_eq!(headers.get("x-dc-region").unwrap(), "us");
    assert_eq!(headers.get("authorization").unwrap(), "tok_abc_999");
    assert_eq!(headers.get("x-api-key").unwrap(), "us_key");
    assert_eq!(headers.get("x-timestamp").unwrap(), "1700000123");
    assert_eq!(
        headers.get("x-api-signature").unwrap().to_str().unwrap(),
        compute_expected_signature(&Method::GET, "/v1/socket/token", "", &[], &creds, ts)
    );

    let body = b"{\"symbol\":\"AAPL.US\"}";
    let post_headers = sign_request(&Method::POST, "/v1/test", "q=1", body, &creds, ts).unwrap();
    assert_eq!(
        post_headers
            .get("x-api-signature")
            .unwrap()
            .to_str()
            .unwrap(),
        compute_expected_signature(&Method::POST, "/v1/test", "q=1", body, &creds, ts)
    );

    let bad_tok = LongbridgeCredentials {
        access_token: Zeroizing::new("bad\rtok".to_owned()),
        ..make_creds("")
    };
    assert_eq!(
        sign_request(&Method::GET, "/v1/socket/token", "", &[], &bad_tok, ts),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    let bad_key = LongbridgeCredentials {
        app_key: Zeroizing::new("bad\nkey".to_owned()),
        ..make_creds("")
    };
    assert_eq!(
        sign_request(&Method::GET, "/v1/socket/token", "", &[], &bad_key, ts),
        Err(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
}

proptest! {
    #[test]
    fn auth_hmac_signing_invariants(
        method_idx in 0usize..4,
        path in "/v1/[a-z_]{1,12}",
        query in "[a-z0-9=&]{0,16}",
        body in proptest::collection::vec(any::<u8>(), 0..=128),
        ts in 1_000_000_000i64..2_000_000_000,
        app_key in "(us_)?[A-Za-z0-9_]{1,12}",
        app_secret in "(us_)?[A-Za-z0-9_]{1,16}",
        access_token in "(us_)?[A-Za-z0-9_]{1,16}",
    ) {
        let method = match method_idx {
            0 => Method::GET,
            1 => Method::POST,
            2 => Method::PUT,
            _ => Method::DELETE,
        };
        let creds = LongbridgeCredentials {
            app_key: Zeroizing::new(app_key.clone()),
            app_secret: Zeroizing::new(app_secret.clone()),
            access_token: Zeroizing::new(access_token.clone()),
        };
        let headers = sign_request(&method, &path, &query, &body, &creds, ts).unwrap();
        let expected_region = if app_key.starts_with("us_")
            || app_secret.starts_with("us_")
            || access_token.starts_with("us_")
        {
            "us"
        } else {
            "ap"
        };
        prop_assert_eq!(headers.get("x-dc-region").unwrap().to_str().unwrap(), expected_region);
        prop_assert_eq!(headers.get("authorization").unwrap().to_str().unwrap(), access_token.as_str());
        prop_assert_eq!(headers.get("x-api-key").unwrap().to_str().unwrap(), app_key.as_str());
        let expected_ts = ts.to_string();
        let expected_sig = compute_expected_signature(&method, &path, &query, &body, &creds, ts);
        prop_assert_eq!(headers.get("x-timestamp").unwrap().to_str().unwrap(), expected_ts.as_str());
        prop_assert_eq!(
            headers.get("x-api-signature").unwrap().to_str().unwrap(),
            expected_sig.as_str()
        );
    }
}

#[tokio::test]
async fn auth_socket_token_http_success_and_fault_matrix() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let secrets = populated_secrets("us_").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new("ws://127.0.0.1:1/v2"),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(120),
        rpc_timeout: Duration::from_secs(5),
    };
    let cancel = CancellationToken::new();
    let creds = make_creds("us_");

    assert!(matches!(
        fetch_socket_token(
            &ctx,
            &LongbridgeEndpoints {
                http_origin: SmolStr::new_static(":::bad"),
                ..endpoints.clone()
            },
            &creds,
            &cancel,
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let bad_hdr_creds = LongbridgeCredentials {
        access_token: Zeroizing::new("bad\ntok".to_owned()),
        ..make_creds("us_")
    };
    assert_eq!(
        fetch_socket_token(&ctx, &endpoints, &bad_hdr_creds, &cancel)
            .await
            .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    let trunc_addr = spawn_raw_http_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc",
    )
    .await;
    let trunc_endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{trunc_addr}")),
        ..endpoints.clone()
    };
    assert!(matches!(
        fetch_socket_token(&ctx, &trunc_endpoints, &creds, &cancel).await,
        Err(MarketError::Network { .. })
    ));

    let tok = fetch_socket_token(&ctx, &endpoints, &creds, &cancel)
        .await
        .unwrap();
    assert_eq!(tok.otp.as_str(), "otp-valid-123");
    assert_eq!(tok.limit, 2);
    assert_eq!(tok.online, 0);
    assert!(http_state.lock().saw_token_sig);

    type ErrPred = fn(&MarketError) -> bool;
    let token_cases: &[(StatusCode, &str, ErrPred)] = &[
        (StatusCode::UNAUTHORIZED, "", |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (StatusCode::FORBIDDEN, "", |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (StatusCode::TOO_MANY_REQUESTS, "", |e| {
            matches!(e, MarketError::RateLimited)
        }),
        (StatusCode::INTERNAL_SERVER_ERROR, "", |e| {
            matches!(
                e,
                MarketError::Network {
                    retryable: true,
                    ..
                }
            )
        }),
        (StatusCode::BAD_REQUEST, "", |e| {
            matches!(
                e,
                MarketError::Network {
                    retryable: false,
                    ..
                }
            )
        }),
        (StatusCode::OK, "not-json", |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (
            StatusCode::OK,
            r#"{"code":1001,"message":"denied"}"#,
            |e| matches!(e, MarketError::Protocol { reason } if reason == "denied"),
        ),
        (
            StatusCode::OK,
            r#"{"code":1002,"message":"   "}"#,
            |e| matches!(e, MarketError::Protocol { reason } if reason == "socket token code 1002"),
        ),
        (
            StatusCode::OK,
            r#"{"code":1003}"#,
            |e| matches!(e, MarketError::Protocol { reason } if reason == "socket token code 1003"),
        ),
        (StatusCode::OK, r#"{"code":0}"#, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (
            StatusCode::OK,
            r#"{"code":0,"data":{"otp":"","limit":2,"online":0}}"#,
            |e| matches!(e, MarketError::Protocol { .. }),
        ),
        (
            StatusCode::OK,
            r#"{"code":0,"data":{"otp":"ok","limit":1,"online":1}}"#,
            |e| matches!(e, MarketError::Protocol { .. }),
        ),
    ];
    for &(status, body, pred) in token_cases {
        {
            let mut g = http_state.lock();
            g.token_status = status;
            g.token_body = body.to_owned();
        }
        let err = fetch_socket_token(&ctx, &endpoints, &creds, &cancel)
            .await
            .err()
            .unwrap();
        assert!(pred(&err), "unexpected err for {status} {body}");
    }

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        fetch_socket_token(&ctx, &endpoints, &creds, &pre_cancelled)
            .await
            .err(),
        Some(MarketError::Cancelled)
    );
}

#[test]
fn protocol_frame_roundtrips_plain_gzip_and_verify() {
    assert_eq!(MAX_BODY_BYTES, 0x00FF_FFFF);
    let req_bytes = encode_request(2, 99, 30_000, b"hello").unwrap();
    assert_eq!(
        decode_frame(&req_bytes).unwrap(),
        DecodedFrame::Request {
            cmd: 2,
            req_id: 99,
            timeout_ms: 30_000,
            body: Bytes::from_static(b"hello"),
        }
    );

    let gz_payload = gzip_bytes(b"compressed-body");
    let mut req_gv = BytesMut::new();
    req_gv.put_u8(PACKET_TYPE_REQUEST | FLAG_GZIP | FLAG_VERIFY);
    req_gv.put_u8(4);
    req_gv.put_u32(7);
    req_gv.put_u16(5000);
    req_gv.put_u8(0);
    req_gv.put_u8(0);
    req_gv.put_u8(gz_payload.len() as u8);
    req_gv.extend_from_slice(&gz_payload);
    req_gv.extend_from_slice(&[1u8; VERIFY_TAIL_BYTES]);
    assert_eq!(
        decode_frame(&req_gv).unwrap(),
        DecodedFrame::Request {
            cmd: 4,
            req_id: 7,
            timeout_ms: 5000,
            body: Bytes::from_static(b"compressed-body"),
        }
    );

    let resp_plain = encode_response_frame(0, 11, 5, 0, b"resp");
    assert_eq!(
        decode_frame(&resp_plain).unwrap(),
        DecodedFrame::Response {
            cmd: 11,
            req_id: 5,
            status: 0,
            body: Bytes::from_static(b"resp"),
        }
    );
    let resp_gv = encode_response_frame(FLAG_GZIP | FLAG_VERIFY, 11, 6, 1, b"err");
    assert_eq!(
        decode_frame(&resp_gv).unwrap(),
        DecodedFrame::Response {
            cmd: 11,
            req_id: 6,
            status: 1,
            body: Bytes::from_static(b"err"),
        }
    );

    let push_plain = encode_push_frame(0, 101, b"quote");
    assert_eq!(
        decode_frame(&push_plain).unwrap(),
        DecodedFrame::Push {
            cmd: 101,
            body: Bytes::from_static(b"quote"),
        }
    );
    let push_gv = encode_push_frame(FLAG_GZIP | FLAG_VERIFY, 104, b"trade");
    assert_eq!(
        decode_frame(&push_gv).unwrap(),
        DecodedFrame::Push {
            cmd: 104,
            body: Bytes::from_static(b"trade"),
        }
    );
}

#[test]
fn protocol_malformed_truncated_and_oversized_frames() {
    assert!(matches!(
        encode_request_with_limit(2, 1, 1000, b"toolong", 4),
        Err(MarketError::InvalidRequest { .. })
    ));

    let malformed_frames: &[&[u8]] = &[
        &[],
        &[0x00, 1, 2, 3, 4],
        &[0x04, 1, 2, 3, 4],
        &[PACKET_TYPE_REQUEST, 1, 0],
        &[
            PACKET_TYPE_REQUEST | FLAG_VERIFY,
            1,
            0,
            0,
            0,
            1,
            0,
            1,
            0,
            0,
            0,
        ],
        &[PACKET_TYPE_REQUEST, 1, 0, 0, 0, 1, 0, 1, 0, 0, 5, 1],
        &[PACKET_TYPE_RESPONSE, 1, 0],
        &[
            PACKET_TYPE_RESPONSE | FLAG_VERIFY,
            1,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
        ],
        &[PACKET_TYPE_RESPONSE, 1, 0, 0, 0, 1, 0, 0, 0, 5, 1],
        &[PACKET_TYPE_PUSH, 101, 0],
        &[PACKET_TYPE_PUSH | FLAG_VERIFY, 101, 0, 0, 0],
        &[PACKET_TYPE_PUSH, 101, 0, 0, 5, 1],
        &[PACKET_TYPE_PUSH | FLAG_GZIP, 101, 0, 0, 3, 0xFF, 0x00, 0xAA],
        &[
            PACKET_TYPE_REQUEST | FLAG_GZIP,
            2,
            0,
            0,
            0,
            1,
            0,
            10,
            0,
            0,
            3,
            0xFF,
            0x00,
            0xAA,
        ],
        &[
            PACKET_TYPE_RESPONSE | FLAG_GZIP,
            2,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            3,
            0xFF,
            0x00,
            0xAA,
        ],
    ];
    for frame in malformed_frames {
        assert!(matches!(
            decode_frame(frame),
            Err(MarketError::Protocol { .. })
        ));
    }

    let push_plain = encode_push_frame(0, 101, b"quote");
    let push_gv = encode_push_frame(FLAG_GZIP | FLAG_VERIFY, 104, b"trade");
    assert!(matches!(
        decode_frame_with_limit(&push_plain, 2),
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        decode_frame_with_limit(&push_gv, 2),
        Err(MarketError::Protocol { .. })
    ));
}

#[test]
fn protocol_error_code_mapping() {
    assert_eq!(
        map_proto_error(ControlCommand::CmdAuth as u8, 1, &[]),
        MarketError::CredentialsRequired(VenueId::Longbridge)
    );
    let rl_err = longbridge_proto::Error {
        code: 301606,
        msg: "rate limit".to_owned(),
    };
    assert_eq!(
        map_proto_error(19, 1, &rl_err.encode_to_vec()),
        MarketError::RateLimited
    );
    let srv_err = longbridge_proto::Error {
        code: 301602,
        msg: "server busy".to_owned(),
    };
    assert!(matches!(
        map_proto_error(19, 1, &srv_err.encode_to_vec()),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
    let perm_err = longbridge_proto::Error {
        code: 301604,
        msg: "no access".to_owned(),
    };
    assert!(matches!(
        map_proto_error(19, 1, &perm_err.encode_to_vec()),
        MarketError::Protocol { .. }
    ));
    assert!(matches!(
        map_proto_error(19, 7, &[0xFF, 0xFF, 0xFF]),
        MarketError::Protocol { .. }
    ));
}

proptest! {
    #[test]
    fn protocol_codec_roundtrip_and_malformed_defense(
        cmd in any::<u8>(),
        req_id in any::<u32>(),
        timeout_ms in any::<u16>(),
        status in any::<u8>(),
        use_gzip in any::<bool>(),
        use_verify in any::<bool>(),
        body in proptest::collection::vec(any::<u8>(), 0..=512),
        fuzz_bytes in proptest::collection::vec(any::<u8>(), 0..=256),
        seq in any::<i64>(),
        ts in 0i64..2_000_000_000,
    ) {
        let req_frame = encode_request(cmd, req_id, timeout_ms, &body).unwrap();
        prop_assert_eq!(
            decode_frame(&req_frame).unwrap(),
            DecodedFrame::Request {
                cmd,
                req_id,
                timeout_ms,
                body: Bytes::copy_from_slice(&body),
            }
        );
        for cut in 0..req_frame.len() {
            let cut_res = decode_frame(&req_frame[..cut]);
            prop_assert!(matches!(cut_res, Err(MarketError::Protocol { .. })), "expected Protocol error for truncated frame");
        }

        let flags = (if use_gzip { FLAG_GZIP } else { 0 }) | (if use_verify { FLAG_VERIFY } else { 0 });
        let resp_frame = encode_response_frame(flags, cmd, req_id, status, &body);
        prop_assert_eq!(
            decode_frame(&resp_frame).unwrap(),
            DecodedFrame::Response {
                cmd,
                req_id,
                status,
                body: Bytes::copy_from_slice(&body),
            }
        );

        let pq = PushQuote {
            symbol: "AAPL.US".to_owned(),
            sequence: seq,
            last_done: "150.25".to_owned(),
            timestamp: ts,
            ..PushQuote::default()
        };
        let pq_bytes = pq.encode_to_vec();
        let push_frame = encode_push_frame(flags, QuoteCommand::PushQuoteData as u8, &pq_bytes);
        let decoded_push = decode_frame(&push_frame).unwrap();
        match decoded_push {
            DecodedFrame::Push { cmd: decoded_cmd, body: decoded_body } => {
                prop_assert_eq!(decoded_cmd, QuoteCommand::PushQuoteData as u8);
                let decoded_pq = PushQuote::decode(decoded_body).unwrap();
                prop_assert_eq!(decoded_pq.symbol, pq.symbol);
                prop_assert_eq!(decoded_pq.sequence, pq.sequence);
                prop_assert_eq!(decoded_pq.timestamp, pq.timestamp);
            }
            _ => prop_assert!(false),
        }

        if let Err(err) = decode_frame(&fuzz_bytes) {
            let is_proto = matches!(err, MarketError::Protocol { .. });
            prop_assert!(is_proto);
        }
    }
}

#[test]
fn catalog_symdir_parsing_and_exchange_filters() {
    let nasdaq_raw = "\
Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares
AAPL|Apple Inc. - Common Stock|Q|N|N|100|N|N
NONAME||Q|N|N|100|N|N
QQQ|Invesco QQQ Trust|G|N|N|100|Y|N
ZVZZT|Test Stock|G|Y|N|100|N|N
BAD$SYM|Bad Symbol|Q|N|N|100|N|N
SHORT|LINE

File Creation Time: 070220261800|||||||
";
    let nasdaq = parse_nasdaq_listed(nasdaq_raw);
    assert_eq!(
        nasdaq,
        vec![
            SymDirEntry {
                code: SmolStr::new_static("AAPL"),
                name: SmolStr::new_static("Apple Inc. - Common Stock"),
                mic: "XNAS",
                is_etf: false,
            },
            SymDirEntry {
                code: SmolStr::new_static("NONAME"),
                name: SmolStr::new_static(""),
                mic: "XNAS",
                is_etf: false,
            },
            SymDirEntry {
                code: SmolStr::new_static("QQQ"),
                name: SmolStr::new_static("Invesco QQQ Trust"),
                mic: "XNAS",
                is_etf: true,
            },
        ]
    );

    let other_raw = "\
ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol
BRK-B|Berkshire Hathaway Inc.|N|BRK.B|N|100|N|BRK-B
AMEX|NYSE American Co|A|AMEX|N|100|N|AMEX
ARCA|NYSE Arca Co|P|ARCA|N|100|N|ARCA
BATS1|Cboe BZX Co|Z|BATS1|N|100|N|BATS1
IEX1|IEX Co|V|IEX1|N|100|N|IEX1
TX1|Texas Stock Co|F|TX1|N|100|N|TX1
UNK|Unknown Exchange|Q|UNK|N|100|N|UNK
SPY|SPDR S&P 500|P|SPY|Y|100|N|SPY
TESTX|Test Other|N|TESTX|N|100|Y|TESTX
BAD$X|Preferred|N|BAD$X|N|100|N|BAD$X
SHORT|ROW

File Creation Time: 070220261800|||||||
";
    let other = parse_other_listed(other_raw);
    assert_eq!(other.len(), 7);
    assert_eq!(other[0].code, "BRK.B");
    assert_eq!(other[0].mic, "XNYS");
    assert!(!other[0].is_etf);
    assert_eq!(other[1].mic, "XASE");
    assert_eq!(other[2].mic, "ARCX");
    assert_eq!(other[3].mic, "BATS");
    assert_eq!(other[4].mic, "IEXG");
    assert_eq!(other[5].mic, "TXSE");
    assert_eq!(other[6].code, "SPY");
    assert_eq!(other[6].mic, "ARCX");
    assert!(other[6].is_etf);
}

#[tokio::test]
async fn catalog_http_load_dedup_and_fault_matrix() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;

    let empty_secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (ctx_no_creds, _) = build_context(empty_secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new("ws://127.0.0.1:1/v2"),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(120),
        rpc_timeout: Duration::from_secs(5),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let cancel = CancellationToken::new();

    assert_eq!(
        adapter.load_catalog(&ctx_no_creds, &cancel).await.err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    let secrets = populated_secrets("us_").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let catalog = adapter.load_catalog(&ctx, &cancel).await.unwrap();
    assert!(!http_state.lock().saw_symdir_auth);
    assert_eq!(catalog.scopes.len(), 1);
    assert!(
        catalog.scopes[0]
            .capabilities
            .contains(CapabilityId::BatchEquitySnapshots)
    );
    assert_eq!(catalog.listings.len(), 3);
    assert_eq!(catalog.listings[0].kind(), InstrumentKind::Spot);
    assert_eq!(catalog.listings[0].settle(), None);
    assert_eq!(catalog.listings[0].key.symbol, "AAPL/USD");
    assert_eq!(catalog.listings[0].native_symbol, "AAPL.US");
    assert_eq!(catalog.listings[0].unified_symbol(), "AAPL/USD");
    assert_eq!(
        catalog.listings[0].description.as_deref(),
        Some("Apple Inc.")
    );
    assert_eq!(catalog.listings[1].key.symbol, "EMPTY/USD");
    assert_eq!(catalog.listings[1].unified_symbol(), "EMPTY/USD");
    assert_eq!(catalog.listings[1].description, None);
    assert_eq!(catalog.listings[1].native_symbol, "EMPTY.US");
    assert_eq!(catalog.listings[2].key.symbol, "BRK.B/USD");
    assert_eq!(catalog.listings[2].native_symbol, "BRK.B.US");
    assert_eq!(catalog.listings[2].unified_symbol(), "BRK.B/USD");
    assert_eq!(
        catalog.listings[2].description.as_deref(),
        Some("Berkshire B")
    );

    let bad_url_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new_static(":::bad"),
        ..endpoints.clone()
    });
    assert!(matches!(
        bad_url_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::InvalidRequest { .. })
    ));

    http_state.lock().nasdaq_status = StatusCode::INTERNAL_SERVER_ERROR;
    assert!(matches!(
        adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network {
            retryable: true,
            ..
        })
    ));
    http_state.lock().nasdaq_status = StatusCode::NOT_FOUND;
    assert!(matches!(
        adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network {
            retryable: false,
            ..
        })
    ));
    http_state.lock().nasdaq_status = StatusCode::OK;

    let bad_utf8_addr = spawn_raw_http_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n\xFF\xFE\xFD",
    )
    .await;
    let bad_utf8_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new(format!("http://{bad_utf8_addr}/nasdaqlisted.txt")),
        ..endpoints.clone()
    });
    assert!(matches!(
        bad_utf8_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Protocol { .. })
    ));

    let trunc_addr = spawn_raw_http_server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc",
    )
    .await;
    let trunc_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new(format!("http://{trunc_addr}/nasdaqlisted.txt")),
        ..endpoints
    });
    assert!(matches!(
        trunc_adapter.load_catalog(&ctx, &cancel).await,
        Err(MarketError::Network { .. })
    ));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &pre_cancelled).await.err(),
        Some(MarketError::Cancelled)
    );
}

#[test]
fn candle_synth_calendar_sessions_and_trade_classification() {
    assert!(parse_yyyymmdd("20260703").is_some());
    assert!(parse_yyyymmdd("2026073").is_none());
    assert!(parse_yyyymmdd("2026070a").is_none());
    assert!(parse_yyyymmdd("20260230").is_none());
    assert_eq!(
        format_yyyymmdd(parse_yyyymmdd("20260703").unwrap()),
        "20260703"
    );

    let calendar = MarketCalendar::from_yyyymmdd(&["20260703".to_owned(), "invalid".to_owned()]);
    assert!(!MarketCalendar::default().is_half_day(parse_yyyymmdd("20260703").unwrap()));
    assert!(calendar.is_half_day(parse_yyyymmdd("20260703").unwrap()));
    assert!(!calendar.is_half_day(parse_yyyymmdd("20260702").unwrap()));

    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 1, 30)),
        Some(UsSession::Overnight)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 4, 0)),
        Some(UsSession::Pre)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 9, 30)),
        Some(UsSession::Regular)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 16, 0)),
        Some(UsSession::Post)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 2, 20, 0)),
        Some(UsSession::Overnight)
    );
    assert_eq!(calendar.session_at(i64::MAX), None);

    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 4, 30)),
        Some(UsSession::Pre)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 12, 59)),
        Some(UsSession::Regular)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 13, 0)),
        Some(UsSession::Post)
    );
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 16, 59)),
        Some(UsSession::Post)
    );
    assert_eq!(calendar.session_at(ny_ts(2026, 7, 3, 17, 0)), None);
    assert_eq!(
        calendar.session_at(ny_ts(2026, 7, 3, 20, 0)),
        Some(UsSession::Overnight)
    );

    for code in ["", "A", "B", "D", "E", "F", "K", "S", "X", "1"] {
        assert_eq!(
            classify_us_trade_type(code, UsSession::Regular),
            TradeEffect::PriceAndVolume
        );
    }
    for code in ["C", "G", "H", "V", "W"] {
        assert_eq!(
            classify_us_trade_type(code, UsSession::Regular),
            TradeEffect::VolumeOnly
        );
    }
    assert_eq!(
        classify_us_trade_type("I", UsSession::Pre),
        TradeEffect::PriceAndVolume
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Post),
        TradeEffect::PriceAndVolume
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Regular),
        TradeEffect::VolumeOnly
    );
    assert_eq!(
        classify_us_trade_type("I", UsSession::Overnight),
        TradeEffect::VolumeOnly
    );
    assert_eq!(
        classify_us_trade_type("M", UsSession::Regular),
        TradeEffect::Ignore
    );
    assert_eq!(
        classify_us_trade_type("P", UsSession::Regular),
        TradeEffect::Ignore
    );
}

#[test]
fn candle_synth_bucket_anchoring_and_timeframe_mappings() {
    let calendar = MarketCalendar::from_yyyymmdd(&["20260703".to_owned()]);
    assert_eq!(
        bucket_open_time_ms(-10, TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(i64::MAX, TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 18, 0), TimeFrame::Minute1, &calendar),
        None
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 15), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 30))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 30), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 10, 30))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 5, 25), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 5, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 16, 45), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 16, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 13, 45), TimeFrame::Hour1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 3, 13, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 21, 15), TimeFrame::Hour4, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 20, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 3, 1, 30), TimeFrame::Hour4, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 3, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 1, 15, 10, 0), TimeFrame::Day1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 1, 15, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 0), TimeFrame::Week1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 6, 29, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 15, 10, 0), TimeFrame::Month1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 8, 15, 10, 0), TimeFrame::Quarter1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 7, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 8, 15, 10, 0), TimeFrame::Year1, &calendar),
        UnixMillis::from_secs(ny_ts(2026, 1, 1, 0, 0))
    );
    assert_eq!(
        bucket_open_time_ms(ny_ts(2026, 7, 2, 10, 0), TimeFrame::Second1, &calendar),
        None
    );

    let tf_pairs = [
        (TimeFrame::Minute1, Period::OneMinute),
        (TimeFrame::Minute2, Period::TwoMinute),
        (TimeFrame::Minute3, Period::ThreeMinute),
        (TimeFrame::Minute5, Period::FiveMinute),
        (TimeFrame::Minute10, Period::TenMinute),
        (TimeFrame::Minute15, Period::FifteenMinute),
        (TimeFrame::Minute20, Period::TwentyMinute),
        (TimeFrame::Minute30, Period::ThirtyMinute),
        (TimeFrame::Minute45, Period::FortyFiveMinute),
        (TimeFrame::Hour1, Period::SixtyMinute),
        (TimeFrame::Hour2, Period::TwoHour),
        (TimeFrame::Hour3, Period::ThreeHour),
        (TimeFrame::Hour4, Period::FourHour),
        (TimeFrame::Day1, Period::Day),
        (TimeFrame::Week1, Period::Week),
        (TimeFrame::Month1, Period::Month),
        (TimeFrame::Quarter1, Period::Quarter),
        (TimeFrame::Year1, Period::Year),
    ];
    let sample_ts = ny_ts(2026, 7, 2, 10, 22);
    for (tf, expected_period) in tf_pairs {
        assert_eq!(timeframe_to_period(tf).unwrap(), expected_period);
        assert!(bucket_open_time_ms(sample_ts, tf, &calendar).is_some());
    }
    assert!(timeframe_to_period(TimeFrame::Second1).is_err());
    assert_eq!(adjustment_to_proto(Adjustment::None), AdjustType::NoAdjust);
    assert_eq!(
        adjustment_to_proto(Adjustment::Forward),
        AdjustType::ForwardAdjust
    );

    let (d1, m1) = format_ny_offset_query(
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 45)).unwrap(),
        TimeFrame::Minute5,
        false,
    )
    .unwrap();
    assert_eq!(d1, "20260702");
    assert_eq!(m1, "0945");
    let (d2, m2) = format_ny_offset_query(
        UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 45)).unwrap(),
        TimeFrame::Day1,
        false,
    )
    .unwrap();
    assert_eq!(d2, "20260702");
    assert_eq!(m2, "");
    assert!(
        format_ny_offset_query(UnixMillis::new(i64::MAX).unwrap(), TimeFrame::Day1, false).is_err()
    );
}

#[test]
fn candle_synth_quote_and_trade_aggregation_and_rollover() {
    let calendar = MarketCalendar::from_yyyymmdd(&["20260703".to_owned()]);

    let mut q_synth = CandleSynthesizer::new(TimeFrame::Minute1, calendar.clone());
    assert!(
        q_synth
            .apply_quote(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::ZERO,
                Decimal::ONE,
                Decimal::ZERO
            )
            .is_empty()
    );
    assert!(
        q_synth
            .apply_quote(
                ny_ts(2026, 7, 3, 18, 0),
                Decimal::new(100, 0),
                Decimal::ONE,
                Decimal::ZERO
            )
            .is_empty()
    );
    let q_first = q_synth.apply_quote(
        ny_ts(2026, 7, 2, 9, 30),
        Decimal::new(100, 0),
        Decimal::new(10, 0),
        Decimal::new(-5, 0),
    );
    assert_eq!(q_first.len(), 1);
    let CandleEmit::Updated(q_first_c) = q_first else {
        panic!("expected Updated");
    };
    assert_eq!(q_first_c.quote_volume, Decimal::ZERO);
    let q_second = q_synth.apply_quote(
        ny_ts(2026, 7, 2, 9, 30) + 15,
        Decimal::new(102, 0),
        Decimal::new(5, 0),
        Decimal::new(510, 0),
    );
    assert_eq!(q_second.len(), 1);
    let CandleEmit::Updated(q_second_c) = q_second else {
        panic!("expected Updated");
    };
    assert_eq!(q_second_c.high, Decimal::new(102, 0));
    assert_eq!(q_second_c.volume, Decimal::new(15, 0));
    assert_eq!(q_second_c.quote_volume, Decimal::new(510, 0));

    let mut t_synth = CandleSynthesizer::new(TimeFrame::Minute1, calendar.clone());
    assert!(
        t_synth
            .apply_trade(ny_ts(2026, 7, 2, 9, 30), Decimal::ZERO, Decimal::ONE, "")
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::new(-1, 0),
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 3, 18, 0),
                Decimal::new(100, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                "M"
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                "C"
            )
            .is_empty()
    );

    let c1 = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 31),
        Decimal::new(150, 0),
        Decimal::new(10, 0),
        "",
    );
    assert_eq!(c1.len(), 1);
    let CandleEmit::Updated(c1_c) = c1 else {
        panic!("expected Updated");
    };
    assert!(!c1_c.is_closed);
    assert!(
        t_synth
            .apply_quote(
                ny_ts(2026, 7, 2, 9, 31),
                Decimal::new(155, 0),
                Decimal::ONE,
                Decimal::new(155, 0)
            )
            .is_empty()
    );

    let c_vol_only = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 31) + 10,
        Decimal::new(200, 0),
        Decimal::new(5, 0),
        "I",
    );
    assert_eq!(c_vol_only.len(), 1);
    let CandleEmit::Updated(c_vol_only_c) = c_vol_only else {
        panic!("expected Updated");
    };
    assert_eq!(c_vol_only_c.high, Decimal::new(150, 0));
    assert_eq!(c_vol_only_c.volume, Decimal::new(15, 0));

    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(149, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
    assert!(
        t_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 32),
                Decimal::new(160, 0),
                Decimal::ONE,
                "C"
            )
            .is_empty()
    );

    let rolled = t_synth.apply_trade(
        ny_ts(2026, 7, 2, 9, 32),
        Decimal::new(152, 0),
        Decimal::new(4, 0),
        "A",
    );
    assert_eq!(rolled.len(), 2);
    let CandleEmit::Rolled {
        closed: rolled_closed,
        opened: rolled_opened,
    } = rolled
    else {
        panic!("expected Rolled");
    };
    assert!(rolled_closed.is_closed);
    assert_eq!(rolled_closed.volume, Decimal::new(15, 0));
    assert!(!rolled_opened.is_closed);
    assert_eq!(rolled_opened.open, Decimal::new(152, 0));

    let mut bad_tf_synth = CandleSynthesizer::new(TimeFrame::Second1, calendar);
    assert!(
        bad_tf_synth
            .apply_trade(
                ny_ts(2026, 7, 2, 9, 30),
                Decimal::new(100, 0),
                Decimal::ONE,
                ""
            )
            .is_empty()
    );
}

proptest! {
    #[test]
    fn candle_synth_bucket_and_ohlcv_invariants(
        tf_idx in 0usize..4,
        deltas in proptest::collection::vec((0u16..900, 1i64..=10_000, 1i64..=500, 0usize..5), 1..=24),
    ) {
        let tf = match tf_idx {
            0 => TimeFrame::Minute1,
            1 => TimeFrame::Minute5,
            2 => TimeFrame::Minute15,
            _ => TimeFrame::Hour1,
        };
        let cal = MarketCalendar::default();
        let mut synth = CandleSynthesizer::new(tf, cal.clone());
        let base_ts = ny_ts(2026, 7, 2, 9, 30);
        let mut cur_ts = base_ts;
        let max_ts = ny_ts(2026, 7, 2, 15, 59);
        let mut last_bucket: Option<UnixMillis> = None;
        let mut last_closed_open: Option<UnixMillis> = None;
        let mut seen_non_ignored_trade = false;

        for (step, price_cents, qty, kind_idx) in deltas {
            cur_ts = (cur_ts + i64::from(step)).min(max_ts);
            let bucket = bucket_open_time_ms(cur_ts, tf, &cal).unwrap();
            if let Some(prev_b) = last_bucket {
                prop_assert!(bucket >= prev_b);
            }
            last_bucket = Some(bucket);

            let trade_type = match kind_idx {
                0 => "",
                1 => "A",
                2 => "C",
                3 => "I",
                _ => "M",
            };
            if trade_type != "M" {
                seen_non_ignored_trade = true;
            }
            let price = Decimal::new(price_cents, 2);
            let vol = Decimal::from(qty);
            let emitted = synth.apply_trade(cur_ts, price, vol, trade_type);
            for candle in emitted {
                prop_assert!(candle.low <= candle.open && candle.open <= candle.high);
                prop_assert!(candle.low <= candle.close && candle.close <= candle.high);
                prop_assert!(candle.volume >= Decimal::ZERO);
                prop_assert!(candle.quote_volume >= Decimal::ZERO);
                if candle.is_closed {
                    if let Some(prev_closed) = last_closed_open {
                        prop_assert!(candle.open_time > prev_closed);
                    }
                    last_closed_open = Some(candle.open_time);
                }
            }
            if seen_non_ignored_trade {
                prop_assert!(synth.apply_quote(cur_ts, price, vol, price * vol).is_empty());
            }
        }
    }
}

#[tokio::test]
async fn session_profile_validation_and_rate_limiter() {
    let no_detail = UserQuoteProfileResponse::default();
    assert!(UserQuoteProfile::from_proto(no_detail, 1_700_000_000).is_err());

    let mut empty_us = HashMap::new();
    empty_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: Vec::new(),
            warning_msg: "buy us package".to_owned(),
        },
    );
    let err_with_msg = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: empty_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .err()
    .unwrap();
    assert_eq!(
        err_with_msg,
        MarketError::Protocol {
            reason: SmolStr::new_static("buy us package"),
        }
    );

    let mut expired_us = HashMap::new();
    expired_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "OLD".to_owned(),
                name: "Old".to_owned(),
                description: String::new(),
                start: 100,
                end: 200,
            }],
            warning_msg: "   ".to_owned(),
        },
    );
    let err_default_msg = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: expired_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .err()
    .unwrap();
    assert_eq!(
        err_default_msg,
        MarketError::Protocol {
            reason: SmolStr::new_static("no active US market quote package"),
        }
    );

    let mut future_us = HashMap::new();
    future_us.insert(
        "US".to_owned(),
        MarketPackageDetail {
            packages: vec![PackageDetail {
                key: "ACT".to_owned(),
                name: "Active".to_owned(),
                description: String::new(),
                start: 100,
                end: 2_000_000_000,
            }],
            warning_msg: String::new(),
        },
    );
    let ok_profile = UserQuoteProfile::from_proto(
        UserQuoteProfileResponse {
            subscribe_limit: 50,
            history_candlestick_limit: 500,
            rate_limit: vec![
                RateLimit {
                    command: 0,
                    limit: 10,
                    burst: 10,
                },
                RateLimit {
                    command: 19,
                    limit: 0,
                    burst: 5,
                },
                RateLimit {
                    command: 11,
                    limit: 50,
                    burst: 0,
                },
                RateLimit {
                    command: 27,
                    limit: 20,
                    burst: 1,
                },
            ],
            quote_level_detail: Some(UserQuoteLevelDetail {
                by_package_key: HashMap::new(),
                by_market_code: future_us,
            }),
            ..UserQuoteProfileResponse::default()
        },
        1_700_000_000,
    )
    .unwrap();
    assert_eq!(ok_profile.subscribe_limit, 50);
    assert_eq!(ok_profile.history_candlestick_limit, 500);

    let limiter = CommandRateLimiter::from_profile(&[
        RateLimit {
            command: 11,
            limit: 40,
            burst: 1,
        },
        RateLimit {
            command: 14,
            limit: 1,
            burst: 1,
        },
    ]);
    let cancel = CancellationToken::new();
    limiter.acquire(99, &cancel).await.unwrap();
    limiter.acquire(11, &cancel).await.unwrap();
    limiter.acquire(11, &cancel).await.unwrap();

    limiter.acquire(14, &cancel).await.unwrap();
    let cancel_slow = CancellationToken::new();
    let cancel_trigger = cancel_slow.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            cancel_trigger.cancel();
        });
    assert_eq!(
        limiter.acquire(14, &cancel_slow).await,
        Err(MarketError::Cancelled)
    );
}

#[tokio::test]
async fn session_handshake_fault_injection_matrix() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::HandshakeAuthFail));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let base_ep = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_millis(80),
    };
    let key = ListingKey::new(us_route(), "AAPL/USD");

    type ErrPred = fn(&MarketError) -> bool;
    let handshake_cases: &[(WsServerMode, ErrPred)] = &[
        (WsServerMode::HandshakeAuthFail, |e| {
            matches!(e, MarketError::CredentialsRequired(VenueId::Longbridge))
        }),
        (WsServerMode::HandshakeAuthBadProto, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeAuthOverLimit, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileError, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileEmptyUs, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeProfileBadProto, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeBadFrame, |e| {
            matches!(e, MarketError::Protocol { .. })
        }),
        (WsServerMode::HandshakeClosePush, |e| {
            matches!(e, MarketError::Network { .. })
        }),
        (WsServerMode::HandshakeDisconnect, |e| {
            matches!(e, MarketError::Network { .. })
        }),
        (WsServerMode::HandshakeHang, |e| {
            matches!(e, MarketError::Timeout)
        }),
    ];
    for &(mode, pred) in handshake_cases {
        *ws_mode.lock() = mode;
        let adapter = LongbridgeAdapter::with_endpoints(base_ep.clone());
        let err = adapter.ticker(&ctx, key.clone()).await.err().unwrap();
        assert!(pred(&err), "unexpected handshake err");
    }
}

#[tokio::test]
async fn session_connect_auth_transport_and_cancel_paths() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let base_ep = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_millis(120),
    };

    let (ctx_no_secrets, _) = build_context(
        Arc::new(InMemorySecretStore::new()),
        LongbridgeRegion::Global,
    );
    assert_eq!(
        QuoteSession::connect(
            &ctx_no_secrets,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );

    http_state.lock().token_status = StatusCode::UNAUTHORIZED;
    assert_eq!(
        QuoteSession::connect(
            &ctx,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::CredentialsRequired(VenueId::Longbridge))
    );
    http_state.lock().token_status = StatusCode::OK;

    assert!(matches!(
        QuoteSession::connect(
            &ctx,
            &LongbridgeEndpoints {
                ws_origin: SmolStr::new_static(":::bad"),
                ..base_ep.clone()
            },
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);
    assert!(matches!(
        QuoteSession::connect(
            &ctx,
            &LongbridgeEndpoints {
                ws_origin: SmolStr::new(format!("ws://{dead_addr}/v2")),
                ..base_ep.clone()
            },
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await,
        Err(MarketError::Network { .. })
    ));

    let mut raw_ws = ctx
        .transport
        .ws_pool()
        .connect(
            ctx.transport.router(),
            ctx.transport.lifecycle(),
            &longbridge_route_key(),
            base_ep.quote_ws_url().unwrap(),
            http::HeaderMap::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let pre_cancelled_hs = CancellationToken::new();
    pre_cancelled_hs.cancel();
    assert_eq!(
        handshake_rpc(
            &mut raw_ws,
            ControlCommand::CmdAuth as u8,
            1,
            &[],
            Duration::from_secs(1),
            &pre_cancelled_hs,
        )
        .await,
        Err(MarketError::Cancelled)
    );
    raw_ws.close().await;

    *ws_mode.lock() = WsServerMode::HandshakeHang;
    let cancel_hs = CancellationToken::new();
    let cancel_hs_trigger = cancel_hs.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_hs_trigger.cancel();
        });
    assert_eq!(
        QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel_hs)
            .await
            .err(),
        Some(MarketError::Cancelled)
    );

    let (ctx_shut, _) = build_context(populated_secrets("").await, LongbridgeRegion::Global);
    let hub_lc = Arc::clone(ctx_shut.transport.lifecycle());
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            hub_lc.cancel();
        });
    assert_eq!(
        QuoteSession::connect(
            &ctx_shut,
            &base_ep,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .err(),
        Some(MarketError::Cancelled)
    );
}

#[tokio::test]
async fn session_rpc_timeout_cancellation_liveness_and_close_push() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::SlowRateLimitProfile));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let base_ep = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_millis(80),
    };
    let cancel = CancellationToken::new();

    let sess_rl = QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    let empty_req = MultiSecurityRequest::default();
    let _ = sess_rl
        .rpc_proto(
            QuoteCommand::QuerySecurityQuote as u8,
            &MultiSecurityRequest {
                symbol: vec!["AAPL.US".to_owned()],
            },
            &cancel,
        )
        .await
        .unwrap();
    let rl_cancel = CancellationToken::new();
    let rl_cancel_t = rl_cancel.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            rl_cancel_t.cancel();
        });
    assert_eq!(
        sess_rl
            .rpc_proto(
                QuoteCommand::QuerySecurityQuote as u8,
                &empty_req,
                &rl_cancel
            )
            .await,
        Err(MarketError::Cancelled)
    );
    let oversized_req = SecurityRequest {
        symbol: "A".repeat(MAX_BODY_BYTES + 1),
    };
    assert!(matches!(
        sess_rl
            .rpc_proto(
                QuoteCommand::QueryCandlestick as u8,
                &oversized_req,
                &cancel
            )
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));
    sess_rl.close();

    *ws_mode.lock() = WsServerMode::Normal;
    let sess_close_push =
        QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel)
            .await
            .unwrap();
    let (mut rx_push, _g_push) = sess_close_push
        .subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::ClosePushOnRpc;
    assert!(matches!(
        sess_close_push
            .rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &empty_req, &cancel)
            .await,
        Err(MarketError::Network { .. })
    ));
    tokio::time::sleep(Duration::from_millis(20)).await;
    while rx_push.recv().await.is_some() {}
    assert_eq!(
        sess_close_push
            .rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &empty_req, &cancel)
            .await,
        Err(MarketError::ServiceClosed)
    );
    assert!(matches!(
        sess_close_push
            .subscribe_push(
                SmolStr::new_static("AAPL.US"),
                vec![SubType::Quote as i32],
                vec![QuoteCommand::PushQuoteData as u8],
                &cancel,
            )
            .await,
        Err(MarketError::ServiceClosed)
    ));

    *ws_mode.lock() = WsServerMode::Normal;
    let short_live_ep = LongbridgeEndpoints {
        liveness_timeout: Duration::from_millis(60),
        rpc_timeout: Duration::from_millis(200),
        ..base_ep.clone()
    };
    let sess_live =
        QuoteSession::connect(&ctx, &short_live_ep, 1, LongbridgeRegion::Global, &cancel)
            .await
            .unwrap();
    *ws_mode.lock() = WsServerMode::HangOnRpc;
    assert_eq!(
        sess_live
            .rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &empty_req, &cancel)
            .await,
        Err(MarketError::Timeout)
    );

    *ws_mode.lock() = WsServerMode::Normal;
    let sess_rpc_to = QuoteSession::connect(&ctx, &base_ep, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::HangOnRpc;
    assert_eq!(
        sess_rpc_to
            .rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &empty_req, &cancel)
            .await,
        Err(MarketError::Timeout)
    );

    let rpc_cancel = CancellationToken::new();
    let rpc_cancel_trigger = rpc_cancel.clone();
    tokio::runtime::Handle::try_current()
        .unwrap()
        .spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            rpc_cancel_trigger.cancel();
        });
    assert_eq!(
        sess_rpc_to
            .rpc_proto(
                QuoteCommand::QuerySecurityQuote as u8,
                &empty_req,
                &rpc_cancel
            )
            .await,
        Err(MarketError::Cancelled)
    );
    sess_rpc_to.close();
}

#[tokio::test]
async fn session_push_refcounting_subscribe_limit_and_unsubscribe() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::LimitOneSub));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let cancel = CancellationToken::new();

    let sess = QuoteSession::connect(&ctx, &endpoints, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    let (mut rx1, g1) = sess
        .subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    let (_rx2, g2) = sess
        .subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(ws_log.subscribes.lock().len(), 1);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), rx1.recv())
            .await
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        sess.subscribe_push(
            SmolStr::new_static("MSFT.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await,
        Err(MarketError::RateLimited)
    ));

    drop(g1);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(ws_log.unsubscribes.lock().is_empty());

    drop(g2);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(ws_log.unsubscribes.lock().len(), 1);
    sess.close();
}

#[tokio::test]
async fn adapter_capabilities_routes_and_unsupported_endpoints() {
    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let adapter = LongbridgeAdapter::default();

    assert_eq!(adapter.venue_id(), VenueId::Longbridge);
    assert!(adapter.market_feed().is_some());
    assert!(adapter.perp_stats().is_none());
    assert!(adapter.prediction_feed().is_none());
    assert!(adapter.hyperliquid_wallet().is_none());
    assert_eq!(adapter.supported_timeframes(&us_route()).unwrap().len(), 18);
    assert_eq!(
        adapter.supported_adjustments(&us_route()).unwrap(),
        vec![Adjustment::None, Adjustment::Forward]
    );
    assert_eq!(adapter.order_book_depth(&us_route()).unwrap(), 10);

    let wrong_route = VenueRoute::new_static(VenueId::Longbridge, "hk");
    assert!(adapter.supported_timeframes(&wrong_route).is_err());
    assert!(adapter.supported_adjustments(&wrong_route).is_err());
    assert!(adapter.order_book_depth(&wrong_route).is_err());

    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    assert_eq!(
        adapter.load_catalog(&ctx, &pre_cancel).await.err(),
        Some(MarketError::Cancelled)
    );

    assert_eq!(
        adapter.subscribe_force_orders(&ctx, us_route()).await.err(),
        Some(MarketError::unsupported_capability(
            us_route(),
            CapabilityId::ForceOrder,
        ))
    );
    assert_eq!(
        adapter.all_tickers(&ctx, us_route()).await.err(),
        Some(MarketError::unsupported_capability(
            us_route(),
            CapabilityId::AllTickers,
        ))
    );

    let bad_route_key = ListingKey::new(wrong_route, "AAPL/USD");
    let bad_sym_key = ListingKey::new(us_route(), "AAPL");
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: ListingKey::new(us_route(), "AAPL/USD"),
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
            .candles(
                &ctx,
                CandleQuery {
                    listing: bad_route_key.clone(),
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
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: bad_sym_key,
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
    assert!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: ListingKey::new(us_route(), "AAPL/USD"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: Some(UnixMillis::new(i64::MAX).unwrap()),
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                ListingKey::new(us_route(), "AAPL/USD"),
                TimeFrame::Second1,
                Adjustment::None,
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_candles(
                &ctx,
                bad_route_key.clone(),
                TimeFrame::Minute1,
                Adjustment::None
            )
            .await
            .is_err()
    );
    assert!(
        adapter
            .order_book(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_order_book(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .trades(&ctx, bad_route_key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        adapter
            .subscribe_trades(&ctx, bad_route_key.clone())
            .await
            .is_err()
    );
    assert!(adapter.ticker(&ctx, bad_route_key.clone()).await.is_err());
    assert!(adapter.subscribe_ticker(&ctx, bad_route_key).await.is_err());
}

#[tokio::test]
async fn adapter_candles_query_modes_and_error_paths() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let latest = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Minute1,
                adjustment: Adjustment::None,
                start: None,
                end: None,
                limit: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(latest.len(), 2);
    assert_eq!(latest[0].quote_volume, Decimal::ZERO);
    assert_eq!(latest[1].close, Decimal::new(1035, 1));
    assert_eq!(
        ws_log
            .last_candlestick_req
            .lock()
            .as_ref()
            .unwrap()
            .trade_session,
        100
    );

    assert_eq!(
        adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: ListingKey::new(us_route(), "RATELIMIT/USD"),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::RateLimited)
    );

    let t_end = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 36)).unwrap();
    let hist_back = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Minute5,
                adjustment: Adjustment::Forward,
                start: None,
                end: Some(t_end),
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist_back.len(), 2);
    let back_req = ws_log.last_history_req.lock().clone().unwrap();
    assert_eq!(
        back_req.query_type,
        HistoryCandlestickQueryType::QueryByOffset as i32
    );
    assert_eq!(back_req.adjust_type, AdjustType::ForwardAdjust as i32);
    let back_off = back_req.offset_request.unwrap();
    assert_eq!(back_off.direction, Direction::Backward as i32);
    assert_eq!(back_off.date, "20260702");
    assert_eq!(back_off.minute, "0936");

    let t_start = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 31)).unwrap();
    let hist_fwd = adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Day1,
                adjustment: Adjustment::None,
                start: Some(t_start),
                end: None,
                limit: 10,
            },
        )
        .await
        .unwrap();
    assert_eq!(hist_fwd.len(), 1);
    let fwd_off = ws_log
        .last_history_req
        .lock()
        .clone()
        .unwrap()
        .offset_request
        .unwrap();
    assert_eq!(fwd_off.direction, Direction::Forward as i32);
    assert_eq!(fwd_off.minute, "");

    *ws_mode.lock() = WsServerMode::ZeroHistoryLimit;
    let zero_lim_adapter = LongbridgeAdapter::with_endpoints(endpoints);
    assert!(
        zero_lim_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await
            .is_ok()
    );
    let _unlimited_sub = zero_lim_adapter.subscribe_ticker(&ctx, key).await.unwrap();
}

#[tokio::test]
async fn adapter_order_book_trades_and_ticker_queries() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let book_limited = adapter.order_book(&ctx, key.clone(), 1).await.unwrap();
    assert_eq!(book_limited.listing, key);
    assert_eq!(book_limited.bids.len(), 1);
    assert_eq!(book_limited.asks.len(), 1);
    let book_all = adapter.order_book(&ctx, key.clone(), 0).await.unwrap();
    assert_eq!(book_all.bids.len(), 2);

    let trades = adapter.trades(&ctx, key.clone(), 10).await.unwrap();
    assert_eq!(trades.len(), 2);
    assert_eq!(trades[0].side, TradeSide::Buy);
    assert_eq!(trades[1].side, TradeSide::Sell);

    let ticker_reg = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ticker_reg.listing, key);
    assert_eq!(ticker_reg.last, Decimal::new(15050, 2));
    assert_eq!(ticker_reg.open, Decimal::new(15000, 2));

    let _ = adapter
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    let ticker_cached = adapter.ticker(&ctx, key).await.unwrap();
    assert_eq!(ticker_cached.last, Decimal::new(15050, 2));

    let ticker_ext = adapter
        .ticker(&ctx, ListingKey::new(us_route(), "EXT/USD"))
        .await
        .unwrap();
    assert_eq!(ticker_ext.last, Decimal::new(15300, 2));
    assert_eq!(ticker_ext.open, Decimal::new(14800, 2));

    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(us_route(), "MISSING/USD"))
            .await,
        Err(MarketError::ListingNotFound(_))
    ));
    assert!(matches!(
        adapter
            .ticker(&ctx, ListingKey::new(us_route(), "BADQUOTE/USD"))
            .await,
        Err(MarketError::Protocol { .. })
    ));
}

#[test]
fn adapter_proto_field_parser_edge_cases() {
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let good_ts = ny_ts(2026, 7, 2, 10, 0);

    assert!(
        parse_candlestick(
            &Candlestick {
                timestamp: -1,
                ..Candlestick::default()
            },
            None,
        )
        .is_none()
    );
    assert!(
        parse_candlestick(
            &Candlestick {
                timestamp: good_ts,
                open: "10".to_owned(),
                high: "bad".to_owned(),
                low: "9".to_owned(),
                close: "10".to_owned(),
                ..Candlestick::default()
            },
            None,
        )
        .is_none()
    );
    assert!(
        parse_candlestick(
            &Candlestick {
                timestamp: good_ts,
                open: "10".to_owned(),
                high: "11".to_owned(),
                low: "bad".to_owned(),
                close: "10".to_owned(),
                ..Candlestick::default()
            },
            None,
        )
        .is_none()
    );
    assert!(
        parse_candlestick(
            &Candlestick {
                timestamp: good_ts,
                open: "10".to_owned(),
                high: "11".to_owned(),
                low: "9".to_owned(),
                close: "bad".to_owned(),
                ..Candlestick::default()
            },
            None,
        )
        .is_none()
    );
    assert!(
        parse_trade(
            &Trade {
                timestamp: -1,
                volume: 1,
                price: "10".to_owned(),
                ..Trade::default()
            },
            1
        )
        .is_none()
    );
    assert!(
        parse_trade(
            &Trade {
                timestamp: good_ts,
                volume: 1,
                price: "bad".to_owned(),
                ..Trade::default()
            },
            1
        )
        .is_none()
    );
    assert!(
        parse_security_quote(
            key.clone(),
            &SecurityQuote {
                timestamp: -1,
                last_done: "10".to_owned(),
                ..SecurityQuote::default()
            }
        )
        .is_none()
    );
    assert!(
        parse_push_quote(
            key.clone(),
            &PushQuote {
                timestamp: -1,
                last_done: "10".to_owned(),
                ..PushQuote::default()
            }
        )
        .is_none()
    );
    assert!(
        parse_push_quote(
            key,
            &PushQuote {
                timestamp: good_ts,
                last_done: "bad".to_owned(),
                ..PushQuote::default()
            }
        )
        .is_none()
    );
}

#[tokio::test]
async fn adapter_streaming_candles_book_trades_and_ticker() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(45),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let mut candle_stream = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let c_first = next_item(&mut candle_stream).await;
    assert_eq!(c_first.open, Decimal::new(15100, 2));
    let c_trade = next_item(&mut candle_stream).await;
    assert_eq!(c_trade.close, Decimal::new(15120, 2));
    let c_closed = next_item(&mut candle_stream).await;
    assert!(c_closed.is_closed);
    let c_next = next_item(&mut candle_stream).await;
    assert_eq!(c_next.open, Decimal::new(15200, 2));

    let candle_stream_2 = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute5, Adjustment::Forward)
        .await
        .unwrap();
    assert_eq!(ws_log.trade_day_calls.load(Ordering::SeqCst), 1);

    let mut depth_stream = adapter.subscribe_order_book(&ctx, key, 5).await.unwrap();
    let depth_upd = next_item(&mut depth_stream).await;
    assert!(depth_upd.is_snapshot);
    assert_eq!(depth_upd.first_sequence, 33);
    assert_eq!(depth_upd.bids.len(), 1);
    assert_eq!(depth_upd.asks.len(), 1);

    let mut trade_stream = adapter
        .subscribe_trades(&ctx, ListingKey::new(us_route(), "MSFT/USD"))
        .await
        .unwrap();
    let tr1 = next_item(&mut trade_stream).await;
    assert_eq!(tr1.side, TradeSide::Buy);
    let tr2 = next_item(&mut trade_stream).await;
    assert_eq!(tr2.side, TradeSide::Sell);

    let nvda_key = ListingKey::new(us_route(), "NVDA/USD");
    let mut ticker_stream = adapter
        .subscribe_ticker(&ctx, nvda_key.clone())
        .await
        .unwrap();
    let tk1 = next_item(&mut ticker_stream).await;
    assert_eq!(tk1.listing, nvda_key);
    assert_eq!(tk1.monotonic_id, Some(11));
    assert_eq!(tk1.last, Decimal::new(15100, 2));

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(ws_log.heartbeats.load(Ordering::SeqCst) >= 1);

    drop(candle_stream);
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(candle_stream_2);
    drop(depth_stream);
    drop(trade_stream);
    drop(ticker_stream);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!ws_log.unsubscribes.lock().is_empty());
}

#[tokio::test]
async fn adapter_stream_cancellation_and_disconnect_propagation() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_millis(500),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let adapter_disc = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let mut s_candles = adapter_disc
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut s_book = adapter_disc
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let mut s_trades = adapter_disc
        .subscribe_trades(&ctx, key.clone())
        .await
        .unwrap();
    let mut s_ticker = adapter_disc
        .subscribe_ticker(&ctx, key.clone())
        .await
        .unwrap();

    *ws_mode.lock() = WsServerMode::DisconnectOnRpc;
    assert!(matches!(
        adapter_disc.ticker(&ctx, key.clone()).await,
        Err(MarketError::Network { .. })
    ));
    for stream_closed in [
        wait_closed(&mut s_candles).await,
        wait_closed(&mut s_book).await,
        wait_closed(&mut s_trades).await,
        wait_closed(&mut s_ticker).await,
    ] {
        assert_eq!(stream_closed, StreamCloseReason::Disconnected);
    }

    *ws_mode.lock() = WsServerMode::Normal;
    let (ctx_cancel, _) = build_context(populated_secrets("").await, LongbridgeRegion::Global);
    let adapter_cancel = LongbridgeAdapter::with_endpoints(endpoints);
    let mut c_candles = adapter_cancel
        .subscribe_candles(
            &ctx_cancel,
            key.clone(),
            TimeFrame::Minute1,
            Adjustment::None,
        )
        .await
        .unwrap();
    let mut c_book = adapter_cancel
        .subscribe_order_book(&ctx_cancel, key.clone(), 5)
        .await
        .unwrap();
    let mut c_trades = adapter_cancel
        .subscribe_trades(&ctx_cancel, key.clone())
        .await
        .unwrap();
    let mut c_ticker = adapter_cancel
        .subscribe_ticker(&ctx_cancel, key)
        .await
        .unwrap();
    c_candles.cancel();
    c_book.cancel();
    c_trades.cancel();
    c_ticker.cancel();
    for stream_closed in [
        wait_closed(&mut c_candles).await,
        wait_closed(&mut c_book).await,
        wait_closed(&mut c_trades).await,
        wait_closed(&mut c_ticker).await,
    ] {
        assert_eq!(stream_closed, StreamCloseReason::Cancelled);
    }
}

#[tokio::test]
async fn adapter_session_reconnect_on_config_and_route_changes() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;
    let (proxy_addr, proxy_connects, proxy_cancel) = spawn_http_connect_proxy().await;

    let secrets = populated_secrets("").await;
    let sys = Arc::new(StubSysProxy::new(1, ResolvedProxy::Direct));
    let initial_table = ProxyTable::default().with_override(
        longbridge_route_key(),
        ProxyRule::Http(ProxyEndpoint {
            host: SmolStr::new_static("127.0.0.1"),
            port: proxy_addr.port(),
            auth: None,
        }),
    );
    let (ctx, venues_tx) =
        build_context_with_proxy(secrets, LongbridgeRegion::Global, initial_table, sys);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let _ = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);
    assert!(proxy_connects.load(Ordering::Acquire) >= 1);

    let _ = venues_tx.send(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: LongbridgeRegion::China,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 2,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let _ = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 2);

    let outcome = ctx.transport.router().update_table(ProxyTable::default());
    assert!(outcome.changed);
    let _ = adapter.ticker(&ctx, key).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 3);
    proxy_cancel.cancel();
}

#[tokio::test]
async fn adapter_calendar_cache_and_rpc_error_matrix() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::CorruptRpcResponses));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let t_end = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 36)).unwrap();

    let corrupt_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    assert!(matches!(
        corrupt_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 5,
                },
            )
            .await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        corrupt_adapter.order_book(&ctx, key.clone(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        corrupt_adapter.trades(&ctx, key.clone(), 5).await,
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        corrupt_adapter.ticker(&ctx, key.clone()).await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::ErrorOnRpc;
    let err_rpc_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    assert!(
        err_rpc_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute5,
                    adjustment: Adjustment::None,
                    start: None,
                    end: Some(t_end),
                    limit: 5,
                },
            )
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .order_book(&ctx, key.clone(), 5)
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_order_book(&ctx, key.clone(), 5)
            .await
            .is_err()
    );
    assert!(err_rpc_adapter.trades(&ctx, key.clone(), 5).await.is_err());
    assert!(
        err_rpc_adapter
            .subscribe_trades(&ctx, key.clone())
            .await
            .is_err()
    );
    assert!(
        err_rpc_adapter
            .subscribe_ticker(&ctx, key.clone())
            .await
            .is_err()
    );

    let err_sub_candles_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    *ws_mode.lock() = WsServerMode::Normal;
    let _seed_cal = err_sub_candles_adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    *ws_mode.lock() = WsServerMode::ErrorOnRpc;
    assert!(
        err_sub_candles_adapter
            .subscribe_candles(
                &ctx,
                ListingKey::new(us_route(), "GOOG/USD"),
                TimeFrame::Minute1,
                Adjustment::None,
            )
            .await
            .is_err()
    );

    *ws_mode.lock() = WsServerMode::CorruptCalendar;
    let bad_cal_adapter = LongbridgeAdapter::with_endpoints(endpoints);
    assert!(matches!(
        bad_cal_adapter
            .subscribe_candles(&ctx, key, TimeFrame::Minute1, Adjustment::None)
            .await,
        Err(MarketError::Protocol { .. })
    ));
}

#[tokio::test]
async fn adapter_disconnect_clears_session_calendar_catalog_metrics_and_blocks_stale_connects() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        ..TransportPolicy::default()
    }));
    let (_tx, venues_config) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: LongbridgeRegion::Global,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let hub_adapter = Arc::new(LongbridgeAdapter::with_endpoints(endpoints.clone()));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_config,
        secrets.clone(),
        vec![Arc::clone(&hub_adapter) as Arc<dyn VenueAdapter>],
        ReconnectPolicy::default(),
    );
    let metrics_rx = hub.subscribe_ws_metrics();

    hub.load(VenueId::Longbridge).await.unwrap();
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let mut candle_stream = hub
        .subscribe_candles(key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);
    assert_eq!(ws_log.trade_day_calls.load(Ordering::SeqCst), 1);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    hub.disconnect(VenueId::Longbridge).await;
    assert!(!hub.is_loaded(VenueId::Longbridge));
    assert_eq!(
        hub.venue_state(VenueId::Longbridge),
        VenueLoadState::Unloaded
    );
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    assert!(matches!(
        hub.ticker(key.clone()).await,
        Err(MarketError::VenueNotLoaded(VenueId::Longbridge))
    ));
    let close_reason = wait_closed(&mut candle_stream).await;
    assert!(matches!(
        close_reason,
        StreamCloseReason::Disconnected | StreamCloseReason::Cancelled
    ));

    hub.load(VenueId::Longbridge).await.unwrap();
    let _candle_stream_2 = hub
        .subscribe_candles(key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 2);
    assert_eq!(ws_log.trade_day_calls.load(Ordering::SeqCst), 2);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let direct_metrics_rx = ctx.ws_pool.subscribe_metrics();
    let direct = Arc::new(LongbridgeAdapter::with_endpoints(endpoints.clone()));
    direct.disconnect();

    let _ = direct
        .load_catalog(&ctx, &CancellationToken::new())
        .await
        .unwrap();
    let _s1 = direct
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    assert!(
        direct_metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    let connects_before_direct_disc = ws_log.connect_count.load(Ordering::SeqCst);
    let cal_before_direct_disc = ws_log.trade_day_calls.load(Ordering::SeqCst);

    direct.disconnect();
    assert!(
        !direct_metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    let _s2 = direct
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    assert_eq!(
        ws_log.connect_count.load(Ordering::SeqCst),
        connects_before_direct_disc + 1
    );
    assert_eq!(
        ws_log.trade_day_calls.load(Ordering::SeqCst),
        cal_before_direct_disc + 1
    );

    direct.disconnect();
    let coalesced_1 = direct.ticker(&ctx, key.clone());
    let coalesced_2 = direct.ticker(&ctx, key.clone());
    let (r1, r2) = tokio::join!(coalesced_1, coalesced_2);
    r1.unwrap();
    r2.unwrap();
    assert_eq!(
        ws_log.connect_count.load(Ordering::SeqCst),
        connects_before_direct_disc + 2
    );

    direct.disconnect();
    let (stale_epoch, stale_adapter_cancel) = direct.current_epoch_and_token();
    let fresh_session = QuoteSession::connect(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    direct.disconnect();
    assert_eq!(
        direct
            .commit_session(
                &ctx,
                stale_epoch,
                &stale_adapter_cancel,
                &CancellationToken::new(),
                Arc::clone(&fresh_session),
            )
            .err(),
        Some(MarketError::Cancelled)
    );
    assert!(fresh_session.is_closed());

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        QuoteSession::connect(
            &ctx,
            &endpoints,
            1,
            LongbridgeRegion::Global,
            &pre_cancelled
        )
        .await
        .err(),
        Some(MarketError::Cancelled)
    );

    *ws_mode.lock() = WsServerMode::HandshakeHang;
    let connects_before_hang = ws_log.connect_count.load(Ordering::SeqCst);
    let race_adapter = Arc::new(LongbridgeAdapter::with_endpoints(endpoints.clone()));
    let race_adapter_task = Arc::clone(&race_adapter);
    let race_ctx = ctx.clone();
    let race_key = key.clone();
    let handle = tokio::spawn(async move { race_adapter_task.ticker(&race_ctx, race_key).await });
    let hang_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < hang_deadline {
        if ws_log.connect_count.load(Ordering::SeqCst) > connects_before_hang {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    race_adapter.disconnect();
    assert_eq!(handle.await.unwrap(), Err(MarketError::Cancelled));

    *ws_mode.lock() = WsServerMode::Normal;
    let connects_after_hang = ws_log.connect_count.load(Ordering::SeqCst);
    assert!(race_adapter.ticker(&ctx, key.clone()).await.is_ok());
    assert_eq!(
        ws_log.connect_count.load(Ordering::SeqCst),
        connects_after_hang + 1
    );

    let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let (req_seen_tx, req_seen_rx) = tokio::sync::oneshot::channel::<()>();
    let req_seen_tx = Arc::new(Mutex::new(Some(req_seen_tx)));
    tokio::spawn(async move {
        if let Ok((stream, _)) = slow_listener.accept().await {
            if let Some(tx) = req_seen_tx.lock().take() {
                let _ = tx.send(());
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(stream);
        }
    });
    let slow_ep = LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new(format!("http://{slow_addr}/nasdaqlisted.txt")),
        ..endpoints.clone()
    };
    let slow_adapter = Arc::new(LongbridgeAdapter::with_endpoints(slow_ep));
    let slow_adapter_task = Arc::clone(&slow_adapter);
    let slow_ctx = ctx.clone();
    let load_task = tokio::spawn(async move {
        let cancel = CancellationToken::new();
        slow_adapter_task.load_catalog(&slow_ctx, &cancel).await
    });
    let _ = req_seen_rx.await;
    slow_adapter.disconnect();
    assert_eq!(load_task.await.unwrap().err(), Some(MarketError::Cancelled));

    let cancel_catalog = CancellationToken::new();
    let cancel_catalog_trigger = cancel_catalog.clone();
    let slow_listener_2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr_2 = slow_listener_2.local_addr().unwrap();
    let (req_seen_tx_2, req_seen_rx_2) = tokio::sync::oneshot::channel::<()>();
    let req_seen_tx_2 = Arc::new(Mutex::new(Some(req_seen_tx_2)));
    tokio::spawn(async move {
        if let Ok((stream, _)) = slow_listener_2.accept().await {
            if let Some(tx) = req_seen_tx_2.lock().take() {
                let _ = tx.send(());
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(stream);
        }
    });
    let slow_adapter_2 = Arc::new(LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        nasdaq_listed_url: SmolStr::new(format!("http://{slow_addr_2}/nasdaqlisted.txt")),
        ..endpoints
    }));
    let slow_ctx_2 = ctx.clone();
    let load_task_2 = tokio::spawn(async move {
        slow_adapter_2
            .load_catalog(&slow_ctx_2, &cancel_catalog)
            .await
    });
    let _ = req_seen_rx_2.await;
    cancel_catalog_trigger.cancel();
    assert_eq!(
        load_task_2.await.unwrap().err(),
        Some(MarketError::Cancelled)
    );
}

#[tokio::test]
async fn adapter_concurrent_prepare_session_vs_disconnect_storm() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = Arc::new(LongbridgeAdapter::with_endpoints(endpoints));
    let metrics_rx = ctx.ws_pool.subscribe_metrics();
    let key = ListingKey::new(us_route(), "AAPL/USD");

    for _round in 0..10 {
        let mut tasks = Vec::new();
        for worker in 0..6usize {
            let ad = Arc::clone(&adapter);
            let ctx_w = ctx.clone();
            let key_w = key.clone();
            tasks.push(tokio::spawn(async move {
                match worker % 3 {
                    0 => {
                        let _ = ad.ticker(&ctx_w, key_w).await;
                    }
                    1 => {
                        let _ = ad
                            .subscribe_candles(&ctx_w, key_w, TimeFrame::Minute1, Adjustment::None)
                            .await;
                    }
                    _ => {
                        tokio::task::yield_now().await;
                        ad.disconnect();
                    }
                }
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
    }

    adapter.disconnect();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    let quote = adapter.ticker(&ctx, key).await.unwrap();
    assert_eq!(quote.last, Decimal::new(15050, 2));
    adapter.disconnect();
}

#[tokio::test]
async fn adapter_probe_target_respects_region_overrides_and_invalid_urls() {
    let secrets = populated_secrets("").await;
    let (ctx, venues_tx) = build_context(secrets, LongbridgeRegion::Global);
    let adapter = LongbridgeAdapter::new();

    let global_target = adapter.probe_target(&ctx).unwrap();
    assert_eq!(
        global_target,
        VenueProbeTarget {
            route_key: longbridge_route_key(),
            url: Url::parse("wss://openapi-quote.longbridge.com/v2").unwrap(),
            label: SmolStr::new_static("Longbridge"),
            short_label: SmolStr::new_static("LB"),
        }
    );

    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                longbridge_region: LongbridgeRegion::China,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
                ..VenueSettings::default()
            },
            generation: 2,
            longbridge_credentials_generation: 1,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    let china_target = adapter.probe_target(&ctx).unwrap();
    assert_eq!(
        china_target.url,
        Url::parse("wss://openapi-quote.longbridge.cn/v2").unwrap()
    );

    let custom_ep = LongbridgeEndpoints {
        ws_origin: SmolStr::new_static("ws://127.0.0.1:9999/v2"),
        ..LongbridgeEndpoints::for_region(LongbridgeRegion::Global)
    };
    let custom_adapter = LongbridgeAdapter::with_endpoints(custom_ep.clone());
    assert_eq!(
        custom_adapter.probe_target(&ctx).unwrap().url,
        Url::parse("ws://127.0.0.1:9999/v2").unwrap()
    );

    let bad_adapter = LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        ws_origin: SmolStr::new_static(":::bad"),
        ..custom_ep
    });
    assert_eq!(bad_adapter.probe_target(&ctx), None);
}

async fn run_handshake_on_ws(ws: &mut yawc::HttpWebSocket) -> bool {
    let mut authed = false;
    while let Some(frame) = ws.next().await {
        if frame.opcode() == OpCode::Close {
            return false;
        }
        if frame.opcode() != OpCode::Binary {
            continue;
        }
        let Ok(DecodedFrame::Request {
            cmd, req_id, body, ..
        }) = decode_frame(&frame.into_payload())
        else {
            continue;
        };
        if cmd == ControlCommand::CmdAuth as u8 {
            let _ = AuthRequest::decode(body).unwrap();
            let out = AuthResponse {
                session_id: "rtt-sess".to_owned(),
                expires: 2_000_000_000,
                limit: 2,
                online: 1,
            };
            let resp = encode_response_frame(0, cmd, req_id, 0, &out.encode_to_vec());
            if ws.send(Frame::binary(resp)).await.is_err() {
                return false;
            }
            authed = true;
        } else if authed && cmd == QuoteCommand::QueryUserQuoteProfile as u8 {
            let _ = UserQuoteProfileRequest::decode(body).unwrap();
            let prof = active_us_profile(50, 500, Vec::new());
            let resp = encode_response_frame(0, cmd, req_id, 0, &prof.encode_to_vec());
            return ws.send(Frame::binary(resp)).await.is_ok();
        }
    }
    false
}

#[tokio::test]
async fn session_anti_double_pong_and_t0_rtt_without_heartbeat() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;

    let pong_payloads: Arc<Mutex<Vec<Bytes>>> = Arc::new(Mutex::new(Vec::new()));
    let heartbeats = Arc::new(AtomicU32::new(0));
    let shutdown = CancellationToken::new();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let pong_payloads_srv = Arc::clone(&pong_payloads);
    let heartbeats_srv = Arc::clone(&heartbeats);
    let shutdown_srv = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        break;
                    };
                    let pongs = Arc::clone(&pong_payloads_srv);
                    let hbs = Arc::clone(&heartbeats_srv);
                    let cancel = shutdown_srv.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |mut req: Request<Incoming>| {
                                    let pongs = Arc::clone(&pongs);
                                    let hbs = Arc::clone(&hbs);
                                    let cancel = cancel.clone();
                                    async move {
                                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                        tokio::spawn(async move {
                                            let Ok(mut ws) = fut.await else {
                                                return;
                                            };
                                            if !run_handshake_on_ws(&mut ws).await {
                                                return;
                                            }
                                            let _ = ws
                                                .send(Frame::ping(Bytes::from_static(b"srv-ping-1")))
                                                .await;
                                            let _ = ws.send(Frame::text("note")).await;
                                            loop {
                                                tokio::select! {
                                                    biased;
                                                    _ = cancel.cancelled() => break,
                                                    next = ws.next() => {
                                                        let Some(frame) = next else {
                                                            break;
                                                        };
                                                        match frame.opcode() {
                                                            OpCode::Pong => {
                                                                pongs.lock().push(frame.into_payload());
                                                            }
                                                            OpCode::Close => break,
                                                            OpCode::Binary => {
                                                                if let Ok(DecodedFrame::Request { cmd, req_id, .. }) =
                                                                    decode_frame(&frame.into_payload())
                                                                    && cmd == ControlCommand::CmdHeartbeat as u8
                                                                {
                                                                    hbs.fetch_add(1, Ordering::SeqCst);
                                                                    let ack = encode_response_frame(0, cmd, req_id, 0, &[]);
                                                                    let _ = ws.send(Frame::binary(ack)).await;
                                                                }
                                                            }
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
            }
        }
    });

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let mut metrics_rx = ctx.ws_pool.subscribe_metrics();
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let cancel = CancellationToken::new();
    let rtt_cfg = WsRttConfig {
        initial_delay: Duration::ZERO,
        probe_interval: Duration::from_secs(60),
        jitter_pct: 0,
        pong_timeout: Duration::from_secs(2),
        ..WsRttConfig::market_default()
    };

    let session = QuoteSession::connect_with_rtt(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        rtt_cfg,
        &cancel,
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let ready = metrics_rx.borrow_and_update().iter().any(|m| {
                m.id.as_str() == LONGBRIDGE_METRIC_ID
                    && m.kind == WsMetricKind::ActiveStream
                    && m.state == WsConnectionState::Connected
                    && m.rtt_ms.is_some_and(|ms| ms < 500)
            });
            if ready && !pong_payloads.lock().is_empty() {
                break;
            }
            if metrics_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        pong_payloads.lock().as_slice(),
        &[Bytes::from_static(b"srv-ping-1")]
    );
    assert_eq!(heartbeats.load(Ordering::SeqCst), 0);

    session.close();
    shutdown.cancel();
}

#[derive(Clone, Copy)]
enum RttFaultMode {
    DropPingWhileStreaming,
    SilentAfterHandshake,
    PongOnceThenSilent,
}

#[tokio::test]
async fn session_fallback_prober_dead_connection_and_stale_expiry() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;

    let mode = Arc::new(Mutex::new(RttFaultMode::DropPingWhileStreaming));
    let head_count = Arc::new(AtomicU32::new(0));
    let head_fail = Arc::new(AtomicBool::new(true));
    let shutdown = CancellationToken::new();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let mode_srv = Arc::clone(&mode);
    let head_count_srv = Arc::clone(&head_count);
    let head_fail_srv = Arc::clone(&head_fail);
    let shutdown_srv = shutdown.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_srv.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        break;
                    };
                    let mode = Arc::clone(&mode_srv);
                    let head_count = Arc::clone(&head_count_srv);
                    let head_fail = Arc::clone(&head_fail_srv);
                    let cancel = shutdown_srv.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let _ = http1::Builder::new()
                            .serve_connection(
                                io,
                                service_fn(move |mut req: Request<Incoming>| {
                                    let mode = Arc::clone(&mode);
                                    let head_count = Arc::clone(&head_count);
                                    let head_fail = Arc::clone(&head_fail);
                                    let cancel = cancel.clone();
                                    async move {
                                        if req.method() == Method::HEAD {
                                            head_count.fetch_add(1, Ordering::SeqCst);
                                            tokio::time::sleep(Duration::from_millis(12)).await;
                                            if head_fail.load(Ordering::Acquire) {
                                                return Err(std::io::Error::other(
                                                    "forced head probe error",
                                                ));
                                            }
                                            return Ok::<_, std::io::Error>(Response::new(
                                                String::new(),
                                            ));
                                        }
                                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                        let cur_mode = *mode.lock();
                                        tokio::spawn(async move {
                                            let Ok(mut ws) = fut.await else {
                                                return;
                                            };
                                            if !run_handshake_on_ws(&mut ws).await {
                                                return;
                                            }
                                            match cur_mode {
                                                RttFaultMode::DropPingWhileStreaming => {
                                                    let mut interval = tokio::time::interval(
                                                        Duration::from_millis(8),
                                                    );
                                                    let push = encode_push_frame(
                                                        0,
                                                        QuoteCommand::PushQuoteData as u8,
                                                        &[],
                                                    );
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = cancel.cancelled() => break,
                                                            _ = interval.tick() => {
                                                                if ws.send(Frame::binary(push.clone())).await.is_err() {
                                                                    break;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                RttFaultMode::SilentAfterHandshake => {
                                                    cancel.cancelled().await;
                                                }
                                                RttFaultMode::PongOnceThenSilent => {
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = cancel.cancelled() => return,
                                                            next = ws.next() => {
                                                                match next {
                                                                    Some(frame) if frame.opcode() == OpCode::Ping => {
                                                                        let _ = ws.send(Frame::text("ok")).await;
                                                                        break;
                                                                    }
                                                                    Some(frame) if frame.opcode() == OpCode::Close => return,
                                                                    Some(_) => {}
                                                                    None => return,
                                                                }
                                                            }
                                                        }
                                                    }
                                                    cancel.cancelled().await;
                                                }
                                            }
                                        });
                                        Ok::<_, std::io::Error>(resp.map(|_| String::new()))
                                    }
                                }),
                            )
                            .with_upgrades()
                            .await;
                    });
                }
            }
        }
    });

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let mut metrics_rx = ctx.ws_pool.subscribe_metrics();
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(10),
        rpc_timeout: Duration::from_secs(10),
    };
    let cancel = CancellationToken::new();

    let fallback_cfg = WsRttConfig {
        initial_delay: Duration::ZERO,
        probe_interval: Duration::from_millis(20),
        jitter_pct: 0,
        pong_timeout: Duration::from_millis(35),
        unsupported_threshold: 2,
        stale_after: Duration::from_secs(10),
        fallback_interval: Duration::from_millis(30),
        strict_rfc6455_liveness: false,
    };
    let sess_fb = QuoteSession::connect_with_rtt(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        fallback_cfg,
        &cancel,
    )
    .await
    .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while head_count.load(Ordering::SeqCst) < 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(
        metrics_rx
            .borrow_and_update()
            .iter()
            .find(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
            .and_then(|m| m.rtt_ms),
        None
    );

    head_fail.store(false, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if metrics_rx.borrow_and_update().iter().any(|m| {
                m.id.as_str() == LONGBRIDGE_METRIC_ID
                    && m.kind == WsMetricKind::ActiveStream
                    && m.state == WsConnectionState::Connected
                    && m.rtt_ms.is_some()
            }) {
                break;
            }
            if metrics_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();
    sess_fb.close();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !metrics_rx
                .borrow_and_update()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
            {
                break;
            }
            if metrics_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();

    *mode.lock() = RttFaultMode::SilentAfterHandshake;
    let dead_cfg = WsRttConfig {
        initial_delay: Duration::ZERO,
        probe_interval: Duration::from_millis(25),
        jitter_pct: 0,
        pong_timeout: Duration::from_millis(45),
        unsupported_threshold: 2,
        stale_after: Duration::from_secs(10),
        fallback_interval: Duration::from_millis(50),
        strict_rfc6455_liveness: false,
    };
    let sess_dead = QuoteSession::connect_with_rtt(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        dead_cfg,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        sess_dead
            .rpc_proto(
                QuoteCommand::QuerySecurityQuote as u8,
                &MultiSecurityRequest::default(),
                &cancel
            )
            .await,
        Err(MarketError::Timeout)
    );
    sess_dead.close();

    *mode.lock() = RttFaultMode::PongOnceThenSilent;
    let stale_cfg = WsRttConfig {
        initial_delay: Duration::ZERO,
        probe_interval: Duration::from_millis(250),
        jitter_pct: 0,
        pong_timeout: Duration::from_millis(200),
        unsupported_threshold: 2,
        stale_after: Duration::from_millis(60),
        fallback_interval: Duration::from_millis(250),
        strict_rfc6455_liveness: false,
    };
    let sess_stale = QuoteSession::connect_with_rtt(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        stale_cfg,
        &cancel,
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if metrics_rx
                .borrow_and_update()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID && m.rtt_ms.is_some())
            {
                break;
            }
            if metrics_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if metrics_rx
                .borrow_and_update()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID && m.rtt_ms.is_none())
            {
                break;
            }
            if metrics_rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();

    sess_stale.close();
    shutdown.cancel();
}

#[test]
fn session_decode_close_reason_variants() {
    assert_eq!(
        decode_close_reason(u8::MAX),
        StreamCloseReason::Disconnected
    );
    assert_eq!(
        decode_close_reason(StreamCloseReason::RouteChanged as u8),
        StreamCloseReason::RouteChanged
    );
    assert_eq!(
        decode_close_reason(StreamCloseReason::Authentication as u8),
        StreamCloseReason::Authentication
    );
    assert_eq!(
        decode_close_reason(StreamCloseReason::Cancelled as u8),
        StreamCloseReason::Cancelled
    );
    assert_eq!(
        decode_close_reason(StreamCloseReason::Disconnected as u8),
        StreamCloseReason::Disconnected
    );
    assert_eq!(decode_close_reason(200), StreamCloseReason::Disconnected);
}

#[tokio::test]
async fn adapter_proxy_and_venue_isolation_preserves_session_and_streams() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;
    let (proxy_addr, _proxy_connects, proxy_cancel) = spawn_http_connect_proxy().await;

    let secrets = populated_secrets("").await;
    let proxy_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: proxy_addr.port(),
        auth: None,
    };
    let sys = Arc::new(StubSysProxy::new(1, ResolvedProxy::Http(proxy_ep.clone())));
    let initial_table = ProxyTable::default().with_default(ProxyRule::System);
    let (ctx, venues_tx) = build_context_with_proxy(
        secrets,
        LongbridgeRegion::Global,
        initial_table,
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let metrics_rx = ctx.ws_pool.subscribe_metrics();

    let s_candles = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let s_book = adapter
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let s_trades = adapter.subscribe_trades(&ctx, key.clone()).await.unwrap();
    let s_ticker = adapter.subscribe_ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    let binance_key = RouteKey::new_static("venue:binance");
    let outcome_bn = ctx.transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::System)
            .with_override(binance_key.clone(), ProxyRule::Direct),
    );
    assert!(outcome_bn.changed);
    assert!(!adapter.on_proxy_changed(&ctx));
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);

    let outcome_meta = ctx.transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::Direct)
            .with_override(longbridge_route_key(), ProxyRule::Http(proxy_ep))
            .with_override(binance_key, ProxyRule::Direct),
    );
    assert!(outcome_meta.changed);
    assert!(!adapter.on_proxy_changed(&ctx));
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);

    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                binance_spot_ws: config::schema::BinanceSpotWsOrigin::Port443,
                binance_spot_http: config::schema::BinanceSpotHttpOrigin::Api1,
                okx_region: config::schema::OkxRegion::UnitedStatesAustralia,
                longbridge_region: LongbridgeRegion::Global,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
            },
            generation: 2,
            longbridge_credentials_generation: 1,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    adapter.on_venue_config_changed(&ctx, StreamCloseReason::RouteChanged);
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    assert_eq!(s_candles.state(), StreamState::Live);
    assert_eq!(s_book.state(), StreamState::Live);
    assert_eq!(s_trades.state(), StreamState::Live);
    assert_eq!(s_ticker.state(), StreamState::Live);

    let _ = adapter.ticker(&ctx, key).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 1);

    s_candles.cancel();
    s_book.cancel();
    s_trades.cancel();
    s_ticker.cancel();
    adapter.disconnect();
    proxy_cancel.cancel();
}

#[tokio::test]
async fn adapter_own_proxy_and_os_flip_closes_session_clears_metric_and_emits_route_changed() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;
    let (proxy_addr, _proxy_connects, proxy_cancel) = spawn_http_connect_proxy().await;

    let secrets = populated_secrets("").await;
    let proxy_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: proxy_addr.port(),
        auth: None,
    };
    let sys = Arc::new(StubSysProxy::new(1, ResolvedProxy::Http(proxy_ep.clone())));
    let initial_table = ProxyTable::default()
        .with_override(longbridge_route_key(), ProxyRule::Http(proxy_ep.clone()));
    let (ctx, _) = build_context_with_proxy(
        secrets,
        LongbridgeRegion::Global,
        initial_table,
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let metrics_rx = ctx.ws_pool.subscribe_metrics();

    let mut s_candles = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut s_book = adapter
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let mut s_trades = adapter.subscribe_trades(&ctx, key.clone()).await.unwrap();
    let mut s_ticker = adapter.subscribe_ticker(&ctx, key.clone()).await.unwrap();
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    let outcome = ctx.transport.router().update_table(ProxyTable::default());
    assert!(outcome.changed);
    assert!(adapter.on_proxy_changed(&ctx));
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    assert!(!adapter.on_proxy_changed(&ctx));

    for reason in [
        wait_closed(&mut s_candles).await,
        wait_closed(&mut s_book).await,
        wait_closed(&mut s_trades).await,
        wait_closed(&mut s_ticker).await,
    ] {
        assert_eq!(reason, StreamCloseReason::RouteChanged);
    }

    let outcome_sys = ctx.transport.router().update_table(
        ProxyTable::default().with_override(longbridge_route_key(), ProxyRule::System),
    );
    assert!(outcome_sys.changed);
    let mut s_sys_ticker = adapter.subscribe_ticker(&ctx, key).await.unwrap();
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 2);
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    sys.set(2, ResolvedProxy::Http(proxy_ep));
    assert!(ctx.transport.router().refresh_system_proxy());
    assert!(!adapter.on_proxy_changed(&ctx));
    assert_eq!(s_sys_ticker.state(), StreamState::Live);

    sys.set(3, ResolvedProxy::Direct);
    assert!(ctx.transport.router().refresh_system_proxy());
    assert!(adapter.on_proxy_changed(&ctx));
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    assert_eq!(
        wait_closed(&mut s_sys_ticker).await,
        StreamCloseReason::RouteChanged
    );

    adapter.disconnect();
    proxy_cancel.cancel();
}

#[tokio::test]
async fn adapter_region_credentials_and_inflight_dial_cancellation_matrix() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;
    let (proxy_addr, _proxy_connects, proxy_cancel) = spawn_http_connect_proxy().await;

    let secrets = populated_secrets("").await;
    let proxy_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: proxy_addr.port(),
        auth: None,
    };
    let sys = Arc::new(StubSysProxy::new(1, ResolvedProxy::Http(proxy_ep.clone())));
    let initial_table = ProxyTable::default().with_default(ProxyRule::System);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };

    let rt = tokio::runtime::Handle::try_current().unwrap();
    let transport = Arc::new(TransportHub::with_system_proxy(
        TransportPolicy {
            allow_plaintext: true,
            ..TransportPolicy::default()
        },
        initial_table,
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    ));
    let (venues_tx, venues_rx) = watch::channel(Arc::new(VenuesSnapshot {
        settings: VenueSettings {
            longbridge_region: LongbridgeRegion::Global,
            longbridge_has_credentials: true,
            ..VenueSettings::default()
        },
        generation: 1,
        longbridge_credentials_generation: 1,
        kalshi_credentials_generation: 1,
    }));
    let adapter = Arc::new(LongbridgeAdapter::with_endpoints(endpoints.clone()));
    let hub = MarketHub::new(
        rt,
        Arc::clone(&transport),
        venues_rx,
        secrets.clone(),
        vec![Arc::clone(&adapter) as Arc<dyn VenueAdapter>],
        ReconnectPolicy::default(),
    );
    let metrics_rx = hub.subscribe_ws_metrics();
    hub.load(VenueId::Longbridge).await.unwrap();
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let mut s_region = hub.subscribe_ticker(key.clone()).await.unwrap();
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );

    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                longbridge_region: LongbridgeRegion::China,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
                ..VenueSettings::default()
            },
            generation: 2,
            longbridge_credentials_generation: 1,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    assert_eq!(
        wait_closed(&mut s_region).await,
        StreamCloseReason::RouteChanged
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut rx = metrics_rx.clone();
        loop {
            if !rx
                .borrow_and_update()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
            {
                break;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .unwrap();

    let mut s_auth = hub.subscribe_ticker(key.clone()).await.unwrap();
    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                longbridge_region: LongbridgeRegion::China,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
                ..VenueSettings::default()
            },
            generation: 3,
            longbridge_credentials_generation: 2,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    assert_eq!(
        wait_closed(&mut s_auth).await,
        StreamCloseReason::Authentication
    );
    hub.disconnect(VenueId::Longbridge).await;

    let (ctx, direct_venues_tx) = build_context_with_proxy(
        secrets,
        LongbridgeRegion::Global,
        ProxyTable::default().with_default(ProxyRule::System),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let dial_adapter = Arc::new(LongbridgeAdapter::with_endpoints(endpoints.clone()));

    let (epoch_a, ac_a) = dial_adapter.current_epoch_and_token();
    let fresh_a = QuoteSession::connect(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let _ = ctx.transport.router().update_table(ProxyTable::default());
    assert_eq!(
        dial_adapter
            .commit_session(
                &ctx,
                epoch_a,
                &ac_a,
                &CancellationToken::new(),
                Arc::clone(&fresh_a)
            )
            .err(),
        Some(MarketError::Cancelled)
    );
    assert!(fresh_a.is_closed());

    let _ = ctx
        .transport
        .router()
        .update_table(ProxyTable::default().with_default(ProxyRule::System));
    *ws_mode.lock() = WsServerMode::HandshakeHang;

    let c_before_meta = ws_log.connect_count.load(Ordering::SeqCst);
    let ad_meta = Arc::clone(&dial_adapter);
    let ctx_meta = ctx.clone();
    let key_meta = key.clone();
    let dial_task_meta = tokio::spawn(async move { ad_meta.ticker(&ctx_meta, key_meta).await });
    let wait_meta = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < wait_meta {
        if ws_log.connect_count.load(Ordering::SeqCst) > c_before_meta {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = ctx.transport.router().update_table(
        ProxyTable::default()
            .with_default(ProxyRule::Direct)
            .with_override(longbridge_route_key(), ProxyRule::Http(proxy_ep.clone())),
    );
    assert!(!dial_adapter.on_proxy_changed(&ctx));
    let _ = ctx.transport.router().update_table(ProxyTable::default());
    assert!(dial_adapter.on_proxy_changed(&ctx));
    assert_eq!(dial_task_meta.await.unwrap(), Err(MarketError::Cancelled));

    let c_before_cfg = ws_log.connect_count.load(Ordering::SeqCst);
    let ad_cfg = Arc::clone(&dial_adapter);
    let ctx_cfg = ctx.clone();
    let dial_task_cfg = tokio::spawn(async move { ad_cfg.ticker(&ctx_cfg, key).await });
    let wait_cfg = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < wait_cfg {
        if ws_log.connect_count.load(Ordering::SeqCst) > c_before_cfg {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    direct_venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                longbridge_region: LongbridgeRegion::Global,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
                ..VenueSettings::default()
            },
            generation: 2,
            longbridge_credentials_generation: 2,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    dial_adapter.on_venue_config_changed(&ctx, StreamCloseReason::Authentication);
    assert_eq!(dial_task_cfg.await.unwrap(), Err(MarketError::Cancelled));

    *ws_mode.lock() = WsServerMode::Normal;
    dial_adapter.disconnect();
    proxy_cancel.cancel();
}

#[tokio::test]
async fn adapter_ensure_session_mismatch_emits_route_changed_and_auth_close_reasons() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;
    let (proxy_addr, _, proxy_cancel) = spawn_http_connect_proxy().await;

    let secrets = populated_secrets("").await;
    let proxy_ep = ProxyEndpoint {
        host: SmolStr::new_static("127.0.0.1"),
        port: proxy_addr.port(),
        auth: None,
    };
    let sys = Arc::new(StubSysProxy::new(1, ResolvedProxy::Direct));
    let (ctx, venues_tx) = build_context_with_proxy(
        secrets,
        LongbridgeRegion::Global,
        ProxyTable::default().with_override(longbridge_route_key(), ProxyRule::Http(proxy_ep)),
        Arc::clone(&sys) as Arc<dyn SystemProxyProvider>,
    );
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let mut sub_route = adapter.subscribe_ticker(&ctx, key.clone()).await.unwrap();
    let _ = ctx.transport.router().update_table(ProxyTable::default());
    let _ = adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert_eq!(
        wait_closed(&mut sub_route).await,
        StreamCloseReason::RouteChanged
    );

    let mut sub_auth = adapter.subscribe_ticker(&ctx, key.clone()).await.unwrap();
    venues_tx
        .send(Arc::new(VenuesSnapshot {
            settings: VenueSettings {
                longbridge_region: LongbridgeRegion::Global,
                longbridge_has_credentials: true,
                kalshi_has_credentials: false,
                ..VenueSettings::default()
            },
            generation: 2,
            longbridge_credentials_generation: 2,
            kalshi_credentials_generation: 1,
        }))
        .unwrap();
    let _ = adapter.ticker(&ctx, key).await.unwrap();
    assert_eq!(
        wait_closed(&mut sub_auth).await,
        StreamCloseReason::Authentication
    );

    adapter.disconnect();
    proxy_cancel.cancel();
}

#[tokio::test]
async fn session_metric_gate_prevents_leak_on_immediate_external_close() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let metrics_rx = ctx.ws_pool.subscribe_metrics();

    for _ in 0..20 {
        let session = QuoteSession::connect(
            &ctx,
            &endpoints,
            1,
            LongbridgeRegion::Global,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        session.close_external_with_reason(&ctx.ws_pool, StreamCloseReason::RouteChanged);
        assert!(!ctx.ws_pool.has_active_venue_ws(VenueId::Longbridge));
        assert!(
            !metrics_rx
                .borrow()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
        );
        tokio::task::yield_now().await;
        assert!(!ctx.ws_pool.has_active_venue_ws(VenueId::Longbridge));
        assert!(
            !metrics_rx
                .borrow()
                .iter()
                .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
        );
    }

    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!ctx.ws_pool.has_active_venue_ws(VenueId::Longbridge));
    assert!(
        !metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
}

#[test]
fn equity_snapshot_parsers_and_trade_status_mapping() {
    assert_eq!(
        map_trade_status(TradeStatus::Normal as i32),
        EquityTradeStatus::Normal
    );
    assert_eq!(
        map_trade_status(TradeStatus::Halted as i32),
        EquityTradeStatus::Halted
    );
    assert_eq!(
        map_trade_status(TradeStatus::SplitStockHalts as i32),
        EquityTradeStatus::Halted
    );
    assert_eq!(
        map_trade_status(TradeStatus::Fuse as i32),
        EquityTradeStatus::Halted
    );
    assert_eq!(
        map_trade_status(TradeStatus::SuspendTrade as i32),
        EquityTradeStatus::Suspended
    );
    assert_eq!(
        map_trade_status(TradeStatus::Delisted as i32),
        EquityTradeStatus::Delisted
    );
    assert_eq!(
        map_trade_status(TradeStatus::Expired as i32),
        EquityTradeStatus::Delisted
    );
    assert_eq!(
        map_trade_status(TradeStatus::ToBeOpened as i32),
        EquityTradeStatus::ToBeOpened
    );
    assert_eq!(
        map_trade_status(TradeStatus::PrepareList as i32),
        EquityTradeStatus::ToBeOpened
    );
    assert_eq!(
        map_trade_status(TradeStatus::WarrantPrepareList as i32),
        EquityTradeStatus::ToBeOpened
    );
    assert_eq!(
        map_trade_status(TradeStatus::CodeMoved as i32),
        EquityTradeStatus::Other
    );
    assert_eq!(map_trade_status(999), EquityTradeStatus::Other);

    let ts = ny_ts(2026, 7, 2, 10, 0);
    assert!(
        parse_extended_hours_quote(&PrePostQuote {
            last_done: "0".to_owned(),
            timestamp: ts,
            ..PrePostQuote::default()
        })
        .is_none()
    );
    assert!(
        parse_extended_hours_quote(&PrePostQuote {
            last_done: "100".to_owned(),
            timestamp: -1,
            ..PrePostQuote::default()
        })
        .is_none()
    );
    let ext = parse_extended_hours_quote(&PrePostQuote {
        last_done: "101.25".to_owned(),
        timestamp: ts,
        volume: -5,
        turnover: "5000".to_owned(),
        high: "102.00".to_owned(),
        low: "100.50".to_owned(),
        prev_close: "100.00".to_owned(),
    })
    .unwrap();
    assert_eq!(ext.last, Decimal::new(10125, 2));
    assert_eq!(ext.volume, Decimal::ZERO);
    assert_eq!(ext.turnover, Some(Decimal::new(5000, 0)));

    let key = ListingKey::new(us_route(), "AAPL/USD");
    assert!(
        parse_equity_snapshot(
            key.clone(),
            &SecurityQuote {
                timestamp: -1,
                last_done: "100".to_owned(),
                ..SecurityQuote::default()
            },
            None,
        )
        .is_none()
    );
    assert!(
        parse_equity_snapshot(
            key.clone(),
            &SecurityQuote {
                timestamp: ts,
                last_done: "bad".to_owned(),
                ..SecurityQuote::default()
            },
            None,
        )
        .is_none()
    );

    let zero_last_quote = SecurityQuote {
        symbol: "AAPL.US".to_owned(),
        last_done: "0".to_owned(),
        prev_close: "100.00".to_owned(),
        timestamp: ts,
        volume: -10,
        turnover: String::new(),
        trade_status: TradeStatus::ToBeOpened as i32,
        ..SecurityQuote::default()
    };
    let calc = SecurityCalcIndex {
        symbol: "AAPL.US".to_owned(),
        change_rate: "-2.50".to_owned(),
        turnover: "12345".to_owned(),
        total_market_value: "2500000000000".to_owned(),
        volume_ratio: "1.80".to_owned(),
        turnover_rate: "0.025".to_owned(),
        ..SecurityCalcIndex::default()
    };
    let snap = parse_equity_snapshot(key, &zero_last_quote, Some(&calc)).unwrap();
    assert_eq!(snap.volume, Decimal::ZERO);
    assert_eq!(snap.turnover, Some(Decimal::new(12345, 0)));
    assert_eq!(snap.change_pct, Some(Decimal::new(-250, 4)));
    assert_eq!(snap.market_cap, Some(Decimal::new(2_500_000_000_000, 0)));
    assert_eq!(snap.volume_ratio, Some(Decimal::new(180, 2)));
    assert_eq!(snap.turnover_rate, Some(Decimal::new(25, 3)));
    assert_eq!(snap.trade_status, EquityTradeStatus::ToBeOpened);
}

#[tokio::test]
async fn batch_equity_snapshots_merges_quotes_calc_index_chunks_over_500_and_errors() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(5),
    };
    let adapter = LongbridgeAdapter::with_endpoints(endpoints);

    assert_eq!(
        adapter.batch_equity_snapshots(&ctx, Vec::new()).await,
        Ok(Vec::new())
    );
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), 0);

    let wrong_route = VenueRoute::new_static(VenueId::Binance, "spot");
    assert_eq!(
        adapter
            .batch_equity_snapshots(&ctx, vec![ListingKey::new(wrong_route.clone(), "BTC/USDT")])
            .await,
        Err(MarketError::unsupported_capability(
            wrong_route,
            CapabilityId::BatchEquitySnapshots,
        ))
    );

    assert!(matches!(
        adapter
            .batch_equity_snapshots(&ctx, vec![ListingKey::new(us_route(), "INVALID")])
            .await,
        Err(MarketError::InvalidRequest { .. })
    ));

    let aapl = ListingKey::new(us_route(), "AAPL/USD");
    let ext = ListingKey::new(us_route(), "EXT/USD");
    let noprev = ListingKey::new(us_route(), "NOPREV/USD");
    let nocalc = ListingKey::new(us_route(), "NOCALC/USD");
    let halted = ListingKey::new(us_route(), "HALTED/USD");
    let bad = ListingKey::new(us_route(), "BADQUOTE/USD");
    let missing = ListingKey::new(us_route(), "MISSING/USD");

    let snaps = adapter
        .batch_equity_snapshots(
            &ctx,
            vec![
                aapl.clone(),
                aapl.clone(),
                ext.clone(),
                noprev.clone(),
                nocalc.clone(),
                halted.clone(),
                bad,
                missing,
            ],
        )
        .await
        .unwrap();

    assert!(ws_log.subscribes.lock().is_empty());
    assert_eq!(ws_log.batch_quote_sizes.lock().as_slice(), &[7]);
    assert_eq!(ws_log.batch_calc_sizes.lock().as_slice(), &[7]);
    assert_eq!(snaps.len(), 5);

    let aapl_snap = snaps.iter().find(|s| s.listing == aapl).unwrap();
    assert_eq!(aapl_snap.last, Decimal::new(15050, 2));
    assert_eq!(aapl_snap.prev_close, Some(Decimal::new(14900, 2)));
    assert_eq!(aapl_snap.open, Some(Decimal::new(15000, 2)));
    assert_eq!(aapl_snap.turnover, Some(Decimal::new(752500, 0)));
    assert_eq!(
        aapl_snap.change_pct,
        (Decimal::new(15050, 2) - Decimal::new(14900, 2)).checked_div(Decimal::new(14900, 2))
    );
    assert_eq!(
        aapl_snap.market_cap,
        Some(Decimal::new(3_400_000_000_000, 0))
    );
    assert_eq!(aapl_snap.volume_ratio, Some(Decimal::new(145, 2)));
    assert_eq!(aapl_snap.turnover_rate, Some(Decimal::new(12, 3)));
    assert_eq!(aapl_snap.trade_status, EquityTradeStatus::Normal);

    let ext_snap = snaps.iter().find(|s| s.listing == ext).unwrap();
    assert_eq!(ext_snap.last, Decimal::new(15000, 2));
    assert_eq!(ext_snap.volume, Decimal::new(1000, 0));
    assert_eq!(ext_snap.turnover, Some(Decimal::new(150000, 0)));
    assert_eq!(
        ext_snap.pre_market.as_deref().unwrap().last,
        Decimal::new(14950, 2)
    );
    assert_eq!(
        ext_snap.post_market.as_deref().unwrap().last,
        Decimal::new(15200, 2)
    );
    assert_eq!(
        ext_snap.overnight.as_deref().unwrap().last,
        Decimal::new(15300, 2)
    );

    let noprev_snap = snaps.iter().find(|s| s.listing == noprev).unwrap();
    assert_eq!(noprev_snap.prev_close, None);
    assert_eq!(noprev_snap.turnover, Some(Decimal::new(900000, 0)));
    assert_eq!(noprev_snap.change_pct, Some(Decimal::new(325, 4)));

    let nocalc_snap = snaps.iter().find(|s| s.listing == nocalc).unwrap();
    assert_eq!(nocalc_snap.market_cap, None);
    assert_eq!(nocalc_snap.volume_ratio, None);
    assert_eq!(nocalc_snap.turnover_rate, None);

    let halted_snap = snaps.iter().find(|s| s.listing == halted).unwrap();
    assert_eq!(halted_snap.trade_status, EquityTradeStatus::Halted);

    ws_log.batch_quote_sizes.lock().clear();
    ws_log.batch_calc_sizes.lock().clear();
    let many: Vec<ListingKey> = (0..502)
        .map(|idx| ListingKey::new(us_route(), format!("S{idx}/USD")))
        .collect();
    let many_snaps = adapter.batch_equity_snapshots(&ctx, many).await.unwrap();
    assert_eq!(many_snaps.len(), 502);
    assert_eq!(ws_log.batch_quote_sizes.lock().as_slice(), &[500, 2]);
    assert_eq!(ws_log.batch_calc_sizes.lock().as_slice(), &[500, 2]);
    assert!(ws_log.subscribes.lock().is_empty());

    *ws_mode.lock() = WsServerMode::CorruptCalcIndex;
    assert!(matches!(
        adapter
            .batch_equity_snapshots(&ctx, vec![aapl.clone()])
            .await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::CorruptRpcResponses;
    assert!(matches!(
        adapter
            .batch_equity_snapshots(&ctx, vec![aapl.clone()])
            .await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::ErrorOnRpc;
    assert!(matches!(
        adapter
            .batch_equity_snapshots(&ctx, vec![aapl.clone()])
            .await,
        Err(MarketError::Protocol { .. })
    ));

    *ws_mode.lock() = WsServerMode::Normal;
    ctx.transport.lifecycle().cancel();
    assert_eq!(
        adapter.batch_equity_snapshots(&ctx, vec![aapl]).await,
        Err(MarketError::Cancelled)
    );

    adapter.disconnect();
}

struct HangingSecretStore;

impl SecretStore for HangingSecretStore {
    fn get(&self, _key: &SecretKey) -> SecretFuture<'_, Option<Zeroizing<String>>> {
        Box::pin(async {
            std::future::pending::<()>().await;
            Ok(None)
        })
    }

    fn set(&self, _key: &SecretKey, _value: Zeroizing<String>) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn delete(&self, _key: &SecretKey) -> SecretFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

fn utc_ts(year: i16, month: i8, day: i8, hour: i8, min: i8, sec: i8) -> i64 {
    jiff::civil::Date::new(year, month, day)
        .unwrap()
        .at(hour, min, sec, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp()
        .as_second()
}

#[test]
fn endpoints_long_ticker_and_websocket_io_timeout_mapping() {
    let long_valid = "ABCDEFGHIJKLMNOPQRSTUVWXYZ1234/USD";
    assert_eq!(
        normalize_us_listing_symbol(long_valid).unwrap(),
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ1234.US"
    );
    let long_with_dash = "ABCDEFGHIJKLMNOPQRSTUVWX-B/USD";
    assert_eq!(
        normalize_us_listing_symbol(long_with_dash).unwrap(),
        "ABCDEFGHIJKLMNOPQRSTUVWX.B.US"
    );
    assert!(normalize_us_listing_symbol("ABCDEFGHIJKLMNOPQRSTUVWXYZ1234-/USD").is_err());
    assert!(normalize_us_listing_symbol("ABCDEFGHIJKLMNOPQRSTUVWXYZ1234$/USD").is_err());

    assert_eq!(
        map_transport_error(TransportError::WebSocketIo {
            reason: SmolStr::new_static("write timed out"),
            is_timeout: true,
        }),
        MarketError::Timeout
    );
    assert!(matches!(
        map_transport_error(TransportError::WebSocketIo {
            reason: SmolStr::new_static("broken pipe"),
            is_timeout: false,
        }),
        MarketError::Network {
            retryable: true,
            ..
        }
    ));
}

#[test]
fn auth_sign_request_marks_secrets_sensitive_and_handles_negative_timestamps() {
    let creds = make_creds("us_");
    for ts in [0i64, -1, -1_700_000_123, i64::MIN] {
        let headers =
            sign_request(&Method::POST, "/v1/test", "a=1", b"payload", &creds, ts).unwrap();
        assert!(headers.get("authorization").unwrap().is_sensitive());
        assert!(headers.get("x-api-key").unwrap().is_sensitive());
        assert!(headers.get("x-api-signature").unwrap().is_sensitive());
        assert!(!headers.get("x-timestamp").unwrap().is_sensitive());
        assert_eq!(
            headers.get("x-timestamp").unwrap().to_str().unwrap(),
            ts.to_string()
        );
        assert_eq!(
            headers.get("x-api-signature").unwrap().to_str().unwrap(),
            compute_expected_signature(&Method::POST, "/v1/test", "a=1", b"payload", &creds, ts)
        );
    }
}

#[test]
fn protocol_bytes_zero_copy_gzip_bomb_reserved_flags_and_peek_symbol() {
    let req = MultiSecurityRequest {
        symbol: vec!["AAPL.US".to_owned(), "MSFT.US".to_owned()],
    };
    let encoded_proto = encode_proto_request(19, 42, 15_000, &req).unwrap();
    let decoded_proto = decode_frame_bytes(encoded_proto).unwrap();
    assert_eq!(
        decoded_proto,
        DecodedFrame::Request {
            cmd: 19,
            req_id: 42,
            timeout_ms: 15_000,
            body: Bytes::from(req.encode_to_vec()),
        }
    );
    assert!(matches!(
        encode_proto_request_with_limit(19, 42, 15_000, &req, 4),
        Err(MarketError::InvalidRequest { .. })
    ));

    let mut inflate_buf = Vec::new();
    let resp_gz = encode_response_frame(FLAG_GZIP | FLAG_VERIFY, 19, 77, 0, b"response-body");
    assert_eq!(
        decode_frame_bytes_into(resp_gz, &mut inflate_buf, MAX_BODY_BYTES).unwrap(),
        DecodedFrame::Response {
            cmd: 19,
            req_id: 77,
            status: 0,
            body: Bytes::from_static(b"response-body"),
        }
    );
    let resp_plain = encode_response_frame(0, 19, 78, 0, b"plain-resp");
    assert!(matches!(
        decode_frame_bytes_into(resp_plain, &mut inflate_buf, 4),
        Err(MarketError::Protocol { .. })
    ));

    for bad_flag in [0x40u8, 0x80u8, FLAG_RESERVED_MASK] {
        let frame = encode_push_frame(bad_flag, QuoteCommand::PushQuoteData as u8, b"abc");
        assert!(matches!(
            decode_frame(&frame),
            Err(MarketError::Protocol { .. })
        ));
        assert!(matches!(
            decode_frame_bytes(frame),
            Err(MarketError::Protocol { .. })
        ));
    }

    let bomb_raw = vec![0u8; MAX_BODY_BYTES + 4 * 1024 * 1024];
    let bomb_frame = encode_push_frame(FLAG_GZIP, QuoteCommand::PushQuoteData as u8, &bomb_raw);
    assert!(bomb_frame.len() < 64 * 1024);
    assert!(matches!(
        decode_frame_bytes(bomb_frame.clone()),
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        decode_frame_bytes_into(bomb_frame, &mut inflate_buf, MAX_BODY_BYTES),
        Err(MarketError::Protocol { .. })
    ));

    let pq = PushQuote {
        symbol: "NVDA.US".to_owned(),
        sequence: 100,
        last_done: "140.50".to_owned(),
        ..PushQuote::default()
    };
    assert_eq!(peek_proto_symbol(&pq.encode_to_vec()), Some("NVDA.US"));
    let pd = PushDepth {
        symbol: "BRK.B.US".to_owned(),
        sequence: 5,
        ..PushDepth::default()
    };
    assert_eq!(peek_proto_symbol(&pd.encode_to_vec()), Some("BRK.B.US"));
    let pt = PushTrade {
        symbol: "TSLA.US".to_owned(),
        sequence: 9,
        ..PushTrade::default()
    };
    assert_eq!(peek_proto_symbol(&pt.encode_to_vec()), Some("TSLA.US"));

    let mut out_of_order = Vec::new();
    out_of_order.extend_from_slice(&[0x10, 0xAC, 0x02]);
    out_of_order.extend_from_slice(&[0x19, 1, 2, 3, 4, 5, 6, 7, 8]);
    out_of_order.extend_from_slice(&[0x25, 1, 2, 3, 4]);
    out_of_order.extend_from_slice(&[0x1A, 3, b'x', b'y', b'z']);
    out_of_order.extend_from_slice(&[0x0A, 7]);
    out_of_order.extend_from_slice(b"AAPL.US");
    assert_eq!(peek_proto_symbol(&out_of_order), Some("AAPL.US"));

    assert_eq!(peek_proto_symbol(&[]), None);
    assert_eq!(peek_proto_symbol(&[0x0A, 0]), None);
    assert_eq!(peek_proto_symbol(&[0x0A, 2, 0xFF, 0xFE]), None);
    assert_eq!(peek_proto_symbol(&[0x0A, 10, b'A']), None);
    assert_eq!(peek_proto_symbol(&[0x19, 1, 2, 3]), None);
    assert_eq!(peek_proto_symbol(&[0x25, 1, 2]), None);
    assert_eq!(peek_proto_symbol(&[0x0B]), None);
    assert_eq!(
        peek_proto_symbol(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02]),
        None
    );
    assert_eq!(
        peek_proto_symbol(&[
            0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01
        ]),
        None
    );
}

proptest! {
    #[test]
    fn peek_proto_symbol_matches_push_quote_and_survives_arbitrary_bytes(
        sym in "[A-Z0-9.]{1,16}",
        seq in any::<i64>(),
        fuzz in proptest::collection::vec(any::<u8>(), 0..=128),
    ) {
        let pq = PushQuote {
            symbol: sym.clone(),
            sequence: seq,
            last_done: "123.45".to_owned(),
            ..PushQuote::default()
        };
        let encoded = pq.encode_to_vec();
        prop_assert_eq!(peek_proto_symbol(&encoded), Some(sym.as_str()));
        let _ = peek_proto_symbol(&fuzz);
    }
}

#[test]
fn candle_synth_dst_spring_forward_and_fall_back_monotonic_without_blackout() {
    let cal = MarketCalendar::default();

    let spring_ts = [
        utc_ts(2026, 3, 8, 6, 55, 0),
        utc_ts(2026, 3, 8, 7, 5, 0),
        utc_ts(2026, 3, 8, 8, 0, 0),
        utc_ts(2026, 3, 8, 8, 30, 0),
    ];
    for tf in [
        TimeFrame::Minute1,
        TimeFrame::Minute5,
        TimeFrame::Hour1,
        TimeFrame::Hour4,
    ] {
        let buckets: Vec<UnixMillis> = spring_ts
            .iter()
            .map(|&ts| bucket_open_time_ms(ts, tf, &cal).unwrap())
            .collect();
        for pair in buckets.windows(2) {
            assert!(
                pair[0] <= pair[1],
                "spring-forward non-monotonic for {tf:?}"
            );
        }
        assert!(
            buckets[1] < buckets[2],
            "03:05 EDT must precede 04:00 EDT for {tf:?}"
        );

        let mut synth = CandleSynthesizer::new(tf, cal.clone());
        let mut saw_pre_4am = false;
        for (i, &ts) in spring_ts.iter().enumerate() {
            let emitted = synth.apply_trade(ts, Decimal::new(100 + i as i64, 0), Decimal::ONE, "");
            assert!(
                !emitted.is_empty(),
                "spring-forward dropped trade idx {i} for {tf:?}"
            );
            if i == 2 {
                saw_pre_4am = true;
            }
        }
        assert!(saw_pre_4am);
    }
    assert_eq!(
        bucket_open_time_ms(spring_ts[1], TimeFrame::Minute1, &cal),
        UnixMillis::from_secs(utc_ts(2026, 3, 8, 7, 5, 0))
    );
    assert_eq!(
        bucket_open_time_ms(spring_ts[2], TimeFrame::Minute1, &cal),
        UnixMillis::from_secs(utc_ts(2026, 3, 8, 8, 0, 0))
    );

    let fall_ts = [
        utc_ts(2026, 11, 1, 4, 30, 0),
        utc_ts(2026, 11, 1, 5, 30, 0),
        utc_ts(2026, 11, 1, 6, 30, 0),
        utc_ts(2026, 11, 1, 7, 30, 0),
        utc_ts(2026, 11, 1, 8, 30, 0),
        utc_ts(2026, 11, 1, 9, 0, 0),
    ];
    for tf in [
        TimeFrame::Minute1,
        TimeFrame::Minute5,
        TimeFrame::Hour1,
        TimeFrame::Hour4,
    ] {
        let buckets: Vec<UnixMillis> = fall_ts
            .iter()
            .map(|&ts| bucket_open_time_ms(ts, tf, &cal).unwrap())
            .collect();
        for pair in buckets.windows(2) {
            assert!(pair[0] <= pair[1], "fall-back non-monotonic for {tf:?}");
        }
        let mut synth = CandleSynthesizer::new(tf, cal.clone());
        for (i, &ts) in fall_ts.iter().enumerate() {
            let emitted = synth.apply_trade(ts, Decimal::new(200 + i as i64, 0), Decimal::ONE, "");
            assert!(
                !emitted.is_empty(),
                "fall-back dropped trade idx {i} for {tf:?}"
            );
        }
    }
    assert_ne!(
        bucket_open_time_ms(fall_ts[1], TimeFrame::Minute1, &cal),
        bucket_open_time_ms(fall_ts[2], TimeFrame::Minute1, &cal)
    );
    assert_eq!(
        bucket_open_time_ms(fall_ts[2], TimeFrame::Minute1, &cal),
        UnixMillis::from_secs(utc_ts(2026, 11, 1, 6, 30, 0))
    );
    assert_eq!(
        bucket_open_time_ms(fall_ts[2], TimeFrame::Hour1, &cal),
        UnixMillis::from_secs(utc_ts(2026, 11, 1, 6, 0, 0))
    );
}

#[test]
fn candle_synth_overflow_deferred_latch_quote_transition_live_calendar_and_offset_rounding() {
    let shared_cal = Arc::new(arc_swap::ArcSwap::from_pointee(MarketCalendar::default()));
    let mut synth =
        CandleSynthesizer::with_shared_calendar(TimeFrame::Minute1, Arc::clone(&shared_cal));
    let ts = ny_ts(2026, 7, 3, 18, 0);

    assert!(
        synth
            .apply_trade(ts, Decimal::new(100, 0), Decimal::ONE, "M")
            .is_empty()
    );
    assert!(
        synth
            .apply_trade(ts, Decimal::ZERO, Decimal::ONE, "")
            .is_empty()
    );
    let q1 = synth.apply_quote(
        ts,
        Decimal::new(100, 0),
        Decimal::new(10, 0),
        Decimal::new(1000, 0),
    );
    assert_eq!(q1.len(), 1);

    let t1 = synth.apply_trade(ts + 5, Decimal::new(101, 0), Decimal::new(4, 0), "");
    let CandleEmit::Updated(c_trans) = t1 else {
        panic!("expected Updated");
    };
    assert_eq!(c_trans.volume, Decimal::new(4, 0));
    assert_eq!(c_trans.quote_volume, Decimal::new(404, 0));

    let t2 = synth.apply_trade(ts + 10, Decimal::new(102, 0), Decimal::new(3, 0), "");
    let CandleEmit::Updated(c_acc) = t2 else {
        panic!("expected Updated");
    };
    assert_eq!(c_acc.volume, Decimal::new(7, 0));
    assert_eq!(c_acc.quote_volume, Decimal::new(710, 0));

    shared_cal.store(Arc::new(MarketCalendar::from_yyyymmdd(&[
        "20260703".to_owned()
    ])));
    assert!(
        synth
            .apply_trade(ts + 15, Decimal::new(103, 0), Decimal::ONE, "")
            .is_empty()
    );

    let mut overflow_synth = CandleSynthesizer::new(TimeFrame::Minute1, MarketCalendar::default());
    let reg_ts = ny_ts(2026, 7, 2, 10, 0);
    let e1 = overflow_synth.apply_trade(reg_ts, Decimal::MAX, Decimal::new(2, 0), "");
    let CandleEmit::Updated(ov1) = e1 else {
        panic!("expected Updated");
    };
    assert_eq!(ov1.quote_volume, Decimal::MAX);
    let e2 = overflow_synth.apply_trade(reg_ts + 1, Decimal::MAX, Decimal::MAX, "");
    let CandleEmit::Updated(ov2) = e2 else {
        panic!("expected Updated");
    };
    assert_eq!(ov2.volume, Decimal::MAX);
    assert_eq!(ov2.quote_volume, Decimal::MAX);

    overflow_synth.reset();
    let after_reset = overflow_synth.apply_trade(reg_ts + 2, Decimal::new(50, 0), Decimal::ONE, "");
    let CandleEmit::Updated(c_reset) = after_reset else {
        panic!("expected Updated");
    };
    assert_eq!(c_reset.volume, Decimal::ONE);
    assert_eq!(c_reset.open, Decimal::new(50, 0));

    let sec_ts = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 36) + 15).unwrap();
    assert_eq!(
        format_ny_offset_query(sec_ts, TimeFrame::Minute1, false).unwrap(),
        ("20260702".to_owned(), "0936".to_owned())
    );
    assert_eq!(
        format_ny_offset_query(sec_ts, TimeFrame::Minute1, true).unwrap(),
        ("20260702".to_owned(), "0937".to_owned())
    );
    let exact_min = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 36)).unwrap();
    assert_eq!(
        format_ny_offset_query(exact_min, TimeFrame::Minute1, true).unwrap(),
        ("20260702".to_owned(), "0936".to_owned())
    );
    let midnight_roll = UnixMillis::from_secs(ny_ts(2026, 7, 2, 23, 59) + 30).unwrap();
    assert_eq!(
        format_ny_offset_query(midnight_roll, TimeFrame::Minute1, true).unwrap(),
        ("20260703".to_owned(), "0000".to_owned())
    );
    assert!(
        format_ny_offset_query(UnixMillis::new(i64::MAX).unwrap(), TimeFrame::Minute1, true)
            .is_err()
    );
}

proptest! {
    #[test]
    fn candle_synth_dst_halfday_out_of_order_and_extreme_invariants(
        day_idx in 0usize..3,
        tf_idx in 0usize..5,
        events in proptest::collection::vec((0i64..93_600, any::<bool>(), 1i64..=5_000, 0usize..5), 1..=32),
    ) {
        let base_ts = match day_idx {
            0 => utc_ts(2026, 3, 8, 1, 0, 0),
            1 => utc_ts(2026, 11, 1, 0, 0, 0),
            _ => ny_ts(2026, 7, 3, 0, 0),
        };
        let tf = match tf_idx {
            0 => TimeFrame::Minute1,
            1 => TimeFrame::Minute5,
            2 => TimeFrame::Hour1,
            3 => TimeFrame::Hour4,
            _ => TimeFrame::Day1,
        };
        let cal = MarketCalendar::from_yyyymmdd(&["20260703".to_owned()]);
        let mut synth = CandleSynthesizer::new(tf, cal);
        let mut last_closed: Option<UnixMillis> = None;
        for (offset, extreme, qty, kind_idx) in events {
            let ts = base_ts + offset;
            let price = if extreme {
                Decimal::MAX / Decimal::from(2)
            } else {
                Decimal::new(qty.max(1) * 100, 2)
            };
            let vol = if extreme { Decimal::MAX / Decimal::from(2) } else { Decimal::from(qty) };
            let trade_type = match kind_idx {
                0 => "",
                1 => "A",
                2 => "C",
                3 => "I",
                _ => "M",
            };
            for candle in synth.apply_trade(ts, price, vol, trade_type) {
                prop_assert!(candle.low <= candle.open && candle.open <= candle.high);
                prop_assert!(candle.low <= candle.close && candle.close <= candle.high);
                prop_assert!(candle.volume >= Decimal::ZERO);
                prop_assert!(candle.quote_volume >= Decimal::ZERO);
                if candle.is_closed {
                    if let Some(prev) = last_closed {
                        prop_assert!(candle.open_time > prev);
                    }
                    last_closed = Some(candle.open_time);
                }
            }
        }
    }
}

#[tokio::test]
async fn session_rate_limiter_precancel_refund_and_timeout_saturation() {
    assert_eq!(encode_timeout_ms(Duration::ZERO), 1);
    assert_eq!(encode_timeout_ms(Duration::from_secs(30)), 30_000);
    assert_eq!(encode_timeout_ms(Duration::from_secs(120)), u16::MAX);

    let limiter = CommandRateLimiter::from_profile(&[RateLimit {
        command: 11,
        limit: 2,
        burst: 1,
    }]);

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        limiter.acquire(11, &pre_cancelled).await,
        Err(MarketError::Cancelled)
    );

    let ok_cancel = CancellationToken::new();
    let t0 = std::time::Instant::now();
    limiter.acquire(11, &ok_cancel).await.unwrap();
    assert!(t0.elapsed() < Duration::from_millis(200));

    for _ in 0..5 {
        let cancel_wait = CancellationToken::new();
        let trigger = cancel_wait.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            trigger.cancel();
        });
        assert_eq!(
            limiter.acquire(11, &cancel_wait).await,
            Err(MarketError::Cancelled)
        );
    }

    let t1 = std::time::Instant::now();
    limiter.acquire(11, &ok_cancel).await.unwrap();
    assert!(t1.elapsed() < Duration::from_millis(900));
}

#[tokio::test]
async fn session_push_backpressure_gap_and_symbol_demux_isolation() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let shutdown = CancellationToken::new();
    let burst_trigger = Arc::new(tokio::sync::Notify::new());
    let burst_trigger_srv = Arc::clone(&burst_trigger);
    let shutdown_srv = shutdown.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let io = TokioIo::new(stream);
        let _ = http1::Builder::new()
            .serve_connection(
                io,
                service_fn(move |mut req: Request<Incoming>| {
                    let trigger = Arc::clone(&burst_trigger_srv);
                    let cancel = shutdown_srv.clone();
                    async move {
                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                        tokio::spawn(async move {
                            let Ok(mut ws) = fut.await else {
                                return;
                            };
                            if !run_handshake_on_ws(&mut ws).await {
                                return;
                            }
                            let ts = ny_ts(2026, 7, 2, 10, 0);
                            loop {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => break,
                                    _ = trigger.notified() => {
                                        for seq in 1..=320i64 {
                                            let pq = PushQuote {
                                                symbol: "BURST.US".to_owned(),
                                                sequence: seq,
                                                last_done: "150.00".to_owned(),
                                                timestamp: ts,
                                                current_volume: 1,
                                                current_turnover: "150".to_owned(),
                                                ..PushQuote::default()
                                            };
                                            let frame = encode_push_frame(
                                                0,
                                                QuoteCommand::PushQuoteData as u8,
                                                &pq.encode_to_vec(),
                                            );
                                            if ws.send(Frame::binary(frame)).await.is_err() {
                                                return;
                                            }
                                        }
                                        let lower_pq = PushQuote {
                                            symbol: "s0.us".to_owned(),
                                            sequence: 1,
                                            last_done: "99.00".to_owned(),
                                            timestamp: ts,
                                            ..PushQuote::default()
                                        };
                                        let _ = ws
                                            .send(Frame::binary(encode_push_frame(
                                                0,
                                                QuoteCommand::PushQuoteData as u8,
                                                &lower_pq.encode_to_vec(),
                                            )))
                                            .await;
                                        let long_lower_pq = PushQuote {
                                            symbol: "abcdefghijklmnopqrstuvwxyz0123456.us".to_owned(),
                                            sequence: 2,
                                            last_done: "88.00".to_owned(),
                                            timestamp: ts,
                                            ..PushQuote::default()
                                        };
                                        let _ = ws
                                            .send(Frame::binary(encode_push_frame(
                                                0,
                                                QuoteCommand::PushQuoteData as u8,
                                                &long_lower_pq.encode_to_vec(),
                                            )))
                                            .await;
                                        let no_sym_frame = encode_push_frame(
                                            0,
                                            QuoteCommand::PushQuoteData as u8,
                                            &[],
                                        );
                                        let _ = ws.send(Frame::binary(no_sym_frame)).await;
                                    }
                                    next = ws.next() => {
                                        let Some(frame) = next else {
                                            break;
                                        };
                                        if frame.opcode() == OpCode::Close {
                                            break;
                                        }
                                        if frame.opcode() != OpCode::Binary {
                                            continue;
                                        }
                                        if let Ok(DecodedFrame::Request { cmd, req_id, .. }) =
                                            decode_frame(&frame.into_payload())
                                        {
                                            let ack = encode_response_frame(0, cmd, req_id, 0, &[]);
                                            let _ = ws.send(Frame::binary(ack)).await;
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

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let cancel = CancellationToken::new();
    let sess = QuoteSession::connect(&ctx, &endpoints, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();

    let (mut rx_burst, _g_burst) = sess
        .subscribe_push(
            SmolStr::new_static("BURST.US"),
            vec![SubType::Quote as i32, SubType::Quote as i32],
            vec![
                QuoteCommand::PushQuoteData as u8,
                QuoteCommand::PushQuoteData as u8,
            ],
            &cancel,
        )
        .await
        .unwrap();
    let (mut rx_s0, _g_s0) = sess
        .subscribe_push(
            SmolStr::new_static("s0.us"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    let (mut rx_long, _g_long) = sess
        .subscribe_push(
            SmolStr::new_static("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    let mut idle_rxs = Vec::new();
    let mut idle_guards = Vec::new();
    for idx in 1..=9usize {
        let (rx, g) = sess
            .subscribe_push(
                SmolStr::new(format!("S{idx}.US")),
                vec![SubType::Quote as i32],
                vec![QuoteCommand::PushQuoteData as u8],
                &cancel,
            )
            .await
            .unwrap();
        idle_rxs.push(rx);
        idle_guards.push(g);
    }

    burst_trigger.notify_one();
    tokio::time::sleep(Duration::from_millis(80)).await;

    let first = tokio::time::timeout(Duration::from_secs(2), rx_burst.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, PushDelivery::Gap);

    let s0_msg = tokio::time::timeout(Duration::from_secs(2), rx_s0.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(s0_msg, PushDelivery::Frame(_, _)));

    let long_msg = tokio::time::timeout(Duration::from_secs(2), rx_long.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(long_msg, PushDelivery::Frame(_, _)));

    for rx in &mut idle_rxs {
        let fallback_only = tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let PushDelivery::Frame(_, body) = fallback_only else {
            panic!("expected fallback frame only");
        };
        assert!(body.is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), rx.recv())
                .await
                .is_err()
        );
    }

    drop(idle_guards);
    sess.close();
    shutdown.cancel();
}

#[tokio::test]
async fn session_concurrent_subscribe_singleflight_leader_cancel_and_error() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let shutdown = CancellationToken::new();
    let sub_seen = Arc::new(tokio::sync::Notify::new());
    let sub_release = Arc::new(tokio::sync::Notify::new());
    let fail_next_sub = Arc::new(AtomicBool::new(false));
    let sub_count = Arc::new(AtomicU32::new(0));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let sub_seen_srv = Arc::clone(&sub_seen);
    let sub_release_srv = Arc::clone(&sub_release);
    let fail_next_srv = Arc::clone(&fail_next_sub);
    let sub_count_srv = Arc::clone(&sub_count);
    let shutdown_srv = shutdown.clone();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let io = TokioIo::new(stream);
        let _ = http1::Builder::new()
            .serve_connection(
                io,
                service_fn(move |mut req: Request<Incoming>| {
                    let sub_seen = Arc::clone(&sub_seen_srv);
                    let sub_release = Arc::clone(&sub_release_srv);
                    let fail_next = Arc::clone(&fail_next_srv);
                    let sub_count = Arc::clone(&sub_count_srv);
                    let cancel = shutdown_srv.clone();
                    async move {
                        let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                        tokio::spawn(async move {
                            let Ok(mut ws) = fut.await else {
                                return;
                            };
                            if !run_handshake_on_ws(&mut ws).await {
                                return;
                            }
                            while let Some(frame) = ws.next().await {
                                if frame.opcode() == OpCode::Close {
                                    break;
                                }
                                if frame.opcode() != OpCode::Binary {
                                    continue;
                                }
                                let Ok(DecodedFrame::Request {
                                    cmd, req_id, body, ..
                                }) = decode_frame(&frame.into_payload())
                                else {
                                    continue;
                                };
                                if cmd == QuoteCommand::Subscribe as u8 {
                                    let req =
                                        longbridge_proto::quote::SubscribeRequest::decode(body)
                                            .unwrap();
                                    let idx = sub_count.fetch_add(1, Ordering::SeqCst);
                                    sub_seen.notify_one();
                                    if idx == 0 || idx == 2 {
                                        tokio::select! {
                                            _ = cancel.cancelled() => return,
                                            _ = sub_release.notified() => {}
                                        }
                                    }
                                    if fail_next.swap(false, Ordering::AcqRel) {
                                        let err = longbridge_proto::Error {
                                            code: 301604,
                                            msg: "sub denied".to_owned(),
                                        };
                                        let resp = encode_response_frame(
                                            0,
                                            cmd,
                                            req_id,
                                            1,
                                            &err.encode_to_vec(),
                                        );
                                        let _ = ws.send(Frame::binary(resp)).await;
                                    } else {
                                        let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
                                        let _ = ws.send(Frame::binary(resp)).await;
                                        let sym = req.symbol.first().cloned().unwrap_or_default();
                                        let pq = PushQuote {
                                            symbol: sym,
                                            sequence: 1,
                                            last_done: "155.00".to_owned(),
                                            timestamp: ny_ts(2026, 7, 2, 10, 0),
                                            ..PushQuote::default()
                                        };
                                        let _ = ws
                                            .send(Frame::binary(encode_push_frame(
                                                0,
                                                QuoteCommand::PushQuoteData as u8,
                                                &pq.encode_to_vec(),
                                            )))
                                            .await;
                                    }
                                } else {
                                    let resp = encode_response_frame(0, cmd, req_id, 0, &[]);
                                    let _ = ws.send(Frame::binary(resp)).await;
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

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let cancel = CancellationToken::new();
    let sess = QuoteSession::connect(&ctx, &endpoints, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();

    let cancel_a = CancellationToken::new();
    let s_a = Arc::clone(&sess);
    let c_a = cancel_a.clone();
    let task_a = tokio::spawn(async move {
        s_a.subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &c_a,
        )
        .await
    });
    sub_seen.notified().await;

    let s_b = Arc::clone(&sess);
    let c_b = cancel.clone();
    let task_b = tokio::spawn(async move {
        s_b.subscribe_push(
            SmolStr::new_static("AAPL.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &c_b,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    cancel_a.cancel();
    assert_eq!(task_a.await.unwrap().err(), Some(MarketError::Cancelled));
    sub_release.notify_one();

    let (mut rx_b, guard_b) = tokio::time::timeout(Duration::from_secs(2), task_b)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), rx_b.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(msg, PushDelivery::Frame(_, _)));
    drop(guard_b);

    fail_next_sub.store(true, Ordering::Release);
    let s_c = Arc::clone(&sess);
    let c_c = cancel.clone();
    let task_c = tokio::spawn(async move {
        s_c.subscribe_push(
            SmolStr::new_static("MSFT.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &c_c,
        )
        .await
    });
    sub_seen.notified().await;

    let s_d = Arc::clone(&sess);
    let c_d = cancel.clone();
    let task_d = tokio::spawn(async move {
        s_d.subscribe_push(
            SmolStr::new_static("MSFT.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &c_d,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    sub_release.notify_one();

    assert!(matches!(
        task_c.await.unwrap(),
        Err(MarketError::Protocol { .. })
    ));
    assert!(matches!(
        task_d.await.unwrap(),
        Err(MarketError::Protocol { .. })
    ));

    let (mut rx_e, _g_e) = sess
        .subscribe_push(
            SmolStr::new_static("MSFT.US"),
            vec![SubType::Quote as i32],
            vec![QuoteCommand::PushQuoteData as u8],
            &cancel,
        )
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), rx_e.recv())
            .await
            .unwrap()
            .is_some()
    );

    sess.close();
    shutdown.cancel();
}

#[tokio::test]
async fn session_drop_safe_rpc_cancel_malformed_actor_frame_and_gzip_bomb_propagation() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let shutdown = CancellationToken::new();
    let send_corrupt = Arc::new(tokio::sync::Notify::new());
    let send_bomb = Arc::new(AtomicBool::new(false));
    let hold_first = Arc::new(AtomicBool::new(true));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let send_corrupt_srv = Arc::clone(&send_corrupt);
    let send_bomb_srv = Arc::clone(&send_bomb);
    let hold_first_srv = Arc::clone(&hold_first);
    let shutdown_srv = shutdown.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let send_corrupt = Arc::clone(&send_corrupt_srv);
            let send_bomb = Arc::clone(&send_bomb_srv);
            let hold_first = Arc::clone(&hold_first_srv);
            let cancel = shutdown_srv.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let send_corrupt = Arc::clone(&send_corrupt);
                            let send_bomb = Arc::clone(&send_bomb);
                            let hold_first = Arc::clone(&hold_first);
                            let cancel = cancel.clone();
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let Ok(mut ws) = fut.await else {
                                        return;
                                    };
                                    if !run_handshake_on_ws(&mut ws).await {
                                        return;
                                    }
                                    loop {
                                        tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => break,
                                            _ = send_corrupt.notified() => {
                                                let frame = if send_bomb.load(Ordering::Acquire) {
                                                    let zeros = vec![0u8; MAX_BODY_BYTES + 1024 * 1024];
                                                    encode_push_frame(
                                                        FLAG_GZIP,
                                                        QuoteCommand::PushQuoteData as u8,
                                                        &zeros,
                                                    )
                                                } else {
                                                    Bytes::from_static(&[0xFF])
                                                };
                                                let _ = ws.send(Frame::binary(frame)).await;
                                            }
                                            next = ws.next() => {
                                                let Some(frame) = next else {
                                                    break;
                                                };
                                                if frame.opcode() == OpCode::Close {
                                                    break;
                                                }
                                                if frame.opcode() != OpCode::Binary {
                                                    continue;
                                                }
                                                if let Ok(DecodedFrame::Request { cmd, req_id, .. }) =
                                                    decode_frame(&frame.into_payload())
                                                {
                                                    if cmd == QuoteCommand::QuerySecurityQuote as u8
                                                        && hold_first.swap(false, Ordering::AcqRel)
                                                    {
                                                        continue;
                                                    }
                                                    let out = SecurityQuoteResponse::default();
                                                    let ack = encode_response_frame(
                                                        0,
                                                        cmd,
                                                        req_id,
                                                        0,
                                                        &out.encode_to_vec(),
                                                    );
                                                    let _ = ws.send(Frame::binary(ack)).await;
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

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let cancel = CancellationToken::new();

    let sess = QuoteSession::connect(&ctx, &endpoints, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    let req = MultiSecurityRequest {
        symbol: vec!["AAPL.US".to_owned()],
    };
    assert!(
        tokio::time::timeout(
            Duration::from_millis(25),
            sess.rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &req, &cancel),
        )
        .await
        .is_err()
    );
    assert!(
        sess.rpc_proto(QuoteCommand::QuerySecurityQuote as u8, &req, &cancel)
            .await
            .is_ok()
    );
    sess.close();

    let adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let mut s_malformed = adapter.subscribe_ticker(&ctx, key.clone()).await.unwrap();
    send_corrupt.notify_waiters();
    assert_eq!(
        wait_closed(&mut s_malformed).await,
        StreamCloseReason::Protocol
    );

    send_bomb.store(true, Ordering::Release);
    let mut s_bomb = adapter.subscribe_ticker(&ctx, key).await.unwrap();
    send_corrupt.notify_waiters();
    assert_eq!(wait_closed(&mut s_bomb).await, StreamCloseReason::Protocol);

    adapter.disconnect();
    shutdown.cancel();
}

#[tokio::test]
async fn adapter_metric_gate_race_cancellable_calendar_creds_and_semantic_edge_cases() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let ws_mode = Arc::new(Mutex::new(WsServerMode::Normal));
    let ws_log = Arc::new(WsServerLog::default());
    let ws_addr = spawn_longbridge_ws_server(Arc::clone(&ws_mode), Arc::clone(&ws_log)).await;

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    let key = ListingKey::new(us_route(), "AAPL/USD");

    let (ctx_hang_creds, _) = build_context(Arc::new(HangingSecretStore), LongbridgeRegion::Global);
    let cancel_cred = CancellationToken::new();
    let trigger_cred = cancel_cred.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger_cred.cancel();
    });
    assert_eq!(
        QuoteSession::connect(
            &ctx_hang_creds,
            &endpoints,
            1,
            LongbridgeRegion::Global,
            &cancel_cred
        )
        .await
        .err(),
        Some(MarketError::Cancelled)
    );
    let hang_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let cancel_cat = CancellationToken::new();
    let trigger_cat = cancel_cat.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger_cat.cancel();
    });
    assert_eq!(
        hang_adapter
            .load_catalog(&ctx_hang_creds, &cancel_cat)
            .await
            .err(),
        Some(MarketError::Cancelled)
    );

    let zero_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let connects_before = ws_log.connect_count.load(Ordering::SeqCst);
    assert_eq!(
        zero_adapter
            .candles(
                &ctx,
                CandleQuery {
                    listing: key.clone(),
                    timeframe: TimeFrame::Minute1,
                    adjustment: Adjustment::None,
                    start: None,
                    end: None,
                    limit: 0,
                },
            )
            .await
            .unwrap(),
        Vec::new()
    );
    assert_eq!(
        zero_adapter.trades(&ctx, key.clone(), 0).await.unwrap(),
        Vec::new()
    );
    assert_eq!(ws_log.connect_count.load(Ordering::SeqCst), connects_before);

    let t_fwd_start = UnixMillis::from_secs(ny_ts(2026, 7, 2, 9, 30)).unwrap();
    let fwd_one = zero_adapter
        .candles(
            &ctx,
            CandleQuery {
                listing: key.clone(),
                timeframe: TimeFrame::Minute5,
                adjustment: Adjustment::None,
                start: Some(t_fwd_start),
                end: None,
                limit: 1,
            },
        )
        .await
        .unwrap();
    assert_eq!(fwd_one.len(), 1);
    assert_eq!(fwd_one[0].open_time, t_fwd_start);

    let live_bar_ts = ny_ts(2026, 7, 2, 10, 0);
    let live_bucket = UnixMillis::from_secs(live_bar_ts).unwrap();
    let raw_bar = Candlestick {
        open: "100".to_owned(),
        high: "101".to_owned(),
        low: "99".to_owned(),
        close: "100.5".to_owned(),
        volume: 100,
        turnover: "10050".to_owned(),
        timestamp: live_bar_ts,
        trade_session: 0,
    };
    assert!(
        !parse_candlestick(&raw_bar, Some(live_bucket))
            .unwrap()
            .is_closed
    );
    assert!(
        parse_candlestick(&raw_bar, UnixMillis::from_secs(live_bar_ts + 60),)
            .unwrap()
            .is_closed
    );

    assert!(
        parse_security_quote(
            key.clone(),
            &SecurityQuote {
                symbol: "AAPL.US".to_owned(),
                last_done: "-10.00".to_owned(),
                timestamp: live_bar_ts,
                ..SecurityQuote::default()
            },
        )
        .is_none()
    );
    assert!(
        parse_push_quote(
            key.clone(),
            &PushQuote {
                symbol: "AAPL.US".to_owned(),
                last_done: "-10.00".to_owned(),
                timestamp: live_bar_ts,
                ..PushQuote::default()
            },
        )
        .is_none()
    );

    let mut trade_stream = zero_adapter
        .subscribe_trades(&ctx, key.clone())
        .await
        .unwrap();
    let live_t1 = next_item(&mut trade_stream).await;
    let live_t2 = next_item(&mut trade_stream).await;
    assert_ne!(live_t1.id & (1u64 << 63), 0);
    assert_ne!(live_t2.id & (1u64 << 63), 0);
    assert!(live_t2.id > live_t1.id);
    drop(trade_stream);

    let mut native_map = ahash::AHashMap::new();
    native_map.insert(SmolStr::new_static("AAPL.US"), key.clone());
    let merged = merge_equity_snapshots(
        &native_map,
        &[SecurityQuote {
            symbol: "aapl.us".to_owned(),
            last_done: "150.00".to_owned(),
            timestamp: live_bar_ts,
            ..SecurityQuote::default()
        }],
        &[SecurityCalcIndex {
            symbol: "aapl.us".to_owned(),
            volume_ratio: "1.25".to_owned(),
            ..SecurityCalcIndex::default()
        }],
    );
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].volume_ratio, Some(Decimal::new(125, 2)));

    let metrics_rx = ctx.ws_pool.subscribe_metrics();
    let race_adapter = LongbridgeAdapter::with_endpoints(endpoints.clone());
    let (stale_epoch, stale_ac) = race_adapter.current_epoch_and_token();
    let fresh_1 = QuoteSession::connect(
        &ctx,
        &endpoints,
        1,
        LongbridgeRegion::Global,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    race_adapter.disconnect();
    let _ = race_adapter.ticker(&ctx, key.clone()).await.unwrap();
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    assert_eq!(
        race_adapter
            .commit_session(
                &ctx,
                stale_epoch,
                &stale_ac,
                &CancellationToken::new(),
                Arc::clone(&fresh_1),
            )
            .err(),
        Some(MarketError::Cancelled)
    );
    assert!(fresh_1.is_closed());
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        metrics_rx
            .borrow()
            .iter()
            .any(|m| m.id.as_str() == LONGBRIDGE_METRIC_ID)
    );
    race_adapter.disconnect();

    *ws_mode.lock() = WsServerMode::Normal;
    let cal_adapter = Arc::new(LongbridgeAdapter::with_endpoints(LongbridgeEndpoints {
        rpc_timeout: Duration::from_secs(5),
        ..endpoints
    }));
    let _ = cal_adapter.ticker(&ctx, key.clone()).await.unwrap();
    *ws_mode.lock() = WsServerMode::HangOnRpc;

    let ad1 = Arc::clone(&cal_adapter);
    let ctx1 = ctx.clone();
    let k1 = key.clone();
    let t_holder = tokio::spawn(async move {
        ad1.subscribe_candles(&ctx1, k1, TimeFrame::Minute1, Adjustment::None)
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let ad2 = Arc::clone(&cal_adapter);
    let ctx2 = ctx.clone();
    let k2 = key;
    let t_waiter = tokio::spawn(async move {
        ad2.subscribe_candles(&ctx2, k2, TimeFrame::Minute1, Adjustment::None)
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let t_disc = std::time::Instant::now();
    cal_adapter.disconnect();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), t_waiter)
            .await
            .unwrap()
            .unwrap()
            .err(),
        Some(MarketError::Cancelled)
    );
    assert!(t_disc.elapsed() < Duration::from_secs(1));
    let _ = tokio::time::timeout(Duration::from_secs(1), t_holder).await;

    zero_adapter.disconnect();
}

#[tokio::test]
async fn session_ws_write_error_fails_fast_and_adapter_backpressure_emits_gap() {
    let http_state = Arc::new(Mutex::new(MockHttpState::default()));
    let http_addr = spawn_http_server(Arc::clone(&http_state)).await;
    let shutdown = CancellationToken::new();
    let drop_ws = Arc::new(tokio::sync::Notify::new());
    let burst_all = Arc::new(tokio::sync::Notify::new());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let drop_ws_srv = Arc::clone(&drop_ws);
    let burst_all_srv = Arc::clone(&burst_all);
    let shutdown_srv = shutdown.clone();
    let conn_idx = Arc::new(AtomicU32::new(0));
    let conn_idx_srv = Arc::clone(&conn_idx);

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let idx = conn_idx_srv.fetch_add(1, Ordering::SeqCst);
            let drop_ws = Arc::clone(&drop_ws_srv);
            let burst_all = Arc::clone(&burst_all_srv);
            let cancel = shutdown_srv.clone();
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let drop_ws = Arc::clone(&drop_ws);
                            let burst_all = Arc::clone(&burst_all);
                            let cancel = cancel.clone();
                            async move {
                                let (resp, fut) = yawc::WebSocket::upgrade(&mut req).unwrap();
                                tokio::spawn(async move {
                                    let Ok(mut ws) = fut.await else {
                                        return;
                                    };
                                    if !run_handshake_on_ws(&mut ws).await {
                                        return;
                                    }
                                    if idx == 0 {
                                        tokio::select! {
                                            _ = cancel.cancelled() => {}
                                            _ = drop_ws.notified() => {}
                                        }
                                        drop(ws);
                                        return;
                                    }
                                    let ts = ny_ts(2026, 7, 2, 10, 0);
                                    loop {
                                        tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => break,
                                            _ = burst_all.notified() => {
                                                for seq in 1..=300i64 {
                                                    let pq = PushQuote {
                                                        symbol: "AAPL.US".to_owned(),
                                                        sequence: seq,
                                                        last_done: "150.00".to_owned(),
                                                        timestamp: ts,
                                                        current_volume: 1,
                                                        current_turnover: "150".to_owned(),
                                                        ..PushQuote::default()
                                                    };
                                                    let _ = ws
                                                        .send(Frame::binary(encode_push_frame(
                                                            0,
                                                            QuoteCommand::PushQuoteData as u8,
                                                            &pq.encode_to_vec(),
                                                        )))
                                                        .await;
                                                    let pd = PushDepth {
                                                        symbol: "AAPL.US".to_owned(),
                                                        sequence: seq,
                                                        bid: vec![Depth {
                                                            position: 1,
                                                            price: "149.90".to_owned(),
                                                            volume: 10,
                                                            order_num: 1,
                                                        }],
                                                        ask: Vec::new(),
                                                    };
                                                    let _ = ws
                                                        .send(Frame::binary(encode_push_frame(
                                                            0,
                                                            QuoteCommand::PushDepthData as u8,
                                                            &pd.encode_to_vec(),
                                                        )))
                                                        .await;
                                                    let pt = PushTrade {
                                                        symbol: "AAPL.US".to_owned(),
                                                        sequence: 0,
                                                        trade: vec![Trade {
                                                            price: "150.00".to_owned(),
                                                            volume: 1,
                                                            timestamp: ts,
                                                            trade_type: String::new(),
                                                            direction: 2,
                                                            trade_session: 0,
                                                        }],
                                                    };
                                                    let _ = ws
                                                        .send(Frame::binary(encode_push_frame(
                                                            0,
                                                            QuoteCommand::PushTradeData as u8,
                                                            &pt.encode_to_vec(),
                                                        )))
                                                        .await;
                                                }
                                            }
                                            next = ws.next() => {
                                                let Some(frame) = next else {
                                                    break;
                                                };
                                                if frame.opcode() == OpCode::Close {
                                                    break;
                                                }
                                                if frame.opcode() != OpCode::Binary {
                                                    continue;
                                                }
                                                if let Ok(DecodedFrame::Request { cmd, req_id, .. }) =
                                                    decode_frame(&frame.into_payload())
                                                {
                                                    let body = if cmd == QuoteCommand::QueryMarketTradeDay as u8 {
                                                        MarketTradeDayResponse {
                                                            trade_day: vec!["20260702".to_owned()],
                                                            half_trade_day: Vec::new(),
                                                        }
                                                        .encode_to_vec()
                                                    } else {
                                                        Vec::new()
                                                    };
                                                    let ack = encode_response_frame(0, cmd, req_id, 0, &body);
                                                    let _ = ws.send(Frame::binary(ack)).await;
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

    let secrets = populated_secrets("").await;
    let (ctx, _) = build_context(secrets, LongbridgeRegion::Global);
    let endpoints = LongbridgeEndpoints {
        http_origin: SmolStr::new(format!("http://{http_addr}")),
        ws_origin: SmolStr::new(format!("ws://{ws_addr}/v2")),
        nasdaq_listed_url: SmolStr::new(format!("http://{http_addr}/nasdaqlisted.txt")),
        other_listed_url: SmolStr::new(format!("http://{http_addr}/otherlisted.txt")),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(30),
        rpc_timeout: Duration::from_secs(30),
    };
    let cancel = CancellationToken::new();

    let sess = QuoteSession::connect(&ctx, &endpoints, 1, LongbridgeRegion::Global, &cancel)
        .await
        .unwrap();
    drop_ws.notify_one();
    let t0 = std::time::Instant::now();
    let big_req = SecurityRequest {
        symbol: "A".repeat(2 * 1024 * 1024),
    };
    let err = sess
        .rpc_proto(QuoteCommand::QueryDepth as u8, &big_req, &cancel)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(
            err,
            MarketError::Network { .. } | MarketError::ServiceClosed
        ),
        "expected fast network/closed failure, got {err:?}"
    );
    assert!(t0.elapsed() < Duration::from_secs(2));
    sess.close();

    let adapter = LongbridgeAdapter::with_endpoints(endpoints);
    let key = ListingKey::new(us_route(), "AAPL/USD");
    let mut s_candles = adapter
        .subscribe_candles(&ctx, key.clone(), TimeFrame::Minute1, Adjustment::None)
        .await
        .unwrap();
    let mut s_book = adapter
        .subscribe_order_book(&ctx, key.clone(), 5)
        .await
        .unwrap();
    let mut s_trades = adapter.subscribe_trades(&ctx, key.clone()).await.unwrap();
    let mut s_ticker = adapter.subscribe_ticker(&ctx, key).await.unwrap();

    burst_all.notify_one();
    tokio::time::sleep(Duration::from_millis(120)).await;

    async fn assert_gap<T>(stream: &mut data_core::stream::DataStream<T>) {
        let mut saw_gap = false;
        for _ in 0..400 {
            match tokio::time::timeout(Duration::from_secs(1), stream.recv()).await {
                Ok(Some(StreamEvent::GapDetected)) => {
                    saw_gap = true;
                    break;
                }
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(
            saw_gap,
            "expected StreamEvent::GapDetected under backpressure"
        );
    }

    assert_gap(&mut s_candles).await;
    assert_gap(&mut s_book).await;
    assert_gap(&mut s_trades).await;
    assert_gap(&mut s_ticker).await;

    adapter.disconnect();
    shutdown.cancel();
}
