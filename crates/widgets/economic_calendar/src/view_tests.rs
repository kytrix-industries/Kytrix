use crate::view::ToolbarLayoutTier;

#[test]
fn toolbar_layout_tier_helpers_match_contract() {
    assert!(ToolbarLayoutTier::FullDate.shows_date_label());
    assert!(!ToolbarLayoutTier::IconDate.shows_date_label());
}

#[test]
fn toolbar_layout_tier_exact_thresholds_and_budgets() {
    assert_eq!(
        ToolbarLayoutTier::resolve(256.0, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(255.9, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::IconDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(272.0, ToolbarLayoutTier::FullDate, false, 1),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(271.9, ToolbarLayoutTier::FullDate, false, 1),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(272.0, ToolbarLayoutTier::FullDate, false, 3),
        ToolbarLayoutTier::FullDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(344.0, ToolbarLayoutTier::FullDate, true, 0),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(343.9, ToolbarLayoutTier::FullDate, true, 0),
        ToolbarLayoutTier::IconDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(360.0, ToolbarLayoutTier::FullDate, true, 1),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(359.9, ToolbarLayoutTier::FullDate, true, 1),
        ToolbarLayoutTier::IconDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(320.0, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(320.0, ToolbarLayoutTier::FullDate, false, 2),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(320.0, ToolbarLayoutTier::FullDate, true, 0),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(320.0, ToolbarLayoutTier::FullDate, true, 2),
        ToolbarLayoutTier::IconDate
    );
}

#[test]
fn toolbar_layout_tier_hysteresis_and_non_finite_guards() {
    assert_eq!(
        ToolbarLayoutTier::resolve(263.9, ToolbarLayoutTier::IconDate, false, 0),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(264.0, ToolbarLayoutTier::IconDate, false, 0),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(260.0, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::FullDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(279.9, ToolbarLayoutTier::IconDate, false, 1),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(280.0, ToolbarLayoutTier::IconDate, false, 1),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(276.0, ToolbarLayoutTier::FullDate, false, 1),
        ToolbarLayoutTier::FullDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(351.9, ToolbarLayoutTier::IconDate, true, 0),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(352.0, ToolbarLayoutTier::IconDate, true, 0),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(348.0, ToolbarLayoutTier::FullDate, true, 0),
        ToolbarLayoutTier::FullDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(367.9, ToolbarLayoutTier::IconDate, true, 2),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(368.0, ToolbarLayoutTier::IconDate, true, 2),
        ToolbarLayoutTier::FullDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(364.0, ToolbarLayoutTier::FullDate, true, 2),
        ToolbarLayoutTier::FullDate
    );

    assert_eq!(
        ToolbarLayoutTier::resolve(f32::NAN, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(f32::INFINITY, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::IconDate
    );
    assert_eq!(
        ToolbarLayoutTier::resolve(f32::NEG_INFINITY, ToolbarLayoutTier::FullDate, false, 0),
        ToolbarLayoutTier::IconDate
    );
}
