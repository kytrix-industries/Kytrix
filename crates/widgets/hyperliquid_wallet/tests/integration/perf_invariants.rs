use std::{sync::Arc, time::Duration};

use data_core::decimal::Decimal;
use market_model::{
    hyperliquid::{HyperliquidFillDirection, HyperliquidUserFill, HyperliquidWalletUpdate},
    market::TradeSide,
};
use smol_str::format_smolstr;
use ui::{
    event::{InputKind, Modifiers},
    math::{LogicalPoint, px},
};
use widget::headless::{
    assertions::{assert_no_visible_text_overlap, find_node_by_a11y},
    harness::WidgetHarness,
};
use widget_hyperliquid_wallet::{
    clock::ManualWalletClock,
    config::{HyperliquidWalletConfig, OverviewChartMode, WalletEntry},
    engine::LIVE_FEED_MAX_ITEMS,
    view::types::{
        LayoutMode, PrimaryDetailTab, WorkspaceStage, reset_wallet_render_counters,
        wallet_render_counters,
    },
};

use crate::fixtures::{
    DEFAULT_NOW_MS, addr, btc_perp, dec, eth_perp, find_chart_box_by_title, hype_spot,
    make_test_audio_hub, make_wallet_harness, push_fast_prices, seed_10_wallets, seed_rich_wallet,
    setup_hl_hub, ts, wait_until_wallets_loaded, widget_ref, xyz_sol_perp,
};

fn build_10_wallet_harness(
    size: (f32, f32),
    fills_per_wallet: usize,
) -> (
    WidgetHarness,
    Arc<market_model::memory::InMemoryMarketHub>,
    Vec<WalletEntry>,
) {
    reset_wallet_render_counters();
    let hub = setup_hl_hub();
    let entries = seed_10_wallets(&hub, DEFAULT_NOW_MS, fills_per_wallet);
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let cfg = HyperliquidWalletConfig {
        wallets: entries.clone(),
        ..HyperliquidWalletConfig::default()
    };
    let mut h = make_wallet_harness(Arc::clone(&hub), clock, audio, cfg, size, None);
    let addrs: Vec<_> = entries.iter().map(|e| e.address).collect();
    wait_until_wallets_loaded(&mut h, &addrs);
    (h, hub, entries)
}

fn build_single_wallet_detail_harness(
    size: (f32, f32),
    fill_count: usize,
) -> (
    WidgetHarness,
    Arc<market_model::memory::InMemoryMarketHub>,
    data_core::address::EvmAddress,
) {
    reset_wallet_render_counters();
    let hub = setup_hl_hub();
    let w1 = addr(1);
    seed_rich_wallet(&hub, w1, DEFAULT_NOW_MS, fill_count, 1.0);
    let clock = Arc::new(ManualWalletClock::new(DEFAULT_NOW_MS));
    let audio = make_test_audio_hub();
    let cfg = HyperliquidWalletConfig {
        wallets: vec![WalletEntry {
            address: w1,
            alias: smol_str::SmolStr::new_static("Whale One"),
            note: smol_str::SmolStr::new_static(""),
            tags: vec![smol_str::SmolStr::new_static("whale")],
            color_index: 0,
            alerts_enabled: true,
        }],
        ..HyperliquidWalletConfig::default()
    };
    let mut h = make_wallet_harness(Arc::clone(&hub), clock, audio, cfg, size, None);
    wait_until_wallets_loaded(&mut h, &[w1]);
    h.click_text("Whale One");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).stage() == WorkspaceStage::Detail(w1)
            && widget_ref(harness)
                .engine()
                .wallets
                .get(&w1)
                .is_some_and(|st| !st.fundings.is_empty())
    });
    h.pump_until_idle(60);
    (h, hub, w1)
}

