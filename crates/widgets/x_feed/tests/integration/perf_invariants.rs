use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::download::LocalTranslationStatus;
use kytrix_model::domains::{XMedia, XPost, XPostContent, XSelectionStatus, XTextSegment};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use widget::headless::{
    assertions::{assert_contains_text, assert_no_visible_text_overlap},
    harness::WidgetHarness,
};
use widget_x_feed::{
    clock::ManualXFeedClock,
    config::{AlertConfig, AlertScope, FeedLayoutMode, TimeDisplayMode, XFeedConfig},
    engine::DialogPage,
    media::MediaEntry,
    view::counters::{reset_x_feed_render_counters, x_feed_render_counters},
};

use crate::fixtures::{
    MockLocalTranslator, click_list_node_visual, click_text_in_subtree, default_now_ms,
    encode_png_bytes, entitled_session, find_slot_for_tweet, hover_list_node_visual,
    make_500_posts, make_test_audio_hub, make_x_feed_harness, push_live_post, sample_post,
    sample_profile, sample_selection, setup_hub, slot_visual_center, ts, wait_until_loaded,
    widget_ref,
};

fn build_500_harness(
    size: (f32, f32),
    config: XFeedConfig,
) -> (
    WidgetHarness,
    Arc<kytrix_model::memory::InMemoryKytrixHub>,
    Arc<ManualXFeedClock>,
    Arc<audio::hub::AudioHub>,
) {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let (posts, profiles) = make_500_posts(now.as_i64());
    let selections = profiles
        .iter()
        .cloned()
        .map(|p| sample_selection(p, XSelectionStatus::Active))
        .collect();
    let hub = setup_hub(posts, profiles, selections);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        config,
        size,
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    (h, hub, clock, audio)
}

#[test]
fn x_feed_idle_frame_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    h.pump_until_idle(60);
    for idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "idle frame {idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn x_feed_draw_calls_bounded_card_wide() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    h.pump_until_idle(60);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 96,
        "wide card draw_calls={draw_calls} limit=96"
    );
}

#[test]
fn x_feed_draw_calls_bounded_card_narrow() {
    let (mut h, _, _, _) = build_500_harness((360.0, 680.0), XFeedConfig::default());
    h.pump_until_idle(60);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 96,
        "narrow card draw_calls={draw_calls} limit=96"
    );
}

#[test]
fn x_feed_draw_calls_bounded_compact_wire() {
    let cfg = XFeedConfig {
        layout_mode: FeedLayoutMode::CompactWire,
        ..XFeedConfig::default()
    };
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), cfg);
    h.pump_until_idle(60);
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 96,
        "compact wire draw_calls={draw_calls} limit=96"
    );
}

#[test]
fn x_feed_scroll_500_posts_zero_node_churn() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    let base_slots = widget_ref(&h).view().slot_pool().slots().len();
    assert_eq!(base_slots, 32);

    let (sx, sy) = slot_visual_center(&h, 0);
    let mut max_delta = 0usize;
    for step in 0..30 {
        let dy = if step < 15 { 240.0 } else { -240.0 };
        h.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    assert_eq!(max_delta, 0);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(x_feed_render_counters().toolbar_rebuilds, 0);
}

#[test]
fn x_feed_subpixel_scroll_zero_full_layout() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    h.pump_until_idle(40);
    let base_nodes = h.dom_nodes().len();
    let (sx, sy) = slot_visual_center(&h, 0);

    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(sx), px(sy)),
            delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(12.0))),
            phase: ui::event::ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(widget_ref(&h).view().last_frac() > 5.0);
}

#[test]
fn x_feed_1hz_relative_time_zero_node_churn_zero_full_layout() {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let p1 = sample_profile(1, "clock_u", "Clock User");
    let hub = setup_hub(
        vec![sample_post(1, now.as_i64() - 1_000, 1, "Recent post")],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        hub,
        Arc::clone(&clock),
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut layout_ticks = 0u64;
    for _ in 0..10 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_ticks += 1;
        }
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    let counters = x_feed_render_counters();
    assert_eq!(layout_ticks, 0);
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert!(counters.relative_time_paint_updates >= 10);
}

