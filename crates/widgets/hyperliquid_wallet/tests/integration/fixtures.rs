use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::{Decimal, parse_decimal},
    download::BoxFuture,
    stream::DataStream,
    time::UnixMillis,
};
use market_model::{
    error::{MarketError, VenueLoadState},
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidBorrowLendAmount, HyperliquidBorrowLendHealth,
        HyperliquidBorrowLendTokenState, HyperliquidBorrowLendUserState, HyperliquidDelegation,
        HyperliquidDelegatorReward, HyperliquidDelegatorRewardSource, HyperliquidDelegatorSummary,
        HyperliquidDexClearinghouseState, HyperliquidFillDirection, HyperliquidFillLiquidation,
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerDetail,
        HyperliquidLedgerEvent, HyperliquidLeverage, HyperliquidLiquidationMethod,
        HyperliquidMarginMode, HyperliquidMarginSummary, HyperliquidOpenOrder,
        HyperliquidOrderKind, HyperliquidPage, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidPortfolioPeriod,
        HyperliquidPortfolioPoint, HyperliquidPortfolioSeries, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidSubAccount, HyperliquidTimeInForce,
        HyperliquidTransferDirection, HyperliquidTwapHistoryEntry, HyperliquidTwapSliceFill,
        HyperliquidTwapState, HyperliquidTwapStatusKind, HyperliquidUserAbstraction,
        HyperliquidUserFees, HyperliquidUserFill, HyperliquidUserRole, HyperliquidVaultDetails,
        HyperliquidVaultEquity, HyperliquidVaultRelationship, HyperliquidWalletUpdate,
    },
    instrument::{CatalogSnapshot, ListingKey},
    market::{
        Adjustment, Candle, CandleQuery, EquitySnapshot, ForceOrder, LongShortRatioPoint,
        MarketTrade, OpenInterestPoint, OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot,
        PositionSide, StatsQuery, TakerVolumePoint, Ticker, TimeFrame, TradeSide,
    },
    memory::InMemoryMarketHub,
    ports::{CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsPage, PredictionEventsQuery,
        PredictionLegRef, PredictionOrderBook, PredictionOrderBookUpdate, PredictionRange,
        PredictionSeries, PredictionTrade,
    },
    venue::{
        CapabilitySet, HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use platform_audio::api::{AudioOutputBackend, MemoryAudioBackend};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::Window,
    color::Color,
    event::{InputKind, Modifiers, PointerButton},
    headless::{
        DomDumpNode, HeadlessBackend, dump_dom_nodes, effective_opacity, node_effective_screen_rect,
    },
    math::{LogicalPoint, LogicalSize, px},
    tree::NodeId,
};
use widget::{
    headless::harness::WidgetHarness,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_hyperliquid_wallet::{
    address_book::{BundleDraft, HyperliquidAddressBookStore, WalletDraft, WalletStreamMode},
    clock::{ManualWalletClock, WalletClock},
    config::{HistoryWindow, HyperliquidWalletConfig},
    coordinator::{CoordinatorConfig, CoordinatorSources, HyperliquidWalletCoordinator},
    sound::HYPERLIQUID_WALLET_SOUND_CUES,
    widget::{HyperliquidWalletWidget, WIDGET_ID},
};

pub const BASE_NOW_MS: i64 = 1_750_000_000_000;
pub const HIP3_XYZ_SCOPE: &str = "xyz";

pub const SHARED_COINS: [&str; 20] = [
    "BTC", "ETH", "SOL", "HYPE", "ARB", "DOGE", "AVAX", "SUI", "LINK", "OP", "AAVE", "TIA", "WIF",
    "PEPE", "NEAR", "APT", "INJ", "SEI", "PENDLE", "ENA",
];

pub fn addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[0] = 0xa1;
    b[1] = 0xb2;
    b[18] = n.wrapping_mul(7);
    b[19] = n;
    EvmAddress::from_bytes(b)
}

pub fn sub_addr(master_idx: u8, sub_idx: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[0] = 0x5b;
    b[17] = master_idx;
    b[18] = 0xee;
    b[19] = sub_idx;
    EvmAddress::from_bytes(b)
}

pub fn vault_addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[0] = 0xfa;
    b[1] = 0x01;
    b[19] = n;
    EvmAddress::from_bytes(b)
}

pub fn tx_hash(n: u64) -> EvmTxHash {
    let mut b = [0u8; 32];
    b[0] = 0xde;
    b[1] = 0xad;
    b[24..32].copy_from_slice(&n.to_be_bytes());
    EvmTxHash::from_bytes(b)
}

pub fn dec(v: f64) -> Decimal {
    parse_decimal(&format!("{v:.6}")).expect("valid decimal")
}

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("valid unix millis")
}

pub fn core_perp_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
}

pub fn core_spot_route() -> VenueRoute {
    VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT)
}

pub fn hip3_xyz_route() -> VenueRoute {
    VenueRoute::new(VenueId::Hyperliquid, HIP3_XYZ_SCOPE)
}

pub fn perp_listing(coin: &str) -> ListingKey {
    ListingKey::new(core_perp_route(), format_smolstr!("{coin}/USDC:USDC"))
}

pub fn hip3_listing(coin: &str) -> ListingKey {
    ListingKey::new(hip3_xyz_route(), format_smolstr!("xyz:{coin}/USDH:USDH"))
}

pub fn spot_listing(asset: &str) -> ListingKey {
    ListingKey::new(core_spot_route(), format_smolstr!("{asset}/USDC"))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HubRpcCounts {
    pub perp_state: u64,
    pub spot_state: u64,
    pub open_orders: u64,
    pub historical_orders: u64,
    pub user_fills_by_time: u64,
    pub user_funding: u64,
    pub user_ledger: u64,
    pub vault_equities: u64,
    pub user_role: u64,
}

pub struct CountingMarketHub {
    pub inner: InMemoryMarketHub,
    perp_state_rpcs: AtomicU64,
    spot_state_rpcs: AtomicU64,
    open_orders_rpcs: AtomicU64,
    historical_orders_rpcs: AtomicU64,
    fills_by_time_rpcs: AtomicU64,
    funding_rpcs: AtomicU64,
    ledger_rpcs: AtomicU64,
    vault_equities_rpcs: AtomicU64,
    user_role_rpcs: AtomicU64,
}

impl CountingMarketHub {
    pub fn new(loaded: bool) -> Arc<Self> {
        let inner = InMemoryMarketHub::new();
        inner.set_venue_state(
            VenueId::Hyperliquid,
            if loaded {
                VenueLoadState::Loaded
            } else {
                VenueLoadState::Unloaded
            },
        );
        inner.set_catalog(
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
                ScopeDescriptor {
                    route: hip3_xyz_route(),
                    capabilities: CapabilitySet::ALL,
                    has_catalog: true,
                },
            ],
            Vec::new(),
        );
        Arc::new(Self {
            inner,
            perp_state_rpcs: AtomicU64::new(0),
            spot_state_rpcs: AtomicU64::new(0),
            open_orders_rpcs: AtomicU64::new(0),
            historical_orders_rpcs: AtomicU64::new(0),
            fills_by_time_rpcs: AtomicU64::new(0),
            funding_rpcs: AtomicU64::new(0),
            ledger_rpcs: AtomicU64::new(0),
            vault_equities_rpcs: AtomicU64::new(0),
            user_role_rpcs: AtomicU64::new(0),
        })
    }

    pub fn rpc_counts(&self) -> HubRpcCounts {
        HubRpcCounts {
            perp_state: self.perp_state_rpcs.load(Ordering::Acquire),
            spot_state: self.spot_state_rpcs.load(Ordering::Acquire),
            open_orders: self.open_orders_rpcs.load(Ordering::Acquire),
            historical_orders: self.historical_orders_rpcs.load(Ordering::Acquire),
            user_fills_by_time: self.fills_by_time_rpcs.load(Ordering::Acquire),
            user_funding: self.funding_rpcs.load(Ordering::Acquire),
            user_ledger: self.ledger_rpcs.load(Ordering::Acquire),
            vault_equities: self.vault_equities_rpcs.load(Ordering::Acquire),
            user_role: self.user_role_rpcs.load(Ordering::Acquire),
        }
    }

    pub fn sources(self: &Arc<Self>) -> CoordinatorSources {
        CoordinatorSources {
            wallet_source: Some(Arc::clone(self) as Arc<dyn HyperliquidWalletSource>),
            market_source: Some(Arc::clone(self) as Arc<dyn MarketDataSource>),
            catalog: Some(Arc::clone(self) as Arc<dyn CatalogReader>),
            venue_directory: Some(Arc::clone(self) as Arc<dyn VenueDirectory>),
        }
    }
}