#[test]
fn hl_zero_text_overlap_all_views_wide_and_narrow() {
    let (mut h, _, _) = build_10_wallet_harness((1280.0, 800.0), 48);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::SplitWide);
    assert_no_visible_text_overlap(h.window());

    h.click_text("Activity timeline");
    h.pump_until_idle(30);
    assert_no_visible_text_overlap(h.window());

    h.click_text("Live activity");
    h.pump_until_idle(30);
    assert_no_visible_text_overlap(h.window());

    h.click_text("Whale 1");
    h.pump_until_idle(60);
    assert_no_visible_text_overlap(h.window());

    for tab in [
        "Positions",
        "Spot",
        "Vaults",
        "Orders",
        "Historical",
        "TWAP",
        "Fills",
        "Ledger",
        "Funding",
    ] {
        h.click_text(tab);
        h.pump_until_idle(30);
        assert_no_visible_text_overlap(h.window());
    }

    h.resize(420.0, 700.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::CompactNarrow);
    assert_no_visible_text_overlap(h.window());

    for tab in [
        "Analytics",
        "Positions",
        "Spot",
        "Vaults",
        "Orders",
        "Historical",
        "TWAP",
        "Fills",
        "Ledger",
        "Funding",
    ] {
        h.click_text(tab);
        h.pump_until_idle(30);
        assert_no_visible_text_overlap(h.window());
    }

    h.click_text("Back to overview");
    h.pump_until_idle(40);
    assert_no_visible_text_overlap(h.window());

    h.click_text("Live activity");
    h.pump_until_idle(30);
    assert_no_visible_text_overlap(h.window());

    h.resize(1280.0, 800.0);
    h.pump_until_idle(40);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::SplitWide);
    assert_no_visible_text_overlap(h.window());
}

#[test]
fn hl_single_shared_fast_ctx_subscription_for_10_wallets() {
    let (_h, hub, _) = build_10_wallet_harness((1280.0, 800.0), 8);
    let counts = hub.hl_sub_counts();
    assert_eq!(counts.fast_ctx.created, 1);
    assert_eq!(counts.fast_ctx.active, 1);
    assert_eq!(counts.clearinghouse.active, 10);
    assert_eq!(counts.spot.active, 10);
    assert_eq!(counts.user_fills.active, 10);
    assert_eq!(counts.user_ledger.active, 10);
    assert_eq!(counts.open_orders.active, 0);
}

#[test]
fn hl_draw_calls_bounded_wide_split() {
    let (mut h, _, _) = build_10_wallet_harness((1280.0, 800.0), 24);
    let _ = h.readback();
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 64,
        "wide draw_calls={draw_calls} limit=64"
    );

    h.click_text("Whale 1");
    h.pump_until_idle(60);
    let _ = h.readback();
    let detail_draws = h.window().last_render_stats().draw_calls;
    assert!(
        detail_draws > 0 && detail_draws <= 64,
        "wide detail draw_calls={detail_draws} limit=64"
    );
}

#[test]
fn hl_draw_calls_bounded_narrow() {
    let (mut h, _, _) = build_10_wallet_harness((420.0, 700.0), 24);
    assert_eq!(widget_ref(&h).layout_mode(), LayoutMode::CompactNarrow);
    let _ = h.readback();
    let draw_calls = h.window().last_render_stats().draw_calls;
    assert!(
        draw_calls > 0 && draw_calls <= 48,
        "narrow draw_calls={draw_calls} limit=48"
    );
}

