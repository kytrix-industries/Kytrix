use data_core::decimal::Decimal;
use i18n::locale::Locale;
use market_model::{
    market::OrderBookLevel,
    prediction::{
        PredictionEventRef, PredictionLeg, PredictionLegRef, PredictionMarket, PredictionMarketRef,
        PredictionMarketStatus, PredictionOracleStatus, PredictionOrderBook,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::reactive::ReactiveRuntime;
use widget::services::LanguageState;
use widget_prediction_market::{
    config::{ChartScale, OddsUnit},
    distribution::{DistributionKind, detect_implied_distribution, format_strike_value},
    math::{
        LOGIT_PROB_MAX, LOGIT_PROB_MIN, compute_symmetric_logit_range, format_countdown,
        format_delta_pp, format_local_axis_tick, format_local_hhmm, format_local_hhmmss,
        format_local_hover_timestamp, format_odds, format_overround_pct, logit_to_prob,
        prob_to_logit,
    },
    quant::{
        BookPriceQty, DEFAULT_SLIPPAGE_SIZES_USD, compute_headline_price, compute_implied_apy,
        compute_overround, compute_slippage_chips, vig_normalize,
    },
    scene::YScaleTransform,
    store::{GroupedBookSnapshot, PredictionBookEngine},
};

use crate::fixtures::{BASE_NOW_MS, dec, ts};

fn make_lang(locale: Locale) -> (ReactiveRuntime, LanguageState) {
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        i18n::translate::Translate::new(i18n_locales::catalog::embedded(), locale),
    );
    (rt, lang)
}

fn make_threshold_market(
    ev: &PredictionEventRef,
    idx: usize,
    label: &str,
    prob: f64,
    chg: f64,
) -> PredictionMarket {
    let mref = PredictionMarketRef {
        event: ev.clone(),
        market_id: format_smolstr!("m-{idx}"),
    };
    let leg = PredictionLegRef {
        market: mref.clone(),
        leg_id: SmolStr::new_static("yes"),
    };
    PredictionMarket {
        market: mref,
        label: SmolStr::new(label),
        group_key: SmolStr::new_static("ladder"),
        group_label: SmolStr::new_static("Ladder"),
        status: PredictionMarketStatus::Open,
        oracle_status: PredictionOracleStatus::Active,
        resolved_outcome: None,
        headline: idx == 0,
        volume: Some(Decimal::new(100_000, 0)),
        volume_24h: Some(Decimal::new(20_000, 0)),
        liquidity: Some(Decimal::new(50_000, 0)),
        open_interest: Some(Decimal::new(80_000, 0)),
        change_24h: Some(dec(chg)),
        best_bid: Some(dec((prob - 0.01).max(0.01))),
        best_ask: Some(dec((prob + 0.01).min(0.99))),
        tick_size: Some(Decimal::new(1, 2)),
        close_time: None,
        end_time: None,
        description: None,
        condition_id: None,
        legs: vec![PredictionLeg {
            leg: leg.clone(),
            label: SmolStr::new_static("Yes"),
            probability: Some(dec(prob)),
        }],
        default_leg: Some(leg),
    }
}

proptest! {
    #[test]
    fn symmetric_logit_padding_and_invertibility_hold(
        a in 0.002f64..0.998f64,
        b in 0.002f64..0.998f64,
        pad in 0.0f64..0.5f64,
    ) {
        let (lo_p, hi_p) = if a <= b { (a, b) } else { (b, a) };
        let l = prob_to_logit(lo_p);
        let back = logit_to_prob(l);
        prop_assert!((back - lo_p).abs() < 1e-9);
        prop_assert!((prob_to_logit(1.0 - lo_p) + l).abs() < 1e-9);

        let (r_lo, r_hi) = compute_symmetric_logit_range(lo_p, hi_p, pad);
        prop_assert!(r_lo.is_finite() && r_hi.is_finite());
        prop_assert!(r_hi > r_lo);
        let l_lo = prob_to_logit(lo_p);
        let l_hi = prob_to_logit(hi_p);
        let top_pad = r_hi - l_hi;
        let bot_pad = l_lo - r_lo;
        prop_assert!((top_pad - bot_pad).abs() < 1e-9);
    }

    #[test]
    fn overround_unclamped_above_100_and_vig_norm_sums_to_one(
        probs in prop::collection::vec(0.05f64..0.45f64, 3..10),
    ) {
        let ov = compute_overround(Some(true), &probs, false).expect("overround");
        let expected_sum: f64 = probs.iter().sum();
        prop_assert!((ov.sum_prob - expected_sum).abs() < 1e-12);
        prop_assert!((ov.vig_pp - (expected_sum - 1.0) * 100.0).abs() < 1e-9);
        if expected_sum > 1.01 {
            let formatted = format_overround_pct(ov.sum_prob);
            prop_assert!(!formatted.starts_with("100.0"));
        }

        let norm = vig_normalize(&probs, ov.sum_prob);
        let norm_sum: f64 = norm.iter().sum();
        prop_assert!((norm_sum - 1.0).abs() < 1e-9);
        for &np in &norm {
            prop_assert!((0.0..=1.0).contains(&np));
        }

        prop_assert!(compute_overround(None, &probs, false).is_none());
        prop_assert!(compute_overround(Some(false), &probs, false).is_none());
    }

    #[test]
    fn implied_apy_is_monotone_in_prob_and_horizon(
        p1 in 0.05f64..0.45f64,
        p2 in 0.50f64..0.95f64,
        days in 2i64..180i64,
    ) {
        let end_ms = BASE_NOW_MS + days * 86_400_000;
        let apy_low_p = compute_implied_apy(p1, BASE_NOW_MS, end_ms).expect("apy1");
        let apy_hi_p = compute_implied_apy(p2, BASE_NOW_MS, end_ms).expect("apy2");
        prop_assert!(apy_low_p.simple_annualized > apy_hi_p.simple_annualized);
        prop_assert!(apy_low_p.simple_annualized.is_finite());
        prop_assert!(apy_hi_p.simple_annualized.is_finite());

        let longer_end = BASE_NOW_MS + (days + 30) * 86_400_000;
        let apy_longer = compute_implied_apy(p2, BASE_NOW_MS, longer_end).expect("apy longer");
        prop_assert!(apy_hi_p.simple_annualized > apy_longer.simple_annualized);
    }

    #[test]
    fn pava_implied_distribution_enforces_pdf_cdf_ev_and_quantiles(
        raw in prop::collection::vec(0.02f64..0.98f64, 4..9),
    ) {
        let ev = PredictionEventRef {
            route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
            event_id: SmolStr::new_static("ev-pava"),
        };
        let markets: Vec<PredictionMarket> = raw
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                let strike = 60 + i * 10;
                make_threshold_market(&ev, i, &format!("> ${strike}K"), p, 0.02)
            })
            .collect();
        let dist = detect_implied_distribution(&markets, true).expect("threshold dist");
        prop_assert_eq!(dist.kind, DistributionKind::Threshold);
        let pdf_sum: f64 = dist.buckets.iter().map(|b| b.pdf).sum();
        prop_assert!((pdf_sum - 1.0).abs() < 1e-6);
        let mut prev_cdf = 0.0f64;
        for b in &dist.buckets {
            prop_assert!(b.pdf >= -1e-12 && b.pdf.is_finite());
            prop_assert!(b.cdf >= prev_cdf - 1e-12 && b.cdf <= 1.0 + 1e-12);
            prev_cdf = b.cdf;
        }
        prop_assert!((prev_cdf - 1.0).abs() < 1e-6);
        prop_assert!(dist.expected_value.is_finite());
        prop_assert!(dist.p25 <= dist.p50 + 1e-9);
        prop_assert!(dist.p50 <= dist.p75 + 1e-9);
        prop_assert!(dist.expected_value_24h_ago.is_some());
        prop_assert!(dist.p50_24h_ago.is_some());
    }
}

