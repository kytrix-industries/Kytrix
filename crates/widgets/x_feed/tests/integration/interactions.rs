use std::{sync::Arc, time::Duration};

use data_core::{
    download::{BoxFuture, LocalTranslationStatus},
    stream::DataStream,
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog,
        NewsEvent, WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XMedia, XPostsBatch,
        XSelection, XSelectionStatus, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::SessionEntitlements,
};
use smol_str::SmolStr;
use tokio::sync::{Notify, watch};
use ui::{
    controls::feedback::ToastTone,
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contains_text, assert_no_visible_text_overlap, assert_not_contains_text,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_x_feed::{
    clock::{ManualXFeedClock, XFeedClock},
    config::{
        AccountScope, AlertScope, FeedLayoutMode, MediaDisplayMode, TimeDisplayMode,
        WIDGET_CONFIG_SCHEMA_VERSION, XFeedConfig,
    },
    engine::{DialogError, DialogPage},
    sound::{CUE_X_FEED_POST, CUE_X_FEED_PRIORITY},
    view::root::EmptyNoticeKind,
    widget::XFeedWidget,
};

use crate::fixtures::{
    MockLocalTranslator, click_list_node_visual, click_text_in_subtree, default_now_ms,
    encode_png_bytes, entitled_session, find_slot_for_tweet, hover_list_node_visual, is_descendant,
    make_test_audio_hub, make_two_pane_harness, make_x_feed_harness, pane_widget_ref,
    push_live_post, right_click_point, sample_post, sample_post_with_link, sample_profile,
    sample_quote_post, sample_repost, sample_selection, setup_hub, slot_visual_center,
    visual_rect_in_list, wait_until_loaded, widget_ref,
};

fn find_editor_in_subtree(h: &WidgetHarness, root: NodeId) -> Option<NodeId> {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
}

#[test]
fn auth_entitlement_purge_retry_and_account_switch_cleanup() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "alpha", "Alpha Desk");
    let posts = vec![sample_post(
        101,
        now.as_i64() - 5_000,
        1,
        "Initial alpha post",
    )];
    let hub = setup_hub(
        posts,
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    hub.set_entitlements(Some(entitled_session(0)));
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        XFeedConfig::default(),
        (1000.0, 700.0),
        None,
    );
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).view().empty_notice_kind(),
        EmptyNoticeKind::SignedOut
    );
    assert_contains_text(h.window(), "register or log in");
    assert!(widget_ref(&h).engine().is_empty());

    h.set_account(Some("acct_1"));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).view().empty_notice_kind() == EmptyNoticeKind::EntitlementRequired
    });
    assert!(widget_ref(&h).engine().is_empty());
    assert_contains_text(h.window(), "Your current plan");

    h.spy.clear_open_urls();
    h.click_text("Retry");
    h.pump_frames(6, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://account.kytrix.xyz")]
    );

    hub.set_entitlements(Some(entitled_session(10)));
    wait_until_loaded(&mut h);
    assert_contains_text(h.window(), "Initial alpha post");

    let filter_btn = widget_ref(&h).view().toolbar().filter_button_node();
    h.click_node(filter_btn);
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).view().is_filter_popover_open());
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(!widget_ref(&h).view().is_filter_popover_open());

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).manage_dialog().is_some());

    h.set_account(Some("acct_2"));
    h.pump_until(Duration::from_secs(3), |harness| {
        !widget_ref(harness).engine().is_empty()
    });
    assert!(!widget_ref(&h).view().is_filter_popover_open());
    assert!(widget_ref(&h).manage_dialog().is_none());
    assert_eq!(h.window().open_overlay_count(), 0);

    hub.set_entitlements(Some(entitled_session(0)));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).view().empty_notice_kind() == EmptyNoticeKind::EntitlementRequired
    });
    assert!(widget_ref(&h).engine().is_empty());
    assert!(widget_ref(&h).selections().is_none());
    assert!(widget_ref(&h).media_cache().is_empty());
}

