use std::{sync::Arc, time::Duration};

use data_core::translation::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::{
    domains::{XPostContent, XPostsBatch, XSelectionStatus, XTextSegment},
    error::{KytrixError, MutationOutcome, MutationUnknown},
    memory::InMemoryKytrixHub,
};
use market_model::venue::{VenueId, VenueMask};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    canvas::CanvasLayer,
    controls::{feedback::ToastTone, icon::IconName},
    event::{KeyCode, Modifiers},
    math::{LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
    tree::{FocusPolicy, NodeId},
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{assert_contains_text, assert_not_contains_text, assert_region_changed},
        harness::WidgetHarness,
    },
    persistence::FollowGroup,
};
use widget_x_feed::{
    clock::{
        MILLIS_PER_DAY, ManualXFeedClock, XFeedClock, format_full_timestamp, format_hms_local,
        format_iso_date_local,
    },
    config::{AssetClassPreference, CryptoSpotVenue, XFeedConfig},
    engine::DisplayRow,
    entities::{PostEntity, SpotAssetClass},
    sound::{CUE_X_FEED_KEYWORD, CUE_X_FEED_POST, CUE_X_FEED_STARRED, SOUND_COOLDOWN_MS},
    text::{DAY_HEADER_HEIGHT_PX, TIMESTAMP_GUTTER_W_PX},
    ui_types::{EmptyViewKind, InspectorPresentation, ToolbarPopoverKind},
};

use crate::fixtures::{
    ColdStartKytrixSource, HarnessOptions, MockLocalTranslationService, ScriptedMutationSource,
    XPostBuilder, assert_no_feed_content_under_sticky_header,
    assert_no_painted_text_overflow_or_overlap, click_a11y_in_subtree, click_node_visual,
    click_slot_body, click_switch_in_popover, click_text_in_subtree, close_toolbar_popover,
    default_now_ms, entitled_session, find_slot_for_post_id, first_visible_post_slot,
    icons_in_subtree, is_descendant, make_follow_linked_harness, make_gif, make_photo,
    make_profile, make_selection, make_test_audio_hub, make_video, make_x_feed_harness,
    maybe_export_shot, open_toolbar_popover, painted_unclipped_rect, push_live_post,
    register_default_media, right_click_slot, setup_kytrix_hub, setup_market_hub, slot_visual_rect,
    ts, wait_for_posts, wait_for_sparklines, wait_for_x_subscription, wheel_feed_down, widget_ref,
};

fn first_visible_text_in(h: &WidgetHarness, root: NodeId) -> Option<String> {
    h.dom_nodes()
        .into_iter()
        .find(|n| n.visible && is_descendant(h.window(), n.id, root) && n.kind == "Text")
        .and_then(|n| n.text)
}

fn find_visible_switch_in(h: &WidgetHarness, root: NodeId, label: &str) -> NodeId {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some(label)
        })
        .unwrap_or_else(|| panic!("no visible Switch with label {label:?} inside {root:?}"))
        .id
}

#[test]
fn d1_responsive_waterfall_columns_day_headers_timezone_and_shots() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p1 = make_profile(
        1,
        "tier10k",
        "Tier10k Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p2 = make_profile(
        2,
        "tree_alpha",
        "Tree Alpha",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        true,
    );

    let today_post = XPostBuilder::new(
        1001,
        1,
        now.as_i64() - 120_000,
        "BREAKING: $BTC spot ETF inflows accelerate past $900M as TAO rallies #Crypto",
    )
    .media(vec![
        make_photo("https://pbs.twimg.com/media/photo_1.png", 640, 360),
        make_photo("https://pbs.twimg.com/media/photo_2.png", 640, 360),
    ])
    .build();
    let utc_midnight = now.as_i64() - 12 * 3_600_000;
    let boundary_yesterday_utc = XPostBuilder::new(
        1002,
        2,
        utc_midnight - 1_800_000,
        "Late UTC desk update: NVDA data center demand holds firm while $ETH cools #Equities",
    )
    .quote(XPostContent {
        post_id: 9001,
        timestamp_ms: ts(utc_midnight - 3_600_000),
        x_user_id: 1,
        text_segments: vec![XTextSegment {
            text: SmolStr::new("Quoted macro note: US spot equity liquidity remains steady."),
            url: None,
        }],
        media: Vec::new(),
    })
    .build();
    let earlier_yesterday = XPostBuilder::new(
        1003,
        1,
        now.as_i64() - MILLIS_PER_DAY - 7_200_000,
        "Yesterday archive: $DOGE spot volume climbs across venues #Markets",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p1.clone(), XSelectionStatus::Active, 2, 30),
            make_selection(p2.clone(), XSelectionStatus::Active, 2, 30),
        ]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![today_post, boundary_yesterday_utc, earlier_yesterday],
            profiles: vec![p1, p2],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 3);
    wait_for_sparklines(&mut h);
    h.pump_until(Duration::from_secs(3), |harness| {
        let media = widget_ref(harness).media();
        media
            .peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_1.png",
            )
            .is_some()
            && media
                .peek(
                    widget_x_feed::media::MediaTier::Avatar,
                    "https://pbs.twimg.com/profile_images/1/avatar.png",
                )
                .is_some()
            && media
                .peek(
                    widget_x_feed::media::MediaTier::Avatar,
                    "https://pbs.twimg.com/profile_images/2/avatar.png",
                )
                .is_some()
    });
    h.pump_until_idle(60);

    let slot_today = find_slot_for_post_id(&h, 1001).expect("today slot");
    let view = widget_ref(&h).view().expect("view");
    let spark_hit = view.row_slot_sparkline_hit(slot_today).expect("spark hit");
    assert!(
        h.rect_of(spark_hit).size.width.value() > 80.0,
        "wide layout must display sparkline rail"
    );
    let slot_root = view.row_slot_root(slot_today).expect("slot root");
    let hms_in_gutter = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, slot_root)
            && n.text.as_deref() == Some("11:58:00")
            && n.x < 90.0
    });
    assert!(
        hms_in_gutter,
        "wide layout must render left timestamp gutter"
    );
    assert_contains_text(h.window(), "Today");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "wide_en_1x.png");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    assert_contains_text(h.window(), "今天");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "wide_zh_1x.png");

    h.set_language(Locale::En);
    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(960.0), px(700.0)),
        ScaleFactor::new(2.0),
    );
    h.pump_until_idle(60);
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "wide_en_2x.png");

    h.headless.resize_window(
        h.win,
        LogicalSize::new(px(960.0), px(700.0)),
        ScaleFactor::ONE,
    );
    h.pump_until_idle(60);

    let utc_day_counts: Vec<u32> = widget_ref(&h)
        .engine()
        .day_headers
        .iter()
        .map(|&(_, _, c)| c)
        .collect();
    assert_eq!(utc_day_counts, vec![1, 2]);

    h.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    h.pump_until_idle(60);
    let plus8_day_counts: Vec<u32> = widget_ref(&h)
        .engine()
        .day_headers
        .iter()
        .map(|&(_, _, c)| c)
        .collect();
    assert_eq!(
        plus8_day_counts,
        vec![2, 1],
        "23:30 UTC post must regroup into Today under UTC+8"
    );
    assert_no_painted_text_overflow_or_overlap(&h);

    h.set_time_zone(UtcOffset::UTC);
    h.pump_until_idle(60);

    let slot_dock = find_slot_for_post_id(&h, 1001).expect("slot");
    click_slot_body(&mut h, slot_dock);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_2.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);
    assert_no_painted_text_overflow_or_overlap(&h);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    assert_no_painted_text_overflow_or_overlap(&h);
    close_toolbar_popover(&mut h);

    let accounts_btn = widget_ref(&h).toolbar().expect("tb").accounts_btn_node();
    h.click_node(accounts_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).accounts_modal_panel().is_some());
    assert_no_painted_text_overflow_or_overlap(&h);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    h.resize(460.0, 700.0);
    h.pump_until_idle(60);
    let slot_med = find_slot_for_post_id(&h, 1001).expect("medium slot");
    let spark_med = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_sparkline_hit(slot_med)
        .expect("spark");
    assert!(
        h.rect_of(spark_med).size.width.value() <= 0.5,
        "medium 460px width must collapse sparkline rail"
    );
    let slot_med_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(slot_med)
        .expect("root");
    let gutter_still_left = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, slot_med_root)
            && n.text.as_deref() == Some("11:58:00")
            && n.x < 90.0
    });
    assert!(gutter_still_left, "medium 460px must keep timestamp gutter");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "medium_460_en.png");

    h.resize(340.0, 700.0);
    h.pump_until_idle(60);
    let slot_narrow = find_slot_for_post_id(&h, 1001).expect("narrow slot");
    let slot_narrow_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(slot_narrow)
        .expect("root");
    let compact_right_time = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, slot_narrow_root)
            && n.text.as_deref() == Some("11:58:00")
            && n.x > 160.0
    });
    assert!(
        compact_right_time,
        "narrow 340px must compact timestamp into right side of author row"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "narrow_340_en.png");

    for width in [320.0, 460.0, 640.0, 960.0, 1440.0] {
        for locale in [Locale::En, Locale::ZhCn] {
            h.set_language(locale);
            h.resize(width, 700.0);
            h.pump_until_idle(60);
            assert_no_painted_text_overflow_or_overlap(&h);
        }
    }
}

