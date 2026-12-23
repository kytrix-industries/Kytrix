use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    address::EvmAddress,
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::VenueLoadState,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidDexClearinghouseState, HyperliquidFillDirection,
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerEvent,
        HyperliquidLeverage, HyperliquidMarginMode, HyperliquidMarginSummary, HyperliquidOpenOrder,
        HyperliquidOrderKind, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint,
        HyperliquidPortfolioSeries, HyperliquidSpotBalance, HyperliquidSpotPair,
        HyperliquidSpotState, HyperliquidTransferDirection, HyperliquidTwapSliceFill,
        HyperliquidUserFill, HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    instrument::{
        CatalogSnapshot, Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind,
    },
    market::{PositionSide, TradeSide},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::{
        CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor,
        VenueId, VenueRoute,
    },
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::{InputKind, Modifiers, ScrollDelta, ScrollPhase},
    headless::{DomDumpNode, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    theme::Theme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::LanguageState,
};
use widget_hyperliquid_wallet::{
    analytics::{
        build_execution_timeline, compute_coin_pnl_attribution, compute_exposure_breakdown,
        compute_portfolio_analytics, compute_trader_alpha,
    },
    charts::{
        EquityChartMode, SceneScratch, build_coin_pnl_base, build_daily_pnl_base,
        build_drawdown_base, build_equity_pnl_base, build_exposure_treemap_items,
        build_timeline_base,
    },
    clock::{ManualWalletClock, WalletClock},
    config::{
        AlertConfig, HyperliquidWalletConfig, PortfolioRange, PortfolioScope, SortDirection,
        TimelineMetric, TimelineWindow, WalletEntry,
    },
    engine::{
        TableKind, TableQuery, TableSortColumn, TableViewProjection, WalletAccountState,
        WalletEngine,
    },
    format::DisplayPrecision,
    sound::HYPERLIQUID_WALLET_SOUND_CUES,
    view::types::{PrimaryDetailTab, WorkspaceStage},
    widget::HyperliquidWalletWidget,
};

const NOW_MS: i64 = 1_750_000_000_000;

fn addr(seed: u8) -> EvmAddress {
    EvmAddress::from_bytes([seed; 20])
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("ts")
}

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn core_perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
}

fn core_spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT)
}

fn btc_perp() -> ListingKey {
    ListingKey::new(core_perp_route(), "BTC/USDC:USDC")
}

fn eth_perp() -> ListingKey {
    ListingKey::new(core_perp_route(), "ETH/USDC:USDC")
}

fn hype_spot() -> ListingKey {
    ListingKey::new(core_spot_route(), "HYPE/USDC")
}