#[test]
fn multi_pane_isolation_and_config_roundtrip() {
    let now = default_now_ms();
    let p_macro = sample_profile(10, "macro_desk", "Macro Desk");
    let p_crypto = sample_profile(20, "crypto_alpha", "Crypto Alpha");
    let posts = vec![
        sample_post(201, now.as_i64() - 1_000, 10, "Fed CPI surprise ahead"),
        sample_post(202, now.as_i64() - 2_000, 20, "SOL liquidity surge"),
    ];
    let hub = setup_hub(
        posts,
        vec![p_macro.clone(), p_crypto.clone()],
        vec![
            sample_selection(p_macro, XSelectionStatus::Active),
            sample_selection(p_crypto, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let cfg_left = XFeedConfig {
        account_scope: AccountScope::Selected(vec![10]),
        vip_accounts: vec![10],
        muted_accounts: vec![20],
        highlight_keywords: vec![SmolStr::new_static("CPI")],
        ..XFeedConfig::default()
    };
    let cfg_right = XFeedConfig {
        account_scope: AccountScope::Selected(vec![20]),
        highlight_keywords: vec![SmolStr::new_static("liquidity")],
        layout_mode: FeedLayoutMode::CompactWire,
        ..XFeedConfig::default()
    };

    let (mut h, left_id, right_id) = make_two_pane_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        cfg_left.clone(),
        cfg_right,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !pane_widget_ref(harness, &left_id).engine().is_empty()
            && !pane_widget_ref(harness, &right_id).engine().is_empty()
    });
    h.pump_until_idle(60);

    let left_w = pane_widget_ref(&h, &left_id);
    let right_w = pane_widget_ref(&h, &right_id);
    assert_eq!(left_w.engine().visible_len(), 1);
    assert_eq!(left_w.engine().visible_rows[0].tweet_id, 201);
    assert!(left_w.engine().visible_rows[0].match_info.is_vip);
    assert!(left_w.engine().visible_rows[0].match_info.has_keyword_hit);

    assert_eq!(right_w.engine().visible_len(), 1);
    assert_eq!(right_w.engine().visible_rows[0].tweet_id, 202);
    assert!(!right_w.engine().visible_rows[0].match_info.is_vip);
    assert!(right_w.engine().visible_rows[0].match_info.has_keyword_hit);

    let encoded = VersionedWidgetConfig::encode(&cfg_left).expect("encode v2");
    assert_eq!(encoded.schema_version, WIDGET_CONFIG_SCHEMA_VERSION);
    let decoded: XFeedConfig = encoded.decode().expect("decode v2");
    assert_eq!(decoded, cfg_left);
}

#[test]
fn content_filters_keyword_engine_badge_and_reset() {
    let now = default_now_ms();
    let p_vip = sample_profile(1, "vip_news", "VIP News");
    let p_norm = sample_profile(2, "norm_desk", "Norm Desk");

    let mut media_post = sample_post(301, now.as_i64() - 1_000, 1, "BTC ETF breaking flow");
    media_post.content.media.push(XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/301.png"),
        width: 640,
        height: 480,
    });
    let repost = sample_repost(302, now.as_i64() - 2_000, 2, 3020, 2, "Reposted alpha");
    let quote = sample_quote_post(
        303,
        now.as_i64() - 3_000,
        2,
        "Quote commentary",
        3030,
        1,
        "Original note",
    );
    let spam = sample_post(304, now.as_i64() - 4_000, 2, "Giveaway airdrop spam");

    let hub = setup_hub(
        vec![media_post, repost, quote, spam],
        vec![p_vip.clone(), p_norm.clone()],
        vec![
            sample_selection(p_vip, XSelectionStatus::Active),
            sample_selection(p_norm, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        None,
        XFeedConfig {
            vip_accounts: vec![1],
            ..XFeedConfig::default()
        },
        (1080.0, 740.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_eq!(widget_ref(&h).engine().visible_len(), 4);

    let search_node = widget_ref(&h).view().toolbar().inline_search().text_node();
    h.click_node(search_node);
    h.pump_frames(4, 16.6);
    h.type_text("ETF");
    h.pump_frames(6, 16.6);
    assert_eq!(widget_ref(&h).engine().visible_len(), 1);
    assert_contains_text(h.window(), "BTC ETF breaking flow");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);
    widget_ref(&h).view().toolbar().inline_search().text_node();
    {
        let clear_node = widget_ref(&h).view().toolbar().inline_search().text_node();
        h.click_node(clear_node);
        h.pump_frames(2, 16.6);
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(clear_node, "", true);
    }
    h.pump_frames(6, 16.6);
    assert_eq!(widget_ref(&h).engine().visible_len(), 4);

    let filter_btn = widget_ref(&h).view().toolbar().filter_button_node();
    h.click_node(filter_btn);
    h.pump_frames(6, 16.6);
    let pop = widget_ref(&h)
        .view()
        .active_popup_root()
        .expect("filter pop");

    click_text_in_subtree(&mut h, pop, "Show reposts");
    assert_eq!(widget_ref(&h).engine().visible_len(), 3);

    click_text_in_subtree(&mut h, pop, "Show quote posts");
    assert_eq!(widget_ref(&h).engine().visible_len(), 2);

    click_text_in_subtree(&mut h, pop, "Media only");
    assert_eq!(widget_ref(&h).engine().visible_len(), 1);
    click_text_in_subtree(&mut h, pop, "Media only");

    click_text_in_subtree(&mut h, pop, "VIP only");
    assert_eq!(widget_ref(&h).engine().visible_len(), 1);
    click_text_in_subtree(&mut h, pop, "VIP only");

    let inputs: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
        .collect();
    assert!(inputs.len() >= 2);
    let hl_input = inputs[inputs.len() - 2];
    let dis_input = inputs[inputs.len() - 1];

    h.click_node(hl_input);
    h.pump_frames(2, 16.6);
    h.type_text("ETF");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_frames(6, 16.6);
    assert_eq!(
        widget_ref(&h).config_ref().highlight_keywords,
        vec![SmolStr::new_static("ETF")]
    );

    h.click_node(dis_input);
    h.pump_frames(2, 16.6);
    h.type_text("spam");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_frames(6, 16.6);
    assert_eq!(
        widget_ref(&h).config_ref().discard_keywords,
        vec![SmolStr::new_static("spam")]
    );
    assert_not_contains_text(h.window(), "Giveaway airdrop spam");

    click_text_in_subtree(&mut h, pop, "Show highlight matches only");
    assert_eq!(widget_ref(&h).engine().visible_len(), 1);
    assert!(widget_ref(&h).config_ref().active_filter_count() >= 5);

    click_text_in_subtree(&mut h, pop, "Reset filters");
    assert_eq!(widget_ref(&h).config_ref().active_filter_count(), 0);
    assert_eq!(widget_ref(&h).engine().visible_len(), 4);
}

#[test]
fn reading_modes_frozen_queue_and_keyboard_shortcuts() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "wire_user", "Wire User");
    let mut posts = Vec::new();
    for i in 1..=25_u64 {
        let mut post = sample_post(
            400 + i,
            now.as_i64() - (30 - i as i64) * 1_000,
            1,
            &format!("Stream item #{i} with enough detail to wrap onto multiple lines"),
        );
        if i == 25 {
            post.content.media.push(XMedia::Image {
                image_url: SmolStr::new_static("https://pbs.twimg.com/media/425.png"),
                width: 800,
                height: 600,
            });
        }
        posts.push(post);
    }
    let hub = setup_hub(
        posts,
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        XFeedConfig::default(),
        (1000.0, 620.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_eq!(
        widget_ref(&h).config_ref().layout_mode,
        FeedLayoutMode::Card
    );

    let view_btn = widget_ref(&h).view().toolbar().view_button_node();
    h.click_node(view_btn);
    h.pump_frames(6, 16.6);
    let vpop = widget_ref(&h).view().active_popup_root().expect("view pop");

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

    click_text_in_subtree(&mut h, vpop, "Collapsed");
    assert_eq!(
        widget_ref(&h).config_ref().media_display,
        MediaDisplayMode::Collapsed
    );
    assert_contains_text(h.window(), "1 photos");

    click_text_in_subtree(&mut h, vpop, "Absolute");
    assert_eq!(
        widget_ref(&h).config_ref().time_display,
        TimeDisplayMode::Absolute
    );
    assert_contains_text(h.window(), "2025-06-");
    click_text_in_subtree(&mut h, vpop, "Relative");
    assert_eq!(
        widget_ref(&h).config_ref().time_display,
        TimeDisplayMode::Relative
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);

    let stage = widget_ref(&h).view().list_stage();
    let stage_r = h.rect_of(stage);
    h.wheel_px(
        stage_r.origin.x.value() + stage_r.size.width.value() * 0.5,
        stage_r.origin.y.value() + stage_r.size.height.value() * 0.5,
        0.0,
        240.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(180);
    assert!(widget_ref(&h).is_frozen());
    let before_len = widget_ref(&h).engine().visible_len();

    push_live_post(
        &hub,
        sample_post(999, now.as_i64() + 1_000, 1, "Live while scrolled"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().pending_unread.total == 1
    });
    assert_eq!(widget_ref(&h).engine().visible_len(), before_len);
    assert!(widget_ref(&h).view().jump_pill_visible());

    let pill = widget_ref(&h).view().jump_pill_node();
    h.click_node(pill);
    h.pump_until_idle(180);
    assert_eq!(widget_ref(&h).view().scroll_y(), 0.0);
    assert!(!widget_ref(&h).view().jump_pill_visible());
    assert_eq!(widget_ref(&h).engine().visible_len(), before_len + 1);
    assert_contains_text(h.window(), "Live while scrolled");

    h.click_node(stage);
    h.pump_frames(4, 16.6);
    h.key_tap(KeyCode::Space, Modifiers::empty());
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).paused());
    assert_contains_text(h.window(), "Stream paused");

    h.key_tap(KeyCode::Space, Modifiers::empty());
    h.pump_frames(6, 16.6);
    assert!(!widget_ref(&h).paused());

    h.key_tap(KeyCode::KeyJ, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).view().selected_row_idx(), Some(1));
    h.key_tap(KeyCode::KeyK, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).view().selected_row_idx(), Some(0));

    h.spy.clear_open_urls();
    h.key_tap(KeyCode::KeyO, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/wire_user/status/999")]
    );

    h.spy.clear_clipboard();
    h.key_tap(KeyCode::KeyC, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("Live while scrolled")]
    );

    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_frames(4, 16.6);
    let search_text = widget_ref(&h).view().toolbar().inline_search().text_node();
    assert_eq!(h.window().focused_node(), Some(search_text));

    h.type_text("j");
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).view().selected_row_idx(), Some(0));
    assert!(!widget_ref(&h).paused());
}

