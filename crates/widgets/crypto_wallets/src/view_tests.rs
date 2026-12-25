use crate::view::{
    DEFAULT_CHAIN_FALLBACK_W, DEFAULT_DIR_SEG_FALLBACK_W, TOOLBAR_GAP_PX, TOOLBAR_HYSTERESIS_PX,
    TOOLBAR_SEARCH_MIN_WIDTH_PX, ToolbarOverflowStage, ToolbarWidthMetrics,
};

fn base_metrics() -> ToolbarWidthMetrics {
    ToolbarWidthMetrics {
        manage_w: 24.0,
        dir_seg_w: DEFAULT_DIR_SEG_FALLBACK_W,
        chain_w: DEFAULT_CHAIN_FALLBACK_W,
        filter_w: 24.0,
        reminder_w: 24.0,
    }
}

fn thresholds(m: ToolbarWidthMetrics) -> (f32, f32, f32) {
    let t_no_dir = m.manage_w + m.chain_w + m.filter_w + m.reminder_w + 3.0 * TOOLBAR_GAP_PX;
    let t_no_search =
        m.manage_w + m.dir_seg_w + m.chain_w + m.filter_w + m.reminder_w + 4.0 * TOOLBAR_GAP_PX;
    let t_full = t_no_search + TOOLBAR_SEARCH_MIN_WIDTH_PX + TOOLBAR_GAP_PX;
    (t_full, t_no_search, t_no_dir)
}

fn stage_rank(stage: ToolbarOverflowStage) -> u8 {
    match stage {
        ToolbarOverflowStage::Full => 0,
        ToolbarOverflowStage::HideSearch => 1,
        ToolbarOverflowStage::HideSearchAndDir => 2,
        ToolbarOverflowStage::CompactIconsOnly => 3,
    }
}

#[test]
fn toolbar_overflow_stage_monotonic_priority() {
    let m = base_metrics();
    let (t_full, t_no_search, t_no_dir) = thresholds(m);
    assert!(t_full > t_no_search && t_no_search > t_no_dir);

    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, t_full + 40.0, m),
        ToolbarOverflowStage::Full
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, t_full, m),
        ToolbarOverflowStage::Full
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, t_full - 0.5, m),
        ToolbarOverflowStage::HideSearch
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearch, t_no_search, m),
        ToolbarOverflowStage::HideSearch
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearch, t_no_search - 0.5, m),
        ToolbarOverflowStage::HideSearchAndDir
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearchAndDir, t_no_dir, m),
        ToolbarOverflowStage::HideSearchAndDir
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearchAndDir, t_no_dir - 0.5, m),
        ToolbarOverflowStage::CompactIconsOnly
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::CompactIconsOnly, 0.0, m),
        ToolbarOverflowStage::CompactIconsOnly
    );

    let widths = [
        500.0,
        t_full,
        t_full - 1.0,
        t_no_search,
        t_no_search - 1.0,
        t_no_dir,
        t_no_dir - 1.0,
        20.0,
    ];
    for prev in [
        ToolbarOverflowStage::Full,
        ToolbarOverflowStage::HideSearch,
        ToolbarOverflowStage::HideSearchAndDir,
        ToolbarOverflowStage::CompactIconsOnly,
    ] {
        let mut prev_rank = 0u8;
        for w in widths {
            let resolved = ToolbarOverflowStage::resolve(prev, w, m);
            let r = stage_rank(resolved);
            assert!(r >= prev_rank);
            prev_rank = r;
        }
    }
}

#[test]
fn toolbar_overflow_stage_hysteresis_prevents_oscillation() {
    let m = base_metrics();
    let (t_full, t_no_search, t_no_dir) = thresholds(m);
    let band_half = TOOLBAR_HYSTERESIS_PX * 0.5;

    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, t_full + band_half, m),
        ToolbarOverflowStage::Full
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearch, t_full + band_half, m),
        ToolbarOverflowStage::HideSearch
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::HideSearch,
            t_full + TOOLBAR_HYSTERESIS_PX,
            m
        ),
        ToolbarOverflowStage::Full
    );

    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::HideSearch, t_no_search + band_half, m),
        ToolbarOverflowStage::HideSearch
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::HideSearchAndDir,
            t_no_search + band_half,
            m
        ),
        ToolbarOverflowStage::HideSearchAndDir
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::HideSearchAndDir,
            t_no_search + TOOLBAR_HYSTERESIS_PX,
            m
        ),
        ToolbarOverflowStage::HideSearch
    );

    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::HideSearchAndDir,
            t_no_dir + band_half,
            m
        ),
        ToolbarOverflowStage::HideSearchAndDir
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::CompactIconsOnly,
            t_no_dir + band_half,
            m
        ),
        ToolbarOverflowStage::CompactIconsOnly
    );
    assert_eq!(
        ToolbarOverflowStage::resolve(
            ToolbarOverflowStage::CompactIconsOnly,
            t_no_dir + TOOLBAR_HYSTERESIS_PX,
            m
        ),
        ToolbarOverflowStage::HideSearchAndDir
    );

    let mut stage = ToolbarOverflowStage::Full;
    stage = ToolbarOverflowStage::resolve(stage, t_full - 1.0, m);
    assert_eq!(stage, ToolbarOverflowStage::HideSearch);
    for step in 0..10 {
        let w = if step % 2 == 0 {
            t_full + band_half
        } else {
            t_full - 1.0
        };
        stage = ToolbarOverflowStage::resolve(stage, w, m);
        assert_eq!(stage, ToolbarOverflowStage::HideSearch);
    }
}