#[test]
fn d2_clamped_waterfall_and_responsive_detail_inspector() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Ready,
    ));

    let reposter = make_profile(
        10,
        "desk_relay",
        "Desk Relay",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let author = make_profile(
        11,
        "deep_macro",
        "Deep Macro",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        true,
    );
    let quoted_author = make_profile(
        12,
        "fed_watcher",
        "Fed Watcher",
        "https://pbs.twimg.com/profile_images/3/avatar.png",
        false,
    );

    let long_body = "Comprehensive institutional analysis of $BTC spot liquidity dynamics across global exchanges. \
        Orderbook depth improved substantially over the last six sessions while realized volatility compressed. \
        Custody desks report persistent allocation flows from registered advisors and sovereign mandates. \
        Market makers tightened spreads during both Asian and US trading hours as derivatives funding normalized. \
        TAIL_SENTENCE_UNTRUNCATED_CHECK_98765.";
    let long_quote = "Quoted chain analysis: reserve balances on central bank balance sheets continue gradual runoff \
        while repo facilities absorb quarter-end liquidity demand. QUOTE_TAIL_CHECK_54321.";

    let orig_content = XPostContent {
        post_id: 2002,
        timestamp_ms: ts(now.as_i64() - 60_000),
        x_user_id: 11,
        text_segments: vec![XTextSegment {
            text: SmolStr::new(long_body),
            url: None,
        }],
        media: vec![
            make_photo("https://pbs.twimg.com/media/photo_1.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_2.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_3.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_4.png", 640, 360),
        ],
    };
    let quoted_content = XPostContent {
        post_id: 2003,
        timestamp_ms: ts(now.as_i64() - 180_000),
        x_user_id: 12,
        text_segments: vec![XTextSegment {
            text: SmolStr::new(long_quote),
            url: None,
        }],
        media: Vec::new(),
    };
    let repost_post = XPostBuilder::new(2001, 10, now.as_i64() - 30_000, "")
        .repost_of(orig_content, Some(quoted_content))
        .self_thread(true)
        .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            reposter.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![repost_post],
            profiles: vec![reposter, author, quoted_author],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            translator: Some(Arc::clone(&translator)),
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    wait_for_sparklines(&mut h);

    let slot = find_slot_for_post_id(&h, 2001).expect("repost slot");
    let row_h = widget_ref(&h).engine().row_heights[1];
    assert!(
        row_h <= 360.0,
        "waterfall row must stay clamped, got height={row_h}"
    );
    let slot_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(slot)
        .expect("slot root");
    let clamped_body_found = h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, slot_root)
            && n.text
                .as_deref()
                .is_some_and(|t| t.contains("Comprehensive institutional analysis"))
            && ui::headless::node_text_style(h.window(), n.id)
                .is_some_and(|st| st.max_lines == Some(3))
    });
    assert!(
        clamped_body_found,
        "waterfall body must be clamped to 3 lines"
    );

    click_slot_body(&mut h, slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    let docked = widget_ref(&h).docked_inspector().expect("docked inspector");
    assert_contains_text(h.window(), "TAIL_SENTENCE_UNTRUNCATED_CHECK_98765");
    assert_contains_text(h.window(), "QUOTE_TAIL_CHECK_54321");
    assert_contains_text(h.window(), "Desk Relay reposted");
    for idx in 0..4 {
        let m_node = docked.media_slot_node(idx).expect("media slot");
        assert!(
            h.rect_of(m_node).size.width.value() > 20.0,
            "inspector media slot {idx} must be visible"
        );
    }
    let chip0 = docked.chip_slot_node(0).expect("chip 0");
    assert!(h.rect_of(chip0).size.width.value() > 20.0);
    assert_no_painted_text_overflow_or_overlap(&h);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    let tr_btn = widget_ref(&h)
        .docked_inspector()
        .expect("docked")
        .translate_btn_node();
    h.click_node(tr_btn);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(60);
    assert_contains_text(h.window(), "[TR:zh]");

    let tr_btn_toggle = widget_ref(&h)
        .docked_inspector()
        .expect("docked")
        .translate_btn_node();
    h.click_node(tr_btn_toggle);
    h.pump_until_idle(60);
    assert_not_contains_text(h.window(), "[TR:zh]");

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    h.spy.clear_clipboard();
    h.spy.clear_open_urls();
    h.spy.clear_toasts();

    let docked_en = widget_ref(&h).docked_inspector().expect("docked");
    let dock_root = docked_en.root();
    let copy_text_btn = docked_en.copy_text_btn_node();
    let dock_rect = h.rect_of(dock_root);
    let scroll_cx = dock_rect.origin.x.value() + dock_rect.size.width.value() * 0.5;
    let scroll_cy = dock_rect.origin.y.value() + dock_rect.size.height.value() * 0.5;
    for _ in 0..8 {
        h.wheel_px(scroll_cx, scroll_cy, 0.0, 120.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    click_node_visual(&mut h, copy_text_btn);
    let copied_text = h.spy.clipboard().pop().expect("copied text");
    assert!(copied_text.contains("TAIL_SENTENCE_UNTRUNCATED_CHECK_98765"));
    assert!(copied_text.contains("QUOTE_TAIL_CHECK_54321"));

    let copy_link_btn = widget_ref(&h)
        .docked_inspector()
        .expect("docked")
        .copy_link_btn_node();
    click_node_visual(&mut h, copy_link_btn);
    assert_eq!(
        h.spy.clipboard().last().map(SmolStr::as_str),
        Some("https://x.com/deep_macro/status/2002")
    );

    let open_x_btn = widget_ref(&h)
        .docked_inspector()
        .expect("docked")
        .open_on_x_btn_node();
    click_node_visual(&mut h, open_x_btn);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/deep_macro/status/2002")]
    );

    h.resize(540.0, 700.0);
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    let narrow_slot = find_slot_for_post_id(&h, 2001).expect("narrow slot");
    click_slot_body(&mut h, narrow_slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
    assert!(widget_ref(&h).inspector_modal_panel().is_some());
    assert_contains_text(h.window(), "TAIL_SENTENCE_UNTRUNCATED_CHECK_98765");
    assert_no_painted_text_overflow_or_overlap(&h);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);
    assert!(widget_ref(&h).inspector_modal_panel().is_none());
}

#[test]
fn d3_single_thumbnail_badges_quote_fallback_lightbox_and_toggle() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        20,
        "media_desk",
        "Media Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );

    let four_photo = XPostBuilder::new(3001, 20, now.as_i64() - 10_000, "Four chart pack for $BTC")
        .media(vec![
            make_photo("https://pbs.twimg.com/media/photo_1.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_2.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_3.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_4.png", 640, 360),
        ])
        .build();
    let video_post = XPostBuilder::new(
        3002,
        20,
        now.as_i64() - 20_000,
        "Press conference video clip",
    )
    .media(vec![make_video(
        "https://video.twimg.com/ext_tw_video/1/clip.mp4",
        "https://pbs.twimg.com/media/photo_5.png",
    )])
    .build();
    let gif_post = XPostBuilder::new(3003, 20, now.as_i64() - 30_000, "Orderflow animation GIF")
        .media(vec![make_gif(
            "https://video.twimg.com/tweet_video/anim.mp4",
            "https://pbs.twimg.com/media/photo_6.png",
        )])
        .build();
    let quote_fallback = XPostBuilder::new(
        3004,
        20,
        now.as_i64() - 40_000,
        "Outer post without direct media falls back to quoted images",
    )
    .quote(XPostContent {
        post_id: 3099,
        timestamp_ms: ts(now.as_i64() - 90_000),
        x_user_id: 20,
        text_segments: vec![XTextSegment {
            text: SmolStr::new("Quoted post with two attached charts"),
            url: None,
        }],
        media: vec![
            make_photo("https://pbs.twimg.com/media/photo_7.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_8.png", 640, 360),
        ],
    })
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![four_photo, video_post, gif_post, quote_fallback],
            profiles: vec![p],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 920.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 4);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_1.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    let s1 = find_slot_for_post_id(&h, 3001).expect("4-photo slot");
    let s1_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(s1)
        .expect("root");
    let s1_thumbs = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.kind == "Image" && is_descendant(h.window(), n.id, s1_root))
        .filter(|n| n.height > 80.0)
        .count();
    assert_eq!(
        s1_thumbs, 1,
        "4-photo post must render strictly 1 thumbnail"
    );
    assert_contains_text(h.window(), "+3");
    assert_contains_text(h.window(), "Video");
    assert_contains_text(h.window(), "GIF");
    assert_contains_text(h.window(), "+1");
    assert!(
        widget_ref(&h)
            .engine()
            .get_by_id(3004)
            .expect("p3004")
            .has_media
    );
    assert_no_painted_text_overflow_or_overlap(&h);

    let thumb_node = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(s1)
        .expect("thumb node");
    click_node_visual(&mut h, thumb_node);
    assert!(widget_ref(&h).lightbox_panel().is_some());
    assert_contains_text(h.window(), "1 / 4");

    let next_btn = widget_ref(&h).lightbox_dom().expect("lb").next_btn_node();
    h.click_node(next_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "2 / 4");

    h.key_tap(KeyCode::ArrowRight, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "3 / 4");

    h.key_tap(KeyCode::ArrowRight, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "4 / 4");

    let prev_btn = widget_ref(&h).lightbox_dom().expect("lb").prev_btn_node();
    h.click_node(prev_btn);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "3 / 4");

    h.key_tap(KeyCode::ArrowLeft, Modifiers::empty());
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "2 / 4");

    h.spy.clear_open_urls();
    assert_not_contains_text(h.window(), "Copy media URL");
    assert_not_contains_text(h.window(), "Open media");
    let open_x_btn = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .open_on_x_btn_node();
    h.click_node(open_x_btn);
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static("https://x.com/media_desk/status/3001")]
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert!(widget_ref(&h).lightbox_panel().is_none());

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "Show thumbnails");
    close_toolbar_popover(&mut h);
    assert!(!widget_ref(&h).config_ref().filter.show_thumbnails);
    let s1_after = find_slot_for_post_id(&h, 3001).expect("slot");
    let thumb_after = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(s1_after)
        .expect("thumb");
    assert!(
        h.rect_of(thumb_after).size.height.value() <= 0.5,
        "thumbnail must hide when show_thumbnails is off"
    );

    let pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, pop, "Show thumbnails");
    close_toolbar_popover(&mut h);
    assert!(widget_ref(&h).config_ref().filter.show_thumbnails);
    let s1_restored = find_slot_for_post_id(&h, 3001).expect("slot");
    let thumb_restored = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(s1_restored)
        .expect("thumb");
    assert!(h.rect_of(thumb_restored).size.height.value() > 100.0);
}

#[test]
fn d4_dual_track_entity_extraction_spot_only_and_passive_no_op() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, listings) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        30,
        "entity_desk",
        "Entity Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let post_1 = XPostBuilder::new(
        4001,
        30,
        now.as_i64() - 10_000,
        "$BTC breakout and #Macro while TAO and NVDA surge; US AI SEC CEO ALL watch $FOOBAR and PERPONLY",
    )
    .build();
    let post_2 = XPostBuilder::new(
        4002,
        30,
        now.as_i64() - 20_000,
        "Explicit cashtags $AI and $PERPONLY stay passive without spot listings",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post_1, post_2],
            profiles: vec![p],
        });
    }

    let (mut h, _, follow_log) = make_follow_linked_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        XFeedConfig::default(),
        (1120.0, 700.0),
        FollowGroup::GROUP_1,
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 2);
    wait_for_sparklines(&mut h);

    let p1 = widget_ref(&h).engine().get_by_id(4001).expect("p4001");
    let spot_syms: Vec<(&str, VenueId)> = p1
        .entities
        .chips
        .iter()
        .filter_map(|e| match e {
            PostEntity::SpotTicker(t) => Some((t.symbol.as_str(), t.venue)),
            _ => None,
        })
        .collect();
    assert_eq!(
        spot_syms,
        vec![
            ("BTC", VenueId::Binance),
            ("TAO", VenueId::Binance),
            ("NVDA", VenueId::Longbridge),
        ]
    );
    assert_eq!(
        p1.entities.primary_ticker.as_ref().map(|t| &t.listing_key),
        Some(&listings.binance_btc)
    );
    assert!(
        p1.entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::Hashtag(tag) if tag == "Macro"))
    );
    assert!(
        p1.entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::Cashtag(sym) if sym == "FOOBAR"))
    );
    for banned in ["US", "AI", "SEC", "CEO", "ALL", "PERPONLY"] {
        assert!(
            !p1.entities.chips.iter().any(|e| match e {
                PostEntity::SpotTicker(t) => t.symbol == banned,
                PostEntity::Cashtag(s) | PostEntity::Hashtag(s) => s == banned,
            }),
            "token {banned} must not be extracted from bare text"
        );
    }

    let p2 = widget_ref(&h).engine().get_by_id(4002).expect("p4002");
    assert!(
        p2.entities
            .chips
            .iter()
            .all(|e| !matches!(e, PostEntity::SpotTicker(_))),
        "perp-only and stopword cashtags must never resolve as SpotTicker"
    );
    assert!(
        p2.entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::Cashtag(sym) if sym == "AI"))
    );
    assert!(
        p2.entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::Cashtag(sym) if sym == "PERPONLY"))
    );

    let slot_1 = find_slot_for_post_id(&h, 4001).expect("slot 4001");
    let chip_nodes = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_chip_nodes(slot_1);
    assert_eq!(chip_nodes.len(), 5);

    follow_log.clear();
    h.spy.clear_toasts();
    let search_before = h
        .window()
        .editor(widget_ref(&h).toolbar().expect("tb").search_input_node())
        .map(|e| e.buffer.clone())
        .unwrap_or_default();

    click_node_visual(&mut h, chip_nodes[1]);
    click_node_visual(&mut h, chip_nodes[4]);

    assert!(
        follow_log.snapshot().is_empty(),
        "clicking passive #hashtag or unmatched $FOOBAR must never publish"
    );
    assert!(
        h.spy.toasts().is_empty(),
        "clicking passive chips must never push toast"
    );
    let search_after = h
        .window()
        .editor(widget_ref(&h).toolbar().expect("tb").search_input_node())
        .map(|e| e.buffer.clone())
        .unwrap_or_default();
    assert_eq!(search_before, search_after);
}