#[test]
fn dual_audio_cues_alert_scopes_burst_coalescing_and_silent_history() {
    let now = default_now_ms();
    let p_norm = sample_profile(1, "norm_u", "Normal U");
    let p_vip = sample_profile(2, "vip_u", "VIP U");
    let hub = setup_hub(
        vec![sample_post(
            500,
            now.as_i64() - 10_000,
            1,
            "Initial snapshot",
        )],
        vec![p_norm.clone(), p_vip.clone()],
        vec![
            sample_selection(p_norm, XSelectionStatus::Active),
            sample_selection(p_vip, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let mut cfg = XFeedConfig {
        vip_accounts: vec![2],
        highlight_keywords: vec![SmolStr::new_static("urgent")],
        ..XFeedConfig::default()
    };
    cfg.alerts.scope = AlertScope::AllMatched;

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        None,
        cfg,
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert!(audio.recorded_cues().is_empty());
    assert!(h.spy.toasts().is_empty());

    clock.advance_ms(1_000);
    push_live_post(
        &hub,
        sample_post(501, now.as_i64() + 1_000, 1, "Normal live post"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Normal live post"))
    });
    assert_eq!(audio.recorded_cues(), vec![CUE_X_FEED_POST.as_str()]);
    assert_eq!(h.spy.toasts().len(), 1);
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Info);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(200);
    push_live_post(
        &hub,
        sample_post(502, now.as_i64() + 1_200, 1, "Burst A"),
        Vec::new(),
    );
    push_live_post(
        &hub,
        sample_post(503, now.as_i64() + 1_300, 2, "Burst VIP urgent"),
        Vec::new(),
    );
    push_live_post(
        &hub,
        sample_post(504, now.as_i64() + 1_400, 1, "Burst B"),
        Vec::new(),
    );
    std::thread::sleep(Duration::from_millis(30));
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Burst B"))
    });
    assert_eq!(audio.recorded_cues(), vec![CUE_X_FEED_PRIORITY.as_str()]);
    assert_eq!(h.spy.toasts().len(), 1);
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Warning);
    assert!(h.spy.toasts()[0].title.contains("vip_u"));
    assert!(h.spy.toasts()[0].title.contains('2'));

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    {
        let mut st = hub.state.write();
        st.x_posts = Ok(XPostsBatch {
            posts: vec![sample_post(505, now.as_i64() + 2_000, 2, "Gap resync VIP")],
            profiles: Vec::new(),
        });
        for prod in &st.x_producers {
            prod.mark_gap();
        }
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Gap resync VIP"))
    });
    assert!(audio.recorded_cues().is_empty());
    assert!(h.spy.toasts().is_empty());
}

#[test]
fn click_semantics_lightbox_hover_card_and_context_menu() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "media_author", "Media Author");

    let mut photo_post = sample_post_with_link(
        601,
        now.as_i64() - 1_000,
        1,
        "Look at chart ",
        "https://example.com/report",
        "https://example.com/report",
    );
    photo_post.content.media = vec![
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/media/p1.png"),
            width: 800,
            height: 600,
        },
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/media/p2.png"),
            width: 1024,
            height: 768,
        },
    ];

    let mut video_post = sample_post(602, now.as_i64() - 2_000, 1, "Video update");
    video_post.content.media = vec![XMedia::Video {
        playback_url: SmolStr::new_static("https://video.twimg.com/clip.mp4"),
        thumbnail_url: SmolStr::new_static("https://pbs.twimg.com/media/vthumb.png"),
        width: 1280,
        height: 720,
    }];

    let mut gif_post = sample_post(603, now.as_i64() - 3_000, 1, "Gif reaction");
    gif_post.content.media = vec![XMedia::Gif {
        animation_url: SmolStr::new_static("https://video.twimg.com/anim.mp4"),
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/gif_poster.png"),
        width: 480,
        height: 360,
    }];

    let mut fail_post = sample_post(604, now.as_i64() - 4_000, 1, "Broken media post");
    fail_post.content.media = vec![XMedia::Image {
        image_url: SmolStr::new_static("https://pbs.twimg.com/media/retry_me.png"),
        width: 600,
        height: 400,
    }];

    let hub = setup_hub(
        vec![photo_post, video_post, gif_post, fail_post],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    {
        let png = encode_png_bytes(16, 16, [40, 120, 220, 255]);
        let mut st = hub.state.write();
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/profile/1.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/p1.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/p2.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/vthumb.png"),
            png.clone(),
        );
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/gif_poster.png"),
            png,
        );
    }

    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let tr = Arc::new(MockLocalTranslator::new(LocalTranslationStatus::Ready));

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        Some(tr),
        XFeedConfig::default(),
        (1000.0, 960.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness.visible_texts().iter().any(|t| t.contains("Retry"))
    });

    let slot_601 = find_slot_for_tweet(&h, 601).expect("slot 601");
    let body_601 = widget_ref(&h).view().slot_pool().slots()[slot_601].body_node();
    let (bx, by, _bw, bh) = visual_rect_in_list(&h, body_601);
    h.spy.clear_open_urls();
    h.click(bx + 130.0, by + bh * 0.5);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://example.com/report")]
    );

    h.spy.clear_open_urls();
    let (sx, sy) = slot_visual_center(&h, slot_601);
    h.click(sx, sy - 10.0);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/media_author/status/601")]
    );

    let tile0 = widget_ref(&h).view().slot_pool().slots()[slot_601].media_tile_nodes()[0];
    click_list_node_visual(&mut h, tile0);
    let lb = widget_ref(&h).lightbox().expect("lightbox open");
    assert_eq!(lb.index(), 0);
    assert_eq!(lb.count(), 2);
    assert_contains_text(h.window(), "1 / 2");
    assert_contains_text(h.window(), "800 × 600");

    let next_btn = lb.next_button_node();
    h.click_node(next_btn);
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").index(), 1);
    assert_contains_text(h.window(), "2 / 2");

    h.key_tap(KeyCode::ArrowLeft, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(widget_ref(&h).lightbox().expect("lb").index(), 0);

    h.spy.clear_clipboard();
    let copy_btn = widget_ref(&h)
        .lightbox()
        .expect("lb")
        .copy_url_button_node();
    h.click_node(copy_btn);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("https://pbs.twimg.com/media/p1.png")]
    );

    h.spy.clear_open_urls();
    let orig_btn = widget_ref(&h)
        .lightbox()
        .expect("lb")
        .open_original_button_node();
    h.click_node(orig_btn);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://pbs.twimg.com/media/p1.png")]
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);
    assert!(widget_ref(&h).lightbox().is_none());

    let slot_602 = find_slot_for_tweet(&h, 602).expect("slot 602");
    let v_tile = widget_ref(&h).view().slot_pool().slots()[slot_602].media_tile_nodes()[0];
    h.spy.clear_open_urls();
    click_list_node_visual(&mut h, v_tile);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://video.twimg.com/clip.mp4")]
    );

    let slot_603 = find_slot_for_tweet(&h, 603).expect("slot 603");
    let g_tile = widget_ref(&h).view().slot_pool().slots()[slot_603].media_tile_nodes()[0];
    click_list_node_visual(&mut h, g_tile);
    let open_gif = widget_ref(&h)
        .lightbox()
        .expect("gif lb")
        .open_gif_button_node();
    h.spy.clear_open_urls();
    h.click_node(open_gif);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://video.twimg.com/anim.mp4")]
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(6, 16.6);

    hub.state.write().media.insert(
        SmolStr::new_static("https://pbs.twimg.com/media/retry_me.png"),
        encode_png_bytes(16, 16, [0, 200, 100, 255]),
    );
    let slot_604 = find_slot_for_tweet(&h, 604).expect("slot 604");
    let retry_btn = widget_ref(&h).view().slot_pool().slots()[slot_604].media_retry_nodes()[0];
    click_list_node_visual(&mut h, retry_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .media_cache()
                .get("https://pbs.twimg.com/media/retry_me.png"),
            Some(widget_x_feed::media::MediaEntry::Ready { .. })
        )
    });

    let avatar_node = widget_ref(&h).view().slot_pool().slots()[slot_601].avatar_wrap();
    hover_list_node_visual(&mut h, avatar_node);
    assert!(widget_ref(&h).view().hover_card().is_visible());
    assert_contains_text(h.window(), "12,600 followers · 251 following");
    h.hover(4.0, 4.0);
    h.pump_frames(4, 16.6);

    right_click_point(&mut h, sx, sy);
    let cm = widget_ref(&h).view().active_popup_root().expect("ctx menu");
    h.spy.clear_clipboard();
    click_text_in_subtree(&mut h, cm, "Copy @handle");
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static("@media_author")]
    );

    right_click_point(&mut h, sx, sy);
    let cm2 = widget_ref(&h)
        .view()
        .active_popup_root()
        .expect("ctx menu 2");
    click_text_in_subtree(&mut h, cm2, "Mark as VIP");
    assert!(widget_ref(&h).config_ref().is_vip(1));
}