impl VenueDirectory for CountingMarketHub {
    fn venues(&self) -> Vec<VenueId> {
        self.inner.venues()
    }

    fn venue_state(&self, venue: VenueId) -> VenueLoadState {
        self.inner.venue_state(venue)
    }

    fn subscribe_states(&self) -> watch::Receiver<Arc<[(VenueId, VenueLoadState)]>> {
        self.inner.subscribe_states()
    }

    fn needs_credentials(&self, venue: VenueId) -> bool {
        self.inner.needs_credentials(venue)
    }

    fn load(&self, venue: VenueId) -> BoxFuture<'_, Result<(), MarketError>> {
        self.inner.load(venue)
    }

    fn cancel_load(&self, venue: VenueId) {
        self.inner.cancel_load(venue)
    }

    fn disconnect(&self, venue: VenueId) -> BoxFuture<'_, ()> {
        self.inner.disconnect(venue)
    }

    fn probe_idle_venues(&self) {
        self.inner.probe_idle_venues()
    }
}

impl CatalogReader for CountingMarketHub {
    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner.snapshot()
    }

    fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.inner.subscribe_generation()
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        self.inner.supported_timeframes(route)
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        self.inner.supported_adjustments(route)
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        self.inner.order_book_depth(route)
    }
}

impl MarketDataSource for CountingMarketHub {
    fn candles(&self, query: CandleQuery) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.inner.candles(query)
    }

    fn subscribe_candles(
        &self,
        listing: ListingKey,
        timeframe: TimeFrame,
        adjustment: Adjustment,
    ) -> BoxFuture<'_, Result<DataStream<Candle>, MarketError>> {
        self.inner.subscribe_candles(listing, timeframe, adjustment)
    }

    fn order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<OrderBookSnapshot, MarketError>> {
        self.inner.order_book(listing, depth)
    }

    fn subscribe_order_book(
        &self,
        listing: ListingKey,
        depth: u16,
    ) -> BoxFuture<'_, Result<DataStream<OrderBookUpdate>, MarketError>> {
        self.inner.subscribe_order_book(listing, depth)
    }

    fn trades(
        &self,
        listing: ListingKey,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<MarketTrade>, MarketError>> {
        self.inner.trades(listing, limit)
    }

    fn subscribe_trades(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<MarketTrade>, MarketError>> {
        self.inner.subscribe_trades(listing)
    }

    fn subscribe_force_orders(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<DataStream<ForceOrder>, MarketError>> {
        self.inner.subscribe_force_orders(route)
    }

    fn ticker(&self, listing: ListingKey) -> BoxFuture<'_, Result<Ticker, MarketError>> {
        self.inner.ticker(listing)
    }

    fn all_tickers(&self, route: VenueRoute) -> BoxFuture<'_, Result<Vec<Ticker>, MarketError>> {
        self.inner.all_tickers(route)
    }

    fn all_perp_snapshots(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<PerpMarketSnapshot>, MarketError>> {
        self.inner.all_perp_snapshots(route)
    }

    fn batch_equity_snapshots(
        &self,
        listings: Vec<ListingKey>,
    ) -> BoxFuture<'_, Result<Vec<EquitySnapshot>, MarketError>> {
        self.inner.batch_equity_snapshots(listings)
    }

    fn subscribe_ticker(
        &self,
        listing: ListingKey,
    ) -> BoxFuture<'_, Result<DataStream<Ticker>, MarketError>> {
        self.inner.subscribe_ticker(listing)
    }

    fn open_interest(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<OpenInterestPoint>, MarketError>> {
        self.inner.open_interest(query)
    }

    fn top_trader_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_account_ratio(query)
    }

    fn top_trader_position_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.top_trader_position_ratio(query)
    }

    fn long_short_account_ratio(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<LongShortRatioPoint>, MarketError>> {
        self.inner.long_short_account_ratio(query)
    }

    fn taker_volume(
        &self,
        query: StatsQuery,
    ) -> BoxFuture<'_, Result<Vec<TakerVolumePoint>, MarketError>> {
        self.inner.taker_volume(query)
    }

    fn prediction_events(
        &self,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'_, Result<PredictionEventsPage, MarketError>> {
        self.inner.prediction_events(query)
    }

    fn prediction_event(
        &self,
        event: PredictionEventRef,
    ) -> BoxFuture<'_, Result<PredictionEventDetail, MarketError>> {
        self.inner.prediction_event(event)
    }

    fn prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'_, Result<Vec<PredictionSeries>, MarketError>> {
        self.inner.prediction_series(event, legs, range)
    }

    fn subscribe_prediction_series(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        self.inner.subscribe_prediction_series(event, legs)
    }

    fn prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<PredictionOrderBook, MarketError>> {
        self.inner.prediction_order_book(event, legs, leg)
    }

    fn subscribe_prediction_order_book(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        self.inner.subscribe_prediction_order_book(event, legs, leg)
    }

    fn prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<PredictionTrade>, MarketError>> {
        self.inner.prediction_trades(event, legs, leg, limit)
    }

    fn subscribe_prediction_trades(
        &self,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'_, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        self.inner.subscribe_prediction_trades(event, legs, leg)
    }
}

impl HyperliquidWalletSource for CountingMarketHub {
    fn spot_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidSpotState, MarketError>> {
        self.spot_state_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.spot_state(route, address)
    }

    fn perpetual_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPerpetualState, MarketError>> {
        self.perp_state_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.perpetual_state(route, address)
    }

    fn spot_pairs(
        &self,
        route: VenueRoute,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        self.inner.spot_pairs(route)
    }

