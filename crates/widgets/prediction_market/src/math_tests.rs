use i18n::{locale::Locale, translate::Translate};
use proptest::prelude::*;
use time::UtcOffset;
use ui::reactive::ReactiveRuntime;
use widget::services::LanguageState;

use crate::{
    config::OddsUnit,
    math::{
        LOGIT_PROB_MAX, LOGIT_PROB_MIN, compute_symmetric_logit_range, format_compact_usd,
        format_countdown, format_countdown_localized, format_delta_pp, format_local_axis_tick,
        format_local_hhmm, format_local_hhmmss, format_local_hover_timestamp, format_odds,
        format_overround_pct, logit_to_prob, prob_to_logit,
    },
};

fn test_lang(locale: Locale) -> LanguageState {
    let mut rt = ReactiveRuntime::new();
    LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), locale),
    )
}

#[test]
fn odds_and_delta_formatting_cover_all_units() {
    assert_eq!(format_odds(0.4, OddsUnit::Percent), "40.0%");
    assert_eq!(format_odds(0.4, OddsUnit::Cents), "40.0¢");
    assert_eq!(format_odds(0.4, OddsUnit::Decimal), "2.50x");
    assert_eq!(format_odds(0.4, OddsUnit::American), "+150");
    assert_eq!(format_odds(2.0 / 3.0, OddsUnit::American), "-200");
    assert_eq!(format_odds(0.5, OddsUnit::American), "+100");
    assert_eq!(format_odds(f64::NAN, OddsUnit::Percent), "--");
    assert_eq!(format_odds(0.0005, OddsUnit::Percent), "<0.1%");
    assert_eq!(format_odds(0.9995, OddsUnit::Percent), ">99.9%");

    assert_eq!(format_delta_pp(0.042), "+4.2pp");
    assert_eq!(format_delta_pp(-0.035), "-3.5pp");
    assert_eq!(format_delta_pp(0.0001), "0.0pp");
    assert_eq!(format_delta_pp(f64::NAN), "--");
}

#[test]
fn overround_formatting_never_clamps_above_100_percent() {
    assert_eq!(format_overround_pct(1.042), "104.2%");
    assert_eq!(format_overround_pct(1.35), "135.0%");
    assert_eq!(format_overround_pct(0.975), "97.5%");
    assert_eq!(format_overround_pct(-0.1), "--");
    assert_eq!(format_overround_pct(f64::NAN), "--");
}

#[test]
fn compact_usd_and_countdown_format_cleanly() {
    assert_eq!(format_compact_usd(0.0), "$0");
    assert_eq!(format_compact_usd(4.25), "$4.25");
    assert_eq!(format_compact_usd(250.0), "$250");
    assert_eq!(format_compact_usd(12_500.0), "$12.5K");
    assert_eq!(format_compact_usd(4_250_000.0), "$4.25M");
    assert_eq!(format_compact_usd(1_500_000_000.0), "$1.50B");
    assert_eq!(format_compact_usd(f64::INFINITY), "--");

    assert_eq!(format_countdown(1_000, 1_000), None);
    assert_eq!(format_countdown(1_000, 46_000).as_deref(), Some("45s"));
    assert_eq!(format_countdown(0, 3_900_000).as_deref(), Some("1h 05m"));
    assert_eq!(
        format_countdown(0, 3 * 86_400_000 + 4 * 3_600_000).as_deref(),
        Some("3d 4h")
    );

    let lang = test_lang(Locale::En);
    assert_eq!(format_countdown_localized(5_000, 1_000, &lang), "Ended");
}

#[test]
fn local_timezone_formatting_applies_utc_offset_and_locale() {
    let ts_ms = 1_710_504_000_000i64;
    let utc = UtcOffset::UTC;
    let plus8 = UtcOffset::from_hms(8, 0, 0).expect("+8");
    assert_eq!(format_local_hhmm(ts_ms, utc), "12:00");
    assert_eq!(format_local_hhmm(ts_ms, plus8), "20:00");
    assert_eq!(format_local_hhmmss(ts_ms, plus8), "20:00:00");

    let lang_en = test_lang(Locale::En);
    let hover_utc = format_local_hover_timestamp(ts_ms, utc, &lang_en);
    let hover_plus8 = format_local_hover_timestamp(ts_ms, plus8, &lang_en);
    assert!(hover_utc.contains("12:00"));
    assert!(hover_plus8.contains("8:00"));
    assert_ne!(hover_utc, hover_plus8);

    let tick_short = format_local_axis_tick(ts_ms, 6 * 3_600_000, plus8, &lang_en);
    let tick_mid = format_local_axis_tick(ts_ms, 30 * 86_400_000, plus8, &lang_en);
    let tick_long = format_local_axis_tick(ts_ms, 365 * 86_400_000, plus8, &lang_en);
    assert!(tick_short.contains("8:00"));
    assert!(tick_mid.contains("Mar"));
    assert!(tick_long.contains("2024"));
}

proptest! {
    #[test]
    fn logit_roundtrip_is_accurate_and_odd_symmetric(p in 1e-4_f64..(1.0 - 1e-4_f64)) {
        let l = prob_to_logit(p);
        let back = logit_to_prob(l);
        prop_assert!((back - p).abs() < 1e-9);
        let l_comp = prob_to_logit(1.0 - p);
        prop_assert!((l + l_comp).abs() < 1e-9);
    }

    #[test]
    fn symmetric_logit_range_is_odd_symmetric_and_strictly_ordered(
        a in 1e-3_f64..0.999_f64,
        b in 1e-3_f64..0.999_f64,
        pad in 0.0_f64..1.0_f64,
    ) {
        let (lo_p, hi_p) = if a <= b { (a, b) } else { (b, a) };
        let (l0, l1) = compute_symmetric_logit_range(lo_p, hi_p, pad);
        prop_assert!(l0.is_finite() && l1.is_finite());
        prop_assert!(l0 < l1);
        prop_assert!(l0 <= prob_to_logit(lo_p) + 1e-9);
        prop_assert!(l1 >= prob_to_logit(hi_p) - 1e-9);

        let (m0, m1) = compute_symmetric_logit_range(1.0 - hi_p, 1.0 - lo_p, pad);
        prop_assert!((m0 + l1).abs() < 1e-9);
        prop_assert!((m1 + l0).abs() < 1e-9);

        let pad_lo = prob_to_logit(lo_p) - l0;
        let pad_hi = l1 - prob_to_logit(hi_p);
        prop_assert!((pad_lo - pad_hi).abs() < 1e-9);
    }

    #[test]
    fn logit_clamps_extreme_inputs_safely(raw in -100.0_f64..100.0_f64) {
        let p = logit_to_prob(raw);
        prop_assert!((LOGIT_PROB_MIN..=LOGIT_PROB_MAX).contains(&p));
        let l = prob_to_logit(raw);
        prop_assert!(l.is_finite());
    }
}