#[test]
fn local_ai_translation_availability_bilingual_cache_and_retry() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "global_fx", "Global FX");
    let posts = vec![
        sample_post(701, now.as_i64() - 1_000, 1, "比特币突破十万美元大关"),
        sample_post(
            702,
            now.as_i64() - 2_000,
            1,
            "Federal Reserve holds interest rates steady today",
        ),
    ];
    let hub = setup_hub(
        posts,
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslator::new(
        LocalTranslationStatus::ModelNotLoaded,
    ));

    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        Some(Arc::clone(&translator) as Arc<dyn data_core::download::LocalTranslationService>),
        XFeedConfig::default(),
        (1000.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let view_btn = widget_ref(&h).view().toolbar().view_button_node();
    h.click_node(view_btn);
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "Load a translation model");
    let vpop = widget_ref(&h).view().active_popup_root().expect("vpop");
    click_text_in_subtree(&mut h, vpop, "Auto-translate");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(translator.call_count(), 0);

    translator.set_availability(LocalTranslationStatus::Loading);
    h.pump_frames(6, 16.6);
    assert_eq!(translator.call_count(), 0);

    translator.set_availability(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("[en] 比特币突破十万美元大关"))
    });
    assert_eq!(translator.call_count(), 1);
    assert_not_contains_text(h.window(), "[en] Federal Reserve");

    let slot_701 = find_slot_for_tweet(&h, 701).expect("slot 701");
    let slot_root = widget_ref(&h).view().slot_pool().slots()[slot_701].root();
    click_text_in_subtree(&mut h, slot_root, "Show original");
    assert_not_contains_text(h.window(), "[en] 比特币突破十万美元大关");
    click_text_in_subtree(&mut h, slot_root, "Show translation");
    assert_contains_text(h.window(), "[en] 比特币突破十万美元大关");
    assert_eq!(translator.call_count(), 1);

    translator
        .fail_next
        .store(true, std::sync::atomic::Ordering::Release);
    h.set_language(Locale::ZhCn);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("mock translation error"))
    });
    translator
        .fail_next
        .store(false, std::sync::atomic::Ordering::Release);
    let slot_702 = find_slot_for_tweet(&h, 702).expect("slot 702");
    let slot_702_root = widget_ref(&h).view().slot_pool().slots()[slot_702].root();
    click_text_in_subtree(&mut h, slot_702_root, "重试");
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("[zh] Federal Reserve"))
    });
}

#[test]
fn manage_accounts_dialog_resolve_seq_quota_and_confirm_delete() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "acct_one", "Account One");
    let p2 = sample_profile(2, "acct_two", "Account Two");
    let p3 = sample_profile(3, "acct_three", "Account Three");

    let hub = setup_hub(
        vec![sample_post(801, now.as_i64() - 1_000, 1, "Initial post")],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    hub.set_entitlements(Some(entitled_session(2)));
    {
        let mut st = hub.state.write();
        st.x_resolved_profiles
            .insert(SmolStr::new_static("acct_two"), Ok(p2));
        st.x_resolved_profiles
            .insert(SmolStr::new_static("acct_three"), Ok(p3));
    }

    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig {
            account_scope: AccountScope::Selected(vec![1]),
            vip_accounts: vec![1],
            ..XFeedConfig::default()
        },
        (1000.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_frames(6, 16.6);
    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();

    let search_txt = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(search_txt);
    h.pump_frames(4, 16.6);
    h.type_text("acct");
    h.pump_frames(6, 16.6);
    assert_eq!(h.window().focused_node(), Some(search_txt));

    let clear_ed = find_editor_in_subtree(&h, dlg_panel).expect("editor");
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        win.set_editor_text_undoable(clear_ed, "", true);
    }
    h.pump_frames(4, 16.6);

    click_text_in_subtree(&mut h, dlg_panel, "Add new account");
    assert_eq!(
        widget_ref(&h).manage_dialog().expect("dlg").page(),
        DialogPage::Add
    );

    let add_search_txt = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(add_search_txt);
    h.pump_frames(2, 16.6);
    h.type_text("https://x.com/acct_two");
    h.pump_frames(4, 16.6);
    assert!(hub.state.read().x_resolve_requests.is_empty());

    let resolve_btn = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .resolve_button_node();
    h.click_node(resolve_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Account Two"))
    });
    assert_eq!(
        hub.state.read().x_resolve_requests.as_slice(),
        &[SmolStr::new_static("acct_two")]
    );
    assert_contains_text(h.window(), "Researcher and macro analyst #2");
    assert_contains_text(h.window(), "12,700 followers · 252 following");

    {
        let ctx_w = h
            .manager
            .stage_mut()
            .pane_widget_mut::<XFeedWidget>(&h.primary_pane)
            .expect("mut widget");
        let dlg = ctx_w.manage_dialog_mut().expect("dlg");
        let cur_seq = dlg.resolve_seq();
        assert!(cur_seq >= 1);
        dlg.apply_resolve_result(cur_seq - 1, Err(DialogError::StreamUnavailable));
    }
    assert_contains_text(h.window(), "Account Two");

    let add_btn = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .first_row_add_button_node()
        .expect("add btn");
    h.click_node(add_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .selections()
            .is_some_and(|s| s.len() == 2)
    });
    assert!(widget_ref(&h).manage_dialog().is_some());
    assert_contains_text(h.window(), "quota is full");

    h.spy.clear_open_urls();
    let plans_btn = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .view_plans_button_node();
    h.click_node(plans_btn);
    h.pump_frames(4, 16.6);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://account.kytrix.xyz")]
    );

    let monitored_tab = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dlg_panel)
                && n.a11y_role == Some(accesskit::Role::Tab)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Monitored X accounts"))
        })
        .expect("monitored tab");
    h.click(
        monitored_tab.x + monitored_tab.width * 0.5,
        monitored_tab.y + monitored_tab.height * 0.5,
    );
    h.pump_frames(6, 16.6);
    let del_btn = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .first_row_delete_button_node()
        .expect("del btn");
    h.click_node(del_btn);
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "This will use 1 account swap");
    let confirm_panel = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .confirm_modal()
        .expect("confirm")
        .panel();
    click_text_in_subtree(&mut h, confirm_panel, "Cancel");
    assert_eq!(widget_ref(&h).selections().expect("sel").len(), 2);

    let del_btn2 = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .first_row_delete_button_node()
        .expect("del btn");
    h.click_node(del_btn2);
    h.pump_frames(6, 16.6);
    let confirm_panel2 = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .confirm_modal()
        .expect("confirm 2")
        .panel();
    let remove_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, confirm_panel2)
                && n.text.as_deref() == Some("Remove")
        })
        .expect("Remove button");
    h.click(
        remove_btn.x + remove_btn.width * 0.5,
        remove_btn.y + remove_btn.height * 0.5,
    );
    h.pump_frames(6, 16.6);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .selections()
            .is_some_and(|s| s.len() == 1)
    });
    assert!(widget_ref(&h).config_ref().account_scope.is_all());
    assert!(widget_ref(&h).config_ref().vip_accounts.is_empty());
}

