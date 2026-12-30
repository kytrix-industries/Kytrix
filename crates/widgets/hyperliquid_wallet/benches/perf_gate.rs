use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use market_model::{
    error::VenueLoadState,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidBorrowLendAmount, HyperliquidBorrowLendHealth,
        HyperliquidBorrowLendTokenState, HyperliquidBorrowLendUserState, HyperliquidFillDirection,
        HyperliquidFundingEvent, HyperliquidLedgerEvent, HyperliquidLeverage,
        HyperliquidMarginMode, HyperliquidMarginSummary, HyperliquidPage,
        HyperliquidPerpetualPosition, HyperliquidPerpetualState, HyperliquidPortfolio,
        HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint, HyperliquidPortfolioSeries,
        HyperliquidSpotBalance, HyperliquidSpotState, HyperliquidSubAccount,
        HyperliquidTransferDirection, HyperliquidUserAbstraction, HyperliquidUserFill,
        HyperliquidUserRole, HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    market::{PerpMarketSnapshot, PositionSide, TradeSide},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    venue::{
        CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::{InputKind, Modifiers, ScrollDelta, ScrollPhase},
    headless::{HeadlessBackend, dump_dom_nodes, effective_opacity, node_effective_screen_rect},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    theme::Theme,
    tree::NodeId,
};
use widget::{
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_hyperliquid_wallet::{
    address_book::{BundleDraft, HyperliquidAddressBookStore, WalletDraft, WalletStreamMode},
    analytics::{compute_exposure_risk, compute_portfolio_analytics},
    clock::{ManualWalletClock, WalletClock},
    config::{
        ActivitySubTab, AnalyticsRange, AnalyticsScopeMode, HistoryWindow, HyperliquidWalletConfig,
        SortDirection,
    },
    coordinator::{CoordinatorConfig, CoordinatorSources, HyperliquidWalletCoordinator},
    engine::{ProjectionScratch, SortKey, WalletEngine, ascii_contains_ignore_case},
    model::{DetailTarget, WalletAccountState, WalletHistoryState},
    scene::{
        SceneScratch, build_coin_net_pnl_chart, build_daily_net_pnl_chart, build_drawdown_chart,
        build_equity_pnl_chart, build_exposure_chart_data,
    },
    widget::{HyperliquidWalletWidget, WIDGET_ID},
};

const BASE_NOW_MS: i64 = 1_750_000_000_000;
const COINS_20: [&str; 20] = [
    "BTC", "ETH", "SOL", "HYPE", "ARB", "DOGE", "AVAX", "SUI", "LINK", "OP", "AAVE", "TIA", "WIF",
    "PEPE", "NEAR", "APT", "INJ", "SEI", "PENDLE", "ENA",
];

fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("unix millis")
}

fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[0] = 0xa1;
    b[18] = n.wrapping_mul(11);
    b[19] = n;
    EvmAddress::from_bytes(b)
}

fn sub_addr(master_idx: u8, sub_idx: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[0] = 0x5b;
    b[17] = master_idx;
    b[18] = 0xee;
    b[19] = sub_idx;
    EvmAddress::from_bytes(b)
}

fn tx_hash(n: u64) -> EvmTxHash {
    let mut b = [0u8; 32];
    b[0] = 0xbe;
    b[24..32].copy_from_slice(&n.to_be_bytes());
    EvmTxHash::from_bytes(b)
}

fn core_perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
}

fn core_spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT)
}

fn perp_listing(coin: &str) -> ListingKey {
    ListingKey::new(core_perp_route(), format_smolstr!("{coin}/USDC:USDC"))
}

fn spot_listing(asset: &str) -> ListingKey {
    ListingKey::new(core_spot_route(), format_smolstr!("{asset}/USDC"))
}

