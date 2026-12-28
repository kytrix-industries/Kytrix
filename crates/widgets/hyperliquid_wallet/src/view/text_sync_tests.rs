use ui::style::FontFamilyRole;

use crate::view::text_sync::{
    MAX_VIRTUAL_POOL_SLOTS, compute_visible_pool_count, effective_row_height, same_advance_shape,
};

#[test]
fn mono_ascii_same_length_preserves_advance_shape() {
    assert!(same_advance_shape(
        "$12,345.67",
        "$98,765.43",
        FontFamilyRole::Mono,
        true
    ));
    assert!(!same_advance_shape(
        "$12,345.67",
        "$9,876.54",
        FontFamilyRole::Mono,
        true
    ));
    assert!(!same_advance_shape("", "$1.00", FontFamilyRole::Mono, true));
}

#[test]
fn sans_tabular_matches_digits_only() {
    assert!(same_advance_shape(
        "WS 3/8",
        "WS 7/8",
        FontFamilyRole::Sans,
        true
    ));
    assert!(!same_advance_shape(
        "WS 3/8",
        "WS 7/8",
        FontFamilyRole::Sans,
        false
    ));
    assert!(!same_advance_shape(
        "WS 3/8",
        "RS 7/8",
        FontFamilyRole::Sans,
        true
    ));
}

#[test]
fn pool_count_and_row_height_handle_non_finite_inputs() {
    assert_eq!(compute_visible_pool_count(f32::NAN, 32.0, 2, 12), 12);
    assert_eq!(compute_visible_pool_count(400.0, 0.0, 2, 12), 12);
    assert_eq!(
        compute_visible_pool_count(100_000.0, 10.0, 2, 12),
        MAX_VIRTUAL_POOL_SLOTS
    );
    assert_eq!(compute_visible_pool_count(320.0, 32.0, 2, 12), 12);
    assert!(effective_row_height(32.0, 1.5) > 30.0);
    assert!(effective_row_height(f32::NAN, f32::INFINITY) >= 1.0);
}