#[test]
fn l2_slippage_chips_1k_5k_25k_and_engine_reconciliation() {
    let asks = vec![
        BookPriceQty {
            price: 0.51,
            qty: 2_500.0,
        },
        BookPriceQty {
            price: 0.52,
            qty: 8_000.0,
        },
        BookPriceQty {
            price: 0.55,
            qty: 20_000.0,
        },
    ];
    let bids = vec![
        BookPriceQty {
            price: 0.49,
            qty: 2_500.0,
        },
        BookPriceQty {
            price: 0.48,
            qty: 8_000.0,
        },
        BookPriceQty {
            price: 0.45,
            qty: 20_000.0,
        },
    ];
    let gauge = compute_slippage_chips(&asks, &bids, Some(0.50), DEFAULT_SLIPPAGE_SIZES_USD);
    assert!(gauge.chips[0].buy_fillable);
    assert!(gauge.chips[1].buy_fillable);
    assert!(!gauge.chips[2].buy_fillable);
    assert!(gauge.chips[0].buy_impact_pp.unwrap() < gauge.chips[1].buy_impact_pp.unwrap());
    assert!(gauge.ask_depth_2pp_usd > 5_000.0);
    assert!(gauge.bid_depth_2pp_usd > 5_000.0);

    let ev = PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-slip"),
    };
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: ev,
            market_id: SmolStr::new_static("m-1"),
        },
        leg_id: SmolStr::new_static("yes"),
    };
    let mut engine = PredictionBookEngine::new();
    engine.apply_snapshot(&PredictionOrderBook {
        leg,
        tick_size: Decimal::new(1, 2),
        bids: vec![
            OrderBookLevel {
                price: dec(0.49),
                quantity: Decimal::new(5_000, 0),
            },
            OrderBookLevel {
                price: dec(0.48),
                quantity: Decimal::new(20_000, 0),
            },
            OrderBookLevel {
                price: dec(0.47),
                quantity: Decimal::new(60_000, 0),
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: dec(0.51),
                quantity: Decimal::new(5_000, 0),
            },
            OrderBookLevel {
                price: dec(0.52),
                quantity: Decimal::new(20_000, 0),
            },
            OrderBookLevel {
                price: dec(0.53),
                quantity: Decimal::new(60_000, 0),
            },
        ],
        last_trade_price: Some(dec(0.50)),
        timestamp: ts(BASE_NOW_MS),
    });
    let mut snap = GroupedBookSnapshot::default();
    engine.group_into(1, 24, Some(0.50), &mut snap);
    assert!(
        snap.slippage
            .chips
            .iter()
            .all(|c| c.buy_fillable && c.sell_fillable)
    );
}

