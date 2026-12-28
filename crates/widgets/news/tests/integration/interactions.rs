use std::{sync::Arc, time::Duration};

use data_core::translation::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::domains::NewsKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::LocalLayer,
    color::Color,
    controls::feedback::ToastTone,
    event::{InputKind, KeyCode, Modifiers},
    kit::icon::IconName,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::Cursor,
    theme::{Theme, blend_over},
};
use widget::{
    contract::Widget,
    descriptor::InstrumentRole,
    headless::{
        assertions::{assert_contains_text, assert_not_contains_text},
        harness::WidgetHarness,
    },
    persistence::{
        VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
    },
};
use widget_news::{
    clock::{MILLIS_PER_DAY, ManualNewsClock},
    config::{CategoryMask, NewsAlertConfig, NewsConfig, NewsViewMode, NewsWarm, WARM_MAX_ITEMS},
    engine::{DisplayRow, MAX_SESSION_ITEMS, NewsEngine, quantize_width_px},
    inspector::{InspectorPresentation, compute_dock_width, format_copy_payload},
    sound::{CUE_NEWS_ALERT, STANDARD_COOLDOWN_MS},
    text::{DAY_HEADER_HEIGHT_PX, estimate_row_shape_with_metrics},
    toolbar::ToolbarPopoverKind,
    translation::TranslationEntryState,
    widget::NewsWidget,
};

use crate::fixtures::{
    MockLocalTranslationService, NewsItemBuilder, assert_no_painted_text_overflow_or_overlap,
    click_slot_visual, click_switch_in_popover, click_text_in_subtree, close_toolbar_popover,
    default_now_ms, entitled_session, find_scroll_viewport, find_slot_for_wire,
    first_visible_item_slot, is_descendant, make_1k_news, make_news_harness, make_test_audio_hub,
    node_by_a11y_label, node_visual_center, open_toolbar_popover, push_news_item,
    push_news_snapshot, right_click_slot, select_view_mode, setup_hub, slot_visual_center,
    slot_visual_rect, wait_for_items, wait_for_subscription, wheel_feed_down, widget_ref,
};

#[test]
fn account_waiting_entitlement_denial_and_retry_flow() {
    let now = default_now_ms();
    let hub = setup_hub();
    hub.set_entitlements(Some(entitled_session(false)));
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        None,
    );
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "register or log in");
    assert!(widget_ref(&h).engine().items.is_empty());

    h.set_account(Some("acct_1"));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan"))
    });
    assert_contains_text(h.window(), "View plans");

    h.click_text("View plans");
    h.pump_until_idle(20);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://account.kytrix.xyz")]
    );

    hub.set_entitlements(Some(entitled_session(true)));
    wait_for_subscription(&mut h, &hub, 1);

    push_news_snapshot(
        &hub,
        vec![NewsItemBuilder::new("n1", now.as_i64() - 10_000, "Initial market dispatch").build()],
    );
    wait_for_items(&mut h, 1);
    assert_contains_text(h.window(), "Initial market dispatch");
    assert_no_painted_text_overflow_or_overlap(&h);

    hub.state.write().news_producers.clear();
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    h.click_text("Retry");
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![NewsItemBuilder::new("n2", now.as_i64() - 5_000, "Reconnected dispatch").build()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Reconnected dispatch"))
    });
    h.pump_until_idle(40);
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn snapshot_live_1k_cap_day_grouping_warm_roundtrip_and_account_purge() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        NewsConfig::default(),
        (980.0, 680.0),
        Some("acct_a"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let items_1k = make_1k_news(now);
    push_news_snapshot(&hub, items_1k);
    wait_for_items(&mut h, MAX_SESSION_ITEMS);

    assert_eq!(widget_ref(&h).engine().items.len(), MAX_SESSION_ITEMS);
    assert_eq!(widget_ref(&h).engine().items[0].wire_id, "nw_0000");
    assert_eq!(widget_ref(&h).engine().items[999].wire_id, "nw_0999");
    assert!(
        widget_ref(&h)
            .engine()
            .rows
            .iter()
            .filter(|r| matches!(r, DisplayRow::DayHeader { .. }))
            .count()
            >= 2
    );
    assert_contains_text(h.window(), "Today");
    assert_no_painted_text_overflow_or_overlap(&h);

    for extra in 0..5i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("live_{extra}"),
                now.as_i64() + (extra + 1) * 1_000,
                &format!("Live extra headline {extra}"),
            )
            .build(),
        );
    }
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id("live_4").is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(widget_ref(&h).engine().items.len(), MAX_SESSION_ITEMS);
    assert_eq!(widget_ref(&h).engine().items[0].wire_id, "live_4");

    let top_slot = find_slot_for_wire(&h, "live_4").expect("top slot");
    click_slot_visual(&mut h, top_slot);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("live_4"));
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());
    assert_no_painted_text_overflow_or_overlap(&h);

    let initial_ws = h.manager.entries()[0].id.clone();
    let other_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("add workspace")
    };
    h.pump_until_idle(40);
    assert_ne!(other_ws, initial_ws);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&initial_ws, window, reactive, &h.registry, &h.host)
        );
    }
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    wait_for_items(&mut h, WARM_MAX_ITEMS);
    assert_eq!(widget_ref(&h).engine().items.len(), WARM_MAX_ITEMS);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("live_4"));
    assert_no_painted_text_overflow_or_overlap(&h);

    h.set_account(Some("acct_b"));
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().items.is_empty()
    });
    for _ in 0..5 {
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).engine().items.is_empty());
    assert_eq!(widget_ref(&h).selected_wire_id(), None);
    assert_eq!(widget_ref(&h).scroll_y(), 0.0);
    assert_not_contains_text(h.window(), "Live extra headline 4");
}

#[test]
fn scroll_anchor_lock_and_jump_pill() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut items = Vec::with_capacity(60);
    for i in 0..60i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("item_{i:02}"),
                now.as_i64() - (i + 1) * 30_000,
                &format!("Scrolling dispatch item {i:02} with steady financial commentary"),
            )
            .build(),
        );
    }

    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        NewsConfig::default(),
        (920.0, 560.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 60);

    wheel_feed_down(&mut h, 5, 120.0);
    h.pump_until_idle(60);
    let scroll_before = widget_ref(&h).scroll_y();
    assert!(scroll_before > 100.0);

    let anchor_slot = first_visible_item_slot(&h);
    let anchor_wire = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_wire_id(anchor_slot)
        .expect("anchor wire");
    let (_, anchor_y_before, _, _) = slot_visual_rect(&h, anchor_slot);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(STANDARD_COOLDOWN_MS + 500);
    for k in 0..3i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("new_above_{k}"),
                now.as_i64() + (k + 1) * 1_000,
                &format!("Fresh live bulletin {k}"),
            )
            .build(),
        );
    }
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().unseen_above_count == 3
    });
    h.pump_until_idle(140);

    assert!(widget_ref(&h).scroll_y() > scroll_before);
    let anchor_slot_after = find_slot_for_wire(&h, anchor_wire.as_str()).expect("anchor visible");
    let (_, anchor_y_after, _, _) = slot_visual_rect(&h, anchor_slot_after);
    assert!(
        (anchor_y_after - anchor_y_before).abs() < 1.0,
        "reading row jumped from {anchor_y_before} to {anchor_y_after}"
    );
    assert_contains_text(h.window(), "3 new");
    assert_eq!(audio.count_cue(CUE_NEWS_ALERT.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Info);
    assert!(h.spy.toasts()[0].detail.is_some());

    let jump_pill = widget_ref(&h).view().expect("view").jump_pill_node();
    h.click_node(jump_pill);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_y(), 0.0);
    assert_eq!(widget_ref(&h).engine().unseen_above_count, 0);
    assert_contains_text(h.window(), "Fresh live bulletin 2");
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn silent_cross_channel_dedup_clustering_without_cluster_ui() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (980.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let first = NewsItemBuilder::new(
        "tg_dup_1",
        now.as_i64() - 10_000,
        "Federal Reserve maintains benchmark policy rate at 5.25 percent today",
    )
    .channel(Some("AlphaWire"))
    .build();
    let second = NewsItemBuilder::new(
        "tg_dup_2",
        now.as_i64() - 7_500,
        "*Federal Reserve maintains benchmark policy rate at 5.25 percent today",
    )
    .channel(Some("MacroDesk"))
    .build();

    push_news_snapshot(&hub, vec![first, second]);
    wait_for_items(&mut h, 2);

    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    assert_eq!(widget_ref(&h).engine().cluster_len_for("tg_dup_1"), 2);
    assert_eq!(
        widget_ref(&h).engine().cluster_head_for("tg_dup_2"),
        Some("tg_dup_1")
    );
    assert_not_contains_text(h.window(), "+1");

    let slot = find_slot_for_wire(&h, "tg_dup_1").expect("clustered head slot");
    click_slot_visual(&mut h, slot);
    assert!(widget_ref(&h).inspector_open());
    assert_not_contains_text(h.window(), "First reported");
    assert_not_contains_text(h.window(), "+2.5s");
    assert_not_contains_text(h.window(), "AlphaWire");
    assert_not_contains_text(h.window(), "MacroDesk");
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn local_ai_translation_ui_locale_skip_bilingual_cancel_and_passive_no_model() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelUnset,
    ));

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(Arc::clone(&translator)),
        NewsConfig::default(),
        (1040.0, 720.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new(
                "en_1",
                now.as_i64() - 5_000,
                "Federal Reserve holds interest rates unchanged",
            )
            .build(),
            NewsItemBuilder::new(
                "zh_1",
                now.as_i64() - 10_000,
                "美联储维持基准利率不变，市场保持观望",
            )
            .build(),
        ],
    );
    wait_for_items(&mut h, 2);

    assert_not_contains_text(h.window(), "Local AI model not loaded");
    assert_eq!(translator.calls(), 0);

    let en_slot = find_slot_for_wire(&h, "en_1").expect("en_1 slot");
    click_slot_visual(&mut h, en_slot);
    assert!(widget_ref(&h).inspector_open());

    let insp_tr_btn = node_by_a11y_label(&h, "Translate");
    h.click_node(insp_tr_btn);
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Local AI model not loaded");
    assert_contains_text(h.window(), "Settings → AI → Translation");
    assert_no_painted_text_overflow_or_overlap(&h);

    translator.set_status(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Ready
    });
    translator.set_fail(Some("mock translation failure"));
    h.click_node(insp_tr_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .state_for("en_1", Locale::En),
            TranslationEntryState::Failed(_)
        )
    });
    translator.set_fail(None);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    translator.reset_calls();

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    click_switch_in_popover(&mut h, pop, "AI 翻译");
    close_toolbar_popover(&mut h);

    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .state_for("en_1", Locale::ZhCn),
            TranslationEntryState::Ready(_)
        )
    });
    h.pump_until_idle(20);

    assert!(matches!(
        widget_ref(&h)
            .translations()
            .state_for("zh_1", Locale::ZhCn),
        TranslationEntryState::Idle
    ));
    let translated_payload = translator.last_items();
    assert!(translated_payload.iter().any(|(k, _)| k == "en_1:c"));
    assert!(!translated_payload.iter().any(|(k, _)| k == "zh_1:c"));
    assert_contains_text(
        h.window(),
        "[TR:zh] Federal Reserve holds interest rates unchanged",
    );
    assert_contains_text(h.window(), "译文");
    assert_contains_text(h.window(), "原文");
    assert_no_painted_text_overflow_or_overlap(&h);

    let tr_badge = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("译"))
        .expect("译 badge")
        .id;
    let tr_btn = h.window().parent(tr_badge).expect("tr toggle btn");
    let (bx, by) = node_visual_center(&h, tr_btn);
    h.click(bx, by);
    h.pump_until_idle(40);
    assert!(widget_ref(&h).translations().is_showing_original("en_1"));
    let (bx2, by2) = node_visual_center(&h, tr_btn);
    h.click(bx2, by2);
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).translations().is_showing_original("en_1"));

    translator.set_delay(Some(Duration::from_millis(250)));
    push_news_item(
        &hub,
        NewsItemBuilder::new(
            "en_cancel",
            now.as_i64() + 1_000,
            "European Central Bank signals pause in tightening",
        )
        .build(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .get_by_id("en_cancel")
            .is_some()
    });
    h.set_language(Locale::En);
    std::thread::sleep(Duration::from_millis(300));
    h.pump_until_idle(140);
    assert!(matches!(
        widget_ref(&h)
            .translations()
            .state_for("en_cancel", Locale::ZhCn),
        TranslationEntryState::Idle
    ));
}