    fn open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        self.open_orders_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.open_orders(routes, address)
    }

    fn historical_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>> {
        self.historical_orders_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.historical_orders(routes, address)
    }

    fn user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        self.inner.user_fills(routes, address, aggregate_by_time)
    }

    fn user_fills_by_time(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
        self.fills_by_time_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.user_fills_by_time(routes, address, start, end)
    }

    fn user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>> {
        self.ledger_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.user_ledger(routes, address, start, end)
    }

    fn user_portfolio(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidPortfolio, MarketError>> {
        self.inner.user_portfolio(routes, address)
    }

    fn user_funding(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'_, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>> {
        self.funding_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.user_funding(routes, address, start, end)
    }

    fn user_vault_equities(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        self.vault_equities_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.user_vault_equities(routes, address)
    }

    fn user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidTwapSliceFill>, MarketError>> {
        self.inner.user_twap_slice_fills(routes, address)
    }

    fn user_abstraction(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserAbstraction, MarketError>> {
        self.inner.user_abstraction(route, address)
    }

    fn borrow_lend_user_state(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidBorrowLendUserState, MarketError>> {
        self.inner.borrow_lend_user_state(route, address)
    }

    fn delegator_summary(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidDelegatorSummary, MarketError>> {
        self.inner.delegator_summary(route, address)
    }

    fn delegations(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegation>, MarketError>> {
        self.inner.delegations(route, address)
    }

    fn delegator_rewards(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidDelegatorReward>, MarketError>> {
        self.inner.delegator_rewards(route, address)
    }

    fn vault_details(
        &self,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'_, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>> {
        self.inner.vault_details(route, vault_address)
    }

    fn sub_accounts(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<Vec<HyperliquidSubAccount>, MarketError>> {
        self.inner.sub_accounts(routes, address)
    }

    fn user_role(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserRole, MarketError>> {
        self.user_role_rpcs.fetch_add(1, Ordering::AcqRel);
        self.inner.user_role(route, address)
    }

    fn user_fees(
        &self,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<HyperliquidUserFees, MarketError>> {
        self.inner.user_fees(route, address)
    }

    fn subscribe_clearinghouse_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_clearinghouse_state(routes, address)
    }

    fn subscribe_spot_state(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_spot_state(routes, address)
    }

    fn subscribe_open_orders(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_open_orders(routes, address)
    }

    fn subscribe_user_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_user_fills(routes, address)
    }

    fn subscribe_user_ledger(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_user_ledger(routes, address)
    }

    fn subscribe_user_fundings(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_user_fundings(routes, address)
    }

    fn subscribe_user_twap_slice_fills(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_user_twap_slice_fills(routes, address)
    }

    fn subscribe_twap_states(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_twap_states(routes, address)
    }

    fn subscribe_user_twap_history(
        &self,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_user_twap_history(routes, address)
    }

    fn subscribe_fast_contexts(
        &self,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'_, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        self.inner.subscribe_fast_contexts(routes)
    }
}

pub fn make_test_audio() -> Arc<AudioHub> {
    let backend = Arc::new(MemoryAudioBackend::default());
    let routes = HYPERLIQUID_WALLET_SOUND_CUES
        .iter()
        .map(|c| {
            (
                c.cue_id,
                CueRoute {
                    preset_idx: preset_index(c.default_preset).expect("valid preset"),
                    priority: c.priority,
                },
            )
        })
        .collect();
    Arc::new(
        AudioHub::new(
            backend as Arc<dyn AudioOutputBackend>,
            routes,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn seed_wallets_book(
    count: usize,
    permanent_ws: usize,
    with_bundles: bool,
) -> Arc<HyperliquidAddressBookStore> {
    let store = Arc::new(HyperliquidAddressBookStore::in_memory_empty());
    let count = count.min(50);
    for i in 1..=count {
        let idx = i as u8;
        let mut d = WalletDraft::new(addr(idx));
        d.alias = match i {
            1 => SmolStr::new_static("Alpha Whale"),
            2 => SmolStr::new_static("Unified PM"),
            3 => SmolStr::new_static("Agent Desk"),
            4 => SmolStr::new_static("Missing Role"),
            9 => SmolStr::new_static("Pinned Rest"),
            _ => format_smolstr!("Wallet {i:02}"),
        };
        d.note = format_smolstr!("Strategy desk #{i:02}");
        d.tags = match i % 4 {
            1 => vec![SmolStr::new_static("whale"), SmolStr::new_static("core")],
            2 => vec![SmolStr::new_static("fund")],
            3 => vec![SmolStr::new_static("mm")],
            _ => vec![SmolStr::new_static("defi")],
        };
        d.pinned = i == 1 || i == 9;
        d.stream_mode = Some(if i <= permanent_ws {
            WalletStreamMode::RealtimeWs
        } else {
            WalletStreamMode::RestPoll
        });
        d.color_slot = Some((i as u8) % 9);
        d.alerts_enabled = true;
        d.created_at_ms = BASE_NOW_MS - (i as i64) * 60_000;
        store.add_wallet(d).expect("seed wallet");
    }
    if with_bundles && count >= 6 {
        let b1_members: Vec<EvmAddress> = (1..=count.min(5)).map(|i| addr(i as u8)).collect();
        let core = store
            .create_bundle(BundleDraft {
                name: SmolStr::new_static("Core Whales"),
                color_slot: 0,
                members: b1_members,
                include_sub_accounts: true,
            })
            .expect("seed core bundle");
        store
            .set_bundle_pinned(&core.id, true)
            .expect("pin core bundle");
        let b2_members: Vec<EvmAddress> = (4..=count.min(12)).map(|i| addr(i as u8)).collect();
        store
            .create_bundle(BundleDraft {
                name: SmolStr::new_static("HIP-3 Desks"),
                color_slot: 2,
                members: b2_members,
                include_sub_accounts: false,
            })
            .expect("seed hip3 bundle");
        if count >= 20 {
            let b3_members: Vec<EvmAddress> = (13..=count.min(25)).map(|i| addr(i as u8)).collect();
            store
                .create_bundle(BundleDraft {
                    name: SmolStr::new_static("DeFi Vaults"),
                    color_slot: 4,
                    members: b3_members,
                    include_sub_accounts: false,
                })
                .expect("seed defi bundle");
        }
    }
    store
}

pub fn make_portfolio(now_ms: i64, base_equity: f64, point_count: usize) -> HyperliquidPortfolio {
    let n = point_count.max(12);
    let make_series = |period: HyperliquidPortfolioPeriod, span_ms: i64| {
        let mut av = Vec::with_capacity(n);
        let mut pnl = Vec::with_capacity(n);
        let step = (span_ms / (n as i64).max(1)).max(60_000);
        for i in 0..n {
            let t = ts(now_ms - ((n - 1 - i) as i64) * step);
            let frac = i as f64 / (n - 1) as f64;
            let wave = (frac * std::f64::consts::TAU * 1.5).sin() * base_equity * 0.08;
            let dip = if i > n / 3 && i < (n * 2) / 3 {
                -base_equity * 0.12
            } else {
                0.0
            };
            let eq = (base_equity * (1.0 + frac * 0.14) + wave + dip).max(1_000.0);
            let cp = eq - base_equity;
            av.push(HyperliquidPortfolioPoint {
                timestamp: t,
                value: dec(eq),
            });
            pnl.push(HyperliquidPortfolioPoint {
                timestamp: t,
                value: dec(cp),
            });
        }
        HyperliquidPortfolioSeries {
            period,
            account_value_history: av,
            pnl_history: pnl,
            volume: dec(base_equity * 4.5),
        }
    };
    HyperliquidPortfolio {
        periods: vec![
            make_series(HyperliquidPortfolioPeriod::Day, 86_400_000),
            make_series(HyperliquidPortfolioPeriod::Week, 7 * 86_400_000),
            make_series(HyperliquidPortfolioPeriod::Month, 30 * 86_400_000),
            make_series(HyperliquidPortfolioPeriod::AllTime, 90 * 86_400_000),
            make_series(HyperliquidPortfolioPeriod::PerpDay, 86_400_000),
            make_series(HyperliquidPortfolioPeriod::PerpWeek, 7 * 86_400_000),
            make_series(HyperliquidPortfolioPeriod::PerpMonth, 30 * 86_400_000),
            make_series(HyperliquidPortfolioPeriod::PerpAllTime, 90 * 86_400_000),
        ],
    }
}

pub fn make_perp_pos(
    listing: ListingKey,
    dex: Option<&str>,
    size: f64,
    side: PositionSide,
    entry: f64,
    mark: f64,
    liq: Option<f64>,
    lev: u32,
) -> HyperliquidPerpetualPosition {
    let signed = match side {
        PositionSide::Long => size,
        PositionSide::Short => -size,
    };
    let notional = size.abs() * mark;
    let upnl = signed * (mark - entry);
    let margin = (notional / f64::from(lev.max(1))).max(10.0);
    HyperliquidPerpetualPosition {
        listing,
        dex: dex.map(SmolStr::new),
        size: dec(size),
        side,
        entry_price: Some(dec(entry)),
        mark_price: Some(dec(mark)),
        liquidation_price: liq.map(dec),
        position_value: Some(dec(notional)),
        unrealized_pnl: dec(upnl),
        margin: Some(dec(margin)),
        funding_all_time: Some(dec(125.0)),
        funding_since_open: dec(-42.5),
        funding_since_change: Some(dec(-12.0)),
        leverage: Some(HyperliquidLeverage {
            mode: HyperliquidMarginMode::Cross,
            value: lev,
            raw_usd: Some(dec(margin)),
        }),
        return_on_equity: Some(dec(upnl / margin)),
        max_leverage: Some(50),
    }
}

pub fn seed_rich_wallets_hub(
    hub: &CountingMarketHub,
    wallet_count: usize,
    fills_for_w1: usize,
    now_ms: i64,
) {
    let mut st = hub.inner.state.write();

    let mut perp_snaps = Vec::new();
    for (ci, &coin) in SHARED_COINS.iter().enumerate() {
        let base_px = match ci {
            0 => 95_000.0,
            1 => 3_200.0,
            2 => 185.0,
            3 => 24.5,
            _ => 12.0 + (ci as f64) * 3.5,
        };
        perp_snaps.push(PerpMarketSnapshot {
            listing: perp_listing(coin),
            timestamp: ts(now_ms),
            open: dec(base_px * 0.99),
            high: Some(dec(base_px * 1.02)),
            low: Some(dec(base_px * 0.97)),
            last: dec(base_px),
            volume: dec(15_000_000.0),
            quote_volume: Some(dec(15_000_000.0 * base_px)),
            mark_price: Some(dec(base_px)),
            index_price: Some(dec(base_px)),
            funding_rate: Some(dec(0.00012)),
            funding_interval_hours: Some(1),
            next_funding_time: Some(ts(now_ms + 1_800_000)),
            open_interest: Some(dec(50_000.0)),
            open_interest_notional: Some(dec(50_000.0 * base_px)),
        });
    }
    st.all_perp_snapshots
        .insert(core_perp_route(), Ok(perp_snaps));
    st.all_perp_snapshots.insert(
        hip3_xyz_route(),
        Ok(vec![PerpMarketSnapshot {
            listing: hip3_listing("TSLA"),
            timestamp: ts(now_ms),
            open: dec(248.0),
            high: Some(dec(255.0)),
            low: Some(dec(244.0)),
            last: dec(250.0),
            volume: dec(420_000.0),
            quote_volume: Some(dec(105_000_000.0)),
            mark_price: Some(dec(250.0)),
            index_price: Some(dec(250.0)),
            funding_rate: Some(dec(0.0001)),
            funding_interval_hours: Some(1),
            next_funding_time: Some(ts(now_ms + 1_800_000)),
            open_interest: Some(dec(12_000.0)),
            open_interest_notional: Some(dec(3_000_000.0)),
        }]),
    );

    let hlp_vault = vault_addr(1);
    st.hl_vault_details.insert(
        hlp_vault,
        Ok(Some(Arc::new(HyperliquidVaultDetails {
            vault_address: hlp_vault,
            name: SmolStr::new_static("Hyperliquidity Provider (HLP)"),
            leader: addr(99),
            description: SmolStr::new_static("Protocol liquidity vault"),
            apr: dec(0.184),
            leader_fraction: dec(0.10),
            leader_commission: dec(0.10),
            max_distributable: dec(500_000.0),
            max_withdrawable: dec(250_000.0),
            tvl: Some(dec(45_000_000.0)),
            follower_count: 1420,
            is_closed: false,
            allow_deposits: true,
            always_close_on_withdraw: false,
            relationship: HyperliquidVaultRelationship::Normal,
        }))),
    );

    for i in 1..=wallet_count.min(50) {
        let a = addr(i as u8);
        if i == 1 {
            let core_positions = vec![
                make_perp_pos(
                    perp_listing("BTC"),
                    None,
                    2.5,
                    PositionSide::Long,
                    90_000.0,
                    95_000.0,
                    Some(91_800.0),
                    20,
                ),
                make_perp_pos(
                    perp_listing("ETH"),
                    None,
                    40.0,
                    PositionSide::Short,
                    3_350.0,
                    3_200.0,
                    Some(3_560.0),
                    10,
                ),
                make_perp_pos(
                    perp_listing("SOL"),
                    None,
                    300.0,
                    PositionSide::Long,
                    175.0,
                    185.0,
                    Some(120.0),
                    5,
                ),
            ];
            let hip3_positions = vec![make_perp_pos(
                hip3_listing("TSLA"),
                Some(HIP3_XYZ_SCOPE),
                120.0,
                PositionSide::Long,
                240.0,
                250.0,
                Some(190.0),
                5,
            )];
            st.hl_perp_states.insert(
                a,
                Ok(HyperliquidPerpetualState {
                    collateral_token_index: 0,
                    collateral_token: SmolStr::new_static("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: dec(250_000.0),
                        total_ntl_pos: dec(421_000.0),
                        total_raw_usd: dec(120_000.0),
                        total_margin_used: dec(48_000.0),
                    },
                    cross_margin_summary: HyperliquidMarginSummary {
                        account_value: dec(250_000.0),
                        total_ntl_pos: dec(421_000.0),
                        total_raw_usd: dec(120_000.0),
                        total_margin_used: dec(48_000.0),
                    },
                    cross_maintenance_margin_used: dec(14_000.0),
                    withdrawable: dec(180_000.0),
                    positions: core_positions,
                    dex_states: vec![HyperliquidDexClearinghouseState {
                        dex: SmolStr::new_static(HIP3_XYZ_SCOPE),
                        collateral_token_index: 2,
                        collateral_token: SmolStr::new_static("USDH"),
                        margin_summary: HyperliquidMarginSummary {
                            account_value: dec(25_000.0),
                            total_ntl_pos: dec(30_000.0),
                            total_raw_usd: dec(20_000.0),
                            total_margin_used: dec(6_000.0),
                        },
                        cross_margin_summary: HyperliquidMarginSummary::default(),
                        cross_maintenance_margin_used: dec(1_500.0),
                        withdrawable: dec(19_000.0),
                        positions: hip3_positions,
                    }],
                }),
            );
            st.hl_spot_states.insert(
                a,
                Ok(HyperliquidSpotState {
                    balances: vec![
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("USDC"),
                            token_index: Some(0),
                            total: dec(40_000.0),
                            hold: dec(1_000.0),
                            entry_ntl: None,
                        },
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("HYPE"),
                            token_index: Some(150),
                            total: dec(1_000.0),
                            hold: Decimal::ZERO,
                            entry_ntl: Some(dec(20_000.0)),
                        },
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("DUST1"),
                            token_index: Some(151),
                            total: dec(0.40),
                            hold: Decimal::ZERO,
                            entry_ntl: None,
                        },
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("DUST5"),
                            token_index: Some(152),
                            total: dec(4.50),
                            hold: Decimal::ZERO,
                            entry_ntl: None,
                        },
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("DUST50"),
                            token_index: Some(153),
                            total: dec(45.0),
                            hold: Decimal::ZERO,
                            entry_ntl: None,
                        },
                        HyperliquidSpotBalance {
                            asset: SmolStr::new_static("ETH"),
                            token_index: Some(154),
                            total: dec(0.25),
                            hold: Decimal::ZERO,
                            entry_ntl: Some(dec(700.0)),
                        },
                    ],
                    portfolio_margin_enabled: false,
                    portfolio_margin_ratio: None,
                    available_after_maintenance: Vec::new(),
                }),
            );
            st.hl_user_abstractions
                .insert(a, Ok(HyperliquidUserAbstraction::Default));
            st.hl_vault_equities.insert(
                a,
                Ok(vec![HyperliquidVaultEquity {
                    vault_address: hlp_vault,
                    equity: dec(35_000.0),
                    locked_until: Some(ts(now_ms + 3 * 86_400_000)),
                }]),
            );
            st.hl_delegator_summaries.insert(
                a,
                Ok(HyperliquidDelegatorSummary {
                    delegated: dec(2_000.0),
                    undelegated: dec(100.0),
                    total_pending_withdrawal: dec(250.0),
                    pending_withdrawals_count: 1,
                }),
            );
            st.hl_delegations.insert(
                a,
                Ok(vec![HyperliquidDelegation {
                    validator: addr(88),
                    amount: dec(2_000.0),
                    locked_until: ts(now_ms + 2 * 86_400_000),
                }]),
            );
            st.hl_delegator_rewards.insert(
                a,
                Ok(vec![HyperliquidDelegatorReward {
                    timestamp: ts(now_ms - 86_400_000),
                    source: HyperliquidDelegatorRewardSource::Delegation,
                    total_amount: dec(18.5),
                }]),
            );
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
                            positions: vec![make_perp_pos(
                                perp_listing("ARB"),
                                None,
                                5_000.0,
                                PositionSide::Long,
                                1.10,
                                1.25,
                                Some(0.85),
                                5,
                            )],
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
            st.hl_open_orders.insert(
                a,
                Ok(vec![
                    HyperliquidOpenOrder {
                        listing: perp_listing("BTC"),
                        dex: None,
                        order_id: 1001,
                        side: TradeSide::Buy,
                        quantity: dec(0.4),
                        orig_quantity: Some(dec(1.0)),
                        price: dec(92_500.0),
                        kind: HyperliquidOrderKind::Limit,
                        tif: Some(HyperliquidTimeInForce::Gtc),
                        trigger_condition: None,
                        cloid: None,
                        reduce_only: false,
                        is_trigger: false,
                        is_position_tpsl: false,
                        timestamp: ts(now_ms - 3_600_000),
                        children: Vec::new(),
                    },
                    HyperliquidOpenOrder {
                        listing: perp_listing("ETH"),
                        dex: None,
                        order_id: 1002,
                        side: TradeSide::Buy,
                        quantity: dec(20.0),
                        orig_quantity: Some(dec(20.0)),
                        price: dec(3_050.0),
                        kind: HyperliquidOrderKind::TakeProfitMarket {
                            trigger_price: dec(3_050.0),
                        },
                        tif: Some(HyperliquidTimeInForce::Ioc),
                        trigger_condition: Some(SmolStr::new_static("Mark <= 3050")),
                        cloid: None,
                        reduce_only: true,
                        is_trigger: true,
                        is_position_tpsl: true,
                        timestamp: ts(now_ms - 1_800_000),
                        children: Vec::new(),
                    },
                ]),
            );
            st.hl_historical_orders.insert(
                a,
                Ok(HyperliquidPage {
                    items: vec![HyperliquidHistoricalOrder {
                        listing: perp_listing("SOL"),
                        order_id: 9001,
                        side: TradeSide::Buy,
                        quantity: dec(50.0),
                        price: dec(180.0),
                        kind: HyperliquidOrderKind::Limit,
                        tif: Some(HyperliquidTimeInForce::Gtc),
                        trigger_condition: None,
                        cloid: None,
                        reduce_only: false,
                        status: SmolStr::new_static("filled"),
                        timestamp: ts(now_ms - 7_200_000),
                    }],
                    truncated: true,
                }),
            );
            st.hl_twap_fills.insert(
                a,
                Ok(vec![HyperliquidTwapSliceFill {
                    twap_id: 501,
                    fill: HyperliquidUserFill {
                        address: a,
                        listing: perp_listing("BTC"),
                        tid: 500_001,
                        oid: 500_001,
                        hash: Some(tx_hash(500_001)),
                        timestamp: ts(now_ms - 600_000),
                        side: TradeSide::Buy,
                        quantity: dec(0.25),
                        price: dec(94_800.0),
                        start_position: dec(2.25),
                        closed_pnl: Decimal::ZERO,
                        fee: dec(8.0),
                        fee_token: SmolStr::new_static("USDC"),
                        builder_fee: None,
                        twap_id: Some(501),
                        crossed: true,
                        liquidation: None,
                        direction: Some(HyperliquidFillDirection::OpenLong),
                    },
                }]),
            );
            let mut fills = Vec::with_capacity(fills_for_w1.max(12));
            let fill_coins = ["BTC", "ETH", "SOL", "HYPE", "ARB", "DOGE"];
            for f_i in 0..fills_for_w1.max(12) {
                let coin = fill_coins[f_i % fill_coins.len()];
                let day_off = ((f_i % 14) as i64) * 86_400_000 + ((f_i % 24) as i64) * 1_800_000;
                let is_flip = f_i == 1;
                let closed_pnl = if f_i % 3 == 0 {
                    -320.0 - (f_i % 5) as f64 * 45.0
                } else {
                    850.0 + (f_i % 7) as f64 * 110.0
                };
                let (side, start_pos, dir) = if is_flip {
                    (
                        TradeSide::Sell,
                        dec(1.0),
                        Some(HyperliquidFillDirection::LongToShort),
                    )
                } else if f_i % 2 == 0 {
                    (
                        TradeSide::Sell,
                        dec(2.0),
                        Some(HyperliquidFillDirection::CloseLong),
                    )
                } else {
                    (
                        TradeSide::Buy,
                        dec(-2.0),
                        Some(HyperliquidFillDirection::CloseShort),
                    )
                };
                let px_val = match coin {
                    "BTC" => 94_500.0,
                    "ETH" => 3_180.0,
                    "SOL" => 182.0,
                    "HYPE" => 24.0,
                    _ => 15.0,
                };
                fills.push(HyperliquidUserFill {
                    address: a,
                    listing: perp_listing(coin),
                    tid: 10_000 + f_i as u64,
                    oid: 20_000 + f_i as u64,
                    hash: Some(tx_hash(10_000 + f_i as u64)),
                    timestamp: ts(now_ms - day_off),
                    side,
                    quantity: dec(if is_flip { 2.0 } else { 0.5 }),
                    price: dec(px_val),
                    start_position: start_pos,
                    closed_pnl: dec(closed_pnl),
                    fee: dec(12.5),
                    fee_token: SmolStr::new_static("USDC"),
                    builder_fee: None,
                    twap_id: None,
                    crossed: true,
                    liquidation: None,
                    direction: dir,
                });
            }
            st.hl_user_fills.insert(
                a,
                Ok(HyperliquidPage {
                    items: fills,
                    truncated: false,
                }),
            );
            let mut fundings = Vec::new();
            for d in 0..10i64 {
                fundings.push(HyperliquidFundingEvent {
                    address: a,
                    listing: perp_listing(if d % 2 == 0 { "BTC" } else { "ETH" }),
                    timestamp: ts(now_ms - d * 86_400_000 - 3_600_000),
                    hash: Some(tx_hash(30_000 + d as u64)),
                    usdc: dec(if d % 2 == 0 { -65.0 } else { 42.0 }),
                    position_size: dec(2.0),
                    funding_rate: dec(0.0001),
                });
            }
            st.hl_fundings.insert(
                a,
                Ok(HyperliquidPage {
                    items: fundings,
                    truncated: false,
                }),
            );
            st.hl_user_ledger.insert(
                a,
                Ok(HyperliquidPage {
                    items: vec![
                        HyperliquidLedgerEvent {
                            address: a,
                            hash: Some(tx_hash(40_001)),
                            kind: SmolStr::new_static("deposit"),
                            asset: Some(SmolStr::new_static("USDC")),
                            amount: Some(dec(50_000.0)),
                            value: Some(dec(50_000.0)),
                            transfer_direction: Some(HyperliquidTransferDirection::Incoming),
                            timestamp: ts(now_ms - 5 * 86_400_000),
                            detail: Some(HyperliquidLedgerDetail::Transfer {
                                source: Some(addr(90)),
                                destination: Some(a),
                                fee: None,
                            }),
                        },
                        HyperliquidLedgerEvent {
                            address: a,
                            hash: Some(tx_hash(40_002)),
                            kind: SmolStr::new_static("withdraw"),
                            asset: Some(SmolStr::new_static("USDC")),
                            amount: Some(dec(12_000.0)),
                            value: Some(dec(12_000.0)),
                            transfer_direction: Some(HyperliquidTransferDirection::Outgoing),
                            timestamp: ts(now_ms - 2 * 86_400_000),
                            detail: Some(HyperliquidLedgerDetail::Transfer {
                                source: Some(a),
                                destination: Some(addr(91)),
                                fee: Some(dec(1.0)),
                            }),
                        },
                    ],
                    truncated: false,
                }),
            );
            st.hl_portfolios
                .insert(a, Ok(make_portfolio(now_ms, 310_000.0, 96)));
            st.hl_user_roles.insert(a, Ok(HyperliquidUserRole::User));
            st.hl_user_fees.insert(
                a,
                Ok(HyperliquidUserFees {
                    user_cross_rate: dec(0.00035),
                    user_add_rate: dec(0.00010),
                    user_spot_cross_rate: dec(0.00040),
                    user_spot_add_rate: dec(0.00015),
                    active_referral_discount: Decimal::ZERO,
                    active_staking_discount: None,
                    staking_link: None,
                    volume_14d: dec(12_500_000.0),
                    maker_volume_14d: dec(4_200_000.0),
                    vip_tier: 2,
                    daily_user_volume: Vec::new(),
                }),
            );
        } else if i == 2 {
            st.hl_user_abstractions
                .insert(a, Ok(HyperliquidUserAbstraction::UnifiedAccount));
            st.hl_perp_states.insert(
                a,
                Ok(HyperliquidPerpetualState {
                    collateral_token: SmolStr::new_static("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: dec(102_000.0),
                        total_ntl_pos: dec(95_000.0),
                        total_raw_usd: dec(100_000.0),
                        total_margin_used: dec(15_000.0),
                    },
                    withdrawable: dec(80_000.0),
                    positions: vec![make_perp_pos(
                        perp_listing("BTC"),
                        None,
                        1.0,
                        PositionSide::Long,
                        93_000.0,
                        95_000.0,
                        Some(72_000.0),
                        5,
                    )],
                    ..HyperliquidPerpetualState::default()
                }),
            );
            st.hl_spot_states.insert(
                a,
                Ok(HyperliquidSpotState {
                    balances: vec![HyperliquidSpotBalance {
                        asset: SmolStr::new_static("USDC"),
                        token_index: Some(0),
                        total: dec(100_000.0),
                        hold: Decimal::ZERO,
                        entry_ntl: None,
                    }],
                    portfolio_margin_enabled: true,
                    portfolio_margin_ratio: Some(dec(0.32)),
                    available_after_maintenance: Vec::new(),
                }),
            );
            st.hl_borrow_lend_states.insert(
                a,
                Ok(HyperliquidBorrowLendUserState {
                    tokens: vec![
                        HyperliquidBorrowLendTokenState {
                            token_index: 0,
                            asset: SmolStr::new_static("USDC"),
                            supply: HyperliquidBorrowLendAmount {
                                basis: dec(100_000.0),
                                value: dec(100_000.0),
                            },
                            borrow: HyperliquidBorrowLendAmount::default(),
                        },
                        HyperliquidBorrowLendTokenState {
                            token_index: 1,
                            asset: SmolStr::new_static("ETH"),
                            supply: HyperliquidBorrowLendAmount::default(),
                            borrow: HyperliquidBorrowLendAmount {
                                basis: dec(7.5),
                                value: dec(7.8125),
                            },
                        },
                    ],
                    health: HyperliquidBorrowLendHealth::Healthy,
                    health_factor: Some(dec(2.6)),
                }),
            );
            st.hl_user_roles.insert(a, Ok(HyperliquidUserRole::User));
            st.hl_portfolios
                .insert(a, Ok(make_portfolio(now_ms, 80_000.0, 48)));
        } else {
            let coin_a = SHARED_COINS[i % SHARED_COINS.len()];
            let coin_b = SHARED_COINS[(i + 3) % SHARED_COINS.len()];
            let px_a = if coin_a == "BTC" {
                95_000.0
            } else if coin_a == "ETH" {
                3_200.0
            } else {
                120.0
            };
            let px_b = if coin_b == "SOL" { 185.0 } else { 45.0 };
            let eq = 15_000.0 + (i as f64) * 3_500.0;
            st.hl_perp_states.insert(
                a,
                Ok(HyperliquidPerpetualState {
                    collateral_token: SmolStr::new_static("USDC"),
                    margin_summary: HyperliquidMarginSummary {
                        account_value: dec(eq),
                        total_ntl_pos: dec(eq * 1.4),
                        total_raw_usd: dec(eq),
                        total_margin_used: dec(eq * 0.28),
                    },
                    withdrawable: dec(eq * 0.72),
                    positions: vec![
                        make_perp_pos(
                            perp_listing(coin_a),
                            None,
                            (eq * 0.5 / px_a).max(0.05),
                            if i % 2 == 0 {
                                PositionSide::Long
                            } else {
                                PositionSide::Short
                            },
                            px_a * 0.98,
                            px_a,
                            Some(if i % 2 == 0 { px_a * 0.7 } else { px_a * 1.3 }),
                            5,
                        ),
                        make_perp_pos(
                            perp_listing(coin_b),
                            None,
                            (eq * 0.3 / px_b).max(1.0),
                            PositionSide::Long,
                            px_b * 1.02,
                            px_b,
                            Some(px_b * 0.72),
                            3,
                        ),
                    ],
                    ..HyperliquidPerpetualState::default()
                }),
            );
            st.hl_spot_states.insert(
                a,
                Ok(HyperliquidSpotState {
                    balances: vec![HyperliquidSpotBalance {
                        asset: SmolStr::new_static("USDC"),
                        token_index: Some(0),
                        total: dec(5_000.0 + (i as f64) * 100.0),
                        hold: Decimal::ZERO,
                        entry_ntl: None,
                    }],
                    ..HyperliquidSpotState::default()
                }),
            );
            st.hl_user_roles.insert(
                a,
                Ok(match i {
                    3 => HyperliquidUserRole::Agent { user: addr(1) },
                    4 => HyperliquidUserRole::Missing,
                    _ => HyperliquidUserRole::User,
                }),
            );
            st.hl_portfolios
                .insert(a, Ok(make_portfolio(now_ms, eq, 32)));
        }
    }
}

pub fn make_active_twap_state(address: EvmAddress, now_ms: i64) -> HyperliquidTwapState {
    HyperliquidTwapState {
        twap_id: 501,
        listing: perp_listing("BTC"),
        dex: None,
        address,
        side: TradeSide::Buy,
        size: dec(4.0),
        executed_size: dec(1.5),
        executed_notional: dec(142_200.0),
        minutes: 60,
        reduce_only: false,
        randomize: true,
        timestamp: ts(now_ms - 1_200_000),
    }
}

pub fn make_twap_history_entry(
    address: EvmAddress,
    now_ms: i64,
    status: HyperliquidTwapStatusKind,
) -> HyperliquidTwapHistoryEntry {
    HyperliquidTwapHistoryEntry {
        timestamp: ts(now_ms),
        status,
        status_description: None,
        listing: perp_listing("SOL"),
        address,
        side: TradeSide::Sell,
        size: dec(200.0),
        executed_size: dec(200.0),
        executed_notional: dec(37_000.0),
        minutes: 30,
        reduce_only: false,
        randomize: false,
        started_at: ts(now_ms - 1_800_000),
    }
}

pub fn make_fast_ctxs(step: u64) -> Arc<[HyperliquidAssetContext]> {
    let bump = if step.is_multiple_of(2) { 1.008 } else { 0.992 };
    Arc::from([
        HyperliquidAssetContext {
            listing: perp_listing("BTC"),
            mark_price: Some(dec(95_000.0 * bump)),
            mid_price: Some(dec(95_000.0 * bump)),
        },
        HyperliquidAssetContext {
            listing: perp_listing("ETH"),
            mark_price: Some(dec(3_200.0 * bump)),
            mid_price: Some(dec(3_200.0 * bump)),
        },
        HyperliquidAssetContext {
            listing: perp_listing("SOL"),
            mark_price: Some(dec(185.0 * bump)),
            mid_price: Some(dec(185.0 * bump)),
        },
        HyperliquidAssetContext {
            listing: spot_listing("HYPE"),
            mark_price: Some(dec(24.5 * bump)),
            mid_price: Some(dec(24.5 * bump)),
        },
        HyperliquidAssetContext {
            listing: spot_listing("DUST1"),
            mark_price: Some(dec(1.0)),
            mid_price: Some(dec(1.0)),
        },
        HyperliquidAssetContext {
            listing: spot_listing("DUST5"),
            mark_price: Some(dec(1.0)),
            mid_price: Some(dec(1.0)),
        },
        HyperliquidAssetContext {
            listing: spot_listing("DUST50"),
            mark_price: Some(dec(1.0)),
            mid_price: Some(dec(1.0)),
        },
    ])
}

pub struct MountedWalletEnv {
    pub harness: WidgetHarness,
    pub hub: Arc<CountingMarketHub>,
    pub book: Arc<HyperliquidAddressBookStore>,
    pub coord: Arc<HyperliquidWalletCoordinator>,
    pub clock: Arc<ManualWalletClock>,
    pub audio: Arc<AudioHub>,
}

pub fn mount_wallet_env(
    config: HyperliquidWalletConfig,
    book: Arc<HyperliquidAddressBookStore>,
    hub: Arc<CountingMarketHub>,
    size: LogicalSize,
    follow_group: Option<FollowGroup>,
    coord_cfg: CoordinatorConfig,
) -> MountedWalletEnv {
    let clock = Arc::new(ManualWalletClock::new(BASE_NOW_MS));
    let audio = make_test_audio();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register hyperliquid wallet widget");
    let encoded = VersionedWidgetConfig::encode(&config).expect("encode config");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(encoded),
        },
        follow_group,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("HL"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let coord_cell: Arc<parking_lot::Mutex<Option<Arc<HyperliquidWalletCoordinator>>>> =
        Arc::new(parking_lot::Mutex::new(None));
    let coord_cell_cb = Arc::clone(&coord_cell);
    let hub_cb = Arc::clone(&hub);
    let book_cb = Arc::clone(&book);
    let clock_cb = Arc::clone(&clock);
    let audio_cb = Arc::clone(&audio);

    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        size,
        HeadlessBackend::Auto,
        move |rt, services, host| {
            host.venue_states.sync_from_directory(hub_cb.as_ref());
            services.insert::<dyn HyperliquidWalletSource>(
                Arc::clone(&hub_cb) as Arc<dyn HyperliquidWalletSource>
            );
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_cb) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_cb) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&hub_cb) as Arc<dyn VenueDirectory>);
            services.insert::<AudioHub>(audio_cb);
            services.insert::<dyn WalletClock>(Arc::clone(&clock_cb) as Arc<dyn WalletClock>);
            services.insert::<HyperliquidAddressBookStore>(Arc::clone(&book_cb));
            let coord = HyperliquidWalletCoordinator::new(
                coord_cfg,
                rt.clone(),
                book_cb,
                hub_cb.sources(),
                Some(clock_cb as Arc<dyn WalletClock>),
            );
            *coord_cell_cb.lock() = Some(Arc::clone(&coord));
            services.insert::<HyperliquidWalletCoordinator>(coord);
        },
    );
    let coord = coord_cell.lock().clone().expect("coordinator installed");
    MountedWalletEnv {
        harness,
        hub,
        book,
        coord,
        clock,
        audio,
    }
}