#[test]
fn d5_follow_group_publish_linked_unlinked_and_market_popover_priority() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, listings) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        40,
        "spot_desk",
        "Spot Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let post_btc = XPostBuilder::new(
        5001,
        40,
        now.as_i64() - 10_000,
        "Spot flow alert: $BTC and COIN leading orderbook volume today",
    )
    .build();
    let post_tao = XPostBuilder::new(
        5002,
        40,
        now.as_i64() - 20_000,
        "AI token watch: TAO and NVDA spot momentum holding",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post_btc.clone(), post_tao],
            profiles: vec![p.clone()],
        });
    }

    let (mut h, _, follow_log) = make_follow_linked_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        XFeedConfig::default(),
        (1280.0, 700.0),
        FollowGroup::GROUP_1,
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 2);
    wait_for_sparklines(&mut h);

    assert_eq!(widget_ref(&h).referenced_venues(), VenueMask::EMPTY);
    assert!(
        market_hub.take_load_calls().is_empty(),
        "x_feed must never auto-dial market venues"
    );

    let tb = widget_ref(&h).toolbar().expect("tb");
    assert_ne!(tb.filter_trigger_node(), tb.market_trigger_node());
    let market_icons = icons_in_subtree(h.window(), tb.market_trigger_node());
    assert!(market_icons.contains(&IconName::LineChart));

    let slot_btc = find_slot_for_post_id(&h, 5001).expect("btc slot");
    let btc_chips = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_chip_nodes(slot_btc);
    click_node_visual(&mut h, btc_chips[0]);
    assert_eq!(
        follow_log.snapshot().last().map(|sel| &sel.listing),
        Some(&listings.binance_btc)
    );

    let slot_tao = find_slot_for_post_id(&h, 5002).expect("tao slot");
    let tao_spark = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_sparkline_hit(slot_tao)
        .expect("tao spark");
    click_node_visual(&mut h, tao_spark);
    assert_eq!(
        follow_log.snapshot().last().map(|sel| &sel.listing),
        Some(&listings.binance_tao)
    );

    let coin_before = widget_ref(&h)
        .engine()
        .get_by_id(5001)
        .expect("p5001")
        .entities
        .chips
        .iter()
        .find_map(|e| match e {
            PostEntity::SpotTicker(t) if t.symbol == "COIN" => Some(t.clone()),
            _ => None,
        })
        .expect("COIN resolved");
    assert_eq!(coin_before.venue, VenueId::Binance);
    assert_eq!(coin_before.asset_class, SpotAssetClass::CryptoSpot);
    assert_eq!(coin_before.listing_key, listings.binance_coin);

    let market_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    click_a11y_in_subtree(&mut h, market_pop, accesskit::Role::Button, "Move up OKX");
    assert_eq!(
        widget_ref(&h).config_ref().market.crypto_spot_priority,
        [
            CryptoSpotVenue::Okx,
            CryptoSpotVenue::Binance,
            CryptoSpotVenue::Hyperliquid
        ]
    );
    assert_eq!(
        widget_ref(&h)
            .engine()
            .get_by_id(5001)
            .expect("p5001")
            .entities
            .primary_ticker
            .as_ref()
            .map(|t| &t.listing_key),
        Some(&listings.okx_btc)
    );
    assert_eq!(
        widget_ref(&h)
            .engine()
            .get_by_id(5002)
            .expect("p5002")
            .entities
            .primary_ticker
            .as_ref()
            .map(|t| &t.listing_key),
        Some(&listings.okx_tao)
    );

    click_a11y_in_subtree(
        &mut h,
        market_pop,
        accesskit::Role::Button,
        "Move up Hyperliquid",
    );
    click_a11y_in_subtree(
        &mut h,
        market_pop,
        accesskit::Role::Button,
        "Move up Hyperliquid",
    );
    assert_eq!(
        widget_ref(&h).config_ref().market.crypto_spot_priority[0],
        CryptoSpotVenue::Hyperliquid
    );
    assert_eq!(
        widget_ref(&h)
            .engine()
            .get_by_id(5001)
            .expect("p5001")
            .entities
            .primary_ticker
            .as_ref()
            .map(|t| &t.listing_key),
        Some(&listings.hl_btc)
    );

    assert_not_contains_text(h.window(), "Enable US Equities");
    assert!(
        widget_ref(&h)
            .engine()
            .get_by_id(5002)
            .expect("p5002")
            .entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::SpotTicker(t) if t.listing_key == listings.lb_nvda)),
        "US Equities via Longbridge must be enabled by default without a toggle"
    );

    click_text_in_subtree(&mut h, market_pop, "US Equities first");
    assert_eq!(
        widget_ref(&h).config_ref().market.asset_class_preference,
        AssetClassPreference::EquitiesFirst
    );
    let coin_after = widget_ref(&h)
        .engine()
        .get_by_id(5001)
        .expect("p5001")
        .entities
        .chips
        .iter()
        .find_map(|e| match e {
            PostEntity::SpotTicker(t) if t.symbol == "COIN" => Some(t.clone()),
            _ => None,
        })
        .expect("COIN resolved");
    assert_eq!(coin_after.venue, VenueId::Longbridge);
    assert_eq!(coin_after.asset_class, SpotAssetClass::UsEquitySpot);
    assert_eq!(coin_after.listing_key, listings.lb_coin);
    close_toolbar_popover(&mut h);

    follow_log.clear();
    let slot_btc_hl = find_slot_for_post_id(&h, 5001).expect("btc slot");
    let hl_chips = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_chip_nodes(slot_btc_hl);
    click_node_visual(&mut h, hl_chips[0]);
    assert_eq!(
        follow_log.snapshot().last().map(|sel| &sel.listing),
        Some(&listings.hl_btc)
    );

    let hub_unlinked = setup_kytrix_hub(10);
    {
        let mut st = hub_unlinked.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post_btc],
            profiles: vec![p],
        });
    }
    let mut h_unlinked = make_x_feed_harness(
        Arc::clone(&hub_unlinked),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 700.0),
            follow_group: None,
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h_unlinked, &hub_unlinked);
    wait_for_posts(&mut h_unlinked, 1);
    wait_for_sparklines(&mut h_unlinked);
    h_unlinked.spy.clear_toasts();

    let u_slot = find_slot_for_post_id(&h_unlinked, 5001).expect("unlinked slot");
    let u_chips = widget_ref(&h_unlinked)
        .view()
        .expect("view")
        .row_slot_chip_nodes(u_slot);
    click_node_visual(&mut h_unlinked, u_chips[0]);
    assert_eq!(h_unlinked.spy.toasts().len(), 1);
    assert_eq!(h_unlinked.spy.toasts()[0].tone, ToastTone::Info);
    assert!(h_unlinked.spy.toasts()[0].title.contains("Follow Group"));

    h_unlinked.spy.clear_toasts();
    let u_spark = widget_ref(&h_unlinked)
        .view()
        .expect("view")
        .row_slot_sparkline_hit(u_slot)
        .expect("unlinked spark");
    click_node_visual(&mut h_unlinked, u_spark);
    assert_eq!(h_unlinked.spy.toasts().len(), 1);
    assert_eq!(h_unlinked.spy.toasts()[0].tone, ToastTone::Info);
    assert!(h_unlinked.spy.toasts()[0].title.contains("Follow Group"));
}

#[test]
fn d6_sparkline_polarity_color_scheme_and_toggle() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        50,
        "chart_desk",
        "Chart Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let up_post = XPostBuilder::new(
        6001,
        50,
        now.as_i64() - 3_600_000,
        "$BTC surges higher on heavy spot buying",
    )
    .build();
    let down_post = XPostBuilder::new(
        6002,
        50,
        now.as_i64() - 7_200_000,
        "$ETH pulls back into support zone",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![up_post, down_post],
            profiles: vec![p],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 2);
    wait_for_sparklines(&mut h);

    let slot_up = find_slot_for_post_id(&h, 6001).expect("up post slot");
    let slot_down = find_slot_for_post_id(&h, 6002).expect("down post slot");
    let view = widget_ref(&h).view().expect("view");
    let canvas_up = view.row_slot_sparkline_canvas(slot_up).expect("up canvas");
    let canvas_down = view
        .row_slot_sparkline_canvas(slot_down)
        .expect("down canvas");
    let intl_up = h.window().canvas_content(canvas_up).expect("up chart");
    let intl_down = h.window().canvas_content(canvas_down).expect("down chart");
    for chart in [intl_up, intl_down] {
        assert!(
            chart
                .layers
                .iter()
                .any(|l| matches!(l, CanvasLayer::Mesh(_)))
        );
        assert!(
            chart
                .layers
                .iter()
                .any(|l| matches!(l, CanvasLayer::Bars(_)))
        );
        assert!(
            chart
                .layers
                .iter()
                .any(|l| matches!(l, CanvasLayer::Discs(_)))
        );
    }
    let intl_up_color = intl_up
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("up polyline color");
    let intl_down_color = intl_down
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("down polyline color");
    assert_ne!(intl_up_color, intl_down_color);

    let spark_rect = h.rect_of(view.rows_viewport());
    let intl_img = h.readback();

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(60);
    let asia_up = h
        .window()
        .canvas_content(canvas_up)
        .expect("asia up sparkline chart");
    let asia_up_color = asia_up
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("asia up polyline color");
    let asia_down = h
        .window()
        .canvas_content(canvas_down)
        .expect("asia down sparkline chart");
    let asia_down_color = asia_down
        .layers
        .iter()
        .find_map(|l| match l {
            CanvasLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .expect("asia down polyline color");
    assert_ne!(
        intl_up_color, asia_up_color,
        "International vs Asia scheme must flip sparkline up/down colors"
    );
    assert_ne!(
        intl_down_color, asia_down_color,
        "International vs Asia scheme must flip sparkline down color"
    );
    let asia_img = h.readback();
    assert_region_changed(&intl_img, &asia_img, spark_rect, 0.0005);

    let market_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    click_switch_in_popover(&mut h, market_pop, "Show 24h sparklines");
    close_toolbar_popover(&mut h);
    assert!(!widget_ref(&h).config_ref().market.show_sparklines);
    let slot_up_off = find_slot_for_post_id(&h, 6001).expect("up post slot off");
    let canvas_up_off = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_sparkline_canvas(slot_up_off)
        .expect("up canvas off");
    let cleared_chart = h
        .window()
        .canvas_content(canvas_up_off)
        .expect("cleared chart");
    assert!(cleared_chart.layers.is_empty());

    let market_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    click_switch_in_popover(&mut h, market_pop, "Show 24h sparklines");
    close_toolbar_popover(&mut h);
    assert!(widget_ref(&h).config_ref().market.show_sparklines);
    let slot_up_on = find_slot_for_post_id(&h, 6001).expect("up post slot on");
    let canvas_up_on = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_sparkline_canvas(slot_up_on)
        .expect("up canvas on");
    let restored_chart = h
        .window()
        .canvas_content(canvas_up_on)
        .expect("restored chart");
    assert!(!restored_chart.layers.is_empty());
}

#[test]
fn d7_accounts_modal_resolve_mutations_quota_swaps_priority_and_mute() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(5);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p_active = make_profile(
        60,
        "alpha_active",
        "Alpha Active",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p_paused = make_profile(
        61,
        "quota_paused",
        "Quota Paused",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );
    let p_new = make_profile(
        62,
        "new_trader",
        "New Trader",
        "https://pbs.twimg.com/profile_images/3/avatar.png",
        true,
    );

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p_active.clone(), XSelectionStatus::Active, 3, 30),
            make_selection(p_paused.clone(), XSelectionStatus::PausedByQuota, 3, 30),
        ]);
        st.x_resolved_profiles
            .insert(SmolStr::new_static("new_trader"), Ok(p_new));
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPostBuilder::new(7001, 60, now.as_i64() - 10_000, "Active desk $BTC note").build(),
                XPostBuilder::new(7002, 61, now.as_i64() - 20_000, "Paused desk $ETH note").build(),
            ],
            profiles: vec![p_active.clone(), p_paused],
        });
    }

    let scripted = Arc::new(ScriptedMutationSource::new(Arc::clone(&hub)));
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HarnessOptions {
            source_override: Some(
                Arc::clone(&scripted) as Arc<dyn kytrix_model::ports::KytrixDataSource>
            ),
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 2);

    let tb = widget_ref(&h).toolbar().expect("tb");
    let acc_btn = tb.accounts_btn_node();
    let search_root = tb.search_input_root();
    assert!(
        h.rect_of(acc_btn).origin.x.value() < h.rect_of(search_root).origin.x.value(),
        "accounts button must be leftmost in toolbar"
    );
    let acc_icons = icons_in_subtree(h.window(), acc_btn);
    assert!(
        acc_icons.contains(&IconName::UserCircleGear),
        "accounts button must use IconName::UserCircleGear"
    );
    assert!(
        tb.accounts_label_visible(),
        "wide 960px must display icon+label on accounts button"
    );
    assert!(
        tb.accounts_inline_label_text(h.window())
            .as_deref()
            .is_some_and(|t| t.contains("Accounts"))
    );

    h.resize(400.0, 700.0);
    h.pump_until_idle(60);
    assert!(
        !widget_ref(&h)
            .toolbar()
            .expect("tb")
            .accounts_label_visible(),
        "narrow 400px must collapse accounts button to icon-only"
    );

    h.resize(960.0, 700.0);
    h.pump_until_idle(60);
    let acc_btn = widget_ref(&h).toolbar().expect("tb").accounts_btn_node();
    h.click_node(acc_btn);
    h.pump_until_idle(60);

    let modal_panel = widget_ref(&h)
        .accounts_modal_panel()
        .expect("accounts modal open");
    assert_contains_text(h.window(), "Monitored: 2/5");
    assert_contains_text(h.window(), "30d swaps: 3/30");
    assert_contains_text(h.window(), "Paused (quota)");
    assert_no_painted_text_overflow_or_overlap(&h);

    let resolve_text_node = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .resolve_input_handle()
        .text_node();
    h.click_node(resolve_text_node);
    h.type_text("https://x.com/new_trader");
    h.pump_until_idle(40);
    let resolve_btn = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .resolve_btn_node();
    h.click_node(resolve_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .accounts_modal_dom()
            .and_then(|d| d.add_resolved_btn_node())
            .is_some()
    });
    h.pump_until_idle(40);

    let add_btn = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .add_resolved_btn_node()
        .expect("add resolved btn");
    h.click_node(add_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().selections.len() == 3
    });
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Monitored: 3/5");

    scripted.push_remove_outcome(MutationOutcome::Rejected(KytrixError::RateLimited));
    h.spy.clear_toasts();
    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Remove @new_trader",
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        !harness.spy.toasts().is_empty()
    });
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Warning);
    assert_eq!(widget_ref(&h).engine().selections.len(), 3);

    let fetches_before = hub.state.read().x_selections_fetches;
    scripted.push_remove_outcome(MutationOutcome::Unknown(MutationUnknown::Timeout));
    h.spy.clear_toasts();
    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Remove @new_trader",
    );
    h.pump_until(Duration::from_secs(3), |_| {
        hub.state.read().x_selections_fetches > fetches_before
    });
    h.pump_until_idle(40);
    assert!(h.spy.toasts().iter().any(|t| t.tone == ToastTone::Warning));

    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Remove @new_trader",
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().selections.len() == 2
    });
    h.pump_until_idle(40);

    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Star account @alpha_active",
    );
    assert!(widget_ref(&h).config_ref().is_starred_user(60));

    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Mute account @quota_paused",
    );
    assert!(widget_ref(&h).config_ref().is_muted_user(61));
    assert!(
        widget_ref(&h).engine().is_user_followed(61),
        "local mute must NOT remove server selection"
    );

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(widget_ref(&h).accounts_modal_panel().is_none());

    assert_contains_text(h.window(), "Starred");
    assert_contains_text(h.window(), "Active desk $BTC note");
    assert_not_contains_text(h.window(), "Paused desk $ETH note");

    audio.clear_recorded_cues();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            7009,
            60,
            clock.now_ms().as_i64(),
            "Starred live flash on $BTC",
        )
        .build(),
        vec![p_active],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(7009).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_STARRED.as_str()), 1);
}