fn sample_probe_median<S>(
    warmup: usize,
    iters: usize,
    state: &mut S,
    mut setup: impl FnMut(&mut S),
    mut timed: impl FnMut(&mut S),
) -> f64 {
    let (w, n) = if cfg!(debug_assertions) {
        (warmup.min(1), 3)
    } else {
        (warmup, iters.max(1))
    };
    for _ in 0..w {
        setup(state);
        timed(state);
    }
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        setup(state);
        let t0 = Instant::now();
        timed(state);
        samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn build_50_wallet_book() -> Arc<HyperliquidAddressBookStore> {
    let store = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
    for i in 1..=50u8 {
        let mut d = WalletDraft::new(addr(i));
        d.alias = format_smolstr!("Desk {i:02}");
        d.tags = vec![SmolStr::new_static(if i % 2 == 0 {
            "whale"
        } else {
            "fund"
        })];
        d.pinned = i <= 2 || i == 9;
        d.stream_mode = Some(if i <= 8 {
            WalletStreamMode::RealtimeWs
        } else {
            WalletStreamMode::RestPoll
        });
        d.color_slot = Some(i % 9);
        d.created_at_ms = BASE_NOW_MS - (i as i64) * 60_000;
        store.add_wallet(d).expect("seed 50-wallet book");
    }
    for b in 0..5u8 {
        let start = b * 10 + 1;
        let members: Vec<EvmAddress> = (start..(start + 10)).map(addr).collect();
        let created = store
            .create_bundle(BundleDraft {
                name: format_smolstr!("Bundle {b}"),
                color_slot: b,
                members,
                include_sub_accounts: true,
            })
            .expect("seed bundle");
        if b == 0 {
            store
                .set_bundle_pinned(&created.id, true)
                .expect("pin bundle");
        }
    }
    store
}

fn make_portfolio_500(base_eq: f64) -> HyperliquidPortfolio {
    let n = 500usize;
    let span = 30 * 86_400_000i64;
    let step = span / (n as i64);
    let mut av = Vec::with_capacity(n);
    let mut pnl = Vec::with_capacity(n);
    for i in 0..n {
        let t = ts(BASE_NOW_MS - ((n - 1 - i) as i64) * step);
        let frac = i as f64 / (n - 1) as f64;
        let wave = (frac * std::f64::consts::TAU * 3.0).sin() * base_eq * 0.06;
        let dip = if i > 160 && i < 300 {
            -base_eq * 0.09
        } else {
            0.0
        };
        let eq = (base_eq * (1.0 + frac * 0.12) + wave + dip).max(5_000.0);
        av.push(HyperliquidPortfolioPoint {
            timestamp: t,
            value: dec(eq),
        });
        pnl.push(HyperliquidPortfolioPoint {
            timestamp: t,
            value: dec(eq - base_eq),
        });
    }
    HyperliquidPortfolio {
        periods: vec![
            HyperliquidPortfolioSeries {
                period: HyperliquidPortfolioPeriod::Month,
                account_value_history: av.clone(),
                pnl_history: pnl.clone(),
                volume: dec(base_eq * 6.0),
            },
            HyperliquidPortfolioSeries {
                period: HyperliquidPortfolioPeriod::PerpMonth,
                account_value_history: av,
                pnl_history: pnl,
                volume: dec(base_eq * 5.0),
            },
        ],
    }
}

fn make_2k_fills_with_offset(
    address: EvmAddress,
    tid_base: u64,
    time_shift_ms: i64,
) -> Vec<HyperliquidUserFill> {
    let mut fills = Vec::with_capacity(2_000);
    for i in 0..2_000usize {
        let coin = COINS_20[i % COINS_20.len()];
        let px_val = match coin {
            "BTC" => 95_000.0,
            "ETH" => 3_200.0,
            "SOL" => 185.0,
            "HYPE" => 24.5,
            _ => 15.0 + (i % 10) as f64,
        };
        let day = (i % 30) as i64;
        let closed = if i % 3 == 0 {
            -180.0 - (i % 9) as f64 * 25.0
        } else {
            420.0 + (i % 11) as f64 * 35.0
        };
        fills.push(HyperliquidUserFill {
            address,
            listing: perp_listing(coin),
            tid: tid_base + i as u64,
            oid: tid_base + 100_000 + i as u64,
            hash: Some(tx_hash(tid_base + i as u64)),
            timestamp: ts(BASE_NOW_MS
                - time_shift_ms
                - day * 86_400_000
                - ((i % 24) as i64) * 600_000),
            side: if i % 2 == 0 {
                TradeSide::Sell
            } else {
                TradeSide::Buy
            },
            quantity: dec(0.4 + (i % 5) as f64 * 0.2),
            price: dec(px_val),
            start_position: dec(if i % 2 == 0 { 1.5 } else { -1.5 }),
            closed_pnl: dec(closed),
            fee: dec(4.5),
            fee_token: SmolStr::new_static("USDC"),
            builder_fee: None,
            twap_id: None,
            crossed: true,
            liquidation: None,
            direction: Some(if i % 2 == 0 {
                HyperliquidFillDirection::CloseLong
            } else {
                HyperliquidFillDirection::CloseShort
            }),
        });
    }
    fills
}

fn make_2k_fills(address: EvmAddress) -> Vec<HyperliquidUserFill> {
    make_2k_fills_with_offset(address, 100_000, 0)
}

fn make_funding_events(address: EvmAddress) -> Vec<HyperliquidFundingEvent> {
    (0..120usize)
        .map(|i| HyperliquidFundingEvent {
            address,
            listing: perp_listing(COINS_20[i % 10]),
            timestamp: ts(BASE_NOW_MS - (i as i64) * 3_600_000),
            hash: Some(tx_hash(300_000 + i as u64)),
            usdc: dec(if i % 2 == 0 { -22.5 } else { 18.0 }),
            position_size: dec(1.2),
            funding_rate: dec(0.0001),
        })
        .collect()
}

fn make_ledger_events(address: EvmAddress) -> Vec<HyperliquidLedgerEvent> {
    vec![
        HyperliquidLedgerEvent {
            address,
            hash: Some(tx_hash(400_001)),
            kind: SmolStr::new_static("deposit"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec(100_000.0)),
            value: Some(dec(100_000.0)),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            timestamp: ts(BASE_NOW_MS - 12 * 86_400_000),
            detail: None,
        },
        HyperliquidLedgerEvent {
            address,
            hash: Some(tx_hash(400_002)),
            kind: SmolStr::new_static("withdraw"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec(25_000.0)),
            value: Some(dec(25_000.0)),
            transfer_direction: Some(HyperliquidTransferDirection::Outgoing),
            timestamp: ts(BASE_NOW_MS - 4 * 86_400_000),
            detail: None,
        },
    ]
}

fn build_50_wallet_hub() -> Arc<InMemoryMarketHub> {
    let hub = Arc::new(InMemoryMarketHub::new());
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    hub.set_catalog(
        vec![
            ScopeDescriptor {
                route: core_perp_route(),
                capabilities: CapabilitySet::ALL,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: core_spot_route(),
                capabilities: CapabilitySet::ALL,
                has_catalog: true,
            },
        ],
        Vec::new(),
    );

    let mut st = hub.state.write();
    let snaps: Vec<PerpMarketSnapshot> = COINS_20
        .iter()
        .enumerate()
        .map(|(ci, &coin)| {
            let px_val = match ci {
                0 => 95_000.0,
                1 => 3_200.0,
                2 => 185.0,
                3 => 24.5,
                _ => 12.0 + (ci as f64) * 3.0,
            };
            PerpMarketSnapshot {
                listing: perp_listing(coin),
                timestamp: ts(BASE_NOW_MS),
                open: dec(px_val),
                high: Some(dec(px_val * 1.02)),
                low: Some(dec(px_val * 0.98)),
                last: dec(px_val),
                volume: dec(10_000_000.0),
                quote_volume: Some(dec(10_000_000.0 * px_val)),
                mark_price: Some(dec(px_val)),
                index_price: Some(dec(px_val)),
                funding_rate: Some(dec(0.0001)),
                funding_interval_hours: Some(1),
                next_funding_time: Some(ts(BASE_NOW_MS + 1_800_000)),
                open_interest: Some(dec(50_000.0)),
                open_interest_notional: Some(dec(50_000.0 * px_val)),
            }
        })
        .collect();
    st.all_perp_snapshots.insert(core_perp_route(), Ok(snaps));

    for i in 1..=50u8 {
        let a = addr(i);
        let eq = 50_000.0 + (i as f64) * 4_200.0;
        let perp_count = if i == 1 { 20 } else { 4 };
        let mut positions = Vec::with_capacity(perp_count);
        for p_i in 0..perp_count {
            let coin = COINS_20[(i as usize + p_i) % COINS_20.len()];
            let px_val = match coin {
                "BTC" => 95_000.0,
                "ETH" => 3_200.0,
                "SOL" => 185.0,
                "HYPE" => 24.5,
                _ => 12.0 + ((i as usize + p_i) % 20) as f64 * 3.0,
            };
            let side = if (i as usize + p_i) % 2 == 0 {
                PositionSide::Long
            } else {
                PositionSide::Short
            };
            let size = (eq * 0.15 / px_val).max(0.05);
            let entry = px_val * 0.98;
            let upnl = match side {
                PositionSide::Long => size * (px_val - entry),
                PositionSide::Short => -size * (px_val - entry),
            };
            positions.push(HyperliquidPerpetualPosition {
                listing: perp_listing(coin),
                dex: None,
                size: dec(size),
                side,
                entry_price: Some(dec(entry)),
                mark_price: Some(dec(px_val)),
                liquidation_price: Some(dec(if side == PositionSide::Long {
                    px_val * 0.72
                } else {
                    px_val * 1.28
                })),
                position_value: Some(dec(size * px_val)),
                unrealized_pnl: dec(upnl),
                margin: Some(dec(size * px_val * 0.1)),
                funding_all_time: Some(dec(15.0)),
                funding_since_open: dec(-5.0),
                funding_since_change: None,
                leverage: Some(HyperliquidLeverage {
                    mode: HyperliquidMarginMode::Cross,
                    value: 10,
                    raw_usd: None,
                }),
                return_on_equity: Some(dec(0.12)),
                max_leverage: Some(50),
            });
        }
        st.hl_perp_states.insert(
            a,
            Ok(HyperliquidPerpetualState {
                collateral_token: SmolStr::new_static("USDC"),
                margin_summary: HyperliquidMarginSummary {
                    account_value: dec(eq),
                    total_ntl_pos: dec(eq * 1.5),
                    total_raw_usd: dec(eq),
                    total_margin_used: dec(eq * 0.25),
                },
                withdrawable: dec(eq * 0.75),
                positions,
                ..HyperliquidPerpetualState::default()
            }),
        );
        let mut spots = Vec::with_capacity(if i == 1 { 20 } else { 3 });
        spots.push(HyperliquidSpotBalance {
            asset: SmolStr::new_static("USDC"),
            token_index: Some(0),
            total: dec(15_000.0 + (i as f64) * 200.0),
            hold: Decimal::ZERO,
            entry_ntl: None,
        });
        let spot_n = if i == 1 { 19 } else { 2 };
        for s_i in 0..spot_n {
            let sym = COINS_20[(s_i + 1) % COINS_20.len()];
            spots.push(HyperliquidSpotBalance {
                asset: SmolStr::new_static(sym),
                token_index: Some((s_i + 10) as u32),
                total: dec(12.0 + s_i as f64),
                hold: Decimal::ZERO,
                entry_ntl: Some(dec(100.0 + s_i as f64 * 25.0)),
            });
        }
        st.hl_spot_states.insert(
            a,
            Ok(HyperliquidSpotState {
                balances: spots,
                portfolio_margin_enabled: i == 2,
                portfolio_margin_ratio: if i == 2 { Some(dec(0.30)) } else { None },
                available_after_maintenance: Vec::new(),
            }),
        );
        st.hl_user_abstractions.insert(
            a,
            Ok(if i == 2 {
                HyperliquidUserAbstraction::UnifiedAccount
            } else {
                HyperliquidUserAbstraction::Default
            }),
        );
        if i == 2 {
            st.hl_borrow_lend_states.insert(
                a,
                Ok(HyperliquidBorrowLendUserState {
                    tokens: vec![HyperliquidBorrowLendTokenState {
                        token_index: 0,
                        asset: SmolStr::new_static("USDC"),
                        supply: HyperliquidBorrowLendAmount {
                            basis: dec(50_000.0),
                            value: dec(50_000.0),
                        },
                        borrow: HyperliquidBorrowLendAmount {
                            basis: dec(10_000.0),
                            value: dec(10_000.0),
                        },
                    }],
                    health: HyperliquidBorrowLendHealth::Healthy,
                    health_factor: Some(dec(3.0)),
                }),
            );
        }
        st.hl_vault_equities.insert(
            a,
            Ok(vec![HyperliquidVaultEquity {
                vault_address: addr(99),
                equity: dec(8_000.0),
                locked_until: None,
            }]),
        );
        st.hl_user_roles.insert(a, Ok(HyperliquidUserRole::User));
        if i == 1 {
            st.hl_sub_accounts.insert(
                a,
                Ok(vec![
                    HyperliquidSubAccount {
                        name: SmolStr::new_static("Basis Sub"),
                        sub_account_user: sub_addr(1, 1),
                        master: a,
                        clearinghouse_state: HyperliquidPerpetualState {
                            collateral_token: SmolStr::new_static("USDC"),
                            margin_summary: HyperliquidMarginSummary {
                                account_value: dec(45_000.0),
                                total_ntl_pos: dec(90_000.0),
                                total_raw_usd: dec(45_000.0),
                                total_margin_used: dec(9_000.0),
                            },
                            withdrawable: dec(36_000.0),
                            positions: vec![HyperliquidPerpetualPosition {
                                listing: perp_listing("BTC"),
                                dex: None,
                                size: dec(0.5),
                                side: PositionSide::Long,
                                entry_price: Some(dec(93_000.0)),
                                mark_price: Some(dec(95_000.0)),
                                liquidation_price: Some(dec(70_000.0)),
                                position_value: Some(dec(47_500.0)),
                                unrealized_pnl: dec(1_000.0),
                                margin: Some(dec(4_750.0)),
                                funding_all_time: Some(dec(12.0)),
                                funding_since_open: dec(-3.0),
                                funding_since_change: None,
                                leverage: Some(HyperliquidLeverage {
                                    mode: HyperliquidMarginMode::Cross,
                                    value: 10,
                                    raw_usd: None,
                                }),
                                return_on_equity: Some(dec(0.21)),
                                max_leverage: Some(50),
                            }],
                            ..HyperliquidPerpetualState::default()
                        },
                        spot_state: HyperliquidSpotState::default(),
                    },
                    HyperliquidSubAccount {
                        name: SmolStr::new_static("Hedge Sub"),
                        sub_account_user: sub_addr(1, 2),
                        master: a,
                        clearinghouse_state: HyperliquidPerpetualState {
                            collateral_token: SmolStr::new_static("USDC"),
                            margin_summary: HyperliquidMarginSummary {
                                account_value: dec(20_000.0),
                                ..HyperliquidMarginSummary::default()
                            },
                            ..HyperliquidPerpetualState::default()
                        },
                        spot_state: HyperliquidSpotState::default(),
                    },
                ]),
            );
            st.hl_portfolios.insert(a, Ok(make_portfolio_500(eq)));
            st.hl_user_fills.insert(
                a,
                Ok(HyperliquidPage {
                    items: make_2k_fills(a),
                    truncated: false,
                }),
            );
            st.hl_fundings.insert(
                a,
                Ok(HyperliquidPage {
                    items: make_funding_events(a),
                    truncated: false,
                }),
            );
            st.hl_user_ledger.insert(
                a,
                Ok(HyperliquidPage {
                    items: make_ledger_events(a),
                    truncated: false,
                }),
            );
        }
    }
    drop(st);
    hub
}

fn fast_tick_batch(step: u64) -> Arc<[HyperliquidAssetContext]> {
    let delta = if step.is_multiple_of(2) { 1.005 } else { 0.995 };
    Arc::from([
        HyperliquidAssetContext {
            listing: perp_listing("BTC"),
            mark_price: Some(dec(95_000.0 * delta)),
            mid_price: Some(dec(95_000.0 * delta)),
        },
        HyperliquidAssetContext {
            listing: perp_listing("ETH"),
            mark_price: Some(dec(3_200.0 * delta)),
            mid_price: Some(dec(3_200.0 * delta)),
        },
        HyperliquidAssetContext {
            listing: spot_listing("HYPE"),
            mark_price: Some(dec(24.5 * delta)),
            mid_price: Some(dec(24.5 * delta)),
        },
    ])
}

fn hl_widget<'a>(h: &'a WidgetHarness, pane: &PaneId) -> &'a HyperliquidWalletWidget {
    h.manager
        .stage()
        .pane_widget_ref::<HyperliquidWalletWidget>(pane)
        .expect("HyperliquidWalletWidget")
}