#[test]
fn warm_dehydrate_hydrate_and_standard_ui_gates() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "warm_user", "Warm User");
    let mut posts = Vec::new();
    for i in 1..=20_u64 {
        posts.push(sample_post(
            900 + i,
            now.as_i64() - (25 - i as i64) * 1_000,
            1,
            &format!("Warm persistence check post #{i}"),
        ));
    }
    let hub = setup_hub(
        posts,
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let ws1_id = WorkspaceId::generate();
    let ws2_id = WorkspaceId::generate();
    let pid1 = PaneId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws1_id.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws1_id.clone(),
                name: SmolStr::new_static("WsOne"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pid1.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
                            config: Some(
                                VersionedWidgetConfig::encode(&XFeedConfig::default())
                                    .expect("enc"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws2_id.clone(),
                name: SmolStr::new_static("WsTwo"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec::empty(),
                },
            },
        ],
        widget_defaults: Default::default(),
    };
    let mut reg = WidgetRegistry::new();
    reg.register_widget::<XFeedWidget>().expect("reg");
    let hub_s = Arc::clone(&hub);
    let clk_s = Arc::clone(&clock);
    let aud_s = Arc::clone(&audio);
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        reg,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_s) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub_s) as Arc<dyn MediaStore>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clk_s) as Arc<dyn XFeedClock>);
            services.insert(aud_s);
        },
    );
    wait_until_loaded(&mut h);

    h.run_standard_ui_gates();
    for &(w, height) in &[(1280.0, 800.0), (420.0, 680.0), (340.0, 680.0)] {
        h.resize(w, height);
        h.pump_until_idle(180);
        assert_no_visible_text_overlap(h.window());
    }
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(180);
    assert_no_visible_text_overlap(h.window());
    h.set_language(Locale::En);
    h.resize(1280.0, 800.0);
    h.pump_until_idle(180);

    let stage = widget_ref(&h).view().list_stage();
    let sr = h.rect_of(stage);
    h.wheel_px(
        sr.origin.x.value() + sr.size.width.value() * 0.5,
        sr.origin.y.value() + sr.size.height.value() * 0.5,
        0.0,
        140.0,
        Modifiers::empty(),
    );
    h.pump_until_idle(180);
    let saved_scroll = widget_ref(&h).view().scroll_y();
    assert!(saved_scroll > 50.0);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();

    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws2_id, win, reactive, &h.registry, &h.host)
        );
    }
    h.pump_frames(6, 16.6);
    {
        let (win, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&ws1_id, win, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(60);

    let restored = pane_widget_ref(&h, &pid1);
    assert_eq!(restored.engine().len(), 20);
    assert!((restored.view().scroll_y() - saved_scroll).abs() < 1.0);
    assert!(audio.recorded_cues().is_empty());
    assert!(h.spy.toasts().is_empty());
}

#[test]
fn frozen_500_wraparound_while_scrolled_to_bottom_does_not_panic() {
    let now = default_now_ms();
    let (posts, profiles) = crate::fixtures::make_500_posts(now.as_i64());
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
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    for chunk in 0..40_u64 {
        for j in 1..=10_u64 {
            let i = chunk * 10 + j;
            let t = clock.advance_ms(10);
            push_live_post(
                &hub,
                sample_post(
                    50_000 + i,
                    t.as_i64(),
                    (i % 12) + 1,
                    &format!("Fill post #{i}"),
                ),
                Vec::new(),
            );
        }
        let target = 100 + ((chunk + 1) * 10) as usize;
        h.pump_until(Duration::from_secs(3), |harness| {
            widget_ref(harness).engine().len() == target
        });
    }
    assert_eq!(widget_ref(&h).engine().visible_len(), 500);

    let stage = widget_ref(&h).view().list_stage();
    let sr = h.rect_of(stage);
    for _ in 0..80 {
        h.wheel_px(
            sr.origin.x.value() + sr.size.width.value() * 0.5,
            sr.origin.y.value() + sr.size.height.value() * 0.5,
            0.0,
            2_000.0,
            Modifiers::empty(),
        );
    }
    h.pump_until_idle(60);
    assert!(widget_ref(&h).is_frozen());

    let t = clock.advance_ms(1_000);
    push_live_post(
        &hub,
        sample_post(99_001, t.as_i64(), 1, "Wraparound post 501"),
        Vec::new(),
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().pending_unread.total == 1
    });

    assert_eq!(
        widget_ref(&h).engine().visible_len(),
        widget_ref(&h).engine().height_table.row_heights.len(),
        "visible_rows and height_table desynced after frozen 500 wraparound"
    );

    h.wheel_px(
        sr.origin.x.value() + sr.size.width.value() * 0.5,
        sr.origin.y.value() + sr.size.height.value() * 0.5,
        0.0,
        -220.0,
        Modifiers::empty(),
    );
    h.pump_frames(6, 16.6);
}

#[test]
fn quote_highlight_updates_when_keyword_added_on_bound_slot() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "quoter", "Quoter");
    let q_post = sample_quote_post(
        101,
        now.as_i64() - 1_000,
        1,
        "Commentary",
        100,
        1,
        "Ethereum ETF momentum",
    );
    let hub = setup_hub(
        vec![q_post],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let q_body = widget_ref(&h).view().slot_pool().slots()[0].quote_body_node();
    let before_spans = h
        .window()
        .text_content(q_body)
        .expect("quote text_content")
        .spans
        .len();
    assert_eq!(before_spans, 0);

    let filter_btn = widget_ref(&h).view().toolbar().filter_button_node();
    h.click_node(filter_btn);
    h.pump_frames(6, 16.6);
    let pop = widget_ref(&h).view().active_popup_root().expect("pop");
    let inputs: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, pop)
                && h.window().editor_text(n.id).is_some()
        })
        .map(|n| n.id)
        .collect();
    let hl_input = inputs[inputs.len() - 2];
    h.click_node(hl_input);
    h.pump_frames(2, 16.6);
    h.type_text("Ethereum");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_frames(6, 16.6);

    let after_spans = h
        .window()
        .text_content(q_body)
        .expect("quote text_content")
        .spans
        .len();
    assert!(after_spans > 0);
}

#[test]
fn compact_wire_empty_body_rebind_clears_previous_wire_text() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "wire_empty", "Wire Empty");
    let first = sample_post(201, now.as_i64() - 1_000, 1, "Previous wire body text");
    let hub = setup_hub(
        vec![first],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        audio,
        None,
        XFeedConfig {
            layout_mode: FeedLayoutMode::CompactWire,
            ..XFeedConfig::default()
        },
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_contains_text(h.window(), "Previous wire body text");

    let t = clock.advance_ms(1_000);
    let empty_body_quote = sample_quote_post(202, t.as_i64(), 1, "", 200, 1, "Quoted only");
    push_live_post(&hub, empty_body_quote, Vec::new());
    h.pump_until(Duration::from_secs(3), |harness| {
        find_slot_for_tweet(harness, 202).is_some()
    });

    let slot_202 = find_slot_for_tweet(&h, 202).expect("slot 202");
    let wire_body = widget_ref(&h).view().slot_pool().slots()[slot_202].wire_body_node();
    let dom = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == wire_body)
        .expect("wire_body");
    assert!(
        !dom.visible || dom.text.as_deref().unwrap_or("").is_empty(),
        "stale wire_body text remained: visible={} text={:?}",
        dom.visible,
        dom.text
    );
}