#[test]
fn toolbar_overflow_stage_sanitizes_non_finite_and_zero_inputs() {
    let fallback = base_metrics();
    let (t_full, t_no_search, t_no_dir) = thresholds(fallback);

    for bad_avail in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -10.0, 0.0] {
        assert_eq!(
            ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, bad_avail, fallback),
            ToolbarOverflowStage::CompactIconsOnly
        );
    }

    let bad_metrics = [
        ToolbarWidthMetrics {
            manage_w: f32::NAN,
            dir_seg_w: -5.0,
            chain_w: 0.0,
            filter_w: f32::INFINITY,
            reminder_w: f32::NEG_INFINITY,
        },
        ToolbarWidthMetrics {
            manage_w: 0.0,
            dir_seg_w: f32::NAN,
            chain_w: f32::INFINITY,
            filter_w: -1.0,
            reminder_w: 0.0,
        },
    ];

    for bad in bad_metrics {
        for avail in [
            t_full + 10.0,
            t_full - 1.0,
            t_no_search - 1.0,
            t_no_dir - 1.0,
        ] {
            for prev in [
                ToolbarOverflowStage::Full,
                ToolbarOverflowStage::HideSearch,
                ToolbarOverflowStage::HideSearchAndDir,
                ToolbarOverflowStage::CompactIconsOnly,
            ] {
                assert_eq!(
                    ToolbarOverflowStage::resolve(prev, avail, bad),
                    ToolbarOverflowStage::resolve(prev, avail, fallback)
                );
            }
        }
    }
}

#[test]
fn toolbar_overflow_stage_visibility_matrix() {
    let cases = [
        (ToolbarOverflowStage::Full, true, true, true),
        (ToolbarOverflowStage::HideSearch, false, true, true),
        (ToolbarOverflowStage::HideSearchAndDir, false, false, true),
        (ToolbarOverflowStage::CompactIconsOnly, false, false, false),
    ];
    for (stage, search, dir, chain) in cases {
        assert_eq!(stage.shows_search(), search);
        assert_eq!(stage.shows_dir(), dir);
        assert_eq!(stage.shows_chain(), chain);
    }
}

#[test]
fn toolbar_overflow_stage_tiny_dir_seg_and_extreme_metrics() {
    let tiny_metrics = [
        ToolbarWidthMetrics {
            manage_w: 24.0,
            dir_seg_w: 5.0,
            chain_w: 64.0,
            filter_w: 24.0,
            reminder_w: 24.0,
        },
        ToolbarWidthMetrics {
            manage_w: 24.0,
            dir_seg_w: 1.0,
            chain_w: 1.0,
            filter_w: 24.0,
            reminder_w: 24.0,
        },
    ];

    for m in tiny_metrics {
        let (t_full, t_no_search, t_no_dir) = thresholds(m);
        assert!(t_full > t_no_search && t_no_search > t_no_dir);

        for prev in [
            ToolbarOverflowStage::Full,
            ToolbarOverflowStage::HideSearch,
            ToolbarOverflowStage::HideSearchAndDir,
            ToolbarOverflowStage::CompactIconsOnly,
        ] {
            assert_eq!(
                ToolbarOverflowStage::resolve(prev, t_full + TOOLBAR_HYSTERESIS_PX + 1.0, m),
                ToolbarOverflowStage::Full
            );
            assert_eq!(
                ToolbarOverflowStage::resolve(prev, t_no_dir - 0.1, m),
                ToolbarOverflowStage::CompactIconsOnly
            );

            let mut prev_rank = 0u8;
            for avail in [
                t_full + 20.0,
                t_full,
                t_no_search,
                t_no_dir,
                t_no_dir - 1.0,
                0.0,
            ] {
                let r = stage_rank(ToolbarOverflowStage::resolve(prev, avail, m));
                assert!(r >= prev_rank);
                prev_rank = r;
            }
        }

        assert_eq!(
            ToolbarOverflowStage::resolve(
                ToolbarOverflowStage::HideSearchAndDir,
                t_no_search + TOOLBAR_HYSTERESIS_PX * 0.5,
                m
            ),
            ToolbarOverflowStage::HideSearchAndDir
        );
        assert_eq!(
            ToolbarOverflowStage::resolve(
                ToolbarOverflowStage::HideSearchAndDir,
                t_no_search + TOOLBAR_HYSTERESIS_PX,
                m
            ),
            ToolbarOverflowStage::HideSearch
        );
    }

    let huge = ToolbarWidthMetrics {
        manage_w: f32::MAX,
        dir_seg_w: f32::MAX,
        chain_w: f32::MAX,
        filter_w: f32::MAX,
        reminder_w: f32::MAX,
    };
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, 1280.0, huge),
        ToolbarOverflowStage::CompactIconsOnly
    );

    let zero_dir = ToolbarWidthMetrics {
        manage_w: 24.0,
        dir_seg_w: 0.0,
        chain_w: 64.0,
        filter_w: 24.0,
        reminder_w: 24.0,
    };
    let fb = base_metrics();
    assert_eq!(
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, 300.0, zero_dir),
        ToolbarOverflowStage::resolve(ToolbarOverflowStage::Full, 300.0, fb)
    );
}
