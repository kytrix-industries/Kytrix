use std::{sync::Arc, time::Duration};

use data_core::download::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::domains::{NewsKind, NewsSource};
use smol_str::SmolStr;
use ui::{
    event::{KeyCode, Modifiers},
    kit::icon::IconName,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    descriptor::InstrumentRole,
    headless::assertions::{
        assert_contains_text, assert_no_visible_text_overlap, assert_not_contains_text,
    },
    persistence::{
        VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
    },
};
use widget_news::{
    clock::ManualNewsClock,
    config::{CategoryMask, NewsAlertScope, NewsConfig, NewsViewMode, SourceMask, WARM_MAX_ITEMS},
    engine::{DisplayRow, MAX_SESSION_ITEMS},
    sound::{CUE_NEWS_ALERT, CUE_NEWS_PRIORITY, PRIORITY_COOLDOWN_MS, STANDARD_COOLDOWN_MS},
    text::MAX_EXTRACTED_URLS,
    translation::TranslationEntryState,
    widget::NewsWidget,
};

use crate::fixtures::{
    MockLocalTranslationService, NewsItemBuilder, click_slot_visual, click_text_in_subtree,
    default_now_ms, entitled_session, find_slot_for_wire, first_visible_item_slot, is_descendant,
    make_1k_news, make_news_harness, make_test_audio_hub, push_news_item, push_news_snapshot,
    right_click_slot, setup_hub, slot_visual_rect, wait_for_items, wait_for_subscription,
    wheel_feed_down, widget_ref,
};

fn node_by_a11y_label(h: &widget::headless::harness::WidgetHarness, label_needle: &str) -> NodeId {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains(label_needle))
        })
        .unwrap_or_else(|| panic!("no visible a11y node containing {label_needle:?}"))
        .id
}

fn active_popover_root(h: &widget::headless::harness::WidgetHarness) -> NodeId {
    let portal = h.window().portal_root();
    *h.window()
        .children(portal)
        .last()
        .expect("open overlay in portal")
}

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
    let top_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(top_slot)
        .expect("top root");
    let bm_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, top_root)
                && n.a11y_label.as_deref() == Some("bookmark")
        })
        .expect("bookmark btn")
        .id;
    h.click_node(bm_node);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).engine().is_bookmarked("live_4"));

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
    assert!(widget_ref(&h).engine().is_bookmarked("live_4"));

    h.set_account(Some("acct_b"));
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).engine().items.is_empty()
    });
    for _ in 0..5 {
        h.pump_frame(16.6);
    }
    assert!(widget_ref(&h).engine().items.is_empty());
    assert!(widget_ref(&h).engine().bookmarked_ids.is_empty());
    assert!(!widget_ref(&h).engine().is_bookmarked("live_4"));
    assert_eq!(widget_ref(&h).scroll_y(), 0.0);
    assert_not_contains_text(h.window(), "Live extra headline 4");
}

#[test]
fn scroll_anchor_lock_pause_queue_and_jump_pill() {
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

    let jump_pill = widget_ref(&h).view().expect("view").jump_pill_node();
    h.click_node(jump_pill);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).scroll_y(), 0.0);
    assert_eq!(widget_ref(&h).engine().unseen_above_count, 0);
    assert_contains_text(h.window(), "Fresh live bulletin 2");

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    let pause_btn = node_by_a11y_label(&h, "Pause live stream");
    h.click_node(pause_btn);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).engine().paused);

    for p in 0..4i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("paused_{p}"),
                now.as_i64() + 10_000 + p * 1_000,
                if p == 0 {
                    "[BREAKING] Paused priority alert"
                } else {
                    "Paused queued story"
                },
            )
            .build(),
        );
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().paused_staging.len() == 4
    });
    h.pump_until_idle(140);
    assert_contains_text(h.window(), "Paused · 4 pending");
    assert_eq!(audio.count_cue(CUE_NEWS_PRIORITY.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);
    assert!(h.spy.toasts()[0].detail.is_some());

    h.click_node(jump_pill);
    clock.advance_ms(2_000);
    h.pump_until_idle(140);
    assert!(!widget_ref(&h).engine().paused);
    assert!(widget_ref(&h).engine().paused_staging.is_empty());
    assert!(widget_ref(&h).engine().get_by_id("paused_3").is_some());
}