#[test]
fn x_feed_1hz_wake_inactive_in_absolute_time_mode() {
    let cfg = XFeedConfig {
        time_display: TimeDisplayMode::Absolute,
        ..XFeedConfig::default()
    };
    let (mut h, _, clock, _) = build_500_harness((1000.0, 680.0), cfg);
    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    for _ in 0..5 {
        clock.advance_ms(1_000);
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    std::thread::sleep(Duration::from_millis(1_100));
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout);
    assert!(!out.did_paint);
    assert_eq!(x_feed_render_counters().relative_time_paint_updates, 0);
}

#[test]
fn x_feed_live_post_burst_zero_node_churn() {
    let (mut h, hub, clock, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();

    for i in 1..=10_u64 {
        let t = clock.advance_ms(1_000);
        push_live_post(
            &hub,
            sample_post(9_000 + i, t.as_i64(), 1, &format!("Burst live item #{i}")),
            Vec::new(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Burst live item #10"))
    });
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(x_feed_render_counters().toolbar_rebuilds, 0);
}

#[test]
fn x_feed_frozen_stream_live_burst_zero_scroll_jump_zero_slot_update() {
    let (mut h, hub, clock, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let _ = find_slot_for_tweet(&h, 9_910);
    let (sx, sy) = slot_visual_center(&h, 0);
    h.wheel_px(sx, sy, 0.0, 220.0, Modifiers::empty());
    h.pump_until_idle(180);

    let scroll_before = widget_ref(&h).view().scroll_y();
    assert!(scroll_before > 2.0);
    assert!(widget_ref(&h).is_frozen());
    let bound_before = widget_ref(&h).view().slot_pool().bound_tweet_ids().to_vec();
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    for i in 1..=25_u64 {
        let t = clock.advance_ms(1_000);
        push_live_post(
            &hub,
            sample_post(9_500 + i, t.as_i64(), 1, &format!("Frozen burst #{i}")),
            Vec::new(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().pending_unread.total == 25
    });

    assert_eq!(widget_ref(&h).view().scroll_y(), scroll_before);
    assert_eq!(
        widget_ref(&h).view().slot_pool().bound_tweet_ids(),
        bound_before.as_slice()
    );
    assert_eq!(x_feed_render_counters().slot_content_updates, 0);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(widget_ref(&h).view().jump_pill_visible());
}

#[test]
fn x_feed_media_decode_ready_zero_node_churn_zero_layout() {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let p1 = sample_profile(1, "media_perf", "Media Perf");
    let mut post = sample_post(101, now.as_i64() - 1_000, 1, "Chart snapshot");
    post.content.media.push(XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/perf_img.png"),
        width: 800,
        height: 600,
    });
    let hub = setup_hub(
        vec![post],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .media_cache()
                .get("https://pbs.twimg.com/media/perf_img.png"),
            Some(MediaEntry::Failed)
        )
    });

    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();
    hub.state.write().media.insert(
        SmolStr::new_static("https://pbs.twimg.com/media/perf_img.png"),
        encode_png_bytes(16, 16, [80, 160, 240, 255]),
    );
    let retry_btn = widget_ref(&h).view().slot_pool().slots()[0].media_retry_nodes()[0];
    let (rx, ry, rw, rh) = crate::fixtures::visual_rect_in_list(&h, retry_btn);
    h.headless.click(h.win, rx + rw * 0.5, ry + rh * 0.5);
    let mut retry_swap_frames = 0_usize;
    let deadline_retry = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline_retry {
        let before_swaps = x_feed_render_counters().media_swaps;
        let out = h.pump_frame(16.6);
        let after_swaps = x_feed_render_counters().media_swaps;
        assert_eq!(h.dom_nodes().len(), base_nodes);
        if after_swaps > before_swaps {
            assert!(
                !out.did_layout,
                "Failed -> Ready media swap frame must not trigger full layout"
            );
            retry_swap_frames += 1;
        }
        if matches!(
            widget_ref(&h)
                .media_cache()
                .get("https://pbs.twimg.com/media/perf_img.png"),
            Some(MediaEntry::Ready { .. })
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(retry_swap_frames >= 1);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);

    let mut post2 = sample_post(102, now.as_i64(), 1, "Second chart");
    post2.content.media.push(XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/perf_img2.png"),
        width: 800,
        height: 600,
    });
    hub.state.write().media.insert(
        SmolStr::new_static("https://pbs.twimg.com/media/perf_img2.png"),
        encode_png_bytes(16, 16, [120, 40, 200, 255]),
    );
    push_live_post(&hub, post2, Vec::new());
    let mut initial_swap_frames = 0_usize;
    let deadline_initial = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline_initial {
        let before_swaps = x_feed_render_counters().media_swaps;
        let out = h.pump_frame(16.6);
        let after_swaps = x_feed_render_counters().media_swaps;
        assert_eq!(h.dom_nodes().len(), base_nodes);
        if after_swaps > before_swaps {
            assert!(
                !out.did_layout,
                "Loading -> Ready media swap frame must not trigger full layout"
            );
            initial_swap_frames += 1;
        }
        if matches!(
            widget_ref(&h)
                .media_cache()
                .get("https://pbs.twimg.com/media/perf_img2.png"),
            Some(MediaEntry::Ready { .. })
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(initial_swap_frames >= 1);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    let out_idle = h.pump_frame(16.6);
    assert!(!out_idle.did_layout);
}

#[test]
fn x_feed_translation_ready_zero_node_churn_and_preserves_viewport() {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let p1 = sample_profile(1, "tr_perf", "Translator Perf");
    let mut posts = Vec::new();
    for i in 1..=20_u64 {
        posts.push(sample_post(
            100 + i,
            now.as_i64() - (25 - i as i64) * 1_000,
            1,
            &format!("日本語のニュース記事 #{i} 市場のボラティリティが上昇しています"),
        ));
    }
    let hub = setup_hub(
        posts,
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let tr = Arc::new(MockLocalTranslator::new(LocalTranslationStatus::Ready));
    tr.delay_ms.store(40, std::sync::atomic::Ordering::Release);

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(Arc::clone(&tr) as Arc<dyn data_core::download::LocalTranslationService>),
        XFeedConfig::default(),
        (1000.0, 600.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot_0_root = widget_ref(&h).view().slot_pool().slots()[0].root();
    let tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && crate::fixtures::is_descendant(h.window(), n.id, slot_0_root)
                && n.a11y_label.as_deref() == Some("Translate")
        })
        .expect("translate icon btn");
    h.click(
        tr_btn.x + tr_btn.width * 0.5,
        tr_btn.y + tr_btn.height * 0.5,
    );

    let (sx, sy) = slot_visual_center(&h, 0);
    h.wheel_px(sx, sy, 0.0, 180.0, Modifiers::empty());
    h.pump_until_idle(180);
    let scroll_before = widget_ref(&h).view().scroll_y();
    assert!(scroll_before > 100.0);

    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .translations()
            .peek_current(120)
            .is_some_and(|e| {
                matches!(
                    e.status,
                    widget_x_feed::translate::TranslationStatus::Ready { .. }
                )
            })
    });
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert!(widget_ref(&h).view().scroll_y() >= scroll_before);
}

#[test]
fn x_feed_search_and_filter_zero_toolbar_rebuild_zero_slot_pool_rebuild() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    reset_x_feed_render_counters();

    let toolbar_root = widget_ref(&h).view().toolbar().root();
    let search_node = widget_ref(&h).view().toolbar().inline_search().text_node();
    h.click_node(search_node);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_node));

    h.type_text("CPI");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_node));
    assert_eq!(widget_ref(&h).view().toolbar().root(), toolbar_root);

    let filter_btn = widget_ref(&h).view().toolbar().filter_button_node();
    h.click_node(filter_btn);
    h.pump_frames(6, 16.6);
    let pop = widget_ref(&h).view().active_popup_root().expect("pop");
    click_text_in_subtree(&mut h, pop, "Media only");
    click_text_in_subtree(&mut h, pop, "Reset filters");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(4, 16.6);

    let counters = x_feed_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(widget_ref(&h).view().toolbar().root(), toolbar_root);
}

