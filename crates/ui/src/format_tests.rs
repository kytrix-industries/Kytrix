use crate::format::{format_compact_volume, format_percent, format_price, format_signed_delta};

#[test]
fn format_numeric_helpers_cover_finite_non_finite_large_and_tiers() {
    assert_eq!(format_price(f64::NAN, 2), "--");
    assert_eq!(format_price(f64::INFINITY, 2), "--");
    assert_eq!(format_price(0.0, 2), "0.00");
    assert_eq!(format_price(-0.0001, 2), "0.00");
    assert_eq!(format_price(1_234_567.89, 2), "1,234,567.89");
    assert_eq!(format_price(-42.5, 0), "-43");
    assert_eq!(format_price(1e22, 2), "10,000,000,000,000,000,000,000.00");
    assert_eq!(format_price(1e22, 0), "10,000,000,000,000,000,000,000");

    assert_eq!(format_signed_delta(12.34, 2), "+12.34");
    assert_eq!(format_signed_delta(-12.34, 2), "-12.34");
    assert_eq!(format_signed_delta(0.0, 2), "0.00");

    assert_eq!(format_percent(3.456, 2, true), "+3.46%");
    assert_eq!(format_percent(3.456, 2, false), "3.46%");
    assert_eq!(format_percent(-1.5, 1, true), "-1.5%");

    assert_eq!(format_compact_volume(f64::NEG_INFINITY), "--");
    assert_eq!(format_compact_volume(12.5), "12.50");
    assert_eq!(format_compact_volume(1_500.0), "1.50K");
    assert_eq!(format_compact_volume(999_999.0), "1.00M");
    assert_eq!(format_compact_volume(-2_500_000_000.0), "-2.50B");
    assert_eq!(format_compact_volume(3_250_000_000_000.0), "3.25T");
}