#[test]
fn d8_toolbar_no_pause_filters_shortcuts_alerts_ai_context_menu_and_ui_gates() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelUnset,
    ));

    let p1 = make_profile(
        70,
        "macro_desk",
        "Macro Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p2 = make_profile(
        71,
        "alt_flow",
        "Alt Flow",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );

    let normal_post = XPostBuilder::new(
        8001,
        70,
        now.as_i64() - 10_000,
        "Federal Reserve liquidity note on $BTC spot flows",
    )
    .build();
    let quote_media_post = XPostBuilder::new(
        8002,
        71,
        now.as_i64() - 20_000,
        "Chart watch with BREAKING catalyst on TAO",
    )
    .media(vec![make_photo(
        "https://pbs.twimg.com/media/photo_1.png",
        640,
        360,
    )])
    .quote(XPostContent {
        post_id: 8099,
        timestamp_ms: ts(now.as_i64() - 40_000),
        x_user_id: 70,
        text_segments: vec![XTextSegment {
            text: SmolStr::new("Quoted orderflow update"),
            url: None,
        }],
        media: Vec::new(),
    })
    .build();
    let repost_post = XPostBuilder::new(8003, 71, now.as_i64() - 30_000, "")
        .repost_of(
            XPostContent {
                post_id: 8088,
                timestamp_ms: ts(now.as_i64() - 50_000),
                x_user_id: 70,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new("Reposted SPAM_WORD bulletin about $DOGE"),
                    url: None,
                }],
                media: Vec::new(),
            },
            None,
        )
        .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p1.clone(), XSelectionStatus::Active, 0, 30),
            make_selection(p2.clone(), XSelectionStatus::Active, 0, 30),
        ]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![normal_post, quote_media_post, repost_post],
            profiles: vec![p1.clone(), p2],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HarnessOptions {
            translator: Some(Arc::clone(&translator)),
            size: (980.0, 720.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 3);
    wait_for_sparklines(&mut h);

    assert!(
        audio.recorded_cues().is_empty(),
        "initial backfill must suppress sound alerts"
    );
    assert!(
        h.spy.toasts().is_empty(),
        "initial backfill must suppress toast alerts"
    );

    let tb_root = widget_ref(&h).toolbar().expect("tb").toolbar_root();
    let tb_icons = icons_in_subtree(h.window(), tb_root);
    assert!(
        !tb_icons.contains(&IconName::Pause),
        "toolbar must have ZERO manual Pause button"
    );
    for node in h.dom_nodes() {
        if is_descendant(h.window(), node.id, tb_root) {
            assert!(
                !node
                    .text
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case("Pause")),
                "toolbar must not render Pause text"
            );
            assert!(
                !node
                    .a11y_label
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains("pause")),
                "toolbar must not expose a Pause control"
            );
        }
    }

    let filter_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, filter_pop, "Show reposts");
    assert_eq!(widget_ref(&h).engine().matched_count, 2);
    click_switch_in_popover(&mut h, filter_pop, "Show quote posts");
    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    click_switch_in_popover(&mut h, filter_pop, "Show quote posts");
    click_switch_in_popover(&mut h, filter_pop, "Media only");
    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    click_switch_in_popover(&mut h, filter_pop, "Media only");
    click_switch_in_popover(&mut h, filter_pop, "Show reposts");
    assert_eq!(widget_ref(&h).engine().matched_count, 3);

    let hl_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, filter_pop)
                && n.a11y_label.as_deref() == Some("Highlight keywords")
        })
        .expect("highlight keywords input")
        .id;
    h.click_node(hl_input);
    h.type_text("breaking");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(
        widget_ref(&h).config_ref().filter.highlight_keywords,
        vec![SmolStr::new_static("breaking")]
    );
    click_switch_in_popover(&mut h, filter_pop, "Starred only");
    assert_eq!(widget_ref(&h).engine().matched_count, 0);
    click_switch_in_popover(&mut h, filter_pop, "Starred only");
    assert_eq!(widget_ref(&h).engine().matched_count, 3);

    let mute_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, filter_pop)
                && n.a11y_label.as_deref() == Some("Mute keywords")
        })
        .expect("mute keywords input")
        .id;
    h.click_node(mute_input);
    h.type_text("spam_word");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().matched_count, 2);

    click_text_in_subtree(&mut h, filter_pop, "Reset");
    assert_eq!(widget_ref(&h).engine().matched_count, 3);
    assert!(widget_ref(&h).config_ref().filter.mute_keywords.is_empty());
    close_toolbar_popover(&mut h);

    let body_root = widget_ref(&h).view().expect("view").body_root();
    {
        let (win, _) = h.headless.window_and_reactive_mut(h.win).expect("win");
        let _ = win.focus_node(body_root, false);
    }
    h.key_tap(KeyCode::Slash, Modifiers::empty());
    h.pump_until_idle(20);
    assert!(
        widget_ref(&h)
            .toolbar()
            .expect("tb")
            .is_search_focused(h.window())
    );
    h.type_text("Federal");
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).engine().matched_count, 3);
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(20);
    assert!(
        !widget_ref(&h)
            .toolbar()
            .expect("tb")
            .is_search_focused(h.window())
    );

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            8101,
            70,
            clock.now_ms().as_i64(),
            "Routine spot volume update",
        )
        .build(),
        vec![p1.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(8101).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_POST.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "Regular posts");
    close_toolbar_popover(&mut h);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(8102, 70, clock.now_ms().as_i64(), "Another routine update").build(),
        vec![p1.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(8102).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_POST.as_str()), 0);
    assert_eq!(h.spy.toasts().len(), 1);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            8103,
            70,
            clock.now_ms().as_i64(),
            "BREAKING keyword match dispatch",
        )
        .build(),
        vec![p1],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(8103).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 1);
    assert_eq!(h.spy.toasts()[0].tone, ToastTone::Warning);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "Sound alerts");
    click_switch_in_popover(&mut h, alerts_pop, "Popup alerts");
    close_toolbar_popover(&mut h);
    assert_eq!(
        widget_ref(&h).toolbar().expect("tb").alerts_button_icon(),
        Some(IconName::BellSlash)
    );

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    assert_contains_text(h.window(), "Settings");
    close_toolbar_popover(&mut h);

    translator.set_status(LocalTranslationStatus::Ready);
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(40);
    let ai_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Ai);
    click_switch_in_popover(&mut h, ai_pop, "自动翻译");
    close_toolbar_popover(&mut h);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(60);
    assert_contains_text(h.window(), "[TR:zh]");

    h.set_language(Locale::En);
    h.pump_until_idle(60);

    let target_slot = find_slot_for_post_id(&h, 8002).expect("slot 8002");
    right_click_slot(&mut h, target_slot);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("context menu open");
    click_text_in_subtree(&mut h, menu_node, "Focus @alt_flow");
    assert_eq!(widget_ref(&h).author_focus(), Some(71));
    assert!(
        widget_ref(&h)
            .engine()
            .rows
            .iter()
            .filter_map(|r| match *r {
                DisplayRow::Post { post_id, .. } => widget_ref(&h).engine().get_by_id(post_id),
                DisplayRow::DayHeader { .. } => None,
            })
            .all(|post| post.monitored_owner_id() == 71)
    );

    let filter_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    assert_contains_text(h.window(), "Focused on @alt_flow");
    click_text_in_subtree(&mut h, filter_pop, "Clear");
    assert_eq!(widget_ref(&h).author_focus(), None);
    close_toolbar_popover(&mut h);

    let slot_8001 = find_slot_for_post_id(&h, 8001).expect("slot 8001");
    right_click_slot(&mut h, slot_8001);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("menu");
    click_text_in_subtree(&mut h, menu_node, "Star @macro_desk");
    assert!(widget_ref(&h).config_ref().is_starred_user(70));

    h.spy.clear_clipboard();
    h.spy.clear_open_urls();
    let slot_8001 = find_slot_for_post_id(&h, 8001).expect("slot 8001");
    right_click_slot(&mut h, slot_8001);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("menu");
    click_text_in_subtree(&mut h, menu_node, "Copy post text");
    assert!(
        h.spy
            .clipboard()
            .last()
            .is_some_and(|c| c.contains("Federal Reserve liquidity note"))
    );

    let slot_8001 = find_slot_for_post_id(&h, 8001).expect("slot 8001");
    right_click_slot(&mut h, slot_8001);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("menu");
    click_text_in_subtree(&mut h, menu_node, "Copy post link");
    assert_eq!(
        h.spy.clipboard().last().map(SmolStr::as_str),
        Some("https://x.com/macro_desk/status/8001")
    );

    let slot_8001 = find_slot_for_post_id(&h, 8001).expect("slot 8001");
    right_click_slot(&mut h, slot_8001);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("menu");
    click_text_in_subtree(&mut h, menu_node, "Open on X");
    assert_eq!(
        h.spy.open_urls().last().map(SmolStr::as_str),
        Some("https://x.com/macro_desk/status/8001")
    );

    let slot_8002 = find_slot_for_post_id(&h, 8002).expect("slot 8002");
    right_click_slot(&mut h, slot_8002);
    let menu_node = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("menu");
    click_text_in_subtree(&mut h, menu_node, "Mute @alt_flow");
    assert!(widget_ref(&h).config_ref().is_muted_user(71));
    assert!(first_visible_post_slot(&h) < widget_ref(&h).view().expect("v").row_slot_count());

    h.run_standard_ui_gates();
}

#[test]
fn r1_cold_start_none_entitlements_wakes_ws_without_false_lock() {
    let now = default_now_ms();
    let hub = Arc::new(InMemoryKytrixHub::new());
    register_default_media(&hub);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p1 = make_profile(
        101,
        "cold_desk",
        "Cold Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p1.clone(),
            XSelectionStatus::Active,
            1,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPostBuilder::new(
                    10_101,
                    101,
                    now.as_i64() - 10_000,
                    "Cold start $BTC dispatch",
                )
                .build(),
            ],
            profiles: vec![p1.clone()],
        });
    }

    let cold_src = Arc::new(ColdStartKytrixSource::new(Arc::clone(&hub)));
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        audio,
        HarnessOptions {
            source_override: Some(
                Arc::clone(&cold_src) as Arc<dyn kytrix_model::ports::KytrixDataSource>
            ),
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );

    h.pump_until(Duration::from_secs(3), |_| {
        cold_src.selections_calls() >= 1 && cold_src.subscribe_x_calls() >= 1
    });
    h.pump_until_idle(30);

    assert_eq!(
        widget_ref(&h).view().expect("view").empty_state_kind(),
        Some(EmptyViewKind::Loading),
        "initial entitlements=None must stay in Loading, never Unentitled"
    );
    assert_contains_text(h.window(), "Loading...");
    assert_not_contains_text(h.window(), "requires an active subscription");
    assert_eq!(cold_src.selections_calls(), 1);
    assert_eq!(cold_src.subscribe_x_calls(), 1);

    cold_src.release_gate();
    hub.set_entitlements(Some(entitled_session(10)));
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().quota_limit == 10
    });
    h.pump_until_idle(40);

    assert_eq!(
        widget_ref(&h).view().expect("view").empty_state_kind(),
        None
    );
    assert_eq!(widget_ref(&h).engine().quota_limit, 10);
    assert_contains_text(h.window(), "Cold start $BTC dispatch");
    assert_eq!(
        cold_src.selections_calls(),
        1,
        "None -> Some(10) must not refetch selections"
    );
    assert_eq!(
        cold_src.subscribe_x_calls(),
        1,
        "None -> Some(10) must not restart running stream"
    );

    hub.set_entitlements(Some(entitled_session(0)));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .view()
            .and_then(|v| v.empty_state_kind())
            == Some(EmptyViewKind::Unentitled)
    });
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "requires an active subscription");

    hub.set_entitlements(Some(entitled_session(10)));
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .view()
            .and_then(|v| v.empty_state_kind())
            .is_none()
            && widget_ref(harness).engine().quota_limit == 10
            && cold_src.subscribe_x_calls() >= 2
    });
    h.pump_until_idle(40);
    assert_not_contains_text(h.window(), "requires an active subscription");
    assert_contains_text(h.window(), "Cold start $BTC dispatch");

    hub.set_entitlements(None);
    std::thread::sleep(Duration::from_millis(30));
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).view().expect("view").empty_state_kind(),
        None,
        "transient None after active session must NOT lock to Unentitled"
    );
    assert_not_contains_text(h.window(), "requires an active subscription");

    clock.advance_ms(2_000);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_102,
            101,
            clock.now_ms().as_i64(),
            "Transient None stream continuity $ETH check",
        )
        .build(),
        vec![p1],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_102).is_some()
    });
    h.pump_until_idle(140);
    assert_contains_text(h.window(), "Transient None stream continuity");
}

