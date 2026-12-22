use crate::view::HeaderLayoutTier;

#[test]
fn header_layout_tier_helpers_match_contract() {
    assert!(HeaderLayoutTier::FullDateAndSearch.shows_date());
    assert!(HeaderLayoutTier::FullDateAndSearch.shows_date_label());
    assert!(HeaderLayoutTier::FullDateAndSearch.shows_search());

    assert!(HeaderLayoutTier::IconDateAndSearch.shows_date());
    assert!(!HeaderLayoutTier::IconDateAndSearch.shows_date_label());
    assert!(HeaderLayoutTier::IconDateAndSearch.shows_search());

    assert!(HeaderLayoutTier::IconDateOnly.shows_date());
    assert!(!HeaderLayoutTier::IconDateOnly.shows_date_label());
    assert!(!HeaderLayoutTier::IconDateOnly.shows_search());

    assert!(!HeaderLayoutTier::RightClusterOnly.shows_date());
    assert!(!HeaderLayoutTier::RightClusterOnly.shows_date_label());
    assert!(!HeaderLayoutTier::RightClusterOnly.shows_search());
}

#[test]
fn header_layout_tier_exact_thresholds_and_budgets() {
    assert_eq!(
        HeaderLayoutTier::resolve(248.0, HeaderLayoutTier::FullDateAndSearch, false, 0),
        HeaderLayoutTier::FullDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(247.9, HeaderLayoutTier::FullDateAndSearch, false, 0),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(152.0, HeaderLayoutTier::IconDateAndSearch, false, 0),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(151.9, HeaderLayoutTier::IconDateAndSearch, false, 0),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(84.0, HeaderLayoutTier::IconDateOnly, false, 0),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(83.9, HeaderLayoutTier::IconDateOnly, false, 0),
        HeaderLayoutTier::RightClusterOnly
    );

    assert_eq!(
        HeaderLayoutTier::resolve(336.0, HeaderLayoutTier::FullDateAndSearch, true, 0),
        HeaderLayoutTier::FullDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(335.9, HeaderLayoutTier::FullDateAndSearch, true, 0),
        HeaderLayoutTier::IconDateAndSearch
    );

    assert_eq!(
        HeaderLayoutTier::resolve(264.0, HeaderLayoutTier::FullDateAndSearch, false, 2),
        HeaderLayoutTier::FullDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(263.9, HeaderLayoutTier::FullDateAndSearch, false, 2),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(168.0, HeaderLayoutTier::IconDateAndSearch, false, 2),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(167.9, HeaderLayoutTier::IconDateAndSearch, false, 2),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(100.0, HeaderLayoutTier::IconDateOnly, false, 2),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(99.9, HeaderLayoutTier::IconDateOnly, false, 2),
        HeaderLayoutTier::RightClusterOnly
    );

    assert_eq!(
        HeaderLayoutTier::resolve(352.0, HeaderLayoutTier::FullDateAndSearch, true, 1),
        HeaderLayoutTier::FullDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(351.9, HeaderLayoutTier::FullDateAndSearch, true, 1),
        HeaderLayoutTier::IconDateAndSearch
    );
}

#[test]
fn header_layout_tier_hysteresis_prevents_oscillation() {
    assert_eq!(
        HeaderLayoutTier::resolve(255.9, HeaderLayoutTier::IconDateAndSearch, false, 0),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(256.0, HeaderLayoutTier::IconDateAndSearch, false, 0),
        HeaderLayoutTier::FullDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(252.0, HeaderLayoutTier::FullDateAndSearch, false, 0),
        HeaderLayoutTier::FullDateAndSearch
    );

    assert_eq!(
        HeaderLayoutTier::resolve(159.9, HeaderLayoutTier::IconDateOnly, false, 0),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(160.0, HeaderLayoutTier::IconDateOnly, false, 0),
        HeaderLayoutTier::IconDateAndSearch
    );
    assert_eq!(
        HeaderLayoutTier::resolve(156.0, HeaderLayoutTier::IconDateAndSearch, false, 0),
        HeaderLayoutTier::IconDateAndSearch
    );

    assert_eq!(
        HeaderLayoutTier::resolve(91.9, HeaderLayoutTier::RightClusterOnly, false, 0),
        HeaderLayoutTier::RightClusterOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(92.0, HeaderLayoutTier::RightClusterOnly, false, 0),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(88.0, HeaderLayoutTier::IconDateOnly, false, 0),
        HeaderLayoutTier::IconDateOnly
    );

    assert_eq!(
        HeaderLayoutTier::resolve(175.9, HeaderLayoutTier::IconDateOnly, false, 1),
        HeaderLayoutTier::IconDateOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(176.0, HeaderLayoutTier::IconDateOnly, false, 1),
        HeaderLayoutTier::IconDateAndSearch
    );

    assert_eq!(
        HeaderLayoutTier::resolve(f32::NAN, HeaderLayoutTier::FullDateAndSearch, false, 0),
        HeaderLayoutTier::RightClusterOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(f32::INFINITY, HeaderLayoutTier::FullDateAndSearch, false, 0),
        HeaderLayoutTier::RightClusterOnly
    );
    assert_eq!(
        HeaderLayoutTier::resolve(
            f32::NEG_INFINITY,
            HeaderLayoutTier::FullDateAndSearch,
            false,
            0
        ),
        HeaderLayoutTier::RightClusterOnly
    );
}
