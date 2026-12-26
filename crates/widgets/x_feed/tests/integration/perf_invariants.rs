use std::{sync::Arc, time::Duration};

use kytrix_model::{
    domains::{XPostsBatch, XUserProfile},
    memory::InMemoryKytrixHub,
};
use ui::{
    event::{InputKind, KeyCode, Modifiers, ScrollDelta, ScrollPhase},
    math::{LogicalPoint, px},
};
use widget::headless::harness::WidgetHarness;
use widget_x_feed::{
    clock::{ManualXFeedClock, XFeedClock},
    config::XFeedConfig,
    engine::MAX_SESSION_POSTS,
    ui_types::{InspectorPresentation, ToolbarPopoverKind},
    view::{MAX_SLOT_POOL, reset_x_feed_render_counters, x_feed_render_counters},
};

use crate::fixtures::{
    HarnessOptions, XPostBuilder, assert_no_feed_content_under_sticky_header,
    assert_no_painted_text_overflow_or_overlap, click_node_visual, click_slot_body,
    close_toolbar_popover, default_now_ms, find_slot_for_post_id, first_visible_post_slot,
    make_1k_posts, make_test_audio_hub, make_x_feed_harness, open_toolbar_popover, push_live_post,
    right_click_slot, seed_posts_chunked, setup_kytrix_hub, setup_market_hub,
    slot_body_click_point, slot_visual_rect, wait_for_posts, wait_for_sparklines,
    wait_for_x_subscription, wheel_feed_down, widget_ref,
};

fn build_1k_harness_with_config(
    size: (f32, f32),
    config: XFeedConfig,
) -> (
    WidgetHarness,
    Arc<InMemoryKytrixHub>,
    Arc<ManualXFeedClock>,
    Vec<XUserProfile>,
) {
    reset_x_feed_render_counters();
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let (posts, profiles, selections) = make_1k_posts(now);

    let initial_batch = posts[..100].to_vec();
    let remainder = posts[100..].to_vec();
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(selections);
        st.x_posts = Ok(XPostsBatch {
            posts: initial_batch,
            profiles: profiles.clone(),
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        market_hub,
        Arc::clone(&clock),
        audio,
        HarnessOptions {
            config,
            size,
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 100);
    seed_posts_chunked(&mut h, &hub, &remainder, &profiles);
    assert_eq!(widget_ref(&h).engine().posts.len(), MAX_SESSION_POSTS);
    wait_for_sparklines(&mut h);
    h.pump_until_idle(80);
    (h, hub, clock, profiles)
}

fn build_1k_harness(
    size: (f32, f32),
) -> (
    WidgetHarness,
    Arc<InMemoryKytrixHub>,
    Arc<ManualXFeedClock>,
    Vec<XUserProfile>,
) {
    build_1k_harness_with_config(size, XFeedConfig::default())
}

#[test]
fn idle_10_frames_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
}

#[test]
fn wide_and_narrow_draw_calls_within_budget() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    h.pump_until_idle(60);
    let wide_dc = h.window().last_render_stats().draw_calls;
    assert!(
        wide_dc > 0 && wide_dc <= 36,
        "wide draw_calls={wide_dc} limit=36"
    );

    h.resize(340.0, 700.0);
    h.pump_until_idle(60);
    let narrow_dc = h.window().last_render_stats().draw_calls;
    assert!(
        narrow_dc > 0 && narrow_dc <= 32,
        "narrow draw_calls={narrow_dc} limit=32"
    );
}

#[test]
fn sub_row_scroll_100pct_motion_only_with_sparklines() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    h.pump_until_idle(60);

    let vp = widget_ref(&h).view().expect("view").rows_viewport();
    let r = h.rect_of(vp);
    let pos = LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    );
    h.wheel_px(pos.x.value(), pos.y.value(), 0.0, 24.0, Modifiers::empty());
    h.pump_until_idle(60);
    reset_x_feed_render_counters();

    let before_y = widget_ref(&h).scroll_y();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(8.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    let after_y = widget_ref(&h).scroll_y();
    let counters = x_feed_render_counters();
    assert!((after_y - before_y - 8.0).abs() < 0.5);
    assert!(!out.did_layout, "sub-row scroll triggered layout");
    assert!(!out.did_paint, "sub-row scroll triggered paint");
    assert_eq!(counters.slot_content_updates, 0);
    assert_eq!(counters.sparkline_rebuilds, 0);
    assert!(counters.motion_only_frames >= 1);
    assert_no_feed_content_under_sticky_header(&h);
}

