use std::{fmt::Display, sync::Arc};

use i18n::locale::Locale;
use i18n_locales::catalog::{embedded, embedded_ref};

#[test]
fn embedded_locales_have_complete_key_and_placeholder_parity() {
    let catalog = embedded();
    let catalog_second = embedded();
    assert!(Arc::ptr_eq(&catalog, &catalog_second));
    let static_ref = embedded_ref();
    assert_eq!(static_ref.keys(Locale::En), catalog.keys(Locale::En));
    let en_keys = catalog.keys(Locale::En);
    let zh_keys = catalog.keys(Locale::ZhCn);
    assert!(!en_keys.is_empty());
    assert_eq!(
        en_keys, zh_keys,
        "en.yaml and zh-CN.yaml must contain identical key sets"
    );

    for pair in en_keys.windows(2) {
        assert!(
            pair[0] < pair[1],
            "static catalog keys must be strictly sorted and unique: `{}` vs `{}`",
            pair[0],
            pair[1]
        );
    }

    for key in &en_keys {
        let key_str = key.as_str();
        let en_params = catalog
            .placeholders(Locale::En, key_str)
            .expect("en key exists");
        let zh_params = catalog
            .placeholders(Locale::ZhCn, key_str)
            .expect("zh-CN key exists");

        if key_str == "widget.prediction_market.date.clock" {
            assert_eq!(
                en_params.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                vec!["hour12", "meridiem", "minute"]
            );
            assert_eq!(
                zh_params.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                vec!["hour24", "minute"]
            );
        } else {
            assert_eq!(
                en_params, zh_params,
                "placeholder mismatch for key `{key_str}`"
            );
        }

        for (locale, params) in [(Locale::En, &en_params), (Locale::ZhCn, &zh_params)] {
            let plain = catalog
                .try_text(locale, key_str)
                .unwrap_or_else(|| panic!("missing text for `{key_str}` in {locale:?}"));
            if params.is_empty() {
                assert!(
                    !plain.trim().is_empty(),
                    "empty static translation for `{key_str}` in {locale:?}"
                );
            } else {
                let dummy = "KYTRIX_ARG";
                let args: Vec<(&str, &dyn Display)> = params
                    .iter()
                    .map(|p| (p.as_str(), &dummy as &dyn Display))
                    .collect();
                let formatted = catalog
                    .try_format(locale, key_str, &args)
                    .unwrap_or_else(|| panic!("missing format for `{key_str}` in {locale:?}"));
                assert!(
                    !formatted.trim().is_empty(),
                    "empty formatted translation for `{key_str}` in {locale:?}"
                );
                assert!(
                    formatted.contains(dummy),
                    "placeholder substitution failed for `{key_str}` in {locale:?}: `{formatted}`"
                );
            }
        }
    }

    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.drag_handle")
            .as_deref(),
        Some("拖动面板")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.drag_handle")
            .as_deref(),
        Some("Drag pane")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.follow_group")
            .as_deref(),
        Some("跟随分组")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.follow_group")
            .as_deref(),
        Some("Follow Group")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.follow_none")
            .as_deref(),
        Some("无分组")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.follow_none")
            .as_deref(),
        Some("None")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_left")
            .as_deref(),
        Some("横向拆分并停留在左侧")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_right")
            .as_deref(),
        Some("横向拆分并停留在右侧")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_top")
            .as_deref(),
        Some("纵向拆分并停留在上方")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_bottom")
            .as_deref(),
        Some("纵向拆分并停留在下方")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_left")
            .as_deref(),
        Some("Split horizontally, stay left")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_right")
            .as_deref(),
        Some("Split horizontally, stay right")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_top")
            .as_deref(),
        Some("Split vertically, stay top")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_bottom")
            .as_deref(),
        Some("Split vertically, stay bottom")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.add_tab")
            .as_deref(),
        Some("添加标的标签")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.add_tab")
            .as_deref(),
        Some("Add instrument tab")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.sash_snap_hint")
            .as_deref(),
        Some("按住开启比例吸附")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.sash_snap_hint")
            .as_deref(),
        Some("Hold to snap ratios")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.sash_snap_active")
            .as_deref(),
        Some("已开启比例吸附")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.sash_snap_active")
            .as_deref(),
        Some("Ratio snap active")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.select_instrument")
            .as_deref(),
        Some("选择标的")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.select_instrument")
            .as_deref(),
        Some("Select instrument")
    );
    assert_eq!(
        catalog.try_text(Locale::ZhCn, "widget.tab.new").as_deref(),
        Some("新标签页")
    );
    assert_eq!(
        catalog.try_text(Locale::En, "widget.tab.new").as_deref(),
        Some("New tab")
    );
    for key in [
        "common.market_not_loaded",
        "widget.hyperliquid_wallet.empty.no_wallets_desc",
        "widget.hyperliquid_wallet.error.disconnected_desc",
        "widget.market_trades.select_instrument_prompt",
        "widget.order_book.select_instrument_prompt",
        "widget.perpetual_metrics.select_instrument_prompt",
    ] {
        let en = catalog.try_text(Locale::En, key).expect("en prompt");
        let zh = catalog.try_text(Locale::ZhCn, key).expect("zh prompt");
        let en_lower = en.to_lowercase();
        assert!(
            !en_lower.contains("top left") && !en_lower.contains("top-left"),
            "stale en {key}: {en}"
        );
        assert!(!zh.contains("左上角"), "stale zh {key}: {zh}");
    }

    for removed_key in [
        "shell.connection_center.connected_summary",
        "shell.selector.unloaded_market",
        "shell.venues.title",
        "shell.venues.loaded_count",
        "shell.venues.load",
        "shell.venues.reload",
        "shell.venues.loading",
        "shell.venues.failed",
        "shell.venues.credentials_needed",
        "shell.venues.configure_credentials",
        "shell.settings.copy_address",
        "shell.settings.copied",
        "window.account.authorization_complete",
        "window.account.authorization_complete_message",
        "window.account.authorized_wallet",
        "error.kytrix.financial_index_topic_limit",
        "error.kytrix.server_index_limit",
        "shell.market_hours.americas",
        "shell.market_hours.europe",
        "shell.market_hours.asia",
        "shell.market_hours.nyse_nasdaq",
        "shell.market_hours.lse_xetra",
        "shell.market_hours.tse_hkex_sse",
        "error.ethereum_wallet.timeout",
        "error.solana_wallet.timeout",
        "widget.names.ethereum_wallet",
        "widget.names.solana_wallet",
        "widget.descriptions.ethereum_wallet",
        "widget.descriptions.solana_wallet",
        "widget.ethereum_wallet.dialog_title",
        "widget.solana_wallet.dialog_title",
        "widget.economic_calendar.alert_methods",
        "widget.economic_calendar.high_importance",
        "widget.economic_calendar.next_period",
        "widget.economic_calendar.next_up",
        "widget.economic_calendar.no_history",
        "widget.economic_calendar.prev_period",
        "widget.liquidations.audio_disable",
        "widget.liquidations.audio_enable",
        "error.volume_heatmap.asset_not_named",
        "error.volume_heatmap.notional_overflow",
        "error.volume_heatmap.stream_unavailable",
        "error.volume_heatmap.timeout",
        "error.volume_heatmap.too_many_tickers",
        "widget.names.volume_heatmap",
        "widget.descriptions.volume_heatmap",
        "widget.volume_heatmap.choose_venue",
        "widget.volume_heatmap.refresh_now",
        "widget.volume_heatmap.select_markets_prompt",
        "widget.fear_and_greed.freshness_days",
        "widget.fear_and_greed.freshness_hours",
        "widget.fear_and_greed.freshness_live",
        "widget.fear_and_greed.freshness_minutes",
        "widget.fear_and_greed.info_history",
        "widget.fear_and_greed.overlay.auto_default",
        "widget.fear_and_greed.overlay.symbol_empty",
        "widget.fear_and_greed.overlay.symbol_search",
        "widget.fear_and_greed.toolbar.more",
        "widget.fear_and_greed.yearly_extremes",
        "widget.x_feed.pending",
        "widget.x_feed.paused",
        "widget.x_feed.invalid_search_query",
        "widget.x_feed.search_users",
        "widget.x_feed.searching_users",
        "widget.x_feed.search_placeholder",
        "widget.x_feed.no_search_results",
        "widget.x_feed.add_search_result",
        "widget.x_feed.confirm_delete_desc",
        "error.prediction_selector.interrupted",
        "prediction_selector.all",
        "prediction_selector.more_markets",
        "prediction_selector.more_options",
        "prediction_selector.next",
        "prediction_selector.no_matching_events",
        "prediction_selector.page",
        "prediction_selector.previous",
        "prediction_selector.search_placeholder",
        "prediction_selector.translate",
        "prediction_selector.translate_tooltip_model_unset",
        "prediction_selector.translate_tooltip_no_content",
        "prediction_selector.translate_tooltip_page_loading",
        "prediction_selector.translate_tooltip_unavailable",
        "prediction_selector.translating",
        "shell.selector.prediction_scope_all",
        "shell.selector.prediction_title",
        "shell.selector.search_events_placeholder",
        "shell.selector.translate_events",
        "shell.selector.translating_events",
        "widget.news.settings",
        "widget.news.categories_label",
        "widget.news.translation_label",
        "widget.prediction_market.back_to_compare",
        "widget.prediction_market.drilldown",
        "widget.prediction_market.outcomes_drilldown",
        "widget.prediction_market.quant.implied_apy_value",
        "widget.prediction_market.quant.open_interest_short",
        "widget.prediction_market.quant.overround_value",
        "widget.prediction_market.rules_button",
        "widget.prediction_market.scanner.open_monitor",
        "widget.prediction_market.volume",
        "widget.hyperliquid_wallet.empty_addresses",
        "widget.hyperliquid_wallet.chart_execution_timeline",
        "widget.hyperliquid_wallet.chart_mode_timeline",
        "widget.hyperliquid_wallet.timeline_6h",
        "widget.hyperliquid_wallet.timeline_24h",
        "widget.hyperliquid_wallet.timeline_7d",
        "widget.hyperliquid_wallet.timeline_start",
        "widget.hyperliquid_wallet.timeline_end",
        "widget.hyperliquid_wallet.tab_perpetual",
        "widget.hyperliquid_wallet.tab_spot",
        "widget.hyperliquid_wallet.tab_open_orders",
        "widget.hyperliquid_wallet.tab_historical_orders",
        "widget.hyperliquid_wallet.tab_trades",
        "widget.hyperliquid_wallet.nav_overview",
        "widget.hyperliquid_wallet.nav_live_feed",
        "widget.hyperliquid_wallet.nav_wallet_detail",
        "widget.hyperliquid_wallet.hide_dust",
        "widget.hyperliquid_wallet.error_codec",
        "widget.hyperliquid_wallet.error_dex_read",
        "widget.hyperliquid_wallet.error_listing_missing",
        "widget.hyperliquid_wallet.error_route_mismatch",
        "widget.hyperliquid_wallet.error_stream_closed",
        "widget.hyperliquid_wallet.error_subscription_buffer_full",
        "widget.hyperliquid_wallet.error_subscription_closed",
        "widget.hyperliquid_wallet.toolbar.subview_leaderboard",
        "widget.hyperliquid_wallet.toolbar.subview_watchlist",
        "widget.hyperliquid_wallet.empty.browse_leaderboard_cta",
        "widget.hyperliquid_wallet.leaderboard.rank",
        "widget.hyperliquid_wallet.manage.address_placeholder",
        "widget.hyperliquid_wallet.manage.batch_import_action",
        "widget.hyperliquid_wallet.manage.batch_import_label",
        "widget.hyperliquid_wallet.manage.batch_import_placeholder",
        "widget.hyperliquid_wallet.manage.batch_import_result",
        "widget.hyperliquid_wallet.manage.edit_wallet",
        "widget.hyperliquid_wallet.manage.explorer_hyperliquid",
        "widget.hyperliquid_wallet.manage.explorer_hypurrscan",
        "widget.hyperliquid_wallet.manage.explorer_label",
        "widget.hyperliquid_wallet.manage.stream_mode_label",
        "widget.hyperliquid_wallet.tabs.overview",
        "widget.hyperliquid_wallet.kpi.total_equity",
        "widget.hyperliquid_wallet.kpi.total_upnl",
        "widget.hyperliquid_wallet.kpi.funding_carry_24h",
        "widget.hyperliquid_wallet.kpi.mode_unified",
        "widget.hyperliquid_wallet.kpi.mode_portfolio_margin",
        "widget.hyperliquid_wallet.sidebar.add_manage",
        "widget.hyperliquid_wallet.sidebar.collapse",
        "widget.hyperliquid_wallet.sidebar.expand",
        "widget.hyperliquid_wallet.sidebar.search_placeholder",
        "widget.hyperliquid_wallet.sidebar.all_wallets_placeholder",
        "widget.hyperliquid_wallet.sidebar.click_again_all_hint",
        "widget.hyperliquid_wallet.sidebar.merge_subaccounts",
        "widget.hyperliquid_wallet.context.merge_subaccounts",
        "widget.hyperliquid_wallet.toolbar.privacy_hide",
        "widget.hyperliquid_wallet.toolbar.privacy_show",
        "widget.hyperliquid_wallet.toolbar.privacy_masked",
        "widget.hyperliquid_wallet.toolbar.export_csv",
        "widget.hyperliquid_wallet.toolbar.csv_copied",
        "widget.hyperliquid_wallet.activity.fills_truncated_10k",
        "widget.hyperliquid_wallet.activity.orders_truncated_2k",
        "widget.hyperliquid_wallet.overview.col_wallet",
        "widget.hyperliquid_wallet.stream.quota_label",
        "widget.hyperliquid_wallet.stream.upgrade_ws",
        "widget.hyperliquid_wallet.stream.downgrade_rest",
    ] {
        assert!(
            catalog.try_text(Locale::En, removed_key).is_none(),
            "obsolete en key still present: {removed_key}"
        );
        assert!(
            catalog.try_text(Locale::ZhCn, removed_key).is_none(),
            "obsolete zh key still present: {removed_key}"
        );
    }

    for static_key in [
        "shell.settings.linked_accounts",
        "shell.settings.no_linked_accounts",
        "shell.settings.oauth_providers.google",
        "shell.settings.oauth_providers.github",
        "shell.settings.oauth_providers.microsoft",
        "shell.settings.oauth_providers.telegram",
        "shell.settings.oauth_providers.discord",
        "shell.settings.oauth_providers.x",
        "shell.settings.features.news.name",
        "shell.settings.features.news.desc",
        "shell.settings.features.crypto_etf.name",
        "shell.settings.features.crypto_etf.desc",
        "shell.settings.features.economic_calendar.name",
        "shell.settings.features.economic_calendar.desc",
        "shell.settings.features.fear_and_greed.name",
        "shell.settings.features.fear_and_greed.desc",
        "shell.settings.features.market_indices.name",
        "shell.settings.features.market_indices.desc",
        "shell.settings.features.ethereum_wallet.name",
        "shell.settings.features.ethereum_wallet.desc",
        "shell.settings.features.solana_wallet.name",
        "shell.settings.features.solana_wallet.desc",
        "shell.settings.features.x_feed.name",
        "shell.settings.features.x_feed.desc",
        "widget.category.wallets",
        "widget.names.crypto_wallets",
        "widget.descriptions.crypto_wallets",
        "audio.cue.wallet_in",
        "audio.cue.wallet_out",
        "audio.cue.wallet_in_whale",
        "audio.cue.wallet_out_whale",
        "error.crypto_wallets.invalid_address",
        "error.crypto_wallets.quota_exceeded",
        "widget.crypto_wallets.alerts_button",
        "widget.crypto_wallets.dialog_title",
        "widget.crypto_wallets.manage_wallets",
        "widget.economic_calendar.actual",
        "widget.economic_calendar.alerts",
        "widget.economic_calendar.all_importances",
        "widget.economic_calendar.forecast",
        "widget.economic_calendar.next_month",
        "widget.economic_calendar.next_up_major",
        "widget.economic_calendar.next_up_pinned",
        "widget.economic_calendar.previous",
        "error.kytrix.conflict",
        "error.kytrix.entitlement_required",
        "error.kytrix.internal",
        "error.kytrix.invalid_argument",
        "error.kytrix.invalid_x_handle_or_url",
        "error.kytrix.mutation_unknown",
        "error.kytrix.not_found",
        "error.kytrix.protected_account",
        "error.kytrix.quota_exceeded",
        "error.kytrix.rate_limit",
        "error.kytrix.server_conflict",
        "error.kytrix.server_internal",
        "error.kytrix.server_unauthorized",
        "error.kytrix.unauthorized",
        "error.kytrix.upstream_unavailable",
        "widget.x_feed.edited_label",
        "widget.x_feed.handle_not_found",
        "widget.x_feed.invalid_handle_or_url",
        "widget.x_feed.no_matching_accounts",
        "widget.x_feed.paused_by_quota",
        "widget.x_feed.resolve_action",
        "widget.x_feed.resolve_hint",
        "widget.x_feed.resolve_placeholder",
        "widget.x_feed.resolve_title",
        "widget.x_feed.resolving_handle",
        "widget.x_feed.thread_badge",
        "shell.connection_center.title",
        "shell.connection_center.section_venues",
        "shell.connection_center.section_system",
        "shell.connection_center.kytrix_cloud",
        "shell.connection_center.connect",
        "shell.connection_center.disconnect",
        "shell.connection_center.refresh",
        "shell.connection_center.cancel",
        "shell.connection_center.retry",
        "shell.connection_center.configure_credentials",
        "shell.connection_center.open_network_settings",
        "shell.connection_center.open_venue_settings",
        "shell.connection_center.probe_scope",
        "shell.connection_center.status_connected",
        "shell.connection_center.status_connecting",
        "shell.connection_center.status_disconnected",
        "shell.connection_center.status_failed",
        "shell.connection_center.credentials_required",
        "shell.connection_center.rtt_pending",
        "shell.selector.configure_credentials",
        "shell.selector.network_settings",
        "shell.selector.route_direct",
        "shell.selector.route_system",
        "shell.selector.all_disconnected_title",
        "shell.selector.all_disconnected_hint",
        "settings_ui.ai.reload",
        "settings_ui.ai.runtime_failed",
        "settings_ui.ai.runtime_loaded",
        "settings_ui.ai.runtime_loading",
        "settings_ui.ai.runtime_missing",
        "settings_ui.ai.runtime_standby",
        "settings_ui.ai.translation.unavailable",
        "widget.common.switch_instrument",
        "widget.common.open_connections",
        "widget.common.no_venue_connected_title",
        "widget.common.no_venue_connected_desc",
        "widget.common.select_event",
        "shell.credentials.import_pem",
        "shell.credentials.import_pem_failed",
        "shell.credentials.invalid_pem",
        "shell.credentials.kalshi_subtitle",
        "shell.credentials.kalshi_title",
        "shell.credentials.key_id",
        "shell.credentials.key_id_placeholder",
        "shell.credentials.key_id_required",
        "shell.credentials.longbridge_title",
        "shell.credentials.paste_pem_placeholder",
        "shell.credentials.rsa_private_key",
        "shell.credentials.rsa_private_key_required",
        "shell.credentials.save_and_connect",
        "venue.kalshi",
        "settings_ui.market_participants.kalshi_clear",
        "settings_ui.market_participants.kalshi_clear_confirm_body",
        "settings_ui.market_participants.kalshi_clear_confirm_title",
        "settings_ui.market_participants.kalshi_configure",
        "settings_ui.market_participants.kalshi_credentials_title",
        "settings_ui.market_participants.kalshi_description",
        "settings_ui.market_participants.kalshi_edit",
        "settings_ui.market_participants.kalshi_title",
        "settings_ui.proxies.kalshi_description",
        "widget.descriptions.prediction_market",
        "widget.prediction_market.ai.no_content",
        "widget.prediction_market.ai.original_badge",
        "widget.prediction_market.ai.toast_failed",
        "widget.prediction_market.ai.toast_model_file_missing",
        "widget.prediction_market.ai.toast_model_unset",
        "widget.prediction_market.ai.toast_unavailable",
        "widget.prediction_market.ai.translated_badge",
        "widget.prediction_market.ai_error",
        "widget.prediction_market.ai_model_unset",
        "widget.prediction_market.ai_show_original",
        "widget.prediction_market.ai_translate",
        "widget.prediction_market.ai_translating",
        "widget.prediction_market.ai_unavailable",
        "widget.prediction_market.all_groups",
        "widget.prediction_market.area_fill",
        "widget.prediction_market.back_to_latest",
        "widget.prediction_market.binary_both",
        "widget.prediction_market.binary_no",
        "widget.prediction_market.binary_yes",
        "widget.prediction_market.book.depth_2pp",
        "widget.prediction_market.book.grouping",
        "widget.prediction_market.book.grouping_tooltip",
        "widget.prediction_market.book.hover_avg_price",
        "widget.prediction_market.book.hover_cum_notional",
        "widget.prediction_market.book.hover_cum_qty",
        "widget.prediction_market.book.hover_slippage",
        "widget.prediction_market.book.last",
        "widget.prediction_market.book.mid",
        "widget.prediction_market.book.project_price",
        "widget.prediction_market.book.slippage_1k",
        "widget.prediction_market.book.slippage_25k",
        "widget.prediction_market.book.slippage_5k",
        "widget.prediction_market.book.slippage_label",
        "widget.prediction_market.book.slippage_unfillable",
        "widget.prediction_market.book_all",
        "widget.prediction_market.book_asks",
        "widget.prediction_market.book_bids",
        "widget.prediction_market.book_empty",
        "widget.prediction_market.book_imbalance",
        "widget.prediction_market.book_load_failed",
        "widget.prediction_market.book_no_book",
        "widget.prediction_market.book_price",
        "widget.prediction_market.book_retry",
        "widget.prediction_market.book_size",
        "widget.prediction_market.book_slippage",
        "widget.prediction_market.book_total",
        "widget.prediction_market.book_vwap",
        "widget.prediction_market.chart.area_disabled_tooltip",
        "widget.prediction_market.chart.ask_guide",
        "widget.prediction_market.chart.bid_guide",
        "widget.prediction_market.chart.candles",
        "widget.prediction_market.chart.candles_disabled_tooltip",
        "widget.prediction_market.chart.dist_24h_ago",
        "widget.prediction_market.chart.dist_cdf",
        "widget.prediction_market.chart.dist_empty",
        "widget.prediction_market.chart.dist_ev",
        "widget.prediction_market.chart.dist_ev_short",
        "widget.prediction_market.chart.dist_p25",
        "widget.prediction_market.chart.dist_p50",
        "widget.prediction_market.chart.dist_p75",
        "widget.prediction_market.chart.dist_pdf",
        "widget.prediction_market.chart.dist_today",
        "widget.prediction_market.chart.future_dimming",
        "widget.prediction_market.chart.headline_last_trade",
        "widget.prediction_market.chart.headline_midpoint",
        "widget.prediction_market.chart.headline_wide_spread_note",
        "widget.prediction_market.chart.mode_distribution",
        "widget.prediction_market.chart.mode_label",
        "widget.prediction_market.chart.mode_trend",
        "widget.prediction_market.chart.more_options",
        "widget.prediction_market.chart.ruler_annualized",
        "widget.prediction_market.chart.ruler_duration",
        "widget.prediction_market.chart.ruler_esc_hint",
        "widget.prediction_market.chart.trend_only_disabled_tooltip",
        "widget.prediction_market.chart.vig_disabled_tooltip",
        "widget.prediction_market.chart.volume_bars",
        "widget.prediction_market.chart.volume_disabled_tooltip",
        "widget.prediction_market.chart_options",
        "widget.prediction_market.condition_id",
        "widget.prediction_market.countdown_ended",
        "widget.prediction_market.cue.whale_trade",
        "widget.prediction_market.curve_linear",
        "widget.prediction_market.curve_step",
        "widget.prediction_market.curve_style",
        "widget.prediction_market.depth.ask_2pp",
        "widget.prediction_market.depth.bid_2pp",
        "widget.prediction_market.depth.empty",
        "widget.prediction_market.depth.empty_levels",
        "widget.prediction_market.depth.load_failed",
        "widget.prediction_market.depth_avg_price",
        "widget.prediction_market.depth_cumulative",
        "widget.prediction_market.depth_shares",
        "widget.prediction_market.depth_usdc",
        "widget.prediction_market.detail_close",
        "widget.prediction_market.dock_bottom",
        "widget.prediction_market.dock_right",
        "widget.prediction_market.event_id",
        "widget.prediction_market.event_load_failed",
        "widget.prediction_market.liquidity",
        "widget.prediction_market.loading_event",
        "widget.prediction_market.loading_series",
        "widget.prediction_market.midline_50",
        "widget.prediction_market.no_outcomes",
        "widget.prediction_market.no_rules",
        "widget.prediction_market.no_series_data",
        "widget.prediction_market.oracle.active",
        "widget.prediction_market.oracle.banner_disputed",
        "widget.prediction_market.oracle.banner_proposed",
        "widget.prediction_market.oracle.banner_resolved_generic",
        "widget.prediction_market.oracle.closing_soon",
        "widget.prediction_market.oracle.disputed",
        "widget.prediction_market.oracle.proposed",
        "widget.prediction_market.oracle.resolved",
        "widget.prediction_market.outcomes.apy",
        "widget.prediction_market.outcomes.open_interest",
        "widget.prediction_market.outcomes.spread",
        "widget.prediction_market.outcomes_bind",
        "widget.prediction_market.outcomes_change",
        "widget.prediction_market.outcomes_liquidity",
        "widget.prediction_market.outcomes_max_curves_notice",
        "widget.prediction_market.outcomes_name",
        "widget.prediction_market.outcomes_prob",
        "widget.prediction_market.outcomes_status",
        "widget.prediction_market.outcomes_volume",
        "widget.prediction_market.overround_sum",
        "widget.prediction_market.overround_tooltip",
        "widget.prediction_market.quant.binary_risk_cue",
        "widget.prediction_market.quant.implied_apy",
        "widget.prediction_market.quant.implied_apy_short",
        "widget.prediction_market.quant.implied_apy_tooltip",
        "widget.prediction_market.quant.open_interest",
        "widget.prediction_market.quant.vig_normalize",
        "widget.prediction_market.quant.vig_normalized_badge",
        "widget.prediction_market.quant.vig_tooltip",
        "widget.prediction_market.range_ruler",
        "widget.prediction_market.reset_zoom",
        "widget.prediction_market.resolution_source",
        "widget.prediction_market.resolved_outcome",
        "widget.prediction_market.retry",
        "widget.prediction_market.rules.close_time",
        "widget.prediction_market.rules.copied",
        "widget.prediction_market.rules.copy_id",
        "widget.prediction_market.rules.event_section",
        "widget.prediction_market.rules.expiry_time",
        "widget.prediction_market.rules.independent_markets",
        "widget.prediction_market.rules.market_section",
        "widget.prediction_market.rules.mutually_exclusive",
        "widget.prediction_market.rules.open_external_generic",
        "widget.prediction_market.rules.tick_size",
        "widget.prediction_market.rules_title",
        "widget.prediction_market.scale_auto",
        "widget.prediction_market.scale_full",
        "widget.prediction_market.scale_label",
        "widget.prediction_market.scale_logit",
        "widget.prediction_market.scanner.all_categories",
        "widget.prediction_market.scanner.all_disconnected_hint",
        "widget.prediction_market.scanner.all_disconnected_title",
        "widget.prediction_market.scanner.all_venues",
        "widget.prediction_market.scanner.back_to_event",
        "widget.prediction_market.scanner.back_to_scanner",
        "widget.prediction_market.scanner.change_24h",
        "widget.prediction_market.scanner.col_market",
        "widget.prediction_market.scanner.configure_credentials",
        "widget.prediction_market.scanner.empty",
        "widget.prediction_market.scanner.error",
        "widget.prediction_market.scanner.implied_apy",
        "widget.prediction_market.scanner.kalshi_credentials_hint",
        "widget.prediction_market.scanner.loading",
        "widget.prediction_market.scanner.network_settings",
        "widget.prediction_market.scanner.open_interest",
        "widget.prediction_market.scanner.refresh",
        "widget.prediction_market.scanner.refresh_tooltip",
        "widget.prediction_market.scanner.search_placeholder",
        "widget.prediction_market.scanner.sort_change_24h",
        "widget.prediction_market.scanner.sort_end_time",
        "widget.prediction_market.scanner.sort_implied_apy",
        "widget.prediction_market.scanner.sort_label",
        "widget.prediction_market.scanner.sort_liquidity",
        "widget.prediction_market.scanner.sort_open_interest",
        "widget.prediction_market.scanner.sort_spread",
        "widget.prediction_market.scanner.sort_volume_24h",
        "widget.prediction_market.scanner.spread",
        "widget.prediction_market.scanner.title",
        "widget.prediction_market.scanner.updated_just_now",
        "widget.prediction_market.select_event",
        "widget.prediction_market.select_event_prompt",
        "widget.prediction_market.series_load_failed",
        "widget.prediction_market.spread_guides",
        "widget.prediction_market.status_closed",
        "widget.prediction_market.status_open",
        "widget.prediction_market.status_resolved",
        "widget.prediction_market.sub_panel_collapse",
        "widget.prediction_market.sub_panel_expand",
        "widget.prediction_market.summary.change_24h",
        "widget.prediction_market.summary.implied_apy",
        "widget.prediction_market.summary.lead",
        "widget.prediction_market.summary.liquidity",
        "widget.prediction_market.summary.open_interest",
        "widget.prediction_market.summary.overround",
        "widget.prediction_market.summary.remaining",
        "widget.prediction_market.summary.volume",
        "widget.prediction_market.tab_book",
        "widget.prediction_market.tab_depth",
        "widget.prediction_market.tab_outcomes",
        "widget.prediction_market.tab_rules",
        "widget.prediction_market.tab_trades",
        "widget.prediction_market.tab_yes_no_chart",
        "widget.prediction_market.trades.all",
        "widget.prediction_market.trades.stream_paused",
        "widget.prediction_market.trades.whale_threshold",
        "widget.prediction_market.trades.whale_threshold_tooltip",
        "widget.prediction_market.trades_buy",
        "widget.prediction_market.trades_empty",
        "widget.prediction_market.trades_filtered_empty",
        "widget.prediction_market.trades_load_failed",
        "widget.prediction_market.trades_min_filter",
        "widget.prediction_market.trades_net_flow",
        "widget.prediction_market.trades_notional",
        "widget.prediction_market.trades_price",
        "widget.prediction_market.trades_sell",
        "widget.prediction_market.trades_side",
        "widget.prediction_market.trades_size",
        "widget.prediction_market.trades_time",
        "widget.prediction_market.trades_whale",
        "widget.prediction_market.trades_whale_sound",
        "widget.prediction_market.unit_american",
        "widget.prediction_market.unit_american_name",
        "widget.prediction_market.unit_cents",
        "widget.prediction_market.unit_cents_name",
        "widget.prediction_market.unit_decimal",
        "widget.prediction_market.unit_decimal_name",
        "widget.prediction_market.unit_label",
        "widget.prediction_market.unit_percent",
        "widget.prediction_market.unit_percent_name",
        "widget.prediction_market.volume_24h",
        "shell.market_hours.title",
        "shell.market_hours.group_americas",
        "shell.market_hours.group_europe",
        "shell.market_hours.group_asia_pacific",
        "shell.market_hours.group_derivatives_fx",
        "shell.market_hours.pre",
        "shell.market_hours.open",
        "shell.market_hours.lunch",
        "shell.market_hours.post",
        "shell.market_hours.overnight",
        "shell.market_hours.closed",
        "shell.market_hours.override_holiday",
        "shell.market_hours.override_early_close",
        "shell.market_hours.override_special_hours",
        "shell.market_hours.override_ad_hoc_halt",
        "shell.market_hours.pin_tooltip",
        "shell.market_hours.unpin_tooltip",
        "shell.market_hours.pin_limit_tooltip",
        "shell.market_hours.refresh_tooltip",
        "shell.market_hours.degraded_notice",
        "shell.market_hours.collapsed_trigger_a11y",
        "shell.market_hours.pin_save_failed",
        "shell.market_hours.market_xnys",
        "shell.market_hours.market_xnas",
        "shell.market_hours.market_xlon",
        "shell.market_hours.market_xetr",
        "shell.market_hours.market_xpar",
        "shell.market_hours.market_xtks",
        "shell.market_hours.market_xhkg",
        "shell.market_hours.market_xshg",
        "shell.market_hours.market_xses",
        "shell.market_hours.market_xkrx",
        "shell.market_hours.market_xasx",
        "shell.market_hours.market_xcme",
        "shell.market_hours.market_fx",
        "settings_ui.sound.alerts_volume",
        "settings_ui.sound.description",
        "settings_ui.sound.master_volume",
        "settings_ui.sound.mute",
        "settings_ui.sound.mute_description",
        "settings_ui.sound.muted_status",
        "settings_ui.sound.nav_title",
        "settings_ui.sound.no_matching_preset",
        "settings_ui.sound.preview_tooltip",
        "settings_ui.sound.reset_all",
        "settings_ui.sound.reset_default_tooltip",
        "settings_ui.sound.search_preset_placeholder",
        "settings_ui.sound.title",
        "settings_ui.sound.widget_sounds_description",
        "settings_ui.sound.widget_sounds_title",
        "widget.names.market_heatmap",
        "widget.descriptions.market_heatmap",
        "widget.market_heatmap.tab_spot",
        "widget.market_heatmap.tab_perps",
        "widget.market_heatmap.tab_us_stocks",
        "widget.market_heatmap.area_scale",
        "widget.market_heatmap.tile_limit",
        "widget.market_heatmap.refresh_interval",
        "widget.market_heatmap.refresh_tooltip",
        "widget.market_heatmap.refresh_tooltip_paused",
        "widget.market_heatmap.universe.sp500",
        "widget.market_heatmap.universe.nasdaq100",
        "widget.market_heatmap.universe.top_etfs",
        "widget.market_heatmap.group.technology",
        "widget.market_heatmap.group.financials",
        "widget.market_heatmap.group.broad_market",
        "error.market_heatmap.timeout",
        "widget.fear_and_greed.legend.crypto",
        "widget.fear_and_greed.legend.ma30",
        "widget.fear_and_greed.legend.ma7",
        "widget.fear_and_greed.legend.us_stocks",
        "widget.fear_and_greed.overlay.choose_symbol",
        "widget.fear_and_greed.overlay.symbol_label",
        "widget.news.ai",
        "widget.news.filter",
        "widget.news.reset",
        "widget.news.translate_model_file_missing_hint",
        "widget.news.translate_model_load_failed_hint",
        "widget.news.translate_model_loading_hint",
        "widget.x_feed.translate_model_file_missing_hint",
        "widget.x_feed.translate_model_load_failed_hint",
        "widget.x_feed.translate_model_loading_hint",
        "widget.names.hyperliquid_wallet",
        "widget.descriptions.hyperliquid_wallet",
        "audio.cue.hyperliquid_wallet_large_fill",
        "audio.cue.hyperliquid_wallet_liquidation",
        "audio.cue.hyperliquid_wallet_large_transfer",
        "widget.hyperliquid_wallet.tabs.positions",
        "widget.hyperliquid_wallet.tabs.orders",
        "widget.hyperliquid_wallet.tabs.activity",
        "widget.hyperliquid_wallet.tabs.analytics",
        "widget.hyperliquid_wallet.detail.close_tooltip",
        "widget.hyperliquid_wallet.detail.target_placeholder",
        "widget.hyperliquid_wallet.detail.empty_bundle_title",
        "widget.hyperliquid_wallet.detail.empty_bundle_desc",
        "widget.hyperliquid_wallet.toolbar.alerts",
        "widget.hyperliquid_wallet.toolbar.view_table",
        "widget.hyperliquid_wallet.toolbar.view_cards",
        "widget.hyperliquid_wallet.toolbar.dust_off",
        "widget.hyperliquid_wallet.toolbar.dust_1",
        "widget.hyperliquid_wallet.toolbar.dust_10",
        "widget.hyperliquid_wallet.toolbar.dust_100",
        "widget.hyperliquid_wallet.stream.badge_ws",
        "widget.hyperliquid_wallet.stream.badge_rest",
        "widget.hyperliquid_wallet.stream.badge_reconnecting",
        "widget.hyperliquid_wallet.stream.badge_degraded",
        "widget.hyperliquid_wallet.stream.badge_failed",
        "widget.hyperliquid_wallet.stream.meta_short_uni",
        "widget.hyperliquid_wallet.stream.meta_short_pm",
        "widget.hyperliquid_wallet.stream.meta_short_vault",
        "widget.hyperliquid_wallet.stream.meta_short_sub",
        "widget.hyperliquid_wallet.stream.meta_short_agent",
        "widget.hyperliquid_wallet.stream.swap_title",
        "widget.hyperliquid_wallet.overview.add_manage",
        "widget.hyperliquid_wallet.overview.section_bundles",
        "widget.hyperliquid_wallet.overview.section_wallets",
        "widget.hyperliquid_wallet.overview.search_placeholder",
        "widget.hyperliquid_wallet.overview.col_stream",
        "widget.hyperliquid_wallet.overview.sort_name",
        "widget.hyperliquid_wallet.overview.sort_equity",
        "widget.hyperliquid_wallet.overview.sort_upnl",
        "widget.hyperliquid_wallet.overview.sort_margin",
        "widget.hyperliquid_wallet.overview.sort_positions",
        "widget.hyperliquid_wallet.overview.sort_carry_24h",
        "widget.hyperliquid_wallet.overview.sub_accounts_count",
        "widget.hyperliquid_wallet.positions.subtab_perps",
        "widget.hyperliquid_wallet.positions.subtab_spot",
        "widget.hyperliquid_wallet.positions.subtab_vaults_staking",
        "widget.hyperliquid_wallet.positions.subtab_borrow_lend",
        "widget.hyperliquid_wallet.orders.subtab_open",
        "widget.hyperliquid_wallet.orders.subtab_twap",
        "widget.hyperliquid_wallet.orders.subtab_historical",
        "widget.hyperliquid_wallet.activity.subtab_live_feed",
        "widget.hyperliquid_wallet.activity.subtab_fills",
        "widget.hyperliquid_wallet.activity.subtab_funding",
        "widget.hyperliquid_wallet.activity.subtab_ledger",
        "widget.hyperliquid_wallet.analytics.chart_equity_pnl",
        "widget.hyperliquid_wallet.analytics.chart_exposure_risk",
        "widget.hyperliquid_wallet.analytics.chart_net_pnl_daily",
        "widget.hyperliquid_wallet.analytics.chart_coin_net_pnl",
        "widget.hyperliquid_wallet.analytics.margin_usage",
        "widget.hyperliquid_wallet.analytics.ltv",
        "widget.hyperliquid_wallet.alerts.title",
        "widget.hyperliquid_wallet.alerts.rule_liq_distance",
        "widget.hyperliquid_wallet.alerts.rule_twap",
        "widget.hyperliquid_wallet.manage.title",
        "widget.hyperliquid_wallet.manage.tab_wallets",
        "widget.hyperliquid_wallet.manage.tab_bundles",
        "widget.hyperliquid_wallet.manage.add_btn",
        "widget.hyperliquid_wallet.manage.addr_placeholder",
        "widget.hyperliquid_wallet.manage.invalid_single_address",
        "widget.hyperliquid_wallet.manage.ws_segment",
        "widget.hyperliquid_wallet.manage.rest_segment",
        "widget.hyperliquid_wallet.manage.ws_segment_tip",
        "widget.hyperliquid_wallet.manage.ws_segment_full_tip",
        "widget.hyperliquid_wallet.manage.rest_segment_tip",
        "widget.hyperliquid_wallet.manage.bell_enabled_tip",
        "widget.hyperliquid_wallet.manage.bell_disabled_tip",
        "widget.hyperliquid_wallet.manage.edit_wallet_title",
        "widget.hyperliquid_wallet.manage.create_bundle_title",
        "widget.hyperliquid_wallet.manage.edit_bundle_title",
        "widget.hyperliquid_wallet.manage.bundle_members_search",
        "widget.hyperliquid_wallet.manage.bundle_color_label",
        "widget.hyperliquid_wallet.manage.save_btn",
        "widget.hyperliquid_wallet.manage.create_btn",
        "widget.hyperliquid_wallet.manage.cancel_btn",
        "widget.hyperliquid_wallet.manage.confirm_delete_wallet_title",
        "widget.hyperliquid_wallet.context.copy_address",
        "widget.hyperliquid_wallet.context.open_explorer",
        "widget.hyperliquid_wallet.context.open_tx_explorer",
        "widget.hyperliquid_wallet.context.upgrade_ws",
        "widget.hyperliquid_wallet.context.pin_wallet",
        "widget.hyperliquid_wallet.empty.no_wallets_title",
        "widget.hyperliquid_wallet.empty.add_wallet_cta",
        "widget.hyperliquid_wallet.error.disconnected_title",
        "widget.hyperliquid_wallet.error.connect_hyperliquid",
    ] {
        for locale in Locale::ALL {
            let text = catalog
                .try_text(locale, static_key)
                .unwrap_or_else(|| panic!("missing static key `{static_key}` in {locale:?}"));
            assert!(
                !text.trim().is_empty(),
                "empty static key `{static_key}` in {locale:?}"
            );
        }
    }

    for locale in Locale::ALL {
        for key in catalog.keys(locale) {
            let key_str = key.as_str();
            assert!(
                !key_str.starts_with("audio.preset.")
                    && !key_str.starts_with("settings_ui.appearance.audio.")
                    && key_str != "settings_ui.sound.ui_volume",
                "obsolete audio key still present in {locale:?}: `{key_str}`"
            );
            if key_str.starts_with("widget.hyperliquid_wallet.") {
                assert!(
                    !key_str.contains("leaderboard"),
                    "removed leaderboard key present in {locale:?}: `{key_str}`"
                );
                assert!(
                    !key_str.contains("hypurrscan"),
                    "removed hypurrscan key present in {locale:?}: `{key_str}`"
                );
                assert!(
                    !key_str.contains("batch_import"),
                    "removed batch_import key present in {locale:?}: `{key_str}`"
                );
                let text = catalog
                    .try_text(locale, key_str)
                    .expect("hyperliquid_wallet key text");
                assert!(
                    !text.to_lowercase().contains("hypurrscan"),
                    "forbidden HypurrScan reference in {locale:?} `{key_str}`: `{text}`"
                );
                if locale == Locale::ZhCn {
                    assert!(
                        !text.contains("编组"),
                        "forbidden Chinese bundle term `编组` in `{key_str}`: `{text}`"
                    );
                }
                assert!(
                    !text.contains('<') && !text.contains('>'),
                    "raw HTML tag not allowed in {locale:?} `{key_str}`: `{text}`"
                );
            }
        }
    }

    assert_eq!(
        catalog
            .try_text(Locale::En, "shell.market_hours.market_xhkg")
            .as_deref(),
        Some("Hong Kong Exchange")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "shell.market_hours.market_xhkg")
            .as_deref(),
        Some("香港交易所")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "shell.market_hours.market_xnas")
            .as_deref(),
        Some("Nasdaq Stock Market")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "shell.market_hours.market_xnas")
            .as_deref(),
        Some("纳斯达克证券交易所")
    );
    let pin_limit_en = catalog
        .try_text(Locale::En, "shell.market_hours.pin_limit_tooltip")
        .expect("en pin_limit_tooltip");
    assert_eq!(pin_limit_en.as_str(), "Maximum 5 pinned markets");
    assert!(pin_limit_en.contains('5'));
    let pin_limit_zh = catalog
        .try_text(Locale::ZhCn, "shell.market_hours.pin_limit_tooltip")
        .expect("zh pin_limit_tooltip");
    assert_eq!(pin_limit_zh.as_str(), "最多置顶 5 个市场");
    assert!(pin_limit_zh.contains('5'));

    assert_eq!(
        catalog
            .try_text(Locale::En, "shell.connection_center.probe_scope")
            .as_deref(),
        Some("Probe")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "shell.connection_center.probe_scope")
            .as_deref(),
        Some("探测")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "shell.connection_center.endpoint_label",
                &[("scope", &"public")],
            )
            .as_deref(),
        Some("API Endpoint: public")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "shell.connection_center.endpoint_label",
                &[("scope", &"public")],
            )
            .as_deref(),
        Some("API 端点: public")
    );
    for (key, param, val) in [
        ("shell.connection_center.endpoint_label", "scope", "spot"),
        ("shell.connection_center.route_label", "route", "Direct"),
        ("shell.connection_center.rtt_ms", "ms", "18"),
        ("shell.selector.connect_venue", "venue", "Binance"),
        ("shell.selector.connecting_venue", "venue", "Binance"),
        ("shell.selector.disconnected_hint", "venue", "Binance"),
        ("shell.selector.credentials_hint", "venue", "Longbridge"),
        ("shell.selector.current_route", "route", "Direct"),
        ("widget.common.venue_disconnected_title", "venue", "Binance"),
        ("widget.common.venue_disconnected_desc", "venue", "Binance"),
        ("widget.common.connect_venue", "venue", "Binance"),
        (
            "widget.fear_and_greed.overlay.configure_credentials",
            "venue",
            "Longbridge",
        ),
        (
            "widget.fear_and_greed.overlay.connect_venue",
            "venue",
            "Binance",
        ),
        (
            "widget.fear_and_greed.overlay.connecting_venue",
            "venue",
            "Binance",
        ),
        ("shell.market_hours.next_pre", "time", "12m"),
        ("shell.market_hours.next_open", "time", "12m"),
        ("shell.market_hours.next_lunch", "time", "12m"),
        ("shell.market_hours.next_post", "time", "12m"),
        ("shell.market_hours.next_overnight", "time", "12m"),
        ("shell.market_hours.next_closed", "time", "12m"),
    ] {
        for locale in Locale::ALL {
            let formatted = catalog
                .try_format(locale, key, &[(param, &val)])
                .unwrap_or_else(|| panic!("missing formatted key `{key}` in {locale:?}"));
            assert!(formatted.contains(val));
        }
    }

    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.economic_calendar.alerts")
            .as_deref(),
        Some("Alerts")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.economic_calendar.alerts")
            .as_deref(),
        Some("提醒")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.economic_calendar.all_importances")
            .as_deref(),
        Some("All importances")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.economic_calendar.all_importances")
            .as_deref(),
        Some("全部重要度")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.economic_calendar.next_month")
            .as_deref(),
        Some("Next month")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.economic_calendar.next_month")
            .as_deref(),
        Some("下月")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.economic_calendar.next_up_major")
            .as_deref(),
        Some("Next major")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.economic_calendar.next_up_major")
            .as_deref(),
        Some("下一重要事项")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.economic_calendar.next_up_pinned")
            .as_deref(),
        Some("Next pinned")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.economic_calendar.next_up_pinned")
            .as_deref(),
        Some("下一关注事项")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "widget.economic_calendar.date_range_to",
                &[("from", &"2026-12-01"), ("to", &"2026-12-31")],
            )
            .as_deref(),
        Some("2026-12-01 To 2026-12-31")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "widget.economic_calendar.date_range_to",
                &[("from", &"2026-12-01"), ("to", &"2026-12-31")],
            )
            .as_deref(),
        Some("2026-12-01 至 2026-12-31")
    );
    for locale in Locale::ALL {
        assert_eq!(
            catalog.try_text(locale, "venue.kalshi").as_deref(),
            Some("Kalshi")
        );
        let desc = catalog
            .try_text(locale, "widget.descriptions.prediction_market")
            .expect("prediction_market description");
        assert!(desc.contains("Polymarket"));
        assert!(desc.contains("Kalshi"));
        assert!(desc.contains("Hyperliquid"));
        let select_prompt = catalog
            .try_text(locale, "widget.prediction_market.select_event_prompt")
            .expect("select_event_prompt");
        assert!(
            !select_prompt.contains('<') && !select_prompt.contains('>'),
            "select_event_prompt must not contain raw HTML tags: {select_prompt}"
        );
        let max_curves = catalog
            .try_text(
                locale,
                "widget.prediction_market.outcomes_max_curves_notice",
            )
            .expect("outcomes_max_curves_notice");
        assert!(
            max_curves.contains('6'),
            "outcomes_max_curves_notice must reflect max 6 curves: {max_curves}"
        );
    }
    assert_eq!(
        catalog
            .try_text(Locale::En, "settings_ui.ai.translation.unavailable")
            .as_deref(),
        Some("Local translation is not available in this build")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "settings_ui.ai.translation.unavailable")
            .as_deref(),
        Some("当前版本不支持本地翻译")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.liquidations.audio_title")
            .as_deref(),
        Some("Alerts")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.liquidations.audio_title")
            .as_deref(),
        Some("提醒")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.liquidations.audio_sound_label")
            .as_deref(),
        Some("Sound alerts")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.liquidations.audio_sound_label")
            .as_deref(),
        Some("声音提醒")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.liquidations.audio_threshold")
            .as_deref(),
        Some("Alert threshold")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.liquidations.audio_threshold")
            .as_deref(),
        Some("提醒阈值")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.liquidations.audio_tooltip")
            .as_deref(),
        Some("Large liquidation sound alerts")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.market_heatmap.refresh_tooltip")
            .as_deref(),
        Some("Click to refresh now")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.market_heatmap.refresh_tooltip")
            .as_deref(),
        Some("点击立即刷新")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "widget.market_heatmap.refresh_tooltip_countdown",
                &[("countdown", &"59s")],
            )
            .as_deref(),
        Some("Click to refresh now\nAuto-refresh in: 59s")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "widget.market_heatmap.refresh_tooltip_countdown",
                &[("countdown", &"59s")],
            )
            .as_deref(),
        Some("点击立即刷新\n自动刷新倒计时：59s")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.market_heatmap.refresh_tooltip_paused")
            .as_deref(),
        Some("Click to refresh now\nAuto-refresh paused while market is closed")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.market_heatmap.refresh_tooltip_paused")
            .as_deref(),
        Some("点击立即刷新\n休市期间已暂停自动刷新")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.liquidations.audio_tooltip")
            .as_deref(),
        Some("大额强平声音提醒")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "widget.fear_and_greed.updated_at",
                &[("time", &"2026-12-24 10:00:00"), ("tz", &"UTC")],
            )
            .as_deref(),
        Some("Updated 2026-12-24 10:00:00 (UTC)")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "widget.fear_and_greed.updated_at",
                &[("time", &"2026-12-24 10:00:00"), ("tz", &"UTC")],
            )
            .as_deref(),
        Some("更新于 2026-12-24 10:00:00 (UTC)")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.fear_and_greed.legend.crypto")
            .as_deref(),
        Some("Crypto FGI")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.fear_and_greed.legend.crypto")
            .as_deref(),
        Some("加密恐惧贪婪")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.fear_and_greed.overlay.reset")
            .as_deref(),
        Some("Reset")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.fear_and_greed.overlay.reset")
            .as_deref(),
        Some("重置")
    );
    assert_eq!(
        catalog.try_text(Locale::En, "widget.fear_and_greed.overlay.auto_default"),
        None
    );
    assert_eq!(
        catalog.try_text(Locale::ZhCn, "widget.fear_and_greed.overlay.auto_default"),
        None
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "widget.fear_and_greed.legend.us_stocks")
            .as_deref(),
        Some("US Stocks FGI")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "widget.fear_and_greed.legend.us_stocks")
            .as_deref(),
        Some("美股恐惧贪婪")
    );
    for locale in Locale::ALL {
        let placeholder = catalog
            .try_text(locale, "widget.crypto_wallets.search_placeholder")
            .expect("widget.crypto_wallets.search_placeholder");
        assert!(
            !placeholder.contains("Ctrl+F"),
            "unexpected Ctrl+F hint in widget.crypto_wallets.search_placeholder for {locale:?}: {placeholder}"
        );
    }

    for (key, en_val, zh_val) in [
        ("widget.news.ai", "AI", "AI"),
        ("widget.news.filter", "Filter", "筛选"),
        ("widget.news.reset", "Reset", "重置"),
        ("widget.news.alerts_label", "Alerts", "提醒"),
        ("widget.news.sound_enabled", "Sound alerts", "声音提醒"),
        ("widget.news.toast_enabled", "Popup alerts", "弹窗提醒"),
        ("widget.news.auto_translate", "AI translation", "AI 翻译"),
        (
            "widget.prediction_market.dock_bottom",
            "Switch to top-bottom split",
            "切换为上下分栏",
        ),
        (
            "widget.prediction_market.dock_right",
            "Switch to side-by-side split",
            "切换为左右分栏",
        ),
        (
            "widget.prediction_market.detail_close",
            "Close detail panel",
            "关闭详情面板",
        ),
        ("widget.prediction_market.scale_logit", "Logit", "对数"),
        (
            "widget.prediction_market.tab_yes_no_chart",
            "Binary",
            "二元概率",
        ),
        (
            "widget.prediction_market.scanner.back_to_event",
            "Back to Event",
            "返回事件",
        ),
        (
            "widget.prediction_market.scanner.back_to_scanner",
            "Markets",
            "市场总览",
        ),
        (
            "widget.prediction_market.scanner.col_market",
            "Market",
            "市场",
        ),
        (
            "widget.prediction_market.scanner.title",
            "Market Overview",
            "市场总览",
        ),
        (
            "widget.prediction_market.summary.change_24h",
            "24h:",
            "24h：",
        ),
        (
            "widget.prediction_market.summary.implied_apy",
            "APY:",
            "年化：",
        ),
        (
            "widget.prediction_market.summary.lead",
            "Lead:",
            "领先概率：",
        ),
        (
            "widget.prediction_market.summary.liquidity",
            "Liq:",
            "流动性：",
        ),
        (
            "widget.prediction_market.summary.open_interest",
            "OI:",
            "持仓：",
        ),
        (
            "widget.prediction_market.summary.overround",
            "Sum:",
            "隐含总和：",
        ),
        (
            "widget.prediction_market.summary.remaining",
            "Left:",
            "剩余：",
        ),
        (
            "widget.prediction_market.summary.volume",
            "Vol:",
            "总成交：",
        ),
        ("settings_ui.ai.reload", "Reload", "重新加载"),
        ("settings_ui.ai.runtime_failed", "Load failed", "加载失败"),
        ("settings_ui.ai.runtime_loaded", "Loaded", "已加载"),
        ("settings_ui.ai.runtime_loading", "Loading", "加载中"),
        ("settings_ui.ai.runtime_missing", "File missing", "文件缺失"),
        ("settings_ui.ai.runtime_standby", "Standby", "按需加载"),
        (
            "widget.news.translate_model_file_missing_hint",
            "Configured translation model file is missing. Check or re-download it in Settings → AI → Translation.",
            "已配置的翻译模型文件缺失，请前往 设置 → AI → 翻译 检查或重新下载。",
        ),
        (
            "widget.news.translate_model_load_failed_hint",
            "Failed to load local AI translation model. Reload or select another model in Settings → AI → Translation.",
            "本地 AI 翻译模型加载失败，请前往 设置 → AI → 翻译 重新加载或更换模型。",
        ),
        (
            "widget.news.translate_model_loading_hint",
            "Loading local AI translation model…",
            "正在加载本地 AI 翻译模型…",
        ),
        (
            "widget.prediction_market.ai.toast_model_file_missing",
            "Selected translation model file is missing. Check or re-download it in Settings > AI > Translation.",
            "已选翻译模型文件缺失，请在 设置 > AI > 翻译 中检查或重新下载。",
        ),
        (
            "widget.prediction_market.book_empty",
            "Order book is empty",
            "当前盘口为空",
        ),
        (
            "widget.prediction_market.book_load_failed",
            "Failed to load order book",
            "加载订单簿失败",
        ),
        (
            "widget.prediction_market.depth.empty",
            "No depth data available",
            "暂无深度数据",
        ),
        (
            "widget.prediction_market.depth.empty_levels",
            "Depth is empty",
            "当前深度为空",
        ),
        (
            "widget.prediction_market.depth.load_failed",
            "Failed to load depth data",
            "加载深度数据失败",
        ),
        (
            "widget.prediction_market.trades_filtered_empty",
            "No trades match the current filter",
            "暂无符合筛选条件的成交",
        ),
        (
            "widget.prediction_market.trades_load_failed",
            "Failed to load recent trades",
            "加载近期成交失败",
        ),
        (
            "widget.x_feed.translate_model_file_missing_hint",
            "Configured translation model file is missing. Check or re-download it in Settings → AI → Translation.",
            "已配置的翻译模型文件缺失，请前往 设置 → AI → 翻译 检查或重新下载。",
        ),
        (
            "widget.x_feed.translate_model_load_failed_hint",
            "Failed to load local AI translation model. Reload or select another model in Settings → AI → Translation.",
            "本地 AI 翻译模型加载失败，请前往 设置 → AI → 翻译 重新加载或更换模型。",
        ),
        (
            "widget.x_feed.translate_model_loading_hint",
            "Loading local AI translation model…",
            "正在加载本地 AI 翻译模型…",
        ),
        (
            "widget.hyperliquid_wallet.context.open_explorer",
            "Open wallet in Hyperliquid Explorer",
            "在 Hyperliquid Explorer 打开钱包",
        ),
        (
            "widget.hyperliquid_wallet.context.open_tx_explorer",
            "Open Tx in Hyperliquid Explorer",
            "在 Hyperliquid Explorer 打开交易",
        ),
        (
            "widget.hyperliquid_wallet.empty.add_wallet_cta",
            "Add wallet",
            "添加钱包",
        ),
        (
            "widget.hyperliquid_wallet.manage.tab_wallets",
            "Wallets",
            "钱包",
        ),
        (
            "widget.hyperliquid_wallet.manage.tab_bundles",
            "Bundles",
            "组合",
        ),
        ("widget.hyperliquid_wallet.manage.add_btn", "Add", "添加"),
        (
            "widget.hyperliquid_wallet.manage.addr_placeholder",
            "0x...",
            "0x... 钱包地址",
        ),
        ("widget.hyperliquid_wallet.manage.ws_segment", "WS", "WS"),
        (
            "widget.hyperliquid_wallet.manage.rest_segment",
            "REST",
            "REST",
        ),
        (
            "widget.hyperliquid_wallet.manage.edit_wallet_title",
            "Edit Wallet",
            "编辑钱包",
        ),
        (
            "widget.hyperliquid_wallet.manage.create_bundle_title",
            "New Bundle",
            "新建组合",
        ),
        (
            "widget.hyperliquid_wallet.manage.edit_bundle_title",
            "Edit Bundle",
            "编辑组合",
        ),
        (
            "widget.hyperliquid_wallet.manage.bundle_color_label",
            "Color",
            "颜色",
        ),
        ("widget.hyperliquid_wallet.manage.save_btn", "Save", "保存"),
        (
            "widget.hyperliquid_wallet.manage.create_btn",
            "Create",
            "创建",
        ),
        (
            "widget.hyperliquid_wallet.manage.cancel_btn",
            "Cancel",
            "取消",
        ),
    ] {
        assert_eq!(catalog.try_text(Locale::En, key).as_deref(), Some(en_val));
        assert_eq!(catalog.try_text(Locale::ZhCn, key).as_deref(), Some(zh_val));
    }

    for locale in Locale::ALL {
        assert_eq!(
            catalog
                .try_format(
                    locale,
                    "widget.hyperliquid_wallet.manage.ws_quota_badge",
                    &[("used", &5usize), ("limit", &8usize)],
                )
                .as_deref(),
            Some("WS 5/8")
        );
        assert_eq!(
            catalog
                .try_format(
                    locale,
                    "widget.hyperliquid_wallet.manage.rest_quota_badge",
                    &[("used", &12usize), ("limit", &45usize)],
                )
                .as_deref(),
            Some("REST 12/45")
        );
    }
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "widget.hyperliquid_wallet.manage.bundle_selected_count",
                &[("count", &3usize)],
            )
            .as_deref(),
        Some("3 selected")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "widget.hyperliquid_wallet.manage.bundle_selected_count",
                &[("count", &3usize)],
            )
            .as_deref(),
        Some("已选 3 个")
    );
}

