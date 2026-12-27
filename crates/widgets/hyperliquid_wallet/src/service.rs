use std::{sync::Arc, time::Duration};

use data_core::{
    address::EvmAddress,
    stream::{StreamEvent, StreamState},
    time::UnixMillis,
};
use futures::future::try_join_all;
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidDexClearinghouseState, HyperliquidFundingEvent,
        HyperliquidHistoricalOrder, HyperliquidLedgerEvent, HyperliquidOpenOrder,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidSpotPair, HyperliquidSpotState,
        HyperliquidTwapSliceFill, HyperliquidUserFill, HyperliquidVaultEquity,
        HyperliquidWalletUpdate,
    },
    ports::{CatalogReader, HyperliquidWalletSource},
    venue::{HYPERLIQUID_CORE_PERP, VenueRoute},
};
use smol_str::SmolStr;
use tokio::{runtime::Handle, sync::Notify};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::async_bridge::{ChannelSender, StreamScope, WidgetChannel};

use crate::{
    clock::{SystemWalletClock, WalletClock},
    config::HistoryWindow,
    format::{DisplayPrecision, WalletError, WalletRouteKinds, hyperliquid_wallet_routes},
};

pub const PORTFOLIO_REFRESH_INTERVAL_MS: i64 = 300_000;
pub const POST_ACTIVITY_DEBOUNCE_MS: i64 = 2_500;
pub const GAP_BACKFILL_OVERLAP_MS: i64 = 300_000;
const INITIAL_HISTORY_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const SERVICE_EVENT_CAPACITY: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HistoryFetchKind {
    Fills,
    Fundings,
    Ledger,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum WalletStreamKey {
    SharedFastContexts,
    WalletCore(EvmAddress),
    DetailLive(EvmAddress),
    DetailHistoryFetch {
        address: EvmAddress,
        kind: HistoryFetchKind,
        window: HistoryWindow,
    },
}

#[derive(Clone, Debug)]
pub enum DetailHistoryData {
    Fills(Vec<HyperliquidUserFill>),
    Fundings(Vec<HyperliquidFundingEvent>),
    Ledger(Vec<HyperliquidLedgerEvent>),
}

#[derive(Clone, Debug)]
pub enum WalletServiceEvent {
    PrecisionReady {
        precision: DisplayPrecision,
        spot_pairs: Vec<HyperliquidSpotPair>,
    },
    FastAssetContexts {
        contexts: Arc<[HyperliquidAssetContext]>,
    },
    WalletCoreSnapshot {
        address: EvmAddress,
        generation: u64,
        perp: HyperliquidPerpetualState,
        spot: HyperliquidSpotState,
        vaults: Vec<HyperliquidVaultEquity>,
        portfolio: HyperliquidPortfolio,
        fills: Vec<HyperliquidUserFill>,
        ledger: Vec<HyperliquidLedgerEvent>,
        synced_at_ms: i64,
    },
    ClearinghouseUpdate {
        address: EvmAddress,
        generation: u64,
        state: HyperliquidPerpetualState,
        is_backfill: bool,
    },
    SpotUpdate {
        address: EvmAddress,
        generation: u64,
        state: HyperliquidSpotState,
        is_backfill: bool,
    },
    UserFillsUpdate {
        address: EvmAddress,
        generation: u64,
        is_snapshot: bool,
        is_backfill: bool,
        fills: Vec<HyperliquidUserFill>,
    },
    UserLedgerUpdate {
        address: EvmAddress,
        generation: u64,
        is_snapshot: bool,
        is_backfill: bool,
        events: Vec<HyperliquidLedgerEvent>,
    },
    PortfolioAndVaultsRefreshed {
        address: EvmAddress,
        generation: u64,
        portfolio: HyperliquidPortfolio,
        vaults: Vec<HyperliquidVaultEquity>,
        synced_at_ms: i64,
    },
    WalletCoreStatus {
        address: EvmAddress,
        generation: u64,
        degraded: bool,
    },
    WalletCoreFailed {
        address: EvmAddress,
        generation: u64,
        error: WalletError,
    },
    DetailLiveSnapshot {
        address: EvmAddress,
        generation: u64,
        open_orders: Vec<HyperliquidOpenOrder>,
        historical_orders: Vec<HyperliquidHistoricalOrder>,
        fundings: Vec<HyperliquidFundingEvent>,
        twap_fills: Vec<HyperliquidTwapSliceFill>,
    },
    OpenOrdersUpdate {
        address: EvmAddress,
        generation: u64,
        dex: Option<SmolStr>,
        is_snapshot: bool,
        replace_all: bool,
        orders: Vec<HyperliquidOpenOrder>,
    },
    UserFundingsUpdate {
        address: EvmAddress,
        generation: u64,
        is_snapshot: bool,
        events: Vec<HyperliquidFundingEvent>,
    },
    UserTwapFillsUpdate {
        address: EvmAddress,
        generation: u64,
        is_snapshot: bool,
        fills: Vec<HyperliquidTwapSliceFill>,
    },
    DetailLiveFailed {
        address: EvmAddress,
        generation: u64,
        error: WalletError,
    },
    DetailHistoryLoaded {
        address: EvmAddress,
        kind: HistoryFetchKind,
        window: HistoryWindow,
        generation: u64,
        data: DetailHistoryData,
    },
    DetailHistoryFailed {
        address: EvmAddress,
        kind: HistoryFetchKind,
        window: HistoryWindow,
        generation: u64,
        error: WalletError,
    },
}

pub struct HyperliquidWalletService {
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    clock: Arc<dyn WalletClock>,
    clock_notify: Arc<Notify>,
    channel: WidgetChannel<WalletServiceEvent>,
    scope: StreamScope<WalletStreamKey>,
    active_detail: Option<EvmAddress>,
}

impl HyperliquidWalletService {
    pub fn new(
        catalog: Arc<dyn CatalogReader>,
        wallet: Arc<dyn HyperliquidWalletSource>,
        clock: Arc<dyn WalletClock>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            catalog,
            wallet,
            clock,
            clock_notify: Arc::new(Notify::new()),
            channel: WidgetChannel::new(SERVICE_EVENT_CAPACITY, dispatcher),
            scope: StreamScope::new(runtime),
            active_detail: None,
        }
    }

    pub fn new_system(
        catalog: Arc<dyn CatalogReader>,
        wallet: Arc<dyn HyperliquidWalletSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self::new(
            catalog,
            wallet,
            Arc::new(SystemWalletClock),
            runtime,
            dispatcher,
        )
    }

    pub fn notify_clock_changed(&self) {
        self.clock_notify.notify_waiters();
    }

    pub fn ensure_shared_fast_contexts(&mut self) {
        if self.scope.is_active(&WalletStreamKey::SharedFastContexts) {
            return;
        }
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let sender = self.channel.sender();
        self.scope.start_or_replace(
            WalletStreamKey::SharedFastContexts,
            move |_epoch, cancel| async move {
                run_shared_fast_contexts(catalog, wallet, sender, cancel).await;
            },
        );
    }

    pub fn stop_shared_fast_contexts(&mut self) {
        self.scope.stop(&WalletStreamKey::SharedFastContexts);
    }

    pub fn start_wallet_core(&mut self, address: EvmAddress, generation: u64) {
        self.ensure_shared_fast_contexts();
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let clock = Arc::clone(&self.clock);
        let clock_notify = Arc::clone(&self.clock_notify);
        let sender = self.channel.sender();
        self.scope.start_or_replace(
            WalletStreamKey::WalletCore(address),
            move |_epoch, cancel| async move {
                run_wallet_core(WalletCoreArgs {
                    catalog,
                    wallet,
                    clock,
                    clock_notify,
                    address,
                    generation,
                    sender,
                    cancel,
                })
                .await;
            },
        );
    }

    pub fn stop_wallet(&mut self, address: EvmAddress) {
        self.scope.stop(&WalletStreamKey::WalletCore(address));
        if self.active_detail == Some(address) {
            self.stop_detail_live();
        }
        self.cancel_all_detail_history(address);
    }

    pub fn start_detail_live(&mut self, address: EvmAddress, generation: u64) {
        if let Some(prev) = self.active_detail
            && prev != address
        {
            self.scope.stop(&WalletStreamKey::DetailLive(prev));
        }
        self.active_detail = Some(address);
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let clock = Arc::clone(&self.clock);
        let sender = self.channel.sender();
        self.scope.start_or_replace(
            WalletStreamKey::DetailLive(address),
            move |_epoch, cancel| async move {
                run_detail_live(catalog, wallet, clock, address, generation, sender, cancel).await;
            },
        );
    }

    pub fn stop_detail_live(&mut self) {
        if let Some(addr) = self.active_detail.take() {
            self.scope.stop(&WalletStreamKey::DetailLive(addr));
        }
    }

    pub fn request_detail_history(
        &mut self,
        address: EvmAddress,
        kind: HistoryFetchKind,
        window: HistoryWindow,
        generation: u64,
    ) {
        for w in HistoryWindow::ALL {
            self.scope.stop(&WalletStreamKey::DetailHistoryFetch {
                address,
                kind,
                window: w,
            });
        }
        let catalog = Arc::clone(&self.catalog);
        let wallet = Arc::clone(&self.wallet);
        let clock = Arc::clone(&self.clock);
        let sender = self.channel.sender();
        self.scope.start_or_replace(
            WalletStreamKey::DetailHistoryFetch {
                address,
                kind,
                window,
            },
            move |_epoch, cancel| async move {
                run_detail_history_fetch(HistoryFetchArgs {
                    catalog,
                    wallet,
                    clock,
                    address,
                    kind,
                    window,
                    generation,
                    sender,
                    cancel,
                })
                .await;
            },
        );
    }

    pub fn cancel_detail_history(&mut self, address: EvmAddress, kind: HistoryFetchKind) {
        for w in HistoryWindow::ALL {
            self.scope.stop(&WalletStreamKey::DetailHistoryFetch {
                address,
                kind,
                window: w,
            });
        }
    }

    pub fn cancel_all_detail_history(&mut self, address: EvmAddress) {
        for kind in [
            HistoryFetchKind::Fills,
            HistoryFetchKind::Fundings,
            HistoryFetchKind::Ledger,
        ] {
            self.cancel_detail_history(address, kind);
        }
    }

    pub fn is_stream_active(&mut self, key: &WalletStreamKey) -> bool {
        self.scope.is_active(key)
    }

    pub fn active_stream_count(&mut self) -> usize {
        self.scope.active_count()
    }

    pub fn drain_events(&mut self) -> Vec<WalletServiceEvent> {
        self.channel.drain_events()
    }

    pub fn stop_all(&mut self) {
        self.active_detail = None;
        self.scope.stop_all();
        let _ = self.channel.advance_epoch();
    }
}