pub fn mount_two_pane_wallet_env(
    left_cfg: HyperliquidWalletConfig,
    right_cfg: HyperliquidWalletConfig,
    book: Arc<HyperliquidAddressBookStore>,
    hub: Arc<CountingMarketHub>,
    size: LogicalSize,
) -> (MountedWalletEnv, PaneId, PaneId) {
    let clock = Arc::new(ManualWalletClock::new(BASE_NOW_MS));
    let audio = make_test_audio();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HyperliquidWalletWidget>()
        .expect("register hyperliquid wallet widget");
    let left_id = PaneId::generate();
    let right_id = PaneId::generate();
    let left_pane = PaneSpec {
        id: left_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(VersionedWidgetConfig::encode(&left_cfg).expect("encode left")),
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let right_pane = PaneSpec {
        id: right_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(VersionedWidgetConfig::encode(&right_cfg).expect("encode right")),
        },
        follow_group: Some(FollowGroup::GROUP_1),
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("HL-Dual"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane { pane: left_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: right_pane }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let coord_cell: Arc<parking_lot::Mutex<Option<Arc<HyperliquidWalletCoordinator>>>> =
        Arc::new(parking_lot::Mutex::new(None));
    let coord_cell_cb = Arc::clone(&coord_cell);
    let hub_cb = Arc::clone(&hub);
    let book_cb = Arc::clone(&book);
    let clock_cb = Arc::clone(&clock);
    let audio_cb = Arc::clone(&audio);

    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        size,
        HeadlessBackend::Auto,
        move |rt, services, host| {
            host.venue_states.sync_from_directory(hub_cb.as_ref());
            services.insert::<dyn HyperliquidWalletSource>(
                Arc::clone(&hub_cb) as Arc<dyn HyperliquidWalletSource>
            );
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_cb) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_cb) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(Arc::clone(&hub_cb) as Arc<dyn VenueDirectory>);
            services.insert::<AudioHub>(audio_cb);
            services.insert::<dyn WalletClock>(Arc::clone(&clock_cb) as Arc<dyn WalletClock>);
            services.insert::<HyperliquidAddressBookStore>(Arc::clone(&book_cb));
            let coord = HyperliquidWalletCoordinator::new(
                CoordinatorConfig::deterministic_test(),
                rt.clone(),
                book_cb,
                hub_cb.sources(),
                Some(clock_cb as Arc<dyn WalletClock>),
            );
            *coord_cell_cb.lock() = Some(Arc::clone(&coord));
            services.insert::<HyperliquidWalletCoordinator>(coord);
        },
    );
    let coord = coord_cell.lock().clone().expect("coordinator installed");
    (
        MountedWalletEnv {
            harness,
            hub,
            book,
            coord,
            clock,
            audio,
        },
        left_id,
        right_id,
    )
}