#[test]
fn full_1k_sweep_zero_node_churn_and_zero_overlap() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    let pool_len = widget_ref(&h).view().expect("view").row_slot_count();
    assert!(pool_len > 0 && pool_len <= MAX_SLOT_POOL);

    let mut max_delta = 0usize;
    for step in 0..24 {
        let dy = if step < 12 { 340.0 } else { -340.0 };
        wheel_feed_down(&mut h, 1, dy);
        h.pump_until_idle(60);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_eq!(
            widget_ref(&h).view().expect("view").row_slot_count(),
            pool_len
        );
        assert_no_painted_text_overflow_or_overlap(&h);
        assert_no_feed_content_under_sticky_header(&h);
    }
    assert_eq!(max_delta, 0);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
}

#[test]
fn sticky_day_header_push_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    let second_header_y = {
        let eng = widget_ref(&h).engine();
        assert!(eng.day_headers.len() >= 2);
        let row_idx = eng.day_headers[1].0;
        eng.row_offsets[row_idx]
    };
    let enter_push_y = (second_header_y - 16.0).max(0.0);
    let vp = widget_ref(&h).view().expect("view").rows_viewport();
    let r = h.rect_of(vp);
    let pos = LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    );
    h.wheel_px(
        pos.x.value(),
        pos.y.value(),
        0.0,
        enter_push_y,
        Modifiers::empty(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        let m = widget_ref(harness).market();
        m.inflight_candle_count() == 0 && m.pending_candle_count() == 0
    });
    std::thread::sleep(Duration::from_millis(60));
    h.pump_until_idle(80);

    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(4.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    assert!(!out.did_layout, "sticky push triggered layout");
    assert!(!out.did_paint, "sticky push triggered paint");
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert_eq!(x_feed_render_counters().sticky_header_rebuilds, 0);
    let sticky_state = widget_ref(&h)
        .engine()
        .sticky_day_header(widget_ref(&h).scroll_y())
        .expect("sticky state");
    assert!(sticky_state.push_y < 0.0);
    assert_no_feed_content_under_sticky_header(&h);
}