#[test]
fn explicit_non_goals_enforced() {
    assert_eq!(NewsWidget::DESCRIPTOR.instrument_role, InstrumentRole::None);
    assert_eq!(NewsWidget::DESCRIPTOR.icon, IconName::Bell);
    assert_eq!(
        NewsWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.news")
    );
    assert_eq!(
        NewsConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(3)
    );

    let legacy_v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: r#"{"view_mode":"headlines"}"#.to_owned(),
    };
    assert!(legacy_v1.decode::<NewsConfig>().is_none());
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(legacy_v1)),
        NewsConfig::default()
    );

    let legacy_v2 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::new(2),
        payload: r#"{"view_mode":"headlines","sources":1}"#.to_owned(),
    };
    assert!(legacy_v2.decode::<NewsConfig>().is_none());
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(legacy_v2)),
        NewsConfig::default()
    );

    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("ng1", now.as_i64() - 5_000, "Non-goal test dispatch")
                .url(Some("https://example.com/ng1"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    let encoded = VersionedWidgetConfig::encode(&widget_ref(&h).config()).expect("encode");
    for forbidden in [
        "sources",
        "selected_channels",
        "blocked_channels",
        "watch_keywords",
        "excluded_keywords",
        "only_bookmarked",
        "only_priority",
        "dedup_enabled",
        "splitter_ratio",
        "scope",
        "breaking_enabled",
        "bookmarked_ids",
        "paused",
        "search_query",
        "scroll_y",
        "selected_wire_id",
        "read_ids",
        "unread",
    ] {
        assert!(
            !encoded.payload.contains(forbidden),
            "config JSON leaked legacy/non-goal key {forbidden:?}: {}",
            encoded.payload
        );
    }

    let root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(root, false);
    }
    h.spy.clear_clipboard();
    h.spy.clear_open_urls();
    for key in [
        KeyCode::Space,
        KeyCode::KeyB,
        KeyCode::KeyT,
        KeyCode::KeyC,
        KeyCode::KeyO,
    ] {
        h.key_tap(key, Modifiers::empty());
    }
    h.pump_until_idle(20);
    assert!(!widget_ref(&h).inspector_open());
    assert!(h.spy.clipboard().is_empty());
    assert!(h.spy.open_urls().is_empty());
}

#[test]
fn gate2_regressions_long_body_clamp_warm_and_account_bleed() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        NewsConfig::default(),
        (920.0, 680.0),
        Some("acct_a"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let ws_main = h.manager.entries()[0].id.clone();
    let ws_empty = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Blank", window, reactive, &h.registry, &h.host)
            .expect("add blank ws")
    };
    h.pump_until_idle(40);
    h.pump_until(Duration::from_secs(3), |_| {
        hub.state
            .read()
            .news_producers
            .iter()
            .all(|p| p.is_closed())
    });
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_main, window, reactive, &h.registry, &h.host)
        );
    }
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    wait_for_subscription(&mut h, &hub, 1);
    assert!(widget_ref(&h).engine().items.is_empty());

    let long_body = "Central bank policy divergence deepens across G10 sovereign yield curves as quantitative tightening liquidity absorption meets fiscal issuance expansion. ".repeat(4)
        + "Long tail end token";
    let mut snapshot = make_1k_news(now);
    snapshot[0] = NewsItemBuilder::new("long_0", now.as_i64() - 1_000, &long_body)
        .channel(Some("MacroDesk"))
        .build();
    snapshot[1] = NewsItemBuilder::new(
        "brk_1",
        now.as_i64() - 2_000,
        "[BREAKING] Central bank surprises with emergency facility",
    )
    .kind(NewsKind::Crypto)
    .channel(Some("AlphaWire"))
    .build();
    snapshot[999] = NewsItemBuilder::new(
        "needle_tail",
        now.as_i64() - 90_000_000,
        "Unique deep tail anchor needle_xyz_999 dispatch",
    )
    .channel(Some("TailWire"))
    .build();
    push_news_snapshot(&hub, snapshot);
    wait_for_items(&mut h, MAX_SESSION_ITEMS);

    assert_contains_text(h.window(), "Central bank policy divergence");
    assert_no_painted_text_overflow_or_overlap(&h);

    h.resize(320.0, 680.0);
    h.pump_until_idle(40);
    assert_no_painted_text_overflow_or_overlap(&h);

    h.resize(920.0, 680.0);
    h.pump_until_idle(40);

    let brk_slot = find_slot_for_wire(&h, "brk_1").expect("brk_1 slot");
    click_slot_visual(&mut h, brk_slot);
    assert!(widget_ref(&h).inspector_open());
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_empty, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(40);
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_main, window, reactive, &h.registry, &h.host)
        );
    }
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().items.len() >= WARM_MAX_ITEMS
    });
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("brk_1"));
    assert!(widget_ref(&h).inspector_open());
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "Crypto");
    assert_eq!(
        widget_ref(&h).config_ref().categories,
        CategoryMask::ALL.without(NewsKind::Crypto)
    );
    assert_not_contains_text(h.window(), "emergency facility");
    click_switch_in_popover(&mut h, pop, "Crypto");
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert_contains_text(h.window(), "emergency facility");
    close_toolbar_popover(&mut h);

    let mut deep_snap = make_1k_news(now);
    deep_snap[999] = NewsItemBuilder::new(
        "needle_tail",
        now.as_i64() - 90_000_000,
        "Unique deep tail anchor needle_xyz_999 dispatch",
    )
    .build();
    push_news_snapshot(&hub, deep_snap);
    wait_for_items(&mut h, MAX_SESSION_ITEMS);
    wheel_feed_down(&mut h, 14, 240.0);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).scroll_y() > 500.0);

    let search_node = widget_ref(&h).view().expect("view").search_input_node();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "needle_xyz_999", true);
    }
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_y(), 0.0);
    assert!(!h.visible_texts().is_empty());
    assert_contains_text(h.window(), "needle_xyz_999");

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "", true);
    }
    h.pump_until_idle(40);
    wheel_feed_down(&mut h, 14, 240.0);
    h.pump_until_idle(60);

    select_view_mode(&mut h, NewsViewMode::Headlines);
    assert_eq!(
        widget_ref(&h).config_ref().view_mode,
        NewsViewMode::Headlines
    );
    assert!(!h.visible_texts().is_empty());
    assert_no_painted_text_overflow_or_overlap(&h);

    push_news_item(
        &hub,
        NewsItemBuilder::new(
            "bleed_from_a",
            now.as_i64() + 50_000,
            "Account A late buffered leak item",
        )
        .build(),
    );
    h.set_account(Some("acct_b"));
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().items.is_empty()
    });
    std::thread::sleep(Duration::from_millis(60));
    for _ in 0..8 {
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).engine().get_by_id("bleed_from_a").is_none());
    assert_not_contains_text(h.window(), "Account A late buffered leak item");

    h.set_account(None);
    for _ in 0..5 {
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).engine().items.is_empty());
}

fn icon_in_subtree(h: &WidgetHarness, root: ui::tree::NodeId) -> Option<IconName> {
    h.dom_nodes().into_iter().find_map(|n| {
        (n.visible && n.kind == "Image" && is_descendant(h.window(), n.id, root))
            .then(|| {
                h.window()
                    .image_content(n.id)
                    .and_then(|ic| IconName::from_resource_id(ic.resource_id))
            })
            .flatten()
    })
}