pub fn hydrate_all_seeded_wallets(env: &mut MountedWalletEnv, history_wallets: &[EvmAddress]) {
    let addrs: Vec<EvmAddress> = env
        .book
        .snapshot()
        .document
        .wallets
        .iter()
        .map(|w| w.address)
        .collect();
    let coord = Arc::clone(&env.coord);
    let hist: Vec<EvmAddress> = history_wallets.to_vec();
    env.harness.runtime.block_on(async move {
        coord.fetch_perp_snapshots_once().await;
        for &a in &addrs {
            coord.fetch_wallet_tier1(a).await;
        }
        for &a in addrs.iter().take(4) {
            coord.fetch_wallet_tier2(a).await;
        }
        for a in hist {
            coord.ensure_history_window(a, HistoryWindow::D30).await;
        }
    });
    env.coord.inject_fast_contexts(make_fast_ctxs(0));
    env.harness.pump_frames(6, 16.6);
    env.harness.pump_until_idle(40);
}

pub fn push_active_twap_for_wallet1(env: &mut MountedWalletEnv) {
    let w1 = addr(1);
    env.harness.pump_until(Duration::from_secs(2), |h| {
        let _ = h;
        !env.hub
            .inner
            .state
            .read()
            .hl_twap_states_producers
            .is_empty()
    });
    {
        let st = env.hub.inner.state.read();
        for prod in &st.hl_twap_states_producers {
            let _ = prod.try_push(HyperliquidWalletUpdate::TwapStates {
                address: w1,
                dex: None,
                states: vec![make_active_twap_state(w1, BASE_NOW_MS)],
            });
        }
    }
    env.harness.pump_until(Duration::from_secs(2), |h| {
        hl_widget(h, &h.primary_pane)
            .engine()
            .state(w1)
            .is_some_and(|s| !s.twap_states.is_empty())
    });
    env.harness.pump_until_idle(30);
}

