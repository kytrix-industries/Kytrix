use data_core::time::UnixMillis;
use kytrix_model::{
    calendar::{CalendarSourceTier, MarketCalendarState, MarketSessionKind, test_default_calendar},
    domains::{
        FiniteF64, MAX_INDEX_INTRADAY_POINTS, MarketIndexAssetClass, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote,
    },
};
use smol_str::SmolStr;
use ui::controls::feedback::BadgeTone;

use crate::model::{
    CalendarSessionCache, ComputedQuote, IntradayBuffer, MoveDirection, session_badge_tone,
};

fn fin(v: f64) -> FiniteF64 {
    FiniteF64::new(v).expect("finite")
}

#[test]
fn computed_quote_handles_finite_clamping_and_yield_move() {
    let q = MarketIndexQuote {
        code: SmolStr::new_static("US10Y"),
        last_price: fin(4.25),
        open_price: fin(4.20),
        high_price: fin(4.30),
        low_price: fin(4.10),
        prev_close_price: fin(4.20),
        change_pct: fin(1.19),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_000_000).expect("ts"),
    };
    let cq = ComputedQuote::from_quote(&q, MarketIndexAssetClass::BondYield, 1).expect("valid");
    assert_eq!(cq.direction, MoveDirection::Up);
    assert!((cq.delta - 0.05).abs() < 1e-9);
    assert!((cq.normalized_move - 5.0).abs() < 1e-6);
    assert!((cq.range_pos.expect("range_pos") - 0.75).abs() < 1e-9);

    assert_eq!(FiniteF64::new(f64::NAN), None);
    assert_eq!(FiniteF64::new(f64::INFINITY), None);
}

#[test]
fn computed_quote_supports_negative_and_zero_bond_yields() {
    let neg_q = MarketIndexQuote {
        code: SmolStr::new_static("DE10Y"),
        last_price: fin(-0.150),
        open_price: fin(-0.190),
        high_price: fin(-0.140),
        low_price: fin(-0.220),
        prev_close_price: fin(-0.200),
        change_pct: fin(25.0),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_000_000).expect("ts"),
    };
    let cq = ComputedQuote::from_quote(&neg_q, MarketIndexAssetClass::BondYield, 1).expect("valid");
    assert_eq!(cq.prev_close_price, -0.200);
    assert_eq!(cq.open_price, -0.190);
    assert_eq!(cq.high_price, -0.140);
    assert_eq!(cq.low_price, -0.220);
    assert!((cq.delta - 0.050).abs() < 1e-9);
    assert!((cq.normalized_move - 5.0).abs() < 1e-6);
    assert_eq!(cq.direction, MoveDirection::Up);
    assert!(cq.change_pct.is_finite());
    assert!((cq.open_gap - 1.0).abs() < 1e-6);
    assert!((cq.amplitude - 8.0).abs() < 1e-6);
    assert!((cq.range_pos.expect("range_pos") - 0.875).abs() < 1e-9);

    let zero_prev = MarketIndexQuote {
        prev_close_price: fin(0.0),
        last_price: fin(0.050),
        open_price: fin(0.0),
        high_price: fin(0.050),
        low_price: fin(0.0),
        change_pct: fin(0.0),
        ..neg_q
    };
    let zq = ComputedQuote::from_quote(&zero_prev, MarketIndexAssetClass::BondYield, 2)
        .expect("valid zero prev");
    assert_eq!(zq.prev_close_price, 0.0);
    assert_eq!(zq.open_price, 0.0);
    assert_eq!(zq.low_price, 0.0);
    assert!((zq.delta - 0.050).abs() < 1e-9);
    assert!((zq.normalized_move - 5.0).abs() < 1e-6);
    assert_eq!(zq.direction, MoveDirection::Up);
    assert_eq!(zq.change_pct, 0.0);
    assert_eq!(zq.open_gap, 0.0);
    assert!((zq.amplitude - 5.0).abs() < 1e-6);
}