#[test]
fn x_feed_layout_mode_switch_card_wire_zero_slot_pool_rebuild() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    let view_btn = widget_ref(&h).view().toolbar().view_button_node();
    h.click_node(view_btn);
    h.pump_frames(6, 16.6);
    let vpop = widget_ref(&h).view().active_popup_root().expect("vpop");
    click_text_in_subtree(&mut h, vpop, "Wire");
    assert_eq!(
        widget_ref(&h).config_ref().layout_mode,
        FeedLayoutMode::CompactWire
    );

    click_text_in_subtree(&mut h, vpop, "Cards");
    assert_eq!(
        widget_ref(&h).config_ref().layout_mode,
        FeedLayoutMode::Card
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(x_feed_render_counters().toolbar_rebuilds, 0);
}

#[test]
fn x_feed_author_hover_card_sweep_zero_node_churn() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let av0 = widget_ref(&h).view().slot_pool().slots()[0].avatar_wrap();
    hover_list_node_visual(&mut h, av0);
    assert!(widget_ref(&h).view().hover_card().is_visible());

    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();
    let mut max_delta = 0usize;

    for slot_idx in 1..=5_usize {
        if widget_ref(&h).view().slot_pool().bound_tweet_ids()[slot_idx].is_none() {
            continue;
        }
        let av = widget_ref(&h).view().slot_pool().slots()[slot_idx].avatar_wrap();
        hover_list_node_visual(&mut h, av);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    h.hover(4.0, 4.0);
    h.pump_until_idle(40);

    assert_eq!(max_delta, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(x_feed_render_counters().hover_card_updates >= 3);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
}

#[test]
fn x_feed_flash_reduce_motion_zero_active_animations() {
    let (mut h, hub, clock, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    h.set_reduce_motion(true);
    h.pump_until_idle(40);

    let t = clock.advance_ms(1_000);
    push_live_post(
        &hub,
        sample_post(9_901, t.as_i64(), 1, "Reduce motion flash check"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|txt| txt.contains("Reduce motion flash check"))
    });
    let now_s = h.window().clock_s();
    assert!(!widget_ref(&h).flash().has_active(now_s, false));
    assert!(!h.window().has_active_animations());
}

#[test]
fn x_feed_flash_transfer_across_prepend_zero_node_churn() {
    let (mut h, hub, clock, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    let t1 = clock.advance_ms(1_000);
    push_live_post(
        &hub,
        sample_post(9_910, t1.as_i64(), 1, "First flash post"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        find_slot_for_tweet(harness, 9_910).is_some()
    });
    let slot_9910 = find_slot_for_tweet(&h, 9_910).expect("9910 slot");
    let slot_9910_flash = widget_ref(&h).view().slot_pool().slots()[slot_9910].flash_bg();
    assert!(h.window().has_active_animations_for(slot_9910_flash));

    reset_x_feed_render_counters();
    let t2 = clock.advance_ms(200);
    push_live_post(
        &hub,
        sample_post(9_911, t2.as_i64(), 2, "Second prepend flash post"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        find_slot_for_tweet(harness, 9_911).is_some()
            && find_slot_for_tweet(harness, 9_910) == Some(slot_9910)
    });

    let slot_9911 = find_slot_for_tweet(&h, 9_911).expect("9911 slot");
    assert_ne!(slot_9911, slot_9910);
    let slot_9911_flash = widget_ref(&h).view().slot_pool().slots()[slot_9911].flash_bg();
    assert!(h.window().has_active_animations_for(slot_9910_flash));
    assert!(h.window().has_active_animations_for(slot_9911_flash));
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert!(
        x_feed_render_counters().slot_content_updates <= 2,
        "keyed prepend must rebind only the newly entering slot, got {}",
        x_feed_render_counters().slot_content_updates
    );
}

#[test]
fn x_feed_manage_dialog_filter_and_scroll_zero_input_rebuild_preserves_focus() {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let mut profiles = Vec::new();
    let mut selections = Vec::new();
    for uid in 1..=20_u64 {
        let p = sample_profile(uid, &format!("user_{uid:02}"), &format!("User {uid:02}"));
        selections.push(sample_selection(p.clone(), XSelectionStatus::Active));
        profiles.push(p);
    }
    let hub = setup_hub(
        vec![sample_post(1, now.as_i64() - 1_000, 1, "Dialog perf post")],
        profiles,
        selections,
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_until_idle(40);
    reset_x_feed_render_counters();

    let search_txt = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));

    let base_nodes = h.dom_nodes().len();
    h.type_text("user_1");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));
    assert_eq!(h.dom_nodes().len(), base_nodes);

    let clear_ed = search_txt;
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(clear_ed, "", true);
    }
    h.pump_frames(4, 16.6);

    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();
    let pr = h.rect_of(dlg_panel);
    for _ in 0..5 {
        h.wheel_px(
            pr.origin.x.value() + pr.size.width.value() * 0.5,
            pr.origin.y.value() + pr.size.height.value() * 0.65,
            0.0,
            80.0,
            Modifiers::empty(),
        );
    }
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().dialog_input_rebuilds, 0);
    assert_eq!(h.window().focused_node(), Some(search_txt));
}