pub fn hl_widget<'a>(h: &'a WidgetHarness, pane: &PaneId) -> &'a HyperliquidWalletWidget {
    h.manager
        .stage()
        .pane_widget_ref::<HyperliquidWalletWidget>(pane)
        .expect("HyperliquidWalletWidget mounted")
}

pub fn node_is_descendant_of(window: &Window, mut node: NodeId, ancestor: NodeId) -> bool {
    while let Some(parent) = window.parent(node) {
        if parent == ancestor {
            return true;
        }
        node = parent;
    }
    false
}

pub fn descendants_of(window: &Window, ancestor: NodeId) -> Vec<DomDumpNode> {
    dump_dom_nodes(window)
        .into_iter()
        .filter(|n| node_is_descendant_of(window, n.id, ancestor))
        .collect()
}

pub fn visible_texts_under(window: &Window, ancestor: NodeId) -> Vec<String> {
    descendants_of(window, ancestor)
        .into_iter()
        .filter(|n| {
            n.visible
                && effective_opacity(window, n.id) > 0.5
                && node_effective_screen_rect(window, n.id).is_some_and(|r| {
                    r.origin.y.0 > -500.0 && r.size.width.0 > 0.5 && r.size.height.0 > 0.5
                })
        })
        .filter_map(|n| n.text)
        .filter(|t| !t.trim().is_empty())
        .collect()
}

