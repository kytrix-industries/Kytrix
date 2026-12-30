use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use config::schema::{AppConfig, MAX_PINNED_MARKETS, NamedProxyConfig, ProxyProtocol};
use data_core::{
    download::{ReleaseFormat, ReleaseManifest, ReleasePlatformAsset},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::{
    app::{desktop::desktop_window_config, shell::WORKSPACE_INSET_X_PX},
    chrome::{
        sessions_popover::SESSIONS_POPOVER_WIDTH,
        statusbar::{STATUSBAR_HEIGHT, STATUSBAR_INSET_X_PX},
        titlebar::{
            TITLEBAR_CENTER_GAP_PX, TITLEBAR_COMMAND_INPUT_WIDTH, TITLEBAR_HEIGHT,
            TITLEBAR_INSET_X_PX, TITLEBAR_TRIGGER_HEIGHT, TITLEBAR_WORKSPACE_MAX_WIDTH,
        },
    },
    settings::search::SettingsPageId,
    updater::controller::{UpdaterPhase, current_platform_key},
};
use kytrix_model::{
    calendar::{
        CalendarCoverage, CalendarSourceTier, CompiledMarketCalendar, MarketCalendarDocument,
        MarketCalendarEntry, MarketCalendarState, MarketGroup, MarketSessionKind,
        PINNED_EVAL_INLINE_CAP, SessionWindow, WeeklySchedule, test_default_calendar,
    },
    session::{AccountIdentity, AuthSessionState, LinkedIdentity, OAuthProvider, PlanCode},
};
use semver::Version;
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    color::Color,
    controls::icon::IconName,
    event::{InputKind, KeyCode, Modifiers, WindowBackdropMode},
    math::{LogicalPoint, px},
    style::{Clip, FontFamilyRole},
    theme::{FLOATING_BACKDROP_BLUR_PX, MODAL_BACKDROP_BLUR_PX, WINDOW_BACKDROP_RAW_BLUR_ALPHA},
    tree::{FocusPolicy, NodeId},
};
use url::Url;

use crate::harness::{
    TestHarness, assert_color_close, build_loopback_avatar_store, encode_solid_png,
    find_node_by_a11y_label,
};

const _: () = assert!(PINNED_EVAL_INLINE_CAP == MAX_PINNED_MARKETS);

fn subtree_chart_count(win: &Window, root: NodeId) -> usize {
    let mut stack = vec![root];
    let mut count = 0usize;
    while let Some(node) = stack.pop() {
        if win.canvas_content(node).is_some() {
            count += 1;
        }
        stack.extend(win.children(node));
    }
    count
}

fn set_locale(h: &mut TestHarness, locale: Locale) {
    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = locale;
            Ok(())
        })
        .expect("set locale");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
}

fn expected_status_colors(
    status: MarketSessionKind,
    theme: &ui::theme::Theme,
) -> (Color, Color, Color) {
    let p = &theme.palette;
    match status {
        MarketSessionKind::Open => (p.success, p.success, p.success_soft),
        MarketSessionKind::Pre | MarketSessionKind::Post | MarketSessionKind::Overnight => {
            (p.info, p.info, p.info_soft)
        }
        MarketSessionKind::Lunch => (p.warning, p.warning, p.warning_soft),
        MarketSessionKind::Closed => (p.text_muted, p.text_secondary, p.control),
    }
}

fn assert_status_semantics(
    h: &TestHarness,
    theme: &ui::theme::Theme,
    mic: &str,
    status: MarketSessionKind,
) {
    let win = h.headless.window(h.win_id).expect("win");
    let (exp_bar_fg, exp_badge_fg, exp_badge_bg) = expected_status_colors(status, theme);

    let (_, item_node) = h
        .shell
        .statusbar()
        .left_slot_item_nodes()
        .into_iter()
        .find(|(m, _)| m.as_str() == mic)
        .expect("pinned left_slot item");
    let item_children = win.children(item_node);
    assert_eq!(item_children.len(), 2);
    let status_node = item_children[1];
    let status_color = win
        .text_content(status_node)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("left_slot status color");
    assert_color_close(status_color, exp_bar_fg);

    let row_node = h
        .shell
        .statusbar()
        .sessions_market_row_node(mic)
        .expect("sessions row");
    let top = win.children(row_node)[0];
    let top_right = win.children(top)[1];
    let status_badge = win.children(top_right)[0];
    assert_color_close(
        win.visual_style(status_badge)
            .expect("status badge vis")
            .background,
        exp_badge_bg,
    );
    let badge_label = win.children(status_badge)[0];
    let badge_fg = win
        .text_content(badge_label)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("status badge text color");
    assert_color_close(badge_fg, exp_badge_fg);
}