#[test]
fn cross_source_dedup_clustering_and_toggle() {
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

    let tg = NewsItemBuilder::new(
        "tg_dup",
        now.as_i64() - 10_000,
        "Federal Reserve maintains benchmark policy rate at 5.25 percent today",
    )
    .source(NewsSource::Telegram)
    .channel(Some("AlphaWire"))
    .build();
    let fj = NewsItemBuilder::new(
        "fj_dup",
        now.as_i64() - 7_500,
        "*Federal Reserve maintains benchmark policy rate at 5.25 percent today",
    )
    .source(NewsSource::FinancialJuice)
    .channel(Some("FinancialJuice"))
    .build();

    push_news_snapshot(&hub, vec![tg, fj]);
    wait_for_items(&mut h, 2);

    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    assert_contains_text(h.window(), "+1");

    let slot = find_slot_for_wire(&h, "tg_dup").expect("clustered head slot");
    click_slot_visual(&mut h, slot);
    assert!(widget_ref(&h).inspector_open());
    assert_contains_text(h.window(), "Cross-source coverage");
    assert_contains_text(h.window(), "First reported");
    assert_contains_text(h.window(), "+2.5s");

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    h.click_node(filter_btn);
    h.pump_until_idle(20);
    let pop = active_popover_root(&h);
    click_text_in_subtree(&mut h, pop, "Merge duplicate stories");
    assert!(!widget_ref(&h).config_ref().dedup_enabled);
    assert_eq!(widget_ref(&h).engine().matched_count, 2);
}