#[test]
fn hl_fast_price_tick_10_wallets_zero_node_churn() {
    let (mut h, hub, _) = build_10_wallet_harness((1280.0, 800.0), 12);
    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for step in 0..10 {
        let btc_px = 65_000.0 + step as f64 * 150.0;
        let eth_px = 3_200.0 + step as f64 * 15.0;
        let sol_px = 150.0 + step as f64 * 1.5;
        let hype_px = 24.5 + step as f64 * 0.2;
        push_fast_prices(
            &hub,
            &[
                (&btc_perp(), btc_px),
                (&eth_perp(), eth_px),
                (&xyz_sol_perp(), sol_px),
                (&hype_spot(), hype_px),
            ],
        );
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    let c = wallet_render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(c.toolbar_rebuilds, 0);
    assert_eq!(c.sidebar_rebuilds, 0);
    assert_eq!(c.overview_rebuilds, 0);
    assert_eq!(c.table_rebuilds, 0);
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.chart_base_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn hl_fast_price_tick_10_wallets_zero_full_layout() {
    let (mut h, hub, _) = build_10_wallet_harness((1280.0, 800.0), 12);
    h.pump_until_idle(40);
    let mut layout_frames = 0u64;

    for step in 0..10 {
        let btc_px = 66_000.0 + step as f64 * 120.0;
        let eth_px = 3_250.0 + step as f64 * 12.0;
        push_fast_prices(&hub, &[(&btc_perp(), btc_px), (&eth_perp(), eth_px)]);
        std::thread::sleep(Duration::from_millis(2));
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_frames += 1;
        }
    }
    assert_eq!(layout_frames, 0);
}

#[test]
fn hl_equity_crosshair_scrub_zero_base_rebuild_zero_node_churn() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 40);
    assert_eq!(widget_ref(&h).detail_tab(), PrimaryDetailTab::Analytics);
    let eq_box = find_chart_box_by_title(&h, "Equity & cumulative PnL");
    let eq_rect = h.rect_of(eq_box);

    h.hover(
        eq_rect.origin.x.value() + eq_rect.size.width.value() * 0.2,
        eq_rect.origin.y.value() + eq_rect.size.height.value() * 0.5,
    );
    h.pump_until_idle(20);
    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for step in 1..=20 {
        let frac = 0.1 + (step as f32 / 20.0) * 0.8;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(eq_rect.origin.x.value() + eq_rect.size.width.value() * frac),
                    px(eq_rect.origin.y.value() + eq_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    let c = wallet_render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(c.chart_base_rebuilds, 0);
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn hl_timeline_hover_sweep_zero_base_rebuild_zero_node_churn() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 40);
    h.wheel_px(700.0, 400.0, 0.0, -500.0, Modifiers::empty());
    h.pump_until_idle(60);
    let tl_box = find_chart_box_by_title(&h, "Execution timeline");
    let tl_rect = h.window().node_screen_rect(tl_box);
    let tl_y = tl_rect.origin.y.value() + tl_rect.size.height.value() * 0.5;
    let bucket_x = (0..12)
        .map(|s| tl_rect.origin.x.value() + tl_rect.size.width.value() * (0.95 - s as f32 * 0.06))
        .find(|&px_x| {
            widget_ref(&h)
                .detail()
                .analytics()
                .hit_test_timeline_bucket(h.window(), LogicalPoint::new(px(px_x), px(tl_y)))
                .is_some()
        })
        .expect("visible timeline bucket");

    h.hover(bucket_x, tl_y);
    h.pump_until_idle(20);
    widget::headless::assertions::assert_contains_text(h.window(), "Notional");
    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for step in 1..=20 {
        let frac = 0.1 + (step as f32 / 20.0) * 0.8;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(tl_rect.origin.x.value() + tl_rect.size.width.value() * frac),
                    px(tl_rect.origin.y.value() + tl_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    let c = wallet_render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(c.chart_base_rebuilds, 0);
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn hl_treemap_hover_sweep_zero_node_churn() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 20);
    let treemap =
        find_node_by_a11y(h.window(), accesskit::Role::Group, "treemap").expect("treemap");
    let tiles: Vec<_> = h
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && crate::fixtures::is_descendant(h.window(), n.id, treemap.id)
        })
        .collect();
    assert!(tiles.len() >= 2);

    h.hover(
        tiles[0].x + tiles[0].width * 0.5,
        tiles[0].y + tiles[0].height * 0.5,
    );
    h.pump_until_idle(20);
    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for idx in 0..12 {
        let tile = &tiles[idx % tiles.len()];
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(tile.x + tile.width * 0.5),
                    px(tile.y + tile.height * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    let c = wallet_render_counters();
    assert_eq!(max_delta, 0);
    assert_eq!(c.analytics_rebuilds, 0);
    assert_eq!(c.hover_card_rebuilds, 0);
}

#[test]
fn hl_detail_on_demand_ws_unsubscribes_on_leave() {
    let (mut h, hub, entries) = build_10_wallet_harness((1280.0, 800.0), 10);
    let before = hub.hl_sub_counts();
    assert_eq!(before.open_orders.active, 0);
    assert_eq!(before.user_fundings.active, 0);
    assert_eq!(before.user_twap_slice_fills.active, 0);

    h.click_text("Whale 1");
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).stage() == WorkspaceStage::Detail(entries[0].address)
            && !widget_ref(harness)
                .engine()
                .wallets
                .get(&entries[0].address)
                .expect("w1")
                .fundings
                .is_empty()
    });
    let on_detail = hub.hl_sub_counts();
    assert_eq!(on_detail.open_orders.active, 1);
    assert_eq!(on_detail.user_fundings.active, 1);
    assert_eq!(on_detail.user_twap_slice_fills.active, 1);

    h.click_text("All wallets");
    h.pump_until(Duration::from_secs(3), |_| {
        let c = hub.hl_sub_counts();
        c.open_orders.active == 0
            && c.user_fundings.active == 0
            && c.user_twap_slice_fills.active == 0
    });
    let after_leave = hub.hl_sub_counts();
    assert_eq!(after_leave.open_orders.active, 0);
    assert_eq!(after_leave.user_fundings.active, 0);
    assert_eq!(after_leave.user_twap_slice_fills.active, 0);
}

