use std::{sync::Arc, time::Duration};

use data_core::download::LocalTranslationStatus;
use i18n::locale::Locale;
use kytrix_model::{
    domains::{XPostContent, XPostsBatch, XSelectionStatus, XTextSegment},
    error::{KytrixError, MutationOutcome, MutationUnknown},
};
use market_model::venue::{VenueId, VenueMask};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    chart::ChartLayer,
    controls::feedback::ToastTone,
    event::{KeyCode, Modifiers},
    kit::icon::IconName,
    math::{LogicalSize, ScaleFactor, px},
    theme::MarketColorScheme,
};
use widget::{
    contract::Widget,
    headless::assertions::{assert_contains_text, assert_not_contains_text, assert_region_changed},
    persistence::FollowGroup,
};
use widget_x_feed::{
    clock::{MILLIS_PER_DAY, ManualXFeedClock, XFeedClock},
    config::{AssetClassPreference, CryptoSpotVenue, XFeedConfig},
    engine::DisplayRow,
    entities::{PostEntity, SpotAssetClass},
    sound::{CUE_X_FEED_POST, CUE_X_FEED_PRIORITY, SOUND_COOLDOWN_MS},
    ui_types::{InspectorPresentation, ToolbarPopoverKind},
};

use crate::fixtures::{
    HarnessOptions, MockLocalTranslationService, ScriptedMutationSource, XPostBuilder,
    assert_no_painted_text_overflow_or_overlap, click_a11y_in_subtree, click_node_visual,
    click_slot_body, click_switch_in_popover, click_text_in_subtree, close_toolbar_popover,
    default_now_ms, find_slot_for_post_id, first_visible_post_slot, icons_in_subtree,
    is_descendant, make_follow_linked_harness, make_gif, make_photo, make_profile, make_selection,
    make_test_audio_hub, make_video, make_x_feed_harness, maybe_export_shot, open_toolbar_popover,
    push_live_post, right_click_slot, setup_kytrix_hub, setup_market_hub, ts, wait_for_posts,
    wait_for_sparklines, wait_for_x_subscription, widget_ref,
};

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
    maybe_export_shot(&mut h, "detail_docked_en.png");
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_until_idle(60);

    let _ = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "market_popover_en.png");
    close_toolbar_popover(&mut h);

    let accounts_btn = widget_ref(&h).toolbar().expect("tb").accounts_btn_node();
    h.click_node(accounts_btn);
    h.pump_until_idle(60);
    assert!(widget_ref(&h).accounts_modal_panel().is_some());
    assert_no_painted_text_overflow_or_overlap(&h);
    maybe_export_shot(&mut h, "accounts_modal_en.png");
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

    h.spy.clear_clipboard();
    h.spy.clear_open_urls();
    let copy_media_btn = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .copy_media_url_btn_node();
    h.click_node(copy_media_btn);
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.clipboard(),
        vec![SmolStr::new_static(
            "https://pbs.twimg.com/media/photo_2.png"
        )]
    );

    let open_media_btn = widget_ref(&h)
        .lightbox_dom()
        .expect("lb")
        .open_media_btn_node();
    h.click_node(open_media_btn);
    h.pump_until_idle(40);
    assert_eq!(
        h.spy.open_urls(),
        vec![SmolStr::new_static(
            "https://pbs.twimg.com/media/photo_2.png"
        )]
    );

    h.spy.clear_open_urls();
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

    click_switch_in_popover(&mut h, market_pop, "Enable US Equities");
    assert!(!widget_ref(&h).config_ref().market.us_equities_enabled);
    assert!(
        !widget_ref(&h)
            .engine()
            .get_by_id(5002)
            .expect("p5002")
            .entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::SpotTicker(t) if t.symbol == "NVDA")),
        "disabling US Equities must stop matching NVDA"
    );

    click_switch_in_popover(&mut h, market_pop, "Enable US Equities");
    assert!(widget_ref(&h).config_ref().market.us_equities_enabled);
    assert!(
        widget_ref(&h)
            .engine()
            .get_by_id(5002)
            .expect("p5002")
            .entities
            .chips
            .iter()
            .any(|e| matches!(e, PostEntity::SpotTicker(t) if t.listing_key == listings.lb_nvda))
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

    let canvas = widget_ref(&h).view().expect("view").sparkline_canvas();
    let intl_chart = h.window().chart_content(canvas).expect("sparkline chart");
    assert!(
        intl_chart
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Mesh(_)))
    );
    assert!(
        intl_chart
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Bars(_)))
    );
    assert!(
        intl_chart
            .layers
            .iter()
            .any(|l| matches!(l, ChartLayer::Discs(_)))
    );
    let intl_colors: Vec<_> = intl_chart
        .layers
        .iter()
        .filter_map(|l| match l {
            ChartLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .collect();
    assert_eq!(intl_colors.len(), 2);
    assert_ne!(intl_colors[0], intl_colors[1]);

    let intl_img = h.readback();
    let spark_rect = h.rect_of(canvas);

    h.set_market_scheme(MarketColorScheme::Asia);
    h.pump_until_idle(60);
    let asia_chart = h
        .window()
        .chart_content(canvas)
        .expect("asia sparkline chart");
    let asia_colors: Vec<_> = asia_chart
        .layers
        .iter()
        .filter_map(|l| match l {
            ChartLayer::Polyline(p) => Some(p.color),
            _ => None,
        })
        .collect();
    assert_eq!(asia_colors.len(), 2);
    assert_ne!(
        intl_colors[0], asia_colors[0],
        "International vs Asia scheme must flip sparkline up/down colors"
    );
    let asia_img = h.readback();
    assert_region_changed(&intl_img, &asia_img, spark_rect, 0.0005);

    let market_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    click_switch_in_popover(&mut h, market_pop, "Show 24h sparklines");
    close_toolbar_popover(&mut h);
    assert!(!widget_ref(&h).config_ref().market.show_sparklines);
    let cleared_chart = h.window().chart_content(canvas).expect("cleared chart");
    assert!(cleared_chart.layers.is_empty());

    let market_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Market);
    click_switch_in_popover(&mut h, market_pop, "Show 24h sparklines");
    close_toolbar_popover(&mut h);
    assert!(widget_ref(&h).config_ref().market.show_sparklines);
    let restored_chart = h.window().chart_content(canvas).expect("restored chart");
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
        "Mark priority @alpha_active",
    );
    assert!(widget_ref(&h).config_ref().is_priority_user(60));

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

    assert_contains_text(h.window(), "Priority");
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
            "Priority live flash on $BTC",
        )
        .build(),
        vec![p_active],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(7009).is_some()
    });
    h.pump_until_idle(60);
    assert_eq!(audio.count_cue(CUE_X_FEED_PRIORITY.as_str()), 1);
}