#[test]
fn dual_popovers_filters_blacklist_and_alerts_watch() {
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
        (1000.0, 720.0),
        Some("acct_1"),
    );
    wait_for_subscription(&mut h, &hub, 1);

    push_news_snapshot(
        &hub,
        vec![
            NewsItemBuilder::new("g1", now.as_i64() - 10_000, "General macro note")
                .kind(NewsKind::General)
                .source(NewsSource::Telegram)
                .channel(Some("MacroDesk"))
                .build(),
            NewsItemBuilder::new("c1", now.as_i64() - 9_000, "Bitcoin ETF flow update")
                .kind(NewsKind::Crypto)
                .source(NewsSource::FinancialJuice)
                .channel(Some("CryptoWire"))
                .build(),
            NewsItemBuilder::new("s1", now.as_i64() - 8_000, "Sponsored giveaway post")
                .kind(NewsKind::Political)
                .source(NewsSource::Telegram)
                .channel(Some("SpamChan"))
                .build(),
        ],
    );
    wait_for_items(&mut h, 3);
    assert_eq!(audio.recorded_cues().len(), 0);
    assert!(h.spy.toasts().is_empty());

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    h.click_node(filter_btn);
    h.pump_until_idle(20);
    let fpop = active_popover_root(&h);

    click_text_in_subtree(&mut h, fpop, "Crypto");
    assert_eq!(
        widget_ref(&h).config_ref().categories,
        CategoryMask::ALL.without(NewsKind::Crypto)
    );
    assert_not_contains_text(h.window(), "Bitcoin ETF flow update");

    click_text_in_subtree(&mut h, fpop, "Crypto");
    click_text_in_subtree(&mut h, fpop, "FinancialJuice");
    assert_eq!(widget_ref(&h).config_ref().sources, SourceMask::TELEGRAM);
    click_text_in_subtree(&mut h, fpop, "FinancialJuice");

    click_text_in_subtree(&mut h, fpop, "All channels");
    h.pump_until_idle(20);
    h.click_text("MacroDesk");
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).config_ref().selected_channels,
        vec![SmolStr::new_static("macrodesk")]
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    assert!(widget_ref(&h).view().expect("view").filter_popover_open());
    let fpop_rect = h.rect_of(fpop);
    h.wheel_px(
        fpop_rect.origin.x.value() + fpop_rect.size.width.value() * 0.5,
        fpop_rect.origin.y.value() + fpop_rect.size.height.value() * 0.5,
        0.0,
        600.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    click_text_in_subtree(&mut h, fpop, "Reset filters");
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);

    let excl_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, fpop)
                && h.window().editor_text(n.id).is_some()
        })
        .expect("excluded keyword input")
        .id;
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(excl_input, "sponsored", true);
    }
    h.pump_until_idle(10);
    click_text_in_subtree(&mut h, fpop, "Add");
    assert_eq!(
        widget_ref(&h).config_ref().excluded_keywords,
        vec![SmolStr::new_static("sponsored")]
    );
    assert_eq!(h.window().editor_text(excl_input).as_deref(), Some(""));
    assert_not_contains_text(h.window(), "Sponsored giveaway post");

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    let c1_slot = find_slot_for_wire(&h, "c1").expect("c1 slot");
    right_click_slot(&mut h, c1_slot);
    h.click_text("Block this channel");
    h.pump_until_idle(30);
    assert!(
        widget_ref(&h)
            .config_ref()
            .blocked_channels
            .contains(&SmolStr::new_static("cryptowire"))
    );
    assert_not_contains_text(h.window(), "Bitcoin ETF flow update");

    h.click_node(filter_btn);
    h.pump_until_idle(20);
    let fpop2 = active_popover_root(&h);
    let fpop2_rect = h.rect_of(fpop2);
    h.wheel_px(
        fpop2_rect.origin.x.value() + fpop2_rect.size.width.value() * 0.5,
        fpop2_rect.origin.y.value() + fpop2_rect.size.height.value() * 0.5,
        0.0,
        600.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(60);
    click_text_in_subtree(&mut h, fpop2, "Reset filters");
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    let alerts_btn = widget_ref(&h).view().expect("view").alerts_trigger_node();
    h.click_node(alerts_btn);
    h.pump_until_idle(20);
    let apop = active_popover_root(&h);
    click_text_in_subtree(&mut h, apop, "Priority only");
    assert_eq!(
        widget_ref(&h).config_ref().alerts.scope,
        NewsAlertScope::PriorityOnly
    );

    let watch_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, apop)
                && h.window().editor_text(n.id).is_some()
        })
        .expect("watch keyword input")
        .id;
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(watch_input, "fomc", true);
    }
    h.pump_until_idle(10);
    click_text_in_subtree(&mut h, apop, "Add");
    assert_eq!(
        widget_ref(&h).config_ref().watch_keywords,
        vec![SmolStr::new_static("fomc")]
    );
    assert_eq!(h.window().editor_text(watch_input).as_deref(), Some(""));
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    h.spy.clear_toasts();
    audio.clear_recorded_cues();

    push_news_item(
        &hub,
        NewsItemBuilder::new("std_ignored", now.as_i64() + 1_000, "Routine market note").build(),
    );
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .get_by_id("std_ignored")
            .is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.recorded_cues().len(), 0);
    assert_eq!(h.spy.toasts().len(), 0);

    push_news_item(
        &hub,
        NewsItemBuilder::new("prio_1", now.as_i64() + 3_000, "FOMC statement released").build(),
    );
    clock.advance_ms(PRIORITY_COOLDOWN_MS + 2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_NEWS_PRIORITY.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);
    assert!(h.spy.toasts()[0].title.contains("FOMC"));

    h.click_node(alerts_btn);
    h.pump_until_idle(20);
    let apop2 = active_popover_root(&h);
    click_text_in_subtree(&mut h, apop2, "All matching filters");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    h.spy.clear_toasts();
    audio.clear_recorded_cues();
    clock.advance_ms(STANDARD_COOLDOWN_MS + 500);
    for b in 0..3i64 {
        push_news_item(
            &hub,
            NewsItemBuilder::new(
                &format!("burst_{b}"),
                now.as_i64() + 10_000 + b * 100,
                &format!("Coalesced standard story {b}"),
            )
            .build(),
        );
    }
    clock.advance_ms(2_000);
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_NEWS_ALERT.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);
    assert!(h.spy.toasts()[0].detail.is_some());
    assert!(h.spy.toasts()[0].title.contains('3'));
}

