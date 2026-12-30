use std::{cell::RefCell, rc::Rc, sync::Arc};

use data_core::translation::LocalTranslationStatus;
use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use ui::{
    app::App,
    context::UiContext,
    controls::icon::IconName,
    headless::dump_dom_nodes,
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{Theme, ThemeConfig},
    tree::FocusPolicy,
};

use crate::{
    config::{
        AssetClassPreference, CryptoSpotVenue, XFeedAlertConfig, XFeedConfig, XFeedFilterConfig,
    },
    text::TOOLBAR_NARROW_BREAKPOINT_PX,
    toolbar::{
        AI_POPOVER_WIDTH_PX, ALERTS_POPOVER_WIDTH_PX, FILTER_POPOVER_WIDTH_PX,
        MARKET_POPOVER_WIDTH_PX, ToolbarSyncCtx, XFeedToolbarDom, accounts_inline_label,
        active_filter_count, ai_status_hint_key, alerts_icon_for, asset_class_index,
        filter_inline_label, index_to_asset_class, is_toolbar_narrow, popover_width_for,
    },
    ui_types::{ToolbarPopoverKind, ToolbarRenderState, XFeedUiAction},
};

fn test_translate(locale: Locale) -> Translate {
    Translate::new(i18n_locales::catalog::embedded(), locale)
}

fn test_state(is_narrow: bool) -> ToolbarRenderState {
    ToolbarRenderState {
        search_query: SmolStr::default(),
        active_popover: None,
        monitored_count: 3,
        paused_count: 0,
        active_filter_count: 0,
        author_focus_handle: None,
        show_sparklines: true,
        sound_enabled: true,
        normal_sound: true,
        starred_sound: true,
        keyword_sound: true,
        toast_enabled: true,
        auto_translate: false,
        translation_status: LocalTranslationStatus::Ready,
        asset_class_preference: AssetClassPreference::CryptoFirst,
        is_narrow,
    }
}

#[test]
fn narrow_breakpoint_and_accounts_inline_label_behave_cleanly() {
    let tr = test_translate(Locale::En);
    assert!(is_toolbar_narrow(320.0));
    assert!(is_toolbar_narrow(TOOLBAR_NARROW_BREAKPOINT_PX - 0.5));
    assert!(!is_toolbar_narrow(TOOLBAR_NARROW_BREAKPOINT_PX));
    assert!(!is_toolbar_narrow(960.0));
    assert!(!is_toolbar_narrow(0.0));
    assert!(!is_toolbar_narrow(-10.0));
    assert!(!is_toolbar_narrow(f32::NAN));
    assert!(!is_toolbar_narrow(f32::INFINITY));

    assert_eq!(accounts_inline_label(&tr, 0, true), None);
    assert_eq!(accounts_inline_label(&tr, 5, true), None);
    assert_eq!(
        accounts_inline_label(&tr, 0, false),
        Some(tr.text("widget.x_feed.accounts_button"))
    );
    assert_eq!(
        accounts_inline_label(&tr, 4, false),
        Some(SmolStr::new(format!(
            "{} (4)",
            tr.text("widget.x_feed.accounts_button")
        )))
    );
}

#[test]
fn active_filter_count_and_inline_label_cover_all_flags() {
    let mut cfg = XFeedFilterConfig::default();
    assert_eq!(active_filter_count(&cfg, false), 0);
    assert_eq!(filter_inline_label(0), None);
    assert_eq!(active_filter_count(&cfg, true), 1);
    assert_eq!(filter_inline_label(1), Some(SmolStr::new_static("1")));

    cfg.show_reposts = false;
    cfg.show_quotes = false;
    cfg.media_only = true;
    cfg.starred_only = true;
    cfg.show_thumbnails = false;
    cfg.add_mute_keyword("spam");
    assert_eq!(active_filter_count(&cfg, false), 6);
    assert_eq!(active_filter_count(&cfg, true), 7);
    assert_eq!(filter_inline_label(7), Some(SmolStr::new_static("7")));
    assert_eq!(filter_inline_label(100), Some(SmolStr::new_static("99+")));
}