#[test]
fn r2_accounts_modal_split_picker_layout_and_narrow_fallback() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(5);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p_active = make_profile(
        201,
        "alpha_desk",
        "Alpha Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p_paused = make_profile(
        202,
        "beta_paused",
        "Beta Paused",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );
    let p_new = make_profile(
        203,
        "gamma_new",
        "Gamma Macro",
        "https://pbs.twimg.com/profile_images/3/avatar.png",
        true,
    );
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p_active.clone(), XSelectionStatus::Active, 2, 30),
            make_selection(p_paused.clone(), XSelectionStatus::PausedByQuota, 2, 30),
        ]);
        st.x_resolved_profiles
            .insert(SmolStr::new_static("gamma_new"), Ok(p_new));
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPostBuilder::new(10_201, 201, now.as_i64() - 10_000, "Split picker $BTC flow")
                    .build(),
            ],
            profiles: vec![p_active, p_paused],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Avatar,
                "https://pbs.twimg.com/profile_images/1/avatar.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    let acc_btn = widget_ref(&h).toolbar().expect("tb").accounts_btn_node();
    h.click_node(acc_btn);
    h.pump_until_idle(60);

    let dom = widget_ref(&h).accounts_modal_dom().expect("acc dom");
    let left_r = h.rect_of(dom.left_col_node());
    let right_r = h.rect_of(dom.right_col_node());
    assert!(
        left_r.origin.x.value() + left_r.size.width.value() <= right_r.origin.x.value() + 1.0,
        "wide modal must render left list strictly left of right add panel: left={left_r:?} right={right_r:?}"
    );
    assert!(
        h.rect_of(dom.split_separator_node()).size.width.value() >= 0.5,
        "wide split must show vertical separator"
    );
    assert!(
        (h.rect_of(dom.resolve_btn_node()).size.height.value() - 28.0).abs() <= 0.5,
        "resolve button must use ControlSize::Sm (28px)"
    );
    assert!(
        (h.rect_of(dom.resolve_input_handle().root())
            .size
            .height
            .value()
            - 28.0)
            .abs()
            <= 0.5,
        "resolve input must use ControlSize::Sm (28px)"
    );
    assert!(
        (h.rect_of(dom.filter_input_handle().root())
            .size
            .height
            .value()
            - 28.0)
            .abs()
            <= 0.5,
        "filter input must use ControlSize::Sm (28px)"
    );
    assert_contains_text(h.window(), "Monitored accounts");
    assert_contains_text(h.window(), "Add X account");
    assert_contains_text(h.window(), "Monitored: 2/5");
    assert_contains_text(h.window(), "30d swaps: 2/30");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "accounts_modal_en.png");

    let resolve_text = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .resolve_input_handle()
        .text_node();
    h.click_node(resolve_text);
    h.type_text("https://x.com/gamma_new");
    h.pump_until_idle(40);
    let resolve_btn = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .resolve_btn_node();
    h.click_node(resolve_btn);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .accounts_modal_dom()
            .and_then(|d| d.add_resolved_btn_node())
            .is_some()
    });
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Avatar,
                "https://pbs.twimg.com/profile_images/3/avatar.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    let add_btn = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .add_resolved_btn_node()
        .expect("add resolved btn");
    assert!(
        (h.rect_of(add_btn).size.height.value() - 28.0).abs() <= 0.5,
        "add resolved button must use ControlSize::Sm (28px)"
    );
    assert_contains_text(h.window(), "@gamma_new");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    assert_contains_text(h.window(), "监控的 X 账号");
    assert_contains_text(h.window(), "已监控账号");
    assert_contains_text(h.window(), "添加 X 账号");
    assert_contains_text(h.window(), "已监控：2/5");
    assert_contains_text(h.window(), "30天替换：2/30");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "accounts_split_zh.png");

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    let add_btn_en = widget_ref(&h)
        .accounts_modal_dom()
        .expect("acc dom")
        .add_resolved_btn_node()
        .expect("add btn");
    h.click_node(add_btn_en);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().selections.len() == 3
    });
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "Monitored: 3/5");

    let modal_panel = widget_ref(&h).accounts_modal_panel().expect("panel");
    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Star account @gamma_new",
    );
    assert!(widget_ref(&h).config_ref().is_starred_user(203));

    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Mute account @gamma_new",
    );
    assert!(widget_ref(&h).config_ref().is_muted_user(203));

    click_a11y_in_subtree(
        &mut h,
        modal_panel,
        accesskit::Role::Button,
        "Remove @gamma_new",
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().selections.len() == 2
    });
    h.pump_until_idle(40);
    assert!(!widget_ref(&h).config_ref().is_starred_user(203));
    assert!(!widget_ref(&h).config_ref().is_muted_user(203));

    h.resize(560.0, 700.0);
    h.pump_until_idle(60);
    let narrow_dom = widget_ref(&h).accounts_modal_dom().expect("acc dom");
    let n_left = h.rect_of(narrow_dom.left_col_node());
    let n_right = h.rect_of(narrow_dom.right_col_node());
    assert!(
        n_left.origin.y.value() + n_left.size.height.value() <= n_right.origin.y.value() + 1.0,
        "narrow < 660px viewport must collapse to single column: left={n_left:?} right={n_right:?}"
    );
    assert!(
        h.rect_of(narrow_dom.split_separator_node())
            .size
            .width
            .value()
            <= 0.5,
        "narrow single-column modal must hide vertical separator"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn r3_r5_monitored_only_starred_mute_and_repost_context_menu() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let elon = make_profile(
        1001,
        "elonmusk",
        "Elon Musk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let mike = make_profile(
        2002,
        "mikepat711",
        "Mike Pat",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );
    let unmon = make_profile(
        3003,
        "unfollowed_legacy",
        "Unfollowed Legacy",
        "https://pbs.twimg.com/profile_images/3/avatar.png",
        false,
    );

    let repost_post = XPostBuilder::new(10_301, 1001, now.as_i64() - 10_000, "")
        .repost_of(
            XPostContent {
                post_id: 10_399,
                timestamp_ms: ts(now.as_i64() - 20_000),
                x_user_id: 2002,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new("Original engineering thread reposted by monitored account"),
                    url: None,
                }],
                media: Vec::new(),
            },
            None,
        )
        .build();
    let unmonitored_post = XPostBuilder::new(
        10_302,
        3003,
        now.as_i64() - 30_000,
        "Cached post from unmonitored account",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            elon.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![repost_post, unmonitored_post],
            profiles: vec![elon, mike, unmon],
        });
    }

    let cfg = XFeedConfig {
        starred_user_ids: vec![2002, 3003],
        muted_user_ids: vec![2002, 3003],
        ..XFeedConfig::default()
    };

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            config: cfg,
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 2);

    {
        let eng = widget_ref(&h).engine();
        let cur_cfg = widget_ref(&h).config_ref();
        assert_eq!(
            eng.matched_count, 2,
            "forced unmonitored muted IDs must never hide posts"
        );
        let p_rep = eng.get_by_id(10_301).expect("repost");
        let p_unmon = eng.get_by_id(10_302).expect("unmon");
        assert!(!eng.is_post_starred_account(p_rep, cur_cfg));
        assert!(!eng.is_post_starred_account(p_unmon, cur_cfg));
        assert!(!eng.is_post_muted(p_rep, cur_cfg));
        assert!(!eng.is_post_muted(p_unmon, cur_cfg));
    }

    let slot_rep = find_slot_for_post_id(&h, 10_301).expect("repost slot");
    right_click_slot(&mut h, slot_rep);
    let menu_en = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("repost menu");
    let menu_en_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, menu_en))
        .filter_map(|n| n.text)
        .collect();
    assert!(menu_en_texts.iter().any(|t| t == "Star @elonmusk"));
    assert!(menu_en_texts.iter().any(|t| t == "Mute @elonmusk"));
    assert!(menu_en_texts.iter().any(|t| t == "Focus @elonmusk"));
    assert!(
        menu_en_texts
            .iter()
            .all(|t| !t.contains("mikepat711") && !t.contains("Priority")),
        "repost menu must target monitored reposter @elonmusk only, got {menu_en_texts:?}"
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    let slot_rep_zh = find_slot_for_post_id(&h, 10_301).expect("repost slot zh");
    right_click_slot(&mut h, slot_rep_zh);
    let menu_zh = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("repost menu zh");
    let menu_zh_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, menu_zh))
        .filter_map(|n| n.text)
        .collect();
    assert!(menu_zh_texts.iter().any(|t| t == "特别关注 @elonmusk"));
    assert!(menu_zh_texts.iter().any(|t| t == "静音 @elonmusk"));
    assert!(menu_zh_texts.iter().any(|t| t == "仅看 @elonmusk"));
    assert!(
        menu_zh_texts
            .iter()
            .all(|t| !t.contains("mikepat711") && !t.contains("高优")),
        "ZH repost menu must not mention @mikepat711 or legacy label: {menu_zh_texts:?}"
    );
    click_text_in_subtree(&mut h, menu_zh, "特别关注 @elonmusk");

    assert!(widget_ref(&h).config_ref().is_starred_user(1001));
    assert!(widget_ref(&h).engine().is_post_starred_account(
        widget_ref(&h).engine().get_by_id(10_301).expect("repost"),
        widget_ref(&h).config_ref(),
    ));
    assert_contains_text(h.window(), "特别关注");
    assert_not_contains_text(h.window(), "高优");

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    assert_contains_text(h.window(), "Starred");
    assert_not_contains_text(h.window(), "Priority");

    let slot_unmon = find_slot_for_post_id(&h, 10_302).expect("unmonitored slot");
    right_click_slot(&mut h, slot_unmon);
    let menu_unmon = widget_ref(&h)
        .view()
        .expect("view")
        .active_context_menu_node()
        .expect("unmonitored menu");
    let unmon_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, menu_unmon))
        .filter_map(|n| n.text)
        .collect();
    assert!(unmon_texts.iter().any(|t| t == "Copy post text"));
    assert!(unmon_texts.iter().any(|t| t == "Copy post link"));
    assert!(unmon_texts.iter().any(|t| t == "Open on X"));
    assert!(
        unmon_texts.iter().all(|t| {
            !t.starts_with("Star ")
                && !t.starts_with("Unstar ")
                && !t.starts_with("Mute ")
                && !t.starts_with("Unmute ")
                && !t.starts_with("Focus ")
                && !t.starts_with("Clear @")
                && !t.contains("unfollowed_legacy")
        }),
        "unmonitored owner context menu must hide all 3 account items: {unmon_texts:?}"
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);
}

