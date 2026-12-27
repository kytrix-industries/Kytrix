use data_core::decimal::Decimal;
use market_model::{
    prediction::{
        PredictionEventRef, PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOracleStatus,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::distribution::{DistributionKind, StrikeUnit, detect_implied_distribution};

fn make_market(id: &str, label: &str, prob: f64, chg_24h: Option<f64>) -> PredictionMarket {
    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let event = PredictionEventRef {
        route,
        event_id: SmolStr::new_static("ev-dist"),
    };
    let market_ref = PredictionMarketRef {
        event,
        market_id: SmolStr::new(id),
    };
    let leg_ref = PredictionLegRef {
        market: market_ref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    PredictionMarket {
        market: market_ref,
        label: SmolStr::new(label),
        group_key: SmolStr::new_static(""),
        group_label: SmolStr::new_static(""),
        status: PredictionMarketStatus::Open,
        oracle_status: PredictionOracleStatus::Active,
        resolved_outcome: None,
        headline: false,
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        change_24h: chg_24h.and_then(Decimal::from_f64_retain),
        best_bid: None,
        best_ask: None,
        tick_size: None,
        close_time: None,
        end_time: None,
        description: None,
        condition_id: None,
        legs: vec![PredictionLeg {
            leg: leg_ref.clone(),
            label: SmolStr::new_static("Yes"),
            probability: Decimal::from_f64_retain(prob),
        }],
        default_leg: Some(leg_ref),
    }
}

#[test]
fn detects_interval_buckets_with_ev_quantiles_and_24h_comparison() {
    let markets = vec![
        make_market("m1", "< $80k", 0.10, Some(-0.05)),
        make_market("m2", "$80k–$90k", 0.30, Some(-0.05)),
        make_market("m3", "$90k–$100k", 0.40, Some(0.05)),
        make_market("m4", ">= $100k", 0.20, Some(0.05)),
    ];
    let dist = detect_implied_distribution(&markets, true).expect("interval dist");
    assert_eq!(dist.kind, DistributionKind::Interval);
    assert_eq!(dist.unit, StrikeUnit::Usd);
    assert_eq!(dist.buckets.len(), 4);
    let pdf_sum: f64 = dist.buckets.iter().map(|b| b.pdf).sum();
    assert!((pdf_sum - 1.0).abs() < 1e-9);
    assert!((dist.buckets.last().unwrap().cdf - 1.0).abs() < 1e-9);
    assert!(dist.p25 <= dist.p50 && dist.p50 <= dist.p75);
    assert!(dist.expected_value > 85_000.0 && dist.expected_value < 100_000.0);
    let ev_24h = dist.expected_value_24h_ago.expect("24h ev");
    assert!(dist.expected_value > ev_24h);
}

#[test]
fn detects_threshold_strikes_and_enforces_monotone_cdf() {
    let markets = vec![
        make_market("m1", "Above 250 bps", 0.70, Some(0.05)),
        make_market("m2", "Above 300 bps", 0.75, Some(0.02)),
        make_market("m3", "Above 350 bps", 0.20, Some(-0.03)),
    ];
    let dist = detect_implied_distribution(&markets, false).expect("threshold dist");
    assert_eq!(dist.kind, DistributionKind::Threshold);
    assert_eq!(dist.unit, StrikeUnit::Bps);
    assert_eq!(dist.buckets.len(), 4);

    let mut prev_cdf = 0.0f64;
    let mut sum_pdf = 0.0f64;
    for b in &dist.buckets {
        assert!(b.pdf >= 0.0);
        assert!(b.cdf >= prev_cdf - 1e-12);
        assert!((0.0..=1.0).contains(&b.cdf));
        prev_cdf = b.cdf;
        sum_pdf += b.pdf;
    }
    assert!((sum_pdf - 1.0).abs() < 1e-9);
    assert!((dist.buckets.last().unwrap().cdf - 1.0).abs() < 1e-9);
}

#[test]
fn detects_date_ladder_and_rejects_categorical_events() {
    let dates = vec![
        make_market("d1", "By Mar 2026", 0.25, Some(0.04)),
        make_market("d2", "By Jun 2026", 0.60, Some(0.06)),
        make_market("d3", "By Dec 2026", 0.85, Some(0.02)),
    ];
    let dist = detect_implied_distribution(&dates, true).expect("date ladder");
    assert_eq!(dist.kind, DistributionKind::DateLadder);
    assert_eq!(dist.unit, StrikeUnit::EpochDays);
    let sum_pdf: f64 = dist.buckets.iter().map(|b| b.pdf).sum();
    assert!((sum_pdf - 1.0).abs() < 1e-9);

    let categorical = vec![
        make_market("c1", "Candidate Alpha", 0.45, None),
        make_market("c2", "Candidate Beta", 0.35, None),
        make_market("c3", "Candidate Gamma", 0.20, None),
    ];
    assert!(detect_implied_distribution(&categorical, true).is_none());
}

proptest! {
    #[test]
    fn threshold_distribution_invariants_hold_for_arbitrary_noisy_quotes(
        p0 in 0.0_f64..=1.0_f64,
        p1 in 0.0_f64..=1.0_f64,
        p2 in 0.0_f64..=1.0_f64,
        p3 in 0.0_f64..=1.0_f64,
    ) {
        let markets = vec![
            make_market("t0", ">= 1.0%", p0, None),
            make_market("t1", ">= 2.0%", p1, None),
            make_market("t2", ">= 3.0%", p2, None),
            make_market("t3", ">= 4.0%", p3, None),
        ];
        let dist = detect_implied_distribution(&markets, true).expect("threshold");
        let mut prev_cdf = 0.0;
        let mut sum = 0.0;
        for b in &dist.buckets {
            prop_assert!(b.pdf.is_finite() && b.pdf >= 0.0);
            prop_assert!(b.cdf.is_finite() && (0.0..=1.0).contains(&b.cdf));
            prop_assert!(b.cdf + 1e-12 >= prev_cdf);
            prev_cdf = b.cdf;
            sum += b.pdf;
        }
        prop_assert!((sum - 1.0).abs() < 1e-9);
        prop_assert!((dist.buckets.last().unwrap().cdf - 1.0).abs() < 1e-9);
        prop_assert!(dist.expected_value.is_finite());
        prop_assert!(dist.p25 <= dist.p50 + 1e-9);
        prop_assert!(dist.p50 <= dist.p75 + 1e-9);
    }

    #[test]
    fn interval_distribution_invariants_hold_for_arbitrary_positive_probs(
        p0 in 0.01_f64..=1.0_f64,
        p1 in 0.01_f64..=1.0_f64,
        p2 in 0.01_f64..=1.0_f64,
        p3 in 0.01_f64..=1.0_f64,
    ) {
        let markets = vec![
            make_market("b0", "< 2.0%", p0, None),
            make_market("b1", "2.0%–3.0%", p1, None),
            make_market("b2", "3.0%–4.0%", p2, None),
            make_market("b3", "> 4.0%", p3, None),
        ];
        let dist = detect_implied_distribution(&markets, true).expect("interval");
        let sum: f64 = dist.buckets.iter().map(|b| b.pdf).sum();
        prop_assert!((sum - 1.0).abs() < 1e-9);
        for w in dist.buckets.windows(2) {
            prop_assert!(w[1].cdf + 1e-12 >= w[0].cdf);
        }
        prop_assert!(dist.p25 <= dist.p50 + 1e-9);
        prop_assert!(dist.p50 <= dist.p75 + 1e-9);
    }
}