fn build_20_perp_20_spot_catalog() -> (
    Vec<ScopeDescriptor>,
    Vec<ListingInfo>,
    Vec<ListingKey>,
    Vec<ListingKey>,
) {
    let caps = CapabilitySet::EMPTY.with(CapabilityId::Wallet);
    let scopes = vec![
        ScopeDescriptor {
            route: core_spot_route(),
            capabilities: caps,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: core_perp_route(),
            capabilities: caps,
            has_catalog: true,
        },
    ];
    let mut listings = Vec::with_capacity(42);
    let mut perp_keys = Vec::with_capacity(20);
    let mut spot_keys = Vec::with_capacity(20);

    for i in 0..20usize {
        let sym = match i {
            0 => SmolStr::new_static("BTC"),
            1 => SmolStr::new_static("ETH"),
            _ => format_smolstr!("ASSET{i:02}"),
        };
        let p_key = ListingKey::new(core_perp_route(), format_smolstr!("{sym}/USDC:USDC"));
        perp_keys.push(p_key.clone());
        listings.push(ListingInfo {
            key: p_key,
            instrument: Instrument::Perpetual {
                base: sym.clone(),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: sym,
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 3),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });

        let spot_sym = if i == 0 {
            SmolStr::new_static("HYPE")
        } else {
            format_smolstr!("SPOT{i:02}")
        };
        let s_key = ListingKey::new(core_spot_route(), format_smolstr!("{spot_sym}/USDC"));
        spot_keys.push(s_key.clone());
        listings.push(ListingInfo {
            key: s_key,
            instrument: Instrument::Spot {
                base: spot_sym,
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: format_smolstr!("@{}", 100 + i),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        });
    }

    (scopes, listings, perp_keys, spot_keys)
}

fn make_portfolio(base_eq: f64, points: usize) -> HyperliquidPortfolio {
    let make_series = |period: HyperliquidPortfolioPeriod| {
        let mut eq_hist = Vec::with_capacity(points);
        let mut pnl_hist = Vec::with_capacity(points);
        let start_ms = NOW_MS - (points as i64) * 3_600_000;
        for i in 0..points {
            let t = ts(start_ms + (i as i64) * 3_600_000);
            let wave = ((i as f64) * 0.15).sin() * 6_500.0 + (i as f64) * 45.0;
            eq_hist.push(HyperliquidPortfolioPoint {
                timestamp: t,
                value: dec((base_eq + wave).max(5_000.0)),
            });
            pnl_hist.push(HyperliquidPortfolioPoint {
                timestamp: t,
                value: dec(wave),
            });
        }
        HyperliquidPortfolioSeries {
            period,
            account_value_history: eq_hist,
            pnl_history: pnl_hist,
            volume: dec(base_eq * 3.2),
        }
    };
    HyperliquidPortfolio {
        periods: vec![
            make_series(HyperliquidPortfolioPeriod::Day),
            make_series(HyperliquidPortfolioPeriod::Week),
            make_series(HyperliquidPortfolioPeriod::Month),
            make_series(HyperliquidPortfolioPeriod::AllTime),
            make_series(HyperliquidPortfolioPeriod::PerpDay),
            make_series(HyperliquidPortfolioPeriod::PerpWeek),
            make_series(HyperliquidPortfolioPeriod::PerpMonth),
            make_series(HyperliquidPortfolioPeriod::PerpAllTime),
        ],
    }
}

fn make_fills(address: EvmAddress, count: usize, tid_base: u64) -> Vec<HyperliquidUserFill> {
    let coins = [
        btc_perp(),
        eth_perp(),
        ListingKey::new(core_perp_route(), "ASSET02/USDC:USDC"),
        ListingKey::new(core_perp_route(), "ASSET03/USDC:USDC"),
        hype_spot(),
    ];
    (0..count)
        .map(|i| {
            let rev = count - 1 - i;
            let t = ts(NOW_MS - (rev as i64) * 180_000 - 30_000);
            let listing = coins[i % coins.len()].clone();
            let side = if i % 2 == 0 {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            };
            let closed_pnl = match i % 4 {
                0 => 0.0,
                1 => 420.0 + (i % 15) as f64 * 18.0,
                2 => -210.0 - (i % 9) as f64 * 12.0,
                _ => 180.0,
            };
            HyperliquidUserFill {
                address,
                listing,
                tid: tid_base + i as u64 + 1,
                oid: tid_base + i as u64 + 10,
                hash: format_smolstr!("0x{:064x}", tid_base + i as u64 + 1),
                timestamp: t,
                side,
                quantity: dec(1.0 + (i % 5) as f64 * 0.25),
                price: dec(1_000.0 + (i % 40) as f64 * 25.0),
                start_position: dec(if i % 7 == 0 { -1.0 } else { 1.0 }),
                closed_pnl: dec(closed_pnl),
                fee: dec(2.2),
                fee_token: SmolStr::new_static("USDC"),
                crossed: i % 2 == 0,
                liquidation: i % 47 == 0,
                direction: Some(if i % 2 == 0 {
                    HyperliquidFillDirection::OpenLong
                } else {
                    HyperliquidFillDirection::CloseLong
                }),
            }
        })
        .collect()
}

fn make_fundings(address: EvmAddress, count: usize) -> Vec<HyperliquidFundingEvent> {
    (0..count)
        .map(|i| HyperliquidFundingEvent {
            address,
            listing: if i % 2 == 0 { btc_perp() } else { eth_perp() },
            timestamp: ts(NOW_MS - (i as i64) * 3_600_000),
            hash: format_smolstr!("0x{:064x}", 800_000 + i),
            usdc: dec(if i % 3 == 0 { -15.0 } else { 28.5 }),
            position_size: dec(1.5),
            funding_rate: dec(0.0001),
        })
        .collect()
}

fn setup_perf_hub(
    perp_keys: &[ListingKey],
    spot_keys: &[ListingKey],
) -> (Arc<InMemoryMarketHub>, Vec<WalletEntry>) {
    let hub = Arc::new(InMemoryMarketHub::new());
    let (scopes, listings, _, _) = build_20_perp_20_spot_catalog();
    hub.set_catalog(scopes, listings);
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);

    let spot_pairs: Vec<HyperliquidSpotPair> = spot_keys
        .iter()
        .enumerate()
        .map(|(i, _)| HyperliquidSpotPair {
            base: if i == 0 {
                SmolStr::new_static("HYPE")
            } else {
                format_smolstr!("SPOT{i:02}")
            },
            quote: SmolStr::new_static("USDC"),
        })
        .collect();
    hub.state.write().hl_spot_pairs = spot_pairs;

    let mut entries = Vec::with_capacity(10);
    for w_idx in 0..10usize {
        let a = addr((w_idx + 1) as u8);
        let fill_count = if w_idx == 0 { 2_000 } else { 24 };
        let fills = make_fills(a, fill_count, (w_idx as u64 + 1) * 100_000);
        let fundings = make_fundings(a, if w_idx == 0 { 200 } else { 12 });

        let positions: Vec<HyperliquidPerpetualPosition> = perp_keys
            .iter()
            .enumerate()
            .map(|(p_idx, key)| HyperliquidPerpetualPosition {
                listing: key.clone(),
                dex: None,
                size: dec(1.0 + p_idx as f64 * 0.2),
                side: if p_idx % 2 == 0 {
                    PositionSide::Long
                } else {
                    PositionSide::Short
                },
                entry_price: Some(dec(1_000.0 + p_idx as f64 * 50.0)),
                mark_price: Some(dec(1_020.0 + p_idx as f64 * 50.0)),
                liquidation_price: Some(dec(700.0 + p_idx as f64 * 40.0)),
                position_value: Some(dec(5_000.0 + p_idx as f64 * 300.0)),
                unrealized_pnl: dec(120.0 * if p_idx % 3 == 0 { -1.0 } else { 1.0 }),
                margin: Some(dec(1_000.0)),
                funding_since_open: dec(12.0),
                leverage: Some(HyperliquidLeverage {
                    mode: HyperliquidMarginMode::Cross,
                    value: 10,
                }),
                return_on_equity: Some(dec(0.12)),
                max_leverage: Some(50),
            })
            .collect();

        let balances: Vec<HyperliquidSpotBalance> = spot_keys
            .iter()
            .enumerate()
            .map(|(s_idx, _)| HyperliquidSpotBalance {
                asset: if s_idx == 0 {
                    SmolStr::new_static("HYPE")
                } else {
                    format_smolstr!("SPOT{s_idx:02}")
                },
                total: dec(100.0 + s_idx as f64 * 10.0),
                hold: dec(5.0),
                entry_ntl: Some(dec(2_000.0 + s_idx as f64 * 50.0)),
            })
            .collect();

        let perp_state = HyperliquidPerpetualState {
            margin_summary: HyperliquidMarginSummary {
                account_value: dec(150_000.0 + w_idx as f64 * 15_000.0),
                total_ntl_pos: dec(110_000.0),
                total_raw_usd: dec(140_000.0),
                total_margin_used: dec(20_000.0),
            },
            cross_margin_summary: HyperliquidMarginSummary::default(),
            cross_maintenance_margin_used: dec(6_000.0),
            withdrawable: dec(95_000.0),
            positions,
            dex_states: vec![HyperliquidDexClearinghouseState::default()],
        };

        let mut st = hub.state.write();
        st.hl_perp_states.insert(a, Ok(perp_state));
        st.hl_spot_states
            .insert(a, Ok(HyperliquidSpotState { balances }));
        st.hl_vault_equities.insert(
            a,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr(99),
                equity: dec(25_000.0),
                locked_until: None,
            }]),
        );
        st.hl_portfolios.insert(
            a,
            Ok(make_portfolio(180_000.0 + w_idx as f64 * 10_000.0, 500)),
        );
        st.hl_user_fills.insert(a, Ok(fills));
        st.hl_user_ledger.insert(
            a,
            Ok(vec![HyperliquidLedgerEvent {
                address: a,
                hash: format_smolstr!("0x{:064x}", 900_000 + w_idx),
                kind: SmolStr::new_static("deposit"),
                asset: Some(SmolStr::new_static("USDC")),
                amount: Some(dec(50_000.0)),
                value: Some(dec(50_000.0)),
                transfer_direction: Some(HyperliquidTransferDirection::Incoming),
                timestamp: ts(NOW_MS - 7_200_000),
            }]),
        );
        st.hl_open_orders.insert(
            a,
            Ok(vec![HyperliquidOpenOrder {
                listing: btc_perp(),
                dex: None,
                order_id: 1001,
                side: TradeSide::Buy,
                quantity: dec(0.5),
                orig_quantity: Some(dec(0.5)),
                price: dec(61_000.0),
                kind: HyperliquidOrderKind::Limit,
                reduce_only: false,
                is_trigger: false,
                is_position_tpsl: false,
                timestamp: ts(NOW_MS - 60_000),
            }]),
        );
        st.hl_historical_orders
            .insert(a, Ok(Vec::<HyperliquidHistoricalOrder>::new()));
        st.hl_fundings.insert(a, Ok(fundings));
        st.hl_twap_fills
            .insert(a, Ok(Vec::<HyperliquidTwapSliceFill>::new()));

        entries.push(WalletEntry {
            address: a,
            alias: format_smolstr!("Whale {}", w_idx + 1),
            note: SmolStr::new_static(""),
            tags: vec![SmolStr::new_static("whale")],
            color_index: (w_idx % 9) as u8,
            alerts_enabled: true,
        });
    }

    (hub, entries)
}

