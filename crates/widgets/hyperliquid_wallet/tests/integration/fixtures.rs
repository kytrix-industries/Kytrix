use std::{sync::Arc, time::Duration};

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
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{PositionSide, TradeSide},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::{
        CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor,
        VenueId, VenueRoute,
    },
};
use platform_audio::api::MemoryAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_hyperliquid_wallet::{
    clock::{ManualWalletClock, WalletClock},
    config::{HyperliquidWalletConfig, WalletEntry},
    sound::HYPERLIQUID_WALLET_SOUND_CUES,
    widget::HyperliquidWalletWidget,
};

pub const DEFAULT_NOW_MS: i64 = 1_750_000_000_000;

pub fn addr(seed: u8) -> EvmAddress {
    EvmAddress::from_bytes([seed; 20])
}

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("ts")
}

pub fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.4}")).expect("decimal")
}

pub fn core_perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
}

pub fn core_spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT)
}

pub fn hip3_xyz_route() -> VenueRoute {
    VenueRoute::new(VenueId::Hyperliquid, "xyz")
}

pub fn btc_perp() -> ListingKey {
    ListingKey::new(core_perp_route(), "BTC/USDC:USDC")
}

pub fn eth_perp() -> ListingKey {
    ListingKey::new(core_perp_route(), "ETH/USDC:USDC")
}

pub fn xyz_sol_perp() -> ListingKey {
    ListingKey::new(hip3_xyz_route(), "SOL/USDC:USDC")
}

pub fn hype_spot() -> ListingKey {
    ListingKey::new(core_spot_route(), "HYPE/USDC")
}

pub fn purr_spot() -> ListingKey {
    ListingKey::new(core_spot_route(), "PURR/USDC")
}