#[test]
fn embedded_mph_lookup_matches_static_ref_and_rejects_unknown_keys() {
    let embedded_catalog = embedded();
    let static_ref = embedded_ref();

    for locale in Locale::ALL {
        let embedded_keys = embedded_catalog.keys(locale);
        assert_eq!(embedded_keys, static_ref.keys(locale));

        for key in &embedded_keys {
            let key_str = key.as_str();
            let emb_params = embedded_catalog.placeholders(locale, key_str);
            let ref_params = static_ref.placeholders(locale, key_str);
            assert_eq!(
                emb_params, ref_params,
                "placeholder parity mismatch with static ref for `{key_str}`"
            );
            assert_eq!(
                embedded_catalog.try_text(locale, key_str),
                static_ref.try_text(locale, key_str),
                "static text mismatch with static ref for `{key_str}`"
            );

            if let Some(params) = emb_params
                && !params.is_empty()
            {
                let vals: Vec<String> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| format!("{p}_{i}"))
                    .collect();
                let args: Vec<(&str, &dyn Display)> = params
                    .iter()
                    .zip(vals.iter())
                    .map(|(p, v)| (p.as_str(), v as &dyn Display))
                    .collect();
                assert_eq!(
                    embedded_catalog.try_format(locale, key_str, &args),
                    static_ref.try_format(locale, key_str, &args),
                    "formatted text mismatch with static ref for `{key_str}`"
                );
            }
        }

        for unknown in [
            "",
            "missing",
            "widget.nonexistent.key",
            "shell.connection_center.does_not_exist",
            "a.b.c.d.e.f.g.h.i.j",
        ] {
            assert_eq!(embedded_catalog.try_text(locale, unknown), None);
            assert_eq!(static_ref.try_text(locale, unknown), None);
            assert_eq!(embedded_catalog.text(locale, unknown).as_str(), unknown);
        }
    }
}