#[test]
fn r4_sticky_day_header_clips_rows_and_blocks_clicks() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p1 = make_profile(
        401,
        "sticky_desk",
        "Sticky Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let mut posts = Vec::new();
    for i in 0..14u64 {
        posts.push(
            XPostBuilder::new(
                10_400 + (30 - i),
                401,
                now.as_i64() - ((i as i64) * 60_000 + 30_000),
                &format!(
                    "Today flow #{i}: $BTC spot bids stay firm while NVDA and TAO lead turnover"
                ),
            )
            .backfill(true)
            .build(),
        );
    }
    for i in 0..14u64 {
        posts.push(
            XPostBuilder::new(
                10_400 + (14 - i),
                401,
                now.as_i64() - MILLIS_PER_DAY - ((i as i64) * 60_000 + 30_000),
                &format!("Yesterday archive #{i}: $ETH spot liquidity tracks macro yields"),
            )
            .backfill(true)
            .build(),
        );
    }
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p1.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts,
            profiles: vec![p1],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 620.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 28);
    wait_for_sparklines(&mut h);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);

    wheel_feed_down(&mut h, 3, 120.0);
    h.pump_until_idle(60);
    let mid_scroll = widget_ref(&h).scroll_y();
    assert!(mid_scroll > 100.0);
    let sticky_mid = widget_ref(&h)
        .engine()
        .sticky_day_header(mid_scroll)
        .expect("sticky mid");
    assert!(sticky_mid.push_y.abs() < 0.5);
    assert_no_feed_content_under_sticky_header(&h);
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "sticky_scroll_mid_zh.png");

    let sticky_node = widget_ref(&h).view().expect("view").sticky_header_node();
    let sticky_rect = painted_unclipped_rect(h.window(), sticky_node);
    let sticky_cx = (sticky_rect[0] + sticky_rect[2]) * 0.5;
    let sticky_cy = (sticky_rect[1] + sticky_rect[3]) * 0.5;
    h.click(sticky_cx, sticky_cy);
    h.pump_until_idle(60);
    assert_eq!(
        widget_ref(&h).presentation(),
        InspectorPresentation::Closed,
        "clicking sticky header must NOT open post detail underneath"
    );
    assert_eq!(widget_ref(&h).selected_post_id(), None);

    let y_before_wheel = widget_ref(&h).scroll_y();
    h.wheel_px(sticky_cx, sticky_cy, 0.0, 64.0, Modifiers::empty());
    h.pump_until_idle(60);
    assert!(
        widget_ref(&h).scroll_y() > y_before_wheel + 10.0,
        "wheel over sticky header must still scroll feed"
    );
    assert_no_feed_content_under_sticky_header(&h);

    let second_header_y = {
        let eng = widget_ref(&h).engine();
        assert!(eng.day_headers.len() >= 2);
        eng.row_offsets[eng.day_headers[1].0]
    };
    let delta_to_push = (second_header_y - 14.0) - widget_ref(&h).scroll_y();
    wheel_feed_down(&mut h, 1, delta_to_push);
    h.pump_until_idle(60);
    let sticky_push = widget_ref(&h)
        .engine()
        .sticky_day_header(widget_ref(&h).scroll_y())
        .expect("sticky push");
    assert!(
        sticky_push.push_y < -0.5 && sticky_push.push_y > -DAY_HEADER_HEIGHT_PX + 0.5,
        "expected cross-day push state, got push_y={}",
        sticky_push.push_y
    );
    assert_no_feed_content_under_sticky_header(&h);
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn r6_inspector_minimal_top_icon_bar_and_right_aligned_two_line_time() {
    let now = default_now_ms();
    let post_ts_ms = now.as_i64() - 120_000;
    let post_ts = ts(post_ts_ms);
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Ready,
    ));

    let p = make_profile(
        601,
        "inspector_desk",
        "Inspector Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let long_body = "INSPECTOR_LEAD_LINE: Detailed spot market commentary on $BTC and NVDA institutional flows. \
        Paragraph one explains orderbook depth expansion across primary venues during overlapping sessions. \
        Paragraph two tracks options dealer gamma positioning near key strike boundaries and ETF creations. \
        Paragraph three reviews sovereign reserve rebalancing, treasury auction bid-to-cover ratios, and credit spreads. \
        Paragraph four details custody inflow velocity, cross-exchange basis compression, and prime brokerage funding. \
        Paragraph five summarizes semiconductor supply chain channel checks, rack shipment pacing, and AI capex guidance. \
        Paragraph six concludes with risk management checkpoints, liquidity window timings, and macro event calendars. \
        INSPECTOR_TAIL_MARKER_44556.";

    let post = XPostBuilder::new(10_601, 601, post_ts_ms, long_body)
        .media(vec![
            make_photo("https://pbs.twimg.com/media/photo_1.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_2.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_3.png", 640, 360),
            make_photo("https://pbs.twimg.com/media/photo_4.png", 640, 360),
        ])
        .quote(XPostContent {
            post_id: 10_699,
            timestamp_ms: ts(post_ts_ms - 60_000),
            x_user_id: 601,
            text_segments: vec![XTextSegment {
                text: SmolStr::new(
                    "Quoted desk memo: spot execution desks report tight two-way liquidity across sessions.",
                ),
                url: None,
            }],
            media: Vec::new(),
        })
        .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post],
            profiles: vec![p],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            translator: Some(Arc::clone(&translator)),
            size: (960.0, 560.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    wait_for_sparklines(&mut h);

    let slot = find_slot_for_post_id(&h, 10_601).expect("slot");
    click_slot_body(&mut h, slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_2.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    let docked = widget_ref(&h).docked_inspector().expect("docked");
    let dock_root = docked.root();
    let top_bar = docked.top_bar_node();
    let top_bar_rect = painted_unclipped_rect(h.window(), top_bar);
    assert!(
        (top_bar_rect[3] - top_bar_rect[1] - 32.0).abs() <= 0.5,
        "inspector top bar must be 32px tall, got {:.2}",
        top_bar_rect[3] - top_bar_rect[1]
    );

    let top_bar_texts: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, top_bar)
                && n.kind == "Text"
                && n.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        })
        .filter_map(|n| n.text)
        .collect();
    assert!(
        top_bar_texts.is_empty(),
        "top bar must have blank left and icon-only right buttons, found text: {top_bar_texts:?}"
    );

    let top_bar_btns: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, top_bar)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .map(|n| n.id)
        .collect();
    let expected_btns = [
        docked.copy_text_btn_node(),
        docked.copy_link_btn_node(),
        docked.open_on_x_btn_node(),
        docked.close_btn_node(),
    ];
    assert_eq!(
        top_bar_btns.len(),
        4,
        "docked top bar must have strictly 4 icon-only buttons"
    );
    let top_bar_icons = icons_in_subtree(h.window(), top_bar);
    for icon in [
        IconName::Copy,
        IconName::Link,
        IconName::ExternalLink,
        IconName::Close,
    ] {
        assert!(
            top_bar_icons.contains(&icon),
            "top bar missing icon {icon:?}"
        );
    }
    let top_bar_mid_x = (top_bar_rect[0] + top_bar_rect[2]) * 0.5;
    for btn in expected_btns {
        assert!(top_bar_btns.contains(&btn));
        assert!(
            h.window()
                .tooltip(btn)
                .is_some_and(|t| !t.trim().is_empty()),
            "top bar button {btn:?} must have non-empty tooltip"
        );
        let br = painted_unclipped_rect(h.window(), btn);
        assert!(
            br[0] > top_bar_mid_x - 20.0,
            "top bar button must be right-aligned"
        );
    }

    for forbidden in [
        "Focus this author",
        "Mark priority",
        "Star account",
        "Mute account",
        "Priority",
    ] {
        let found = h.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dock_root)
                && (n.text.as_deref().is_some_and(|t| t.contains(forbidden))
                    || n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.contains(forbidden)))
        });
        assert!(
            !found,
            "inspector must not contain removed bottom control {forbidden:?}"
        );
    }

    let expected_hms = format_hms_local(post_ts, UtcOffset::UTC);
    let expected_date = format_iso_date_local(post_ts, UtcOffset::UTC);
    let expected_full = format_full_timestamp(post_ts, UtcOffset::UTC);
    let time_col = docked.time_col_node();
    assert_eq!(h.window().tooltip(time_col), Some(expected_full.as_str()));

    let author_name_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dock_root)
                && n.text.as_deref() == Some("Inspector Desk")
        })
        .expect("inspector author name")
        .id;
    let hms_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, time_col)
                && n.text.as_deref() == Some(expected_hms.as_str())
        })
        .expect("time hms node")
        .id;
    let date_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, time_col)
                && n.text.as_deref() == Some(expected_date.as_str())
        })
        .expect("time date node")
        .id;
    let author_r = painted_unclipped_rect(h.window(), author_name_node);
    let hms_r = painted_unclipped_rect(h.window(), hms_node);
    let date_r = painted_unclipped_rect(h.window(), date_node);
    assert!(
        top_bar_rect[3] <= author_r[1] + 2.0,
        "top bar must sit above scroll body"
    );
    assert!(
        hms_r[1] < date_r[1],
        "HH:MM:SS must sit above YYYY-MM-DD in 2-line timestamp"
    );
    assert!(
        hms_r[0] > author_r[0] && date_r[0] > author_r[0],
        "2-line timestamp must be far-right relative to author name"
    );

    let body_text_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dock_root)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.contains("INSPECTOR_LEAD_LINE"))
        })
        .expect("inspector body text")
        .id;
    let body_card = h.window().parent(body_text_node).expect("body card");
    let tr_btn = docked.translate_btn_node();
    assert!(is_descendant(h.window(), tr_btn, body_card));
    let tr_r = painted_unclipped_rect(h.window(), tr_btn);
    let body_r = painted_unclipped_rect(h.window(), body_text_node);
    let card_r = painted_unclipped_rect(h.window(), body_card);
    assert!(
        tr_r[3] <= body_r[1] + 1.0,
        "translate button must sit above body_text inside body_card"
    );
    assert!(
        tr_r[0] > card_r[0] + (card_r[2] - card_r[0]) * 0.4 && (card_r[2] - tr_r[2]) <= 16.0,
        "translate button must be top-right aligned inside body_card: tr={tr_r:?} card={card_r:?}"
    );
    assert_eq!(
        first_visible_text_in(&h, tr_btn).as_deref(),
        Some("Translate")
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "detail_docked_en.png");

    let top_ys_before: Vec<f32> = expected_btns
        .iter()
        .map(|&b| painted_unclipped_rect(h.window(), b)[1])
        .collect();
    let body_y_before = painted_unclipped_rect(h.window(), body_text_node)[1];
    let dock_r = painted_unclipped_rect(h.window(), dock_root);
    let scroll_x = (dock_r[0] + dock_r[2]) * 0.5;
    let scroll_y_pos = dock_r[1] + (dock_r[3] - dock_r[1]) * 0.65;
    for _ in 0..8 {
        h.wheel_px(scroll_x, scroll_y_pos, 0.0, 90.0, Modifiers::empty());
    }
    h.pump_until_idle(60);
    let body_y_after = painted_unclipped_rect(h.window(), body_text_node)[1];
    assert!(
        body_y_after < body_y_before - 10.0,
        "inspector body must scroll vertically: before={body_y_before} after={body_y_after}"
    );
    for (idx, &btn) in expected_btns.iter().enumerate() {
        let y_after = painted_unclipped_rect(h.window(), btn)[1];
        assert!(
            (y_after - top_ys_before[idx]).abs() < 0.5,
            "top bar button {idx} moved on body scroll: before={} after={y_after}",
            top_ys_before[idx]
        );
    }

    for _ in 0..8 {
        h.wheel_px(scroll_x, scroll_y_pos, 0.0, -90.0, Modifiers::empty());
    }
    h.pump_until_idle(60);

    let tr_calls_before = translator.calls();
    click_node_visual(&mut h, tr_btn);
    h.pump_until(Duration::from_secs(3), |_| {
        translator.calls() > tr_calls_before
    });
    h.pump_until_idle(60);
    assert_eq!(
        first_visible_text_in(&h, tr_btn).as_deref(),
        Some("Original")
    );
    assert_contains_text(h.window(), "[TR:en]");

    click_node_visual(&mut h, tr_btn);
    h.pump_until_idle(60);
    assert_eq!(
        first_visible_text_in(&h, tr_btn).as_deref(),
        Some("Translate")
    );
    assert_not_contains_text(h.window(), "[TR:en]");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    let tr_btn_zh = widget_ref(&h)
        .docked_inspector()
        .expect("docked zh")
        .translate_btn_node();
    assert_eq!(
        first_visible_text_in(&h, tr_btn_zh).as_deref(),
        Some("翻译")
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "detail_docked_zh.png");

    let tr_calls_zh = translator.calls();
    click_node_visual(&mut h, tr_btn_zh);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > tr_calls_zh);
    h.pump_until_idle(60);
    assert_eq!(
        first_visible_text_in(&h, tr_btn_zh).as_deref(),
        Some("原文")
    );
    assert_contains_text(h.window(), "[TR:zh]");

    click_node_visual(&mut h, tr_btn_zh);
    h.pump_until_idle(60);
    assert_eq!(
        first_visible_text_in(&h, tr_btn_zh).as_deref(),
        Some("翻译")
    );

    let close_btn_zh = widget_ref(&h)
        .docked_inspector()
        .expect("docked zh")
        .close_btn_node();
    click_node_visual(&mut h, close_btn_zh);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Closed);

    h.set_language(Locale::En);
    h.resize(540.0, 620.0);
    h.pump_until_idle(60);
    let slot_modal = find_slot_for_post_id(&h, 10_601).expect("modal slot");
    click_slot_body(&mut h, slot_modal);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Modal);
    let modal_panel = widget_ref(&h)
        .inspector_modal_panel()
        .expect("modal inspector");
    let copy_btn_in_modal = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, modal_panel)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Copy post text")
        })
        .expect("copy button in modal top bar")
        .id;
    let modal_top_bar = h.window().parent(copy_btn_in_modal).expect("modal top bar");
    let modal_top_bar_btns: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, modal_top_bar)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .filter_map(|n| n.a11y_label)
        .collect();
    assert_eq!(
        modal_top_bar_btns,
        vec![
            "Copy post text".to_string(),
            "Copy post link".to_string(),
            "Open on X".to_string(),
        ],
        "modal inspector top bar must have strictly 3 buttons without duplicate Close"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn r7_r8_lightbox_image_and_video_only_open_on_x() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        701,
        "visual_desk",
        "Visual Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let img_post = XPostBuilder::new(
        10_701,
        701,
        now.as_i64() - 10_000,
        "Multi-chart $BTC photo lightbox check",
    )
    .media(vec![
        make_photo("https://pbs.twimg.com/media/photo_1.png", 640, 360),
        make_photo("https://pbs.twimg.com/media/photo_2.png", 640, 360),
    ])
    .build();
    let vid_post = XPostBuilder::new(
        10_702,
        701,
        now.as_i64() - 20_000,
        "FOMC briefing video lightbox check",
    )
    .media(vec![make_video(
        "https://video.twimg.com/ext_tw_video/7/clip.mp4",
        "https://pbs.twimg.com/media/photo_3.png",
    )])
    .build();
    let gif_post = XPostBuilder::new(
        10_703,
        701,
        now.as_i64() - 30_000,
        "Orderflow GIF lightbox check",
    )
    .media(vec![make_gif(
        "https://video.twimg.com/tweet_video/7/anim.mp4",
        "https://pbs.twimg.com/media/photo_4.png",
    )])
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![img_post, vid_post, gif_post],
            profiles: vec![p],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 820.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 3);
    h.pump_until(Duration::from_secs(3), |harness| {
        let m = widget_ref(harness).media();
        m.peek(
            widget_x_feed::media::MediaTier::Thumbnail,
            "https://pbs.twimg.com/media/photo_1.png",
        )
        .is_some()
            && m.peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_3.png",
            )
            .is_some()
            && m.peek(
                widget_x_feed::media::MediaTier::Thumbnail,
                "https://pbs.twimg.com/media/photo_4.png",
            )
            .is_some()
    });
    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);

    let img_slot = find_slot_for_post_id(&h, 10_701).expect("img slot");
    let img_thumb = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(img_slot)
        .expect("img thumb");
    click_node_visual(&mut h, img_thumb);
    let img_panel = widget_ref(&h).lightbox_panel().expect("img lightbox");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Lightbox,
                "https://pbs.twimg.com/media/photo_1.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    for forbidden in ["复制媒体链接", "打开媒体", "Copy media URL", "Open media"] {
        assert_not_contains_text(h.window(), forbidden);
    }
    let open_x_btn = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .open_on_x_btn_node();
    let footer = h.window().parent(open_x_btn).expect("lightbox footer");
    let footer_btns: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, footer)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .map(|n| n.id)
        .collect();
    assert_eq!(footer_btns, vec![open_x_btn]);
    assert_eq!(
        first_visible_text_in(&h, open_x_btn).as_deref(),
        Some("在 X 中打开")
    );
    h.spy.clear_open_urls();
    h.click_node(open_x_btn);
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static(
            "https://x.com/visual_desk/status/10701"
        )]
    );
    let _ = img_panel;
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "lightbox_image_zh.png");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    let vid_slot = find_slot_for_post_id(&h, 10_702).expect("vid slot");
    let vid_thumb = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(vid_slot)
        .expect("vid thumb");
    click_node_visual(&mut h, vid_thumb);
    let vid_panel = widget_ref(&h).lightbox_panel().expect("vid lightbox");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness)
            .media()
            .peek(
                widget_x_feed::media::MediaTier::Lightbox,
                "https://pbs.twimg.com/media/photo_3.png",
            )
            .is_some()
    });
    h.pump_until_idle(60);

    for forbidden in ["复制媒体链接", "打开媒体", "Copy media URL", "Open media"] {
        assert_not_contains_text(h.window(), forbidden);
    }
    let has_video_badge = h.dom_nodes().into_iter().any(|n| {
        n.visible && is_descendant(h.window(), n.id, vid_panel) && n.text.as_deref() == Some("视频")
    });
    assert!(
        has_video_badge,
        "video lightbox must preserve top-left media badge"
    );
    let vid_open_x = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .open_on_x_btn_node();
    let vid_footer = h.window().parent(vid_open_x).expect("vid footer");
    let vid_footer_btns: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, vid_footer)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .map(|n| n.id)
        .collect();
    assert_eq!(vid_footer_btns, vec![vid_open_x]);
    h.spy.clear_open_urls();
    h.click_node(vid_open_x);
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static(
            "https://x.com/visual_desk/status/10702"
        )]
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "lightbox_video_zh.png");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(40);

    h.set_language(Locale::En);
    h.pump_until_idle(60);
    let gif_slot = find_slot_for_post_id(&h, 10_703).expect("gif slot");
    let gif_thumb = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_thumbnail_node(gif_slot)
        .expect("gif thumb");
    click_node_visual(&mut h, gif_thumb);
    let gif_panel = widget_ref(&h).lightbox_panel().expect("gif lightbox");
    h.pump_until_idle(60);
    assert!(h.dom_nodes().into_iter().any(|n| {
        n.visible && is_descendant(h.window(), n.id, gif_panel) && n.text.as_deref() == Some("GIF")
    }));
    assert_not_contains_text(h.window(), "Copy media URL");
    assert_not_contains_text(h.window(), "Open media");
    let gif_open_x = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .open_on_x_btn_node();
    let gif_footer = h.window().parent(gif_open_x).expect("gif footer");
    let gif_footer_btns: Vec<NodeId> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, gif_footer)
                && n.a11y_role == Some(accesskit::Role::Button)
        })
        .map(|n| n.id)
        .collect();
    assert_eq!(gif_footer_btns, vec![gif_open_x]);
    assert_eq!(
        first_visible_text_in(&h, gif_open_x).as_deref(),
        Some("Open on X")
    );
}