#[test]
fn local_ai_translation_ui_locale_skip_bilingual_cancel_and_passive_no_model() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelNotLoaded,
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

    let auto_tr_btn = node_by_a11y_label(&h, "Auto-translate");
    h.click_node(auto_tr_btn);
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

    let tr_badge = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("译"))
        .expect("译 badge")
        .id;
    h.click_node(tr_badge);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).translations().is_showing_original("en_1"));
    h.click_node(tr_badge);
    h.pump_until_idle(20);
    assert!(!widget_ref(&h).translations().is_showing_original("en_1"));

    assert_contains_text(h.window(), "译文");
    assert_contains_text(h.window(), "原文");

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
fn responsive_modes_docked_vs_modal_inspector_urls_keyboard_and_ui_gates() {
    let now = default_now_ms();
    let hub = setup_hub();
    let clock = Arc::new(ManualNewsClock::new(now));
    let audio = make_test_audio_hub();

    let item_urls = NewsItemBuilder::new(
        "u1",
        now.as_i64() - 5_000,
        "Links https://a.example.com/1 https://b.example.com/2 https://c.example.com/3 https://d.example.com/4 https://e.example.com/5 https://f.example.com/6 https://g.example.com/7",
    )
    .title(Some("Multi-link story"))
    .url(Some("https://primary.example.com/0"))
    .build();
    let item_two = NewsItemBuilder::new("u2", now.as_i64() - 10_000, "Second story for arrows")
        .title(Some("Second story"))
        .build();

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
    push_news_snapshot(&hub, vec![item_urls, item_two]);
    wait_for_items(&mut h, 2);

    assert_eq!(
        widget_ref(&h)
            .engine()
            .get_by_id("u1")
            .expect("u1")
            .urls
            .len(),
        MAX_EXTRACTED_URLS
    );

    h.click_text("Headlines");
    h.pump_until_idle(20);
    assert_eq!(
        widget_ref(&h).config_ref().view_mode,
        NewsViewMode::Headlines
    );
    assert_no_visible_text_overlap(h.window());

    h.click_text("Feed");
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).config_ref().view_mode, NewsViewMode::Feed);

    let root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(root, false);
    }
    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_until_idle(10);
    assert_ne!(h.window().focused_node(), Some(root));

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(root, false);
    }
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(20);
    assert!(widget_ref(&h).inspector_open());
    assert!(widget_ref(&h).view().expect("view").docked_inspector_open());
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("u1"));

    h.click_text("https://primary.example.com/0");
    h.pump_until_idle(10);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://primary.example.com/0")]
    );

    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(root, false);
    }
    h.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("u2"));

    h.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    h.pump_until_idle(20);
    assert_eq!(widget_ref(&h).selected_wire_id(), Some("u1"));

    h.resize(560.0, 680.0);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).view().expect("view").modal_inspector_open());
    assert!(!widget_ref(&h).view().expect("view").docked_inspector_open());
    assert_no_visible_text_overlap(h.window());

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).inspector_open());
    assert!(!widget_ref(&h).view().expect("view").modal_inspector_open());

    for (w, h_px) in [(320.0, 680.0), (560.0, 680.0), (920.0, 680.0)] {
        h.resize(w, h_px);
        h.pump_until_idle(20);
        assert_no_visible_text_overlap(h.window());
    }

    h.run_standard_ui_gates();
}