#[test]
fn local_timezone_formatting_and_nan_inf_immunity() {
    let (_rt_en, lang_en) = make_lang(Locale::En);
    let (_rt_zh, lang_zh) = make_lang(Locale::ZhCn);
    let utc = UtcOffset::UTC;
    let plus8 = UtcOffset::from_hms(8, 0, 0).expect("+08:00");
    let minus5 = UtcOffset::from_hms(-5, 0, 0).expect("-05:00");

    let sample_ms = 1_750_003_200_000i64;
    let hhmm_utc = format_local_hhmm(sample_ms, utc);
    let hhmm_p8 = format_local_hhmm(sample_ms, plus8);
    let hhmm_m5 = format_local_hhmm(sample_ms, minus5);
    assert_ne!(hhmm_utc, hhmm_p8);
    assert_ne!(hhmm_utc, hhmm_m5);
    assert_ne!(
        format_local_hhmmss(sample_ms, plus8),
        format_local_hhmmss(sample_ms, minus5)
    );
    assert_ne!(
        format_local_hover_timestamp(sample_ms, plus8, &lang_en),
        format_local_hover_timestamp(sample_ms, minus5, &lang_en)
    );
    assert_ne!(
        format_local_axis_tick(sample_ms, 86_400_000, plus8, &lang_zh),
        format_local_axis_tick(sample_ms, 86_400_000, minus5, &lang_zh)
    );

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for unit in OddsUnit::ALL {
            assert_eq!(format_odds(bad, unit), "--");
        }
        assert_eq!(format_delta_pp(bad), "--");
        assert_eq!(format_overround_pct(bad), "--");
        assert!(compute_implied_apy(bad, BASE_NOW_MS, BASE_NOW_MS + 86_400_000).is_none());
        let l = prob_to_logit(bad);
        assert!(l.is_finite());
        let p = logit_to_prob(bad);
        assert!((LOGIT_PROB_MIN..=LOGIT_PROB_MAX).contains(&p));
        let (r_lo, r_hi) = compute_symmetric_logit_range(bad, 0.5, bad);
        assert!(r_lo.is_finite() && r_hi.is_finite() && r_hi > r_lo);
        let y_tf = YScaleTransform::from_data(ChartScale::Logit, bad, bad);
        assert!(y_tf.lo.is_finite() && y_tf.hi.is_finite());
        assert_eq!(
            format_strike_value(bad, widget_prediction_market::distribution::StrikeUnit::Usd),
            "--"
        );
    }
    assert!(
        compute_headline_price(
            Some(f64::NAN),
            Some(f64::INFINITY),
            None,
            None,
            Some(f64::NAN)
        )
        .is_none()
    );
    assert!(format_countdown(BASE_NOW_MS + 1_000, BASE_NOW_MS).is_none());
}