#[test]
fn x_feed_resize_wide_to_narrow_no_text_overlap() {
    let (mut h, _, _, _) = build_500_harness((1280.0, 800.0), XFeedConfig::default());
    for &(w, height) in &[
        (1280.0, 800.0),
        (720.0, 720.0),
        (420.0, 680.0),
        (340.0, 680.0),
        (1080.0, 720.0),
    ] {
        h.resize(w, height);
        h.pump_until_idle(60);
        assert_no_visible_text_overlap(h.window());
    }
}

#[test]
fn x_feed_lightbox_image_switch_zero_modal_rebuild() {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let p1 = sample_profile(1, "lb_perf", "Lightbox Perf");
    let mut post = sample_post(101, now.as_i64() - 1_000, 1, "Gallery post");
    post.content.media = vec![
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/media/lb1.png"),
            width: 800,
            height: 600,
        },
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/media/lb2.png"),
            width: 1024,
            height: 768,
        },
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/media/lb3.png"),
            width: 1200,
            height: 900,
        },
    ];
    let hub = setup_hub(
        vec![post],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    {
        let png = encode_png_bytes(16, 16, [200, 100, 40, 255]);
        let mut st = hub.state.write();
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/lb1.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/lb2.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/lb3.png"),
            png,
        );
    }
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .media_cache()
                .get("https://pbs.twimg.com/media/lb1.png"),
            Some(MediaEntry::Ready { .. })
        )
    });

    let tile0 = widget_ref(&h).view().slot_pool().slots()[0].media_tile_nodes()[0];
    click_list_node_visual(&mut h, tile0);
    let panel_id = widget_ref(&h).lightbox().expect("lb open").panel();
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    let next_btn = widget_ref(&h).lightbox().expect("lb").next_button_node();
    h.click_node(next_btn);
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").index(), 1);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.key_tap(KeyCode::ArrowRight, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").index(), 2);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.key_tap(KeyCode::ArrowLeft, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").index(), 1);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").panel(), panel_id);
    assert_eq!(x_feed_render_counters().lightbox_rebuilds, 0);
}