#[test]
fn highlight_keywords_scroll_zero_node_churn_and_budget() {
    let mut cfg = XFeedConfig::default();
    for kw in [
        "breaking",
        "etf",
        "liquidity",
        "orderbooks",
        "nvda",
        "tao",
        "volume",
        "macro",
    ] {
        assert!(cfg.filter.add_highlight_keyword(kw));
    }

    let (mut h, _, _, _) = build_1k_harness_with_config((960.0, 700.0), cfg);
    h.pump_until_idle(60);

    let wide_dc = h.window().last_render_stats().draw_calls;
    assert!(
        wide_dc > 0 && wide_dc <= 36,
        "highlight keywords wide draw_calls={wide_dc} limit=36"
    );

    let has_rendered_badges = {
        let view = widget_ref(&h).view().expect("view");
        (0..view.row_slot_count()).any(|idx| !view.row_slot_keyword_badge_nodes(idx).is_empty())
    };
    assert!(
        has_rendered_badges,
        "1k highlight feed must render left-gutter keyword badges"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    assert_no_feed_content_under_sticky_header(&h);

    let vp = widget_ref(&h).view().expect("view").rows_viewport();
    let r = h.rect_of(vp);
    let pos = LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    );
    h.wheel_px(pos.x.value(), pos.y.value(), 0.0, 24.0, Modifiers::empty());
    h.pump_until_idle(60);
    reset_x_feed_render_counters();

    let before_y = widget_ref(&h).scroll_y();
    h.headless.inject_input(
        h.win,
        InputKind::Scroll {
            position: pos,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(8.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let out = h.pump_frame(16.6);
    let after_y = widget_ref(&h).scroll_y();
    let counters = x_feed_render_counters();
    assert!((after_y - before_y - 8.0).abs() < 0.5);
    assert!(
        !out.did_layout && !out.did_paint,
        "highlight sub-row scroll triggered layout={} paint={}",
        out.did_layout,
        out.did_paint
    );
    assert_eq!(counters.slot_content_updates, 0);
    assert_eq!(counters.sparkline_rebuilds, 0);
    assert!(counters.motion_only_frames >= 1);
    assert_no_feed_content_under_sticky_header(&h);

    let base_nodes = h.dom_nodes().len();
    let pool_len = widget_ref(&h).view().expect("view").row_slot_count();
    assert!(pool_len > 0 && pool_len <= MAX_SLOT_POOL);
    reset_x_feed_render_counters();

    let mut max_delta = 0usize;
    for step in 0..16 {
        let dy = if step < 8 { 340.0 } else { -340.0 };
        wheel_feed_down(&mut h, 1, dy);
        h.pump_until_idle(60);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
        assert_eq!(
            widget_ref(&h).view().expect("view").row_slot_count(),
            pool_len
        );
        assert_no_painted_text_overflow_or_overlap(&h);
        assert_no_feed_content_under_sticky_header(&h);
    }
    assert_eq!(max_delta, 0);
    assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
}

#[test]
fn row_hover_sweep_zero_layout_zero_paint() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    h.pump_until_idle(60);

    let view = widget_ref(&h).view().expect("view");
    let vp = h.rect_of(view.rows_viewport());
    let vp_top = vp.origin.y.value();
    let vp_bottom = vp_top + vp.size.height.value();

    let mut targets = Vec::new();
    for idx in 0..view.row_slot_count() {
        if view.row_slot_post_id(idx).is_none() {
            continue;
        }
        let (_, y, _, ht) = slot_visual_rect(&h, idx);
        let (tx, ty) = slot_body_click_point(&h, idx);
        if y > vp_top + 28.0 && (y + ht) < vp_bottom - 4.0 {
            targets.push((tx, ty));
        }
    }
    assert!(targets.len() >= 3);

    reset_x_feed_render_counters();
    let base_nodes = h.dom_nodes().len();
    for &(tx, ty) in &targets {
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(tx), px(ty)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        assert!(!out.did_layout, "row hover triggered layout");
        assert!(!out.did_paint, "row hover triggered paint");
        assert_eq!(h.dom_nodes().len(), base_nodes);
    }
    let counters = x_feed_render_counters();
    assert_eq!(counters.toolbar_rebuilds, 0);
    assert_eq!(counters.slot_pool_rebuilds, 0);
    assert_eq!(counters.slot_layout_mutations, 0);
}

#[test]
fn live_prepend_anchor_lock_zero_jump() {
    let (mut h, hub, clock, profiles) = build_1k_harness((960.0, 700.0));
    wheel_feed_down(&mut h, 4, 150.0);
    h.pump_until_idle(60);

    let scroll_before = widget_ref(&h).scroll_y();
    assert!(scroll_before > 100.0);
    let anchor_slot = first_visible_post_slot(&h);
    let anchor_post_id = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_post_id(anchor_slot)
        .expect("anchor post id");
    let (_, anchor_y_before, _, _) = slot_visual_rect(&h, anchor_slot);
    let base_nodes = h.dom_nodes().len();

    let next_ts = clock.now_ms().as_i64() + 5_000;
    push_live_post(
        &hub,
        XPostBuilder::new(
            99_001,
            profiles[0].x_user_id,
            next_ts,
            "Live prepend $BTC flash above reading anchor",
        )
        .build(),
        vec![profiles[0].clone()],
    );
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().unseen_above_count == 1
    });
    h.pump_until_idle(140);

    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(widget_ref(&h).scroll_y() > scroll_before);
    let after_slot = find_slot_for_post_id(&h, anchor_post_id).expect("anchor still visible");
    let (_, anchor_y_after, _, _) = slot_visual_rect(&h, after_slot);
    assert!(
        (anchor_y_after - anchor_y_before).abs() < 0.05,
        "anchor jumped from {anchor_y_before} to {anchor_y_after}"
    );

    let jump_pill = widget_ref(&h).view().expect("view").jump_pill_node();
    h.click_node(jump_pill);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).scroll_y() <= 0.5);
    assert_eq!(widget_ref(&h).engine().unseen_above_count, 0);
}