#[test]
fn market_calendar_statusbar_pinned_chips_and_sessions_popover() {
    let christmas_eve: Timestamp = "2026-12-24T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, christmas_eve);
    h.resize(1280.0, 960.0);

    let theme = {
        let (_, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        h.shell.host().current_theme(reactive)
    };
    let palette = theme.palette;
    let radius_base = theme.radius.base;

    let left_slot = h.shell.statusbar().left_slot_node();
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.a11y_role(left_slot), Some(accesskit::Role::Button));
        assert_eq!(win.focus_policy(left_slot), FocusPolicy::TabStop);
        let left_vis = win.visual_style(left_slot).expect("left_slot vis");
        assert!(left_vis.background.is_transparent());
        assert_eq!(left_vis.corner_radius.top_left, radius_base);
        let left_rect = win
            .node_geometry(left_slot)
            .expect("left_slot geom")
            .world_rect;
        assert!((left_rect.size.height.0 - 18.0).abs() <= 0.5);

        assert_eq!(subtree_chart_count(win, left_slot), 0);
        assert!(
            h.shell
                .statusbar()
                .left_slot_collapsed_icon_node()
                .is_none()
        );

        let items = h.shell.statusbar().left_slot_item_nodes();
        assert_eq!(
            items.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
            vec!["XNYS", "XLON", "XSHG", "FX"]
        );
        let first_rect = win
            .node_geometry(items[0].1)
            .expect("first item geom")
            .world_rect;
        let last_rect = win
            .node_geometry(items[3].1)
            .expect("last item geom")
            .world_rect;
        assert!(((first_rect.origin.x.0 - left_rect.origin.x.0) - 6.0).abs() <= 0.5);
        assert!(
            (((left_rect.origin.x.0 + left_rect.size.width.0)
                - (last_rect.origin.x.0 + last_rect.size.width.0))
                - 6.0)
                .abs()
                <= 0.5
        );
        let dividers = h.shell.statusbar().left_slot_divider_nodes();
        assert_eq!(dividers.len(), 3);
        assert_eq!(win.children(left_slot).len(), 7);

        for div in dividers {
            assert!(win.is_pointer_transparent(div));
            let dv = win.visual_style(div).expect("div vis");
            assert_color_close(dv.background, palette.divider);
            let dr = win.node_geometry(div).expect("div geom").world_rect;
            assert!((dr.size.width.0 - 1.0).abs() <= 0.5);
            assert!((dr.size.height.0 - 10.0).abs() <= 0.5);
        }

        for (_, item_node) in &items {
            assert!(win.is_pointer_transparent(*item_node));
            assert!(
                win.visual_style(*item_node)
                    .expect("item vis")
                    .background
                    .is_transparent()
            );
            for ch in win.children(*item_node) {
                assert!(win.is_pointer_transparent(ch));
                assert!(
                    win.visual_style(ch)
                        .expect("text vis")
                        .background
                        .is_transparent()
                );
            }
            let mic_node = win.children(*item_node)[0];
            assert_eq!(
                win.text_content(mic_node)
                    .and_then(|c| c.style_override.as_ref())
                    .map(|s| s.family_role),
                Some(FontFamilyRole::Mono)
            );
        }

        let texts = h.collect_subtree_texts(left_slot);
        for expected in ["XNYS", "XLON", "XSHG", "FX"] {
            assert!(
                texts.iter().any(|(_, t)| t.as_str() == expected),
                "expected MIC `{expected}` in English left_slot, got {texts:?}"
            );
        }
        for legacy in ["US", "LSE", "CN"] {
            assert!(
                !texts.iter().any(|(_, t)| t.as_str() == legacy),
                "legacy short label `{legacy}` must not appear in left_slot: {texts:?}"
            );
        }
    }

    set_locale(&mut h, Locale::ZhCn);
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.children(left_slot).len(), 7);
        let texts = h.collect_subtree_texts(left_slot);
        for expected in ["XNYS", "XLON", "XSHG", "FX"] {
            assert!(
                texts.iter().any(|(_, t)| t.as_str() == expected),
                "expected MIC `{expected}` in Chinese left_slot, got {texts:?}"
            );
        }
        for legacy in ["美股", "英股", "A股", "外汇"] {
            assert!(
                !texts.iter().any(|(_, t)| t.as_str() == legacy),
                "legacy short label `{legacy}` must not appear in Chinese left_slot: {texts:?}"
            );
        }
    }

    set_locale(&mut h, Locale::En);

    let first_item_center = {
        let items = h.shell.statusbar().left_slot_item_nodes();
        h.node_center(items[0].1)
    };
    h.move_pointer(first_item_center);
    for _ in 0..16 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(win.is_hovered(left_slot));
        let hover_fill = win
            .node_motion(left_slot)
            .fill
            .expect("unified left_slot hover fill");
        assert_color_close(hover_fill, palette.hover_veil);
        for (_, item_node) in h.shell.statusbar().left_slot_item_nodes() {
            assert!(
                win.visual_style(item_node)
                    .expect("item hover vis")
                    .background
                    .is_transparent()
            );
        }
    }

    let last_item_center = {
        let items = h.shell.statusbar().left_slot_item_nodes();
        h.node_center(items[3].1)
    };
    h.click_point(last_item_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().sessions_popover_open());
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_color_close(
            win.visual_style(left_slot).expect("open vis").background,
            palette.accent_soft,
        );
    }

    h.click_point(last_item_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.statusbar().sessions_popover_open());
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            win.visual_style(left_slot)
                .expect("closed vis")
                .background
                .is_transparent()
        );
    }

    h.click_point(first_item_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().sessions_popover_open());
    let card = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("sessions popover card");
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(subtree_chart_count(win, card), 0);
        let card_rect = win.node_geometry(card).expect("card geom").world_rect;
        assert!(
            (card_rect.size.width.0 - SESSIONS_POPOVER_WIDTH).abs() < 1.0,
            "unexpected SessionsPopover width: {}",
            card_rect.size.width.0
        );
        assert!((SESSIONS_POPOVER_WIDTH - 420.0).abs() < f32::EPSILON);

        let count_badge = h
            .shell
            .statusbar()
            .sessions_pinned_count_badge_node()
            .expect("pinned count badge");
        assert_color_close(
            win.visual_style(count_badge)
                .expect("count badge vis")
                .background,
            palette.control,
        );
        let badge_children = win.children(count_badge);
        assert_eq!(badge_children.len(), 2);
        assert_eq!(
            win.image_content(badge_children[0])
                .expect("pin badge icon")
                .resource_id,
            IconName::Pin.resource_id()
        );
        assert_eq!(
            win.text_content(badge_children[1])
                .expect("pin badge text")
                .text
                .as_str(),
            "4/5"
        );
        assert_color_close(
            win.text_content(badge_children[1])
                .and_then(|c| c.style_override.as_ref())
                .map(|s| s.color)
                .expect("pin badge text color"),
            palette.text_secondary,
        );

        let texts = h.collect_subtree_texts(card);
        for group in ["Americas", "Europe", "Asia-Pacific", "Futures & FX"] {
            assert!(
                texts.iter().any(|(_, t)| t.as_str() == group),
                "missing group `{group}`"
            );
        }
        let expected_en = [
            ("XNYS", "New York Stock Exchange"),
            ("XNAS", "Nasdaq Stock Market"),
            ("XLON", "London Stock Exchange"),
            ("XETR", "Deutsche Börse Xetra"),
            ("XPAR", "Euronext Paris"),
            ("XTKS", "Tokyo Stock Exchange"),
            ("XHKG", "Hong Kong Exchange"),
            ("XSHG", "Shanghai Stock Exchange"),
            ("XSES", "Singapore Exchange"),
            ("XKRX", "Korea Exchange"),
            ("XASX", "Australian Securities Exchange"),
            ("XCME", "Chicago Mercantile Exchange"),
            ("FX", "Global Forex"),
        ];
        for (mic, full_name) in expected_en {
            let row = h
                .shell
                .statusbar()
                .sessions_market_row_node(mic)
                .expect("market row");
            let top = win.children(row)[0];
            let top_left = win.children(top)[0];
            let tl_children = win.children(top_left);
            assert_eq!(
                tl_children.len(),
                2,
                "expected MIC badge + full name for {mic}"
            );
            let mic_badge = tl_children[0];
            assert_color_close(
                win.visual_style(mic_badge)
                    .expect("mic badge vis")
                    .background,
                palette.control,
            );
            let mic_badge_label = win.children(mic_badge)[0];
            let mic_tc = win.text_content(mic_badge_label).expect("mic text");
            assert_eq!(mic_tc.text.as_str(), mic);
            assert_eq!(
                mic_tc.style_override.as_ref().map(|s| s.family_role),
                Some(FontFamilyRole::Mono)
            );
            assert_eq!(
                win.text_content(tl_children[1])
                    .expect("full name text")
                    .text
                    .as_str(),
                full_name
            );
        }

        let xnys_row = h
            .shell
            .statusbar()
            .sessions_market_row_node("XNYS")
            .expect("xnys row");
        let xnys_bottom = win.children(xnys_row)[1];
        let xnys_bottom_left = win.children(xnys_bottom)[0];
        let bl_children = win.children(xnys_bottom_left);
        assert_eq!(bl_children.len(), 2);
        let override_slot = bl_children[1];
        let override_children = win.children(override_slot);
        assert_eq!(override_children.len(), 1);
        let override_badge = override_children[0];
        assert_eq!(
            win.text_content(win.children(override_badge)[0])
                .expect("override badge label")
                .text
                .as_str(),
            "Early Close · Christmas Eve"
        );
        assert_eq!(win.tooltip(override_badge), None);

        assert!(
            texts
                .iter()
                .any(|(_, t)| t.as_str() == "Holiday · Christmas Eve"),
            "expected Holiday · Christmas Eve override badge on 2026-12-24"
        );
        assert!(
            h.shell
                .statusbar()
                .sessions_degraded_notice_node()
                .is_none()
        );
    }

    set_locale(&mut h, Locale::ZhCn);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let expected_zh = [
            ("XNYS", "纽约证券交易所"),
            ("XNAS", "纳斯达克证券交易所"),
            ("XLON", "伦敦证券交易所"),
            ("XETR", "德意志交易所 Xetra"),
            ("XPAR", "泛欧巴黎交易所"),
            ("XTKS", "东京证券交易所"),
            ("XHKG", "香港交易所"),
            ("XSHG", "上海证券交易所"),
            ("XSES", "新加坡交易所"),
            ("XKRX", "韩国交易所"),
            ("XASX", "澳大利亚证券交易所"),
            ("XCME", "芝加哥商品交易所"),
            ("FX", "全球外汇"),
        ];
        for (mic, full_name) in expected_zh {
            let row = h
                .shell
                .statusbar()
                .sessions_market_row_node(mic)
                .expect("market row zh");
            let top = win.children(row)[0];
            let top_left = win.children(top)[0];
            let tl_children = win.children(top_left);
            assert_eq!(tl_children.len(), 2);
            assert_eq!(
                win.text_content(tl_children[1])
                    .expect("full name zh")
                    .text
                    .as_str(),
                full_name
            );
        }
        for (mic, expected_override) in [
            ("XNYS", "平安夜提前休市"),
            ("XHKG", "提前休市 · 平安夜半日市"),
            ("XETR", "休市 · 平安夜"),
        ] {
            let row = h
                .shell
                .statusbar()
                .sessions_market_row_node(mic)
                .expect("override market row zh");
            let bottom = win.children(row)[1];
            let bottom_left = win.children(bottom)[0];
            let override_slot = win.children(bottom_left)[1];
            let override_badge = win.children(override_slot)[0];
            assert_eq!(
                win.text_content(win.children(override_badge)[0])
                    .expect("zh override badge label")
                    .text
                    .as_str(),
                expected_override
            );
            assert_eq!(win.tooltip(override_badge), None);
        }
    }
    set_locale(&mut h, Locale::En);

    for (mic, exp_icon, exp_tip, exp_rest, exp_hover) in [
        (
            "XNYS",
            IconName::PinFill,
            "Unpin from status bar",
            palette.accent,
            palette.accent_hover,
        ),
        (
            "XNAS",
            IconName::Pin,
            "Pin to status bar",
            palette.text_secondary,
            palette.text_primary,
        ),
    ] {
        let btn = h
            .shell
            .statusbar()
            .sessions_pin_button_node(mic)
            .expect("pin button");
        {
            let win = h.headless.window(h.win_id).expect("win");
            assert_eq!(win.focus_policy(btn), FocusPolicy::TabStop);
            assert!((win.visual_style(btn).expect("btn vis").opacity - 1.0).abs() < 0.01);
            assert_eq!(win.tooltip(btn), Some(exp_tip));
            let icon_node = win.children(btn)[0];
            let img = win.image_content(icon_node).expect("pin icon");
            assert_eq!(img.resource_id, exp_icon.resource_id());
            assert_color_close(img.tint, exp_rest);
        }
        let center = h.node_center(btn);
        h.move_pointer(center);
        for _ in 0..16 {
            h.step_ms(16.0);
        }
        let win = h.headless.window(h.win_id).expect("win");
        assert!(win.is_hovered(btn));
        let icon_node = win.children(btn)[0];
        let hover_fill = win.node_motion(icon_node).fill.expect("pin hover fill");
        assert_color_close(hover_fill, exp_hover);
    }

    for mic in ["XNYS", "XLON", "XSHG", "FX"] {
        let pin_btn = h
            .shell
            .statusbar()
            .sessions_pin_button_node(mic)
            .expect("pin button");
        h.click_node(pin_btn);
        h.step_ms(16.0);
    }
    assert!(
        h.shell
            .services()
            .config
            .current()
            .pinned_markets
            .is_empty()
    );

    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(subtree_chart_count(win, left_slot), 0);
        assert!(h.shell.statusbar().left_slot_divider_nodes().is_empty());
        assert!(h.shell.statusbar().left_slot_item_nodes().is_empty());
        let children = win.children(left_slot);
        assert_eq!(children.len(), 1);
        let icon_node = h
            .shell
            .statusbar()
            .left_slot_collapsed_icon_node()
            .expect("collapsed calendar icon");
        assert_eq!(children[0], icon_node);
        assert!(win.is_pointer_transparent(icon_node));
        assert_eq!(win.a11y_label(left_slot), Some("Global market sessions"));
        assert_eq!(win.tooltip(left_slot), Some("Global Markets"));
        let icon_img = win.image_content(icon_node).expect("calendar icon image");
        assert_eq!(icon_img.resource_id, IconName::Calendar.resource_id());
        let icon_rect = win.node_geometry(icon_node).expect("icon geom").world_rect;
        assert!((icon_rect.size.width.0 - 12.0).abs() <= 0.5);
        assert!((icon_rect.size.height.0 - 12.0).abs() <= 0.5);

        let count_badge = h
            .shell
            .statusbar()
            .sessions_pinned_count_badge_node()
            .expect("count badge at 0");
        assert_eq!(
            win.text_content(win.children(count_badge)[1])
                .expect("0/5 text")
                .text
                .as_str(),
            "0/5"
        );
        for mic in ["XNYS", "XNAS"] {
            let btn = h
                .shell
                .statusbar()
                .sessions_pin_button_node(mic)
                .expect("0/5 pin button");
            assert_eq!(win.focus_policy(btn), FocusPolicy::TabStop);
            let icon_node = win.children(btn)[0];
            assert_eq!(
                win.image_content(icon_node).expect("icon").resource_id,
                IconName::Pin.resource_id()
            );
        }
    }

    h.key_down(KeyCode::Escape, Modifiers::default());
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.statusbar().sessions_popover_open());

    h.click_node(left_slot);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().sessions_popover_open());

    let badge_before_5th = h
        .shell
        .statusbar()
        .sessions_pinned_count_badge_node()
        .expect("count badge");

    for mic in ["XNYS", "XLON", "XTKS", "XHKG", "FX"] {
        let pin_btn = h
            .shell
            .statusbar()
            .sessions_pin_button_node(mic)
            .expect("pin button");
        h.click_node(pin_btn);
        h.step_ms(16.0);
    }
    assert_eq!(
        h.shell.services().config.current().pinned_markets.len(),
        MAX_PINNED_MARKETS
    );
    assert_eq!(MAX_PINNED_MARKETS, 5);

    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(
            h.shell.statusbar().sessions_pinned_count_badge_node(),
            Some(badge_before_5th)
        );
        assert_color_close(
            win.visual_style(badge_before_5th)
                .expect("5/5 badge vis")
                .background,
            palette.control,
        );
        assert_eq!(
            win.text_content(win.children(badge_before_5th)[1])
                .expect("5/5 badge text")
                .text
                .as_str(),
            "5/5"
        );
        assert_eq!(h.shell.statusbar().left_slot_item_nodes().len(), 5);
        assert_eq!(h.shell.statusbar().left_slot_divider_nodes().len(), 4);
        assert_eq!(win.children(left_slot).len(), 9);
    }

    let xnys_pin = h
        .shell
        .statusbar()
        .sessions_pin_button_node("XNYS")
        .expect("pinned button at 5/5");
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.focus_policy(xnys_pin), FocusPolicy::TabStop);
        let xnys_img = win
            .image_content(win.children(xnys_pin)[0])
            .expect("pinned icon");
        assert_eq!(xnys_img.resource_id, IconName::PinFill.resource_id());
        assert_color_close(xnys_img.tint, palette.accent);
    }

    let sixth_pin = h
        .shell
        .statusbar()
        .sessions_pin_button_node("XSHG")
        .expect("6th pin button");
    let sixth_center = h.node_center(sixth_pin);
    h.move_pointer(sixth_center);
    for _ in 0..16 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.focus_policy(sixth_pin), FocusPolicy::None);
        assert!((win.visual_style(sixth_pin).expect("disabled vis").opacity - 0.50).abs() < 0.01);
        assert!(!win.is_hovered(sixth_pin));
        let sixth_icon = win.children(sixth_pin)[0];
        assert_eq!(
            win.image_content(sixth_icon)
                .expect("disabled pin icon")
                .resource_id,
            IconName::Pin.resource_id()
        );
        assert!(win.node_motion(sixth_icon).fill.is_none());
        assert_eq!(win.tooltip(sixth_pin), Some("Maximum 5 pinned markets"));
        assert_eq!(win.a11y_label(sixth_pin), Some("Maximum 5 pinned markets"));
    }
    h.click_node(sixth_pin);
    h.step_ms(16.0);
    assert_eq!(
        h.shell.services().config.current().pinned_markets.len(),
        MAX_PINNED_MARKETS
    );
    assert!(
        !h.shell
            .services()
            .config
            .current()
            .pinned_markets
            .iter()
            .any(|m| m.as_str() == "XSHG")
    );

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.pinned_markets = ["XNYS", "XLON", "XSHG", "FX"]
                .into_iter()
                .map(SmolStr::new_static)
                .collect();
            Ok(())
        })
        .expect("restore default 4 pins");
    for (ts_iso, checks) in [
        (
            "2026-07-15T04:00:00Z",
            [
                ("XNYS", MarketSessionKind::Overnight),
                ("XLON", MarketSessionKind::Closed),
                ("XSHG", MarketSessionKind::Lunch),
                ("FX", MarketSessionKind::Open),
            ]
            .as_slice(),
        ),
        (
            "2026-07-15T12:00:00Z",
            [("XNYS", MarketSessionKind::Pre)].as_slice(),
        ),
        (
            "2026-07-15T21:00:00Z",
            [("XNYS", MarketSessionKind::Post)].as_slice(),
        ),
    ] {
        h.set_clock(ts_iso.parse().expect("ts"));
        h.step_ms(16.0);
        for &(mic, status) in checks {
            assert_status_semantics(&h, &theme, mic, status);
        }
    }

    let custom_doc = MarketCalendarDocument {
        schema_version: 1,
        generated_at_ms: 1_735_689_600_000,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2025-01-01"),
            to: SmolStr::new_static("2028-12-31"),
        },
        markets: vec![MarketCalendarEntry {
            mic: SmolStr::new_static("XUNK"),
            group: MarketGroup::Americas,
            timezone: SmolStr::new_static("UTC"),
            schedule: WeeklySchedule {
                mon: vec![SessionWindow {
                    kind: MarketSessionKind::Open,
                    start_min: 0,
                    end_min: 1440,
                }],
                tue: vec![],
                wed: vec![],
                thu: vec![],
                fri: vec![],
                sat: vec![],
                sun: vec![],
            },
            overrides: vec![],
        }],
    };
    let custom_cal = Arc::new(CompiledMarketCalendar::compile(99, custom_doc).expect("custom cal"));
    h.kytrix.set_market_calendar(MarketCalendarState {
        calendar: custom_cal,
        generation: 99,
        source_tier: CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    });
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        let row = h
            .shell
            .statusbar()
            .sessions_market_row_node("XUNK")
            .expect("unknown mic row");
        let top = win.children(row)[0];
        let top_left = win.children(top)[0];
        let tl_children = win.children(top_left);
        assert_eq!(
            tl_children.len(),
            1,
            "unknown MIC must mount only MIC badge without extra text node"
        );
        let mic_badge = tl_children[0];
        assert_eq!(
            win.text_content(win.children(mic_badge)[0])
                .expect("unknown mic badge text")
                .text
                .as_str(),
            "XUNK"
        );
    }

    h.kytrix.set_market_calendar(MarketCalendarState {
        calendar: test_default_calendar(),
        generation: 100,
        source_tier: CalendarSourceTier::EmbeddedBaseline,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    });
    h.step_ms(16.0);

    let refresh_before = h.kytrix.calendar_refresh_calls();
    let refresh_btn = h
        .shell
        .statusbar()
        .sessions_refresh_button_node()
        .expect("refresh button");
    h.click_node(refresh_btn);
    h.step_ms(16.0);
    assert_eq!(h.kytrix.calendar_refresh_calls(), refresh_before + 1);

    let past_coverage: Timestamp = "2029-01-05T14:30:00Z".parse().expect("ts");
    h.set_clock(past_coverage);
    h.step_ms(16.0);
    let notice_node = h
        .shell
        .statusbar()
        .sessions_degraded_notice_node()
        .expect("degraded notice must appear past coverage.to");
    let notice_text = h
        .headless
        .window(h.win_id)
        .expect("win")
        .text_content(notice_node)
        .expect("degraded notice text")
        .text
        .clone();
    assert_eq!(
        notice_text.as_str(),
        "Offline schedule · holidays may be outdated"
    );
}