fn node_is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    while let Some(parent) = window.parent(node) {
        if parent == ancestor {
            return true;
        }
        node = parent;
    }
    false
}

fn find_row_click_point(h: &WidgetHarness, host: NodeId, label: &str) -> (f32, f32) {
    let node = dump_dom_nodes(h.window())
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_label.as_deref() == Some(label)
                && effective_opacity(h.window(), n.id) > 0.5
                && node_is_descendant_of(h.window(), n.id, host)
                && node_effective_screen_rect(h.window(), n.id)
                    .is_some_and(|r| r.origin.y.0 > -500.0 && r.size.width.0 > 10.0)
        })
        .unwrap_or_else(|| panic!("row {label:?} not found under {host:?}"));
    let r = node_effective_screen_rect(h.window(), node.id).expect("row effective rect");
    (r.origin.x.0 + 48.0, r.origin.y.0 + r.size.height.0 * 0.5)
}

fn open_desk01_detail(h: &mut WidgetHarness, tab: Option<&str>) {
    let pane = h.primary_pane.clone();
    let mt_host = hl_widget(h, &pane).shell().master_table_host();
    let (x, y) = find_row_click_point(h, mt_host, "Desk 01");
    h.click(x, y);
    h.pump_until_idle(40);
    if let Some(tab_lbl) = tab {
        h.click_a11y(accesskit::Role::Tab, tab_lbl);
        h.pump_until_idle(40);
    }
}

