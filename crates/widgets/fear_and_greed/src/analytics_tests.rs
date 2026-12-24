use std::cmp::Ordering;

use data_core::time::UnixMillis;
use kytrix_model::domains::{CalendarDate, CnnIndicatorKind};
use market_model::{
    instrument::ListingKey,
    market::Candle,
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use rust_decimal::Decimal;
use smol_str::SmolStr;

use crate::{
    analytics::*,
    config::SentimentMarket,
    model::{CnnIndicatorData, CnnIndicatorPointData, HistoryPoint, SentimentLevel},
};

fn date_from_day(day: i32) -> CalendarDate {
    let base = time::Date::from_ordinal_date(1970, 1).expect("epoch");
    let d = base + time::Duration::days(i64::from(day));
    CalendarDate {
        year: d.year() as i16,
        month: u8::from(d.month()),
        day: d.day(),
    }
}

fn naive_align_epoch_days(primary: &[i32], secondary: &[i32], max_gap: i32) -> Vec<Option<usize>> {
    primary
        .iter()
        .map(|&target| {
            let mut best: Option<(i32, usize)> = None;
            for (j, &sd) in secondary.iter().enumerate() {
                let dist = (sd - target).abs();
                match best {
                    None => best = Some((dist, j)),
                    Some((bd, bj)) => {
                        if dist < bd
                            || (dist == bd && secondary[j] <= target && secondary[bj] > target)
                        {
                            best = Some((dist, j));
                        }
                    }
                }
            }
            best.and_then(|(dist, idx)| (dist <= max_gap).then_some(idx))
        })
        .collect()
}

proptest! {
    #[test]
    fn prop_prefix_sum_ma_and_summary_match_naive(
        scores in proptest::collection::vec(0_u16..=10_000, 1..90),
        is_us in any::<bool>(),
        raw_a in 0_usize..100,
        raw_b in 0_usize..100,
        ref_score in 0_u16..=10_000,
    ) {
        let market = if is_us { SentimentMarket::UsStocks } else { SentimentMarket::Crypto };
        let base_day = 20_000_i32;
        let history: Vec<HistoryPoint> = scores
            .iter()
            .enumerate()
            .map(|(i, &score_bps)| HistoryPoint {
                date: date_from_day(base_day + i as i32),
                score_bps,
            })
            .collect();

        let store = MarketSeriesStore::build(
            market,
            *scores.last().expect("non-empty"),
            1_750_000_000_000,
            &history,
        );
        prop_assert_eq!(store.len(), history.len());

        let n = store.len();
        let a = raw_a % (n + 1);
        let b = raw_b % (n + 1);
        let (start, end) = if a <= b { (a, b) } else { (b, a) };

        let stats = store.window_stats_o1(start, end);
        let mut expected_zones = [0_u32; 5];
        let mut expected_sum = 0_u64;
        for pt in &history[start..end] {
            let lvl = SentimentLevel::from_score_bps(pt.score_bps, market);
            expected_zones[lvl.index()] += 1;
            expected_sum += u64::from(pt.score_bps);
        }
        let expected_count = end - start;
        prop_assert_eq!(stats.count, expected_count);
        prop_assert_eq!(stats.zone_counts, expected_zones);
        let expected_mean = if expected_count == 0 {
            None
        } else {
            Some(((expected_sum + (expected_count as u64 / 2)) / expected_count as u64) as u16)
        };
        prop_assert_eq!(stats.mean_bps, expected_mean);

        for i in 0..n {
            if i < 6 {
                prop_assert_eq!(store.ma7_bps[i], None);
            } else {
                let s: u32 = history[(i - 6)..=i].iter().map(|p| u32::from(p.score_bps)).sum();
                prop_assert_eq!(store.ma7_bps[i], Some(((s + 3) / 7) as u16));
            }
            if i < 29 {
                prop_assert_eq!(store.ma30_bps[i], None);
            } else {
                let s: u32 = history[(i - 29)..=i].iter().map(|p| u32::from(p.score_bps)).sum();
                prop_assert_eq!(store.ma30_bps[i], Some(((s + 15) / 30) as u16));
            }
        }

        let summary = store.window_summary(start, end, ref_score);
        if expected_count > 0 {
            let mut slice: Vec<u16> = history[start..end].iter().map(|p| p.score_bps).collect();
            slice.sort_unstable();

            let mut below = 0_usize;
            let mut equal = 0_usize;
            for pt in &history[start..end] {
                match pt.score_bps.cmp(&ref_score) {
                    Ordering::Less => below += 1,
                    Ordering::Equal => equal += 1,
                    Ordering::Greater => {}
                }
            }
            let den = expected_count * 2;
            let pct = (((below * 2 + equal) * 100 + den / 2) / den).min(100) as u8;
            prop_assert_eq!(summary.percentile_rank, Some(pct));
            prop_assert_eq!(summary.min_point.map(|p| p.score_bps), Some(slice[0]));
            prop_assert_eq!(summary.max_point.map(|p| p.score_bps), Some(slice[slice.len() - 1]));
        } else {
            prop_assert_eq!(summary.percentile_rank, None);
        }

        let mut tail_days = 0_usize;
        let anchor = store.levels[n - 1];
        for &lvl in store.levels.iter().rev() {
            if lvl == anchor {
                tail_days += 1;
            } else {
                break;
            }
        }
        prop_assert_eq!(store.streak, StreakSummary { level: anchor, days: tail_days });
    }

    #[test]
    fn prop_align_epoch_days_matches_naive_two_pointer_oracle(
        p_deltas in proptest::collection::vec(1_i32..=6, 0..40),
        s_deltas in proptest::collection::vec(1_i32..=6, 0..40),
    ) {
        let mut primary = Vec::with_capacity(p_deltas.len());
        let mut acc = 20_000_i32;
        for d in p_deltas {
            acc += d;
            primary.push(acc);
        }
        let mut secondary = Vec::with_capacity(s_deltas.len());
        let mut acc2 = 19_998_i32;
        for d in s_deltas {
            acc2 += d;
            secondary.push(acc2);
        }

        let got = align_epoch_days(&primary, &secondary, CROSS_MARKET_MAX_ALIGN_DAYS);
        let expected = naive_align_epoch_days(&primary, &secondary, CROSS_MARKET_MAX_ALIGN_DAYS);
        prop_assert_eq!(got, expected);
    }
}

#[test]
fn reference_points_cnn_factor_and_aligned_price_series() {
    let end_day = 20_500_i32;
    let history: Vec<HistoryPoint> = (0..400)
        .map(|i| {
            let day = end_day - 399 + i;
            let score_bps = if i == 399 {
                7200
            } else if i == 300 {
                9500
            } else if i == 150 {
                1200
            } else {
                4500
            };
            HistoryPoint {
                date: date_from_day(day),
                score_bps,
            }
        })
        .collect();

    let store =
        MarketSeriesStore::build(SentimentMarket::Crypto, 7200, 1_780_000_000_000, &history);
    assert_eq!(store.current_level(), SentimentLevel::Greed);
    assert_eq!(store.reference.yesterday.map(|r| r.history_idx), Some(398));
    assert_eq!(store.reference.last_week.map(|r| r.history_idx), Some(392));
    assert_eq!(store.reference.last_month.map(|r| r.history_idx), Some(369));
    assert_eq!(store.reference.last_year.map(|r| r.history_idx), Some(34));
    assert_eq!(store.reference.yearly_high.map(|r| r.score_bps), Some(9500));
    assert_eq!(store.reference.yearly_low.map(|r| r.score_bps), Some(1200));

    let (win_start, win_end) = store.index_range_for_last_days(30);
    assert_eq!(win_end, 400);
    assert_eq!(win_start, 369);

    let factor_data = CnnIndicatorData {
        kind: CnnIndicatorKind::MarketMomentumSp500,
        current_score_bps: 6500,
        latest_value: Some(5500.0),
        history: vec![
            CnnIndicatorPointData {
                date: date_from_day(20_498),
                value: 5400.0,
                reference: Some(5300.0),
            },
            CnnIndicatorPointData {
                date: date_from_day(20_499),
                value: f64::NAN,
                reference: None,
            },
            CnnIndicatorPointData {
                date: date_from_day(20_500),
                value: 5500.0,
                reference: Some(5320.0),
            },
        ],
        updated_at_ms: 1_780_000_000_000,
    };
    let factor = CnnFactorStore::from_data(&factor_data);
    assert_eq!(factor.len(), 2);
    assert_eq!(factor.latest_reference, Some(5320.0));
    assert_eq!(factor.value_bounds(), Some((5300.0, 5500.0)));
    assert_eq!(factor.level(), SentimentLevel::Greed);

    let mut factors: [Option<CnnFactorStore>; 7] = Default::default();
    factors[CnnIndicatorKind::MarketMomentumSp500.index()] = Some(factor);
    let dual = DualMarketAnalytics::from_stores(Some(store), None, factors);
    assert!(dual.store(SentimentMarket::Crypto).is_some());
    assert!(dual.comparison_store(SentimentMarket::Crypto).is_none());
    assert_eq!(
        dual.comparison_alignment(SentimentMarket::Crypto).len(),
        400
    );
    assert!(
        dual.cnn_factor(CnnIndicatorKind::MarketMomentumSp500)
            .is_some()
    );
    assert!(dual.cnn_factor(CnnIndicatorKind::PutCallOptions).is_none());

    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
    );
    let s_days = [20_500, 20_501, 20_502, 20_510];
    let candles = vec![
        Candle {
            open_time: UnixMillis::new(i64::from(20_500) * MS_PER_DAY).expect("ts"),
            open: Decimal::new(100, 0),
            high: Decimal::new(105, 0),
            low: Decimal::new(95, 0),
            close: Decimal::new(100, 0),
            volume: Decimal::ONE,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
        Candle {
            open_time: UnixMillis::new(i64::from(20_500) * MS_PER_DAY + 3_600_000).expect("ts"),
            open: Decimal::new(100, 0),
            high: Decimal::new(112, 0),
            low: Decimal::new(99, 0),
            close: Decimal::new(110, 0),
            volume: Decimal::ONE,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
        Candle {
            open_time: UnixMillis::new(i64::from(20_501) * MS_PER_DAY).expect("ts"),
            open: Decimal::new(110, 0),
            high: Decimal::new(125, 0),
            low: Decimal::new(108, 0),
            close: Decimal::new(121, 0),
            volume: Decimal::ONE,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
        Candle {
            open_time: UnixMillis::new(i64::from(20_502) * MS_PER_DAY).expect("ts"),
            open: Decimal::ZERO,
            high: Decimal::ZERO,
            low: Decimal::ZERO,
            close: Decimal::ZERO,
            volume: Decimal::ZERO,
            quote_volume: Decimal::ZERO,
            is_closed: true,
        },
    ];

    let aligned = AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc.clone(),
        SmolStr::new_static("BTC"),
        &s_days,
        &candles,
    );
    assert_eq!(aligned.valid_count, 3);
    assert_eq!(aligned.earliest_candle_day, Some(20_500));
    assert_eq!(aligned.closes[0], Some(110.0));
    assert_eq!(aligned.closes[1], Some(121.0));
    assert_eq!(aligned.closes[2], Some(121.0));
    assert_eq!(aligned.closes[3], None);
    assert!((aligned.log_closes[0].expect("ln") - 110.0_f64.ln()).abs() < 1e-12);
    assert_eq!(aligned.daily_returns_pct[0], None);
    assert!((aligned.daily_returns_pct[1].expect("ret") - 10.0).abs() < 1e-9);
    assert_eq!(
        aligned.price_range_for_window(0, 3, false),
        Some((110.0, 121.0))
    );
    assert_eq!(
        aligned.price_range_for_window(0, 3, true),
        Some((110.0_f64.ln(), 121.0_f64.ln()))
    );
    assert_eq!(aligned.price_range_for_window(3, 4, false), None);

    let empty_aligned = AlignedPriceSeries::align_candles(
        SentimentMarket::Crypto,
        btc,
        SmolStr::new_static("BTC"),
        &s_days,
        &[],
    );
    assert_eq!(empty_aligned.earliest_candle_day, None);
    assert_eq!(empty_aligned.valid_count, 0);
}

fn make_candle_day(day: i32, close: i64) -> Candle {
    Candle {
        open_time: UnixMillis::new(i64::from(day) * MS_PER_DAY).expect("ts"),
        open: Decimal::new(close, 0),
        high: Decimal::new(close, 0),
        low: Decimal::new(close, 0),
        close: Decimal::new(close, 0),
        volume: Decimal::ONE,
        quote_volume: Decimal::ZERO,
        is_closed: true,
    }
}

#[test]
fn merge_sorted_candles_sorts_dedups_keeping_latest_and_counts_delta() {
    let mut existing = vec![make_candle_day(20_010, 100), make_candle_day(20_020, 200)];
    assert_eq!(merge_sorted_candles(&mut existing, &[]), 0);

    let older_and_overlap = vec![
        make_candle_day(20_005, 50),
        make_candle_day(20_010, 105),
        make_candle_day(20_002, 20),
    ];
    let added = merge_sorted_candles(&mut existing, &older_and_overlap);
    assert_eq!(added, 2);
    assert_eq!(existing.len(), 4);
    assert_eq!(existing[0].open_time.as_i64(), 20_002 * MS_PER_DAY);
    assert_eq!(existing[1].open_time.as_i64(), 20_005 * MS_PER_DAY);
    assert_eq!(existing[2].open_time.as_i64(), 20_010 * MS_PER_DAY);
    assert_eq!(existing[2].close, Decimal::new(105, 0));
    assert_eq!(existing[3].open_time.as_i64(), 20_020 * MS_PER_DAY);

    let duplicate_only = vec![make_candle_day(20_020, 220)];
    assert_eq!(merge_sorted_candles(&mut existing, &duplicate_only), 0);
    assert_eq!(existing.len(), 4);
    assert_eq!(existing[3].close, Decimal::new(220, 0));
}