#[test]
fn r9_r10_filter_keyword_chip_padding_and_left_gutter_badges() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p_star = make_profile(
        801,
        "star_acct",
        "Starred Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p_norm = make_profile(
        802,
        "normal_acct",
        "Normal Desk",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );

    let post_one = XPostBuilder::new(
        10_801,
        802,
        now.as_i64() - 10_000,
        "Short alpha note on $BTC spot flow",
    )
    .build();
    let post_three = XPostBuilder::new(
        10_802,
        802,
        now.as_i64() - 20_000,
        "alpha fed cpi release watch",
    )
    .build();
    let post_five = XPostBuilder::new(
        10_803,
        802,
        now.as_i64() - 30_000,
        "alpha fed cpi fomc superlongkeywordtoken",
    )
    .build();
    let post_starred = XPostBuilder::new(
        10_804,
        801,
        now.as_i64() - 40_000,
        "Starred desk macro briefing without keyword hits",
    )
    .build();

    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p_star.clone(), XSelectionStatus::Active, 0, 30),
            make_selection(p_norm.clone(), XSelectionStatus::Active, 0, 30),
        ]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post_one, post_three, post_five, post_starred],
            profiles: vec![p_star, p_norm.clone()],
        });
    }

    let mut cfg = XFeedConfig::default();
    cfg.starred_user_ids.push(801);

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HarnessOptions {
            config: cfg,
            size: (960.0, 740.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 4);
    wait_for_sparklines(&mut h);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);

    let filter_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    let hl_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, filter_pop)
                && n.a11y_label.as_deref() == Some("高亮关键词")
        })
        .expect("zh highlight input")
        .id;
    for kw in ["alpha", "fed", "cpi", "fomc", "superlongkeywordtoken"] {
        click_node_visual(&mut h, hl_input);
        h.type_text(kw);
        h.key_tap(KeyCode::Enter, Modifiers::empty());
        h.pump_until_idle(40);
    }

    let mute_input = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, filter_pop)
                && n.a11y_label.as_deref() == Some("屏蔽关键词")
        })
        .expect("zh mute input")
        .id;
    click_node_visual(&mut h, mute_input);
    h.type_text("spam_noise");
    h.key_tap(KeyCode::Enter, Modifiers::empty());
    h.pump_until_idle(60);

    for chip_kw in ["alpha", "spam_noise"] {
        let kw_text_node = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, filter_pop)
                    && n.text.as_deref() == Some(chip_kw)
            })
            .unwrap_or_else(|| panic!("keyword chip text {chip_kw:?} not found"))
            .id;
        let chip_node = h.window().parent(kw_text_node).expect("chip container");
        let text_r = painted_unclipped_rect(h.window(), kw_text_node);
        let chip_r = painted_unclipped_rect(h.window(), chip_node);
        assert!(
            text_r[0] - chip_r[0] >= 7.0,
            "keyword chip {chip_kw:?} left padding broken: text.x={} chip.x={} diff={}",
            text_r[0],
            chip_r[0],
            text_r[0] - chip_r[0]
        );
    }
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "filter_popover_zh.png");
    close_toolbar_popover(&mut h);

    let slot_one = find_slot_for_post_id(&h, 10_801).expect("slot 1-kw");
    let slot_three = find_slot_for_post_id(&h, 10_802).expect("slot 3-kw");
    let slot_five = find_slot_for_post_id(&h, 10_803).expect("slot 5-kw");
    let slot_starred = find_slot_for_post_id(&h, 10_804).expect("slot starred");

    let gutter_node = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_gutter_node(slot_three)
        .expect("gutter");
    assert!(
        (h.rect_of(gutter_node).size.width.value() - TIMESTAMP_GUTTER_W_PX).abs() <= 0.5,
        "gutter width must be 72px, got {}",
        h.rect_of(gutter_node).size.width.value()
    );

    let badges_one = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_keyword_badge_nodes(slot_one);
    assert_eq!(badges_one.len(), 1);
    assert_eq!(
        first_visible_text_in(&h, badges_one[0]).as_deref(),
        Some("alpha")
    );
    assert_eq!(h.window().tooltip(badges_one[0]), Some("alpha"));

    let badges_three = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_keyword_badge_nodes(slot_three);
    assert_eq!(badges_three.len(), 3);
    let b3_rects: Vec<[f32; 4]> = badges_three
        .iter()
        .map(|&n| painted_unclipped_rect(h.window(), n))
        .collect();
    assert!(b3_rects[0][1] < b3_rects[1][1] && b3_rects[1][1] < b3_rects[2][1]);
    let (_, s3_y, _, s3_h) = slot_visual_rect(&h, slot_three);
    assert!(
        b3_rects[2][3] <= s3_y + s3_h - 1.0,
        "3rd badge must stay inside row bounds"
    );

    let badges_five = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_keyword_badge_nodes(slot_five);
    assert_eq!(badges_five.len(), 3);
    assert_eq!(
        first_visible_text_in(&h, badges_five[0]).as_deref(),
        Some("alpha")
    );
    assert_eq!(
        first_visible_text_in(&h, badges_five[1]).as_deref(),
        Some("fed")
    );
    assert_eq!(
        first_visible_text_in(&h, badges_five[2]).as_deref(),
        Some("+3")
    );
    let extra_tip = h
        .window()
        .tooltip(badges_five[2])
        .expect("+3 badge tooltip");
    assert!(extra_tip.contains("cpi"));
    assert!(extra_tip.contains("fomc"));
    assert!(extra_tip.contains("superlongkeywordtoken"));
    let b5_rects: Vec<[f32; 4]> = badges_five
        .iter()
        .map(|&n| painted_unclipped_rect(h.window(), n))
        .collect();
    assert!(b5_rects[0][1] < b5_rects[1][1] && b5_rects[1][1] < b5_rects[2][1]);
    let (_, s5_y, _, s5_h) = slot_visual_rect(&h, slot_five);
    assert!(
        b5_rects[2][3] <= s5_y + s5_h - 1.0,
        "5-keyword short 1-line row must not clip 3rd badge: badge_bottom={} row_bottom={}",
        b5_rects[2][3],
        s5_y + s5_h
    );

    for norm_slot in [slot_one, slot_three, slot_five] {
        let norm_root = widget_ref(&h)
            .view()
            .expect("view")
            .row_slot_root(norm_slot)
            .expect("slot root");
        let has_starred_badge = h.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(h.window(), n.id, norm_root)
                && n.text.as_deref() == Some("特别关注")
        });
        assert!(
            !has_starred_badge,
            "normal account with highlight keyword must NOT show Starred badge"
        );
    }
    let star_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(slot_starred)
        .expect("starred root");
    assert!(h.dom_nodes().into_iter().any(|n| {
        n.visible
            && is_descendant(h.window(), n.id, star_root)
            && n.text.as_deref() == Some("特别关注")
    }));
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "highlight_badges_zh.png");

    let filter_pop2 = open_toolbar_popover(&mut h, ToolbarPopoverKind::Filter);
    click_switch_in_popover(&mut h, filter_pop2, "仅看特别关注");
    assert_eq!(
        widget_ref(&h).engine().matched_count,
        1,
        "starred_only must keep strictly starred accounts"
    );
    assert!(find_slot_for_post_id(&h, 10_804).is_some());
    assert!(find_slot_for_post_id(&h, 10_803).is_none());
    click_switch_in_popover(&mut h, filter_pop2, "仅看特别关注");
    close_toolbar_popover(&mut h);
    assert_eq!(widget_ref(&h).engine().matched_count, 4);

    audio.clear_recorded_cues();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_809,
            802,
            clock.now_ms().as_i64(),
            "Live alpha keyword push from normal account",
        )
        .build(),
        vec![p_norm],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_809).is_some()
    });
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 1);
    assert_eq!(audio.count_cue(CUE_X_FEED_STARRED.as_str()), 0);
    assert!(
        widget_ref(&h)
            .flash_tracker()
            .has_active(h.window().clock_s(), false),
        "live keyword match must trigger row flash"
    );
    h.pump_until_idle(140);

    h.resize(340.0, 740.0);
    h.pump_until_idle(60);
    let narrow_slot = find_slot_for_post_id(&h, 10_803).expect("narrow 5-kw slot");
    let narrow_gutter = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_gutter_node(narrow_slot)
        .expect("narrow gutter");
    assert!(
        h.rect_of(narrow_gutter).size.width.value() <= 0.5,
        "340px compact mode must hide left gutter"
    );
    assert!(
        widget_ref(&h)
            .view()
            .expect("view")
            .row_slot_keyword_badge_nodes(narrow_slot)
            .is_empty()
    );
    let narrow_root = widget_ref(&h)
        .view()
        .expect("view")
        .row_slot_root(narrow_slot)
        .expect("narrow root");
    let narrow_body = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, narrow_root)
                && n.text
                    .as_deref()
                    .is_some_and(|t| t.contains("superlongkeywordtoken"))
        })
        .expect("narrow inline highlight body")
        .id;
    assert!(
        h.window()
            .text_content(narrow_body)
            .is_some_and(|tc| !tc.spans.is_empty()),
        "340px compact mode must preserve inline keyword highlight spans"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
}

#[test]
fn r11_market_popover_no_status_dots_and_longbridge_default_enabled() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, listings) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p = make_profile(
        851,
        "mkt_desk",
        "Market Desk",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let post = XPostBuilder::new(
        10_851,
        851,
        now.as_i64() - 10_000,
        "Spot check: NVDA earnings momentum alongside $BTC breakout",
    )
    .build();
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            p.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post],
            profiles: vec![p],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    wait_for_sparklines(&mut h);

    assert!(
        widget_ref(&h)
            .engine()
            .get_by_id(10_851)
            .expect("p10851")
            .entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::SpotTicker(t) if t.listing_key == listings.lb_nvda)),
        "Longbridge US Equities must match NVDA by default"
    );

    let market_pop_en = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    for forbidden in ["Connected", "Disconnected", "Enable US Equities"] {
        let found = h.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(h.window(), n.id, market_pop_en)
                && (n.text.as_deref().is_some_and(|t| t.contains(forbidden))
                    || n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.contains(forbidden)))
        });
        assert!(!found, "market popover EN must not contain {forbidden:?}");
    }
    let switches_en: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, market_pop_en)
                && n.a11y_role == Some(accesskit::Role::Switch)
        })
        .filter_map(|n| n.a11y_label)
        .collect();
    assert_eq!(switches_en, vec!["Show 24h sparklines".to_string()]);

    for crypto_name in ["Binance", "OKX", "Hyperliquid"] {
        let name_node = h
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(h.window(), n.id, market_pop_en)
                    && n.text.as_deref() == Some(crypto_name)
            })
            .unwrap_or_else(|| panic!("crypto venue {crypto_name} not found"))
            .id;
        let row = h.window().parent(name_node).expect("crypto row");
        assert_eq!(
            h.window().children(row).len(),
            4,
            "crypto row {crypto_name} must contain strictly [icon, name, up, down] with zero status dot"
        );
    }
    let lb_node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, market_pop_en)
                && n.text.as_deref() == Some("Longbridge")
        })
        .expect("Longbridge label")
        .id;
    let lb_row = h.window().parent(lb_node).expect("longbridge row");
    assert_eq!(
        h.window().children(lb_row).len(),
        2,
        "Longbridge row must contain strictly [icon, name] with zero status dot or Switch"
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "market_popover_en.png");

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);
    let market_pop_zh = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    for forbidden in ["已连接", "未连接", "启用美股现货"] {
        let found = h.dom_nodes().into_iter().any(|n| {
            n.visible
                && is_descendant(h.window(), n.id, market_pop_zh)
                && (n.text.as_deref().is_some_and(|t| t.contains(forbidden))
                    || n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.contains(forbidden)))
        });
        assert!(!found, "market popover ZH must not contain {forbidden:?}");
    }
    let switches_zh: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, market_pop_zh)
                && n.a11y_role == Some(accesskit::Role::Switch)
        })
        .filter_map(|n| n.a11y_label)
        .collect();
    assert_eq!(switches_zh, vec!["显示 24h 走势图".to_string()]);
    assert_contains_text(h.window(), "长桥");
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "market_popover_zh.png");
    close_toolbar_popover(&mut h);
}