fn mount_bench_harness(
    config: HyperliquidWalletConfig,
    book: Arc<HyperliquidAddressBookStore>,
    hub: Arc<InMemoryMarketHub>,
) -> (WidgetHarness, Arc<HyperliquidWalletCoordinator>) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register widget");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Bench"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let coord_cell: Arc<parking_lot::Mutex<Option<Arc<HyperliquidWalletCoordinator>>>> =
        Arc::new(parking_lot::Mutex::new(None));
    let coord_cb = Arc::clone(&coord_cell);
    let hub_cb = Arc::clone(&hub);
    let book_cb = Arc::clone(&book);

    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |rt, services, host| {
            host.venue_states.sync_from_directory(hub_cb.as_ref());
            let sources = CoordinatorSources {
                wallet_source: Some(Arc::clone(&hub_cb) as Arc<dyn HyperliquidWalletSource>),
                market_source: Some(Arc::clone(&hub_cb) as Arc<dyn MarketDataSource>),
                catalog: Some(Arc::clone(&hub_cb) as Arc<dyn CatalogReader>),
                venue_directory: Some(Arc::clone(&hub_cb) as Arc<dyn VenueDirectory>),
            };
            services.insert::<dyn HyperliquidWalletSource>(
                Arc::clone(&hub_cb) as Arc<dyn HyperliquidWalletSource>
            );
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_cb) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_cb) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&hub_cb) as Arc<dyn VenueDirectory>);
            services.insert::<HyperliquidAddressBookStore>(Arc::clone(&book_cb));
            let clock: Arc<dyn WalletClock> = Arc::new(ManualWalletClock::new(BASE_NOW_MS));
            services.insert::<dyn WalletClock>(Arc::clone(&clock));
            let coord = HyperliquidWalletCoordinator::new(
                CoordinatorConfig::deterministic_test(),
                rt.clone(),
                book_cb,
                sources,
                Some(clock),
            );
            *coord_cb.lock() = Some(Arc::clone(&coord));
            services.insert::<HyperliquidWalletCoordinator>(coord);
        },
    );
    let coord = coord_cell.lock().clone().expect("coordinator");

    let addrs: Vec<EvmAddress> = book
        .snapshot()
        .document
        .wallets
        .iter()
        .map(|w| w.address)
        .collect();
    let coord_init = Arc::clone(&coord);
    h.runtime.block_on(async move {
        coord_init.fetch_perp_snapshots_once().await;
        for &a in &addrs {
            coord_init.fetch_wallet_tier1(a).await;
        }
        coord_init.fetch_wallet_tier2(addr(1)).await;
        coord_init
            .ensure_history_window(addr(1), HistoryWindow::D30)
            .await;
    });
    coord.inject_fast_contexts(fast_tick_batch(0));
    h.pump_frames(6, 16.6);
    h.pump_until_idle(60);
    (h, coord)
}