#[test]
fn x_feed_same_author_pointer_move_dedups_hover_card_updates() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let av0 = widget_ref(&h).view().slot_pool().slots()[0].avatar_wrap();
    hover_list_node_visual(&mut h, av0);
    assert!(widget_ref(&h).view().hover_card().is_visible());

    let (x, y, w, ht) = crate::fixtures::visual_rect_in_list(&h, av0);
    reset_x_feed_render_counters();
    for step in 0..8 {
        let px_x = x + (w * 0.25) + (step as f32) * 1.0;
        let px_y = y + (ht * 0.5);
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(px_x), px(px_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = h.pump_frame(16.6);
    }
    assert_eq!(x_feed_render_counters().hover_card_updates, 0);
}

#[test]
fn x_feed_manage_dialog_open_idle_frames_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).manage_dialog().is_some());

    for idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "open dialog idle frame {idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }
}

#[test]
fn x_feed_edit_upsert_in_place_zero_node_churn_zero_duplicate_row() {
    let (mut h, hub, clock, audio) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let orig_id = widget_ref(&h).engine().visible_rows[0].tweet_id;
    let orig_ts = ts(widget_ref(&h).engine().posts_by_id[&orig_id].raw.timestamp);
    let orig_uid = widget_ref(&h).engine().posts_by_id[&orig_id].outer_user_id;
    let slot_before = find_slot_for_tweet(&h, orig_id).expect("visible slot before edit");
    let base_nodes = h.dom_nodes().len();
    let flash_before = widget_ref(&h).flash().triggers_total();
    let cues_before = audio.recorded_cues().len();
    let row_count_before = widget_ref(&h).engine().visible_rows.len();
    reset_x_feed_render_counters();

    let edited_id = 990_001_u64;
    let edited = XPost {
        content: XPostContent {
            post_id: edited_id,
            timestamp_ms: orig_ts,
            x_user_id: orig_uid,
            text_segments: vec![XTextSegment {
                text: SmolStr::new_static("Updated in-place edit text without duplicate row"),
                url: None,
            }],
            media: Vec::new(),
        },
        edit_root_id: orig_id,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: None,
    };
    clock.advance_ms(1_000);
    push_live_post(&hub, edited, Vec::new());
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .posts_by_id
            .contains_key(&edited_id)
    });

    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(widget_ref(&h).engine().visible_rows.len(), row_count_before);
    assert!(!widget_ref(&h).engine().posts_by_id.contains_key(&orig_id));
    assert_eq!(
        find_slot_for_tweet(&h, edited_id),
        Some(slot_before),
        "edited post should remain bound to the same slot"
    );
    assert_eq!(widget_ref(&h).flash().triggers_total(), flash_before);
    assert_eq!(audio.recorded_cues().len(), cues_before);
    assert_contains_text(
        h.window(),
        "Updated in-place edit text without duplicate row",
    );
}