#[test]
fn overlay_open_close_zero_dom_leak() {
    let (mut h, _, _, _) = build_1k_harness((960.0, 700.0));
    h.pump_until_idle(60);
    let base_nodes = h.dom_nodes().len();
    assert_eq!(h.window().open_overlay_count(), 0);

    for kind in [
        ToolbarPopoverKind::Filter,
        ToolbarPopoverKind::Market,
        ToolbarPopoverKind::Alerts,
        ToolbarPopoverKind::Ai,
    ] {
        let pop = open_toolbar_popover(&mut h, kind);
        assert!(h.window().is_alive(pop));
        close_toolbar_popover(&mut h);
        assert_eq!(h.window().open_overlay_count(), 0);
        assert_eq!(
            h.dom_nodes().len(),
            base_nodes,
            "toolbar popover {kind:?} leaked nodes"
        );
    }

    let acc_btn = widget_ref(&h).toolbar().expect("tb").accounts_btn_node();
    h.click_node(acc_btn);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).accounts_modal_panel().is_some());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(
        h.dom_nodes().len(),
        base_nodes,
        "accounts modal leaked nodes"
    );

    let slot = first_visible_post_slot(&h);
    click_slot_body(&mut h, slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert_eq!(
        h.dom_nodes().len(),
        base_nodes,
        "docked inspector leaked nodes"
    );

    let thumb_slot = (0..widget_ref(&h).view().expect("v").row_slot_count())
        .find(|&idx| {
            widget_ref(&h)
                .view()
                .expect("v")
                .row_slot_thumbnail_node(idx)
                .is_some_and(|n| h.rect_of(n).size.height.value() > 50.0)
        })
        .expect("visible thumbnail slot");
    let thumb_node = widget_ref(&h)
        .view()
        .expect("v")
        .row_slot_thumbnail_node(thumb_slot)
        .expect("thumb");
    click_node_visual(&mut h, thumb_node);
    assert!(widget_ref(&h).lightbox_panel().is_some());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(h.dom_nodes().len(), base_nodes, "lightbox leaked nodes");

    let ctx_slot = first_visible_post_slot(&h);
    right_click_slot(&mut h, ctx_slot);
    assert!(
        widget_ref(&h)
            .view()
            .expect("v")
            .active_context_menu_node()
            .is_some()
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(h.dom_nodes().len(), base_nodes, "context menu leaked nodes");

    h.resize(520.0, 700.0);
    h.pump_until_idle(60);
    let narrow_base = h.dom_nodes().len();
    let narrow_slot = first_visible_post_slot(&h);
    click_slot_body(&mut h, narrow_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert_eq!(
        h.dom_nodes().len(),
        narrow_base,
        "modal inspector leaked nodes"
    );
}

#[test]
fn reduce_motion_disables_flash_animation() {
    let (mut h, hub, clock, profiles) = build_1k_harness((960.0, 700.0));
    let base_nodes = h.dom_nodes().len();

    let t1 = clock.now_ms().as_i64() + 1_000;
    push_live_post(
        &hub,
        XPostBuilder::new(98_001, profiles[0].x_user_id, t1, "Live flash test $BTC").build(),
        vec![profiles[0].clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(98_001).is_some()
    });
    assert_eq!(h.dom_nodes().len(), base_nodes);
    let now_s = h.window().clock_s();
    assert!(widget_ref(&h).flash_tracker().has_active(now_s, false));

    for tick in 0..8 {
        let out = h.pump_frame(16.6);
        assert!(
            !out.did_layout && !out.did_paint,
            "flash decay tick {tick} triggered layout={} paint={}",
            out.did_layout,
            out.did_paint
        );
    }

    h.pump_until_idle(140);
    assert_eq!(h.dom_nodes().len(), base_nodes);

    h.set_reduce_motion(true);
    h.pump_until_idle(20);
    let t2 = clock.now_ms().as_i64() + 2_000;
    push_live_post(
        &hub,
        XPostBuilder::new(
            98_002,
            profiles[0].x_user_id,
            t2,
            "Reduce motion live flash test $ETH",
        )
        .build(),
        vec![profiles[0].clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(98_002).is_some()
    });
    let rm_s = h.window().clock_s();
    assert!(!widget_ref(&h).flash_tracker().has_active(rm_s, true));
    assert!(!h.window().has_active_animations());
}