pub fn right_click(h: &mut WidgetHarness, x: f32, y: f32) {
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
    h.pump_frame(16.6);
}

pub fn right_click_node(h: &mut WidgetHarness, node: NodeId) {
    let r = node_effective_screen_rect(h.window(), node).expect("node effective rect");
    right_click(
        h,
        r.origin.x.0 + r.size.width.0 * 0.5,
        r.origin.y.0 + r.size.height.0 * 0.5,
    );
}

pub fn click_effective_node(h: &mut WidgetHarness, node: NodeId) {
    let r = node_effective_screen_rect(h.window(), node).expect("node effective rect");
    h.click(
        r.origin.x.0 + r.size.width.0 * 0.5,
        r.origin.y.0 + r.size.height.0 * 0.5,
    );
}

pub fn drag_pointer(h: &mut WidgetHarness, from: (f32, f32), to: (f32, f32), steps: usize) {
    let steps = steps.max(2);
    let p0 = LogicalPoint::new(px(from.0), px(from.1));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: p0,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: p0,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let x = from.0 + (to.0 - from.0) * t;
        let y = from.1 + (to.1 - from.1) * t;
        h.headless.inject_input(
            h.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        h.pump_frame(16.6);
    }
    let p1 = LogicalPoint::new(px(to.0), px(to.1));
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: p1,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(25);
}