#[test]
fn x_feed_stage_enrichment_in_place_zero_alert_zero_flash() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "stage_user", "Stage User");
    let mut s1 = sample_post(501, now.as_i64() - 1_000, 1, "Initial stage 1 text");
    s1.stage = 1;
    let hub = setup_hub(
        vec![s1],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let cfg = XFeedConfig {
        alerts: AlertConfig {
            scope: AlertScope::AllMatched,
            ..AlertConfig::default()
        },
        ..XFeedConfig::default()
    };
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&audio),
        None,
        cfg,
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    let cues_before = audio.recorded_cues().len();
    let flash_before = widget_ref(&h).flash().triggers_total();
    let unread_before = widget_ref(&h).engine().pending_unread.pending_ids.len();
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    let s2 = XPost {
        content: XPostContent {
            post_id: 501,
            timestamp_ms: ts(now.as_i64() - 1_000),
            x_user_id: 1,
            text_segments: vec![XTextSegment {
                text: SmolStr::new_static("Stage 2 enriched text with full thread context"),
                url: None,
            }],
            media: Vec::new(),
        },
        edit_root_id: 501,
        is_self_thread: true,
        is_backfill: false,
        stage: 2,
        reference: None,
    };
    push_live_post(&hub, s2, Vec::new());
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .posts_by_id
            .get(&501)
            .is_some_and(|t| t.stage == 2)
    });

    assert_eq!(audio.recorded_cues().len(), cues_before);
    assert_eq!(widget_ref(&h).flash().triggers_total(), flash_before);
    assert_eq!(
        widget_ref(&h).engine().pending_unread.pending_ids.len(),
        unread_before
    );
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_contains_text(h.window(), "Stage 2 enriched text with full thread context");
}