impl Drop for HyperliquidWalletService {
    fn drop(&mut self) {
        self.scope.stop_all();
    }
}

async fn run_shared_fast_contexts(
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    let routes = hyperliquid_wallet_routes(catalog.as_ref());
    if routes.is_empty() {
        return;
    }
    let snapshot = catalog.snapshot();
    let kinds = WalletRouteKinds::of(&snapshot, &routes);
    if let Ok(precision) = DisplayPrecision::from_snapshot(&snapshot, &routes) {
        let spot_pairs = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = read_spot_pairs(wallet.as_ref(), kinds.spot()) => res.unwrap_or_default(),
        };
        if sender
            .send_event(WalletServiceEvent::PrecisionReady {
                precision,
                spot_pairs,
            })
            .await
            .is_err()
        {
            return;
        }
    }

    let sub_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = wallet.subscribe_fast_contexts(routes) => res,
    };
    let Ok(mut stream) = sub_res else {
        return;
    };

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            ev = stream.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::FastAssetContexts { contexts })) => {
                    if sender
                        .send_event(WalletServiceEvent::FastAssetContexts { contexts })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Some(StreamEvent::Item(_) | StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
                None => return,
            }
        }
    }
}

struct WalletCoreArgs {
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    clock: Arc<dyn WalletClock>,
    clock_notify: Arc<Notify>,
    address: EvmAddress,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
}