fn make_perf_harness(
    hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualWalletClock>,
    config: HyperliquidWalletConfig,
    size: (f32, f32),
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register hyperliquid_wallet");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(HyperliquidWalletWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfHyperliquidWallet"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let initial_cues = HYPERLIQUID_WALLET_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid audio preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    let audio = Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub"),
    );

    let hub_clone = Arc::clone(&hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_clone.as_ref());
            host.catalog.bump();
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_clone) as Arc<dyn CatalogReader>);
            services.insert::<dyn HyperliquidWalletSource>(
                Arc::clone(&hub_clone) as Arc<dyn HyperliquidWalletSource>
            );
            services.insert::<dyn WalletClock>(Arc::clone(&clock) as Arc<dyn WalletClock>);
            services.insert(audio);
        },
    )
}

fn widget_ref(h: &WidgetHarness) -> &HyperliquidWalletWidget {
    h.manager
        .stage()
        .pane_widget_ref::<HyperliquidWalletWidget>(&h.primary_pane)
        .expect("hyperliquid_wallet")
}

fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(p) = window.parent(node) else {
            return false;
        };
        node = p;
    }
}

fn find_chart_box_by_title(h: &WidgetHarness, title_needle: &str) -> NodeId {
    let nodes: Vec<DomDumpNode> = h.dom_nodes();
    let title = nodes
        .iter()
        .find(|n| n.visible && n.text.as_deref().is_some_and(|t| t.contains(title_needle)))
        .expect("title");
    let mut cur = title.id;
    for _ in 0..4 {
        if let Some(p) = h.window().parent(cur) {
            if let Some(chart_node) = nodes
                .iter()
                .find(|n| n.visible && n.kind == "Chart" && is_descendant(h.window(), n.id, p))
            {
                return h.window().parent(chart_node.id).expect("chart box");
            }
            cur = p;
        }
    }
    panic!("chart box for {title_needle}");
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let (scopes, listings, perp_keys, spot_keys) = build_20_perp_20_spot_catalog();
    let (hub, entries) = setup_perf_hub(&perp_keys, &spot_keys);
    let clock = Arc::new(ManualWalletClock::new(NOW_MS));
    let config = HyperliquidWalletConfig {
        wallets: entries.clone(),
        alerts: AlertConfig {
            enabled: true,
            min_notional_usd: 1_000,
            ..AlertConfig::default()
        },
        ..HyperliquidWalletConfig::default()
    };

    let mut harness = make_perf_harness(
        Arc::clone(&hub),
        Arc::clone(&clock),
        config.clone(),
        (1280.0, 800.0),
    );
    let target_addrs: Vec<_> = entries.iter().map(|e| e.address).collect();
    harness.pump_until(Duration::from_secs(4), |h| {
        let w = widget_ref(h);
        target_addrs.iter().all(|a| {
            w.engine()
                .wallets
                .get(a)
                .is_some_and(|st| st.initial_loaded)
        })
    });
    harness.pump_until_idle(60);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let snap = CatalogSnapshot::new(1, scopes, listings);
        let precision =
            DisplayPrecision::from_snapshot(&snap, &[core_spot_route(), core_perp_route()])
                .expect("precision");
        let spot_pairs = hub.state.read().hl_spot_pairs.clone();

        let mut engine = WalletEngine::new();
        engine.set_precision(precision);
        engine.apply_spot_pairs(&spot_pairs);
        engine.sync_config(&config);
        {
            let st = hub.state.read();
            for entry in &entries {
                let ws = engine.wallets.get_mut(&entry.address).expect("wallet");
                ws.set_clearinghouse(st.hl_perp_states[&entry.address].as_ref().unwrap().clone());
                ws.set_spot(st.hl_spot_states[&entry.address].as_ref().unwrap().clone());
                ws.set_vaults(
                    st.hl_vault_equities[&entry.address]
                        .as_ref()
                        .unwrap()
                        .clone(),
                );
                ws.set_portfolio(st.hl_portfolios[&entry.address].as_ref().unwrap().clone());
            }
        }

        let make_ctx_batch = |offset: f64| -> Arc<[HyperliquidAssetContext]> {
            let mut list = Vec::with_capacity(40);
            for (i, k) in perp_keys.iter().enumerate() {
                list.push(HyperliquidAssetContext {
                    listing: k.clone(),
                    mark_price: Some(dec(1_025.0 + i as f64 * 50.0 + offset)),
                    mid_price: None,
                });
            }
            for (i, k) in spot_keys.iter().enumerate() {
                list.push(HyperliquidAssetContext {
                    listing: k.clone(),
                    mark_price: Some(dec(24.0 + i as f64 * 2.0 + offset * 0.1)),
                    mid_price: None,
                });
            }
            Arc::from(list)
        };
        let ctx_a = make_ctx_batch(1.0);
        let ctx_b = make_ctx_batch(2.5);
        let mut tick_flip = false;
        suite.measure_batched_us(
            "hl_fast_price_tick_10_wallets_engine_us",
            3,
            21,
            150.0,
            || {
                tick_flip = !tick_flip;
                let src = if tick_flip { &ctx_a } else { &ctx_b };
                let _ = engine.apply_fast_contexts(black_box(src));
                let sum = engine.aggregate_summary(&config);
                black_box(sum.total_equity);
            },
        );

        let port_500 = make_portfolio(180_000.0, 500);
        let fills_2k = make_fills(entries[0].address, 2_000, 50_000);
        let fundings_200 = make_fundings(entries[0].address, 200);
        suite.measure_batched_us("hl_portfolio_analytics_2k_fills_us", 3, 15, 450.0, || {
            let pa = compute_portfolio_analytics(
                black_box(&port_500),
                PortfolioRange::Week,
                PortfolioScope::Total,
            );
            let alpha =
                compute_trader_alpha(black_box(&fills_2k), black_box(&fundings_200), None, None);
            let coins = compute_coin_pnl_attribution(
                black_box(&fills_2k),
                black_box(&fundings_200),
                None,
                None,
            );
            let tl =
                build_execution_timeline(black_box(&fills_2k), TimelineWindow::H24, NOW_MS, 24);
            black_box((pa.period_pnl, alpha.net_pnl, coins.len(), tl.buckets.len()));
        });

        let pa =
            compute_portfolio_analytics(&port_500, PortfolioRange::Week, PortfolioScope::Total);
        let alpha = compute_trader_alpha(&fills_2k, &fundings_200, None, None);
        let coins = compute_coin_pnl_attribution(&fills_2k, &fundings_200, None, None);
        let tl = build_execution_timeline(&fills_2k, TimelineWindow::H24, NOW_MS, 24);
        let w0 = engine.wallets.get(&entries[0].address).expect("w0");
        let exp = compute_exposure_breakdown(&w0.perp, &w0.spot, &w0.vaults, &engine.price_book);

        let theme = Theme::dark();
        let mut reactive = ReactiveRuntime::new();
        let lang = LanguageState::new(
            &mut reactive,
            Translate::new(i18n_locales::catalog::embedded(), Locale::En),
        );
        let mut scratch = SceneScratch::default();

        suite.measure_batched_us("hl_analytics_6_charts_build_us", 3, 15, 500.0, || {
            let s1 = build_equity_pnl_base(
                black_box(&pa),
                EquityChartMode::Equity,
                840.0,
                160.0,
                UtcOffset::UTC,
                false,
                &theme,
                &lang,
                &mut scratch,
            );
            let s2 = build_drawdown_base(
                black_box(&pa),
                840.0,
                90.0,
                UtcOffset::UTC,
                &theme,
                &lang,
                &mut scratch,
            );
            let tm = build_exposure_treemap_items(
                black_box(&w0.perp),
                black_box(&w0.spot),
                black_box(&exp),
                false,
            );
            let s4 = build_daily_pnl_base(
                black_box(&alpha.daily_bars),
                400.0,
                120.0,
                UtcOffset::UTC,
                false,
                &theme,
                &lang,
                &mut scratch,
            );
            let s5 = build_coin_pnl_base(black_box(&coins), 400.0, 140.0, &theme, &mut scratch);
            let s6 = build_timeline_base(
                black_box(&tl),
                TimelineMetric::Notional,
                420.0,
                140.0,
                UtcOffset::UTC,
                false,
                &theme,
                &mut scratch,
            );
            black_box((
                s1.point_count,
                s2.point_count,
                tm.len(),
                s4.point_count,
                s5.slots.len(),
                s6.buckets.len(),
            ));
        });

        let mut proj_wallet = WalletAccountState::new(entries[0].address);
        proj_wallet.ingest_fills(fills_2k);
        let mut projection = TableViewProjection::default();
        let q_a = TableQuery {
            kind: TableKind::Fills,
            sort_col: TableSortColumn::Value,
            sort_dir: SortDirection::Desc,
            search_coin: SmolStr::new_static(""),
            dex_filter: None,
            hide_spot_dust: false,
            time_bucket_filter: None,
        };
        let q_b = TableQuery {
            kind: TableKind::Fills,
            sort_col: TableSortColumn::Pnl,
            sort_dir: SortDirection::Asc,
            search_coin: SmolStr::new_static("BTC"),
            dex_filter: None,
            hide_spot_dust: false,
            time_bucket_filter: None,
        };
        let mut q_flip = false;
        suite.measure_batched_us("hl_table_2k_sort_filter_us", 3, 21, 250.0, || {
            q_flip = !q_flip;
            let q = if q_flip { &q_a } else { &q_b };
            let rows =
                projection.project_wallet(&mut proj_wallet, &engine.price_book, black_box(q));
            black_box(rows.len());
        });
    }

    let ctx_fast_a: Arc<[HyperliquidAssetContext]> = Arc::from(
        perp_keys
            .iter()
            .enumerate()
            .map(|(i, k)| HyperliquidAssetContext {
                listing: k.clone(),
                mark_price: Some(dec(1_030.0 + i as f64 * 50.0)),
                mid_price: None,
            })
            .collect::<Vec<_>>(),
    );
    let ctx_fast_b: Arc<[HyperliquidAssetContext]> = Arc::from(
        perp_keys
            .iter()
            .enumerate()
            .map(|(i, k)| HyperliquidAssetContext {
                listing: k.clone(),
                mark_price: Some(dec(1_045.0 + i as f64 * 50.0)),
                mid_price: None,
            })
            .collect::<Vec<_>>(),
    );
    let mut fast_flip = false;
    suite.measure_probe_us("hl_fast_price_tick_10_wallets_frame_us", 650.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            fast_flip = !fast_flip;
            let payload = HyperliquidWalletUpdate::FastAssetContexts {
                contexts: if fast_flip {
                    Arc::clone(&ctx_fast_a)
                } else {
                    Arc::clone(&ctx_fast_b)
                },
            };
            {
                let st = hub.state.read();
                for prod in &st.hl_fast_ctx_producers {
                    let _ = prod.try_push(payload.clone());
                }
            }
            std::thread::sleep(Duration::from_millis(2));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(120);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    harness.pump_until_idle(120);

    let priv_btn = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Button,
        "Hide balances (Privacy mode)",
    )
    .expect("privacy button");
    let priv_x = priv_btn.x + priv_btn.width * 0.5;
    let priv_y = priv_btn.y + priv_btn.height * 0.5;
    suite.measure_us("hl_privacy_toggle_frame_us", 2, 13, 450.0, || {
        harness.headless.click(harness.win, priv_x, priv_y);
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    if widget_ref(&harness).config_ref().privacy_mode {
        harness.click(priv_x, priv_y);
        harness.pump_until_idle(20);
    }

    let mut resize_flip = false;
    suite.measure_us("hl_width_tier_resize_frame_us", 2, 11, 2_200.0, || {
        resize_flip = !resize_flip;
        let w = if resize_flip { 420.0 } else { 1280.0 };
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(720.0)),
            ScaleFactor::ONE,
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(120);

    let whale1_node = ui::headless::dump_dom_nodes(harness.window())
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("Whale 1"))
        .expect("Whale 1");
    let whale2_node = ui::headless::dump_dom_nodes(harness.window())
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("Whale 2"))
        .expect("Whale 2");
    let mut switch_flip = false;
    suite.measure_us("hl_wallet_switch_wide_frame_us", 2, 13, 1_200.0, || {
        switch_flip = !switch_flip;
        let target = if switch_flip {
            &whale1_node
        } else {
            &whale2_node
        };
        harness.headless.click(
            harness.win,
            target.x + target.width * 0.5,
            target.y + target.height * 0.5,
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });

    harness.click_text("Whale 1");
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h).stage() == WorkspaceStage::Detail(entries[0].address)
            && !widget_ref(h)
                .engine()
                .wallets
                .get(&entries[0].address)
                .expect("w1")
                .fundings
                .is_empty()
    });
    harness.pump_until_idle(120);

    let eq_rect = harness.rect_of(find_chart_box_by_title(&harness, "Equity & cumulative PnL"));
    harness.hover(
        eq_rect.origin.x.value() + eq_rect.size.width.value() * 0.3,
        eq_rect.origin.y.value() + eq_rect.size.height.value() * 0.5,
    );
    harness.pump_until_idle(20);
    let mut eq_step = 0usize;
    suite.measure_us("hl_equity_crosshair_scrub_frame_us", 3, 21, 450.0, || {
        eq_step += 1;
        let frac = 0.1 + ((eq_step % 20) as f32 + 0.5) / 20.0 * 0.8;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(eq_rect.origin.x.value() + eq_rect.size.width.value() * frac),
                    px(eq_rect.origin.y.value() + eq_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(20);

    harness.wheel_px(700.0, 400.0, 0.0, -500.0, Modifiers::empty());
    harness.pump_until_idle(60);
    let tl_rect = harness
        .window()
        .node_screen_rect(find_chart_box_by_title(&harness, "Execution timeline"));
    let tl_y = tl_rect.origin.y.value() + tl_rect.size.height.value() * 0.5;
    let bucket_x = (0..12)
        .map(|s| tl_rect.origin.x.value() + tl_rect.size.width.value() * (0.95 - s as f32 * 0.06))
        .find(|&px_x| {
            widget_ref(&harness)
                .detail()
                .analytics()
                .hit_test_timeline_bucket(harness.window(), LogicalPoint::new(px(px_x), px(tl_y)))
                .is_some()
        })
        .expect("visible timeline bucket");
    harness.hover(bucket_x, tl_y);
    harness.pump_until_idle(20);
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Notional")),
        "timeline hover card should be open and populated on visible bucket"
    );
    let mut tl_step = 0usize;
    suite.measure_us("hl_timeline_hover_sweep_frame_us", 3, 21, 450.0, || {
        tl_step += 1;
        let frac = 0.1 + ((tl_step % 20) as f32 + 0.5) / 20.0 * 0.8;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(tl_rect.origin.x.value() + tl_rect.size.width.value() * frac),
                    px(tl_rect.origin.y.value() + tl_rect.size.height.value() * 0.5),
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(20);

    harness.click_a11y(accesskit::Role::Tab, "Fills");
    harness.pump_until_idle(120);
    assert_eq!(widget_ref(&harness).detail_tab(), PrimaryDetailTab::Fills);
    let vp_rect = harness.rect_of(widget_ref(&harness).detail().table().viewport_node());
    let sx = vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5;
    let sy = vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5;
    let mut scroll_down = true;
    suite.measure_us("hl_table_2k_scroll_frame_us", 3, 21, 500.0, || {
        let before_y = widget_ref(&harness).detail().table().scroll_y();
        if before_y <= 320.0 {
            scroll_down = true;
        } else if before_y >= 2_800.0 {
            scroll_down = false;
        }
        let dy = if scroll_down { -280.0 } else { 280.0 };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(sx), px(sy)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        let after_y = widget_ref(&harness).detail().table().scroll_y();
        assert!(out.did_paint, "hl_table_2k_scroll_frame_us did not paint");
        assert!(
            (after_y - before_y).abs() > 1.0,
            "hl_table_2k_scroll_frame_us did not scroll: before={before_y} after={after_y} dy={dy}"
        );
        black_box(out.did_layout);
    });
    harness.pump_until_idle(120);

    harness.click_text("All wallets");
    harness.pump_until_idle(30);
    harness.click_text("Live activity");
    harness.pump_until_idle(30);
    let mut batch_seq = 0u64;
    suite.measure_probe_us("hl_live_feed_ingest_50_fills_frame_us", 900.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            batch_seq += 1;
            let fills = make_fills(entries[0].address, 50, 900_000 + batch_seq * 100);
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
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(20);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    suite.finish();
}