#[test]
fn x_feed_backfill_live_push_zero_alert_zero_flash_zero_unread_storm() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "bf_user", "Backfill User");
    let seed = sample_post(100, now.as_i64() - 60_000, 1, "Seed post");
    let hub = setup_hub(
        vec![seed],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let cfg = XFeedConfig {
        alerts: AlertConfig {
            scope: AlertScope::AllMatched,
            ..AlertConfig::default()
        },
        ..XFeedConfig::default()
    };
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&audio),
        None,
        cfg,
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    let cues_before = audio.recorded_cues().len();
    let flash_before = widget_ref(&h).flash().triggers_total();

    for idx in 1..=20_u64 {
        let mut bf = sample_post(
            10_000 + idx,
            now.as_i64() - (30_000 - idx as i64 * 100),
            1,
            &format!("Backfill post #{idx}"),
        );
        bf.is_backfill = true;
        push_live_post(&hub, bf, Vec::new());
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().posts_by_id.len() == 21
    });

    assert_eq!(audio.recorded_cues().len(), cues_before);
    assert_eq!(widget_ref(&h).flash().triggers_total(), flash_before);
    assert!(widget_ref(&h).engine().pending_unread.is_empty());
    assert!(!widget_ref(&h).view().jump_pill_visible());
}

#[test]
fn x_feed_resolve_handle_zero_rpc_on_keystroke_single_rpc_on_submit() {
    let (mut h, hub, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    {
        let mut st = hub.state.write();
        st.x_resolved_profiles.insert(
            SmolStr::new_static("macro_desk"),
            Ok(sample_profile(99, "macro_desk", "Macro Desk")),
        );
    }

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_until_idle(60);
    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();
    click_text_in_subtree(&mut h, dlg_panel, "Add new account");
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).manage_dialog().expect("dlg").page(),
        DialogPage::Add
    );

    reset_x_feed_render_counters();
    let input_node = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(input_node);
    h.pump_frames(2, 16.6);
    h.type_text("https://x.com/macro_desk");
    h.pump_frames(6, 16.6);
    assert!(
        hub.state.read().x_resolve_requests.is_empty(),
        "keystrokes must not dispatch ResolveXHandle RPCs"
    );

    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Macro Desk"))
    });
    assert_eq!(
        hub.state.read().x_resolve_requests.as_slice(),
        &[SmolStr::new_static("macro_desk")]
    );
    assert_eq!(x_feed_render_counters().dialog_input_rebuilds, 0);
}

#[test]
fn x_feed_thread_edited_paused_draw_calls_and_zero_churn() {
    let now = default_now_ms();
    let p_active = sample_profile(1, "active_one", "Active One");
    let p_paused = sample_profile(2, "paused_two", "Paused Two");
    let mut posts = Vec::new();
    for i in 0..8_u64 {
        let mut p = sample_post(
            1_000 + i,
            now.as_i64() - (10 - i as i64) * 1_000,
            if i.is_multiple_of(2) { 1 } else { 2 },
            &format!("Thread & edited badge check #{i}"),
        );
        p.edit_root_id = 500 + i;
        p.is_self_thread = true;
        posts.push(p);
    }
    let hub = setup_hub(
        posts,
        vec![p_active.clone(), p_paused.clone()],
        vec![
            sample_selection(p_active, XSelectionStatus::Active),
            sample_selection(p_paused, XSelectionStatus::PausedByQuota),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1080.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    reset_x_feed_render_counters();
    let mut live_edit = sample_post(1_999, now.as_i64(), 1, "Thread & edited live badge check");
    live_edit.edit_root_id = 599;
    live_edit.is_self_thread = true;
    push_live_post(&hub, live_edit, Vec::new());
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .posts_by_id
            .contains_key(&1_999)
    });
    h.pump_until_idle(180);

    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 96,
        "thread/edited/paused draw_calls={draw_calls} limit=96"
    );
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_contains_text(h.window(), "Thread");
    assert_contains_text(h.window(), "Edited");
    assert_contains_text(h.window(), "1/10");
}

#[test]
fn x_feed_entitlement_quota_change_reconciles_selections_zero_stream_rebuild() {
    let (mut h, hub, _, _) = build_500_harness((1080.0, 720.0), XFeedConfig::default());
    let fetches_before = hub.state.read().x_selections_fetches;
    let base_nodes = h.dom_nodes().len();
    reset_x_feed_render_counters();

    hub.set_entitlements(Some(entitled_session(25)));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .entitlements()
            .is_some_and(|e| e.quota == 25)
            && hub.state.read().x_selections_fetches > fetches_before
    });

    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_contains_text(h.window(), "12/25");
}