#[test]
fn d8_toolbar_no_pause_filters_shortcuts_alerts_ai_context_menu_and_ui_gates() {
    let now = default_now_ms();
    let hub = setup_kytrix_hub(10);
    let (market_hub, _) = setup_market_hub(now);
    let clock = Arc::new(ManualXFeedClock::new(now));
    let audio = make_test_audio_hub();
    let translator = Arc::new(MockLocalTranslationService::new(
        LocalTranslationStatus::ModelNotLoaded,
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
    click_switch_in_popover(&mut h, filter_pop, "Priority only");
    assert_eq!(widget_ref(&h).engine().matched_count, 1);
    click_switch_in_popover(&mut h, filter_pop, "Priority only");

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
    h.pump_until_idle(40);
    assert_eq!(audio.count_cue(CUE_X_FEED_POST.as_str()), 1);
    assert_eq!(h.spy.toasts().len(), 1);

    let alerts_pop = open_toolbar_popover(&mut h, ToolbarPopoverKind::Alerts);
    click_switch_in_popover(&mut h, alerts_pop, "Priority posts only");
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
    h.pump_until_idle(40);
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
            "BREAKING priority keyword dispatch",
        )
        .build(),
        vec![p1],
    );
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().get_by_id(8103).is_some()
    });
    h.pump_until_idle(40);
    assert_eq!(audio.count_cue(CUE_X_FEED_PRIORITY.as_str()), 1);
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
    click_text_in_subtree(&mut h, menu_node, "Focus this author");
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
            .all(|post| post.author_user_id == 71 || post.reposter_user_id == Some(71))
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
    click_text_in_subtree(&mut h, menu_node, "Mark priority");
    assert!(widget_ref(&h).config_ref().is_priority_user(70));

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
    click_text_in_subtree(&mut h, menu_node, "Mute account");
    assert!(widget_ref(&h).config_ref().is_muted_user(71));
    assert!(first_visible_post_slot(&h) < widget_ref(&h).view().expect("v").row_slot_count());

    h.run_standard_ui_gates();
}