fn assert_no_horizontal_separators(h: &WidgetHarness, root: ui::tree::NodeId) {
    let divider_col = Theme::dark().palette.divider;
    for dn in h.dom_nodes() {
        if !dn.visible || dn.kind != "Box" || !is_descendant(h.window(), dn.id, root) {
            continue;
        }
        let is_sep = dn.height <= 1.5
            && dn.width > 20.0
            && h.window()
                .visual_style(dn.id)
                .is_some_and(|v| v.background == divider_col);
        assert!(
            !is_sep,
            "unexpected Separator inside popover {root:?}: node={:?} w={:.1} h={:.1}",
            dn.id, dn.width, dn.height
        );
    }
}

#[test]
fn pane_header_empty_and_full_width_toolbar_geometry() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("hdr_1", now.as_i64() - 5_000, "Toolbar layout check")
                .title(Some("Toolbar Title"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    let view = widget_ref(&h).view().expect("view");
    let header_slot = view.header_slot_node();
    assert!(
        h.window().children(header_slot).is_empty(),
        "PaneHeader header_slot must remain empty"
    );

    assert_not_contains_text(h.window(), "Settings");
    assert_not_contains_text(h.window(), "设置");
    for dn in h.dom_nodes() {
        if dn.kind == "Image"
            && let Some(ic) = h.window().image_content(dn.id)
        {
            assert_ne!(
                IconName::from_resource_id(ic.resource_id),
                Some(IconName::Faders),
                "IconName::Faders must not exist anywhere in DOM"
            );
        }
    }

    let body_root = view.body_root();
    let toolbar_root = view.toolbar_root();
    let toolbar_row = view.toolbar_row();
    let content_row = view.content_row_node();
    assert_eq!(
        h.window().children(body_root),
        vec![toolbar_root, content_row]
    );
    assert_eq!(
        h.window().a11y_role(toolbar_row),
        Some(accesskit::Role::Toolbar)
    );

    let tb_rect = h.rect_of(toolbar_root);
    let body_rect = h.rect_of(body_root);
    let cr_rect = h.rect_of(content_row);
    assert!(
        (tb_rect.size.height.value() - 33.0).abs() <= 0.5,
        "PaneToolbar height must be 33px, got {}",
        tb_rect.size.height.value()
    );
    assert!(
        (tb_rect.size.width.value() - body_rect.size.width.value()).abs() <= 0.5,
        "PaneToolbar must span full body width"
    );
    assert!(
        tb_rect.origin.y.value() + tb_rect.size.height.value() <= cr_rect.origin.y.value() + 0.5
    );

    let seg_btn0 = view.view_mode_buttons()[0];
    let seg_root = h.window().parent(seg_btn0).expect("seg root");
    let search_root = view.search_input_root();
    let search_wrap = h.window().parent(search_root).expect("search wrap");
    let filter_btn = view.filter_trigger_node();
    let alerts_btn = view.alerts_trigger_node();
    let ai_btn = view.ai_trigger_node();
    assert_eq!(
        h.window().children(toolbar_row),
        vec![seg_root, search_wrap, filter_btn, alerts_btn, ai_btn]
    );

    let ordered = [seg_root, search_root, filter_btn, alerts_btn, ai_btn];
    let mut prev_right = f32::NEG_INFINITY;
    let first_cy = {
        let r = h.rect_of(seg_root);
        r.origin.y.value() + r.size.height.value() * 0.5
    };
    for node in ordered {
        let r = h.rect_of(node);
        assert!(
            (r.size.height.value() - 24.0).abs() <= 0.5,
            "toolbar control {:?} height must be 24px, got {}",
            node,
            r.size.height.value()
        );
        assert!(
            r.origin.x.value() >= prev_right - 0.5,
            "toolbar control {node:?} overlapped or out of order"
        );
        let cy = r.origin.y.value() + r.size.height.value() * 0.5;
        assert!(
            (cy - first_cy).abs() <= 1.0,
            "toolbar control {node:?} not vertically centered"
        );
        prev_right = r.origin.x.value() + r.size.width.value();
    }

    let wide_search_w = h.rect_of(search_root).size.width.value();
    assert!(
        wide_search_w > 260.0,
        "wide SearchInput must expand beyond 260px cap, got {wide_search_w:.1}"
    );

    let slot = find_slot_for_wire(&h, "hdr_1").expect("hdr_1 slot");
    click_slot_visual(&mut h, slot);
    let view = widget_ref(&h).view().expect("view");
    assert!(view.docked_inspector_open());
    let feed_rect = h.rect_of(view.feed_pane_node());
    let insp_rect = h.rect_of(view.inspector_slot_node());
    let tb_dock_rect = h.rect_of(view.toolbar_root());
    assert!(
        tb_dock_rect.size.width.value()
            >= feed_rect.size.width.value() + insp_rect.size.width.value() - 1.0
    );
    assert!(
        tb_dock_rect.origin.y.value() + tb_dock_rect.size.height.value()
            <= insp_rect.origin.y.value() + 0.5
    );
    assert_no_painted_text_overflow_or_overlap(&h);

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "General");
    click_switch_in_popover(&mut h, pop, "Crypto");
    click_switch_in_popover(&mut h, pop, "Political");
    close_toolbar_popover(&mut h);

    h.resize(260.0, 560.0);
    h.pump_until_idle(60);
    let view_narrow = widget_ref(&h).view().expect("view");
    let narrow_tb = h.rect_of(view_narrow.toolbar_root());
    let narrow_body = h.rect_of(view_narrow.body_root());
    assert!((narrow_tb.size.width.value() - narrow_body.size.width.value()).abs() <= 0.5);
    let narrow_search_w = h
        .rect_of(view_narrow.search_input_root())
        .size
        .width
        .value();
    assert!(
        narrow_search_w >= 90.0,
        "at 260px with inline_label='3', SearchInput width must stay >= 90px, got {narrow_search_w:.1}"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn toolbar_view_mode_segmented_control_order_icons_tooltips_and_persistence() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("vm_1", now.as_i64() - 5_000, "View mode body text")
                .title(Some("View Mode Title"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    let view = widget_ref(&h).view().expect("view");
    let btns = view.view_mode_buttons().to_vec();
    assert_eq!(btns.len(), 2);
    assert!(h.rect_of(btns[0]).origin.x.value() < h.rect_of(btns[1]).origin.x.value());
    assert_eq!(icon_in_subtree(&h, btns[0]), Some(IconName::Article));
    assert_eq!(icon_in_subtree(&h, btns[1]), Some(IconName::List));
    assert_eq!(h.window().tooltip(btns[0]), Some("Title & content"));
    assert_eq!(h.window().tooltip(btns[1]), Some("Headlines only"));

    let dn0 = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == btns[0])
        .expect("btn0");
    let dn1 = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == btns[1])
        .expect("btn1");
    assert_eq!(dn0.a11y_toggled, Some(accesskit::Toggled::True));
    assert_eq!(dn1.a11y_toggled, Some(accesskit::Toggled::False));
    assert_eq!(widget_ref(&h).config_ref().view_mode, NewsViewMode::Feed);

    select_view_mode(&mut h, NewsViewMode::Headlines);
    assert_eq!(
        widget_ref(&h).config_ref().view_mode,
        NewsViewMode::Headlines
    );
    let dn0_after = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == btns[0])
        .expect("btn0");
    let dn1_after = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == btns[1])
        .expect("btn1");
    assert_eq!(dn0_after.a11y_toggled, Some(accesskit::Toggled::False));
    assert_eq!(dn1_after.a11y_toggled, Some(accesskit::Toggled::True));

    let encoded = VersionedWidgetConfig::encode(&widget_ref(&h).config()).expect("encode v3");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(3));
    let decoded = decode_or_default::<NewsConfig>(Some(encoded));
    assert_eq!(decoded.view_mode, NewsViewMode::Headlines);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    assert_eq!(h.window().tooltip(btns[0]), Some("标题与内容"));
    assert_eq!(h.window().tooltip(btns[1]), Some("仅标题"));

    select_view_mode(&mut h, NewsViewMode::Feed);
    assert_eq!(widget_ref(&h).config_ref().view_mode, NewsViewMode::Feed);
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn filter_popover_setting_rows_inline_label_count_reset_and_neutral_button() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("fg_1", now.as_i64() - 1_000, "General dispatch")
                .kind(NewsKind::General)
                .build(),
            NewsItemBuilder::new("fc_1", now.as_i64() - 2_000, "Crypto dispatch")
                .kind(NewsKind::Crypto)
                .build(),
            NewsItemBuilder::new("fp_1", now.as_i64() - 3_000, "Political dispatch")
                .kind(NewsKind::Political)
                .build(),
        ],
    );
    wait_for_items(&mut h, 3);

    let p = Theme::dark().palette;
    let view = widget_ref(&h).view().expect("view");
    let filter_btn = view.filter_trigger_node();
    assert_eq!(icon_in_subtree(&h, filter_btn), Some(IconName::Filter));
    assert_eq!(view.filter_inline_label_text(h.window()), None);
    let init_r = h.rect_of(filter_btn);
    assert!((init_r.size.width.value() - 24.0).abs() <= 0.5);
    assert!((init_r.size.height.value() - 24.0).abs() <= 0.5);
    assert_eq!(
        h.window().state_style(filter_btn).unwrap().rest.fill,
        Some(p.control)
    );

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    assert_no_horizontal_separators(&h, pop);
    assert_eq!(
        h.window().state_style(filter_btn).unwrap().rest.fill,
        Some(p.accent_soft)
    );

    let mut prev_y = f32::NEG_INFINITY;
    for label in ["Filter", "General", "Crypto", "Political"] {
        let node = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, pop)
                    && n.text.as_deref() == Some(label)
            })
            .unwrap_or_else(|| panic!("missing filter popover label {label:?}"));
        let (_, cy) = node_visual_center(&h, node.id);
        assert!(cy > prev_y, "label {label:?} out of order");
        prev_y = cy;
    }

    let reset_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Reset")
        })
        .expect("Reset button")
        .id;
    let disabled_before = h
        .window()
        .visual_style(reset_btn)
        .is_some_and(|v| v.opacity < 0.9);
    assert!(disabled_before, "Reset must be disabled when all enabled");

    for (cat_label, expected_count) in [("General", "1"), ("Crypto", "2"), ("Political", "3")] {
        click_switch_in_popover(&mut h, pop, cat_label);
        assert_eq!(
            widget_ref(&h)
                .view()
                .expect("view")
                .filter_inline_label_text(h.window())
                .as_deref(),
            Some(expected_count)
        );
    }
    let enabled_after = h
        .window()
        .visual_style(reset_btn)
        .is_some_and(|v| v.opacity > 0.99);
    assert!(enabled_after, "Reset must be enabled when filtered");
    assert_no_painted_text_overflow_or_overlap(&h);

    close_toolbar_popover(&mut h);
    assert_eq!(
        h.window().state_style(filter_btn).unwrap().rest.fill,
        Some(p.control)
    );
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("3")
    );

    let pop2 = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_text_in_subtree(&mut h, pop2, "Reset");
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::ALL);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window()),
        None
    );
    let restored_r = h.rect_of(filter_btn);
    assert!((restored_r.size.width.value() - 24.0).abs() <= 0.5);
    assert_contains_text(h.window(), "General dispatch");
    assert_contains_text(h.window(), "Crypto dispatch");
    assert_contains_text(h.window(), "Political dispatch");
    close_toolbar_popover(&mut h);
    assert_eq!(
        h.window().state_style(filter_btn).unwrap().rest.fill,
        Some(p.control)
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(20);
    let pop_zh = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    assert_contains_text(h.window(), "筛选");
    assert_contains_text(h.window(), "重置");
    click_switch_in_popover(&mut h, pop_zh, "加密货币");
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("1")
    );
    close_toolbar_popover(&mut h);
}

