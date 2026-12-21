use data_core::time::UnixMillis;
use kytrix_model::{
    calendar::{MarketSessionKind, test_default_calendar},
    domains::{
        LocalizedLabel, MAX_INDEX_INTRADAY_POINTS, MarketIndexAssetClass, MarketIndexCategory,
        MarketIndexDefinition, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
        MarketIndicesCatalog as WireCatalog,
    },
};
use smol_str::SmolStr;

use crate::model::{
    IntradayBuffer, MarketIndexDirection, MarketIndexQuote, MarketIndexTopic,
    MarketIndicesDataError, MarketIndicesInvalidReason, intraday_bucket_duration_ms,
    prepare_catalog, resolve_session_state,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

#[test]
fn topic_validation_matches_wire_ascii_graphic_rule() {
    assert!(MarketIndexTopic::from_code(".SPX").is_some());
    assert!(MarketIndexTopic::from_code("XAU=").is_some());
    assert!(MarketIndexTopic::from_code("US10Y").is_some());
    assert!(MarketIndexTopic::from_code("").is_none());
    assert!(MarketIndexTopic::from_code("SPX 500").is_none());
    assert!(MarketIndexTopic::from_code(" SPX").is_none());
    assert!(MarketIndexTopic::from_code("SPX\t").is_none());
    assert!(MarketIndexTopic::from_code(&"A".repeat(65)).is_none());
}

#[test]
fn prepare_catalog_validates_metadata_and_maps_fields() {
    let wire = WireCatalog {
        revision: 4,
        categories: vec![MarketIndexCategory {
            code: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("Rates"),
                zh: SmolStr::new_static("利率"),
            },
        }],
        indices: vec![MarketIndexDefinition {
            code: SmolStr::new_static("US10Y"),
            category: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("US 10Y Treasury"),
                zh: SmolStr::new_static("美10年期国债"),
            },
            asset_class: MarketIndexAssetClass::BondYield,
            price_decimals: 3,
            market_id: Some(SmolStr::new_static("XNYS")),
            currency: Some(SmolStr::new_static("USD")),
            featured: true,
        }],
    };
    let catalog = prepare_catalog(wire).expect("valid catalog");
    assert_eq!(catalog.indices.len(), 1);
    let desc = &catalog.indices[0];
    assert_eq!(desc.asset_class, MarketIndexAssetClass::BondYield);
    assert_eq!(desc.price_decimals, 3);
    assert_eq!(desc.market_id.as_deref(), Some("XNYS"));
    assert_eq!(desc.currency.as_deref(), Some("USD"));
    assert!(desc.featured);

    let bad_decimals = WireCatalog {
        revision: 1,
        categories: vec![MarketIndexCategory {
            code: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("Rates"),
                zh: SmolStr::new_static("利率"),
            },
        }],
        indices: vec![MarketIndexDefinition {
            code: SmolStr::new_static("US10Y"),
            category: SmolStr::new_static("rates"),
            name: LocalizedLabel {
                en: SmolStr::new_static("US 10Y"),
                zh: SmolStr::new_static("美10年"),
            },
            asset_class: MarketIndexAssetClass::BondYield,
            price_decimals: 7,
            market_id: None,
            currency: None,
            featured: false,
        }],
    };
    assert!(matches!(
        prepare_catalog(bad_decimals),
        Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::InvalidMetadata { .. }
        ))
    ));
}

#[test]
fn intraday_buffer_buckets_rolls_over_and_preserves_closed_curve() {
    assert_eq!(
        intraday_bucket_duration_ms(MarketIndexAssetClass::EquityIndex),
        120_000
    );
    assert_eq!(
        intraday_bucket_duration_ms(MarketIndexAssetClass::Forex),
        300_000
    );

    let mut buf = IntradayBuffer::new(MarketIndexAssetClass::EquityIndex);
    let base_ms = 1_700_000_040_000i64;
    let q1 = MarketIndexQuote {
        last_price: 5000.0,
        open_price: 4990.0,
        high_price: 5005.0,
        low_price: 4985.0,
        prev_close_price: 4980.0,
        change_pct: 0.40,
        is_trading: true,
        timestamp: ts(base_ms),
    };
    assert!(buf.ingest_quote(&q1, MarketIndexAssetClass::EquityIndex));
    assert_eq!(buf.len(), 1);
    assert!(!buf.is_previous_session);

    let mut q2 = q1;
    q2.last_price = 5012.0;
    q2.timestamp = ts(base_ms + 30_000);
    assert!(buf.ingest_quote(&q2, MarketIndexAssetClass::EquityIndex));
    assert_eq!(buf.len(), 1);
    assert_eq!(buf.min_max(), Some((5012.0, 5012.0)));

    for step in 1..=250i64 {
        let mut qn = q2;
        qn.last_price = 5000.0 + step as f64;
        qn.timestamp = ts(base_ms + step * 120_000);
        buf.ingest_quote(&qn, MarketIndexAssetClass::EquityIndex);
    }
    assert_eq!(buf.len(), MAX_INDEX_INTRADAY_POINTS);

    let mut closed = q2;
    closed.is_trading = false;
    closed.timestamp = ts(base_ms + 260 * 120_000);
    assert!(buf.ingest_quote(&closed, MarketIndexAssetClass::EquityIndex));
    assert_eq!(buf.len(), MAX_INDEX_INTRADAY_POINTS);
    assert!(buf.is_previous_session);

    let mut rollover = q1;
    rollover.prev_close_price = 5250.0;
    rollover.last_price = 5260.0;
    rollover.timestamp = ts(base_ms + 300 * 120_000);
    assert!(buf.ingest_quote(&rollover, MarketIndexAssetClass::EquityIndex));
    assert_eq!(buf.len(), 1);
    assert!(!buf.is_previous_session);
    assert_eq!(buf.prev_close_price, 5250.0);
}

#[test]
fn bond_yield_negative_rate_and_calendar_none_fallback_work() {
    let q = MarketIndexQuote {
        last_price: -0.15,
        open_price: -0.20,
        high_price: -0.10,
        low_price: -0.25,
        prev_close_price: -0.20,
        change_pct: 25.0,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert!((q.change(MarketIndexAssetClass::BondYield) - 0.05).abs() < 1e-12);
    assert!((q.bond_yield_bps().expect("bps") - 5.0).abs() < 1e-9);
    assert_eq!(
        q.direction(MarketIndexAssetClass::BondYield),
        MarketIndexDirection::Up
    );

    let no_cal = resolve_session_state(None, Some("XNYS"), Some(true), ts(1_700_000_000_000));
    assert!(!no_cal.has_calendar);
    assert_eq!(no_cal.session_kind, MarketSessionKind::Open);
    assert!(no_cal.is_open_like);

    let cal = test_default_calendar();
    let with_cal =
        resolve_session_state(Some(&cal), Some("XNYS"), Some(false), ts(1_760_000_000_000));
    assert!(with_cal.has_calendar);

    let mut buf = IntradayBuffer::new(MarketIndexAssetClass::Forex);
    buf.apply_series(
        &MarketIndexIntradaySeries {
            code: SmolStr::new_static("EURUSD"),
            prev_close_price: 1.08,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(1_700_000_000_000),
                price: 1.085,
            }],
        },
        MarketIndexAssetClass::Forex,
    );
    assert_eq!(buf.len(), 1);
    assert_eq!(buf.min_max(), Some((1.085, 1.085)));
}