#[test]
fn frosted_backdrop_shell_and_zero_idle_wakeup_invariants() {
    assert!(desktop_window_config().frosted_backdrop);
    assert!(!ui::runtime::types::WindowConfig::default().frosted_backdrop);

    let ts_at = |iso: &str| iso.parse::<Timestamp>().expect("timestamp");
    let mut h = TestHarness::build(false, None, ts_at("2026-06-15T13:00:00Z"));
    h.step_ms(16.0);

    let shell_theme = {
        let (_, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        h.shell.host().current_theme(reactive)
    };
    assert_eq!(WINDOW_BACKDROP_RAW_BLUR_ALPHA, 0.76);
    assert_eq!(FLOATING_BACKDROP_BLUR_PX, 32.0);
    assert_eq!(MODAL_BACKDROP_BLUR_PX, 36.0);
    let tip_style = shell_theme.tooltip_style();
    assert_eq!(tip_style.backdrop_blur.0, FLOATING_BACKDROP_BLUR_PX);
    assert_eq!(
        tip_style.border_color,
        shell_theme.palette.border_glass_rim_floating
    );

    {
        let expected_shell_bar = ui::style::VisualStyle::default();
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.window_backdrop_mode(), WindowBackdropMode::Opaque);
        assert_eq!(win.clear_color(), shell_theme.palette.window_backdrop);

        let tb_root = h.shell.titlebar().root_node();
        let sb_root = h.shell.statusbar().root_node();
        assert_eq!(
            win.visual_style(tb_root).expect("tb vis"),
            expected_shell_bar
        );
        assert_eq!(
            win.visual_style(sb_root).expect("sb vis"),
            expected_shell_bar
        );
        assert_eq!(win.children(tb_root).len(), 1);
        assert_eq!(win.children(sb_root).len(), 1);

        let ws_slot = h.shell.workspace_slot_node();
        let canvas = win.parent(ws_slot).expect("canvas");
        let stage_node = win.children(ws_slot)[0];
        let layout_root = win.children(stage_node)[0];
        for node in [canvas, ws_slot, stage_node, layout_root] {
            assert_eq!(
                win.layout_style(node).expect("layout").clip,
                Clip::None,
                "workspace ancestors must not clip overlay outer shadows"
            );
        }
        let pane_node = win.children(layout_root)[0];
        let pane_vis = win.visual_style(pane_node).expect("pane vis");
        assert_eq!(pane_vis.backdrop_blur.0, 0.0);
        assert_eq!(pane_vis.background, shell_theme.palette.glass_panel);
        assert_eq!(pane_vis.corner_radius.top_left, shell_theme.radius.base);
        assert!(pane_vis.shadow.is_none());
        assert!(pane_vis.gradient.is_none());
        assert_eq!(pane_vis.border.width, px(1.0));
        assert_eq!(pane_vis.border.color, shell_theme.palette.border_glass_rim);
        let cmd_vis = win
            .visual_style(h.shell.titlebar().command_input_node())
            .expect("cmd vis");
        assert_eq!(cmd_vis.background, shell_theme.palette.chrome_well);
        assert_eq!(cmd_vis.border.width, px(1.0));
        assert_eq!(cmd_vis.border.color, shell_theme.palette.border_glass_rim);
        assert_eq!(WORKSPACE_INSET_X_PX, 4.0);
        assert_eq!(STATUSBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_HEIGHT, 36.0);
        assert_eq!(TITLEBAR_INSET_X_PX, 4.0);
        assert_eq!(TITLEBAR_TRIGGER_HEIGHT, 28.0);

        let stage_rect = win
            .node_geometry(stage_node)
            .expect("stage geom")
            .world_rect;
        assert!((stage_rect.origin.x.0 - WORKSPACE_INSET_X_PX).abs() < 1.0);
        assert!((stage_rect.origin.y.0 - TITLEBAR_HEIGHT).abs() < 1.0);
        let tb_ws_node = h
            .shell
            .titlebar()
            .workspace_trigger_node()
            .expect("workspace trigger");
        let tb_ws_rect = win
            .node_geometry(tb_ws_node)
            .expect("tb ws geom")
            .world_rect;
        assert_eq!(
            win.visual_style(tb_ws_node).expect("tb ws vis"),
            ui::style::VisualStyle::default().with_radius(shell_theme.radius.base)
        );
        assert!((tb_ws_rect.size.height.0 - TITLEBAR_TRIGGER_HEIGHT).abs() < 1.0);
        assert!((tb_ws_rect.origin.y.0 - 4.0).abs() < 1.0);
        let ws_to_stage_gap =
            stage_rect.origin.y.0 - (tb_ws_rect.origin.y.0 + tb_ws_rect.size.height.0);
        assert!((ws_to_stage_gap - 4.0).abs() < 1.0);
        let tb_content = win.children(tb_root)[0];
        let tb_zones = win.children(tb_content);
        assert_eq!(tb_zones.len(), 3);
        assert_eq!(tb_zones[1], h.shell.titlebar().center_cluster_node());
        assert_eq!(win.children(tb_zones[1]).len(), 3);
        assert_eq!(win.children(tb_zones[0]).len(), 2);
        assert_eq!(
            h.shell.titlebar().drag_nodes(),
            vec![win.children(tb_zones[0])[1], win.children(tb_zones[2])[0]]
        );
        let sb_right_rect = win
            .node_geometry(h.shell.statusbar().right_slot_node())
            .expect("sb right geom")
            .world_rect;
        assert!(
            ((sb_right_rect.origin.x.0 + sb_right_rect.size.width.0)
                - (1024.0 - STATUSBAR_INSET_X_PX))
                .abs()
                < 1.5
        );
        let expected_w = 1024.0 - WORKSPACE_INSET_X_PX * 2.0;
        let expected_h = 640.0 - TITLEBAR_HEIGHT - STATUSBAR_HEIGHT;
        assert!((stage_rect.size.width.0 - expected_w).abs() < 1.0);
        assert!((stage_rect.size.height.0 - expected_h).abs() < 1.0);
        let sb_left_rect = win
            .node_geometry(h.shell.statusbar().left_slot_node())
            .expect("sb left geom")
            .world_rect;
        assert!((sb_left_rect.origin.x.0 - STATUSBAR_INSET_X_PX).abs() < 1.0);
    }

    assert_eq!(
        h.headless
            .inspect_scene(h.win_id)
            .expect("scene")
            .backdrop_blur_count,
        0
    );
    assert_eq!(h.headless.kawase_pass_count(h.win_id), 0);

    {
        let win = h.headless.window_mut(h.win_id).expect("win");
        win.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        assert_eq!(win.clear_color(), Color::TRANSPARENT);
    }
    h.step_ms(16.0);
    assert_eq!(
        h.headless
            .inspect_scene(h.win_id)
            .expect("frosted scene")
            .backdrop_blur_count,
        0
    );
    assert_eq!(h.headless.kawase_pass_count(h.win_id), 0);

    let img_pre_tinted = h.headless.readback(h.win_id).expect("pre-tinted readback");
    for (x, y) in [(512, 2), (512, 636)] {
        let px_rgba = img_pre_tinted.pixel_at(x, y);
        assert_eq!(
            px_rgba,
            [0, 0, 0, 0],
            "PreTintedMaterial shell bar at ({x},{y}) must clear transparent, got {px_rgba:?}"
        );
    }

    {
        let win = h.headless.window_mut(h.win_id).expect("win");
        win.set_window_backdrop_mode(WindowBackdropMode::RawBlur);
        assert_eq!(
            win.clear_color(),
            shell_theme.palette.window_backdrop_raw_blur
        );
    }
    h.step_ms(16.0);
    let img_raw_blur = h.headless.readback(h.win_id).expect("raw blur readback");
    let expected_canvas_rgb = shell_theme.palette.window_backdrop.to_srgb_u8();
    for (x, y) in [(512, 2), (512, 636)] {
        let px_rgba = img_raw_blur.pixel_at(x, y);
        assert!(
            px_rgba[0].abs_diff(expected_canvas_rgb[0]) <= 2
                && px_rgba[1].abs_diff(expected_canvas_rgb[1]) <= 2
                && px_rgba[2].abs_diff(expected_canvas_rgb[2]) <= 2
                && px_rgba[3].abs_diff(194) <= 2,
            "RawBlur shell bar at ({x},{y}) must expose #141418@0.76, got {px_rgba:?}"
        );
    }

    {
        let (win, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        win.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowFocusChanged { focused: false },
        );
        assert_eq!(
            win.window_backdrop_mode(),
            WindowBackdropMode::PreTintedMaterial
        );
        assert_eq!(win.clear_color(), Color::TRANSPARENT);

        win.set_window_backdrop_mode(WindowBackdropMode::Opaque);
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowBackdropModeChanged(WindowBackdropMode::Opaque),
        );
        assert_eq!(win.clear_color(), shell_theme.palette.window_backdrop);

        win.set_window_backdrop_mode(WindowBackdropMode::RawBlur);
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowBackdropModeChanged(WindowBackdropMode::RawBlur),
        );
        assert_eq!(
            win.clear_color(),
            shell_theme.palette.window_backdrop_raw_blur
        );

        win.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
        let _ = h.shell.handle_input(
            win,
            reactive,
            &InputKind::WindowBackdropModeChanged(WindowBackdropMode::PreTintedMaterial),
        );
        assert_eq!(win.clear_color(), Color::TRANSPARENT);
    }

    h.sync_config();
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(
            win.window_backdrop_mode(),
            WindowBackdropMode::PreTintedMaterial
        );
        assert_eq!(win.clear_color(), Color::TRANSPARENT);
        let ws_slot_vis = win
            .visual_style(h.shell.workspace_slot_node())
            .expect("slot vis");
        assert!(ws_slot_vis.background.is_transparent());
    }

    h.shell.workspace_popover_mut().open();
    for _ in 0..8 {
        h.step_ms(16.0);
    }
    {
        let pop_card = h
            .shell
            .workspace_popover()
            .active_card_node()
            .expect("workspace popover card");
        let pop_vis = h
            .headless
            .window(h.win_id)
            .expect("win")
            .visual_style(pop_card)
            .expect("popover vis");
        assert_eq!(pop_vis.backdrop_blur.0, FLOATING_BACKDROP_BLUR_PX);
        assert_eq!(pop_vis.background, shell_theme.palette.glass_floating);
        assert_eq!(pop_vis.border.width, px(1.0));
        assert_eq!(
            pop_vis.border.color,
            shell_theme.palette.border_glass_rim_floating
        );
        assert!(
            h.headless
                .inspect_scene(h.win_id)
                .expect("popover scene")
                .backdrop_blur_count
                >= 1
        );
    }
    h.shell.workspace_popover_mut().close();
    for _ in 0..8 {
        h.step_ms(16.0);
    }

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    for _ in 0..8 {
        h.step_ms(16.0);
    }
    {
        let modal_node = h
            .shell
            .settings_modal()
            .active_modal_node()
            .expect("settings modal node");
        let modal_vis = h
            .headless
            .window(h.win_id)
            .expect("win")
            .visual_style(modal_node)
            .expect("modal vis");
        assert_eq!(modal_vis.backdrop_blur.0, MODAL_BACKDROP_BLUR_PX);
        assert_eq!(modal_vis.background, shell_theme.palette.glass_modal);
        assert_eq!(modal_vis.border.width, px(1.0));
        assert_eq!(
            modal_vis.border.color,
            shell_theme.palette.border_glass_rim_floating
        );
        assert!(
            h.headless
                .inspect_scene(h.win_id)
                .expect("modal scene")
                .backdrop_blur_count
                >= 1
        );
    }
    h.shell.settings_modal_mut().close();
    for _ in 0..16 {
        h.step_ms(16.0);
    }

    for ts in [
        "2026-06-15T13:00:15Z",
        "2026-06-15T13:00:30Z",
        "2026-06-15T13:01:00Z",
        "2026-06-15T13:05:00Z",
    ] {
        h.set_clock(ts_at(ts));
        let ticked = {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            h.shell.tick_frame(win, reactive, 0.016)
        };
        let out = h.headless.step_window(h.win_id, 16.0).expect("idle step");
        assert!(!ticked, "zero 15s ambient timer wakeups at {ts}");
        assert!(out.idle, "shell must remain idle across clock advance {ts}");
        assert!(!out.did_layout && !out.did_paint);
    }
}