#[test]
fn alerts_popover_setting_rows_bell_slash_threshold_and_neutral_button() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        Arc::clone(&audio),
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![NewsItemBuilder::new("al_1", now.as_i64() - 5_000, "Initial item").build()],
    );
    wait_for_items(&mut h, 1);

    let p = Theme::dark().palette;
    let view = widget_ref(&h).view().expect("view");
    let alerts_btn = view.alerts_trigger_node();
    assert_eq!(view.alerts_button_icon(), Some(IconName::Bell));
    assert_eq!(icon_in_subtree(&h, alerts_btn), Some(IconName::Bell));
    assert_eq!(
        h.window().state_style(alerts_btn).unwrap().rest.fill,
        Some(p.control)
    );

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    assert_no_horizontal_separators(&h, pop);
    assert_eq!(
        h.window().state_style(alerts_btn).unwrap().rest.fill,
        Some(p.accent_soft)
    );
    let mut prev_y = f32::NEG_INFINITY;
    for label in ["Alerts", "Sound alerts", "Popup alerts"] {
        let node = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, pop)
                    && n.text.as_deref() == Some(label)
            })
            .unwrap_or_else(|| panic!("missing alerts popover label {label:?}"));
        let (_, cy) = node_visual_center(&h, node.id);
        assert!(cy > prev_y, "label {label:?} out of order");
        prev_y = cy;
    }

    click_switch_in_popover(&mut h, pop, "Sound alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::Bell)
    );
    assert_eq!(icon_in_subtree(&h, alerts_btn), Some(IconName::Bell));

    click_switch_in_popover(&mut h, pop, "Popup alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::BellSlash)
    );
    assert_eq!(icon_in_subtree(&h, alerts_btn), Some(IconName::BellSlash));

    click_switch_in_popover(&mut h, pop, "Sound alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::Bell)
    );

    click_switch_in_popover(&mut h, pop, "Sound alerts");
    assert_eq!(
        widget_ref(&h).view().expect("view").alerts_button_icon(),
        Some(IconName::BellSlash)
    );
    assert_eq!(
        widget_ref(&h).config_ref().alerts,
        NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: false,
        }
    );

    close_toolbar_popover(&mut h);
    assert_eq!(
        h.window().state_style(alerts_btn).unwrap().rest.fill,
        Some(p.control)
    );

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    push_news_item(
        &hub,
        NewsItemBuilder::new(
            "al_live",
            now.as_i64() + 5_000,
            "[BREAKING] Silent muted item",
        )
        .build(),
    );
    wait_for_items(&mut h, 2);
    h.pump_until_idle(140);
    assert!(audio.recorded_cues().is_empty());
    assert!(h.spy.toasts().is_empty());

    let encoded = VersionedWidgetConfig::encode(&widget_ref(&h).config()).expect("encode v3");
    let decoded = decode_or_default::<NewsConfig>(Some(encoded));
    assert_eq!(
        decoded.alerts,
        NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: false,
        }
    );

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(120);
    let pop_zh = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    assert_contains_text(h.window(), "提醒");
    click_switch_in_popover(&mut h, pop_zh, "声音提醒");
    click_switch_in_popover(&mut h, pop_zh, "弹窗提醒");
    assert!(widget_ref(&h).config_ref().alerts.sound_enabled);
    assert!(widget_ref(&h).config_ref().alerts.toast_enabled);
    close_toolbar_popover(&mut h);
}

#[test]
fn ai_popover_setting_row_sparkle_live_model_status_and_neutral_button() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelUnset,
    ));

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(Arc::clone(&translator)),
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![NewsItemBuilder::new("ai_1", now.as_i64() - 5_000, "AI popover test").build()],
    );
    wait_for_items(&mut h, 1);

    let p = Theme::dark().palette;
    let ai_btn = widget_ref(&h).view().expect("view").ai_trigger_node();
    assert_eq!(icon_in_subtree(&h, ai_btn), Some(IconName::Sparkle));
    assert_eq!(
        h.window().state_style(ai_btn).unwrap().rest.fill,
        Some(p.control)
    );

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    assert_no_horizontal_separators(&h, pop);
    assert_eq!(
        h.window().state_style(ai_btn).unwrap().rest.fill,
        Some(p.accent_soft)
    );
    assert_contains_text(h.window(), "AI");
    assert_contains_text(h.window(), "AI translation");
    assert_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );

    translator.set_status(LocalTranslationStatus::Standby);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Standby
    });
    h.pump_until_idle(20);
    assert_not_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );

    translator.set_status(LocalTranslationStatus::Loading);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Loading
    });
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Loading local AI translation model…");

    translator.set_status(LocalTranslationStatus::ModelFileMissing);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::ModelFileMissing
    });
    h.pump_until_idle(20);
    assert_contains_text(
        h.window(),
        "Configured translation model file is missing. Check or re-download it in Settings → AI → Translation.",
    );

    translator.set_status(LocalTranslationStatus::Failed);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Failed
    });
    h.pump_until_idle(20);
    assert_contains_text(
        h.window(),
        "Failed to load local AI translation model. Reload or select another model in Settings → AI → Translation.",
    );

    translator.set_status(LocalTranslationStatus::Unavailable);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Unavailable
    });
    h.pump_until_idle(20);
    assert_contains_text(h.window(), "Local AI translation is unavailable");

    translator.set_status(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::Ready
    });
    h.pump_until_idle(20);
    assert_not_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );
    assert_not_contains_text(h.window(), "Local AI translation is unavailable");

    translator.set_status(LocalTranslationStatus::ModelUnset);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).translation_status() == LocalTranslationStatus::ModelUnset
    });
    h.pump_until_idle(20);
    assert_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );

    click_switch_in_popover(&mut h, pop, "AI translation");
    assert!(widget_ref(&h).config_ref().auto_translate);
    assert_no_painted_text_overflow_or_overlap(&h);

    let encoded = VersionedWidgetConfig::encode(&widget_ref(&h).config()).expect("encode v3");
    let decoded = decode_or_default::<NewsConfig>(Some(encoded));
    assert!(decoded.auto_translate);

    close_toolbar_popover(&mut h);
    assert_eq!(
        h.window().state_style(ai_btn).unwrap().rest.fill,
        Some(p.control)
    );
}

#[test]
fn toolbar_popovers_mutual_exclusion_outside_click_and_short_viewport_scroll() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelUnset,
    ));

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(translator),
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![NewsItemBuilder::new("mut_1", now.as_i64() - 5_000, "Mutual exclusion").build()],
    );
    wait_for_items(&mut h, 1);

    let view = widget_ref(&h).view().expect("view");
    let filter_btn = view.filter_trigger_node();
    let alerts_btn = view.alerts_trigger_node();
    let ai_btn = view.ai_trigger_node();

    let expanded_of = |harness: &WidgetHarness, node: ui::tree::NodeId| {
        harness
            .dom_nodes()
            .into_iter()
            .find(|n| n.id == node)
            .and_then(|n| n.a11y_expanded)
    };

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    assert_eq!(expanded_of(&h, filter_btn), Some(true));
    assert_eq!(expanded_of(&h, alerts_btn), Some(false));
    assert_eq!(expanded_of(&h, ai_btn), Some(false));

    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);
    h.click(sx, sy);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .active_toolbar_popover_kind(),
        None
    );
    assert_eq!(expanded_of(&h, filter_btn), Some(false));
    assert!(!widget_ref(&h).inspector_open());

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    h.click_node(alerts_btn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .active_toolbar_popover_kind(),
        None
    );
    assert_eq!(expanded_of(&h, filter_btn), Some(false));

    h.click_node(alerts_btn);
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .active_toolbar_popover_kind(),
        Some(ToolbarPopoverKind::Alerts)
    );
    assert_eq!(expanded_of(&h, alerts_btn), Some(true));
    assert_eq!(h.window().open_overlay_count(), 1);
    close_toolbar_popover(&mut h);

    for dpi in [1.0_f32, 1.25, 1.5, 2.0] {
        h.headless.resize_window(
            h.win,
            LogicalSize::new(px(420.0), px(280.0)),
            ScaleFactor::new(dpi),
        );
        h.pump_until_idle(40);
        for kind in [
            ToolbarPopoverKind::Filter,
            ToolbarPopoverKind::Alerts,
            ToolbarPopoverKind::Ai,
        ] {
            let pop = open_toolbar_popover(&mut h, kind);
            assert!(
                find_scroll_viewport(h.window(), pop).is_some(),
                "expected ScrollArea for {kind:?} at 420x280 dpi={dpi}"
            );
            assert_no_painted_text_overflow_or_overlap(&h);
            close_toolbar_popover(&mut h);
        }
    }
}

