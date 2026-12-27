use crate::quant::{
    BookPriceQty, DEFAULT_SLIPPAGE_SIZES_USD, HeadlinePriceSource, compute_headline_price,
    compute_implied_apy, compute_overround, compute_slippage_chips, format_apy,
    is_scanner_carry_eligible, vig_normalize,
};

#[test]
fn headline_price_uses_midpoint_when_liquid_and_falls_back_on_wide_spread() {
    let liquid = compute_headline_price(Some(0.60), Some(0.64), Some(0.55), Some(0.50), Some(0.01))
        .expect("liquid");
    assert_eq!(liquid.source, HeadlinePriceSource::Midpoint);
    assert!(!liquid.is_wide_spread);
    assert!((liquid.price - 0.62).abs() < 1e-9);
    assert!((liquid.spread.unwrap() - 0.04).abs() < 1e-9);

    let wide = compute_headline_price(Some(0.20), Some(0.80), Some(0.41), Some(0.35), Some(0.01))
        .expect("wide");
    assert_eq!(wide.source, HeadlinePriceSource::LastTrade);
    assert!(wide.is_wide_spread);
    assert!((wide.price - 0.41).abs() < 1e-9);
    assert!((wide.midpoint.unwrap() - 0.50).abs() < 1e-9);

    let wide_no_trade =
        compute_headline_price(Some(0.10), Some(0.90), None, Some(0.33), Some(0.01))
            .expect("wide fallback");
    assert_eq!(wide_no_trade.source, HeadlinePriceSource::Fallback);
    assert!(wide_no_trade.is_wide_spread);
    assert!((wide_no_trade.price - 0.33).abs() < 1e-9);
}

#[test]
fn overround_respects_mutual_exclusivity_and_never_clamps_sum() {
    assert_eq!(compute_overround(Some(false), &[0.6, 0.7], false), None);
    assert_eq!(compute_overround(None, &[0.6, 0.7], false), None);

    let binary = compute_overround(None, &[0.53, 0.51], true).expect("binary overround");
    assert!((binary.sum_prob - 1.04).abs() < 1e-9);
    assert!((binary.vig_pp - 4.0).abs() < 1e-9);

    let multi = compute_overround(Some(true), &[0.50, 0.40, 0.30], false).expect("multi overround");
    assert!((multi.sum_prob - 1.20).abs() < 1e-9);
    assert!((multi.vig_pp - 20.0).abs() < 1e-9);

    let normed = vig_normalize(&[0.50, 0.40, 0.30], multi.sum_prob);
    let sum: f64 = normed.iter().sum();
    assert!((sum - 1.0).abs() < 1e-9);
    assert!((normed[0] - 0.50 / 1.20).abs() < 1e-9);
}

#[test]
fn implied_apy_computes_simple_and_effective_and_carry_eligibility() {
    let now = 1_700_000_000_000i64;
    let in_30d = now + 30 * 86_400_000;
    let apy = compute_implied_apy(0.95, now, in_30d).expect("valid apy");
    let expected_simple = ((1.0 - 0.95) / 0.95) * (365.0 / 30.0);
    assert!((apy.simple_annualized - expected_simple).abs() < 1e-9);
    let expected_eff = (1.0_f64 / 0.95).powf(365.0 / 30.0) - 1.0;
    assert!((apy.effective_annualized.unwrap() - expected_eff).abs() < 1e-6);
    assert!(apy.carry_eligible);
    assert!(is_scanner_carry_eligible(0.95, now, in_30d));

    assert!(!is_scanner_carry_eligible(0.50, now, in_30d));
    assert!(!is_scanner_carry_eligible(
        0.95,
        now,
        now + 120 * 86_400_000
    ));
    assert!(compute_implied_apy(0.95, now, now + 1_000_000).is_none());
    assert!(compute_implied_apy(0.005, now, in_30d).is_none());
    assert!(compute_implied_apy(0.99995, now, in_30d).is_none());
    assert!(compute_implied_apy(f64::NAN, now, in_30d).is_none());

    assert_eq!(format_apy(0.142), "14.2%");
    assert_eq!(format_apy(1.45), "145%");
    assert_eq!(format_apy(15.0), ">999%");
}

#[test]
fn slippage_chips_and_2pp_depth_compute_exact_vwap_and_illiquid_flags() {
    let asks = vec![
        BookPriceQty {
            price: 0.51,
            qty: 2_000.0,
        },
        BookPriceQty {
            price: 0.52,
            qty: 10_000.0,
        },
        BookPriceQty {
            price: 0.55,
            qty: 5_000.0,
        },
    ];
    let bids = vec![
        BookPriceQty {
            price: 0.49,
            qty: 3_000.0,
        },
        BookPriceQty {
            price: 0.48,
            qty: 10_000.0,
        },
        BookPriceQty {
            price: 0.44,
            qty: 5_000.0,
        },
    ];
    let gauge = compute_slippage_chips(&asks, &bids, Some(0.50), DEFAULT_SLIPPAGE_SIZES_USD);

    assert!(gauge.chips[0].buy_fillable);
    assert!((gauge.chips[0].buy_vwap.unwrap() - 0.51).abs() < 1e-9);
    assert!((gauge.chips[0].buy_impact_pp.unwrap() - 1.0).abs() < 1e-6);

    assert!(gauge.chips[1].buy_fillable);
    let expected_5k_qty = (1_020.0 / 0.51) + (3_980.0 / 0.52);
    let expected_5k_vwap = 5_000.0 / expected_5k_qty;
    assert!((gauge.chips[1].buy_vwap.unwrap() - expected_5k_vwap).abs() < 1e-9);

    assert!(!gauge.chips[2].buy_fillable);
    assert_eq!(gauge.chips[2].buy_vwap, None);

    assert!(gauge.chips[0].sell_fillable);
    assert!(gauge.chips[1].sell_fillable);
    assert!(!gauge.chips[2].sell_fillable);

    let expected_ask_2pp = 0.51 * 2_000.0 + 0.52 * 10_000.0;
    let expected_bid_2pp = 0.49 * 3_000.0 + 0.48 * 10_000.0;
    assert!((gauge.ask_depth_2pp_usd - expected_ask_2pp).abs() < 1e-6);
    assert!((gauge.bid_depth_2pp_usd - expected_bid_2pp).abs() < 1e-6);
}