#[test]
fn window_controls_icon_tint_only_and_overlay_titlebar_dismiss() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let min_btn = h
        .shell
        .titlebar()
        .minimize_button_node()
        .expect("minimize button");
    let max_btn = h
        .shell
        .titlebar()
        .maximize_button_node()
        .expect("maximize button");
    let close_btn = h
        .shell
        .titlebar()
        .close_button_node()
        .expect("close button");

    {
        let win = h.headless.window(h.win_id).expect("win");
        let rects: Vec<_> = [min_btn, max_btn, close_btn]
            .into_iter()
            .map(|b| {
                assert!(
                    win.visual_style(b)
                        .expect("cluster btn vis")
                        .background
                        .is_transparent()
                );
                let r = win.node_screen_rect(b);
                assert!((r.size.width.0 - 38.0).abs() <= 0.5);
                assert!((r.size.height.0 - 36.0).abs() <= 0.5);
                assert!((r.size.height.0 - TITLEBAR_HEIGHT).abs() <= 0.5);
                r
            })
            .collect();
        for pair in rects.windows(2) {
            let gap = pair[1].origin.x.0 - (pair[0].origin.x.0 + pair[0].size.width.0);
            assert!(gap.abs() <= 0.5);
            let center_dx = (pair[1].origin.x.0 + pair[1].size.width.0 * 0.5)
                - (pair[0].origin.x.0 + pair[0].size.width.0 * 0.5);
            assert!((center_dx - 38.0).abs() <= 0.5);
        }
        let close_parent = win.parent(close_btn).expect("win_controls");
        assert_eq!(win.children(close_parent).len(), 3);
    }

    let palette = {
        let (_, reactive) = h
            .headless
            .window_and_reactive_mut(h.win_id)
            .expect("window");
        h.shell.host().current_theme(reactive).palette
    };

    for btn in [min_btn, max_btn, close_btn] {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_eq!(win.children(btn).len(), 1);
    }
    let min_icon = h.headless.window(h.win_id).expect("win").children(min_btn)[0];
    let max_icon = h.headless.window(h.win_id).expect("win").children(max_btn)[0];
    let close_icon = h
        .headless
        .window(h.win_id)
        .expect("win")
        .children(close_btn)[0];

    for (btn, icon, expected) in [
        (min_btn, min_icon, palette.text_primary),
        (max_btn, max_icon, palette.text_primary),
        (close_btn, close_icon, palette.danger),
    ] {
        let pt = h.node_center(btn);
        h.move_pointer(pt);
        h.step_ms(16.0);
        h.step_ms(260.0);
        let win = h.headless.window(h.win_id).expect("win");
        assert!(win.is_hovered(btn));
        assert!(
            win.visual_style(btn)
                .expect("btn vis")
                .background
                .is_transparent()
        );
        assert_color_close(win.node_motion(icon).fill.expect("icon fill"), expected);
    }

    h.move_pointer(LogicalPoint::new(px(512.0), px(300.0)));
    h.step_ms(16.0);
    h.step_ms(260.0);
    assert_color_close(
        h.headless
            .window(h.win_id)
            .expect("win")
            .node_motion(close_icon)
            .fill
            .expect("close rest fill"),
        palette.text_secondary,
    );

    assert!(!h.shell.has_blocking_overlay());
    let drag_nodes = h.shell.titlebar().drag_nodes();
    assert!(!drag_nodes.is_empty());
    let titlebar_blank = h.node_center(drag_nodes[0]);
    assert!(titlebar_blank.y.0 < TITLEBAR_HEIGHT);

    let ws_trigger = h
        .shell
        .titlebar()
        .workspace_trigger_node()
        .expect("workspace trigger");
    h.click_node(ws_trigger);
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.workspace_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    let kx_trigger = h.shell.titlebar().kytrix_trigger_node();
    h.click_node(kx_trigger);
    h.step_ms(16.0);
    assert!(h.shell.kytrix_popover().is_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.kytrix_popover().is_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    let conn_trigger = h.shell.statusbar().right_slot_node();
    h.click_node(conn_trigger);
    h.step_ms(16.0);
    assert!(h.shell.statusbar().connection_popover_open());
    assert!(h.shell.has_blocking_overlay());

    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().connection_popover_open());
    assert!(!h.shell.has_blocking_overlay());
    h.step_ms(180.0);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::Appearance);
    h.step_ms(16.0);
    assert!(h.shell.has_blocking_overlay());
    h.key_down(KeyCode::Escape, Modifiers::default());
    h.step_ms(180.0);
    assert!(!h.shell.has_blocking_overlay());

    h.shell.statusbar_mut().toggle_sessions_popover();
    h.step_ms(16.0);
    assert!(h.shell.statusbar().sessions_popover_open());
    assert!(h.shell.has_blocking_overlay());
    h.click_point(titlebar_blank);
    h.step_ms(16.0);
    assert!(!h.shell.statusbar().sessions_popover_open());
    assert!(!h.shell.has_blocking_overlay());
}