#[test]
fn alerts_icon_and_ai_hint_and_asset_class_mapping() {
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: true,
            starred_sound: true,
            keyword_sound: true,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: true,
            starred_sound: false,
            keyword_sound: false,
            toast_enabled: false,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: false,
            starred_sound: true,
            keyword_sound: false,
            toast_enabled: false,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: false,
            starred_sound: false,
            keyword_sound: true,
            toast_enabled: false,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: false,
            starred_sound: false,
            keyword_sound: false,
            toast_enabled: false,
        }),
        IconName::BellSlash
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            normal_sound: false,
            starred_sound: false,
            keyword_sound: false,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: false,
            normal_sound: true,
            starred_sound: true,
            keyword_sound: true,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: false,
            normal_sound: true,
            starred_sound: true,
            keyword_sound: true,
            toast_enabled: false,
        }),
        IconName::BellSlash
    );

    assert_eq!(ai_status_hint_key(LocalTranslationStatus::Ready), None);
    assert_eq!(ai_status_hint_key(LocalTranslationStatus::Standby), None);
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Loading),
        Some("widget.x_feed.translate_model_loading_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::ModelUnset),
        Some("widget.x_feed.translate_model_missing_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::ModelFileMissing),
        Some("widget.x_feed.translate_model_file_missing_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Failed),
        Some("widget.x_feed.translate_model_load_failed_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Unavailable),
        Some("widget.x_feed.translate_unavailable")
    );

    assert_eq!(asset_class_index(AssetClassPreference::CryptoFirst), 0);
    assert_eq!(asset_class_index(AssetClassPreference::EquitiesFirst), 1);
    assert_eq!(index_to_asset_class(0), AssetClassPreference::CryptoFirst);
    assert_eq!(index_to_asset_class(1), AssetClassPreference::EquitiesFirst);
    assert_eq!(index_to_asset_class(9), AssetClassPreference::EquitiesFirst);

    assert_eq!(
        popover_width_for(ToolbarPopoverKind::Filter),
        FILTER_POPOVER_WIDTH_PX
    );
    assert_eq!(
        popover_width_for(ToolbarPopoverKind::Market),
        MARKET_POPOVER_WIDTH_PX
    );
    assert_eq!(
        popover_width_for(ToolbarPopoverKind::Alerts),
        ALERTS_POPOVER_WIDTH_PX
    );
    assert_eq!(
        popover_width_for(ToolbarPopoverKind::Ai),
        AI_POPOVER_WIDTH_PX
    );
}

#[test]
fn toolbar_dom_switches_accounts_label_without_node_rebuild_and_opens_separate_popovers() {
    let mut app = App::new();
    let win_id = app.create_window(
        "toolbar test",
        LogicalSize::new(px(960.0), px(640.0)),
        ScaleFactor::new(1.0),
    );
    let win = app.window_mut(win_id).expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr = test_translate(Locale::En);
    let mut cfg = XFeedConfig::default();
    let mut state = test_state(false);
    let actions: Rc<RefCell<Vec<XFeedUiAction>>> = Rc::new(RefCell::new(Vec::new()));
    let act_cb = Rc::clone(&actions);
    let emit: Rc<dyn Fn(XFeedUiAction)> = Rc::new(move |a| act_cb.borrow_mut().push(a));

    let root = win.root();
    let sync_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    let mut dom = {
        let mut ui = UiContext::new(win, Arc::clone(&theme));
        XFeedToolbarDom::mount(&mut ui, root, &sync_ctx, &emit)
    };

    assert!(dom.accounts_label_visible());
    assert_eq!(
        dom.accounts_inline_label_text(win),
        Some(SmolStr::new_static("Accounts (3)"))
    );
    assert_eq!(dom.alerts_button_icon(), Some(IconName::Bell));
    assert_ne!(dom.filter_trigger_node(), dom.market_trigger_node());

    let nodes_before = win.live_node_count();
    state.is_narrow = true;
    let narrow_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.sync(win, &narrow_ctx);
    assert!(!dom.accounts_label_visible());
    assert_eq!(dom.accounts_inline_label_text(win), None);
    assert_eq!(win.live_node_count(), nodes_before);

    state.is_narrow = false;
    state.active_filter_count = 2;
    cfg.alerts.sound_enabled = true;
    cfg.alerts.normal_sound = false;
    cfg.alerts.starred_sound = false;
    cfg.alerts.keyword_sound = false;
    cfg.alerts.toast_enabled = false;
    let wide_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.sync(win, &wide_ctx);
    assert!(dom.accounts_label_visible());
    assert_eq!(
        dom.filter_inline_label_text(win),
        Some(SmolStr::new_static("2"))
    );
    assert_eq!(dom.alerts_button_icon(), Some(IconName::BellSlash));

    cfg.alerts.keyword_sound = true;
    let kw_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.sync(win, &kw_ctx);
    assert_eq!(dom.alerts_button_icon(), Some(IconName::Bell));

    cfg.filter.add_highlight_keyword("fed");
    let filter_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.open_popover(win, ToolbarPopoverKind::Filter, &filter_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Filter));
    let filter_panel = dom.active_popover_panel().expect("filter panel");
    let filter_nodes = dump_dom_nodes(win);
    let starred_switch_present = filter_nodes.iter().any(|n| {
        win.is_same_or_ancestor(filter_panel, n.id)
            && n.a11y_role == Some(accesskit::Role::Switch)
            && n.a11y_label.as_deref() == Some("Starred only")
    });
    assert!(starred_switch_present);
    let kw_chip_text = filter_nodes
        .iter()
        .find(|n| win.is_same_or_ancestor(filter_panel, n.id) && n.text.as_deref() == Some("fed"))
        .expect("highlight keyword chip text");
    let kw_chip_parent = kw_chip_text.parent.expect("keyword chip box");
    let expected_pad = LayoutStyle::default()
        .padding(LogicalEdges::new(
            theme.spacing.sm,
            px(0.0),
            px(2.0),
            px(0.0),
        ))
        .taffy
        .padding;
    assert_eq!(
        win.layout_style(kw_chip_parent)
            .expect("chip layout")
            .taffy
            .padding,
        expected_pad
    );

    dom.open_popover(win, ToolbarPopoverKind::Market, &filter_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Market));
    let market_panel = dom.active_popover_panel().expect("market panel");
    let market_nodes = dump_dom_nodes(win);
    let market_switches: Vec<String> = market_nodes
        .iter()
        .filter(|n| {
            win.is_same_or_ancestor(market_panel, n.id)
                && n.a11y_role == Some(accesskit::Role::Switch)
        })
        .filter_map(|n| n.a11y_label.clone())
        .collect();
    assert_eq!(market_switches, vec!["Show 24h sparklines".to_string()]);
    let has_longbridge_text = market_nodes.iter().any(|n| {
        win.is_same_or_ancestor(market_panel, n.id) && n.text.as_deref() == Some("Longbridge")
    });
    assert!(has_longbridge_text);
    let has_status_dot_label = market_nodes.iter().any(|n| {
        win.is_same_or_ancestor(market_panel, n.id)
            && n.a11y_label
                .as_deref()
                .is_some_and(|l| l.contains("Connected") || l.contains("Disconnected"))
    });
    assert!(!has_status_dot_label);

    cfg.market.move_crypto_venue_down(CryptoSpotVenue::Binance);
    let reordered_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    let market_nodes_before = win.live_node_count();
    dom.sync_popover(win, &reordered_ctx);
    assert_eq!(win.live_node_count(), market_nodes_before);

    cfg.alerts.sound_enabled = true;
    cfg.alerts.normal_sound = true;
    cfg.alerts.starred_sound = false;
    cfg.alerts.keyword_sound = true;
    cfg.alerts.toast_enabled = true;
    let alerts_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.open_popover(win, ToolbarPopoverKind::Alerts, &alerts_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Alerts));
    let alerts_panel = dom.active_popover_panel().expect("alerts panel");
    let alerts_nodes = dump_dom_nodes(win);
    let alert_switches: Vec<String> = alerts_nodes
        .iter()
        .filter(|n| {
            win.is_same_or_ancestor(alerts_panel, n.id)
                && n.a11y_role == Some(accesskit::Role::Switch)
        })
        .filter_map(|n| n.a11y_label.clone())
        .collect();
    assert_eq!(
        alert_switches,
        vec![
            "Sound alerts".to_string(),
            "Regular posts".to_string(),
            "Starred accounts".to_string(),
            "Keyword matches".to_string(),
            "Popup alerts".to_string(),
        ]
    );

    cfg.alerts.sound_enabled = false;
    let alerts_disabled_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    let alerts_nodes_before = win.live_node_count();
    dom.sync_popover(win, &alerts_disabled_ctx);
    assert_eq!(win.live_node_count(), alerts_nodes_before);
    for label in ["Regular posts", "Starred accounts", "Keyword matches"] {
        let sw_node = dump_dom_nodes(win)
            .into_iter()
            .find(|n| {
                win.is_same_or_ancestor(alerts_panel, n.id)
                    && n.a11y_role == Some(accesskit::Role::Switch)
                    && n.a11y_label.as_deref() == Some(label)
            })
            .expect("sound sub-switch");
        assert_eq!(win.focus_policy(sw_node.id), FocusPolicy::None);
        assert!(
            win.visual_style(sw_node.id)
                .is_some_and(|v| v.opacity < 0.5)
        );
    }

    cfg.alerts.sound_enabled = true;
    let alerts_enabled_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr,
        config: &cfg,
        state: &state,
        locale: Locale::En,
        theme_rev: 1,
    };
    dom.sync_popover(win, &alerts_enabled_ctx);
    for label in ["Regular posts", "Starred accounts", "Keyword matches"] {
        let sw_node = dump_dom_nodes(win)
            .into_iter()
            .find(|n| {
                win.is_same_or_ancestor(alerts_panel, n.id)
                    && n.a11y_role == Some(accesskit::Role::Switch)
                    && n.a11y_label.as_deref() == Some(label)
            })
            .expect("sound sub-switch");
        assert_eq!(win.focus_policy(sw_node.id), FocusPolicy::TabStop);
        assert!(
            win.visual_style(sw_node.id)
                .is_some_and(|v| v.opacity > 0.9)
        );
    }

    dom.open_popover(win, ToolbarPopoverKind::Ai, &alerts_enabled_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Ai));

    let tr_zh = test_translate(Locale::ZhCn);
    let zh_ctx = ToolbarSyncCtx {
        theme: &theme,
        tr: &tr_zh,
        config: &cfg,
        state: &state,
        locale: Locale::ZhCn,
        theme_rev: 2,
    };
    dom.rebuild_for_theme_or_locale(win, &zh_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Ai));

    dom.close_popover_immediately(win);
    assert_eq!(dom.active_popover_kind(), None);

    dom.set_search_text(win, "BTC");
    assert_eq!(dom.search_input_handle().value(win), "BTC");
}
