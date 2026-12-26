use std::{cell::RefCell, rc::Rc, sync::Arc};

use data_core::download::LocalTranslationStatus;
use i18n::{locale::Locale, translate::Translate};
use market_model::venue::VenueId;
use smol_str::SmolStr;
use ui::{
    app::App,
    kit::{context::UiContext, icon::IconName},
    math::{LogicalSize, ScaleFactor, px},
    theme::{Theme, ThemeConfig},
};

use crate::{
    config::{AssetClassPreference, XFeedAlertConfig, XFeedConfig, XFeedFilterConfig},
    text::TOOLBAR_NARROW_BREAKPOINT_PX,
    toolbar::{
        AI_POPOVER_WIDTH_PX, ALERTS_POPOVER_WIDTH_PX, FILTER_POPOVER_WIDTH_PX,
        MARKET_POPOVER_WIDTH_PX, ToolbarSyncCtx, XFeedToolbarDom, accounts_inline_label,
        active_filter_count, ai_status_hint_key, alerts_icon_for, asset_class_index,
        filter_inline_label, index_to_asset_class, is_toolbar_narrow, popover_width_for,
    },
    ui_types::{ToolbarPopoverKind, ToolbarRenderState, VenueConnectionSummary, XFeedUiAction},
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
        priority_sound_only: false,
        toast_enabled: true,
        auto_translate: false,
        translation_status: LocalTranslationStatus::Ready,
        crypto_venues: vec![
            VenueConnectionSummary {
                venue: VenueId::Binance,
                display_name_key: VenueId::Binance.display_name_key(),
                brand_icon: IconName::BrandBinance,
                connected: true,
                enabled: true,
                can_move_up: false,
                can_move_down: true,
            },
            VenueConnectionSummary {
                venue: VenueId::Okx,
                display_name_key: VenueId::Okx.display_name_key(),
                brand_icon: IconName::BrandOkx,
                connected: false,
                enabled: true,
                can_move_up: true,
                can_move_down: true,
            },
            VenueConnectionSummary {
                venue: VenueId::Hyperliquid,
                display_name_key: VenueId::Hyperliquid.display_name_key(),
                brand_icon: IconName::BrandHyperliquid,
                connected: true,
                enabled: true,
                can_move_up: true,
                can_move_down: false,
            },
        ],
        us_equities_venue: VenueConnectionSummary {
            venue: VenueId::Longbridge,
            display_name_key: VenueId::Longbridge.display_name_key(),
            brand_icon: IconName::BrandLongbridge,
            connected: false,
            enabled: true,
            can_move_up: false,
            can_move_down: false,
        },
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
    cfg.priority_only = true;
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
            priority_sound_only: false,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: true,
            priority_sound_only: true,
            toast_enabled: false,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: false,
            priority_sound_only: false,
            toast_enabled: true,
        }),
        IconName::Bell
    );
    assert_eq!(
        alerts_icon_for(&XFeedAlertConfig {
            sound_enabled: false,
            priority_sound_only: false,
            toast_enabled: false,
        }),
        IconName::BellSlash
    );

    assert_eq!(ai_status_hint_key(LocalTranslationStatus::Ready), None);
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::ModelNotLoaded),
        Some("widget.x_feed.translate_model_missing_hint")
    );
    assert_eq!(
        ai_status_hint_key(LocalTranslationStatus::Loading),
        Some("widget.x_feed.translate_model_missing_hint")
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
    cfg.alerts.sound_enabled = false;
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

    dom.open_popover(win, ToolbarPopoverKind::Filter, &wide_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Filter));
    assert!(dom.active_popover_panel().is_some());

    dom.open_popover(win, ToolbarPopoverKind::Market, &wide_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Market));
    assert!(dom.active_popover_panel().is_some());

    cfg.market
        .move_crypto_venue_down(crate::config::CryptoSpotVenue::Binance);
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

    dom.open_popover(win, ToolbarPopoverKind::Alerts, &reordered_ctx);
    assert_eq!(dom.active_popover_kind(), Some(ToolbarPopoverKind::Alerts));

    dom.open_popover(win, ToolbarPopoverKind::Ai, &reordered_ctx);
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