#[test]
fn repost_wrapping_quote_missing_profiles_and_unsafe_urls_stay_safe() {
    let now = default_now_ms();
    let p_sel = sample_profile(1, "watcher", "Watcher");
    let repost_with_quote = kytrix_model::domains::XPost {
        content: kytrix_model::domains::XPostContent {
            post_id: 7001,
            timestamp_ms: crate::fixtures::ts(now.as_i64() + 5_000),
            x_user_id: 901,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        edit_root_id: 7001,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: Some(kytrix_model::domains::XPostReference::Repost(
            kytrix_model::domains::XRepostedPost {
                content: kytrix_model::domains::XPostContent {
                    post_id: 7002,
                    timestamp_ms: crate::fixtures::ts(now.as_i64() + 4_000),
                    x_user_id: 902,
                    text_segments: vec![
                        kytrix_model::domains::XTextSegment {
                            text: SmolStr::new_static("Check "),
                            url: None,
                        },
                        kytrix_model::domains::XTextSegment {
                            text: SmolStr::new_static("bad-link"),
                            url: Some(SmolStr::new_static("javascript:alert(1)")),
                        },
                    ],
                    media: vec![XMedia::Video {
                        playback_url: SmolStr::new_static("javascript:alert(2)"),
                        thumbnail_url: SmolStr::new_static("data:text/html,<script>1</script>"),
                        width: 640,
                        height: 360,
                    }],
                },
                quote: Some(kytrix_model::domains::XPostContent {
                    post_id: 7003,
                    timestamp_ms: crate::fixtures::ts(now.as_i64() + 3_000),
                    x_user_id: 903,
                    text_segments: vec![kytrix_model::domains::XTextSegment {
                        text: SmolStr::new_static("Quoted file "),
                        url: Some(SmolStr::new_static("file:///etc/passwd")),
                    }],
                    media: Vec::new(),
                }),
            },
        )),
    };

    let hub = setup_hub(
        vec![repost_with_quote],
        Vec::new(),
        vec![sample_selection(p_sel, XSelectionStatus::Active)],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);
    assert_contains_text(h.window(), "@902");
    assert_contains_text(h.window(), "@903");
    assert_contains_text(h.window(), "0s ago");

    let body_node = widget_ref(&h).view().slot_pool().slots()[0].body_node();
    let v_tile = widget_ref(&h).view().slot_pool().slots()[0].media_tile_nodes()[0];
    let (bx, by, _bw, bh) = visual_rect_in_list(&h, body_node);
    h.spy.clear_open_urls();
    h.click(bx + 60.0, by + bh * 0.5);
    h.pump_frames(4, 16.6);
    assert!(
        h.spy
            .open_urls()
            .iter()
            .all(|u| u.starts_with("https://x.com/"))
    );

    h.spy.clear_open_urls();
    click_list_node_visual(&mut h, v_tile);
    assert!(h.spy.open_urls().is_empty());
    if let Some(lb) = widget_ref(&h).lightbox() {
        let orig_btn = lb.open_original_button_node();
        h.click_node(orig_btn);
        h.pump_frames(4, 16.6);
        assert!(h.spy.open_urls().is_empty());
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_frames(4, 16.6);
    }
}

#[test]
fn translation_resolving_for_two_rows_above_scroll_accumulates_delta_and_guards_lang_switch() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "tr1", "Translator 1");
    let p2 = sample_profile(2, "tr2", "Translator 2");
    let mut posts = Vec::new();
    posts.push(sample_post(
        8001,
        now.as_i64() + 20_000,
        1,
        "日本語のニュース記事です。非常に長い文章で複数行に折り返されます。",
    ));
    posts.push(kytrix_model::domains::XPost {
        content: kytrix_model::domains::XPostContent {
            post_id: 8002,
            timestamp_ms: crate::fixtures::ts(now.as_i64() + 19_000),
            x_user_id: 2,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        edit_root_id: 8002,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: Some(kytrix_model::domains::XPostReference::Repost(
            kytrix_model::domains::XRepostedPost {
                content: kytrix_model::domains::XPostContent {
                    post_id: 8001,
                    timestamp_ms: crate::fixtures::ts(now.as_i64() + 18_000),
                    x_user_id: 1,
                    text_segments: crate::fixtures::plain_segments(
                        "日本語のニュース記事です。非常に長い文章で複数行に折り返されます。",
                    ),
                    media: Vec::new(),
                },
                quote: None,
            },
        )),
    });
    for i in 1..=20_u64 {
        posts.push(sample_post(
            8100 + i,
            now.as_i64() - i as i64 * 1_000,
            1,
            &format!("English post #{i} with enough text for scrolling"),
        ));
    }

    let hub = setup_hub(
        posts,
        vec![p1.clone(), p2.clone()],
        vec![
            sample_selection(p1, XSelectionStatus::Active),
            sample_selection(p2, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let tr = Arc::new(MockLocalTranslator::new(LocalTranslationStatus::Ready));
    tr.delay_ms.store(60, std::sync::atomic::Ordering::Release);

    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        Some(Arc::clone(&tr) as Arc<dyn data_core::download::LocalTranslationService>),
        XFeedConfig::default(),
        (1000.0, 600.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let slot0_root = widget_ref(&h).view().slot_pool().slots()[0].root();
    let tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, slot0_root)
                && n.a11y_label.as_deref() == Some("Translate")
        })
        .expect("translate btn");
    h.click(
        tr_btn.x + tr_btn.width * 0.5,
        tr_btn.y + tr_btn.height * 0.5,
    );

    let (sx, sy) = slot_visual_center(&h, 0);
    h.wheel_px(sx, sy, 0.0, 320.0, Modifiers::empty());
    h.pump_until_idle(200);
    let scroll_before = widget_ref(&h).view().scroll_y();
    let before_h0 = widget_ref(&h).engine().height_table.row_heights[0];
    let before_h1 = widget_ref(&h).engine().height_table.row_heights[1];
    assert!(scroll_before > 200.0);

    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .translations()
            .peek_current(8001)
            .is_some_and(|e| {
                matches!(
                    e.status,
                    widget_x_feed::translate::TranslationStatus::Ready { .. }
                )
            })
    });
    let after_h0 = widget_ref(&h).engine().height_table.row_heights[0];
    let after_h1 = widget_ref(&h).engine().height_table.row_heights[1];
    let expected_delta = (after_h0 - before_h0) + (after_h1 - before_h1);
    let scroll_after = widget_ref(&h).view().scroll_y();
    assert!(expected_delta > 40.0);
    assert!(
        (scroll_after - (scroll_before + expected_delta)).abs() < 1.0,
        "scroll_before={scroll_before} scroll_after={scroll_after} expected_delta={expected_delta}"
    );
}

