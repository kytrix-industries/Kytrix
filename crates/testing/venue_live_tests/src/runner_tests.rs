use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use config::schema::LongbridgeRegion;
use data_core::{decimal::Decimal, stream::StreamCloseReason, time::UnixMillis};
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{Candle, MarketTrade, OrderBookLevel, OrderBookSnapshot, Ticker, TradeSide},
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventRef, PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOptionSummary, PredictionOracleStatus,
        PredictionOrderBook, PredictionPricePoint, PredictionSeries, PredictionTrade,
    },
    venue::{
        BINANCE_SPOT, CapabilitySet, POLYMARKET_PREDICT, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use market_runtime::adapter::LoadedCatalog;
use smol_str::SmolStr;

use crate::runner::{
    CANONICAL_VENUES, CliError, CliOptions, CredentialEnvError, DEFAULT_RETRIES,
    ENV_KALSHI_API_KEY, ENV_KALSHI_PRIVATE_KEY, ENV_KALSHI_PRIVATE_KEY_PATH,
    ENV_LONGBRIDGE_ACCESS_TOKEN, ENV_LONGBRIDGE_APP_KEY, ENV_LONGBRIDGE_APP_SECRET,
    ENV_LONGBRIDGE_REGION, ProbeFailure, VenueReport, VenueStatus, backoff_delay, check_candles,
    check_no_unresolved_template_title, check_order_book, check_prediction_candles,
    check_prediction_event_card, check_prediction_event_detail, check_prediction_order_book,
    check_prediction_series, check_prediction_trades, check_ticker, check_trades,
    execute_with_retries, load_kalshi_env_credentials_with, load_longbridge_env_credentials_with,
    parse_cli_args, parse_longbridge_region, parse_venues_csv, pick_preferred_listing,
};

fn zero_delay(_: u32) -> Duration {
    Duration::ZERO
}

fn s(raw: &str) -> String {
    raw.to_owned()
}

#[test]
fn cli_defaults_to_all_venues_and_default_retries() {
    let opts = parse_cli_args(Vec::<String>::new()).expect("default cli parses");
    assert_eq!(
        opts,
        CliOptions {
            venues: CANONICAL_VENUES.to_vec(),
            retries: DEFAULT_RETRIES,
            show_help: false,
        }
    );
}

#[test]
fn cli_parses_venues_csv_and_retries_forms() {
    let opts = parse_cli_args([
        s("--venues"),
        s("binance, OKX, polymarket, binance"),
        s("--retries=4"),
    ])
    .expect("cli parses");
    assert_eq!(
        opts.venues,
        vec![VenueId::Binance, VenueId::Okx, VenueId::Polymarket]
    );
    assert_eq!(opts.retries, 4);
    assert!(!opts.show_help);

    let all_opts = parse_cli_args([s("--venues=all"), s("--retries"), s("0")]).expect("all parses");
    assert_eq!(all_opts.venues, CANONICAL_VENUES.to_vec());
    assert_eq!(all_opts.retries, 0);

    let help_opts = parse_cli_args([s("-h")]).expect("help parses");
    assert!(help_opts.show_help);
}

#[test]
fn cli_rejects_invalid_flags_and_values() {
    assert_eq!(
        parse_cli_args([s("--venues")]),
        Err(CliError::MissingValue("--venues"))
    );
    assert_eq!(
        parse_cli_args([s("--retries")]),
        Err(CliError::MissingValue("--retries"))
    );
    assert_eq!(
        parse_cli_args([s("--venues"), s("coinbase")]),
        Err(CliError::InvalidVenue(s("coinbase")))
    );
    assert_eq!(parse_venues_csv(" , , "), Err(CliError::EmptyVenues));
    assert_eq!(
        parse_cli_args([s("--retries"), s("abc")]),
        Err(CliError::InvalidRetries(s("abc")))
    );
    assert_eq!(
        parse_cli_args([s("--unknown")]),
        Err(CliError::UnexpectedArgument(s("--unknown")))
    );
}

#[test]
fn retry_classification_distinguishes_transient_and_protocol_errors() {
    assert!(ProbeFailure::Market(MarketError::Timeout).is_retryable());
    assert!(ProbeFailure::Market(MarketError::RateLimited).is_retryable());
    assert!(
        ProbeFailure::Market(MarketError::Network {
            reason: SmolStr::new_static("reset"),
            retryable: true,
        })
        .is_retryable()
    );
    assert!(
        ProbeFailure::StreamClosed {
            reason: StreamCloseReason::Disconnected,
            received_items: 0,
        }
        .is_retryable()
    );
    assert!(
        ProbeFailure::StepTimeout {
            timeout_ms: 5000,
            phase: "rest_call",
        }
        .is_retryable()
    );

    assert!(
        !ProbeFailure::Market(MarketError::Protocol {
            reason: SmolStr::new_static("missing field"),
        })
        .is_retryable()
    );
    assert!(
        !ProbeFailure::Market(MarketError::InvalidRequest {
            reason: SmolStr::new_static("bad symbol"),
        })
        .is_retryable()
    );
    assert!(
        !ProbeFailure::Market(MarketError::CredentialsRequired(VenueId::Kalshi)).is_retryable()
    );
    assert!(
        !ProbeFailure::Market(MarketError::Network {
            reason: SmolStr::new_static("http 451"),
            retryable: false,
        })
        .is_retryable()
    );
    assert!(!ProbeFailure::Market(MarketError::NoOrderBook).is_retryable());
    assert!(!ProbeFailure::assertion("crossed book").is_retryable());
    assert!(
        !ProbeFailure::StreamClosed {
            reason: StreamCloseReason::Protocol,
            received_items: 0,
        }
        .is_retryable()
    );
    assert!(
        !ProbeFailure::StreamClosed {
            reason: StreamCloseReason::Authentication,
            received_items: 0,
        }
        .is_retryable()
    );
    assert!(
        !ProbeFailure::StreamClosed {
            reason: StreamCloseReason::ResyncFailed,
            received_items: 0,
        }
        .is_retryable()
    );
}

#[test]
fn backoff_delay_scales_exponentially_with_cap() {
    assert_eq!(backoff_delay(0), Duration::from_secs(1));
    assert_eq!(backoff_delay(1), Duration::from_secs(2));
    assert_eq!(backoff_delay(2), Duration::from_secs(4));
    assert_eq!(backoff_delay(3), Duration::from_secs(8));
    assert_eq!(backoff_delay(4), Duration::from_secs(16));
    assert_eq!(backoff_delay(10), Duration::from_secs(16));
}

#[test]
fn protocol_and_assertion_errors_never_retry() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime builds");

    rt.block_on(async {
        let protocol_calls = AtomicU32::new(0);
        let protocol_retries = AtomicU32::new(0);
        let err = execute_with_retries(
            3,
            zero_delay,
            || {
                protocol_calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err::<(), ProbeFailure>(ProbeFailure::Market(MarketError::Protocol {
                        reason: SmolStr::new_static("schema mismatch"),
                    }))
                }
            },
            |_| Ok(s("ok")),
            |_, _, _, _| {
                protocol_retries.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .expect_err("protocol error must fail");
        assert_eq!(protocol_calls.load(Ordering::SeqCst), 1);
        assert_eq!(protocol_retries.load(Ordering::SeqCst), 0);
        assert!(!err.is_retryable());

        let assert_calls = AtomicU32::new(0);
        let assert_retries = AtomicU32::new(0);
        let err = execute_with_retries(
            3,
            zero_delay,
            || {
                assert_calls.fetch_add(1, Ordering::SeqCst);
                async { Ok::<u32, ProbeFailure>(42) }
            },
            |_| Err(ProbeFailure::assertion("invariant violated")),
            |_, _, _, _| {
                assert_retries.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .expect_err("assertion failure must fail fast");
        assert_eq!(assert_calls.load(Ordering::SeqCst), 1);
        assert_eq!(assert_retries.load(Ordering::SeqCst), 0);
        assert_eq!(err, ProbeFailure::assertion("invariant violated"));
    });
}

#[test]
fn transient_errors_retry_and_recover_or_exhaust() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime builds");

    rt.block_on(async {
        let attempts = AtomicU32::new(0);
        let retries_logged = AtomicU32::new(0);
        let (val, detail) = execute_with_retries(
            2,
            zero_delay,
            || {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Err(ProbeFailure::Market(MarketError::Timeout))
                    } else {
                        Ok(99u32)
                    }
                }
            },
            |v| Ok(format!("v={v}")),
            |_, _, _, _| {
                retries_logged.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .expect("third attempt succeeds");
        assert_eq!(val, 99);
        assert_eq!(detail, "v=99");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(retries_logged.load(Ordering::SeqCst), 2);

        let exhausted = AtomicU32::new(0);
        let err = execute_with_retries(
            2,
            zero_delay,
            || {
                exhausted.fetch_add(1, Ordering::SeqCst);
                async { Err::<u32, ProbeFailure>(ProbeFailure::Market(MarketError::RateLimited)) }
            },
            |_| Ok(s("ok")),
            |_, _, _, _| {},
        )
        .await
        .expect_err("exhausted retries fail");
        assert_eq!(exhausted.load(Ordering::SeqCst), 3);
        assert_eq!(err, ProbeFailure::Market(MarketError::RateLimited));
    });
}

#[test]
fn kalshi_env_credential_loading_handles_missing_inline_and_file() {
    let empty: BTreeMap<&str, String> = BTreeMap::new();
    assert!(
        load_kalshi_env_credentials_with(|k| empty.get(k).cloned())
            .expect("missing creds is ok")
            .is_none()
    );

    let mut inline = BTreeMap::new();
    inline.insert(ENV_KALSHI_API_KEY, s("key-id-123"));
    inline.insert(ENV_KALSHI_PRIVATE_KEY, s("pem-body"));
    let creds = load_kalshi_env_credentials_with(|k| inline.get(k).cloned())
        .expect("inline creds load")
        .expect("creds present");
    assert_eq!(creds.api_key.as_str(), "key-id-123");
    assert_eq!(creds.private_key.as_str(), "pem-body");

    let dir = tempfile::tempdir().expect("tempdir");
    let pem_path = dir.path().join("kalshi.pem");
    std::fs::write(&pem_path, "FILE-PEM-CONTENT").expect("write pem");

    let mut from_file = BTreeMap::new();
    from_file.insert(ENV_KALSHI_API_KEY, s("key-file"));
    from_file.insert(
        ENV_KALSHI_PRIVATE_KEY_PATH,
        pem_path.to_string_lossy().into_owned(),
    );
    let file_creds = load_kalshi_env_credentials_with(|k| from_file.get(k).cloned())
        .expect("file creds load")
        .expect("file creds present");
    assert_eq!(file_creds.api_key.as_str(), "key-file");
    assert_eq!(file_creds.private_key.as_str(), "FILE-PEM-CONTENT");

    let mut missing_file = BTreeMap::new();
    missing_file.insert(ENV_KALSHI_API_KEY, s("key-missing"));
    missing_file.insert(
        ENV_KALSHI_PRIVATE_KEY_PATH,
        dir.path()
            .join("nonexistent.pem")
            .to_string_lossy()
            .into_owned(),
    );
    let err = load_kalshi_env_credentials_with(|k| missing_file.get(k).cloned())
        .err()
        .expect("missing file path must error");
    assert!(matches!(err, CredentialEnvError::ReadFile { .. }));
}

#[test]
fn longbridge_env_credential_loading_and_region_parsing() {
    let empty: BTreeMap<&str, String> = BTreeMap::new();
    assert!(
        load_longbridge_env_credentials_with(|k| empty.get(k).cloned())
            .expect("missing creds is ok")
            .is_none()
    );

    assert_eq!(
        parse_longbridge_region("global").expect("global"),
        LongbridgeRegion::Global
    );
    assert_eq!(
        parse_longbridge_region("HK").expect("hk"),
        LongbridgeRegion::Global
    );
    assert_eq!(
        parse_longbridge_region("sg").expect("sg"),
        LongbridgeRegion::Global
    );
    assert_eq!(
        parse_longbridge_region("cn").expect("cn"),
        LongbridgeRegion::China
    );
    assert_eq!(
        parse_longbridge_region("CHINA").expect("china"),
        LongbridgeRegion::China
    );
    assert!(matches!(
        parse_longbridge_region("eu"),
        Err(CredentialEnvError::InvalidRegion { .. })
    ));

    let mut env = BTreeMap::new();
    env.insert(ENV_LONGBRIDGE_APP_KEY, s("app-k"));
    env.insert(ENV_LONGBRIDGE_APP_SECRET, s("app-s"));
    env.insert(ENV_LONGBRIDGE_ACCESS_TOKEN, s("tok"));
    env.insert(ENV_LONGBRIDGE_REGION, s("cn"));
    let creds = load_longbridge_env_credentials_with(|k| env.get(k).cloned())
        .expect("longbridge creds load")
        .expect("present");
    assert_eq!(creds.app_key.as_str(), "app-k");
    assert_eq!(creds.app_secret.as_str(), "app-s");
    assert_eq!(creds.access_token.as_str(), "tok");
    assert_eq!(creds.region, LongbridgeRegion::China);
}

#[test]
fn assertion_helpers_validate_market_and_prediction_invariants() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let listing = ListingKey::new(route, "BTC/USDT");

    let valid_candles = vec![
        Candle {
            open_time: UnixMillis::new(1_700_000_000_000).expect("ts"),
            open: Decimal::from(100),
            high: Decimal::from(110),
            low: Decimal::from(95),
            close: Decimal::from(105),
            volume: Decimal::from(10),
            quote_volume: Decimal::from(1000),
            is_closed: true,
        },
        Candle {
            open_time: UnixMillis::new(1_700_000_060_000).expect("ts"),
            open: Decimal::from(105),
            high: Decimal::from(115),
            low: Decimal::from(104),
            close: Decimal::from(112),
            volume: Decimal::from(12),
            quote_volume: Decimal::from(1300),
            is_closed: false,
        },
    ];
    assert!(check_candles(&valid_candles).is_ok());
    assert!(check_candles(&[]).is_err());

    let mut broken_ohlc = valid_candles;
    broken_ohlc[0].low = Decimal::from(120);
    assert!(check_candles(&broken_ohlc).is_err());

    let valid_book = OrderBookSnapshot {
        listing: listing.clone(),
        sequence: 1,
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
        bids: vec![
            OrderBookLevel {
                price: Decimal::from(100),
                quantity: Decimal::from(2),
            },
            OrderBookLevel {
                price: Decimal::from(99),
                quantity: Decimal::from(3),
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: Decimal::from(101),
                quantity: Decimal::from(1),
            },
            OrderBookLevel {
                price: Decimal::from(102),
                quantity: Decimal::from(4),
            },
        ],
    };
    assert!(check_order_book(&valid_book).is_ok());

    let mut crossed = valid_book;
    crossed.bids[0].price = Decimal::from(101);
    assert!(check_order_book(&crossed).is_err());

    let trade = MarketTrade {
        id: 1,
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
        side: TradeSide::Buy,
        price: Decimal::from(100),
        quantity: Decimal::from(1),
    };
    assert!(check_trades(&[trade]).is_ok());
    assert!(check_trades(&[]).is_err());

    let ticker = Ticker {
        listing,
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
        monotonic_id: None,
        open: Decimal::from(98),
        high: Some(Decimal::from(105)),
        low: Some(Decimal::from(95)),
        last: Decimal::from(102),
        volume: Decimal::from(500),
        quote_volume: None,
        mark_price: None,
        index_price: None,
    };
    assert!(check_ticker(&ticker).is_ok());

    let pred_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let event = PredictionEventRef {
        route: pred_route,
        event_id: SmolStr::new_static("ev1"),
    };
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event,
            market_id: SmolStr::new_static("m1"),
        },
        leg_id: SmolStr::new_static("tok1"),
    };

    let pred_book = PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(45, 2),
            quantity: Decimal::from(10),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(55, 2),
            quantity: Decimal::from(15),
        }],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
    };
    assert!(check_prediction_order_book(&pred_book, true).is_ok());

    let mut invalid_prob_book = pred_book;
    invalid_prob_book.asks[0].price = Decimal::new(15, 1);
    assert!(check_prediction_order_book(&invalid_prob_book, true).is_err());

    let series = vec![PredictionSeries {
        leg: leg.clone(),
        points: vec![PredictionPricePoint {
            timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
            probability: Decimal::new(52, 2),
        }],
        candles: Vec::new(),
    }];
    assert!(check_prediction_series(&series, 1, false).is_ok());
    assert!(check_prediction_series(&series, 2, false).is_err());
    assert!(check_prediction_series(&series, 1, true).is_err());

    let ohlcv_series = vec![PredictionSeries {
        leg: leg.clone(),
        points: vec![PredictionPricePoint {
            timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
            probability: Decimal::new(52, 2),
        }],
        candles: vec![PredictionCandle {
            timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
            open: Decimal::new(50, 2),
            high: Decimal::new(55, 2),
            low: Decimal::new(48, 2),
            close: Decimal::new(52, 2),
            volume: Decimal::new(100, 0),
            open_interest: Some(Decimal::new(500, 0)),
        }],
    }];
    assert!(check_prediction_series(&ohlcv_series, 1, true).is_ok());
    assert!(check_prediction_series(&ohlcv_series, 1, false).is_err());

    let mut bad_ohlcv = ohlcv_series[0].candles.clone();
    bad_ohlcv[0].low = Decimal::new(60, 2);
    assert!(check_prediction_candles(&bad_ohlcv, &ohlcv_series[0].points, true).is_err());
    bad_ohlcv[0].low = Decimal::new(48, 2);
    bad_ohlcv[0].close = Decimal::new(51, 2);
    assert!(check_prediction_candles(&bad_ohlcv, &ohlcv_series[0].points, true).is_err());
    bad_ohlcv[0].close = Decimal::new(52, 2);
    bad_ohlcv[0].volume = Decimal::new(-1, 0);
    assert!(check_prediction_candles(&bad_ohlcv, &ohlcv_series[0].points, true).is_err());

    let card = PredictionEventCard {
        event: leg.market.event.clone(),
        title: SmolStr::new_static("Will BTC exceed 100k?"),
        category: PredictionCategory {
            key: SmolStr::new_static("crypto"),
            label: SmolStr::new_static("Crypto"),
        },
        tags: vec![SmolStr::new_static("BTC")],
        oracle_status: PredictionOracleStatus::Active,
        options: vec![PredictionOptionSummary {
            label: SmolStr::new_static("Yes"),
            probability: Some(Decimal::new(52, 2)),
            change_24h: Some(Decimal::new(4, 2)),
        }],
        volume: Some(Decimal::new(1000, 0)),
        volume_24h: Some(Decimal::new(250, 0)),
        change_24h: Some(Decimal::new(4, 2)),
        best_bid: Some(Decimal::new(51, 2)),
        best_ask: Some(Decimal::new(53, 2)),
        spread: Some(Decimal::new(2, 2)),
        liquidity: Some(Decimal::new(500, 0)),
        open_interest: Some(Decimal::new(300, 0)),
        end_time: None,
    };
    assert!(check_prediction_event_card(&card).is_ok());

    let mut bad_card = card.clone();
    bad_card.best_bid = Some(Decimal::new(60, 2));
    assert!(check_prediction_event_card(&bad_card).is_err());
    let mut bad_delta = card;
    bad_delta.change_24h = Some(Decimal::new(15, 1));
    assert!(check_prediction_event_card(&bad_delta).is_err());

    let detail = PredictionEventDetail {
        event: leg.market.event.clone(),
        title: SmolStr::new_static("Will BTC exceed 100k?"),
        description: None,
        resolution_source: None,
        external_url: Some(SmolStr::new_static("https://polymarket.com/event/btc-100k")),
        oracle_status: PredictionOracleStatus::Active,
        tags: vec![SmolStr::new_static("BTC")],
        mutually_exclusive: Some(true),
        volume: Some(Decimal::new(1000, 0)),
        volume_24h: Some(Decimal::new(250, 0)),
        liquidity: Some(Decimal::new(500, 0)),
        open_interest: Some(Decimal::new(300, 0)),
        close_time: None,
        end_time: None,
        markets: vec![PredictionMarket {
            market: leg.market.clone(),
            label: SmolStr::new_static("Yes"),
            group_key: SmolStr::new_static("main"),
            group_label: SmolStr::new_static("Main"),
            status: PredictionMarketStatus::Open,
            oracle_status: PredictionOracleStatus::Active,
            resolved_outcome: None,
            headline: true,
            volume: Some(Decimal::new(1000, 0)),
            volume_24h: Some(Decimal::new(250, 0)),
            liquidity: Some(Decimal::new(500, 0)),
            open_interest: Some(Decimal::new(300, 0)),
            change_24h: Some(Decimal::new(4, 2)),
            best_bid: Some(Decimal::new(51, 2)),
            best_ask: Some(Decimal::new(53, 2)),
            tick_size: Some(Decimal::new(1, 2)),
            close_time: None,
            end_time: None,
            description: None,
            condition_id: None,
            legs: vec![PredictionLeg {
                leg: leg.clone(),
                label: SmolStr::new_static("Yes"),
                probability: Some(Decimal::new(52, 2)),
            }],
            default_leg: Some(leg.clone()),
        }],
    };
    assert!(check_prediction_event_detail(&detail, "https://polymarket.com/event/").is_ok());
    assert!(check_prediction_event_detail(&detail, "https://kalshi.com/events/").is_err());

    let mut bad_tick = detail.clone();
    bad_tick.markets[0].tick_size = Some(Decimal::ZERO);
    assert!(check_prediction_event_detail(&bad_tick, "https://polymarket.com/event/").is_err());
    let mut missing_url = detail;
    missing_url.external_url = None;
    assert!(check_prediction_event_detail(&missing_url, "https://polymarket.com/event/").is_err());

    let pred_trade = PredictionTrade {
        trade_id: SmolStr::new_static("t1"),
        leg,
        price: Decimal::new(52, 2),
        size: Decimal::from(10),
        notional: Decimal::new(52, 1),
        side: TradeSide::Buy,
        timestamp: UnixMillis::new(1_700_000_000_000).expect("ts"),
    };
    assert!(check_prediction_trades(&[pred_trade]).is_ok());

    assert!(check_no_unresolved_template_title("Will BTC exceed 100k?").is_ok());
    assert!(check_no_unresolved_template_title("template:btc_price").is_err());
    assert!(check_no_unresolved_template_title("   ").is_err());
}