#[test]
fn hl_tab_switch_bounded_nodes_no_leak() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 60);
    let baseline = h.dom_nodes().len();

    for _ in 0..3 {
        for tab in [
            "Positions",
            "Spot",
            "Vaults",
            "Orders",
            "Historical",
            "TWAP",
            "Fills",
            "Ledger",
            "Funding",
            "Analytics",
        ] {
            h.click_text(tab);
            h.pump_until_idle(30);
            assert!(h.dom_nodes().len() <= baseline + 48);
        }
    }
    assert_eq!(h.dom_nodes().len(), baseline);
    assert_eq!(h.window().open_overlay_count(), 0);
}

#[test]
fn hl_scroll_2k_trades_zero_node_churn() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 2_000);
    h.click_text("Fills");
    h.pump_until_idle(40);

    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let vp_rect = h.rect_of(widget_ref(&h).detail().table().viewport_node());
    let sx = vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5;
    let sy = vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5;
    let mut max_delta = 0usize;

    for step in 0..20 {
        let dy = if step < 10 { -280.0 } else { 280.0 };
        h.wheel_px(sx, sy, 0.0, dy, Modifiers::empty());
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }

    assert_eq!(max_delta, 0);
    assert_eq!(wallet_render_counters().table_rebuilds, 0);
    assert_eq!(wallet_render_counters().toolbar_rebuilds, 0);
}

#[test]
fn hl_scroll_2k_trades_zero_full_layout() {
    let (mut h, _, _) = build_single_wallet_detail_harness((1280.0, 800.0), 2_000);
    h.click_text("Fills");
    h.pump_until_idle(40);

    let vp_rect = h.rect_of(widget_ref(&h).detail().table().viewport_node());
    let sx = vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5;
    let sy = vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5;
    let mut layout_frames = 0u64;

    for step in 0..20 {
        let dy = if step < 10 { -280.0 } else { 280.0 };
        h.headless.inject_input(
            h.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(sx), px(sy)),
                delta: ui::event::ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ui::event::ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = h.pump_frame(16.6);
        if out.did_layout {
            layout_frames += 1;
        }
    }
    assert_eq!(layout_frames, 0);
}