#[test]
fn settings_save_failure_routes_to_nonblocking_toast_host() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("corp"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            Ok(())
        })
        .expect("seed proxy");
    h.secrets.fail_delete.store(true, Ordering::Release);

    h.shell
        .settings_modal_mut()
        .open(SettingsPageId::ProxyServers);
    h.step_ms(16.0);

    let delete_label = h
        .shell
        .host()
        .language
        .translate()
        .text("settings_ui.ai.delete");
    let modal = h
        .shell
        .settings_modal()
        .active_modal_node()
        .expect("settings modal");
    let del_btn = find_node_by_a11y_label(
        h.headless.window(h.win_id).expect("win"),
        modal,
        delete_label.as_str(),
    )
    .expect("proxy delete button");
    h.click_node(del_btn);
    h.step_ms(16.0);

    let confirm_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .rfind(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some(delete_label.as_str())
            })
            .expect("confirm delete dialog button")
            .id
    };
    h.click_node(confirm_btn);

    let fail_title = h
        .shell
        .host()
        .language
        .translate()
        .text("settings_ui.save_failed.title");
    h.wait_until(std::time::Duration::from_secs(3), |h| {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .any(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()))
    });

    assert!(
        h.shell.settings_modal().is_open(),
        "save failure toast must remain non-blocking while settings stays open"
    );

    let toast_node = {
        let win = h.headless.window(h.win_id).expect("win");
        widget::headless::assertions::dom_nodes(win)
            .into_iter()
            .find(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()))
            .expect("toast title node")
    };
    assert!(
        toast_node.y >= 44.0 && toast_node.y <= 120.0,
        "toast must appear below titlebar near top center, y={}",
        toast_node.y
    );

    for _ in 0..25 {
        h.step_ms(250.0);
    }
    let win = h.headless.window(h.win_id).expect("win");
    let still_present = widget::headless::assertions::dom_nodes(win)
        .into_iter()
        .any(|n| n.visible && n.text.as_deref() == Some(fail_title.as_str()));
    assert!(!still_present, "toast must auto-dismiss after timeout");
    let _ = Arc::strong_count(&h.secrets);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_shell_renders_with_metal_backend_and_readback() {
    use ui::math::{LogicalSize, ScaleFactor};

    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    let cur = h.headless.window(h.win_id).expect("win").viewport();
    h.headless.resize_window(
        h.win_id,
        LogicalSize::new(px(cur.width.0 + 1.0), cur.height),
        ScaleFactor::ONE,
    );
    let out = h
        .headless
        .step_window(h.win_id, 16.0)
        .expect("macos shell step");
    assert!(out.did_render);
    assert!(
        out.render_stats.backend_name.starts_with("Metal("),
        "expected Metal backend, got `{}`",
        out.render_stats.backend_name
    );
    let img = h.headless.readback(h.win_id).expect("shell readback");
    assert!(img.width > 0 && img.height > 0);
    let bg = ui::theme::Theme::dark()
        .palette
        .window_backdrop
        .to_srgb_u8();
    let stats = img.region_stats(0, 0, img.width, img.height, bg, 6);
    assert!(
        stats.non_bg_ratio() > 0.01,
        "expected non-blank Metal shell readback, got {stats:?}"
    );
    h.headless
        .trim_idle_resources(h.win_id)
        .expect("trim shell idle");
}