pub fn hl_catalog_fixture() -> (Vec<ScopeDescriptor>, Vec<ListingInfo>) {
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
        ScopeDescriptor {
            route: hip3_xyz_route(),
            capabilities: caps,
            has_catalog: true,
        },
    ];
    let listings = vec![
        ListingInfo {
            key: hype_spot(),
            instrument: Instrument::Spot {
                base: SmolStr::new_static("HYPE"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        },
        ListingInfo {
            key: purr_spot(),
            instrument: Instrument::Spot {
                base: SmolStr::new_static("PURR"),
                quote: SmolStr::new_static("USDC"),
                disambiguator: None,
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@108"),
            price_tick: Decimal::new(1, 4),
            qty_step: Decimal::new(1, 0),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        },
        ListingInfo {
            key: btc_perp(),
            instrument: Instrument::Perpetual {
                base: SmolStr::new_static("BTC"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC"),
            price_tick: Decimal::new(1, 1),
            qty_step: Decimal::new(1, 4),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        },
        ListingInfo {
            key: eth_perp(),
            instrument: Instrument::Perpetual {
                base: SmolStr::new_static("ETH"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("ETH"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 3),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        },
        ListingInfo {
            key: xyz_sol_perp(),
            instrument: Instrument::Perpetual {
                base: SmolStr::new_static("SOL"),
                quote: SmolStr::new_static("USDC"),
                settle: SmolStr::new_static("USDC"),
            },
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("xyz:SOL"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 2),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: caps,
        },
    ];
    (scopes, listings)
}

pub fn setup_hl_hub() -> Arc<InMemoryMarketHub> {
    let hub = Arc::new(InMemoryMarketHub::new());
    let (scopes, listings) = hl_catalog_fixture();
    hub.set_catalog(scopes, listings);
    hub.set_venue_load_fixture(
        VenueId::Hyperliquid,
        hl_catalog_fixture().0,
        hl_catalog_fixture().1,
    );
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    hub.state.write().hl_spot_pairs = vec![
        HyperliquidSpotPair {
            base: SmolStr::new_static("HYPE"),
            quote: SmolStr::new_static("USDC"),
        },
        HyperliquidSpotPair {
            base: SmolStr::new_static("PURR"),
            quote: SmolStr::new_static("USDC"),
        },
    ];
    hub
}

pub fn make_portfolio_series(
    period: HyperliquidPortfolioPeriod,
    base_eq: f64,
    delta_pnl: f64,
    now_ms: i64,
    points: usize,
) -> HyperliquidPortfolioSeries {
    let count = points.max(2);
    let step_ms = match period {
        HyperliquidPortfolioPeriod::Day | HyperliquidPortfolioPeriod::PerpDay => 3_600_000,
        HyperliquidPortfolioPeriod::Week | HyperliquidPortfolioPeriod::PerpWeek => 6 * 3_600_000,
        HyperliquidPortfolioPeriod::Month | HyperliquidPortfolioPeriod::PerpMonth => 24 * 3_600_000,
        HyperliquidPortfolioPeriod::AllTime | HyperliquidPortfolioPeriod::PerpAllTime => {
            48 * 3_600_000
        }
    };
    let start_ms = now_ms - step_ms * (count as i64 - 1);
    let mut eq_hist = Vec::with_capacity(count);
    let mut pnl_hist = Vec::with_capacity(count);
    for i in 0..count {
        let t = ts(start_ms + i as i64 * step_ms);
        let frac = i as f64 / (count - 1) as f64;
        let dip = if i == count / 2 { -base_eq * 0.08 } else { 0.0 };
        let cur_pnl = delta_pnl * frac + dip;
        let cur_eq = (base_eq + cur_pnl).max(1_000.0);
        eq_hist.push(HyperliquidPortfolioPoint {
            timestamp: t,
            value: dec(cur_eq),
        });
        pnl_hist.push(HyperliquidPortfolioPoint {
            timestamp: t,
            value: dec(cur_pnl),
        });
    }
    HyperliquidPortfolioSeries {
        period,
        account_value_history: eq_hist,
        pnl_history: pnl_hist,
        volume: dec(base_eq * 4.5),
    }
}

pub fn make_full_portfolio(base_eq: f64, delta_pnl: f64, now_ms: i64) -> HyperliquidPortfolio {
    HyperliquidPortfolio {
        periods: vec![
            make_portfolio_series(
                HyperliquidPortfolioPeriod::Day,
                base_eq,
                delta_pnl * 0.2,
                now_ms,
                24,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::Week,
                base_eq,
                delta_pnl,
                now_ms,
                28,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::Month,
                base_eq,
                delta_pnl * 1.8,
                now_ms,
                30,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::AllTime,
                base_eq,
                delta_pnl * 3.0,
                now_ms,
                36,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::PerpDay,
                base_eq * 0.7,
                delta_pnl * 0.15,
                now_ms,
                24,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::PerpWeek,
                base_eq * 0.7,
                delta_pnl * 0.8,
                now_ms,
                28,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::PerpMonth,
                base_eq * 0.7,
                delta_pnl * 1.4,
                now_ms,
                30,
            ),
            make_portfolio_series(
                HyperliquidPortfolioPeriod::PerpAllTime,
                base_eq * 0.7,
                delta_pnl * 2.2,
                now_ms,
                36,
            ),
        ],
    }
}

pub fn make_rich_fills(
    address: EvmAddress,
    now_ms: i64,
    count: usize,
    tid_base: u64,
) -> Vec<HyperliquidUserFill> {
    let mut fills = Vec::with_capacity(count);
    for i in 0..count {
        let rev = count - 1 - i;
        let offset_ms = (rev as i64) * 300_000 + 60_000;
        let t = ts(now_ms - offset_ms);
        let (listing, side, price, qty, start_pos, closed_pnl, dir, liq) = match i % 6 {
            0 => (
                btc_perp(),
                TradeSide::Buy,
                65_000.0 + (i % 20) as f64 * 50.0,
                0.5 + (i % 5) as f64 * 0.1,
                0.0,
                0.0,
                Some(HyperliquidFillDirection::OpenLong),
                false,
            ),
            1 => (
                btc_perp(),
                TradeSide::Sell,
                66_200.0 + (i % 15) as f64 * 40.0,
                0.5,
                1.0,
                600.0 + (i % 10) as f64 * 25.0,
                Some(HyperliquidFillDirection::CloseLong),
                false,
            ),
            2 => (
                eth_perp(),
                TradeSide::Sell,
                3_200.0 + (i % 12) as f64 * 10.0,
                4.0,
                2.0,
                -180.0 - (i % 7) as f64 * 15.0,
                Some(HyperliquidFillDirection::LongToShort),
                false,
            ),
            3 => (
                xyz_sol_perp(),
                TradeSide::Buy,
                150.0 + (i % 8) as f64 * 2.0,
                25.0,
                -25.0,
                220.0,
                Some(HyperliquidFillDirection::LiquidatedCrossShort),
                true,
            ),
            4 => (
                eth_perp(),
                TradeSide::Buy,
                3_150.0,
                2.0,
                -2.0,
                95.0,
                Some(HyperliquidFillDirection::AutoDeleveraging),
                false,
            ),
            _ => (
                hype_spot(),
                TradeSide::Buy,
                24.5,
                40.0,
                0.0,
                0.0,
                Some(HyperliquidFillDirection::Buy),
                false,
            ),
        };
        fills.push(HyperliquidUserFill {
            address,
            listing,
            tid: tid_base + i as u64 + 1,
            oid: tid_base + i as u64 + 100,
            hash: format_smolstr!("0x{:064x}", tid_base + i as u64 + 1),
            timestamp: t,
            side,
            quantity: dec(qty),
            price: dec(price),
            start_position: dec(start_pos),
            closed_pnl: dec(closed_pnl),
            fee: dec(2.5),
            fee_token: SmolStr::new_static("USDC"),
            crossed: i % 2 == 0,
            liquidation: liq,
            direction: dir,
        });
    }
    fills
}

pub fn seed_rich_wallet(
    hub: &InMemoryMarketHub,
    address: EvmAddress,
    now_ms: i64,
    fill_count: usize,
    seed_scale: f64,
) {
    let btc_pos = HyperliquidPerpetualPosition {
        listing: btc_perp(),
        dex: None,
        size: dec(1.5 * seed_scale),
        side: PositionSide::Long,
        entry_price: Some(dec(62_000.0)),
        mark_price: Some(dec(65_000.0)),
        liquidation_price: Some(dec(63_000.0)),
        position_value: Some(dec(97_500.0 * seed_scale)),
        unrealized_pnl: dec(4_500.0 * seed_scale),
        margin: Some(dec(15_000.0 * seed_scale)),
        funding_since_open: dec(125.0),
        leverage: Some(HyperliquidLeverage {
            mode: HyperliquidMarginMode::Cross,
            value: 10,
        }),
        return_on_equity: Some(dec(0.30)),
        max_leverage: Some(50),
    };
    let eth_pos = HyperliquidPerpetualPosition {
        listing: eth_perp(),
        dex: None,
        size: dec(10.0 * seed_scale),
        side: PositionSide::Short,
        entry_price: Some(dec(3_400.0)),
        mark_price: Some(dec(3_200.0)),
        liquidation_price: Some(dec(3_520.0)),
        position_value: Some(dec(32_000.0 * seed_scale)),
        unrealized_pnl: dec(2_000.0 * seed_scale),
        margin: Some(dec(6_400.0 * seed_scale)),
        funding_since_open: dec(-42.0),
        leverage: Some(HyperliquidLeverage {
            mode: HyperliquidMarginMode::Isolated,
            value: 5,
        }),
        return_on_equity: Some(dec(0.3125)),
        max_leverage: Some(25),
    };
    let xyz_pos = HyperliquidPerpetualPosition {
        listing: xyz_sol_perp(),
        dex: Some(SmolStr::new_static("xyz")),
        size: dec(120.0 * seed_scale),
        side: PositionSide::Long,
        entry_price: Some(dec(140.0)),
        mark_price: Some(dec(150.0)),
        liquidation_price: Some(dec(90.0)),
        position_value: Some(dec(18_000.0 * seed_scale)),
        unrealized_pnl: dec(1_200.0 * seed_scale),
        margin: Some(dec(3_600.0 * seed_scale)),
        funding_since_open: dec(18.0),
        leverage: Some(HyperliquidLeverage {
            mode: HyperliquidMarginMode::Cross,
            value: 5,
        }),
        return_on_equity: Some(dec(0.3333)),
        max_leverage: Some(20),
    };

    let perp_state = HyperliquidPerpetualState {
        margin_summary: HyperliquidMarginSummary {
            account_value: dec(120_000.0 * seed_scale),
            total_ntl_pos: dec(129_500.0 * seed_scale),
            total_raw_usd: dec(113_500.0 * seed_scale),
            total_margin_used: dec(21_400.0 * seed_scale),
        },
        cross_margin_summary: HyperliquidMarginSummary {
            account_value: dec(120_000.0 * seed_scale),
            total_ntl_pos: dec(97_500.0 * seed_scale),
            total_raw_usd: dec(93_000.0 * seed_scale),
            total_margin_used: dec(15_000.0 * seed_scale),
        },
        cross_maintenance_margin_used: dec(7_500.0 * seed_scale),
        withdrawable: dec(75_000.0 * seed_scale),
        positions: vec![btc_pos, eth_pos, xyz_pos.clone()],
        dex_states: vec![HyperliquidDexClearinghouseState {
            dex: SmolStr::new_static("xyz"),
            margin_summary: HyperliquidMarginSummary {
                account_value: dec(15_000.0 * seed_scale),
                total_ntl_pos: dec(18_000.0 * seed_scale),
                total_raw_usd: dec(13_800.0 * seed_scale),
                total_margin_used: dec(3_600.0 * seed_scale),
            },
            cross_margin_summary: HyperliquidMarginSummary::default(),
            cross_maintenance_margin_used: dec(900.0 * seed_scale),
            withdrawable: dec(10_000.0 * seed_scale),
            positions: vec![xyz_pos],
        }],
    };

    let spot_state = HyperliquidSpotState {
        balances: vec![
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDC"),
                total: dec(25_000.0 * seed_scale),
                hold: dec(1_500.0 * seed_scale),
                entry_ntl: None,
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("HYPE"),
                total: dec(1_000.0 * seed_scale),
                hold: dec(100.0 * seed_scale),
                entry_ntl: Some(dec(20_000.0 * seed_scale)),
            },
            HyperliquidSpotBalance {
                asset: SmolStr::new_static("PURR"),
                total: dec(2.0),
                hold: Decimal::ZERO,
                entry_ntl: Some(dec(0.5)),
            },
        ],
    };

    let vaults = vec![HyperliquidVaultEquity {
        vault_address: addr(99),
        equity: dec(30_000.0 * seed_scale),
        locked_until: Some(ts(now_ms + 2 * 86_400_000)),
    }];

    let portfolio = make_full_portfolio(175_000.0 * seed_scale, 18_500.0 * seed_scale, now_ms);
    let tid_base = u64::from(address.as_bytes()[0]) * 10_000;
    let fills = make_rich_fills(address, now_ms, fill_count, tid_base);

    let open_orders = vec![
        HyperliquidOpenOrder {
            listing: btc_perp(),
            dex: None,
            order_id: 1001,
            side: TradeSide::Buy,
            quantity: dec(0.4),
            orig_quantity: Some(dec(0.5)),
            price: dec(61_500.0),
            kind: HyperliquidOrderKind::Limit,
            reduce_only: false,
            is_trigger: false,
            is_position_tpsl: false,
            timestamp: ts(now_ms - 120_000),
        },
        HyperliquidOpenOrder {
            listing: hype_spot(),
            dex: None,
            order_id: 1002,
            side: TradeSide::Sell,
            quantity: dec(100.0),
            orig_quantity: Some(dec(100.0)),
            price: dec(28.5),
            kind: HyperliquidOrderKind::Limit,
            reduce_only: false,
            is_trigger: false,
            is_position_tpsl: false,
            timestamp: ts(now_ms - 90_000),
        },
        HyperliquidOpenOrder {
            listing: xyz_sol_perp(),
            dex: Some(SmolStr::new_static("xyz")),
            order_id: 1003,
            side: TradeSide::Sell,
            quantity: dec(30.0),
            orig_quantity: Some(dec(30.0)),
            price: dec(175.0),
            kind: HyperliquidOrderKind::TakeProfitLimit {
                trigger_price: dec(170.0),
            },
            reduce_only: true,
            is_trigger: true,
            is_position_tpsl: true,
            timestamp: ts(now_ms - 60_000),
        },
    ];

    let historical_orders = vec![HyperliquidHistoricalOrder {
        listing: btc_perp(),
        order_id: 901,
        side: TradeSide::Buy,
        quantity: dec(1.5),
        price: dec(62_000.0),
        kind: HyperliquidOrderKind::Limit,
        reduce_only: false,
        status: SmolStr::new_static("filled"),
        timestamp: ts(now_ms - 3_600_000),
    }];

    let twap_fills = vec![HyperliquidTwapSliceFill {
        twap_id: 777,
        fill: fills[0].clone(),
    }];

    let ledger = vec![
        HyperliquidLedgerEvent {
            address,
            hash: format_smolstr!("0x{:064x}", tid_base + 50_001),
            kind: SmolStr::new_static("deposit"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec(50_000.0 * seed_scale)),
            value: Some(dec(50_000.0 * seed_scale)),
            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
            timestamp: ts(now_ms - 7_200_000),
        },
        HyperliquidLedgerEvent {
            address,
            hash: format_smolstr!("0x{:064x}", tid_base + 50_002),
            kind: SmolStr::new_static("vaultDeposit"),
            asset: Some(SmolStr::new_static("USDC")),
            amount: Some(dec(30_000.0 * seed_scale)),
            value: Some(dec(30_000.0 * seed_scale)),
            transfer_direction: Some(HyperliquidTransferDirection::Outgoing),
            timestamp: ts(now_ms - 3_600_000),
        },
    ];

    let fundings = vec![
        HyperliquidFundingEvent {
            address,
            listing: btc_perp(),
            timestamp: ts(now_ms - 3_600_000),
            hash: format_smolstr!("0x{:064x}", tid_base + 60_001),
            usdc: dec(68.5),
            position_size: dec(1.5),
            funding_rate: Decimal::new(125, 6),
        },
        HyperliquidFundingEvent {
            address,
            listing: eth_perp(),
            timestamp: ts(now_ms - 7_200_000),
            hash: format_smolstr!("0x{:064x}", tid_base + 60_002),
            usdc: dec(-22.0),
            position_size: dec(-10.0),
            funding_rate: dec(0.0001),
        },
    ];

    let mut st = hub.state.write();
    st.hl_perp_states.insert(address, Ok(perp_state));
    st.hl_spot_states.insert(address, Ok(spot_state));
    st.hl_vault_equities.insert(address, Ok(vaults));
    st.hl_portfolios.insert(address, Ok(portfolio));
    st.hl_user_fills.insert(address, Ok(fills));
    st.hl_user_ledger.insert(address, Ok(ledger));
    st.hl_open_orders.insert(address, Ok(open_orders));
    st.hl_historical_orders
        .insert(address, Ok(historical_orders));
    st.hl_fundings.insert(address, Ok(fundings));
    st.hl_twap_fills.insert(address, Ok(twap_fills));
}

pub fn seed_10_wallets(
    hub: &InMemoryMarketHub,
    now_ms: i64,
    fills_per_wallet: usize,
) -> Vec<WalletEntry> {
    let mut entries = Vec::with_capacity(10);
    for idx in 0..10usize {
        let a = addr((idx + 1) as u8);
        let scale = 1.0 + idx as f64 * 0.25;
        seed_rich_wallet(hub, a, now_ms, fills_per_wallet, scale);
        entries.push(WalletEntry {
            address: a,
            alias: format_smolstr!("Whale {}", idx + 1),
            note: format_smolstr!("Desk #{idx}"),
            tags: if idx % 2 == 0 {
                vec![SmolStr::new_static("whale"), SmolStr::new_static("vip")]
            } else {
                vec![SmolStr::new_static("desk")]
            },
            color_index: (idx % 9) as u8,
            alerts_enabled: true,
        });
    }
    entries
}

pub fn make_test_audio_hub() -> Arc<AudioHub> {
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
    Arc::new(
        AudioHub::new(
            Arc::new(MemoryAudioBackend::default()),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn make_wallet_harness(
    hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualWalletClock>,
    audio: Arc<AudioHub>,
    config: HyperliquidWalletConfig,
    size: (f32, f32),
    follow_group: Option<FollowGroup>,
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
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("HyperliquidWalletTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let hub_clone = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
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
    );
    harness.pump_frame(16.6);
    harness
}

pub fn widget_ref(h: &WidgetHarness) -> &HyperliquidWalletWidget {
    h.manager
        .stage()
        .pane_widget_ref::<HyperliquidWalletWidget>(&h.primary_pane)
        .expect("hyperliquid_wallet widget")
}

pub fn widget_mut(h: &mut WidgetHarness) -> &mut HyperliquidWalletWidget {
    let pane = h.primary_pane.clone();
    h.manager
        .stage_mut()
        .pane_widget_mut::<HyperliquidWalletWidget>(&pane)
        .expect("hyperliquid_wallet widget")
}

pub fn wait_until_wallets_loaded(h: &mut WidgetHarness, addresses: &[EvmAddress]) {
    let targets = addresses.to_vec();
    h.pump_until(Duration::from_secs(4), |harness| {
        let w = widget_ref(harness);
        targets.iter().all(|a| {
            w.engine()
                .wallets
                .get(a)
                .is_some_and(|st| st.initial_loaded)
        })
    });
    h.pump_until_idle(60);
}

pub fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

pub fn click_exact_text(h: &mut WidgetHarness, exact: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some(exact))
        .unwrap_or_else(|| panic!("exact visible text {exact:?} not found"));
    h.click(node.x + node.width * 0.5, node.y + node.height * 0.5);
}

pub fn find_chart_box_by_title(h: &WidgetHarness, title_needle: &str) -> NodeId {
    let nodes = h.dom_nodes();
    let title = nodes
        .iter()
        .find(|n| n.visible && n.text.as_deref().is_some_and(|t| t.contains(title_needle)))
        .unwrap_or_else(|| panic!("title node containing {title_needle:?} not found"));
    let card = h
        .window()
        .parent(title.id)
        .and_then(|hdr| h.window().parent(hdr).or(Some(hdr)))
        .expect("card ancestor");
    if nodes
        .iter()
        .any(|n| n.visible && n.parent == Some(card) && n.kind == "Chart")
    {
        card
    } else {
        let mut cur = title.id;
        let mut found = None;
        for _ in 0..4 {
            let Some(p) = h.window().parent(cur) else {
                break;
            };
            if let Some(chart_node) = nodes
                .iter()
                .find(|n| n.visible && n.kind == "Chart" && is_descendant(h.window(), n.id, p))
            {
                found = h.window().parent(chart_node.id);
                break;
            }
            cur = p;
        }
        found.unwrap_or_else(|| panic!("chart box under {title_needle:?} not found"))
    }
}

pub fn push_fast_prices(hub: &InMemoryMarketHub, prices: &[(&ListingKey, f64)]) {
    let contexts: Vec<HyperliquidAssetContext> = prices
        .iter()
        .map(|(listing, px_val)| HyperliquidAssetContext {
            listing: (*listing).clone(),
            mark_price: Some(dec(*px_val)),
            mid_price: Some(dec(*px_val)),
        })
        .collect();
    let update = HyperliquidWalletUpdate::FastAssetContexts {
        contexts: Arc::from(contexts),
    };
    let st = hub.state.read();
    for prod in &st.hl_fast_ctx_producers {
        let _ = prod.try_push(update.clone());
    }
}

pub fn right_click_at(h: &mut WidgetHarness, x: f32, y: f32) {
    let pos = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
}