async fn run_wallet_core(args: WalletCoreArgs) {
    let address = args.address;
    let generation = args.generation;
    let sender = args.sender.clone();
    let cancel = args.cancel.clone();
    if let Err(error) = run_wallet_core_inner(&args).await
        && !cancel.is_cancelled()
    {
        let _ = sender
            .send_event(WalletServiceEvent::WalletCoreFailed {
                address,
                generation,
                error,
            })
            .await;
    }
}

async fn run_wallet_core_inner(args: &WalletCoreArgs) -> Result<(), WalletError> {
    let catalog = args.catalog.as_ref();
    let wallet = args.wallet.as_ref();
    let clock = args.clock.as_ref();
    let clock_notify = args.clock_notify.as_ref();
    let address = args.address;
    let generation = args.generation;
    let sender = &args.sender;
    let cancel = &args.cancel;
    let routes = hyperliquid_wallet_routes(catalog);
    if routes.is_empty() {
        return Err(WalletError::Codec {
            operation: "resolve loaded Hyperliquid wallet routes",
        });
    }
    let snapshot = catalog.snapshot();
    let kinds = WalletRouteKinds::of(&snapshot, &routes);
    let now_ms = clock.now_ms();
    let now_ts = UnixMillis::new(now_ms.max(0)).unwrap_or(UnixMillis::ZERO);
    let hist_start_ts = UnixMillis::new(now_ms.saturating_sub(INITIAL_HISTORY_WINDOW_MS).max(0))
        .unwrap_or(UnixMillis::ZERO);

    let sub_fut = async {
        tokio::try_join!(
            async {
                wallet
                    .subscribe_clearinghouse_state(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_spot_state(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_user_fills(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_user_ledger(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };

    let rest_fut = async {
        tokio::try_join!(
            read_spot_state(wallet, spot_route(&kinds, &routes), address),
            read_perpetual_states(wallet, kinds.perpetual(), address),
            async {
                wallet
                    .user_fills(routes.clone(), address, false)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_fills_by_time(routes.clone(), address, hist_start_ts, now_ts)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_ledger(routes.clone(), address, hist_start_ts)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_portfolio(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_vault_equities(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };

    let (
        (mut ch_sub, mut spot_sub, mut fills_sub, mut ledger_sub),
        (spot, perp, fills_recent, fills_hist, ledger, portfolio, vaults),
    ) = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        res = async { tokio::try_join!(sub_fut, rest_fut) } => res?,
    };

    let mut initial_fills = fills_recent;
    if !fills_hist.is_empty() {
        let mut seen: ahash::AHashSet<(u64, market_model::instrument::ListingKey, UnixMillis)> =
            ahash::AHashSet::with_capacity(initial_fills.len() + fills_hist.len());
        for f in &initial_fills {
            seen.insert((f.tid, f.listing.clone(), f.timestamp));
        }
        for f in fills_hist {
            if seen.insert((f.tid, f.listing.clone(), f.timestamp)) {
                initial_fills.push(f);
            }
        }
    }
    let mut last_fill_ms = initial_fills
        .iter()
        .map(|f| f.timestamp.as_i64())
        .max()
        .unwrap_or(now_ms);
    let mut last_ledger_ms = ledger
        .iter()
        .map(|e| e.timestamp.as_i64())
        .max()
        .unwrap_or(now_ms);

    let synced_at_ms = clock.now_ms();
    if sender
        .send_event(WalletServiceEvent::WalletCoreSnapshot {
            address,
            generation,
            perp,
            spot,
            vaults,
            portfolio,
            fills: initial_fills,
            ledger,
            synced_at_ms,
        })
        .await
        .is_err()
    {
        return Ok(());
    }

    let mut next_periodic_ms = synced_at_ms.saturating_add(PORTFOLIO_REFRESH_INTERVAL_MS);
    let mut debounce_due_ms: Option<i64> = None;

    loop {
        let cur_ms = clock.now_ms();
        let next_due_ms = match debounce_due_ms {
            Some(d) => d.min(next_periodic_ms),
            None => next_periodic_ms,
        };
        let wait_ms = next_due_ms.saturating_sub(cur_ms).max(1) as u64;
        let sleep_fut = tokio::time::sleep(Duration::from_millis(wait_ms));
        tokio::pin!(sleep_fut);

        tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            ev = ch_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::ClearinghouseState { state, .. })) => {
                    if sender.send_event(WalletServiceEvent::ClearinghouseUpdate {
                        address,
                        generation,
                        state: *state,
                        is_backfill: false,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    if let Ok(state) = read_perpetual_states(wallet, kinds.perpetual(), address).await
                        && sender.send_event(WalletServiceEvent::ClearinghouseUpdate {
                            address,
                            generation,
                            state,
                            is_backfill: true,
                        }).await.is_err()
                    {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(state)) => {
                    if !emit_core_stream_status(address, generation, state, sender).await? {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Item(_)) => {}
                None => return Err(WalletError::SubscriptionClosed),
            },
            ev = spot_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::SpotState { state, .. })) => {
                    if sender.send_event(WalletServiceEvent::SpotUpdate {
                        address,
                        generation,
                        state,
                        is_backfill: false,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    if let Ok(state) = read_spot_state(wallet, spot_route(&kinds, &routes), address).await
                        && sender.send_event(WalletServiceEvent::SpotUpdate {
                            address,
                            generation,
                            state,
                            is_backfill: true,
                        }).await.is_err()
                    {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(state)) => {
                    if !emit_core_stream_status(address, generation, state, sender).await? {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Item(_)) => {}
                None => return Err(WalletError::SubscriptionClosed),
            },
            ev = fills_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::UserFills { is_snapshot, fills })) => {
                    if let Some(max_ts) = fills.iter().map(|f| f.timestamp.as_i64()).max() {
                        last_fill_ms = last_fill_ms.max(max_ts);
                    }
                    if !is_snapshot && !fills.is_empty() {
                        debounce_due_ms = Some(clock.now_ms().saturating_add(POST_ACTIVITY_DEBOUNCE_MS));
                    }
                    if sender.send_event(WalletServiceEvent::UserFillsUpdate {
                        address,
                        generation,
                        is_snapshot,
                        is_backfill: false,
                        fills,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    let end_ms = clock.now_ms();
                    let start_ms = last_fill_ms.saturating_sub(GAP_BACKFILL_OVERLAP_MS).max(0);
                    let start_ts = UnixMillis::new(start_ms).unwrap_or(UnixMillis::ZERO);
                    let end_ts = UnixMillis::new(end_ms.max(start_ms)).unwrap_or(UnixMillis::ZERO);
                    if let Ok(fills) = wallet.user_fills_by_time(routes.clone(), address, start_ts, end_ts).await
                        && sender.send_event(WalletServiceEvent::UserFillsUpdate {
                            address,
                            generation,
                            is_snapshot: false,
                            is_backfill: true,
                            fills,
                        }).await.is_err()
                    {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(state)) => {
                    if !emit_core_stream_status(address, generation, state, sender).await? {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Item(_)) => {}
                None => return Err(WalletError::SubscriptionClosed),
            },
            ev = ledger_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::UserLedger { is_snapshot, events })) => {
                    if let Some(max_ts) = events.iter().map(|e| e.timestamp.as_i64()).max() {
                        last_ledger_ms = last_ledger_ms.max(max_ts);
                    }
                    if !is_snapshot && !events.is_empty() {
                        debounce_due_ms = Some(clock.now_ms().saturating_add(POST_ACTIVITY_DEBOUNCE_MS));
                    }
                    if sender.send_event(WalletServiceEvent::UserLedgerUpdate {
                        address,
                        generation,
                        is_snapshot,
                        is_backfill: false,
                        events,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    let start_ms = last_ledger_ms.saturating_sub(GAP_BACKFILL_OVERLAP_MS).max(0);
                    let start_ts = UnixMillis::new(start_ms).unwrap_or(UnixMillis::ZERO);
                    if let Ok(events) = wallet.user_ledger(routes.clone(), address, start_ts).await
                        && sender.send_event(WalletServiceEvent::UserLedgerUpdate {
                            address,
                            generation,
                            is_snapshot: false,
                            is_backfill: true,
                            events,
                        }).await.is_err()
                    {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(state)) => {
                    if !emit_core_stream_status(address, generation, state, sender).await? {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Item(_)) => {}
                None => return Err(WalletError::SubscriptionClosed),
            },
            () = &mut sleep_fut => {
                if !refresh_portfolio_and_vaults_if_due(
                    PortfolioRefreshArgs {
                        wallet,
                        clock,
                        routes: &routes,
                        address,
                        generation,
                        sender,
                    },
                    &mut next_periodic_ms,
                    &mut debounce_due_ms,
                ).await {
                    return Ok(());
                }
            }
            () = clock_notify.notified() => {
                if !refresh_portfolio_and_vaults_if_due(
                    PortfolioRefreshArgs {
                        wallet,
                        clock,
                        routes: &routes,
                        address,
                        generation,
                        sender,
                    },
                    &mut next_periodic_ms,
                    &mut debounce_due_ms,
                ).await {
                    return Ok(());
                }
            }
        }
    }
}

struct PortfolioRefreshArgs<'a> {
    wallet: &'a dyn HyperliquidWalletSource,
    clock: &'a dyn WalletClock,
    routes: &'a [VenueRoute],
    address: EvmAddress,
    generation: u64,
    sender: &'a ChannelSender<WalletServiceEvent>,
}

async fn refresh_portfolio_and_vaults_if_due(
    args: PortfolioRefreshArgs<'_>,
    next_periodic_ms: &mut i64,
    debounce_due_ms: &mut Option<i64>,
) -> bool {
    let PortfolioRefreshArgs {
        wallet,
        clock,
        routes,
        address,
        generation,
        sender,
    } = args;
    let now_ms = clock.now_ms();
    let periodic_due = now_ms >= *next_periodic_ms;
    let debounce_due = debounce_due_ms.is_some_and(|d| now_ms >= d);
    if !periodic_due && !debounce_due {
        return true;
    }

    *next_periodic_ms = now_ms.saturating_add(PORTFOLIO_REFRESH_INTERVAL_MS);
    *debounce_due_ms = None;

    if let Ok((portfolio, vaults)) = tokio::try_join!(
        wallet.user_portfolio(routes.to_vec(), address),
        wallet.user_vault_equities(routes.to_vec(), address),
    ) {
        return sender
            .send_event(WalletServiceEvent::PortfolioAndVaultsRefreshed {
                address,
                generation,
                portfolio,
                vaults,
                synced_at_ms: clock.now_ms(),
            })
            .await
            .is_ok();
    }
    true
}

async fn emit_core_stream_status(
    address: EvmAddress,
    generation: u64,
    state: StreamState,
    sender: &ChannelSender<WalletServiceEvent>,
) -> Result<bool, WalletError> {
    match state {
        StreamState::Closed(_) => Err(WalletError::SubscriptionClosed),
        StreamState::Reconnecting { .. } | StreamState::Resyncing => Ok(sender
            .send_event(WalletServiceEvent::WalletCoreStatus {
                address,
                generation,
                degraded: true,
            })
            .await
            .is_ok()),
        StreamState::Live => Ok(sender
            .send_event(WalletServiceEvent::WalletCoreStatus {
                address,
                generation,
                degraded: false,
            })
            .await
            .is_ok()),
        StreamState::Connecting => Ok(true),
    }
}

async fn run_detail_live(
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    clock: Arc<dyn WalletClock>,
    address: EvmAddress,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
) {
    if let Err(error) = run_detail_live_inner(
        catalog.as_ref(),
        wallet.as_ref(),
        clock.as_ref(),
        address,
        generation,
        &sender,
        &cancel,
    )
    .await
        && !cancel.is_cancelled()
    {
        let _ = sender
            .send_event(WalletServiceEvent::DetailLiveFailed {
                address,
                generation,
                error,
            })
            .await;
    }
}

async fn run_detail_live_inner(
    catalog: &dyn CatalogReader,
    wallet: &dyn HyperliquidWalletSource,
    clock: &dyn WalletClock,
    address: EvmAddress,
    generation: u64,
    sender: &ChannelSender<WalletServiceEvent>,
    cancel: &CancellationToken,
) -> Result<(), WalletError> {
    let routes = hyperliquid_wallet_routes(catalog);
    if routes.is_empty() {
        return Err(WalletError::Codec {
            operation: "resolve loaded Hyperliquid wallet routes",
        });
    }
    let now_ms = clock.now_ms();
    let now_ts = UnixMillis::new(now_ms.max(0)).unwrap_or(UnixMillis::ZERO);
    let hist_start_ts = UnixMillis::new(now_ms.saturating_sub(INITIAL_HISTORY_WINDOW_MS).max(0))
        .unwrap_or(UnixMillis::ZERO);

    let sub_fut = async {
        tokio::try_join!(
            async {
                wallet
                    .subscribe_open_orders(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_user_fundings(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .subscribe_user_twap_slice_fills(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };

    let rest_fut = async {
        tokio::try_join!(
            async {
                wallet
                    .open_orders(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .historical_orders(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_funding(routes.clone(), address, hist_start_ts, now_ts)
                    .await
                    .map_err(WalletError::Market)
            },
            async {
                wallet
                    .user_twap_slice_fills(routes.clone(), address)
                    .await
                    .map_err(WalletError::Market)
            },
        )
    };

    let (
        (mut orders_sub, mut fundings_sub, mut twap_sub),
        (open_orders, historical_orders, fundings, twap_fills),
    ) = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        res = async { tokio::try_join!(sub_fut, rest_fut) } => res?,
    };

    if sender
        .send_event(WalletServiceEvent::DetailLiveSnapshot {
            address,
            generation,
            open_orders,
            historical_orders,
            fundings,
            twap_fills,
        })
        .await
        .is_err()
    {
        return Ok(());
    }

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            ev = orders_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::OpenOrders { dex, is_snapshot, orders, .. })) => {
                    if sender.send_event(WalletServiceEvent::OpenOrdersUpdate {
                        address,
                        generation,
                        dex,
                        is_snapshot,
                        replace_all: false,
                        orders,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::GapDetected) => {
                    if let Ok(orders) = wallet.open_orders(routes.clone(), address).await
                        && sender.send_event(WalletServiceEvent::OpenOrdersUpdate {
                            address,
                            generation,
                            dex: None,
                            is_snapshot: true,
                            replace_all: true,
                            orders,
                        }).await.is_err()
                    {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(StreamState::Closed(_))) | None => {
                    return Err(WalletError::SubscriptionClosed);
                }
                Some(StreamEvent::Item(_) | StreamEvent::Status(_)) => {}
            },
            ev = fundings_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::UserFundings { is_snapshot, events })) => {
                    if sender.send_event(WalletServiceEvent::UserFundingsUpdate {
                        address,
                        generation,
                        is_snapshot,
                        events,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(StreamState::Closed(_))) | None => {
                    return Err(WalletError::SubscriptionClosed);
                }
                Some(StreamEvent::Item(_) | StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
            },
            ev = twap_sub.recv() => match ev {
                Some(StreamEvent::Item(HyperliquidWalletUpdate::UserTwapSliceFills { is_snapshot, fills })) => {
                    if sender.send_event(WalletServiceEvent::UserTwapFillsUpdate {
                        address,
                        generation,
                        is_snapshot,
                        fills,
                    }).await.is_err() {
                        return Ok(());
                    }
                }
                Some(StreamEvent::Status(StreamState::Closed(_))) | None => {
                    return Err(WalletError::SubscriptionClosed);
                }
                Some(StreamEvent::Item(_) | StreamEvent::GapDetected | StreamEvent::Status(_)) => {}
            },
        }
    }
}

struct HistoryFetchArgs {
    catalog: Arc<dyn CatalogReader>,
    wallet: Arc<dyn HyperliquidWalletSource>,
    clock: Arc<dyn WalletClock>,
    address: EvmAddress,
    kind: HistoryFetchKind,
    window: HistoryWindow,
    generation: u64,
    sender: ChannelSender<WalletServiceEvent>,
    cancel: CancellationToken,
}

async fn run_detail_history_fetch(args: HistoryFetchArgs) {
    let HistoryFetchArgs {
        catalog,
        wallet,
        clock,
        address,
        kind,
        window,
        generation,
        sender,
        cancel,
    } = args;
    let routes = hyperliquid_wallet_routes(catalog.as_ref());
    if routes.is_empty() {
        if !cancel.is_cancelled() {
            let _ = sender
                .send_event(WalletServiceEvent::DetailHistoryFailed {
                    address,
                    kind,
                    window,
                    generation,
                    error: WalletError::Codec {
                        operation: "resolve loaded Hyperliquid wallet routes",
                    },
                })
                .await;
        }
        return;
    }

    let now_ms = clock.now_ms();
    let end_ts = UnixMillis::new(now_ms.max(0)).unwrap_or(UnixMillis::ZERO);
    let start_ts = UnixMillis::new(now_ms.saturating_sub(window.duration_ms()).max(0))
        .unwrap_or(UnixMillis::ZERO);

    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = async {
            match kind {
                HistoryFetchKind::Fills => wallet
                    .user_fills_by_time(routes, address, start_ts, end_ts)
                    .await
                    .map(DetailHistoryData::Fills)
                    .map_err(WalletError::Market),
                HistoryFetchKind::Fundings => wallet
                    .user_funding(routes, address, start_ts, end_ts)
                    .await
                    .map(DetailHistoryData::Fundings)
                    .map_err(WalletError::Market),
                HistoryFetchKind::Ledger => wallet
                    .user_ledger(routes, address, start_ts)
                    .await
                    .map(DetailHistoryData::Ledger)
                    .map_err(WalletError::Market),
            }
        } => res,
    };

    if cancel.is_cancelled() {
        return;
    }
    match result {
        Ok(data) => {
            let _ = sender
                .send_event(WalletServiceEvent::DetailHistoryLoaded {
                    address,
                    kind,
                    window,
                    generation,
                    data,
                })
                .await;
        }
        Err(error) => {
            let _ = sender
                .send_event(WalletServiceEvent::DetailHistoryFailed {
                    address,
                    kind,
                    window,
                    generation,
                    error,
                })
                .await;
        }
    }
}

fn spot_route<'a>(kinds: &'a WalletRouteKinds, routes: &'a [VenueRoute]) -> Option<&'a VenueRoute> {
    kinds.spot().first().or_else(|| routes.first())
}

async fn read_spot_state(
    wallet: &dyn HyperliquidWalletSource,
    route: Option<&VenueRoute>,
    address: EvmAddress,
) -> Result<HyperliquidSpotState, WalletError> {
    let Some(route) = route else {
        return Err(WalletError::Codec {
            operation: "resolve Hyperliquid spot wallet route",
        });
    };
    wallet
        .spot_state(route.clone(), address)
        .await
        .map_err(WalletError::Market)
}

pub(crate) fn normalize_dex_name(scope: &str) -> SmolStr {
    SmolStr::new(scope.strip_prefix("perp-dex/").unwrap_or(scope))
}

async fn read_perpetual_states(
    wallet: &dyn HyperliquidWalletSource,
    routes: &[VenueRoute],
    address: EvmAddress,
) -> Result<HyperliquidPerpetualState, WalletError> {
    if routes.is_empty() {
        return Ok(HyperliquidPerpetualState::default());
    }
    let pairs = try_join_all(routes.iter().cloned().map(|route| async move {
        let state = wallet
            .perpetual_state(route.clone(), address)
            .await
            .map_err(|source| WalletError::DexRead {
                route: route.clone(),
                source,
            })?;
        Ok::<_, WalletError>((route, state))
    }))
    .await?;

    let mut merged = HyperliquidPerpetualState::default();
    let mut set_root = false;
    for (route, state) in pairs {
        let is_core = route.scope.as_str() == HYPERLIQUID_CORE_PERP;
        if is_core || (!set_root && pairs_has_no_core(routes)) {
            merged.margin_summary = state.margin_summary;
            merged.cross_margin_summary = state.cross_margin_summary;
            merged.cross_maintenance_margin_used = state.cross_maintenance_margin_used;
            merged.withdrawable = state.withdrawable;
            merged.dex_states.extend(state.dex_states);
            set_root = true;
        } else if !state.dex_states.is_empty() {
            merged.dex_states.extend(state.dex_states);
        } else {
            merged.dex_states.push(HyperliquidDexClearinghouseState {
                dex: normalize_dex_name(route.scope.as_str()),
                margin_summary: state.margin_summary,
                cross_margin_summary: state.cross_margin_summary,
                cross_maintenance_margin_used: state.cross_maintenance_margin_used,
                withdrawable: state.withdrawable,
                positions: state.positions.clone(),
            });
        }
        merged.positions.extend(state.positions);
    }
    Ok(merged)
}

fn pairs_has_no_core(routes: &[VenueRoute]) -> bool {
    routes
        .iter()
        .all(|r| r.scope.as_str() != HYPERLIQUID_CORE_PERP)
}

async fn read_spot_pairs(
    wallet: &dyn HyperliquidWalletSource,
    routes: &[VenueRoute],
) -> Result<Vec<HyperliquidSpotPair>, WalletError> {
    let pairs = try_join_all(routes.iter().cloned().map(|route| async move {
        wallet
            .spot_pairs(route.clone())
            .await
            .map_err(|source| WalletError::DexRead { route, source })
    }))
    .await?;
    Ok(pairs.into_iter().flatten().collect())
}