#[test]
fn toolbar_keyboard_bubble_isolation() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("kb_1", now.as_i64() - 1_000, "First keyboard test item").build(),
            NewsItemBuilder::new("kb_2", now.as_i64() - 2_000, "Second keyboard test item").build(),
        ],
    );
    wait_for_items(&mut h, 2);

    let slot1 = find_slot_for_wire(&h, "kb_1").expect("kb_1 slot");
    click_slot_visual(&mut h, slot1);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("kb_1"));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    let body_root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    let search_node = widget_ref(&h).view().expect("view").search_input_node();
    h.click_node(search_node);
    h.pump_until_idle(10);
    for key in [KeyCode::ArrowDown, KeyCode::ArrowUp, KeyCode::Enter] {
        h.key_tap(key, Modifiers::empty());
        h.pump_until_idle(10);
        assert_eq!(widget_ref(&h).selected_wire_id(), Some("kb_1"));
        assert!(!widget_ref(&h).inspector_open());
    }

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(filter_btn, true);
    }
    for key in [KeyCode::ArrowDown, KeyCode::ArrowUp] {
        h.key_tap(key, Modifiers::empty());
        h.pump_until_idle(10);
        assert_eq!(widget_ref(&h).selected_wire_id(), Some("kb_1"));
        assert!(!widget_ref(&h).inspector_open());
        assert_eq!(
            widget_ref(&h)
                .view()
                .expect("view")
                .active_toolbar_popover_kind(),
            None
        );
    }
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .active_toolbar_popover_kind(),
        Some(ToolbarPopoverKind::Filter)
    );
    assert!(!widget_ref(&h).inspector_open());
    close_toolbar_popover(&mut h);

    let slot1_again = find_slot_for_wire(&h, "kb_1").expect("kb_1 slot");
    click_slot_visual(&mut h, slot1_again);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    h.click_node(search_node);
    h.pump_until_idle(10);
    h.type_text("First");
    h.pump_until_idle(20);
    assert_eq!(
        h.window().editor_text(search_node).as_deref(),
        Some("First")
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(h.window().editor_text(search_node).as_deref(), Some(""));
    assert_eq!(h.window().focused_node(), Some(search_node));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(h.window().focused_node(), Some(body_root));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(filter_btn, true);
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(filter_btn, true);
    }
    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_until_idle(10);
    assert_eq!(h.window().focused_node(), Some(search_node));

    h.type_text("/");
    h.pump_until_idle(10);
    assert_eq!(h.window().editor_text(search_node).as_deref(), Some("/"));
}

#[test]
fn removed_concepts_absent_from_dom_search_context_menu_and_copy() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (980.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let item = NewsItemBuilder::new(
        "rem_1",
        now.as_i64() - 5_000,
        "[BREAKING] Central bank keeps rates steady https://inline-link.example.com/2",
    )
    .kind(NewsKind::Political)
    .channel(Some("SecretAlphaChannel"))
    .title(Some("Policy decision"))
    .url(Some("https://hidden-link.example.com/1"))
    .build();
    push_news_snapshot(&hub, vec![item]);
    wait_for_items(&mut h, 1);

    for forbidden in [
        "SecretAlphaChannel",
        "Telegram",
        "Bookmark",
        "Pause",
        "Priority",
        "Open link",
        "Previous",
        "Next",
    ] {
        assert_not_contains_text(h.window(), forbidden);
    }

    let search_node = widget_ref(&h).view().expect("view").search_input_node();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "SecretAlphaChannel", true);
    }
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).engine().matched_count, 0);

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "Telegram", true);
    }
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).engine().matched_count, 0);

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "Policy", true);
    }
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).engine().matched_count, 1);

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(search_node, "", true);
    }
    h.pump_until_idle(30);

    let slot = find_slot_for_wire(&h, "rem_1").expect("rem_1 slot");
    right_click_slot(&mut h, slot);
    let menu_root = *h
        .window()
        .children(h.window().portal_root())
        .last()
        .expect("context menu open");
    let menu_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, menu_root))
        .filter_map(|n| n.text)
        .filter(|t| !t.trim().is_empty())
        .collect();
    assert_eq!(
        menu_texts,
        vec![
            "Open detail".to_owned(),
            "Copy content".to_owned(),
            "Translate".to_owned(),
        ]
    );
    assert_no_painted_text_overflow_or_overlap(&h);

    h.spy.clear_clipboard();
    click_text_in_subtree(&mut h, menu_root, "Copy content");
    h.pump_until_idle(20);
    let expected_copy = format_copy_payload(
        Some("Policy decision"),
        "[BREAKING] Central bank keeps rates steady https://inline-link.example.com/2",
    );
    assert_eq!(h.spy.clipboard(), vec![SmolStr::new(expected_copy)]);
}

#[test]
fn list_item_variants_badge_always_visible_and_bottom_left_time() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (920.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let items = vec![
        NewsItemBuilder::new(
            "var_a",
            now.as_i64() - 1_000,
            "Variant A distinct body text",
        )
        .kind(NewsKind::General)
        .title(Some("Variant A Title"))
        .build(),
        NewsItemBuilder::new("var_b", now.as_i64() - 2_000, "Same text both")
            .kind(NewsKind::Crypto)
            .title(Some("Same text both"))
            .build(),
        NewsItemBuilder::new(
            "var_c",
            now.as_i64() - 3_000,
            "Titleless long dispatch content that wraps cleanly across lines in feed mode",
        )
        .kind(NewsKind::Political)
        .title(None)
        .build(),
    ];
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 3);

    for (wid, expected_badge, expected_occurrences) in [
        ("var_a", "General", 1usize),
        ("var_b", "Crypto", 2usize),
        ("var_c", "Political", 1usize),
    ] {
        let slot_idx = find_slot_for_wire(&h, wid).expect("slot");
        let slot_root = widget_ref(&h)
            .view()
            .expect("view")
            .row_slot_root(slot_idx)
            .expect("slot root");
        let slot_texts: Vec<_> = h
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.kind == "Text"
                    && is_descendant(h.window(), n.id, slot_root)
                    && n.text.as_deref().is_some_and(|t| !t.is_empty())
            })
            .collect();

        if wid == "var_b" {
            let same_count = slot_texts
                .iter()
                .filter(|n| n.text.as_deref() == Some("Same text both"))
                .count();
            assert_eq!(same_count, expected_occurrences);
        }

        let badge = slot_texts
            .iter()
            .find(|n| n.text.as_deref() == Some(expected_badge))
            .expect("category badge visible");
        let time_node = slot_texts
            .iter()
            .find(|n| n.text.as_deref().is_some_and(|t| t.contains("just now")))
            .expect("time label visible");
        let (_, _, badge_w, _) = (
            badge.x,
            badge.y,
            h.rect_of(h.window().parent(badge.id).unwrap())
                .size
                .width
                .value(),
            badge.height,
        );
        assert!(badge_w >= 40.0);
        let badge_box_x = h
            .rect_of(h.window().parent(badge.id).unwrap())
            .origin
            .x
            .value();
        assert!(
            (time_node.x - badge_box_x).abs() <= 1.0,
            "time_label should be bottom-left aligned with badge: time_x={} badge_x={}",
            time_node.x,
            badge_box_x
        );
        assert!(time_node.y > badge.y);
        assert!(time_node.height <= 16.5);
    }
    assert_no_painted_text_overflow_or_overlap(&h);

    select_view_mode(&mut h, NewsViewMode::Headlines);
    assert_no_painted_text_overflow_or_overlap(&h);

    for (wid, expected_badge) in [
        ("var_a", "General"),
        ("var_b", "Crypto"),
        ("var_c", "Political"),
    ] {
        let slot_idx = find_slot_for_wire(&h, wid).expect("slot");
        let slot_root = widget_ref(&h)
            .view()
            .expect("view")
            .row_slot_root(slot_idx)
            .expect("slot root");
        let has_badge = h.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(h.window(), n.id, slot_root)
                && n.text.as_deref() == Some(expected_badge)
        });
        assert!(has_badge, "missing badge {expected_badge} in Headlines");
    }
}