fn run_suite() {
    PerfSuite::spin_warmup_cpu();

    let book = build_50_wallet_book();
    let hub = build_50_wallet_hub();
    let doc = book.snapshot().document.clone();
    let theme = Theme::dark();

    let mut engine = WalletEngine::new();
    engine.sync_address_book(&doc);
    let mut histories: AHashMap<EvmAddress, WalletHistoryState> = AHashMap::new();
    let hub_st = hub.state.read();
    if let Some(Ok(snaps)) = hub_st.all_perp_snapshots.get(&core_perp_route()) {
        engine.set_funding_snapshots(snaps);
    }
    for w in &doc.wallets {
        let mut ws = WalletAccountState::new(w.address);
        if let Some(Ok(p)) = hub_st.hl_perp_states.get(&w.address) {
            ws.perp_state = Some(p.clone());
        }
        if let Some(Ok(s)) = hub_st.hl_spot_states.get(&w.address) {
            ws.spot_state = Some(s.clone());
        }
        if let Some(Ok(v)) = hub_st.hl_vault_equities.get(&w.address) {
            ws.vault_equities = v.clone();
        }
        if let Some(Ok(ab)) = hub_st.hl_user_abstractions.get(&w.address) {
            ws.abstraction = *ab;
        }
        if let Some(Ok(bl)) = hub_st.hl_borrow_lend_states.get(&w.address) {
            ws.borrow_lend = Some(bl.clone());
        }
        if let Some(Ok(port)) = hub_st.hl_portfolios.get(&w.address) {
            ws.portfolio = Some(port.clone());
        }
        if let Some(Ok(subs)) = hub_st.hl_sub_accounts.get(&w.address) {
            ws.sub_accounts = subs.clone();
        }
        engine.upsert_wallet_state(ws);

        let mut hs = WalletHistoryState::default();
        if let Some(Ok(f)) = hub_st.hl_user_fills.get(&w.address) {
            hs.merge_fills(f.items.clone(), BASE_NOW_MS);
        }
        if let Some(Ok(fu)) = hub_st.hl_fundings.get(&w.address) {
            hs.merge_funding(fu.items.clone(), BASE_NOW_MS);
        }
        if let Some(Ok(le)) = hub_st.hl_user_ledger.get(&w.address) {
            hs.merge_ledger(le.items.clone(), BASE_NOW_MS);
        }
        if !hs.fills.is_empty() || !hs.funding.is_empty() || !hs.ledger.is_empty() {
            histories.insert(w.address, hs);
        }
    }
    drop(hub_st);

    let (mut ov_h, ov_coord) = mount_bench_harness(
        HyperliquidWalletConfig::default(),
        Arc::clone(&book),
        Arc::clone(&hub),
    );
    let _ = ov_h.readback();
    let _ = ov_h.pump_frame(16.6);
    let backend_name = ov_h.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    let ctx_a = fast_tick_batch(1);
    let ctx_b = fast_tick_batch(2);
    let mut tick_idx = 0u64;
    suite.measure_batched_us(
        "hl_fast_price_tick_50_wallets_engine_us",
        20,
        25,
        150.0,
        || {
            tick_idx += 1;
            let batch = if tick_idx.is_multiple_of(2) {
                &ctx_a
            } else {
                &ctx_b
            };
            let delta = engine.on_fast_asset_ctxs(batch, tick_idx as f64 * 0.016, true);
            let agg = engine.all_wallets_aggregate();
            black_box((delta.changed_coins, agg.total_equity));
        },
    );

    let w1_state = engine.state(addr(1)).expect("w1 state").clone();
    let w1_hist = histories.get(&addr(1)).expect("w1 hist");
    let price_fn = |k: &str| engine.mark_price(k);
    suite.measure_batched_us("hl_portfolio_analytics_2k_fills_us", 10, 21, 450.0, || {
        let pa = compute_portfolio_analytics(
            &w1_hist.fills,
            &w1_hist.funding,
            &w1_hist.ledger,
            w1_state.portfolio.as_ref(),
            AnalyticsRange::Month,
            AnalyticsScopeMode::TotalAccount,
            BASE_NOW_MS,
            &price_fn,
        );
        let carry = w1_state.metrics.carry_24h_usd;
        black_box((
            pa.scorecard.net_pnl,
            pa.coin_attribution.len(),
            pa.daily_pnl.len(),
            carry,
        ));
    });

    let pa_fixture = compute_portfolio_analytics(
        &w1_hist.fills,
        &w1_hist.funding,
        &w1_hist.ledger,
        w1_state.portfolio.as_ref(),
        AnalyticsRange::Month,
        AnalyticsScopeMode::TotalAccount,
        BASE_NOW_MS,
        &price_fn,
    );
    let exp_fixture = compute_exposure_risk([&w1_state], &price_fn);
    let mut scene_scratch = SceneScratch::default();
    suite.measure_batched_us("hl_analytics_4_charts_build_us", 10, 21, 400.0, || {
        let c1 = build_equity_pnl_chart(
            &pa_fixture.equity_series,
            480.0,
            176.0,
            &theme.palette,
            false,
            UtcOffset::UTC,
            &mut scene_scratch,
        );
        let c1_dd = build_drawdown_chart(
            &pa_fixture.underwater_series,
            480.0,
            84.0,
            &theme.palette,
            UtcOffset::UTC,
            &mut scene_scratch,
        );
        let c2 = build_exposure_chart_data(&exp_fixture);
        let c3 = build_daily_net_pnl_chart(
            &pa_fixture.daily_pnl,
            480.0,
            164.0,
            &theme.palette,
            UtcOffset::UTC,
            &mut scene_scratch,
        );
        let (c4, boxes) = build_coin_net_pnl_chart(
            &pa_fixture.coin_attribution,
            12,
            480.0,
            164.0,
            &theme.palette,
            &mut scene_scratch,
        );
        black_box((
            c1.axes.y_ticks.len(),
            c1_dd.axes.y_ticks.len(),
            c2.treemap_items.len(),
            c3.axes.y_ticks.len(),
            c4.axes.y_ticks.len(),
            boxes.len(),
        ));
    });

    let fill_rows =
        engine.collect_fill_rows(&DetailTarget::Wallet { address: addr(1) }, &doc, &histories);
    assert_eq!(fill_rows.len(), 2_000);
    let mut proj_scratch = ProjectionScratch::new();
    suite.measure_batched_us("hl_table_2k_sort_filter_us", 10, 21, 250.0, || {
        let needle = proj_scratch.prepare_needle("bt").to_vec();
        let projected = proj_scratch.project_indices(
            &fill_rows,
            |r| ascii_contains_ignore_case(r.coin.as_str(), &needle),
            |r| r.key,
            |r| SortKey::F64(r.notional_usd),
            SortDirection::Desc,
        );
        black_box(projected.len());
    });

    let bundle_targets: Vec<DetailTarget> = doc
        .bundles
        .iter()
        .map(|b| DetailTarget::Bundle(b.id.clone()))
        .collect();
    suite.measure_batched_us("hl_bundle_rollup_50_wallets_us", 20, 25, 120.0, || {
        let mut total = 0.0;
        for target in &bundle_targets {
            total += engine.compute_target_aggregate(target, &doc).total_equity;
        }
        black_box(total);
    });

    let base_hist = w1_hist.clone();
    let incoming_template = make_2k_fills_with_offset(addr(1), 101_000, 15 * 86_400_000);
    let mut merge_state = (WalletHistoryState::default(), Vec::new());
    suite.measure_probe_us("hl_history_incremental_merge_2k_us", 300.0, || {
        sample_probe_median(
            6,
            25,
            &mut merge_state,
            |st| {
                st.0 = base_hist.clone();
                st.1 = incoming_template.clone();
            },
            |st| {
                let batch = std::mem::take(&mut st.1);
                let changed = st.0.merge_fills(batch, BASE_NOW_MS);
                black_box((changed, st.0.fills.len()));
            },
        )
    });

    let mut f_tick = 10u64;
    let ov_pane = ov_h.primary_pane.clone();
    suite.measure_probe_us("hl_fast_price_tick_50_wallets_frame_us", 750.0, || {
        sample_probe_median(
            4,
            21,
            &mut ov_h,
            |h| {
                f_tick += 1;
                ov_coord.inject_fast_contexts(fast_tick_batch(f_tick));
                let _ = h.host.dispatcher.run_pending();
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    out.did_paint && !out.did_layout,
                    "hl_fast_price_tick_50_wallets_frame_us expected did_paint && !did_layout, got {out:?}"
                );
            },
        )
    });
    ov_h.pump_until_idle(40);

    let mut dual_toggle = 0usize;
    let cards_pt = {
        let n = dump_dom_nodes(ov_h.window())
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::RadioButton)
                    && n.a11y_label.as_deref() == Some("Card grid")
            })
            .expect("Card grid toggle");
        (n.x + n.width * 0.5, n.y + n.height * 0.5)
    };
    let table_pt = {
        let n = dump_dom_nodes(ov_h.window())
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::RadioButton)
                    && n.a11y_label.as_deref() == Some("Comparison table")
            })
            .expect("Comparison table toggle");
        (n.x + n.width * 0.5, n.y + n.height * 0.5)
    };
    suite.measure_us(
        "hl_overview_50_wallets_dual_view_switch_frame_us",
        4,
        21,
        1_800.0,
        || {
            dual_toggle += 1;
            let (x, y) = if dual_toggle.is_multiple_of(2) {
                table_pt
            } else {
                cards_pt
            };
            ov_h.headless.click(ov_h.win, x, y);
            let out = ov_h.pump_frame(16.6);
            assert!(
                out.did_paint,
                "hl_overview_50_wallets_dual_view_switch_frame_us expected did_paint, got {out:?}"
            );
        },
    );
    ov_h.headless.click(ov_h.win, table_pt.0, table_pt.1);
    ov_h.pump_until_idle(40);

    let mt_rect = ov_h.rect_of(hl_widget(&ov_h, &ov_pane).shell().master_table_host());
    let mt_sx = mt_rect.origin.x.0 + mt_rect.size.width.0 * 0.5;
    let mt_sy = mt_rect.origin.y.0 + mt_rect.size.height.0 * 0.5;
    ov_h.wheel_px(mt_sx, mt_sy, 0.0, 96.0, Modifiers::empty());
    ov_h.pump_until_idle(75);
    let mut ov_dir = 0usize;
    suite.measure_us(
        "hl_overview_50_wallets_scroll_frame_us",
        4,
        21,
        500.0,
        || {
            ov_dir += 1;
            let before = hl_widget(&ov_h, &ov_pane).master_table().scroll_y();
            let dy = if ov_dir.is_multiple_of(2) { -96.0 } else { 96.0 };
            ov_h.headless.inject_input(
                ov_h.win,
                InputKind::Scroll {
                    position: LogicalPoint::new(px(mt_sx), px(mt_sy)),
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = ov_h.pump_frame(16.6);
            let after = hl_widget(&ov_h, &ov_pane).master_table().scroll_y();
            assert!(
                out.did_paint && !out.did_layout && (after - before).abs() > 1.0,
                "hl_overview_50_wallets_scroll_frame_us expected paint without layout + scroll delta ({before} -> {after}), got {out:?}"
            );
        },
    );
    ov_h.wheel_px(mt_sx, mt_sy, 0.0, -500.0, Modifiers::empty());
    ov_h.pump_until_idle(80);

    ov_h.headless.click(ov_h.win, cards_pt.0, cards_pt.1);
    ov_h.pump_until_idle(40);
    let mc_rect = ov_h.rect_of(hl_widget(&ov_h, &ov_pane).shell().master_cards_host());
    let mc_sx = mc_rect.origin.x.0 + mc_rect.size.width.0 * 0.5;
    let mc_sy = mc_rect.origin.y.0 + mc_rect.size.height.0 * 0.5;
    ov_h.wheel_px(mc_sx, mc_sy, 0.0, 320.0, Modifiers::empty());
    ov_h.pump_until_idle(75);
    let mut mc_dir = 0usize;
    suite.measure_us(
        "hl_master_cards_50_wallets_scroll_frame_us",
        4,
        21,
        500.0,
        || {
            mc_dir += 1;
            let before = hl_widget(&ov_h, &ov_pane).master_cards().scroll_y();
            let dy = if mc_dir.is_multiple_of(2) { -96.0 } else { 96.0 };
            ov_h.headless.inject_input(
                ov_h.win,
                InputKind::Scroll {
                    position: LogicalPoint::new(px(mc_sx), px(mc_sy)),
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = ov_h.pump_frame(16.6);
            let after = hl_widget(&ov_h, &ov_pane).master_cards().scroll_y();
            assert!(
                out.did_paint && !out.did_layout && (after - before).abs() > 1.0,
                "hl_master_cards_50_wallets_scroll_frame_us expected paint without layout + scroll delta ({before} -> {after}), got {out:?}"
            );
        },
    );
    ov_h.wheel_px(mc_sx, mc_sy, 0.0, -600.0, Modifiers::empty());
    ov_h.pump_until_idle(80);
    ov_h.headless.click(ov_h.win, table_pt.0, table_pt.1);
    ov_h.pump_until_idle(80);

    let mt_host = hl_widget(&ov_h, &ov_pane).shell().master_table_host();
    let expand_btn_pt = {
        let desk1_row = dump_dom_nodes(ov_h.window())
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_label.as_deref() == Some("Desk 01")
                    && node_is_descendant_of(ov_h.window(), n.id, mt_host)
            })
            .expect("Desk 01 row in MasterTable");
        let btn = dump_dom_nodes(ov_h.window())
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Expand sub-accounts")
                    && node_is_descendant_of(ov_h.window(), n.id, desk1_row.id)
            })
            .expect("Desk 01 expand sub-accounts button");
        let r = node_effective_screen_rect(ov_h.window(), btn.id).expect("expand btn rect");
        (
            r.origin.x.0 + r.size.width.0 * 0.5,
            r.origin.y.0 + r.size.height.0 * 0.5,
        )
    };
    suite.measure_us(
        "hl_master_table_subaccount_expand_frame_us",
        4,
        21,
        1_200.0,
        || {
            ov_h.headless
                .click(ov_h.win, expand_btn_pt.0, expand_btn_pt.1);
            let out = ov_h.pump_frame(16.6);
            assert!(
                out.did_paint,
                "hl_master_table_subaccount_expand_frame_us expected did_paint, got {out:?}"
            );
        },
    );
    ov_h.pump_until_idle(30);

    let desk1_open_pt = find_row_click_point(&ov_h, mt_host, "Desk 01");
    ov_h.click(desk1_open_pt.0, desk1_open_pt.1);
    ov_h.pump_until_idle(30);
    let close_r = node_effective_screen_rect(
        ov_h.window(),
        hl_widget(&ov_h, &ov_pane).shell().detail_close_btn_node(),
    )
    .expect("detail close btn rect");
    let close_pt = (
        close_r.origin.x.0 + close_r.size.width.0 * 0.5,
        close_r.origin.y.0 + close_r.size.height.0 * 0.5,
    );
    ov_h.click(close_pt.0, close_pt.1);
    ov_h.pump_until_idle(30);

    let mut md_step = 0usize;
    suite.measure_us(
        "hl_master_detail_open_close_frame_us",
        4,
        21,
        1_800.0,
        || {
            md_step += 1;
            let (x, y) = if md_step.is_multiple_of(2) {
                close_pt
            } else {
                desk1_open_pt
            };
            ov_h.headless.click(ov_h.win, x, y);
            let out = ov_h.pump_frame(16.6);
            assert!(
                out.did_paint,
                "hl_master_detail_open_close_frame_us expected did_paint, got {out:?}"
            );
        },
    );
    if !hl_widget(&ov_h, &ov_pane).is_detail_open() {
        ov_h.click(desk1_open_pt.0, desk1_open_pt.1);
        ov_h.pump_until_idle(35);
    }

    let ll_host = hl_widget(&ov_h, &ov_pane).shell().left_list_host();
    let w1_pt = find_row_click_point(&ov_h, ll_host, "Desk 01");
    let w2_pt = find_row_click_point(&ov_h, ll_host, "Desk 02");
    assert!((w1_pt.1 - w2_pt.1).abs() > 10.0);
    let mut w_step = 0usize;
    suite.measure_us("hl_wallet_switch_wide_frame_us", 4, 21, 1_200.0, || {
        w_step += 1;
        let (x, y) = if w_step.is_multiple_of(2) {
            w2_pt
        } else {
            w1_pt
        };
        ov_h.headless.click(ov_h.win, x, y);
        let out = ov_h.pump_frame(16.6);
        assert!(
            out.did_paint,
            "hl_wallet_switch_wide_frame_us expected did_paint, got {out:?}"
        );
    });
    ov_h.pump_until_idle(30);

    let mut rs_step = 0usize;
    suite.measure_us("hl_width_tier_resize_frame_us", 4, 21, 2_200.0, || {
        rs_step += 1;
        let (w, h) = if rs_step.is_multiple_of(2) {
            (1280.0, 800.0)
        } else {
            (420.0, 340.0)
        };
        ov_h.headless
            .resize_window(ov_h.win, LogicalSize::new(px(w), px(h)), ScaleFactor::ONE);
        let out = ov_h.pump_frame(16.6);
        assert!(
            out.did_layout && out.did_paint,
            "hl_width_tier_resize_frame_us expected did_layout && did_paint, got {out:?}"
        );
    });
    ov_coord.shutdown();
    drop(ov_h);

    let (mut an_h, an_coord) = mount_bench_harness(
        HyperliquidWalletConfig {
            analytics_show_drawdown: true,
            ..HyperliquidWalletConfig::default()
        },
        Arc::clone(&book),
        Arc::clone(&hub),
    );
    open_desk01_detail(&mut an_h, Some("Analytics"));
    let an_pane = an_h.primary_pane.clone();
    let eq_host = hl_widget(&an_h, &an_pane).analytics().eq_host();
    let eq_r = node_effective_screen_rect(an_h.window(), eq_host).expect("eq_host rect");
    let eq_y = eq_r.origin.y.0 + eq_r.size.height.0 * 0.5;
    let eq_x0 = eq_r.origin.x.0 + 70.0;
    let eq_span = (eq_r.size.width.0 - 90.0).max(40.0);
    an_h.hover(eq_x0, eq_y);
    an_h.pump_until_idle(20);

    let mut scrub_i = 0usize;
    suite.measure_us("hl_equity_crosshair_scrub_frame_us", 4, 21, 450.0, || {
        scrub_i += 1;
        let frac = ((scrub_i % 19) as f32 + 1.0) / 20.0;
        let x = eq_x0 + eq_span * frac;
        an_h.headless.inject_input(
            an_h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(eq_y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = an_h.pump_frame(16.6);
        assert!(
            out.did_paint && !out.did_layout,
            "hl_equity_crosshair_scrub_frame_us expected did_paint && !did_layout, got {out:?}"
        );
    });
    an_h.pump_until_idle(20);

    let same_x = eq_x0 + eq_span * 0.5;
    an_h.hover(same_x, eq_r.origin.y.0 + 40.0);
    an_h.pump_until_idle(20);
    let mut y_step = 0usize;
    suite.measure_us(
        "hl_equity_hover_same_bucket_motion_only_us",
        4,
        21,
        350.0,
        || {
            y_step += 1;
            let y = eq_r.origin.y.0 + 36.0 + ((y_step % 12) as f32) * 8.0;
            an_h.headless.inject_input(
                an_h.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(same_x), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = an_h.pump_frame(16.6);
            assert!(
                out.motion_only_update && !out.did_layout && !out.did_paint,
                "hl_equity_hover_same_bucket_motion_only_us expected pure motion_only_update, got {out:?}"
            );
        },
    );
    an_coord.shutdown();
    drop(an_h);

    let (mut tbl_h, tbl_coord) = mount_bench_harness(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::Fills,
            ..HyperliquidWalletConfig::default()
        },
        Arc::clone(&book),
        Arc::clone(&hub),
    );
    open_desk01_detail(&mut tbl_h, Some("Activity"));
    let tbl_pane = tbl_h.primary_pane.clone();
    assert_eq!(hl_widget(&tbl_h, &tbl_pane).table().projected_len(), 2_000);
    let tbl_r = tbl_h.rect_of(hl_widget(&tbl_h, &tbl_pane).shell().table_host());
    let tbl_sx = tbl_r.origin.x.0 + tbl_r.size.width.0 * 0.5;
    let tbl_sy = tbl_r.origin.y.0 + tbl_r.size.height.0 * 0.5;
    let mut tbl_dir = 0usize;
    suite.measure_us("hl_table_2k_scroll_frame_us", 4, 21, 500.0, || {
        tbl_dir += 1;
        let before = hl_widget(&tbl_h, &tbl_pane).table().scroll_y();
        let dy = if tbl_dir.is_multiple_of(2) {
            -128.0
        } else {
            128.0
        };
        tbl_h.headless.inject_input(
            tbl_h.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(tbl_sx), px(tbl_sy)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tbl_h.pump_frame(16.6);
        let after = hl_widget(&tbl_h, &tbl_pane).table().scroll_y();
        assert!(
            out.did_paint && !out.did_layout && (after - before).abs() > 1.0,
            "hl_table_2k_scroll_frame_us expected paint without layout + scroll delta ({before} -> {after}), got {out:?}"
        );
    });
    tbl_coord.shutdown();
    drop(tbl_h);

    let (mut feed_h, feed_coord) = mount_bench_harness(
        HyperliquidWalletConfig {
            activity_subtab: ActivitySubTab::LiveFeed,
            ..HyperliquidWalletConfig::default()
        },
        Arc::clone(&book),
        Arc::clone(&hub),
    );
    open_desk01_detail(&mut feed_h, Some("Activity"));
    let mut feed_tid = 900_000u64;
    let push_feed_batch = |hub_ref: &InMemoryMarketHub, count: usize, tid_ref: &mut u64| {
        let mut batch = Vec::with_capacity(count);
        for _ in 0..count {
            *tid_ref += 1;
            let tid = *tid_ref;
            batch.push(HyperliquidUserFill {
                address: addr(1),
                listing: perp_listing(COINS_20[(tid as usize) % COINS_20.len()]),
                tid,
                oid: tid,
                hash: Some(tx_hash(tid)),
                timestamp: ts(BASE_NOW_MS + ((tid - 900_000) as i64) * 1_000),
                side: if (tid as usize).is_multiple_of(2) {
                    TradeSide::Buy
                } else {
                    TradeSide::Sell
                },
                quantity: dec(0.25 + ((tid % 17) as f64) * 0.05),
                price: dec(95_000.0 + ((tid % 997) as f64)),
                start_position: dec(1.0),
                closed_pnl: dec(100.0 + ((tid % 43) as f64) * 5.0),
                fee: dec(5.0),
                fee_token: SmolStr::new_static("USDC"),
                builder_fee: None,
                twap_id: None,
                crossed: true,
                liquidation: None,
                direction: Some(if (tid as usize).is_multiple_of(2) {
                    HyperliquidFillDirection::OpenLong
                } else {
                    HyperliquidFillDirection::CloseShort
                }),
            });
        }
        let st = hub_ref.state.read();
        for prod in &st.hl_user_fills_producers {
            let _ = prod.try_push(HyperliquidWalletUpdate::UserFills {
                is_snapshot: false,
                fills: batch.clone(),
            });
        }
    };
    feed_h.pump_until(Duration::from_secs(2), |_| {
        let prev = feed_coord.generations().feed_gen;
        push_feed_batch(&hub, 1, &mut feed_tid);
        std::thread::sleep(Duration::from_millis(2));
        feed_coord.generations().feed_gen > prev
    });
    feed_h.pump_frames(4, 16.6);
    feed_h.pump_until_idle(60);

    suite.measure_probe_us("hl_live_feed_ingest_50_fills_frame_us", 900.0, || {
        sample_probe_median(
            2,
            15,
            &mut feed_h,
            |_h| {
                let prev_gen = feed_coord.generations().feed_gen;
                push_feed_batch(&hub, 50, &mut feed_tid);
                let deadline = Instant::now() + Duration::from_secs(2);
                while feed_coord.generations().feed_gen == prev_gen && Instant::now() < deadline {
                    std::thread::yield_now();
                }
            },
            |h| {
                let out = h.pump_frame(16.6);
                assert!(
                    out.did_paint && !out.did_layout,
                    "hl_live_feed_ingest_50_fills_frame_us expected did_paint && !did_layout, got {out:?}"
                );
            },
        )
    });
    feed_coord.shutdown();
    drop(feed_h);

    suite.finish();
}

fn main() {
    std::thread::Builder::new()
        .name("hl-wallet-perf-gate".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(run_suite)
        .expect("spawn perf-gate thread")
        .join()
        .expect("join perf-gate thread");
}