#[test]
fn titlebar_symmetric_center_cluster_and_command_input_preservation() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build_with_workspaces(false, None, fixed, Some(3));
    h.resize(1280.0, 800.0);

    {
        let win = h.headless.window(h.win_id).expect("win");
        let tb_rect = win
            .node_geometry(h.shell.titlebar().root_node())
            .expect("tb rect")
            .world_rect;
        assert!((tb_rect.size.height.0 - 36.0).abs() <= 0.5);

        let cluster = h.shell.titlebar().center_cluster_node();
        let cluster_rect = win.node_geometry(cluster).expect("cluster").world_rect;
        let cluster_cx = cluster_rect.origin.x.0 + cluster_rect.size.width.0 * 0.5;
        assert!(
            (cluster_cx - 640.0).abs() <= 0.5,
            "center cluster must be dead-centered: cx={cluster_cx}"
        );

        let ws_node = h
            .shell
            .titlebar()
            .workspace_trigger_node()
            .expect("ws trigger");
        let cmd_node = h.shell.titlebar().command_input_node();
        let kx_node = h.shell.titlebar().kytrix_trigger_node();
        assert_eq!(win.children(cluster), &[ws_node, cmd_node, kx_node]);

        let ws_r = win.node_geometry(ws_node).expect("ws").world_rect;
        let cmd_r = win.node_geometry(cmd_node).expect("cmd").world_rect;
        let kx_r = win.node_geometry(kx_node).expect("kx").world_rect;
        assert!(ws_r.size.width.0 <= TITLEBAR_WORKSPACE_MAX_WIDTH + 0.5);
        assert!((cmd_r.size.width.0 - TITLEBAR_COMMAND_INPUT_WIDTH).abs() <= 0.5);
        for r in [ws_r, cmd_r, kx_r] {
            assert!((r.size.height.0 - 28.0).abs() <= 0.5);
        }
        assert!(
            (cmd_r.origin.x.0 - (ws_r.origin.x.0 + ws_r.size.width.0) - TITLEBAR_CENTER_GAP_PX)
                .abs()
                <= 0.5
        );
        assert!(
            (kx_r.origin.x.0 - (cmd_r.origin.x.0 + cmd_r.size.width.0) - TITLEBAR_CENTER_GAP_PX)
                .abs()
                <= 0.5
        );
    }

    let cmd_node = h.shell.titlebar().command_input_node();
    let cmd_text_node = h.shell.titlebar().command_input_text_node();
    h.click_node(cmd_node);
    h.step_ms(16.0);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").focused_node(),
        Some(cmd_text_node)
    );

    h.type_text("btc-perp");
    h.step_ms(16.0);
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("btc-perp")
    );

    h.key_down(KeyCode::Enter, Modifiers::default());
    h.step_ms(16.0);
    assert!(!h.shell.has_blocking_overlay());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("btc-perp")
    );

    let clear_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y_label(win, cmd_node, "Clear search").expect("clear search btn")
    };
    h.click_node(clear_btn);
    h.step_ms(16.0);
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("")
    );

    h.click_node(cmd_node);
    h.step_ms(16.0);
    h.type_text("eth-spot");
    h.step_ms(16.0);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").focused_node(),
        Some(cmd_text_node)
    );

    let primary = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    let ws2_id = h.shell.manager().entries()[1].id.clone();
    assert!(h.key_down(KeyCode::Digit2, primary));
    h.step_ms(16.0);
    assert_eq!(h.shell.manager().active_id(), &ws2_id);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").focused_node(),
        Some(cmd_text_node)
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("eth-spot")
    );

    h.shell.kytrix_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.kytrix_popover().is_open());
    h.shell.kytrix_popover_mut().close();
    h.step_ms(160.0);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").focused_node(),
        Some(cmd_text_node)
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("eth-spot")
    );

    h.shell.workspace_popover_mut().open();
    h.step_ms(16.0);
    assert!(h.shell.workspace_popover().is_open());
    h.shell.workspace_popover_mut().close();
    h.step_ms(160.0);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").focused_node(),
        Some(cmd_text_node)
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .editor_text(cmd_text_node)
            .as_deref(),
        Some("eth-spot")
    );
}