#[test]
fn sticky_day_header_matches_economic_calendar_visual_and_push() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut items = Vec::new();
    for i in 0..20i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("td_{i:02}"),
                now.as_i64() - (i + 1) * 10_000,
                &format!("Today dispatch {i:02}"),
            )
            .build(),
        );
    }
    for i in 0..20i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("yd_{i:02}"),
                now.as_i64() - MILLIS_PER_DAY - (i + 1) * 10_000,
                &format!("Yesterday dispatch {i:02}"),
            )
            .build(),
        );
    }
    for i in 0..10i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("old_{i:02}"),
                now.as_i64() - 3 * MILLIS_PER_DAY - (i + 1) * 10_000,
                &format!("Historical dispatch {i:02}"),
            )
            .build(),
        );
    }

    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        audio,
        None,
        NewsConfig::default(),
        (920.0, 560.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 50);

    let sticky_node = widget_ref(&h).view().expect("view").sticky_header_node();
    let sticky_rect = h.rect_of(sticky_node);
    assert!((sticky_rect.size.height.value() - DAY_HEADER_HEIGHT_PX).abs() < 0.5);

    let dark = Theme::dark();
    let expected_bg = blend_over(dark.palette.glass_panel, dark.palette.canvas);
    let sticky_vis = h.window().visual_style(sticky_node).expect("sticky vis");
    assert_eq!(sticky_vis.background, expected_bg);
    assert!((sticky_vis.opacity - 1.0).abs() < 0.01);

    let sticky_dn = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == sticky_node)
        .expect("sticky dom node");
    assert_eq!(sticky_dn.z_index, LocalLayer::Raised as i32);

    let sticky_label_id = h.window().children(sticky_node)[0];
    let sticky_txt = h.window().text(sticky_label_id).expect("sticky text");
    assert!(sticky_txt.starts_with("Today · "), "got: {sticky_txt}");
    assert!(sticky_txt.ends_with("(20)"), "got: {sticky_txt}");

    push_news_item(
        &hub,
        NewsItemBuilder::new("td_live", now.as_i64() + 1_000, "Live today dispatch").build(),
    );
    wait_for_items(&mut h, 51);
    let updated_sticky = h.window().text(sticky_label_id).expect("sticky text");
    assert!(updated_sticky.ends_with("(21)"), "got: {updated_sticky}");

    let second_header_y = {
        let eng = widget_ref(&h).engine();
        let idx = eng.day_headers[1].0;
        eng.row_offsets[idx]
    };
    let push_target_y = (second_header_y - 14.0).max(0.0);
    let slot = first_visible_item_slot(&h);
    let (sx, sy) = slot_visual_center(&h, slot);
    h.wheel_px(sx, sy, 0.0, push_target_y, Modifiers::empty());
    h.pump_until_idle(160);

    let cur_y = widget_ref(&h).scroll_y();
    let sticky_state = widget_ref(&h)
        .engine()
        .sticky_day_header_at(cur_y)
        .expect("sticky state");
    assert!(sticky_state.push_y < -0.5);
    let motion_ty = h.window().node_motion(sticky_node).translate.y;
    assert!((motion_ty - sticky_state.push_y).abs() < 0.2);
    assert_no_painted_text_overflow_or_overlap(&h);

    let past_yesterday_y = second_header_y + 40.0 - cur_y;
    h.wheel_px(sx, sy, 0.0, past_yesterday_y, Modifiers::empty());
    h.pump_until_idle(160);
    let yest_txt = h.window().text(sticky_label_id).expect("sticky text");
    assert!(yest_txt.starts_with("Yesterday · "), "got: {yest_txt}");
    assert!(yest_txt.ends_with("(20)"), "got: {yest_txt}");

    let third_header_y = {
        let eng = widget_ref(&h).engine();
        let idx = eng.day_headers[2].0;
        eng.row_offsets[idx]
    };
    let to_old = third_header_y + 40.0 - widget_ref(&h).scroll_y();
    h.wheel_px(sx, sy, 0.0, to_old, Modifiers::empty());
    h.pump_until_idle(160);
    let old_txt = h.window().text(sticky_label_id).expect("sticky text");
    assert!(!old_txt.contains("Today"));
    assert!(!old_txt.contains("Yesterday"));
    assert!(old_txt.ends_with("(10)"), "got: {old_txt}");
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn row_hover_cursor_and_flat_row_state_style() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut items = Vec::new();
    for i in 0..8i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("hov_t_{i}"),
                now.as_i64() - (i + 1) * 10_000,
                &format!("Hover today item {i}"),
            )
            .build(),
        );
    }
    for i in 0..8i64 {
        items.push(
            NewsItemBuilder::new(
                &format!("hov_y_{i}"),
                now.as_i64() - MILLIS_PER_DAY - (i + 1) * 10_000,
                &format!("Hover yesterday item {i}"),
            )
            .build(),
        );
    }

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (920.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 16);

    let p = Theme::dark().palette;
    let item_slot = find_slot_for_wire(&h, "hov_t_0").expect("hov_t_0 slot");
    let item_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(item_slot)
        .expect("slot root");
    let (ix, iy) = slot_visual_center(&h, item_slot);

    let move_out = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(ix), px(iy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    assert_eq!(move_out.cursor, Cursor::Pointer);

    let st_unselected = h.window().state_style(item_root).expect("item state style");
    assert_eq!(st_unselected.rest.fill, Some(Color::TRANSPARENT));
    assert_eq!(
        st_unselected.hover.as_ref().and_then(|s| s.fill),
        Some(p.hover_veil)
    );
    assert_eq!(
        st_unselected.pressed.as_ref().and_then(|s| s.fill),
        Some(p.active_veil)
    );

    click_slot_visual(&mut h, item_slot);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("hov_t_0"));
    let st_selected = h
        .window()
        .state_style(item_root)
        .expect("selected state style");
    assert_eq!(st_selected.rest.fill, Some(p.accent_soft));
    assert_eq!(
        st_selected.hover.as_ref().and_then(|s| s.fill),
        Some(p.accent_soft_hover)
    );
    assert_eq!(
        st_selected.pressed.as_ref().and_then(|s| s.fill),
        Some(p.accent_soft_press)
    );

    let view = widget_ref(&h).view().expect("view");
    let hdr_slot = (0..view.row_slot_count())
        .find(|&idx| {
            view.row_slot_wire_id(idx).is_none()
                && matches!(
                    view.row_slot_key(idx),
                    Some(widget_news::engine::RowSlotKey::DayHeader(_))
                )
                && slot_visual_rect(&h, idx).1
                    > h.rect_of(view.rows_viewport()).origin.y.value() + 30.0
        })
        .expect("visible non-sticky day header slot");
    let hdr_root = view.row_slot_root(hdr_slot).expect("hdr root");
    let (hx, hy) = slot_visual_center(&h, hdr_slot);
    let hdr_out = h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(hx), px(hy)),
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(20);
    assert_eq!(hdr_out.cursor, Cursor::Default);
    let hdr_st = h.window().state_style(hdr_root).expect("hdr state style");
    assert!(hdr_st.hover.is_none());
    assert!(hdr_st.pressed.is_none());
}

#[test]
fn inspector_appearance_scrollbar_margin_parity_and_no_links() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let long_content = "Central bank briefing paragraph covering liquidity operations, https://example.com/a, rate guidance, and sovereign curve dynamics. ".repeat(14);
    let items = vec![
        NewsItemBuilder::new("insp_1", now.as_i64() - 1_000, &long_content)
            .title(Some("Long Briefing"))
            .kind(NewsKind::Crypto)
            .channel(Some("HiddenWire"))
            .url(Some("https://example.com/hidden"))
            .build(),
        NewsItemBuilder::new("insp_2", now.as_i64() - 2_000, "Second concise item")
            .title(Some("Second Briefing"))
            .kind(NewsKind::General)
            .build(),
    ];

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 520.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 2);

    let slot = find_slot_for_wire(&h, "insp_1").expect("insp_1 slot");
    click_slot_visual(&mut h, slot);
    let view = widget_ref(&h).view().expect("view");
    assert!(view.docked_inspector_open());

    let insp_slot = view.inspector_slot_node();
    let insp_body_root = h.window().children(insp_slot)[0];
    let body_vis = h.window().visual_style(insp_body_root).expect("vis");
    assert!(body_vis.background.is_transparent());
    assert_eq!(h.window().children(insp_body_root).len(), 1);

    let divider_rect = h.rect_of(view.dock_divider_node());
    let vp_rect = h.rect_of(view.rows_viewport());
    assert!((divider_rect.size.width.value() - 1.0).abs() < 0.1);
    assert!(
        ((vp_rect.origin.x.value() + vp_rect.size.width.value()) - divider_rect.origin.x.value())
            .abs()
            <= 0.5
    );

    assert_contains_text(h.window(), "Long Briefing");
    let insp_tr_btn = node_by_a11y_label(&h, "Translate");
    let insp_copy_btn = node_by_a11y_label(&h, "Copy content");
    assert_eq!(
        h.window().a11y_role(insp_tr_btn),
        Some(accesskit::Role::Button)
    );
    assert_eq!(
        h.window().a11y_role(insp_copy_btn),
        Some(accesskit::Role::Button)
    );
    assert_not_contains_text(h.window(), "HiddenWire");
    assert_not_contains_text(h.window(), "https://example.com/hidden");
    assert_not_contains_text(h.window(), "Previous");
    assert_not_contains_text(h.window(), "Next");
    assert_no_painted_text_overflow_or_overlap(&h);

    let insp_vp = find_scroll_viewport(h.window(), insp_slot).expect("inspector scroll viewport");
    let insp_vp_rect = h.rect_of(insp_vp);
    h.wheel_px(
        insp_vp_rect.origin.x.value() + insp_vp_rect.size.width.value() * 0.5,
        insp_vp_rect.origin.y.value() + insp_vp_rect.size.height.value() * 0.5,
        0.0,
        160.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    assert!(h.window().scroll_offset(insp_vp).y.0 > 10.0);

    let body_root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    assert_eq!(widget_ref(&h).engine().matched_count, 2);
    assert_eq!(h.window().focused_node(), Some(body_root));
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("insp_2"));
    assert_eq!(h.window().scroll_offset(insp_vp).y.0, 0.0);
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn inspector_presentation_resize_shrink_to_close_and_narrow_modal() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 700.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("p1", now.as_i64() - 1_000, "Presentation test dispatch")
                .title(Some("Presentation Title"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    for &(w, expected_w) in &[(560.0, 240.0), (720.0, 274.0), (1200.0, 440.0)] {
        let computed = compute_dock_width(w);
        assert!((computed - expected_w).abs() < 1.0);
        assert!(w - computed - 1.0 >= 319.0);
    }

    let slot = find_slot_for_wire(&h, "p1").expect("p1 slot");
    click_slot_visual(&mut h, slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());

    h.resize(550.0, 680.0);
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert!(!widget_ref(&h).view().expect("view").modal_inspector_open());
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("p1"));
    assert_no_painted_text_overflow_or_overlap(&h);

    h.resize(960.0, 680.0);
    h.pump_until_idle(30);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert_no_painted_text_overflow_or_overlap(&h);

    for &(nw, nh) in &[(360.0, 600.0), (260.0, 480.0)] {
        h.resize(nw, nh);
        h.pump_until_idle(30);
        let narrow_slot = find_slot_for_wire(&h, "p1").expect("p1 slot narrow");
        click_slot_visual(&mut h, narrow_slot);
        assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
        let modal_node = widget_ref(&h)
            .view()
            .expect("view")
            .modal_panel_node()
            .expect("modal panel");
        let mr = h.rect_of(modal_node);
        assert!(
            mr.size.width.value() <= nw - 24.0 + 1.0,
            "modal width {:.1} overflowed viewport {nw:.1}",
            mr.size.width.value()
        );
        assert_no_painted_text_overflow_or_overlap(&h);

        if nw >= 350.0 {
            h.resize(960.0, 680.0);
            h.pump_until_idle(60);
            h.pump_frame(16.6);
            assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
            assert_no_painted_text_overflow_or_overlap(&h);
        }

        let body_root = widget_ref(&h).view().expect("view").body_root();
        {
            let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
            let _ = win.focus_node(body_root, false);
        }
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(30);
        assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    }

    h.resize(560.0, 680.0);
    h.pump_until_idle(30);
    let narrow_dock_slot = find_slot_for_wire(&h, "p1").expect("p1 560 slot");
    click_slot_visual(&mut h, narrow_dock_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    let insp_slot = widget_ref(&h).view().expect("view").inspector_slot_node();
    let title_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, insp_slot)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Presentation Title"))
        })
        .expect("inspector title at 560px")
        .id;
    assert!(
        h.rect_of(title_node).size.width.value() > 40.0,
        "inspector title width too narrow at 560px: {:?}",
        h.rect_of(title_node)
    );
    assert_no_painted_text_overflow_or_overlap(&h);

    h.resize(960.0, 680.0);
    h.pump_until_idle(30);
    let wide_slot = find_slot_for_wire(&h, "p1").expect("p1 wide slot");
    click_slot_visual(&mut h, wide_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    let search_node = widget_ref(&h).view().expect("view").search_input_node();
    h.click_node(search_node);
    h.pump_until_idle(10);
    h.type_text("Presentation");
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .view()
            .expect("view")
            .active_toolbar_popover_panel()
            .is_none()
    );
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    h.click_node(search_node);
    h.pump_until_idle(10);
    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_until_idle(10);
    assert_eq!(h.window().focused_node(), Some(search_node));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(h.window().editor_text(search_node).as_deref(), Some(""));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    h.type_text("USD/JPY");
    h.pump_until_idle(20);
    assert!(h.window().editor_text(search_node).unwrap().contains('/'));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(h.window().editor_text(search_node).as_deref(), Some(""));
    let reopened_slot = find_slot_for_wire(&h, "p1").expect("p1 reopened slot");
    click_slot_visual(&mut h, reopened_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    let body_root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_until_idle(10);
    assert_eq!(h.window().focused_node(), Some(search_node));
}