#[test]
fn hl_live_feed_500_append_bounded_memory_zero_node_churn() {
    let (mut h, hub, entries) = build_10_wallet_harness((1280.0, 800.0), 10);
    h.click_text("Live activity");
    h.pump_until_idle(40);

    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();
    let mut max_delta = 0usize;

    for batch in 0..10usize {
        let mut fills = Vec::with_capacity(60);
        for i in 0..60usize {
            let tid = 500_000 + (batch * 60 + i) as u64;
            fills.push(HyperliquidUserFill {
                address: entries[i % entries.len()].address,
                listing: btc_perp(),
                tid,
                oid: tid,
                hash: format_smolstr!("0x{:064x}", tid),
                timestamp: ts(DEFAULT_NOW_MS + tid as i64 * 10),
                side: TradeSide::Buy,
                quantity: dec(1.0),
                price: dec(65_000.0),
                start_position: Decimal::ZERO,
                closed_pnl: Decimal::ZERO,
                fee: dec(2.0),
                fee_token: smol_str::SmolStr::new_static("USDC"),
                crossed: true,
                liquidation: false,
                direction: Some(HyperliquidFillDirection::OpenLong),
            });
        }
        {
            let st = hub.state.read();
            if let Some(prod) = st.hl_user_fills_producers.first() {
                let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                    is_snapshot: false,
                    fills,
                });
            }
        }
        std::thread::sleep(Duration::from_millis(2));
        h.pump_frame(16.6);
        max_delta = max_delta.max(h.dom_nodes().len().abs_diff(base_nodes));
    }
    h.pump_until_idle(40);

    assert_eq!(widget_ref(&h).engine().live_feed.len(), LIVE_FEED_MAX_ITEMS);
    assert_eq!(max_delta, 0);
    assert_eq!(wallet_render_counters().table_rebuilds, 0);
}

#[test]
fn hl_idle_frame_zero_layout_zero_paint() {
    let (mut h, _, _) = build_10_wallet_harness((1280.0, 800.0), 16);
    h.pump_until_idle(60);
    for frame_idx in 0..10 {
        let out = h.pump_frame(16.6);
        assert!(
            out.idle && !out.did_layout && !out.did_paint,
            "idle frame {frame_idx}: idle={} did_layout={} did_paint={}",
            out.idle,
            out.did_layout,
            out.did_paint
        );
    }

    let _ = OverviewChartMode::EquityCurve;
}

#[test]
fn hl_privacy_toggle_zero_node_churn_zero_layout() {
    let (mut h, _, _) = build_10_wallet_harness((1280.0, 800.0), 16);
    h.pump_until_idle(40);
    reset_wallet_render_counters();
    let base_nodes = h.dom_nodes().len();

    let priv_btn = find_node_by_a11y(
        h.window(),
        accesskit::Role::Button,
        "Hide balances (Privacy mode)",
    )
    .expect("privacy button");
    h.click(
        priv_btn.x + priv_btn.width * 0.5,
        priv_btn.y + priv_btn.height * 0.5,
    );
    let out1 = h.pump_frame(16.6);
    assert!(!out1.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(widget_ref(&h).config_ref().privacy_mode);

    h.click(
        priv_btn.x + priv_btn.width * 0.5,
        priv_btn.y + priv_btn.height * 0.5,
    );
    let out2 = h.pump_frame(16.6);
    assert!(!out2.did_layout);
    assert_eq!(h.dom_nodes().len(), base_nodes);
    assert!(!widget_ref(&h).config_ref().privacy_mode);

    let c = wallet_render_counters();
    assert_eq!(c.toolbar_rebuilds, 0);
    assert_eq!(c.sidebar_rebuilds, 0);
    assert_eq!(c.overview_rebuilds, 0);
}