pub fn open_detail_row(env: &mut MountedWalletEnv, label: &str) {
    let (is_detail, mt_host, mc_host, ll_host) = {
        let w = hl_widget(&env.harness, &env.harness.primary_pane);
        (
            w.is_detail_open(),
            w.shell().master_table_host(),
            w.shell().master_cards_host(),
            w.shell().left_list_host(),
        )
    };
    let host = if is_detail {
        ll_host
    } else if hl_widget(&env.harness, &env.harness.primary_pane)
        .config_ref()
        .overview_view_mode
        == widget_hyperliquid_wallet::config::OverviewViewMode::Cards
    {
        mc_host
    } else {
        mt_host
    };
    let row = descendants_of(env.harness.window(), host)
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_label.as_deref() == Some(label)
                && effective_opacity(env.harness.window(), n.id) > 0.5
                && node_effective_screen_rect(env.harness.window(), n.id)
                    .is_some_and(|r| r.origin.y.0 > -500.0 && r.size.width.0 > 10.0)
        })
        .unwrap_or_else(|| panic!("row/card {label:?} not found under host {host:?}"));
    let r = node_effective_screen_rect(env.harness.window(), row.id).expect("row rect");
    env.harness
        .click(r.origin.x.0 + 48.0, r.origin.y.0 + r.size.height.0 * 0.5);
    env.harness.pump_until_idle(30);
}

pub fn close_detail(env: &mut MountedWalletEnv) {
    let btn = hl_widget(&env.harness, &env.harness.primary_pane)
        .shell()
        .detail_close_btn_node();
    click_effective_node(&mut env.harness, btn);
    env.harness.pump_until_idle(30);
}

pub fn open_detail_tab(env: &mut MountedWalletEnv, target_label: &str, tab_label: &str) {
    open_detail_row(env, target_label);
    env.harness.click_a11y(accesskit::Role::Tab, tab_label);
    env.harness.pump_until_idle(30);
}

pub fn seed_sub_account_hub_data(hub: &CountingMarketHub, sub: EvmAddress, now_ms: i64) {
    let mut st = hub.inner.state.write();
    st.hl_perp_states.insert(
        sub,
        Ok(HyperliquidPerpetualState {
            collateral_token: SmolStr::new_static("USDC"),
            margin_summary: HyperliquidMarginSummary {
                account_value: dec(45_000.0),
                total_ntl_pos: dec(90_000.0),
                total_raw_usd: dec(45_000.0),
                total_margin_used: dec(9_000.0),
            },
            withdrawable: dec(36_000.0),
            positions: vec![make_perp_pos(
                perp_listing("ARB"),
                None,
                5_000.0,
                PositionSide::Long,
                1.10,
                1.25,
                Some(0.85),
                5,
            )],
            ..HyperliquidPerpetualState::default()
        }),
    );
    st.hl_spot_states.insert(
        sub,
        Ok(HyperliquidSpotState {
            balances: vec![HyperliquidSpotBalance {
                asset: SmolStr::new_static("USDC"),
                token_index: Some(0),
                total: dec(5_000.0),
                hold: Decimal::ZERO,
                entry_ntl: None,
            }],
            ..HyperliquidSpotState::default()
        }),
    );
    st.hl_open_orders.insert(
        sub,
        Ok(vec![HyperliquidOpenOrder {
            listing: perp_listing("ARB"),
            dex: None,
            order_id: 7701,
            side: TradeSide::Buy,
            quantity: dec(1_000.0),
            orig_quantity: Some(dec(1_000.0)),
            price: dec(1.15),
            kind: HyperliquidOrderKind::Limit,
            tif: Some(HyperliquidTimeInForce::Gtc),
            trigger_condition: None,
            cloid: None,
            reduce_only: false,
            is_trigger: false,
            is_position_tpsl: false,
            timestamp: ts(now_ms - 1_200_000),
            children: Vec::new(),
        }]),
    );
    st.hl_user_fills.insert(
        sub,
        Ok(HyperliquidPage {
            items: vec![HyperliquidUserFill {
                address: sub,
                listing: perp_listing("ARB"),
                tid: 77_001,
                oid: 77_001,
                hash: Some(tx_hash(77_001)),
                timestamp: ts(now_ms - 3_600_000),
                side: TradeSide::Buy,
                quantity: dec(2_500.0),
                price: dec(1.12),
                start_position: dec(0.0),
                closed_pnl: dec(420.0),
                fee: dec(2.0),
                fee_token: SmolStr::new_static("USDC"),
                builder_fee: None,
                twap_id: None,
                crossed: true,
                liquidation: None,
                direction: Some(HyperliquidFillDirection::OpenLong),
            }],
            truncated: false,
        }),
    );
    st.hl_portfolios
        .insert(sub, Ok(make_portfolio(now_ms, 45_000.0, 32)));
    st.hl_user_roles
        .insert(sub, Ok(HyperliquidUserRole::SubAccount { master: addr(1) }));
}

pub fn color_rgb_eq(a: Color, b: Color) -> bool {
    let [ar, ag, ab, _] = a.to_srgb_u8();
    let [br, bg, bb, _] = b.to_srgb_u8();
    ar.abs_diff(br) <= 2 && ag.abs_diff(bg) <= 2 && ab.abs_diff(bb) <= 2
}

pub fn make_liq_fill(address: EvmAddress, now_ms: i64, tid: u64) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address,
        listing: perp_listing("BTC"),
        tid,
        oid: tid,
        hash: Some(tx_hash(tid)),
        timestamp: ts(now_ms),
        side: TradeSide::Sell,
        quantity: dec(1.5),
        price: dec(92_000.0),
        start_position: dec(1.5),
        closed_pnl: dec(-14_500.0),
        fee: dec(45.0),
        fee_token: SmolStr::new_static("USDC"),
        builder_fee: None,
        twap_id: None,
        crossed: true,
        liquidation: Some(HyperliquidFillLiquidation {
            liquidated_user: Some(address),
            mark_price: Some(dec(92_000.0)),
            method: HyperliquidLiquidationMethod::Market,
        }),
        direction: Some(HyperliquidFillDirection::LiquidatedCrossLong),
    }
}