#[test]
fn r12_r14_alerts_popover_independent_starred_and_keyword_sounds() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();

    let p_star = make_profile(
        901,
        "star_vip",
        "Star VIP",
        "https://pbs.twimg.com/profile_images/1/avatar.png",
        true,
    );
    let p_norm = make_profile(
        902,
        "norm_desk",
        "Normal Desk",
        "https://pbs.twimg.com/profile_images/2/avatar.png",
        false,
    );
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![
            make_selection(p_star.clone(), XSelectionStatus::Active, 0, 30),
            make_selection(p_norm.clone(), XSelectionStatus::Active, 0, 30),
        ]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPostBuilder::new(10_900, 902, now.as_i64() - 60_000, "Initial seed post").build(),
            ],
            profiles: vec![p_star.clone(), p_norm.clone()],
        });
    }

    let mut cfg = XFeedConfig::default();
    cfg.starred_user_ids.push(901);
    cfg.filter.add_highlight_keyword("fomc");

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HarnessOptions {
            config: cfg,
            size: (960.0, 700.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);

    h.set_language(Locale::ZhCn);
    h.pump_until_idle(60);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    let switch_labels: Vec<String> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && is_descendant(h.window(), n.id, alerts_pop)
                && n.a11y_role == Some(accesskit::Role::Switch)
        })
        .filter_map(|n| n.a11y_label)
        .collect();
    assert_eq!(
        switch_labels,
        vec![
            "声音提醒".to_string(),
            "普通动态声音".to_string(),
            "特别关注声音".to_string(),
            "关键词命中声音".to_string(),
            "弹窗提醒".to_string(),
        ]
    );
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "alerts_popover_zh.png");

    click_switch_in_popover(&mut h, alerts_pop, "普通动态声音");
    click_switch_in_popover(&mut h, alerts_pop, "关键词命中声音");
    close_toolbar_popover(&mut h);
    assert!(!widget_ref(&h).config_ref().alerts.normal_sound);
    assert!(widget_ref(&h).config_ref().alerts.starred_sound);
    assert!(!widget_ref(&h).config_ref().alerts.keyword_sound);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(5_000);
    push_live_post(
        &hub,
        XPostBuilder::new(10_901, 902, clock.now_ms().as_i64(), "Routine update").build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_901).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.recorded_cues().len(), 0);

    clock.advance_ms(1_000);
    push_live_post(
        &hub,
        XPostBuilder::new(10_902, 902, clock.now_ms().as_i64(), "FOMC watch").build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_902).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.recorded_cues().len(), 0);

    clock.advance_ms(1_000);
    push_live_post(
        &hub,
        XPostBuilder::new(10_903, 901, clock.now_ms().as_i64(), "Starred VIP note").build(),
        vec![p_star.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_903).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_STARRED.as_str()), 1);
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 0);
    assert_eq!(audio.count_cue(CUE_X_FEED_POST.as_str()), 0);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "特别关注声音");
    click_switch_in_popover(&mut h, alerts_pop, "关键词命中声音");
    close_toolbar_popover(&mut h);
    assert!(!widget_ref(&h).config_ref().alerts.starred_sound);
    assert!(widget_ref(&h).config_ref().alerts.keyword_sound);

    audio.clear_recorded_cues();
    clock.advance_ms(5_000);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_904,
            901,
            clock.now_ms().as_i64(),
            "Starred post without keyword",
        )
        .build(),
        vec![p_star.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_904).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.recorded_cues().len(), 0);

    clock.advance_ms(1_000);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_905,
            902,
            clock.now_ms().as_i64(),
            "FOMC minutes released now",
        )
        .build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_905).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 1);
    assert_eq!(audio.count_cue(CUE_X_FEED_STARRED.as_str()), 0);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "特别关注声音");
    close_toolbar_popover(&mut h);
    assert!(widget_ref(&h).config_ref().alerts.starred_sound);
    assert!(widget_ref(&h).config_ref().alerts.keyword_sound);

    audio.clear_recorded_cues();
    h.spy.clear_toasts();
    clock.advance_ms(5_000);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_906,
            901,
            clock.now_ms().as_i64(),
            "FOMC dual-hit starred post 1",
        )
        .build(),
        vec![p_star.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_906).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(
        audio.count_cue(CUE_X_FEED_STARRED.as_str()),
        1,
        "R14 dual-hit must fire strictly 1 Starred cue"
    );
    assert_eq!(
        audio.count_cue(CUE_X_FEED_KEYWORD.as_str()),
        0,
        "R14 dual-hit must NOT also fire Keyword cue"
    );
    assert_eq!(h.spy.toasts().len(), 1);
    assert!(
        h.spy.toasts()[0].title.contains("特别关注动态"),
        "R14 dual-hit toast must be Starred toast, got {:?}",
        h.spy.toasts()[0].title
    );

    clock.advance_ms(500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_907,
            901,
            clock.now_ms().as_i64(),
            "FOMC dual-hit starred post 2",
        )
        .build(),
        vec![p_star.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_907).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(
        audio.count_cue(CUE_X_FEED_STARRED.as_str()),
        2,
        "Starred cue must have zero cooldown"
    );
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 0);

    audio.clear_recorded_cues();
    clock.advance_ms(500);
    push_live_post(
        &hub,
        XPostBuilder::new(10_908, 902, clock.now_ms().as_i64(), "FOMC dot plot 1").build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_908).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_KEYWORD.as_str()), 1);

    clock.advance_ms(500);
    push_live_post(
        &hub,
        XPostBuilder::new(10_909, 902, clock.now_ms().as_i64(), "FOMC dot plot 2").build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_909).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(
        audio.count_cue(CUE_X_FEED_KEYWORD.as_str()),
        2,
        "Keyword cue must have zero cooldown"
    );

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "普通动态声音");
    close_toolbar_popover(&mut h);
    assert!(widget_ref(&h).config_ref().alerts.normal_sound);

    audio.clear_recorded_cues();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(10_910, 902, clock.now_ms().as_i64(), "Normal tick 1").build(),
        vec![p_norm.clone()],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_910).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(audio.count_cue(CUE_X_FEED_POST.as_str()), 1);

    clock.advance_ms(500);
    push_live_post(
        &hub,
        XPostBuilder::new(10_911, 902, clock.now_ms().as_i64(), "Normal tick 2").build(),
        vec![p_norm],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_911).is_some()
    });
    h.pump_until_idle(140);
    assert_eq!(
        audio.count_cue(CUE_X_FEED_POST.as_str()),
        1,
        "Normal posts 500ms apart must be throttled to 1 cue by 3s cooldown"
    );

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "声音提醒");
    for sub_label in ["普通动态声音", "特别关注声音", "关键词命中声音"] {
        let sw = find_visible_switch_in(&h, alerts_pop, sub_label);
        assert_eq!(
            h.window().focus_policy(sw),
            FocusPolicy::None,
            "sub-switch {sub_label:?} must be disabled when master sound is off"
        );
        assert!(
            h.window().visual_style(sw).is_some_and(|v| v.opacity < 0.5),
            "sub-switch {sub_label:?} must dim when disabled"
        );
    }
    close_toolbar_popover(&mut h);

    audio.clear_recorded_cues();
    clock.advance_ms(SOUND_COOLDOWN_MS + 500);
    push_live_post(
        &hub,
        XPostBuilder::new(
            10_912,
            901,
            clock.now_ms().as_i64(),
            "FOMC muted master dual-hit post",
        )
        .build(),
        vec![p_star],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(10_912).is_some()
    });
    h.pump_until_idle(140);
    assert!(
        audio.recorded_cues().is_empty(),
        "master sound off must mute all cues"
    );
    assert_eq!(
        widget_ref(&h).toolbar().expect("tb").alerts_button_icon(),
        Some(IconName::Bell)
    );

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "弹窗提醒");
    close_toolbar_popover(&mut h);
    assert_eq!(
        widget_ref(&h).toolbar().expect("tb").alerts_button_icon(),
        Some(IconName::BellSlash)
    );
}

#[test]
fn lazy_auto_load_from_standby_manual_and_auto_translate_shows_loading_and_translates_on_ready() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Standby,
    ));

    let author = make_profile(
        950,
        "macro_lazy",
        "Macro Lazy",
        "https://pbs.twimg.com/profile_images/950/avatar.png",
        true,
    );
    let post = XPostBuilder::new(
        11_001,
        950,
        now.as_i64() - 10_000,
        "Federal Reserve liquidity outlook for spot markets",
    )
    .build();
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            author.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post],
            profiles: vec![author],
        });
    }

    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        Arc::clone(&audio),
        HarnessOptions {
            translator: Some(Arc::clone(&translator)),
            size: (980.0, 720.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);

    assert_eq!(translator.ensure_calls(), 0);
    assert_eq!(translator.calls(), 0);

    let slot = find_slot_for_post_id(&h, 11_001).expect("slot 11_001");
    click_slot_body(&mut h, slot);
    assert_eq!(widget_ref(&h).presentation(), InspectorPresentation::Docked);
    h.pump_until_idle(20);

    let dock_root = widget_ref(&h).docked_inspector().expect("docked").root();
    let tr_btn = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, dock_root)
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Translate")
        })
        .map(|n| n.id)
        .expect("inspector translate button");
    h.click_node(tr_btn);
    h.pump_frames(4, 16.0);

    assert_eq!(translator.ensure_calls(), 1);
    assert_eq!(translator.calls(), 0);
    assert_not_contains_text(
        h.window(),
        "Download and select a translation model in Settings → AI → Translation.",
    );
    assert_contains_text(h.window(), "Translating...");

    translator.set_status(LocalTranslationStatus::Ready);
    h.pump_until(Duration::from_secs(3), |_| translator.calls() > 0);
    h.pump_until_idle(40);
    assert_contains_text(h.window(), "[TR:en]");

    let hub2 = setup_kytrix_hub(10);
    let author2 = make_profile(
        951,
        "macro_auto",
        "Macro Auto",
        "https://pbs.twimg.com/profile_images/951/avatar.png",
        true,
    );
    let post2 = XPostBuilder::new(
        11_002,
        951,
        now.as_i64() - 10_000,
        "Treasury auction demand strengthens across curve",
    )
    .build();
    {
        let mut st = hub2.state.write();
        st.x_selections = Ok(vec![make_selection(
            author2.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post2],
            profiles: vec![author2],
        });
    }
    let translator2 = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Standby,
    ));
    let mut h2 = make_x_feed_harness(
        Arc::clone(&hub2),
        Arc::clone(&market_hub),
        clock,
        audio,
        HarnessOptions {
            translator: Some(Arc::clone(&translator2)),
            size: (980.0, 720.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h2, &hub2);
    wait_for_posts(&mut h2, 1);
    h2.set_language(Locale::ZhCn);
    h2.pump_until_idle(60);
    assert_eq!(translator2.ensure_calls(), 0);

    let ai_pop = open_toolbar_popover(&mut h2, ToolbarPopoverKind::Ai);
    click_switch_in_popover(&mut h2, ai_pop, "自动翻译");
    h2.pump_until_idle(60);
    assert_eq!(translator2.ensure_calls(), 1);
    assert_contains_text(h2.window(), "正在加载本地 AI 翻译模型…");
    close_toolbar_popover(&mut h2);

    translator2.set_status(LocalTranslationStatus::Ready);
    h2.pump_until(Duration::from_secs(3), |_| translator2.calls() > 0);
    h2.pump_until_idle(40);
    assert_contains_text(h2.window(), "[TR:zh]");
}

#[test]
fn failed_translation_status_does_not_loop_ensure_model_loaded() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::Failed,
    ));

    let author = make_profile(
        952,
        "macro_fail",
        "Macro Fail",
        "https://pbs.twimg.com/profile_images/952/avatar.png",
        true,
    );
    let post = XPostBuilder::new(
        11_003,
        952,
        now.as_i64() - 10_000,
        "Inflation release arrives in line with consensus",
    )
    .build();
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(vec![make_selection(
            author.clone(),
            XSelectionStatus::Active,
            0,
            30,
        )]);
        st.x_posts = Ok(XPostsBatch {
            posts: vec![post],
            profiles: vec![author],
        });
    }

    let cfg = XFeedConfig {
        auto_translate: true,
        ..XFeedConfig::default()
    };
    let mut h = make_x_feed_harness(
        Arc::clone(&hub),
        market_hub,
        clock,
        audio,
        HarnessOptions {
            config: cfg,
            translator: Some(Arc::clone(&translator)),
            size: (980.0, 720.0),
            ..HarnessOptions::default()
        },
    );
    wait_for_x_subscription(&mut h, &hub);
    wait_for_posts(&mut h, 1);
    h.set_language(Locale::ZhCn);
    for _ in 0..20 {
        h.pump_frame(16.0);
    }

    assert_eq!(translator.ensure_calls(), 0);
    assert_eq!(translator.calls(), 0);
}