#[test]
fn explicit_non_goals_enforced() {
    assert_eq!(NewsWidget::DESCRIPTOR.instrument_role, InstrumentRole::None);
    assert_eq!(NewsWidget::DESCRIPTOR.icon, IconName::Bell);
    assert_eq!(
        NewsWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.news")
    );

    let legacy_v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: r#"{"sound":false}"#.to_owned(),
    };
    assert!(legacy_v1.decode::<NewsConfig>().is_none());
    let decoded_v2 = decode_or_default::<NewsConfig>(Some(legacy_v1));
    assert_eq!(decoded_v2, NewsConfig::default());
    assert_eq!(
        NewsConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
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

    let slot = find_slot_for_wire(&h, "ng1").expect("ng1 slot");
    click_slot_visual(&mut h, slot);
    let slot_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(slot)
        .expect("slot root");
    let bm_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, slot_root)
                && n.a11y_label.as_deref() == Some("bookmark")
        })
        .expect("bookmark btn")
        .id;
    h.click_node(bm_node);
    h.pump_until_idle(20);
    assert!(widget_ref(&h).engine().is_bookmarked("ng1"));

    let encoded = VersionedWidgetConfig::encode(&widget_ref(&h).config()).expect("encode");
    for forbidden in [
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
            "config JSON leaked non-goal key {forbidden:?}: {}",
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
    assert!(!widget_ref(&h).engine().paused);
    assert!(widget_ref(&h).engine().is_bookmarked("ng1"));
    assert!(h.spy.clipboard().is_empty());
    assert!(h.spy.open_urls().is_empty());
}

#[test]
fn gate2_regressions_long_body_clamp_warm_breaking_and_account_bleed() {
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
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws_main, window, reactive, &h.registry, &h.host)
        );
    }
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    wait_for_subscription(&mut h, &hub, 2);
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
    assert_no_visible_text_overlap(h.window());

    h.resize(320.0, 680.0);
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());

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

    let filter_btn = widget_ref(&h).view().expect("view").filter_trigger_node();
    h.click_node(filter_btn);
    h.pump_until_idle(20);
    let fpop = active_popover_root(&h);
    click_text_in_subtree(&mut h, fpop, "Priority only");
    assert!(widget_ref(&h).config_ref().only_priority);
    assert_contains_text(h.window(), "emergency facility");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let alerts_btn = widget_ref(&h).view().expect("view").alerts_trigger_node();
    h.click_node(alerts_btn);
    h.pump_until_idle(20);
    let apop = active_popover_root(&h);
    click_text_in_subtree(&mut h, apop, "Breaking marker alerts");
    assert!(!widget_ref(&h).config_ref().alerts.breaking_enabled);
    assert_not_contains_text(h.window(), "emergency facility");
    assert!(widget_ref(&h).engine().rows.is_empty());

    click_text_in_subtree(&mut h, apop, "Breaking marker alerts");
    assert!(widget_ref(&h).config_ref().alerts.breaking_enabled);
    assert_contains_text(h.window(), "emergency facility");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    h.click_node(filter_btn);
    h.pump_until_idle(20);
    let fpop2 = active_popover_root(&h);
    click_text_in_subtree(&mut h, fpop2, "Priority only");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);

    let mut deep_snap = make_1k_news(now);
    deep_snap[999] = NewsItemBuilder::new(
        "needle_tail",
        now.as_i64() - 90_000_000,
        "Unique deep tail anchor needle_xyz_999 dispatch",
    )
    .build();
    push_news_snapshot(&hub, deep_snap);
    wait_for_items(&mut h, MAX_SESSION_ITEMS);
    crate::fixtures::wheel_feed_down(&mut h, 14, 240.0);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).scroll_y() > 500.0);

    let search_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && h.window().editor_text(n.id).is_some())
        .expect("search input")
        .id;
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
    crate::fixtures::wheel_feed_down(&mut h, 14, 240.0);
    h.pump_until_idle(60);
    h.click_text("Headlines");
    h.pump_until_idle(60);
    assert!(!h.visible_texts().is_empty());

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