#[test]
fn repost_translation_updates_row_height_and_renders_without_text_overlap() {
    let now = default_now_ms();
    let p_reposter = sample_profile(1, "reposter", "Reposter");
    let p_orig = sample_profile(2, "orig_author", "Original Author");
    let repost = sample_repost(
        9101,
        now.as_i64() - 1_000,
        1,
        9102,
        2,
        "日本語のニュース本文で複数行に折り返され、翻訳後に行数と高さが増えるテスト投稿です。",
    );
    let hub = setup_hub(
        vec![repost],
        vec![p_reposter.clone(), p_orig.clone()],
        vec![
            sample_selection(p_reposter, XSelectionStatus::Active),
            sample_selection(p_orig, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let tr = Arc::new(MockLocalTranslator::new(LocalTranslationStatus::Ready));

    let mut h = make_x_feed_harness(
        hub,
        clock,
        audio,
        Some(Arc::clone(&tr) as Arc<dyn data_core::download::LocalTranslationService>),
        XFeedConfig::default(),
        (1000.0, 680.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let tweet = widget_ref(&h).engine().post(9101).expect("repost 9101");
    assert_eq!(tweet.outer_post_id, 9101);
    assert_eq!(tweet.primary_post_id, 9102);
    assert_ne!(tweet.outer_post_id, tweet.primary_post_id);

    let height_before = widget_ref(&h).engine().height_table.row_heights[0];
    let slot0_root = widget_ref(&h).view().slot_pool().slots()[0].root();
    let tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, slot0_root)
                && n.a11y_label.as_deref() == Some("Translate")
        })
        .expect("translate btn");
    h.click(
        tr_btn.x + tr_btn.width * 0.5,
        tr_btn.y + tr_btn.height * 0.5,
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .translations()
            .peek_current(9102)
            .is_some_and(|e| {
                matches!(
                    e.status,
                    widget_x_feed::translate::TranslationStatus::Ready { .. }
                )
            })
    });
    h.pump_until_idle(60);

    let height_after = widget_ref(&h).engine().height_table.row_heights[0];
    assert!(
        height_after > height_before,
        "expected repost height to grow after translating primary post: before={height_before} after={height_after}"
    );
    assert_contains_text(h.window(), "[en] 日本語のニュース本文");
    h.run_standard_ui_gates();
}

#[test]
fn author_hover_card_status_badges_anchor_stability_and_unmount_cleanup() {
    let now = default_now_ms();
    let p_active = sample_profile(1, "active_u", "Active User");
    let p_paused = sample_profile(2, "paused_u", "Paused User");
    let posts = vec![
        sample_post(302, now.as_i64() - 1_000, 2, "Paused author post"),
        sample_post(301, now.as_i64() - 2_000, 1, "Active author post"),
    ];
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
        hub,
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let empty_ws = {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        h.manager
            .add_workspace("Empty", window, reactive, &h.registry, &h.host)
            .expect("empty workspace")
    };
    h.pump_until_idle(60);
    let empty_nodes = h.dom_nodes().len();

    let feed_ws = h.manager.entries()[0].id.clone();
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&feed_ws, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(60);
    h.primary_pane = h.manager.stage().pane_ids()[0].clone();
    wait_until_loaded(&mut h);

    let hover_root = widget_ref(&h).view().hover_card().root();
    let subtree_texts = |harness: &WidgetHarness| -> Vec<String> {
        harness
            .dom_nodes()
            .into_iter()
            .filter(|n| n.visible && is_descendant(harness.window(), n.id, hover_root))
            .filter_map(|n| n.text)
            .filter(|t| !t.is_empty())
            .collect()
    };

    let s0_av = widget_ref(&h).view().slot_pool().slots()[0].avatar_wrap();
    hover_list_node_visual(&mut h, s0_av);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).view().hover_card().is_visible()
    });
    let t_paused = subtree_texts(&h);
    assert!(
        t_paused.iter().any(|t| t == "Paused (quota)"),
        "expected Paused (quota) status badge, got {t_paused:?}"
    );

    let rect_before = h.visual_rect_of(hover_root);
    click_text_in_subtree(&mut h, hover_root, "Mark as VIP");
    h.pump_until_idle(40);
    assert!(widget_ref(&h).view().hover_card().is_visible());
    assert!(widget_ref(&h).config().vip_accounts.contains(&2));
    let t_vip = subtree_texts(&h);
    assert!(
        t_vip.iter().any(|t| t == "VIP"),
        "expected VIP badge after HoverToggleVip, got {t_vip:?}"
    );
    assert!(
        !t_vip.iter().any(|t| t == "Mark as VIP"),
        "expected Mark as VIP label to toggle after HoverToggleVip, got {t_vip:?}"
    );
    let rect_after = h.visual_rect_of(hover_root);
    assert!(
        (rect_after.origin.x.value() - rect_before.origin.x.value()).abs() <= 1.0
            && (rect_after.origin.y.value() - rect_before.origin.y.value()).abs() <= 1.0,
        "hover card anchor shifted across HoverToggleVip: before={rect_before:?} after={rect_after:?}"
    );

    h.hover(950.0, 20.0);
    h.pump_until(Duration::from_secs(2), |harness| {
        !widget_ref(harness).view().hover_card().is_visible()
    });
    let s1_av = widget_ref(&h).view().slot_pool().slots()[1].avatar_wrap();
    hover_list_node_visual(&mut h, s1_av);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness).view().hover_card().is_visible()
    });
    let t_active = subtree_texts(&h);
    assert!(
        t_active.iter().any(|t| t == "Active"),
        "expected Active status badge, got {t_active:?}"
    );

    assert!(h.dom_nodes().iter().any(|n| n.id == hover_root));
    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .switch_workspace(&empty_ws, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_until_idle(60);
    assert!(
        !h.dom_nodes().iter().any(|n| n.id == hover_root),
        "HoverCard portal node remained in DOM after unmount"
    );
    assert!(
        h.window().node_geometry(hover_root).is_none(),
        "HoverCard portal node still had geometry after unmount"
    );
    assert_eq!(h.dom_nodes().len(), empty_nodes);
}

struct DelayedResolveDataSource {
    inner: Arc<InMemoryKytrixHub>,
    gate: Arc<Notify>,
}

impl KytrixDataSource for DelayedResolveDataSource {
    fn account_portal_url(&self) -> &str {
        self.inner.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.inner.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.inner.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.inner.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.inner.subscribe_economic_calendar()
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.inner.fetch_economic_calendar_range(from, to)
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.inner
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.inner.subscribe_fear_and_greed()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.inner.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.inner.subscribe_market_indices(codes)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.inner.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.inner.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        let inner = Arc::clone(&self.inner);
        let gate = Arc::clone(&self.gate);
        Box::pin(async move {
            gate.notified().await;
            inner.resolve_x_handle(handle_or_url).await
        })
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.inner.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.inner.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.inner.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.inner.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.inner.subscribe_x()
    }
}

fn build_delayed_harness(
    hub: Arc<InMemoryKytrixHub>,
    gate: Arc<Notify>,
    clock: Arc<ManualXFeedClock>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&XFeedConfig::default()).expect("encode config"),
            ),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("XFeedRaceTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let ds = Arc::new(DelayedResolveDataSource {
        inner: Arc::clone(&hub),
        gate,
    });
    let audio = make_test_audio_hub();
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1000.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_1")));
            services.insert::<dyn KytrixDataSource>(ds);
            services.insert::<dyn MediaStore>(hub);
            services.insert::<dyn XFeedClock>(clock);
            services.insert(audio);
        },
    )
}

#[test]
fn updated_in_place_text_changed_evicts_ready_and_failed_translations_for_post_and_repost() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "tr_post", "Post Author");
    let p2 = sample_profile(2, "tr_reposter", "Reposter");
    let p3 = sample_profile(3, "tr_orig", "Orig Author");

    let post_ready = sample_post(9201, now.as_i64() - 1_000, 1, "日本語の初期テキストです");
    let post_failed = sample_post(9202, now.as_i64() - 2_000, 1, "二番目の初期投稿です");
    let repost_ready = sample_repost(
        9203,
        now.as_i64() - 3_000,
        2,
        9204,
        3,
        "リポストされた初期元投稿です",
    );

    let hub = setup_hub(
        vec![post_ready, post_failed, repost_ready],
        vec![p1.clone(), p2.clone(), p3.clone()],
        vec![
            sample_selection(p1, XSelectionStatus::Active),
            sample_selection(p2, XSelectionStatus::Active),
            sample_selection(p3, XSelectionStatus::Active),
        ],
    );
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslator::new(LocalTranslationStatus::Ready));

    let cfg = XFeedConfig {
        auto_translate: false,
        ..XFeedConfig::default()
    };

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        audio,
        Some(Arc::clone(&translator) as Arc<dyn data_core::download::LocalTranslationService>),
        cfg,
        (1000.0, 760.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    for tid in [9201_u64, 9203_u64] {
        let slot_idx = find_slot_for_tweet(&h, tid).expect("slot");
        let slot_root = widget_ref(&h).view().slot_pool().slots()[slot_idx].root();
        let tr_btn = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, slot_root)
                    && n.a11y_label.as_deref() == Some("Translate")
            })
            .expect("translate btn");
        click_list_node_visual(&mut h, tr_btn.id);
    }
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .peek_current(9201)
                .map(|e| &e.status),
            Some(widget_x_feed::translate::TranslationStatus::Ready { .. })
        ) && matches!(
            widget_ref(harness)
                .translations()
                .peek_current(9204)
                .map(|e| &e.status),
            Some(widget_x_feed::translate::TranslationStatus::Ready { .. })
        )
    });

    translator
        .fail_next
        .store(true, std::sync::atomic::Ordering::Release);
    let slot_9202 = find_slot_for_tweet(&h, 9202).expect("slot 9202");
    let slot_9202_root = widget_ref(&h).view().slot_pool().slots()[slot_9202].root();
    let tr_btn_9202 = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, slot_9202_root)
                && n.a11y_label.as_deref() == Some("Translate")
        })
        .expect("translate btn 9202");
    click_list_node_visual(&mut h, tr_btn_9202.id);
    h.pump_until(Duration::from_secs(3), |harness| {
        matches!(
            widget_ref(harness)
                .translations()
                .peek_current(9202)
                .map(|e| &e.status),
            Some(widget_x_feed::translate::TranslationStatus::Failed(_))
        )
    });
    translator
        .fail_next
        .store(false, std::sync::atomic::Ordering::Release);

    let mut stage2_ready = sample_post(9201, now.as_i64() - 1_000, 1, "日本語の更新後テキストです");
    stage2_ready.stage = 2;
    let mut stage2_failed = sample_post(9202, now.as_i64() - 2_000, 1, "二番目の更新後投稿です");
    stage2_failed.stage = 2;
    let mut stage2_repost = sample_repost(
        9203,
        now.as_i64() - 3_000,
        2,
        9204,
        3,
        "リポストされた更新後元投稿です",
    );
    stage2_repost.stage = 2;

    push_live_post(&hub, stage2_ready, Vec::new());
    push_live_post(&hub, stage2_failed, Vec::new());
    push_live_post(&hub, stage2_repost, Vec::new());

    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .engine()
            .post(9201)
            .is_some_and(|t| t.stage == 2)
            && widget_ref(harness)
                .engine()
                .post(9202)
                .is_some_and(|t| t.stage == 2)
            && widget_ref(harness)
                .engine()
                .post(9203)
                .is_some_and(|t| t.stage == 2)
    });
    h.pump_frames(6, 16.6);

    assert!(
        widget_ref(&h).translations().peek_current(9201).is_none(),
        "stale Ready translation must be evicted on text_changed stage 2 update, got {:?}",
        widget_ref(&h).translations().peek_current(9201)
    );
    assert!(
        widget_ref(&h).translations().peek_current(9202).is_none(),
        "stale Failed translation must be evicted on text_changed stage 2 update, got {:?}",
        widget_ref(&h).translations().peek_current(9202)
    );
    assert!(
        widget_ref(&h).translations().peek_current(9204).is_none(),
        "stale Ready translation on repost primary_post_id must be evicted on text_changed stage 2 update, got {:?}",
        widget_ref(&h).translations().peek_current(9204)
    );
}