#[test]
fn intraday_buffer_caps_points_and_rolls_over_sessions() {
    let mut buf = IntradayBuffer::default();
    let points: Vec<_> = (0..300)
        .map(|i| MarketIndexIntradayPoint {
            timestamp_ms: UnixMillis::new(1_700_000_000_000 + i * 60_000).expect("ts"),
            price: fin(100.0 + i as f64 * 0.1),
        })
        .collect();
    buf.apply_series(&MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: fin(99.0),
        is_previous_session: false,
        points,
    });
    assert_eq!(buf.points.len(), MAX_INDEX_INTRADAY_POINTS);
    assert_eq!(buf.prev_close_price, 99.0);
    assert!((buf.min_price - 100.0).abs() < 1e-9);

    let q1 = ComputedQuote {
        last_price: 130.0,
        open_price: 100.0,
        high_price: 130.0,
        low_price: 100.0,
        prev_close_price: 105.0,
        delta: 25.0,
        change_pct: 23.8,
        open_gap: 0.0,
        amplitude: 28.5,
        range_pos: Some(1.0),
        normalized_move: 23.8,
        direction: MoveDirection::Up,
        timestamp_ms: 1_700_050_000_000,
        is_trading: true,
        version: 2,
    };
    buf.push_quote(&q1, MarketIndexAssetClass::EquityIndex);
    assert_eq!(buf.points.len(), 1);
    assert_eq!(buf.prev_close_price, 105.0);
    assert!(!buf.is_previous_session);
}

#[test]
fn intraday_buffer_push_quote_skips_version_bump_for_unchanged_same_bucket_price() {
    let mut buf = IntradayBuffer::default();
    let bucket_ms = IntradayBuffer::bucket_interval_ms(MarketIndexAssetClass::EquityIndex);
    let base_ts = bucket_ms * 100;
    buf.apply_series(&MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: fin(5000.0),
        is_previous_session: true,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: UnixMillis::new(base_ts).expect("ts"),
            price: fin(5010.0),
        }],
    });
    let v_init = buf.version;

    let same_price_from_prev_session = ComputedQuote {
        last_price: 5010.0,
        open_price: 5000.0,
        high_price: 5010.0,
        low_price: 5000.0,
        prev_close_price: 5000.0,
        delta: 10.0,
        change_pct: 0.2,
        open_gap: 0.0,
        amplitude: 0.2,
        range_pos: Some(1.0),
        normalized_move: 0.2,
        direction: MoveDirection::Up,
        timestamp_ms: base_ts + 5_000,
        is_trading: true,
        version: 2,
    };
    buf.push_quote(
        &same_price_from_prev_session,
        MarketIndexAssetClass::EquityIndex,
    );
    assert!(!buf.is_previous_session);
    assert!(buf.version > v_init);
    let v_active = buf.version;

    let unchanged_same_bucket = ComputedQuote {
        timestamp_ms: base_ts + 10_000,
        version: 3,
        ..same_price_from_prev_session
    };
    buf.push_quote(&unchanged_same_bucket, MarketIndexAssetClass::EquityIndex);
    assert_eq!(buf.version, v_active);
    assert_eq!(buf.points.len(), 1);
    assert_eq!(buf.points[0].timestamp_ms.as_i64(), base_ts + 10_000);

    let changed_same_bucket = ComputedQuote {
        last_price: 5012.5,
        timestamp_ms: base_ts + 15_000,
        version: 4,
        ..same_price_from_prev_session
    };
    buf.push_quote(&changed_same_bucket, MarketIndexAssetClass::EquityIndex);
    assert!(buf.version > v_active);
    assert_eq!(buf.points.len(), 1);
    assert_eq!(buf.points[0].price.get(), 5012.5);
}

#[test]
fn calendar_cache_is_authoritative_over_stale_quote_is_trading() {
    let cal_state = MarketCalendarState {
        calendar: test_default_calendar(),
        generation: 1,
        source_tier: CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    };
    let mut cache = CalendarSessionCache::new();
    let saturday_ts = 1_735_992_000;
    assert!(cache.refresh_if_needed(&cal_state, saturday_ts));
    assert!(!cache.refresh_if_needed(&cal_state, saturday_ts + 10));

    let resolved = cache.resolve(Some("XNYS"), Some(true));
    assert!(resolved.has_calendar);
    assert_eq!(resolved.status, MarketSessionKind::Closed);
    assert_eq!(resolved.badge_tone(), BadgeTone::Neutral);
    assert!(resolved.countdown_seconds(saturday_ts).is_some());

    let fallback = cache.resolve(None, Some(true));
    assert!(!fallback.has_calendar);
    assert_eq!(fallback.status, MarketSessionKind::Open);
    assert_eq!(
        session_badge_tone(MarketSessionKind::Lunch),
        BadgeTone::Warning
    );
    assert_eq!(session_badge_tone(MarketSessionKind::Pre), BadgeTone::Info);
    assert_eq!(
        session_badge_tone(MarketSessionKind::Open),
        BadgeTone::Success
    );
}