#[test]
fn preferred_listing_selection_skips_halted_and_prefers_liquid_symbol() {
    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let halted_btc = ListingInfo::new(
        ListingKey::new(route.clone(), "BTC/USDT"),
        Instrument::Spot {
            base: SmolStr::new_static("BTC"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        SmolStr::new_static("BTCUSDT"),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::EMPTY,
    )
    .with_status(ListingStatus::Halted);

    let active_eth = ListingInfo::new(
        ListingKey::new(route.clone(), "ETH/USDT"),
        Instrument::Spot {
            base: SmolStr::new_static("ETH"),
            quote: SmolStr::new_static("USDT"),
            disambiguator: None,
        },
        SmolStr::new_static("ETHUSDT"),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::EMPTY,
    );

    let catalog = LoadedCatalog {
        scopes: vec![ScopeDescriptor {
            route: route.clone(),
            capabilities: CapabilitySet::EMPTY,
            has_catalog: true,
        }],
        listings: vec![halted_btc, active_eth.clone()],
    };

    let picked = pick_preferred_listing(&catalog, &route, &["BTC/USDT", "ETH/USDT"], &["USDT"]);
    assert_eq!(picked, Some(active_eth.key));
}

#[test]
fn venue_report_status_reflects_pass_skip_and_fail() {
    let skipped = VenueReport::skipped(VenueId::Kalshi, "SKIPPED (credentials not configured)");
    assert!(skipped.is_ok());
    assert!(matches!(skipped.status(), VenueStatus::Skipped { .. }));

    let mut passed = VenueReport::new(VenueId::Binance);
    passed.record_pass("load_catalog", Duration::from_millis(120), "ok");
    assert!(passed.is_ok());
    assert_eq!(passed.status(), VenueStatus::Passed { passed: 1 });

    let mut failed = VenueReport::new(VenueId::Okx);
    failed.record_pass("load_catalog", Duration::from_millis(50), "ok");
    failed.record_fail(
        "spot.rest.ticker",
        Duration::from_millis(80),
        &ProbeFailure::assertion("bad last"),
    );
    assert!(!failed.is_ok());
    assert_eq!(
        failed.status(),
        VenueStatus::Failed {
            passed: 1,
            failed: 1
        }
    );
}