#[test]
fn cjk_latin_mixed_stress_scroll_zero_overlap() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let mut items = Vec::with_capacity(60);
    for i in 0..60i64 {
        let day_shift = (i / 20) * MILLIS_PER_DAY;
        let ts_ms = now.as_i64() - day_shift - (i + 1) * 15_000;
        let kind = match i % 3 {
            0 => NewsKind::General,
            1 => NewsKind::Crypto,
            _ => NewsKind::Political,
        };
        let (title, content) = match i % 4 {
            0 => (
                Some(format_smolstr!(
                    "美联储 FOMC 第{i}号纪要：Core PCE 与流动性操作路径分析"
                )),
                format_smolstr!(
                    "Federal Reserve policymakers discussed Treasury liquidity conditions and CJK/Latin mixed headline wrapping #item_{i}."
                ),
            ),
            1 => (
                Some(format_smolstr!(
                    "重复标题与正文混合测试条目 #{i:02} BTC ETF 净流入"
                )),
                format_smolstr!("重复标题与正文混合测试条目 #{i:02} BTC ETF 净流入"),
            ),
            2 => (
                None,
                format_smolstr!(
                    "无标题长文本混合压测条目 #{i:02}：European Central Bank signals cautious stance while Bitcoin spot ETF inflows accelerate across Asia-Pacific desks."
                ),
            ),
            _ => (
                Some(format_smolstr!("Macro Pulse #{i:02}")),
                format_smolstr!(
                    "日本央行植田和男表示将密切关注汇率波动对通胀的影响，同时评估全球美债收益率上行压力。"
                ),
            ),
        };
        items.push(
            NewsItemBuilder::new(&format!("mix_{i:02}"), ts_ms, &content)
                .kind(kind)
                .title(title.as_deref())
                .build(),
        );
    }

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (980.0, 700.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, 60);

    for locale in [Locale::En, Locale::ZhCn] {
        h.set_language(locale);
        h.pump_until_idle(60);

        for mode in [NewsViewMode::Feed, NewsViewMode::Headlines] {
            select_view_mode(&mut h, mode);

            for &(w, ht) in &[(980.0, 700.0), (560.0, 680.0), (320.0, 600.0)] {
                h.resize(w, ht);
                h.pump_until_idle(160);
                assert_no_painted_text_overflow_or_overlap(&h);

                for _ in 0..5 {
                    wheel_feed_down(&mut h, 1, 220.0);
                    h.pump_until_idle(160);
                    assert_no_painted_text_overflow_or_overlap(&h);
                }

                let slot = first_visible_item_slot(&h);
                click_slot_visual(&mut h, slot);
                assert_no_painted_text_overflow_or_overlap(&h);

                h.key_tap(KeyCode::Escape, Modifiers::empty());
                h.pump_until_idle(160);

                for _ in 0..5 {
                    wheel_feed_down(&mut h, 1, -240.0);
                    h.pump_until_idle(160);
                }
                assert_no_painted_text_overflow_or_overlap(&h);
            }
        }
    }
}

#[test]
fn gate2_probe_empty_categories_and_v2_legacy_reset() {
    let legacy_v2_full = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::new(2),
        payload: r#"{"view_mode":"headlines","sources":3,"selected_channels":["AlphaWire"],"blocked_channels":["Spam"],"watch_keywords":["btc"],"excluded_keywords":["spam"],"only_bookmarked":true,"only_priority":true,"dedup_enabled":false,"splitter_ratio":0.42,"alerts":{"sound_enabled":false,"toast_enabled":false,"scope":"all","breaking_enabled":true}}"#.to_owned(),
    };
    assert!(legacy_v2_full.decode::<NewsConfig>().is_none());
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(legacy_v2_full)),
        NewsConfig::default()
    );

    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("ec_1", now.as_i64() - 1_000, "General headline")
                .kind(NewsKind::General)
                .build(),
            NewsItemBuilder::new("ec_2", now.as_i64() - 2_000, "Crypto headline")
                .kind(NewsKind::Crypto)
                .build(),
            NewsItemBuilder::new("ec_3", now.as_i64() - 3_000, "Political headline")
                .kind(NewsKind::Political)
                .build(),
        ],
    );
    wait_for_items(&mut h, 3);

    let top_slot = find_slot_for_wire(&h, "ec_1").expect("ec_1 slot");
    click_slot_visual(&mut h, top_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "General");
    click_switch_in_popover(&mut h, pop, "Crypto");
    click_switch_in_popover(&mut h, pop, "Political");
    close_toolbar_popover(&mut h);

    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::EMPTY);
    assert_eq!(widget_ref(&h).engine().matched_count, 0);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert_eq!(widget_ref(&h).selected_wire_id(), None);
    assert_contains_text(h.window(), "No matching news items");
    assert_no_painted_text_overflow_or_overlap(&h);

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    let p = Theme::dark().palette;
    let filter_st = h.window().state_style(filter_btn).expect("filter style");
    assert_eq!(filter_st.rest.fill, Some(p.control));
    assert_eq!(
        widget_ref(&h)
            .view()
            .expect("view")
            .filter_inline_label_text(h.window())
            .as_deref(),
        Some("3")
    );

    let body_root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).selected_wire_id(), None);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    let pop2 = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop2, "Crypto");
    close_toolbar_popover(&mut h);
    assert_eq!(widget_ref(&h).config_ref().categories, CategoryMask::CRYPTO);
    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    assert_contains_text(h.window(), "Crypto headline");
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn gate2_probe_dpi_extreme_viewports_and_popover_thresholds() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let mut items = make_1k_news(now);
    items[0] = NewsItemBuilder::new(
        "dpi_edge",
        now.as_i64() - 100,
        "Quantitative tightening liquidity absorption across sovereign Treasury auctions and cross-currency basis swap desks",
    )
    .title(Some("Federal Reserve emergency liquidity operations update and rate trajectory guidance"))
    .kind(NewsKind::Crypto)
    .build();
    push_news_snapshot(&hub, items);
    wait_for_items(&mut h, MAX_SESSION_ITEMS);

    for dpi in [1.0_f32, 1.25, 1.5, 2.0] {
        for &(w, ht) in &[
            (280.0_f32, 240.0_f32),
            (320.0, 300.0),
            (360.0, 345.0),
            (559.0, 600.0),
            (560.0, 600.0),
            (920.0, 680.0),
        ] {
            h.headless.resize_window(
                h.win,
                LogicalSize::new(px(w), px(ht)),
                ScaleFactor::new(dpi),
            );
            h.pump_until_idle(80);
            assert_no_painted_text_overflow_or_overlap(&h);

            let slot = first_visible_item_slot(&h);
            click_slot_visual(&mut h, slot);
            let panel_w = widget_ref(&h).view().expect("view").panel_width(h.window());
            if panel_w >= 560.0 {
                assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
            } else {
                assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
            }
            assert_no_painted_text_overflow_or_overlap(&h);

            h.key_tap(KeyCode::Escape, Modifiers::empty());
            h.pump_until_idle(60);
            assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

            let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
            if ht < 340.0 {
                assert!(
                    find_scroll_viewport(h.window(), pop).is_some(),
                    "expected ScrollArea at {w}x{ht} dpi={dpi}"
                );
            }
            assert_no_painted_text_overflow_or_overlap(&h);
            close_toolbar_popover(&mut h);
        }
    }
}