#[test]
fn titlebar_command_input_survives_background_ws_updater_and_avatar_events() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let cache_dir = TempDir::new().expect("avatar cache");
    let avatar_store = build_loopback_avatar_store(
        cache_dir.path().to_path_buf(),
        SmolStr::new_static("127.0.0.1"),
    );

    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0-setup.exe").expect("url"),
            format: ReleaseFormat::Nsis,
            sha256: None,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms,
    };

    let mut h = TestHarness::build_with_avatar_store(Some(manifest), fixed, avatar_store);
    h.resize(1280.0, 800.0);

    let png = encode_solid_png(32, 32, [45, 165, 235, 255]);
    let srv_cancel = CancellationToken::new();
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    {
        let rt_h = h.rt.handle().clone();
        let cancel = srv_cancel.clone();
        let png = png;
        h.rt.spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let _ = addr_tx.send(addr);
            loop {
                let mut stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    res = listener.accept() => match res {
                        Ok((s, _)) => s,
                        Err(_) => break,
                    }
                };
                let png = png.clone();
                rt_h.spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(&png).await;
                });
            }
        });
    }
    let srv_addr = addr_rx.recv().expect("srv addr");
    let avatar_url = format!("http://{srv_addr}/bg-avatar.png");

    let cmd_node = h.shell.titlebar().command_input_node();
    let cmd_text_node = h.shell.titlebar().command_input_text_node();
    h.click_node(cmd_node);
    h.step_ms(16.0);
    h.type_text("sol-perp");
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(win.focused_node(), Some(cmd_text_node));
        assert_eq!(win.editor_text(cmd_text_node).as_deref(), Some("sol-perp"));
    }

    h.shell.services().updater.check_now();
    h.wait_until(Duration::from_secs(3), |h| {
        matches!(
            h.shell.services().updater.phase(),
            UpdaterPhase::Available(_)
        )
    });
    h.step_ms(16.0);
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            !win.layout_style(h.shell.titlebar().kytrix_update_dot_node())
                .expect("dot style")
                .is_display_none()
        );
        assert_eq!(win.focused_node(), Some(cmd_text_node));
        assert_eq!(win.editor_text(cmd_text_node).as_deref(), Some("sol-perp"));
    }

    h.kytrix
        .set_session(AuthSessionState::SignedIn(AccountIdentity {
            user_id: SmolStr::new_static("user-bg-events"),
            display_name: SmolStr::new_static("BG Events"),
            plan: PlanCode::Pro,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("bg-gh")),
                avatar_url: Some(SmolStr::new(&avatar_url)),
            }],
        }));
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell.avatar_controller().avatar_gen() >= 1
    });

    let updated_at = UnixMillis::new(1_784_125_800_000).expect("ts");
    let _ = h.market_ws_tx.send(Arc::from(vec![WsConnectionMetrics {
        id: SmolStr::new_static("binance:spot"),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BIN"),
        scope: SmolStr::new_static("spot"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(19),
        updated_at,
    }]));
    let _ = h.kytrix_ws_tx.send(Some(WsConnectionMetrics {
        id: SmolStr::new_static("kytrix:cloud"),
        label: SmolStr::new_static("Kytrix"),
        short_label: SmolStr::new_static("KX"),
        scope: SmolStr::new_static("cloud"),
        kind: WsMetricKind::ActiveStream,
        state: WsConnectionState::Connected,
        rtt_ms: Some(14),
        updated_at,
    }));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let win = h.headless.window(h.win_id).expect("win");
    assert_eq!(win.focused_node(), Some(cmd_text_node));
    assert_eq!(win.editor_text(cmd_text_node).as_deref(), Some("sol-perp"));

    srv_cancel.cancel();
}

#[test]
fn corrupt_hyperliquid_address_book_shows_non_blocking_warning_toast() {
    let ts: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build_with_corrupt_hyperliquid_wallets(ts);
    h.step_ms(16.0);

    assert!(!h.shell.has_recovery_alert());
    assert!(!h.shell.has_blocking_overlay());

    let root = h.headless.window(h.win_id).expect("win").root();
    let texts = h.collect_subtree_texts(root);
    assert!(
        texts.iter().any(|(_, text)| {
            text.contains("Recovered corrupt Hyperliquid address book")
                && text.contains(".corrupt-1.bak")
        }),
        "expected non-blocking warning toast for corrupt hyperliquid address book, got texts: {texts:?}"
    );

    h.shell.shutdown();
}