#[test]
fn manage_accounts_dialog_ignores_stale_resolve_after_query_changed() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "acct_one", "Account One");
    let p2 = sample_profile(2, "acct_two", "Account Two");
    let hub = setup_hub(
        vec![sample_post(801, now.as_i64() - 1_000, 1, "Initial post")],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );
    hub.state
        .write()
        .x_resolved_profiles
        .insert(SmolStr::new_static("acct_two"), Ok(p2));

    let gate = Arc::new(Notify::new());
    let clock = Arc::new(ManualXFeedClock::new(now));
    let mut h = build_delayed_harness(Arc::clone(&hub), Arc::clone(&gate), clock);
    wait_until_loaded(&mut h);

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_frames(6, 16.6);
    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();
    click_text_in_subtree(&mut h, dlg_panel, "Add new account");

    let input_node = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(input_node);
    h.pump_frames(2, 16.6);
    h.type_text("acct_two");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_frames(4, 16.6);
    assert_eq!(hub.state.read().x_resolve_requests.len(), 0);

    h.type_text("_edited");
    h.pump_frames(4, 16.6);

    gate.notify_waiters();
    h.pump_until(Duration::from_secs(3), |_harness| {
        !hub.state.read().x_resolve_requests.is_empty()
    });
    h.pump_frames(6, 16.6);

    assert_not_contains_text(h.window(), "Account Two");
}

#[test]
fn manage_accounts_dialog_ignores_stale_resolve_after_tab_switched() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "acct_one", "Account One");
    let hub = setup_hub(
        vec![sample_post(801, now.as_i64() - 1_000, 1, "Initial post")],
        vec![p1.clone()],
        vec![sample_selection(p1, XSelectionStatus::Active)],
    );

    let gate = Arc::new(Notify::new());
    let clock = Arc::new(ManualXFeedClock::new(now));
    let mut h = build_delayed_harness(Arc::clone(&hub), Arc::clone(&gate), clock);
    wait_until_loaded(&mut h);

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_frames(6, 16.6);
    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();
    click_text_in_subtree(&mut h, dlg_panel, "Add new account");

    let input_node = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(input_node);
    h.pump_frames(2, 16.6);
    h.type_text("missing_user");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_frames(4, 16.6);

    let monitored_tab = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dlg_panel)
                && n.a11y_role == Some(accesskit::Role::Tab)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains("Monitored X accounts"))
        })
        .expect("monitored tab");
    h.click(
        monitored_tab.x + monitored_tab.width * 0.5,
        monitored_tab.y + monitored_tab.height * 0.5,
    );
    h.pump_frames(6, 16.6);
    assert_eq!(
        widget_ref(&h).manage_dialog().expect("dlg").page(),
        DialogPage::Monitored
    );

    gate.notify_waiters();
    h.pump_until(Duration::from_secs(3), |_harness| {
        !hub.state.read().x_resolve_requests.is_empty()
    });
    h.pump_frames(6, 16.6);

    assert_not_contains_text(h.window(), "X account not found");
}

#[test]
fn manage_accounts_dialog_swaps_guards_and_paused_remove_confirm_when_exhausted() {
    let now = default_now_ms();
    let p1 = sample_profile(1, "active_u", "Active User");
    let p2 = sample_profile(2, "paused_u", "Paused User");
    let p3 = sample_profile(3, "candidate_u", "Candidate User");

    let mut s1 = sample_selection(p1.clone(), XSelectionStatus::Active);
    s1.swaps_used_30d = 3;
    s1.swaps_limit_30d = 3;
    let mut s2 = sample_selection(p2.clone(), XSelectionStatus::PausedByQuota);
    s2.swaps_used_30d = 3;
    s2.swaps_limit_30d = 3;

    let hub = setup_hub(
        vec![sample_post(801, now.as_i64() - 1_000, 1, "Post")],
        vec![p1, p2],
        vec![s1, s2],
    );
    hub.set_entitlements(Some(entitled_session(5)));
    hub.state
        .write()
        .x_resolved_profiles
        .insert(SmolStr::new_static("candidate_u"), Ok(p3));

    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        clock,
        audio,
        None,
        XFeedConfig::default(),
        (1000.0, 720.0),
        Some("acct_1"),
    );
    wait_until_loaded(&mut h);

    let manage_btn = widget_ref(&h).view().toolbar().manage_button_node();
    h.click_node(manage_btn);
    h.pump_frames(6, 16.6);
    let dlg_panel = widget_ref(&h).manage_dialog().expect("dlg").panel();

    let del_btns: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dlg_panel)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Remove")
        })
        .collect();
    assert_eq!(del_btns.len(), 2);
    let paused_del = &del_btns[1];
    h.click(
        paused_del.x + paused_del.width * 0.5,
        paused_del.y + paused_del.height * 0.5,
    );
    h.pump_frames(6, 16.6);
    assert_contains_text(h.window(), "Removing a paused account does not use a swap");
    let confirm_panel = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .confirm_modal()
        .expect("confirm")
        .panel();
    click_text_in_subtree(&mut h, confirm_panel, "Cancel");

    click_text_in_subtree(&mut h, dlg_panel, "Add new account");
    assert_contains_text(h.window(), "30-day account swap limit reached (3/3)");
    let input_node = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .search_input()
        .text_node();
    h.click_node(input_node);
    h.pump_frames(2, 16.6);
    h.type_text("candidate_u");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until(Duration::from_secs(3), |harness| {
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Candidate User"))
    });
    let add_btn = widget_ref(&h)
        .manage_dialog()
        .expect("dlg")
        .first_row_add_button_node()
        .expect("add btn");
    h.click_node(add_btn);
    h.pump_frames(6, 16.6);
    assert_eq!(widget_ref(&h).selections().expect("sel").len(), 2);
}