#[test]
fn gate2_probe_context_menu_external_dismiss_and_reopen() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("cm_1", now.as_i64() - 1_000, "First context menu item")
                .title(Some("Title One"))
                .build(),
            NewsItemBuilder::new("cm_2", now.as_i64() - 2_000, "Second context menu item")
                .title(Some("Title Two"))
                .build(),
            NewsItemBuilder::new("cm_3", now.as_i64() - 3_000, "Third context menu item")
                .title(Some("Title Three"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 3);

    let slot1 = find_slot_for_wire(&h, "cm_1").expect("cm_1");
    right_click_slot(&mut h, slot1);
    assert!(h.window().open_overlay_count() >= 1);
    assert_no_painted_text_overflow_or_overlap(&h);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frame(16.6);

    let slot2 = find_slot_for_wire(&h, "cm_2").expect("cm_2");
    right_click_slot(&mut h, slot2);
    assert!(h.window().open_overlay_count() >= 1);
    assert_no_painted_text_overflow_or_overlap(&h);
    let menu_root_2 = *h
        .window()
        .children(h.window().portal_root())
        .last()
        .expect("menu 2");
    h.spy.clear_clipboard();
    click_text_in_subtree(&mut h, menu_root_2, "Copy content");
    h.pump_until_idle(60);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new(format_copy_payload(
            Some("Title Two"),
            "Second context menu item"
        ))]
    );

    let slot1_again = find_slot_for_wire(&h, "cm_1").expect("cm_1 again");
    right_click_slot(&mut h, slot1_again);
    assert!(h.window().open_overlay_count() >= 1);
    h.click(10.0, 10.0);
    h.pump_frame(16.6);

    let slot3 = find_slot_for_wire(&h, "cm_3").expect("cm_3");
    right_click_slot(&mut h, slot3);
    assert!(h.window().open_overlay_count() >= 1);
    assert_no_painted_text_overflow_or_overlap(&h);
    let menu_root_3 = *h
        .window()
        .children(h.window().portal_root())
        .last()
        .expect("menu 3");
    click_text_in_subtree(&mut h, menu_root_3, "Open detail");
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("cm_3"));
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn gate2_probe_degenerate_inputs_long_unspaced_tokens_and_unmount_leaks() {
    assert_eq!(quantize_width_px(0.0), 1);
    assert_eq!(quantize_width_px(-50.0), 1);
    assert_eq!(quantize_width_px(f32::NAN), 1);
    assert_eq!(quantize_width_px(f32::INFINITY), 1);

    let theme = Theme::dark();
    let mut engine = NewsEngine::new();
    let tr = widget_news::translation::NewsTranslationController::new();
    for bad_w in [0.0_f32, -100.0, f32::NAN, f32::INFINITY] {
        let est = estimate_row_shape_with_metrics(
            NewsViewMode::Feed,
            bad_w,
            f32::NAN,
            Some("   "),
            "   \n\t ",
            13.0,
            1.35,
            13.0,
            1.35,
        );
        assert!(est.total_h.is_finite() && est.total_h > 0.0);
        let vis = engine.visible_window(f32::NAN, f32::INFINITY, 6);
        assert_eq!(vis, 0..0);
        assert!(engine.sticky_day_header_at(f32::NEG_INFINITY).is_none());
        let _ = engine.rebuild_projection(
            &NewsConfig::default(),
            "",
            bad_w,
            48.0,
            &tr,
            &theme,
            None,
            Locale::En,
        );
    }

    let mut warm = NewsWarm {
        account_id: SmolStr::new_static("acct_1"),
        items: vec![NewsItemBuilder::new("w_nan", 1_750_000_000_000, "Warm body").build()],
        selected_wire_id: None,
        scroll_y: f32::NAN,
        search_query: SmolStr::default(),
    };
    warm.normalize();
    assert_eq!(warm.scroll_y, 0.0);

    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_news_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        audio,
        None,
        NewsConfig::default(),
        (960.0, 680.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    let long_url = format!("https://example.com/{}", "a".repeat(220));
    let long_token = "SUPERLONGUNSPACEDTOKEN0123456789".repeat(12);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("deg_ws", now.as_i64() - 1_000, "   \n\t   ")
                .title(Some("   "))
                .build(),
            NewsItemBuilder::new("deg_empty", now.as_i64() - 2_000, "")
                .title(None)
                .build(),
            NewsItemBuilder::new("deg_url", now.as_i64() - 3_000, &long_url)
                .title(Some(&long_token))
                .build(),
        ],
    );
    wait_for_items(&mut h, 3);
    assert_no_painted_text_overflow_or_overlap(&h);

    let url_slot = find_slot_for_wire(&h, "deg_url").expect("deg_url");
    click_slot_visual(&mut h, url_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    assert_no_painted_text_overflow_or_overlap(&h);

    h.resize(280.0, 480.0);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert_no_painted_text_overflow_or_overlap(&h);

    let url_slot_narrow = find_slot_for_wire(&h, "deg_url").expect("deg_url narrow");
    click_slot_visual(&mut h, url_slot_narrow);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
    assert_no_painted_text_overflow_or_overlap(&h);

    for i in 0..30i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("burst_deg_{i}"),
                now.as_i64() + (i + 1) * 500,
                &format!("Burst item {i} with rapid scroll and resize"),
            )
            .build(),
        );
    }
    h.resize(900.0, 620.0);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    assert_no_painted_text_overflow_or_overlap(&h);

    wheel_feed_down(&mut h, 4, 180.0);
    h.pump_until_idle(60);
    assert_no_painted_text_overflow_or_overlap(&h);

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    let empty_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("EmptyClean", window, reactive, &h.registry, &h.host)
            .expect("empty ws")
    };
    let _ = empty_ws;
    h.pump_until_idle(60);
    assert_eq!(h.window().open_overlay_count(), 0);
    assert!(h.window().children(h.window().portal_root()).is_empty());
    assert!(!h.window().has_active_animations());
}

#[test]
fn lazy_auto_load_from_standby_manual_and_auto_translate_shows_loading_and_translates_on_ready() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Standby,
    ));

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(Arc::clone(&translator)),
        NewsConfig::default(),
        (1040.0, 720.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new(
                "lazy_1",
                now.as_i64() - 5_000,
                "Federal Reserve holds interest rates unchanged",
            )
            .build(),
        ],
    );
    wait_for_items(&mut h, 1);

    assert_eq!(translator.ensure_calls(), 0);
    assert_eq!(translator.calls(), 0);

    let slot = find_slot_for_wire(&h, "lazy_1").expect("lazy_1 slot");
    click_slot_visual(&mut h, slot);
    assert!(widget_ref(&h).inspector_open());

    let insp_tr_btn = node_by_a11y_label(&h, "Translate");
    h.click_node(insp_tr_btn);
    h.pump_frames(4, 16.0);
    assert_eq!(translator.ensure_calls(), 1);
    assert_eq!(
        widget_ref(&h).translation_status(),
        LocalTranslationStatus::Loading
    );
    assert_not_contains_text(h.window(), "Local AI model not loaded");
    assert_contains_text(h.window(), "Translating...");
    assert_eq!(translator.calls(), 0);

    translator.set_status(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .state_for("lazy_1", Locale::En),
            TranslationEntryState::Ready(_)
        )
    });
    assert_eq!(translator.calls(), 1);

    let hub2 = setup_hub();
    let clock2 = Arc::new(ManualNewsClock::new(now));
    let audio2 = make_test_audio_hub();
    let translator2 = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Standby,
    ));
    let mut h2 = make_news_harness(
        Arc::clone(&hub2),
        clock2,
        audio2,
        Some(Arc::clone(&translator2)),
        NewsConfig::default(),
        (1040.0, 720.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h2, &hub2, 1);
    push_news_snapshot(
        &hub2,
        vec![
            NewsItemBuilder::new(
                "lazy_auto_1",
                now.as_i64() - 5_000,
                "Federal Reserve holds interest rates unchanged",
            )
            .build(),
        ],
    );
    wait_for_items(&mut h2, 1);
    h2.set_language(Locale::ZhCn);
    h2.pump_until_idle(60);
    assert_eq!(translator2.ensure_calls(), 0);

    let pop = open_toolbar_popover(&mut h2, ToolbarPopoverKind::Ai);
    click_switch_in_popover(&mut h2, pop, "AI 翻译");
    h2.pump_until_idle(60);
    assert_eq!(translator2.ensure_calls(), 1);
    assert_eq!(
        widget_ref(&h2).translation_status(),
        LocalTranslationStatus::Loading
    );
    assert_contains_text(h2.window(), "正在加载本地 AI 翻译模型…");
    close_toolbar_popover(&mut h2);

    translator2.set_status(LocalTranslationStatus::Ready);
    h2.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .state_for("lazy_auto_1", Locale::ZhCn),
            TranslationEntryState::Ready(_)
        )
    });
    assert!(translator2.calls() >= 1);
}

#[test]
fn failed_translation_status_does_not_loop_ensure_model_loaded() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Failed,
    ));
    let cfg = NewsConfig {
        auto_translate: true,
        ..NewsConfig::default()
    };

    let mut h = make_news_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(Arc::clone(&translator)),
        cfg,
        (1040.0, 720.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);
    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new(
                "fail_1",
                now.as_i64() - 5_000,
                "Federal Reserve holds interest rates unchanged",
            )
            .build(),
        ],
    );
    wait_for_items(&mut h, 1);
    h.set_language(Locale::ZhCn);
    for _ in 0..20 {
        h.pump_frame(16.0);
    }

    assert_eq!(translator.ensure_calls(), 0);
    assert_eq!(translator.calls(), 0);
}
