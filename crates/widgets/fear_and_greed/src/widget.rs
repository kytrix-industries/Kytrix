use std::{cell::RefCell, ops::BitOr, rc::Rc, sync::Arc};

use i18n::locale::Locale;
use kytrix_model::ports::KytrixDataSource;
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueMask},
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    controls::overlay::PopoverHandle,
    kit::{icon::IconName, surface::EmptyState},
    math::{LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    services::{InstrumentPickerPurpose, InstrumentPickerRequest, PickerHandle, VenueHostRequest},
    status::WidgetStatusState,
};

use crate::{
    analytics::{
        AlignedPriceSeries, CnnFactorStore, DualMarketAnalytics, MS_PER_DAY, MarketSeriesStore,
    },
    config::{FearAndGreedConfig, SentimentMarket},
    model::{FearAndGreedError, FearAndGreedSnapshot, FearAndGreedWarm, logged_out_notice},
    scene::{
        FactorBaseScene, OverviewBaseScene, SentimentSceneScratch, build_factor_base_scene,
        build_overview_base_scene, evaluate_factor_cursor_y, evaluate_factor_hover,
        evaluate_overview_cursor_y, evaluate_overview_hover,
    },
    service::{
        AlignedPriceCache, FearAndGreedStreamEvent, FearAndGreedStreamService, OverlayResolution,
        PriceCacheLookup, PriceOverlayEvent, PriceOverlayService, PriceOverlayStatus,
        referenced_overlay_venues, resolve_overlay_listing,
    },
    view::{
        factors_view::FactorsView,
        overview_view::{OverviewBaseSyncArgs, OverviewView},
        shell::{
            ActionSink, HeaderSlotHandle, LayersPopoverHandle, RANGE_SELECT_BREAKPOINT_W_PX,
            ShellToolbarHandle, ViewAction, WIDE_TOP_BREAKPOINT_PX, open_layers_popover,
            open_methodology_popover,
        },
    },
    viewport::SentimentViewport,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirtyFlags(u16);

impl DirtyFlags {
    const ANALYTICS: Self = Self(1 << 0);
    const VIEW_MODE: Self = Self(1 << 1);
    const CONTROLS: Self = Self(1 << 2);
    const OVERVIEW_SUMMARY: Self = Self(1 << 3);
    const FACTORS_SUMMARY: Self = Self(1 << 4);
    const DISTRIBUTION: Self = Self(1 << 5);
    const FACTOR_SELECTION: Self = Self(1 << 6);
    const OVERVIEW_BASE: Self = Self(1 << 7);
    const OVERVIEW_HOVER: Self = Self(1 << 8);
    const FACTOR_BASE: Self = Self(1 << 9);
    const FACTOR_HOVER: Self = Self(1 << 10);
    const PRICE_OVERLAY: Self = Self(1 << 11);
    const STATUS: Self = Self(1 << 12);
    const OVERVIEW_HOVER_CURSOR: Self = Self(1 << 13);
    const FACTOR_HOVER_CURSOR: Self = Self(1 << 14);

    const fn all() -> Self {
        Self((1 << 15) - 1)
    }

    const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for DirtyFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

#[derive(Clone, Copy, Debug)]
enum DragState {
    Pan {
        last_x: f32,
        moved: bool,
    },
    XAxisZoom {
        start_x: f32,
        init_start: f64,
        init_end: f64,
        anchor_norm: f64,
    },
}

pub struct FearAndGreedWidget {
    header_slot: NodeId,
    body_slot: NodeId,
    header_handle: HeaderSlotHandle,
    toolbar_handle: Option<ShellToolbarHandle>,
    content_host: Option<NodeId>,
    overview_view: Option<OverviewView>,
    factors_view: Option<FactorsView>,
    overview_visible: bool,
    factors_visible: bool,
    empty_market_notice: Option<NodeId>,
    layers_popover: Option<LayersPopoverHandle>,
    methodology_popover: Option<PopoverHandle>,
    active_picker: Option<PickerHandle>,
    pending_overlay_pick: Rc<RefCell<Option<ListingKey>>>,

    data_source: Option<Arc<dyn KytrixDataSource>>,
    stream_service: Option<FearAndGreedStreamService>,
    market_data: Option<Arc<dyn MarketDataSource>>,
    catalog_reader: Option<Arc<dyn CatalogReader>>,
    price_service: Option<PriceOverlayService>,
    price_cache: AlignedPriceCache,
    active_price_series: Option<Arc<AlignedPriceSeries>>,
    price_status: PriceOverlayStatus,
    active_price_request: Option<(u64, SentimentMarket, ListingKey, u64, i32)>,

    account_id: Option<SmolStr>,
    last_account_gen: u64,
    last_catalog_gen: u64,
    last_venue_gen: u64,
    last_language: Locale,
    last_market_scheme: MarketColorScheme,
    last_time_zone: UtcOffset,
    last_body_width: f32,
    last_wide_top: bool,
    last_compact_toolbar: bool,
    last_overview_plot_size: LogicalSize,
    last_factor_plot_size: LogicalSize,

    config: FearAndGreedConfig,
    snapshot: Option<Arc<FearAndGreedSnapshot>>,
    analytics: DualMarketAnalytics,
    crypto_viewport: SentimentViewport,
    crypto_viewport_init: bool,
    us_viewport: SentimentViewport,
    us_viewport_init: bool,

    scratch: SentimentSceneScratch,
    last_overview_base: Option<OverviewBaseScene>,
    last_factor_base: Option<FactorBaseScene>,
    overview_hover_local: Option<(f32, f32)>,
    last_overview_hover_idx: Option<usize>,
    last_overview_hover_cursor: Option<(f32, f32)>,
    overview_hover_shown: bool,
    factor_hover_local: Option<(f32, f32)>,
    last_factor_hover_idx: Option<usize>,
    last_factor_hover_cursor: Option<(f32, f32)>,
    factor_hover_shown: bool,
    drag_state: Option<DragState>,

    stream_connecting: bool,
    error: Option<FearAndGreedError>,
    pending_dirty: DirtyFlags,
    actions_queue: Rc<RefCell<Vec<ViewAction>>>,
    action_sink: ActionSink,

    base_chart_builds: u64,
    hover_chart_updates: u64,
    factor_base_builds: u64,
    factor_hover_updates: u64,
    analytics_rebuilds: u64,
    price_fetches: u64,
    gauge_state_updates: u64,
    overview_view_mounts: u64,
    factors_view_mounts: u64,
    toolbar_mounts: u64,
    node_churn_count: u64,
}

impl FearAndGreedWidget {
    pub fn config(&self) -> &FearAndGreedConfig {
        &self.config
    }

    pub fn snapshot(&self) -> Option<&FearAndGreedSnapshot> {
        self.snapshot.as_deref()
    }

    pub fn analytics(&self) -> &DualMarketAnalytics {
        &self.analytics
    }

    pub fn active_viewport(&self) -> &SentimentViewport {
        match self.config.active_market {
            SentimentMarket::Crypto => &self.crypto_viewport,
            SentimentMarket::UsStocks => &self.us_viewport,
        }
    }

    pub fn active_price_series(&self) -> Option<&AlignedPriceSeries> {
        self.active_price_series.as_deref()
    }

    pub fn price_status(&self) -> &PriceOverlayStatus {
        &self.price_status
    }

    pub fn price_cache(&self) -> &AlignedPriceCache {
        &self.price_cache
    }

    pub fn last_overview_base(&self) -> Option<&OverviewBaseScene> {
        self.last_overview_base.as_ref()
    }

    pub fn last_factor_base(&self) -> Option<&FactorBaseScene> {
        self.last_factor_base.as_ref()
    }

    pub fn layers_popover(&self) -> Option<&LayersPopoverHandle> {
        self.layers_popover.as_ref()
    }

    pub fn base_chart_builds(&self) -> u64 {
        self.base_chart_builds
    }

    pub fn hover_chart_updates(&self) -> u64 {
        self.hover_chart_updates
    }

    pub fn factor_base_builds(&self) -> u64 {
        self.factor_base_builds
    }

    pub fn factor_hover_updates(&self) -> u64 {
        self.factor_hover_updates
    }

    pub fn analytics_rebuilds(&self) -> u64 {
        self.analytics_rebuilds
    }

    pub fn price_fetches(&self) -> u64 {
        self.price_fetches
    }

    pub fn gauge_state_updates(&self) -> u64 {
        self.gauge_state_updates
    }

    pub fn overview_view_mounts(&self) -> u64 {
        self.overview_view_mounts
    }

    pub fn factors_view_mounts(&self) -> u64 {
        self.factors_view_mounts
    }

    pub fn toolbar_mounts(&self) -> u64 {
        self.toolbar_mounts
    }

    pub fn node_churn_count(&self) -> u64 {
        self.node_churn_count
    }

    pub fn header_tabs(&self) -> &[NodeId] {
        self.header_handle.tab_bar.tabs()
    }

    pub fn toolbar(&self) -> &ShellToolbarHandle {
        self.toolbar_handle.as_ref().expect("toolbar mounted")
    }

    pub fn overview_view(&self) -> Option<&OverviewView> {
        self.overview_visible
            .then_some(self.overview_view.as_ref())
            .flatten()
    }

    pub fn factors_view(&self) -> Option<&FactorsView> {
        self.factors_visible
            .then_some(self.factors_view.as_ref())
            .flatten()
    }

    pub fn push_action(&self, action: ViewAction) {
        self.actions_queue.borrow_mut().push(action);
    }

    fn viewport_mut(&mut self, market: SentimentMarket) -> (&mut SentimentViewport, &mut bool) {
        match market {
            SentimentMarket::Crypto => (&mut self.crypto_viewport, &mut self.crypto_viewport_init),
            SentimentMarket::UsStocks => (&mut self.us_viewport, &mut self.us_viewport_init),
        }
    }

    fn ensure_stream_service(&mut self, ctx: &WidgetContext<'_>) -> bool {
        if self.data_source.is_none() {
            self.data_source = ctx.host.service::<dyn KytrixDataSource>();
        }
        if self.stream_service.is_none()
            && let Some(data_source) = &self.data_source
        {
            self.stream_service = Some(FearAndGreedStreamService::new(
                Arc::clone(data_source),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }

        if self.account_id.is_none() {
            return false;
        }
        if let Some(service) = &mut self.stream_service {
            service.start();
            self.stream_connecting = true;
            self.error = None;
            return true;
        }
        false
    }

    fn ensure_price_services(&mut self, ctx: &WidgetContext<'_>) {
        if self.market_data.is_none() {
            self.market_data = ctx.host.service::<dyn MarketDataSource>();
        }
        if self.catalog_reader.is_none() {
            self.catalog_reader = ctx.host.service::<dyn CatalogReader>();
            let host_cat_gen = ctx.host.catalog.generation();
            let reader_cat_gen = self
                .catalog_reader
                .as_ref()
                .map_or(0, |r| r.snapshot().generation());
            self.last_catalog_gen = host_cat_gen ^ (reader_cat_gen.rotate_left(17));
        }
        if self.price_service.is_none()
            && let Some(market_data) = &self.market_data
        {
            self.price_service = Some(PriceOverlayService::new(
                Arc::clone(market_data),
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn sync_account(&mut self, ctx: &WidgetContext<'_>) {
        let cur_gen = ctx.host.account.generation();
        if cur_gen == self.last_account_gen {
            return;
        }
        self.last_account_gen = cur_gen;
        let next_account = ctx.host.account.current();
        if next_account == self.account_id {
            return;
        }
        self.account_id = next_account;
        if self.account_id.is_none() {
            if let Some(svc) = &mut self.stream_service {
                svc.stop();
            }
            if let Some(svc) = &mut self.price_service {
                svc.cancel();
            }
            self.active_price_request = None;
            self.active_price_series = None;
            self.price_status = PriceOverlayStatus::Disabled;
            self.price_cache.clear();
            self.snapshot = None;
            self.analytics = DualMarketAnalytics::default();
            self.stream_connecting = false;
            self.error = None;
            self.pending_dirty.insert(DirtyFlags::ANALYTICS);
            self.pending_dirty.insert(DirtyFlags::STATUS);
        } else if self.ensure_stream_service(ctx) {
            self.pending_dirty.insert(DirtyFlags::STATUS);
        }
    }

    fn sync_catalog_and_venues(&mut self, ctx: &WidgetContext<'_>) {
        let host_cat_gen = ctx.host.catalog.generation();
        let reader_cat_gen = self
            .catalog_reader
            .as_ref()
            .map_or(0, |r| r.snapshot().generation());
        let cat_gen = host_cat_gen ^ (reader_cat_gen.rotate_left(17));
        let venue_gen = ctx.host.venue_states.generation();

        let cat_changed = cat_gen != self.last_catalog_gen;
        let venue_changed = venue_gen != self.last_venue_gen;
        if !cat_changed && !venue_changed {
            return;
        }

        if cat_changed {
            self.last_catalog_gen = cat_gen;
            self.price_cache.retain_catalog_generation(cat_gen);
            self.active_price_series = None;
            self.active_price_request = None;
            if let Some(svc) = &mut self.price_service {
                svc.cancel();
            }
        }
        self.last_venue_gen = venue_gen;
        if self.config.show_price_overlay || self.layers_popover.is_some() {
            self.pending_dirty.insert(DirtyFlags::PRICE_OVERLAY);
        }
    }

    fn ensure_body_shell(&mut self, ctx: &mut WidgetContext<'_>, compact_toolbar: bool) -> NodeId {
        if self.toolbar_handle.is_none() {
            let toolbar = ShellToolbarHandle::mount(
                &mut ctx.ui,
                self.body_slot,
                &self.config,
                compact_toolbar,
                &ctx.host.language,
                &self.action_sink,
            );
            self.toolbar_handle = Some(toolbar);
            self.toolbar_mounts += 1;
        }
        if let Some(host) = self.content_host {
            return host;
        }
        let host = ctx.ui.mount_box(
            self.body_slot,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        self.content_host = Some(host);
        host
    }

    fn drain_stream_events(&mut self) {
        let Some(svc) = &mut self.stream_service else {
            return;
        };
        let events = svc.drain_events();
        for ev in events {
            match ev {
                FearAndGreedStreamEvent::Connecting => {
                    let changed = !self.stream_connecting || self.error.is_some();
                    self.stream_connecting = true;
                    if changed {
                        self.pending_dirty.insert(DirtyFlags::STATUS);
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    }
                }
                FearAndGreedStreamEvent::Active => {
                    self.stream_connecting = false;
                    self.error = None;
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                }
                FearAndGreedStreamEvent::Loaded(snapshot) => {
                    let was_connecting = self.stream_connecting;
                    let had_error = self.error.is_some();
                    self.stream_connecting = false;
                    self.error = None;
                    let changed = self.snapshot.as_deref() != Some(&*snapshot);
                    if changed {
                        self.snapshot = Some(snapshot);
                        self.pending_dirty.insert(DirtyFlags::ANALYTICS);
                        self.pending_dirty.insert(DirtyFlags::PRICE_OVERLAY);
                        self.pending_dirty.insert(DirtyFlags::STATUS);
                    } else if was_connecting || had_error {
                        self.pending_dirty.insert(DirtyFlags::STATUS);
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    }
                }
                FearAndGreedStreamEvent::Failed(err) => {
                    if err.is_entitlement_required() && self.snapshot.take().is_some() {
                        self.analytics = DualMarketAnalytics::default();
                        self.pending_dirty.insert(DirtyFlags::VIEW_MODE);
                    }
                    self.stream_connecting = false;
                    self.error = Some(err);
                    self.pending_dirty.insert(DirtyFlags::STATUS);
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                }
            }
        }
    }

    fn drain_price_events(&mut self) {
        let Some(svc) = &mut self.price_service else {
            return;
        };
        let events = svc.drain_events();
        for ev in events {
            match ev {
                PriceOverlayEvent::Page {
                    request_gen,
                    market,
                    listing,
                    catalog_generation,
                    candles,
                    done,
                    exhausted,
                    ..
                } => {
                    let matches_active = self
                        .active_price_request
                        .as_ref()
                        .is_some_and(|(rg, _, _, _, _)| *rg == request_gen);
                    if !matches_active
                        || market != self.config.active_market
                        || !self.config.show_price_overlay
                    {
                        continue;
                    }
                    let Some(store) = self.analytics.store(market) else {
                        continue;
                    };
                    let aligned = self.price_cache.merge_page(
                        market,
                        &listing,
                        catalog_generation,
                        &store.epoch_days,
                        &candles,
                        exhausted,
                    );
                    self.active_price_series = Some(aligned);
                    if done {
                        self.active_price_request = None;
                        self.price_status = PriceOverlayStatus::Ready(listing);
                    } else {
                        self.price_status = PriceOverlayStatus::Loading(listing);
                    }
                    self.pending_dirty.insert(
                        DirtyFlags::CONTROLS
                            | DirtyFlags::OVERVIEW_BASE
                            | DirtyFlags::OVERVIEW_HOVER,
                    );
                }
                PriceOverlayEvent::Failed {
                    request_gen,
                    market,
                    listing,
                    ..
                } => {
                    let matches_active = self
                        .active_price_request
                        .as_ref()
                        .is_some_and(|(rg, _, _, _, _)| *rg == request_gen);
                    if !matches_active || market != self.config.active_market {
                        continue;
                    }
                    self.active_price_request = None;
                    self.active_price_series = None;
                    self.price_status = PriceOverlayStatus::Failed(listing);
                    self.pending_dirty.insert(
                        DirtyFlags::CONTROLS
                            | DirtyFlags::OVERVIEW_BASE
                            | DirtyFlags::OVERVIEW_HOVER,
                    );
                }
            }
        }
    }

    fn drain_pending_overlay_pick(&mut self, ctx: &mut WidgetContext<'_>) {
        let Some(listing) = self.pending_overlay_pick.borrow_mut().take() else {
            return;
        };
        let market = self.config.active_market;
        let was_enabled = self.config.show_price_overlay;
        self.config.show_price_overlay = true;
        let symbol_changed = self.config.set_overlay_symbol(market, Some(listing));
        if !was_enabled || symbol_changed {
            ctx.mark_config_dirty();
            self.pending_dirty.insert(
                DirtyFlags::CONTROLS
                    | DirtyFlags::PRICE_OVERLAY
                    | DirtyFlags::OVERVIEW_BASE
                    | DirtyFlags::OVERVIEW_HOVER,
            );
        }
    }

    fn rebuild_analytics(&mut self) {
        self.analytics_rebuilds += 1;
        let Some(snap) = &self.snapshot else {
            self.analytics = DualMarketAnalytics::default();
            return;
        };
        let crypto = snap.crypto.as_ref().map(MarketSeriesStore::from_crypto);
        let us_stocks = snap
            .us_stocks
            .as_ref()
            .map(MarketSeriesStore::from_us_stocks);
        let mut cnn_factors: [Option<CnnFactorStore>; 7] = Default::default();
        if let Some(us) = &snap.us_stocks {
            for ind in &us.indicators {
                cnn_factors[ind.kind.index()] = Some(CnnFactorStore::from_data(ind));
            }
        }
        self.analytics = DualMarketAnalytics::from_stores(crypto, us_stocks, cnn_factors);

        if let Some(c) = &self.analytics.crypto {
            let preset = self.config.range_preset;
            if !self.crypto_viewport_init {
                self.crypto_viewport
                    .apply_range_preset(preset, &c.epoch_days);
                self.crypto_viewport_init = true;
            } else {
                self.crypto_viewport
                    .reconcile_after_snapshot(&c.epoch_days, preset);
            }
        }
        if let Some(u) = &self.analytics.us_stocks {
            let preset = self.config.range_preset;
            if !self.us_viewport_init {
                self.us_viewport.apply_range_preset(preset, &u.epoch_days);
                self.us_viewport_init = true;
            } else {
                self.us_viewport
                    .reconcile_after_snapshot(&u.epoch_days, preset);
            }
        }
    }

    fn resolve_and_sync_price_overlay(&mut self, ctx: &WidgetContext<'_>) {
        if !self.config.show_price_overlay {
            self.active_price_series = None;
            self.price_status = PriceOverlayStatus::Disabled;
            self.active_price_request = None;
            if let Some(svc) = &mut self.price_service {
                svc.cancel();
            }
            return;
        }

        self.ensure_price_services(ctx);
        let market = self.config.active_market;
        let cat_snap = self.catalog_reader.as_ref().map(|r| r.snapshot());
        let configured = self.config.overlay_symbol(market);
        let resolution = resolve_overlay_listing(market, configured, cat_snap.as_deref(), |v| {
            (ctx.host.venue_state(v), ctx.host.needs_credentials(v))
        });

        let listing = match resolution {
            OverlayResolution::Ready(key) => key,
            OverlayResolution::Connecting(venue) => {
                self.active_price_series = None;
                self.active_price_request = None;
                if let Some(svc) = &mut self.price_service {
                    svc.cancel();
                }
                self.price_status = PriceOverlayStatus::Connecting(venue);
                return;
            }
            OverlayResolution::NeedsConnect(venue) => {
                self.active_price_series = None;
                self.active_price_request = None;
                if let Some(svc) = &mut self.price_service {
                    svc.cancel();
                }
                self.price_status = PriceOverlayStatus::NeedsConnect(venue);
                return;
            }
            OverlayResolution::NeedsCredentials(venue) => {
                self.active_price_series = None;
                self.active_price_request = None;
                if let Some(svc) = &mut self.price_service {
                    svc.cancel();
                }
                self.price_status = PriceOverlayStatus::NeedsCredentials(venue);
                return;
            }
            OverlayResolution::Unavailable => {
                self.active_price_series = None;
                self.active_price_request = None;
                if let Some(svc) = &mut self.price_service {
                    svc.cancel();
                }
                self.price_status = PriceOverlayStatus::Unavailable;
                return;
            }
        };

        let Some(store) = self.analytics.store(market) else {
            self.active_price_series = None;
            self.active_price_request = None;
            if let Some(svc) = &mut self.price_service {
                svc.cancel();
            }
            self.price_status = PriceOverlayStatus::Unavailable;
            return;
        };

        let cat_gen = self.last_catalog_gen;
        let series_len = store.len();
        let last_day = store.epoch_days.last().copied().unwrap_or(0);
        let vp = match market {
            SentimentMarket::Crypto => &self.crypto_viewport,
            SentimentMarket::UsStocks => &self.us_viewport,
        };
        let (vis_start, _) = vp.visible_slice_bounds();
        let vis_start_day = store.epoch_days.get(vis_start).copied().unwrap_or(0);
        let default_end_ms = i64::from(last_day + 1) * MS_PER_DAY - 1;

        match self.price_cache.lookup(
            market,
            &listing,
            cat_gen,
            series_len,
            last_day,
            vis_start_day,
        ) {
            PriceCacheLookup::FullHit(aligned) => {
                if self
                    .active_price_request
                    .as_ref()
                    .is_some_and(|(_, m, l, cg, _)| *m != market || *l != listing || *cg != cat_gen)
                {
                    self.active_price_request = None;
                    if let Some(svc) = &mut self.price_service {
                        svc.cancel();
                    }
                }
                self.active_price_series = Some(aligned);
                self.price_status = PriceOverlayStatus::Ready(listing);
            }
            PriceCacheLookup::PartialHit {
                aligned,
                earliest_open_time_ms,
            } => {
                self.active_price_series = Some(aligned);
                let in_flight_covers =
                    self.active_price_request
                        .as_ref()
                        .is_some_and(|(_, m, l, cg, req_target)| {
                            *m == market
                                && *l == listing
                                && *cg == cat_gen
                                && *req_target <= vis_start_day
                        });
                if in_flight_covers {
                    self.price_status = PriceOverlayStatus::Loading(listing);
                    return;
                }
                let Some(svc) = &mut self.price_service else {
                    self.active_price_series = None;
                    self.price_status = PriceOverlayStatus::Unavailable;
                    return;
                };
                let initial_end_ms =
                    earliest_open_time_ms.map_or(default_end_ms, |ms| ms.saturating_sub(1));
                self.price_fetches += 1;
                let req_gen = svc.fetch_candles_range(
                    market,
                    listing.clone(),
                    cat_gen,
                    vis_start_day,
                    initial_end_ms,
                );
                self.active_price_request =
                    Some((req_gen, market, listing.clone(), cat_gen, vis_start_day));
                self.price_status = PriceOverlayStatus::Loading(listing);
            }
            PriceCacheLookup::Miss => {
                let in_flight_covers =
                    self.active_price_request
                        .as_ref()
                        .is_some_and(|(_, m, l, cg, req_target)| {
                            *m == market
                                && *l == listing
                                && *cg == cat_gen
                                && *req_target <= vis_start_day
                        });
                if in_flight_covers {
                    self.price_status = PriceOverlayStatus::Loading(listing);
                    return;
                }
                let Some(svc) = &mut self.price_service else {
                    self.active_price_series = None;
                    self.price_status = PriceOverlayStatus::Unavailable;
                    return;
                };
                self.price_fetches += 1;
                let req_gen = svc.fetch_candles_range(
                    market,
                    listing.clone(),
                    cat_gen,
                    vis_start_day,
                    default_end_ms,
                );
                self.active_price_request =
                    Some((req_gen, market, listing.clone(), cat_gen, vis_start_day));
                self.active_price_series = None;
                self.price_status = PriceOverlayStatus::Loading(listing);
            }
        }
    }

    fn maybe_request_price_backfill(&mut self) {
        if !self.config.show_price_overlay {
            return;
        }
        let market = self.config.active_market;
        let Some(store) = self.analytics.store(market) else {
            return;
        };
        let vp = match market {
            SentimentMarket::Crypto => &self.crypto_viewport,
            SentimentMarket::UsStocks => &self.us_viewport,
        };
        let (vis_start, _) = vp.visible_slice_bounds();
        let Some(&vis_start_day) = store.epoch_days.get(vis_start) else {
            return;
        };
        let listing = match &self.price_status {
            PriceOverlayStatus::Ready(k) | PriceOverlayStatus::Loading(k) => k.clone(),
            _ => return,
        };
        let last_day = store.epoch_days.last().copied().unwrap_or(0);
        let cat_gen = self.last_catalog_gen;
        if let PriceCacheLookup::FullHit(aligned) = self.price_cache.lookup(
            market,
            &listing,
            cat_gen,
            store.len(),
            last_day,
            vis_start_day,
        ) {
            self.active_price_series = Some(aligned);
            return;
        }
        let in_flight_covers =
            self.active_price_request
                .as_ref()
                .is_some_and(|(_, m, l, cg, req_target)| {
                    *m == market && *l == listing && *cg == cat_gen && *req_target <= vis_start_day
                });
        if !in_flight_covers {
            self.pending_dirty.insert(DirtyFlags::PRICE_OVERLAY);
        }
    }

    fn drain_actions(&mut self, ctx: &mut WidgetContext<'_>) {
        let actions: Vec<ViewAction> = std::mem::take(&mut *self.actions_queue.borrow_mut());
        for action in actions {
            self.handle_action(action, ctx);
        }
    }

    fn handle_action(&mut self, action: ViewAction, ctx: &mut WidgetContext<'_>) {
        match action {
            ViewAction::SelectMarket(market) => {
                if self.config.active_market != market {
                    self.config.active_market = market;
                    self.overview_hover_local = None;
                    self.last_overview_hover_idx = None;
                    self.last_overview_hover_cursor = None;
                    self.factor_hover_local = None;
                    self.last_factor_hover_idx = None;
                    self.last_factor_hover_cursor = None;
                    self.pending_dirty.remove(
                        DirtyFlags::OVERVIEW_HOVER_CURSOR | DirtyFlags::FACTOR_HOVER_CURSOR,
                    );
                    self.drag_state = None;
                    self.active_price_request = None;
                    if let Some(svc) = &mut self.price_service {
                        svc.cancel();
                    }
                    self.dismiss_all_popovers(ctx);
                    ctx.mark_config_dirty();
                    self.pending_dirty.insert(
                        DirtyFlags::VIEW_MODE
                            | DirtyFlags::CONTROLS
                            | DirtyFlags::OVERVIEW_SUMMARY
                            | DirtyFlags::PRICE_OVERLAY
                            | DirtyFlags::OVERVIEW_BASE,
                    );
                    if self.overview_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                    }
                    if self.factor_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                    }
                }
            }
            ViewAction::SelectUsView(mode) => {
                if self.config.us_view != mode {
                    self.config.us_view = mode;
                    self.overview_hover_local = None;
                    self.last_overview_hover_idx = None;
                    self.last_overview_hover_cursor = None;
                    self.factor_hover_local = None;
                    self.last_factor_hover_idx = None;
                    self.last_factor_hover_cursor = None;
                    self.pending_dirty.remove(
                        DirtyFlags::OVERVIEW_HOVER_CURSOR | DirtyFlags::FACTOR_HOVER_CURSOR,
                    );
                    self.drag_state = None;
                    self.dismiss_all_popovers(ctx);
                    ctx.mark_config_dirty();
                    self.pending_dirty
                        .insert(DirtyFlags::VIEW_MODE | DirtyFlags::CONTROLS);
                    if self.overview_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                    }
                    if self.factor_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                    }
                }
            }
            ViewAction::SelectRange(preset) => {
                if self.config.range_preset != preset {
                    self.config.range_preset = preset;
                    ctx.mark_config_dirty();
                }
                if let Some(c) = &self.analytics.crypto {
                    self.crypto_viewport
                        .apply_range_preset(preset, &c.epoch_days);
                    self.crypto_viewport_init = true;
                }
                if let Some(u) = &self.analytics.us_stocks {
                    self.us_viewport.apply_range_preset(preset, &u.epoch_days);
                    self.us_viewport_init = true;
                }
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::DISTRIBUTION | DirtyFlags::OVERVIEW_BASE,
                );
                if self.overview_hover_local.is_some() || self.overview_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                }
                self.maybe_request_price_backfill();
            }
            ViewAction::SelectCnnIndicator(kind) => {
                if self.config.selected_cnn_indicator != kind {
                    self.config.selected_cnn_indicator = kind;
                    self.factor_hover_local = None;
                    self.last_factor_hover_idx = None;
                    self.last_factor_hover_cursor = None;
                    self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER_CURSOR);
                    ctx.mark_config_dirty();
                    self.pending_dirty
                        .insert(DirtyFlags::FACTOR_SELECTION | DirtyFlags::FACTOR_BASE);
                    if self.factor_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                    }
                }
            }
            ViewAction::ToggleZoneBands => {
                self.config.show_zone_bands = !self.config.show_zone_bands;
                ctx.mark_config_dirty();
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE | DirtyFlags::OVERVIEW_HOVER,
                );
            }
            ViewAction::ToggleMa7 => {
                self.config.show_ma7 = !self.config.show_ma7;
                ctx.mark_config_dirty();
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE | DirtyFlags::OVERVIEW_HOVER,
                );
            }
            ViewAction::ToggleMa30 => {
                self.config.show_ma30 = !self.config.show_ma30;
                ctx.mark_config_dirty();
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE | DirtyFlags::OVERVIEW_HOVER,
                );
            }
            ViewAction::ToggleCrossMarket => {
                let has_comparison = self
                    .analytics
                    .comparison_store(self.config.active_market)
                    .is_some();
                if !self.config.show_cross_market && !has_comparison {
                    return;
                }
                self.config.show_cross_market = !self.config.show_cross_market;
                ctx.mark_config_dirty();
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE | DirtyFlags::OVERVIEW_HOVER,
                );
            }
            ViewAction::TogglePriceOverlay => {
                self.ensure_price_services(ctx);
                self.config.show_price_overlay = !self.config.show_price_overlay;
                if self.config.show_price_overlay {
                    let market = self.config.active_market;
                    let cat_snap = self.catalog_reader.as_ref().map(|r| r.snapshot());
                    let configured = self.config.overlay_symbol(market);
                    if let OverlayResolution::NeedsConnect(venue) =
                        resolve_overlay_listing(market, configured, cat_snap.as_deref(), |v| {
                            (ctx.host.venue_state(v), ctx.host.needs_credentials(v))
                        })
                    {
                        ctx.request_venue_action(VenueHostRequest::Connect(venue));
                    }
                }
                ctx.mark_config_dirty();
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS
                        | DirtyFlags::PRICE_OVERLAY
                        | DirtyFlags::OVERVIEW_BASE
                        | DirtyFlags::OVERVIEW_HOVER,
                );
            }
            ViewAction::SetPriceLogScale(log_scale) => {
                if self.config.price_log_scale != log_scale {
                    self.config.price_log_scale = log_scale;
                    ctx.mark_config_dirty();
                    self.pending_dirty
                        .insert(DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE);
                    if self.overview_hover_local.is_some() || self.overview_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                    }
                }
            }
            ViewAction::OpenOverlayPicker => {
                if !self.config.show_price_overlay {
                    return;
                }
                if let Some(pop) = self.layers_popover.take() {
                    pop.dismiss(ctx.ui.window);
                }
                self.active_picker = None;
                let market = self.config.active_market;
                let current = self
                    .config
                    .overlay_symbol(market)
                    .cloned()
                    .or_else(|| match &self.price_status {
                        PriceOverlayStatus::Ready(k) | PriceOverlayStatus::Loading(k) => {
                            Some(k.clone())
                        }
                        _ => None,
                    })
                    .map(InstrumentSelection::new);
                let req = InstrumentPickerRequest {
                    pane_id: ctx.pane_id.clone(),
                    tab_id: None,
                    current,
                    capability: InstrumentCapabilitySpec::new(CapabilityId::Candlesticks),
                    purpose: InstrumentPickerPurpose::ReplaceTab,
                };
                let pending = Rc::clone(&self.pending_overlay_pick);
                let dispatcher = ctx.host.dispatcher.clone();
                let handle = ctx.host.open_instrument_picker(
                    req,
                    Box::new(move |selection| {
                        *pending.borrow_mut() = Some(selection.listing);
                        dispatcher.wake();
                    }),
                );
                self.active_picker = Some(handle);
                self.drain_pending_overlay_pick(ctx);
                self.pending_dirty.insert(DirtyFlags::CONTROLS);
            }
            ViewAction::ResetOverlaySymbol => {
                if !self.config.show_price_overlay {
                    return;
                }
                let market = self.config.active_market;
                if self.config.set_overlay_symbol(market, None) {
                    ctx.mark_config_dirty();
                    self.pending_dirty.insert(
                        DirtyFlags::CONTROLS
                            | DirtyFlags::PRICE_OVERLAY
                            | DirtyFlags::OVERVIEW_BASE
                            | DirtyFlags::OVERVIEW_HOVER,
                    );
                }
            }
            ViewAction::RequestOverlayVenueAction(req) => {
                ctx.request_venue_action(req);
            }
            ViewAction::ToggleLayersPopover => {
                if let Some(pop) = self.layers_popover.take() {
                    pop.dismiss(ctx.ui.window);
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                } else {
                    let Some(anchor) = self
                        .toolbar_handle
                        .as_ref()
                        .map(ShellToolbarHandle::layers_anchor)
                    else {
                        return;
                    };
                    self.dismiss_all_popovers(ctx);
                    self.ensure_price_services(ctx);
                    let has_comparison = self
                        .analytics
                        .comparison_store(self.config.active_market)
                        .is_some();
                    let pop = open_layers_popover(
                        &mut ctx.ui,
                        anchor,
                        &self.config,
                        has_comparison,
                        &self.price_status,
                        &ctx.host.language,
                        &self.action_sink,
                    );
                    self.layers_popover = Some(pop);
                    self.pending_dirty.insert(DirtyFlags::CONTROLS);
                }
            }
            ViewAction::LayersPopoverDismissed => {
                self.layers_popover = None;
                self.pending_dirty.insert(DirtyFlags::CONTROLS);
            }
            ViewAction::ToggleMethodologyPopover => {
                if self.config.is_factors_view() {
                    return;
                }
                if let Some(pop) = self.methodology_popover.take() {
                    pop.dismiss(ctx.ui.window);
                } else {
                    let Some(anchor) = self.overview_view().map(OverviewView::methodology_anchor)
                    else {
                        return;
                    };
                    self.dismiss_all_popovers(ctx);
                    let pop = open_methodology_popover(
                        &mut ctx.ui,
                        anchor,
                        self.config.active_market,
                        &ctx.host.language,
                        &self.action_sink,
                    );
                    self.methodology_popover = Some(pop);
                }
            }
            ViewAction::MethodologyPopoverDismissed => {
                self.methodology_popover = None;
            }
            ViewAction::JumpToLatest => {
                let market = self.config.active_market;
                let preset = self.config.range_preset;
                let epoch_days = self
                    .analytics
                    .store(market)
                    .map(|s| s.epoch_days.clone())
                    .unwrap_or_default();
                if !epoch_days.is_empty() {
                    let (vp, _) = self.viewport_mut(market);
                    vp.jump_to_latest(preset, &epoch_days);
                }
                self.pending_dirty.insert(
                    DirtyFlags::CONTROLS | DirtyFlags::DISTRIBUTION | DirtyFlags::OVERVIEW_BASE,
                );
                if self.overview_hover_local.is_some() || self.overview_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                }
                self.maybe_request_price_backfill();
            }
            ViewAction::LocateHistoryIdx(target_idx) => {
                let market = self.config.active_market;
                let cur_preset = self.config.range_preset;
                let epoch_days = self
                    .analytics
                    .store(market)
                    .map(|s| s.epoch_days.clone())
                    .unwrap_or_default();
                if !epoch_days.is_empty() {
                    let expanded = {
                        let (vp, init) = self.viewport_mut(market);
                        *init = true;
                        vp.locate_history_index(target_idx, &epoch_days, cur_preset)
                    };
                    if let Some(new_preset) = expanded
                        && self.config.range_preset != new_preset
                    {
                        self.config.range_preset = new_preset;
                        ctx.mark_config_dirty();
                    }
                    self.pending_dirty.insert(
                        DirtyFlags::CONTROLS | DirtyFlags::DISTRIBUTION | DirtyFlags::OVERVIEW_BASE,
                    );
                    if self.overview_hover_local.is_some() || self.overview_hover_shown {
                        self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                    }
                    self.maybe_request_price_backfill();
                }
            }
            ViewAction::OverviewPlotPointerMove(pos) => {
                if let Some(DragState::Pan { last_x, moved }) = self.drag_state {
                    let dx = pos.x.0 - last_x;
                    if dx.abs() > 1.0 {
                        self.drag_state = Some(DragState::Pan {
                            last_x: pos.x.0,
                            moved: true,
                        });
                        let plot_w = self
                            .last_overview_base
                            .as_ref()
                            .map_or(200.0, |b| b.plot.width);
                        let market = self.config.active_market;
                        let (vp, _) = self.viewport_mut(market);
                        let was_at_latest = vp.is_at_latest();
                        if vp.pan_by_px(f64::from(dx), plot_w) {
                            if was_at_latest != vp.is_at_latest() {
                                self.pending_dirty.insert(DirtyFlags::CONTROLS);
                            }
                            self.pending_dirty
                                .insert(DirtyFlags::DISTRIBUTION | DirtyFlags::OVERVIEW_BASE);
                            self.maybe_request_price_backfill();
                        }
                    } else if !moved {
                        self.drag_state = Some(DragState::Pan {
                            last_x: pos.x.0,
                            moved: false,
                        });
                    }
                    return;
                }
                let next_idx = self.snapped_overview_hover_idx(pos.x.0, pos.y.0);
                if next_idx.is_some()
                    && next_idx == self.last_overview_hover_idx
                    && self.overview_hover_shown
                    && !self.pending_dirty.contains(DirtyFlags::OVERVIEW_BASE)
                    && !self.pending_dirty.contains(DirtyFlags::OVERVIEW_HOVER)
                {
                    if let Some((lx, ly)) = self.last_overview_hover_cursor
                        && (pos.x.0 - lx).abs() < 0.5
                        && (pos.y.0 - ly).abs() < 0.5
                    {
                        return;
                    }
                    self.overview_hover_local = Some((pos.x.0, pos.y.0));
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER_CURSOR);
                    return;
                }
                self.overview_hover_local = Some((pos.x.0, pos.y.0));
                if self.pending_dirty.contains(DirtyFlags::OVERVIEW_BASE)
                    || next_idx != self.last_overview_hover_idx
                    || (next_idx.is_some() != self.overview_hover_shown)
                {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                    self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER_CURSOR);
                }
            }
            ViewAction::OverviewPlotPointerLeave => {
                self.last_overview_hover_cursor = None;
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER_CURSOR);
                if self.drag_state.is_none()
                    && (self.overview_hover_local.take().is_some() || self.overview_hover_shown)
                {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                }
            }
            ViewAction::OverviewPlotPointerDown(pos) => {
                self.last_overview_hover_cursor = None;
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER_CURSOR);
                self.drag_state = Some(DragState::Pan {
                    last_x: pos.x.0,
                    moved: false,
                });
                if self.overview_hover_local.take().is_some() || self.overview_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                }
            }
            ViewAction::OverviewPlotPointerUp => {
                self.drag_state = None;
            }
            ViewAction::OverviewPlotWheel {
                position,
                delta_x,
                delta_y,
            } => {
                let delta = if delta_y.abs() >= delta_x.abs() {
                    delta_y
                } else {
                    delta_x
                };
                let plot = self.last_overview_base.as_ref().map(|b| b.plot);
                let anchor_norm = if let Some(p) = plot
                    && p.width > 1.0
                {
                    f64::from(ui::math::clamp_f32(
                        (position.x.0 - p.x) / p.width,
                        0.0,
                        1.0,
                    ))
                } else {
                    0.5
                };
                let market = self.config.active_market;
                let (vp, _) = self.viewport_mut(market);
                let was_at_latest = vp.is_at_latest();
                if vp.zoom_at(anchor_norm, f64::from(delta)) {
                    let now_at_latest = vp.is_at_latest();
                    self.overview_hover_local = Some((position.x.0, position.y.0));
                    if was_at_latest != now_at_latest {
                        self.pending_dirty.insert(DirtyFlags::CONTROLS);
                    }
                    self.pending_dirty.insert(
                        DirtyFlags::DISTRIBUTION
                            | DirtyFlags::OVERVIEW_BASE
                            | DirtyFlags::OVERVIEW_HOVER,
                    );
                    self.maybe_request_price_backfill();
                }
            }
            ViewAction::OverviewXAxisPointerDown {
                position,
                click_count,
            } => {
                if click_count >= 2 {
                    self.drag_state = None;
                    self.handle_action(ViewAction::JumpToLatest, ctx);
                    return;
                }
                let plot_w = self
                    .last_overview_base
                    .as_ref()
                    .map_or(200.0, |b| b.plot.width)
                    .max(1.0);
                let anchor_norm = f64::from(ui::math::clamp_f32(position.x.0 / plot_w, 0.0, 1.0));
                let vp = *self.active_viewport();
                self.drag_state = Some(DragState::XAxisZoom {
                    start_x: position.x.0,
                    init_start: vp.start_idx,
                    init_end: vp.end_idx,
                    anchor_norm,
                });
            }
            ViewAction::OverviewXAxisPointerMove(position) => {
                if let Some(DragState::XAxisZoom {
                    start_x,
                    init_start,
                    init_end,
                    anchor_norm,
                }) = self.drag_state
                {
                    let dx = f64::from(position.x.0 - start_x);
                    let market = self.config.active_market;
                    let (vp, _) = self.viewport_mut(market);
                    let was_at_latest = vp.is_at_latest();
                    if vp.zoom_from_xaxis_drag(init_start, init_end, dx, anchor_norm) {
                        if was_at_latest != vp.is_at_latest() {
                            self.pending_dirty.insert(DirtyFlags::CONTROLS);
                        }
                        self.pending_dirty
                            .insert(DirtyFlags::DISTRIBUTION | DirtyFlags::OVERVIEW_BASE);
                        self.maybe_request_price_backfill();
                    }
                }
            }
            ViewAction::OverviewXAxisPointerUp => {
                self.drag_state = None;
            }
            ViewAction::FactorPlotPointerMove(pos) => {
                let next_idx = self.snapped_factor_hover_idx(pos.x.0, pos.y.0);
                if next_idx.is_some()
                    && next_idx == self.last_factor_hover_idx
                    && self.factor_hover_shown
                    && !self.pending_dirty.contains(DirtyFlags::FACTOR_BASE)
                    && !self.pending_dirty.contains(DirtyFlags::FACTOR_HOVER)
                {
                    if let Some((lx, ly)) = self.last_factor_hover_cursor
                        && (pos.x.0 - lx).abs() < 0.5
                        && (pos.y.0 - ly).abs() < 0.5
                    {
                        return;
                    }
                    self.factor_hover_local = Some((pos.x.0, pos.y.0));
                    self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER_CURSOR);
                    return;
                }
                self.factor_hover_local = Some((pos.x.0, pos.y.0));
                if self.pending_dirty.contains(DirtyFlags::FACTOR_BASE)
                    || next_idx != self.last_factor_hover_idx
                    || (next_idx.is_some() != self.factor_hover_shown)
                {
                    self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                    self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER_CURSOR);
                }
            }
            ViewAction::FactorPlotPointerLeave => {
                self.last_factor_hover_cursor = None;
                self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER_CURSOR);
                if self.factor_hover_local.take().is_some() || self.factor_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                }
            }
        }
    }

    fn dismiss_all_popovers(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(p) = self.layers_popover.take() {
            p.dismiss(ctx.ui.window);
        }
        if let Some(p) = self.methodology_popover.take() {
            p.dismiss(ctx.ui.window);
        }
    }

    fn current_body_width(&self, ctx: &WidgetContext<'_>) -> f32 {
        let node_w = ctx
            .ui
            .window
            .node_geometry(self.body_slot)
            .map_or(0.0, |g| g.local_rect.size.width.0.max(0.0));
        let width = if node_w > 1.0 {
            node_w
        } else {
            ctx.ui.window.viewport().width.0.max(0.0)
        };
        if width <= 1.0 {
            self.last_body_width
        } else {
            width
        }
    }

    fn clear_empty_notice(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(node) = self.empty_market_notice.take() {
            if ctx.ui.window.is_alive(node) {
                ctx.ui.window.remove_node(node);
            }
            self.node_churn_count += 1;
        }
    }

    fn ensure_empty_notice(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        compact_toolbar: bool,
        market: SentimentMarket,
    ) {
        if self.empty_market_notice.is_some() {
            return;
        }
        let content_host = self.ensure_body_shell(ctx, compact_toolbar);
        let title_key = match market {
            SentimentMarket::Crypto => "widget.fear_and_greed.empty.crypto_title",
            SentimentMarket::UsStocks => "widget.fear_and_greed.empty.us_title",
        };
        let node = EmptyState::new(ctx.host.language.text(title_key))
            .description(ctx.host.language.text("widget.fear_and_greed.empty.body"))
            .icon(Some(IconName::Compass))
            .mount(&mut ctx.ui, content_host);
        self.empty_market_notice = Some(node);
        self.node_churn_count += 1;
    }

    fn snapped_overview_hover_idx(&self, local_x: f32, local_y: f32) -> Option<usize> {
        let base = self.last_overview_base.as_ref()?;
        let store = self.analytics.store(self.config.active_market)?;
        if store.is_empty()
            || !local_x.is_finite()
            || !local_y.is_finite()
            || local_x < base.plot.x
            || local_x > base.plot.x + base.plot.width
            || local_y < base.plot.y
            || local_y > base.plot.y + base.plot.height
        {
            return None;
        }
        base.proj.x_to_nearest_index(local_x)
    }

    fn snapped_factor_hover_idx(&self, local_x: f32, local_y: f32) -> Option<usize> {
        let base = self.last_factor_base.as_ref()?;
        let factor = self
            .analytics
            .cnn_factor(self.config.selected_cnn_indicator)?;
        if factor.is_empty()
            || !local_x.is_finite()
            || !local_y.is_finite()
            || local_x < base.plot.x
            || local_x > base.plot.x + base.plot.width
            || local_y < base.plot.y
            || local_y > base.plot.y + base.plot.height
        {
            return None;
        }
        base.proj.x_to_nearest_index(local_x)
    }

    fn sync_view_mode(
        &mut self,
        ctx: &mut WidgetContext<'_>,
        wide_top: bool,
        compact_toolbar: bool,
    ) {
        let active_market = self.config.active_market;
        let has_market_data = self.analytics.store(active_market).is_some();

        if !has_market_data {
            if let Some(view) = &mut self.overview_view {
                view.set_visible(ctx.ui.window, false, &ctx.ui.theme);
            }
            if let Some(view) = &mut self.factors_view {
                view.set_visible(ctx.ui.window, false, &ctx.ui.theme);
            }
            self.overview_visible = false;
            self.factors_visible = false;
            self.last_overview_base = None;
            self.last_factor_base = None;
            self.last_overview_hover_idx = None;
            self.last_overview_hover_cursor = None;
            self.overview_hover_shown = false;
            self.last_factor_hover_idx = None;
            self.last_factor_hover_cursor = None;
            self.factor_hover_shown = false;
            if self.snapshot.is_some() {
                self.ensure_empty_notice(ctx, compact_toolbar, active_market);
            } else {
                self.clear_empty_notice(ctx);
            }
            return;
        }

        let content_host = self.ensure_body_shell(ctx, compact_toolbar);
        self.clear_empty_notice(ctx);
        if self.config.is_factors_view() {
            if let Some(view) = &mut self.overview_view {
                view.set_visible(ctx.ui.window, false, &ctx.ui.theme);
            }
            self.overview_visible = false;
            if self.factors_view.is_none() {
                let view = FactorsView::mount(
                    &mut ctx.ui,
                    content_host,
                    self.config.selected_cnn_indicator,
                    &ctx.host.language,
                    &self.action_sink,
                );
                self.factors_view = Some(view);
                self.factors_view_mounts += 1;
                self.node_churn_count += 1;
                self.pending_dirty.insert(
                    DirtyFlags::FACTORS_SUMMARY
                        | DirtyFlags::FACTOR_BASE
                        | DirtyFlags::FACTOR_HOVER,
                );
            } else if let Some(view) = &mut self.factors_view {
                view.set_visible(ctx.ui.window, true, &ctx.ui.theme);
                if self.last_factor_base.is_none() {
                    self.pending_dirty.insert(DirtyFlags::FACTOR_BASE);
                }
            }
            self.factors_visible = true;
        } else {
            if let Some(view) = &mut self.factors_view {
                view.set_visible(ctx.ui.window, false, &ctx.ui.theme);
            }
            self.factors_visible = false;
            if self.overview_view.is_none() {
                let view = OverviewView::mount(
                    &mut ctx.ui,
                    content_host,
                    wide_top,
                    active_market,
                    &ctx.host.language,
                    &self.action_sink,
                );
                self.overview_view = Some(view);
                self.overview_view_mounts += 1;
                self.node_churn_count += 1;
                self.pending_dirty.insert(
                    DirtyFlags::OVERVIEW_SUMMARY
                        | DirtyFlags::OVERVIEW_BASE
                        | DirtyFlags::OVERVIEW_HOVER,
                );
            } else if let Some(view) = &mut self.overview_view {
                view.set_visible(ctx.ui.window, true, &ctx.ui.theme);
                view.apply_wide_top(ctx.ui.window, wide_top, &ctx.ui.theme);
                if self.last_overview_base.is_none() {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_BASE);
                }
            }
            self.overview_visible = true;
        }
    }

    fn current_status(&self, lang: &widget::services::LanguageState) -> (WidgetStatusState, bool) {
        let has_any = self.snapshot.as_ref().is_some_and(|s| !s.is_empty());
        if self.account_id.is_none() {
            return (WidgetStatusState::Waiting(logged_out_notice(lang)), false);
        }
        if let Some(err) = &self.error {
            if err.is_entitlement_required() {
                return (WidgetStatusState::Failed(err.to_failure_spec(lang)), false);
            }
            if has_any {
                return (WidgetStatusState::Ready, true);
            }
            return (WidgetStatusState::Failed(err.to_failure_spec(lang)), false);
        }
        if has_any {
            return (WidgetStatusState::Ready, true);
        }
        if self.stream_connecting {
            return (WidgetStatusState::Loading, false);
        }
        (WidgetStatusState::Ready, false)
    }

    fn flush_ui(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_dirty.contains(DirtyFlags::ANALYTICS) {
            self.rebuild_analytics();
            self.pending_dirty.remove(DirtyFlags::ANALYTICS);
            self.pending_dirty.insert(
                DirtyFlags::VIEW_MODE
                    | DirtyFlags::CONTROLS
                    | DirtyFlags::OVERVIEW_SUMMARY
                    | DirtyFlags::FACTORS_SUMMARY
                    | DirtyFlags::OVERVIEW_BASE
                    | DirtyFlags::OVERVIEW_HOVER
                    | DirtyFlags::FACTOR_BASE
                    | DirtyFlags::FACTOR_HOVER,
            );
        }

        if self.pending_dirty.contains(DirtyFlags::PRICE_OVERLAY) {
            self.resolve_and_sync_price_overlay(ctx);
            self.pending_dirty.remove(DirtyFlags::PRICE_OVERLAY);
            self.pending_dirty
                .insert(DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_BASE);
            if self.overview_hover_local.is_some() || self.overview_hover_shown {
                self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
            }
        }

        let body_w = self.current_body_width(ctx);
        self.last_body_width = body_w;
        let wide_top = body_w >= WIDE_TOP_BREAKPOINT_PX;
        let compact_toolbar = body_w < RANGE_SELECT_BREAKPOINT_W_PX;
        if wide_top != self.last_wide_top || compact_toolbar != self.last_compact_toolbar {
            self.last_wide_top = wide_top;
            self.last_compact_toolbar = compact_toolbar;
            self.pending_dirty.insert(
                DirtyFlags::VIEW_MODE
                    | DirtyFlags::CONTROLS
                    | DirtyFlags::OVERVIEW_BASE
                    | DirtyFlags::FACTOR_BASE,
            );
        }

        if self.pending_dirty.contains(DirtyFlags::VIEW_MODE) {
            self.sync_view_mode(ctx, wide_top, compact_toolbar);
            self.pending_dirty.remove(DirtyFlags::VIEW_MODE);
        }

        if self.overview_visible
            && let Some(view) = &self.overview_view
        {
            let (pw, ph) = view.plot_size(ctx.ui.window);
            if pw > 1.0
                && ph > 1.0
                && ((pw - self.last_overview_plot_size.width.0).abs() > 0.5
                    || (ph - self.last_overview_plot_size.height.0).abs() > 0.5)
            {
                self.last_overview_plot_size = LogicalSize::new(px(pw), px(ph));
                self.pending_dirty.insert(DirtyFlags::OVERVIEW_BASE);
                if self.overview_hover_local.is_some() || self.overview_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::OVERVIEW_HOVER);
                }
            }
        }
        if self.factors_visible
            && let Some(view) = &self.factors_view
        {
            let (pw, ph) = view.plot_size(ctx.ui.window);
            if pw > 1.0
                && ph > 1.0
                && ((pw - self.last_factor_plot_size.width.0).abs() > 0.5
                    || (ph - self.last_factor_plot_size.height.0).abs() > 0.5)
            {
                self.last_factor_plot_size = LogicalSize::new(px(pw), px(ph));
                self.pending_dirty.insert(DirtyFlags::FACTOR_BASE);
                if self.factor_hover_local.is_some() || self.factor_hover_shown {
                    self.pending_dirty.insert(DirtyFlags::FACTOR_HOVER);
                }
            }
        }

        if self.pending_dirty.contains(DirtyFlags::CONTROLS) {
            self.header_handle.sync(
                ctx.ui.window,
                self.config.active_market,
                &ctx.host.language,
                &ctx.ui.theme,
            );
            if let Some(toolbar) = &mut self.toolbar_handle {
                toolbar.sync(
                    ctx.ui.window,
                    &self.config,
                    compact_toolbar,
                    self.layers_popover.is_some(),
                    &ctx.host.language,
                    &ctx.ui.theme,
                );
            }
            self.pending_dirty.remove(DirtyFlags::CONTROLS);
            if let Some(pop) = &self.layers_popover {
                let has_comparison = self
                    .analytics
                    .comparison_store(self.config.active_market)
                    .is_some();
                pop.sync(
                    ctx.ui.window,
                    &self.config,
                    has_comparison,
                    &self.price_status,
                    &ctx.host.language,
                    &ctx.ui.theme,
                );
            }
        }

        if self.overview_visible {
            if self.pending_dirty.contains(DirtyFlags::OVERVIEW_SUMMARY) {
                if let Some(view) = &mut self.overview_view
                    && let Some(store) = self.analytics.store(self.config.active_market)
                {
                    let vp = match self.config.active_market {
                        SentimentMarket::Crypto => &self.crypto_viewport,
                        SentimentMarket::UsStocks => &self.us_viewport,
                    };
                    let (start, end) = vp.visible_slice_bounds();
                    let summary = store.window_summary(start, end, store.current_score_bps);
                    if view.sync_summary(
                        ctx.ui.window,
                        store,
                        &summary,
                        self.last_time_zone,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    ) {
                        self.gauge_state_updates += 1;
                    }
                }
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_SUMMARY);
                self.pending_dirty.remove(DirtyFlags::DISTRIBUTION);
            } else if self.pending_dirty.contains(DirtyFlags::DISTRIBUTION) {
                if let Some(view) = &mut self.overview_view
                    && let Some(store) = self.analytics.store(self.config.active_market)
                {
                    let vp = match self.config.active_market {
                        SentimentMarket::Crypto => &self.crypto_viewport,
                        SentimentMarket::UsStocks => &self.us_viewport,
                    };
                    let (start, end) = vp.visible_slice_bounds();
                    let summary = store.window_summary(start, end, store.current_score_bps);
                    view.sync_distribution(ctx.ui.window, store, &summary, &ctx.host.language);
                }
                self.pending_dirty.remove(DirtyFlags::DISTRIBUTION);
            }

            if self.pending_dirty.contains(DirtyFlags::OVERVIEW_BASE) {
                let mut resolved = false;
                if let Some(view) = &mut self.overview_view {
                    if let Some(store) = self.analytics.store(self.config.active_market) {
                        let (pw, ph) = view.plot_size(ctx.ui.window);
                        if pw > 1.0 && ph > 1.0 {
                            self.last_overview_plot_size = LogicalSize::new(px(pw), px(ph));
                            let vp = match self.config.active_market {
                                SentimentMarket::Crypto => &self.crypto_viewport,
                                SentimentMarket::UsStocks => &self.us_viewport,
                            };
                            let price_ref = if self.config.show_price_overlay {
                                self.active_price_series.as_deref()
                            } else {
                                None
                            };
                            let mut base = build_overview_base_scene(
                                store,
                                &self.analytics,
                                price_ref,
                                vp,
                                pw,
                                ph,
                                self.config.show_zone_bands,
                                self.config.show_ma7,
                                self.config.show_ma30,
                                self.config.show_cross_market,
                                self.config.show_price_overlay,
                                self.config.price_log_scale,
                                &ctx.ui.theme,
                                &ctx.host.language,
                                &mut self.scratch,
                            );
                            let show_jump = !vp.is_at_latest();
                            let has_comparison = self
                                .analytics
                                .comparison_store(self.config.active_market)
                                .is_some();
                            let price_symbol = price_ref.map(|s| s.symbol.as_str());
                            view.apply_base_scene(
                                ctx.ui.window,
                                &mut base,
                                OverviewBaseSyncArgs {
                                    market: self.config.active_market,
                                    has_comparison,
                                    price_symbol,
                                    canvas_w: pw,
                                    canvas_h: ph,
                                    show_jump_latest: show_jump,
                                },
                                &ctx.host.language,
                                &ctx.ui.theme,
                            );
                            self.last_overview_base = Some(base);
                            self.last_overview_hover_idx = None;
                            self.last_overview_hover_cursor = None;
                            self.base_chart_builds += 1;
                            resolved = true;
                        }
                    } else {
                        resolved = true;
                    }
                } else {
                    resolved = true;
                }
                if resolved {
                    self.pending_dirty.remove(DirtyFlags::OVERVIEW_BASE);
                }
            }

            if self.pending_dirty.contains(DirtyFlags::OVERVIEW_HOVER)
                && !self.pending_dirty.contains(DirtyFlags::OVERVIEW_BASE)
            {
                if let Some(view) = &mut self.overview_view
                    && let (Some(store), Some(base)) = (
                        self.analytics.store(self.config.active_market),
                        self.last_overview_base.as_ref(),
                    )
                {
                    let (pw, ph) = view.plot_size(ctx.ui.window);
                    let price_ref = if self.config.show_price_overlay {
                        self.active_price_series.as_deref()
                    } else {
                        None
                    };
                    let frame = self.overview_hover_local.and_then(|(lx, ly)| {
                        evaluate_overview_hover(
                            store,
                            &self.analytics,
                            price_ref,
                            base,
                            lx,
                            ly,
                            &ctx.ui.theme,
                        )
                    });
                    self.last_overview_hover_idx = frame.as_ref().map(|f| f.history_idx);
                    self.last_overview_hover_cursor =
                        frame.as_ref().map(|f| (f.cursor_x, f.cursor_y));
                    self.overview_hover_shown = frame.is_some();
                    view.apply_hover_frame(
                        ctx.ui.window,
                        frame,
                        self.config.active_market,
                        (pw, ph),
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                    self.hover_chart_updates += 1;
                }
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER);
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER_CURSOR);
            } else if self
                .pending_dirty
                .contains(DirtyFlags::OVERVIEW_HOVER_CURSOR)
                && !self.pending_dirty.contains(DirtyFlags::OVERVIEW_BASE)
            {
                if let Some(view) = &mut self.overview_view
                    && let Some(base) = self.last_overview_base.as_ref()
                    && let Some((lx, ly)) = self.overview_hover_local
                {
                    let (_, ph) = view.plot_size(ctx.ui.window);
                    let cursor_x = ui::math::clamp_f32(
                        lx,
                        base.plot.x,
                        (base.plot.x + base.plot.width.max(0.0)).max(base.plot.x),
                    );
                    let (crosshair_y, right_pill, left_pill) = evaluate_overview_cursor_y(
                        base,
                        self.config.active_market,
                        ly,
                        &ctx.ui.theme,
                    );
                    view.move_hover_cursor(
                        ctx.ui.window,
                        cursor_x,
                        crosshair_y,
                        left_pill.as_ref(),
                        &right_pill,
                        ph,
                        &ctx.ui.theme,
                    );
                    self.last_overview_hover_cursor = Some((cursor_x, crosshair_y));
                }
                self.pending_dirty.remove(DirtyFlags::OVERVIEW_HOVER_CURSOR);
            }
        }

        if self.factors_visible {
            if self.pending_dirty.contains(DirtyFlags::FACTORS_SUMMARY) {
                if let Some(view) = &mut self.factors_view {
                    view.sync_cards_and_header(
                        ctx.ui.window,
                        &self.analytics,
                        self.config.selected_cnn_indicator,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
                self.pending_dirty.remove(DirtyFlags::FACTORS_SUMMARY);
                self.pending_dirty.remove(DirtyFlags::FACTOR_SELECTION);
            } else if self.pending_dirty.contains(DirtyFlags::FACTOR_SELECTION) {
                if let Some(view) = &mut self.factors_view {
                    view.sync_card_selection(
                        ctx.ui.window,
                        &self.analytics,
                        self.config.selected_cnn_indicator,
                        &ctx.host.language,
                        &ctx.ui.theme,
                    );
                }
                self.pending_dirty.remove(DirtyFlags::FACTOR_SELECTION);
            }

            if self.pending_dirty.contains(DirtyFlags::FACTOR_BASE) {
                let mut resolved = false;
                if let Some(view) = &mut self.factors_view {
                    if let Some(factor) = self
                        .analytics
                        .cnn_factor(self.config.selected_cnn_indicator)
                    {
                        let (pw, ph) = view.plot_size(ctx.ui.window);
                        if pw > 1.0 && ph > 1.0 {
                            self.last_factor_plot_size = LogicalSize::new(px(pw), px(ph));
                            let mut base = build_factor_base_scene(
                                factor,
                                pw,
                                ph,
                                &ctx.ui.theme,
                                &ctx.host.language,
                                &mut self.scratch,
                            );
                            view.apply_base_scene(ctx.ui.window, &mut base, pw, ph, &ctx.ui.theme);
                            self.last_factor_base = Some(base);
                            self.last_factor_hover_idx = None;
                            self.last_factor_hover_cursor = None;
                            self.factor_base_builds += 1;
                            resolved = true;
                        }
                    } else {
                        self.last_factor_base = None;
                        self.last_factor_hover_idx = None;
                        self.last_factor_hover_cursor = None;
                        self.factor_hover_shown = false;
                        view.clear_charts(ctx.ui.window, &ctx.ui.theme);
                        resolved = true;
                    }
                } else {
                    resolved = true;
                }
                if resolved {
                    self.pending_dirty.remove(DirtyFlags::FACTOR_BASE);
                }
            }

            if self.pending_dirty.contains(DirtyFlags::FACTOR_HOVER)
                && !self.pending_dirty.contains(DirtyFlags::FACTOR_BASE)
            {
                if let Some(view) = &mut self.factors_view {
                    let (pw, ph) = view.plot_size(ctx.ui.window);
                    if let (Some(factor), Some(base)) = (
                        self.analytics
                            .cnn_factor(self.config.selected_cnn_indicator),
                        self.last_factor_base.as_ref(),
                    ) {
                        let frame = self.factor_hover_local.and_then(|(lx, ly)| {
                            evaluate_factor_hover(factor, base, lx, ly, &ctx.ui.theme)
                        });
                        self.last_factor_hover_idx = frame.as_ref().map(|f| f.point_idx);
                        self.last_factor_hover_cursor =
                            frame.as_ref().map(|f| (f.cursor_x, f.cursor_y));
                        self.factor_hover_shown = frame.is_some();
                        view.apply_hover_frame(ctx.ui.window, frame, (pw, ph), &ctx.ui.theme);
                        self.factor_hover_updates += 1;
                    } else {
                        self.last_factor_hover_idx = None;
                        self.last_factor_hover_cursor = None;
                        self.factor_hover_shown = false;
                        view.apply_hover_frame(ctx.ui.window, None, (pw, ph), &ctx.ui.theme);
                    }
                }
                self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER);
                self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER_CURSOR);
            } else if self.pending_dirty.contains(DirtyFlags::FACTOR_HOVER_CURSOR)
                && !self.pending_dirty.contains(DirtyFlags::FACTOR_BASE)
            {
                if let Some(view) = &mut self.factors_view
                    && let Some(base) = self.last_factor_base.as_ref()
                    && let Some((lx, ly)) = self.factor_hover_local
                {
                    let (_, ph) = view.plot_size(ctx.ui.window);
                    let cursor_x = ui::math::clamp_f32(
                        lx,
                        base.plot.x,
                        (base.plot.x + base.plot.width.max(0.0)).max(base.plot.x),
                    );
                    let (crosshair_y, right_pill) = evaluate_factor_cursor_y(
                        base,
                        self.config.selected_cnn_indicator,
                        ly,
                        &ctx.ui.theme,
                    );
                    view.move_hover_cursor(
                        ctx.ui.window,
                        cursor_x,
                        crosshair_y,
                        &right_pill,
                        ph,
                        &ctx.ui.theme,
                    );
                    self.last_factor_hover_cursor = Some((cursor_x, crosshair_y));
                }
                self.pending_dirty.remove(DirtyFlags::FACTOR_HOVER_CURSOR);
            }
        }

        if self.pending_dirty.contains(DirtyFlags::STATUS) {
            let (status, has_content) = self.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
            self.pending_dirty.remove(DirtyFlags::STATUS);
        }
    }
}

impl Widget for FearAndGreedWidget {
    type Config = FearAndGreedConfig;
    type Warm = FearAndGreedWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.fear_and_greed"),
        "widget.names.fear_and_greed",
        WidgetCategory::Macro,
        IconName::Compass,
        FearAndGreedConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.fear_and_greed")
    .with_min_size(220.0, 220.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let account_id = ctx.host.account.current();
        let mut config = init.config;
        let warm_snapshot = init.warm.as_ref().and_then(|w| {
            if account_id.as_deref() == Some(w.account_id.as_str()) {
                Some(Arc::clone(&w.snapshot))
            } else {
                None
            }
        });
        if let Some(warm) = &init.warm
            && warm_snapshot.is_some()
        {
            config = warm.config.clone();
        }

        let actions_queue: Rc<RefCell<Vec<ViewAction>>> = Rc::new(RefCell::new(Vec::new()));
        let queue_ref = Rc::clone(&actions_queue);
        let action_sink: ActionSink = Rc::new(RefCell::new(move |act| {
            queue_ref.borrow_mut().push(act);
        }));

        ctx.ui.set_layout_style(
            init.body_slot,
            LayoutStyle::default().column().fill().overflow_hidden(),
        );

        let node_w = ctx
            .ui
            .window
            .node_geometry(init.body_slot)
            .map_or(0.0, |g| g.local_rect.size.width.0.max(0.0));
        let initial_w = if node_w > 1.0 {
            node_w
        } else {
            ctx.ui.window.viewport().width.0.max(0.0)
        };
        let initial_w = if initial_w <= 1.0 { 1280.0 } else { initial_w };
        let initial_wide_top = initial_w >= WIDE_TOP_BREAKPOINT_PX;
        let initial_compact_toolbar = initial_w < RANGE_SELECT_BREAKPOINT_W_PX;

        let data_source = ctx.host.service::<dyn KytrixDataSource>();

        let header_handle = HeaderSlotHandle::mount(
            &mut ctx.ui,
            init.header_slot,
            config.active_market,
            &ctx.host.language,
            &action_sink,
        );

        let last_account_gen = ctx.host.account.generation();
        let last_catalog_gen = ctx.host.catalog.generation();
        let last_venue_gen = ctx.host.venue_states.generation();
        let has_warm = warm_snapshot.is_some();
        let need_price_init = config.show_price_overlay;

        let mut widget = Self {
            header_slot: init.header_slot,
            body_slot: init.body_slot,
            header_handle,
            toolbar_handle: None,
            content_host: None,
            overview_view: None,
            factors_view: None,
            overview_visible: false,
            factors_visible: false,
            empty_market_notice: None,
            layers_popover: None,
            methodology_popover: None,
            active_picker: None,
            pending_overlay_pick: Rc::new(RefCell::new(None)),
            data_source,
            stream_service: None,
            market_data: None,
            catalog_reader: None,
            price_service: None,
            price_cache: AlignedPriceCache::default(),
            active_price_series: None,
            price_status: PriceOverlayStatus::Disabled,
            active_price_request: None,
            account_id,
            last_account_gen,
            last_catalog_gen,
            last_venue_gen,
            last_language: ctx.host.language.current(),
            last_market_scheme: ctx.ui.theme.config.market_scheme,
            last_time_zone: ctx.host.current_time_zone(ctx.reactive),
            last_body_width: initial_w,
            last_wide_top: initial_wide_top,
            last_compact_toolbar: initial_compact_toolbar,
            last_overview_plot_size: LogicalSize::new(px(0.0), px(0.0)),
            last_factor_plot_size: LogicalSize::new(px(0.0), px(0.0)),
            config,
            snapshot: warm_snapshot,
            analytics: DualMarketAnalytics::default(),
            crypto_viewport: SentimentViewport::default(),
            crypto_viewport_init: false,
            us_viewport: SentimentViewport::default(),
            us_viewport_init: false,
            scratch: SentimentSceneScratch::default(),
            last_overview_base: None,
            last_factor_base: None,
            overview_hover_local: None,
            last_overview_hover_idx: None,
            last_overview_hover_cursor: None,
            overview_hover_shown: false,
            factor_hover_local: None,
            last_factor_hover_idx: None,
            last_factor_hover_cursor: None,
            factor_hover_shown: false,
            drag_state: None,
            stream_connecting: false,
            error: None,
            pending_dirty: if has_warm {
                DirtyFlags::all()
            } else {
                DirtyFlags::default()
            },
            actions_queue,
            action_sink,
            base_chart_builds: 0,
            hover_chart_updates: 0,
            factor_base_builds: 0,
            factor_hover_updates: 0,
            analytics_rebuilds: 0,
            price_fetches: 0,
            gauge_state_updates: 0,
            overview_view_mounts: 0,
            factors_view_mounts: 0,
            toolbar_mounts: 0,
            node_churn_count: 0,
        };

        let _ = widget.ensure_stream_service(ctx);
        if need_price_init {
            widget.ensure_price_services(ctx);
        }
        if has_warm {
            widget.flush_ui(ctx);
        } else {
            let (status, has_content) = widget.current_status(&ctx.host.language);
            ctx.set_status(status, has_content);
        }
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.sync_account(ctx);
        self.sync_catalog_and_venues(ctx);
        self.drain_stream_events();
        self.drain_price_events();
        self.drain_pending_overlay_pick(ctx);
        self.drain_actions(ctx);

        let cur_tz = ctx.host.current_time_zone(ctx.reactive);
        if cur_tz != self.last_time_zone {
            self.last_time_zone = cur_tz;
            self.pending_dirty
                .insert(DirtyFlags::CONTROLS | DirtyFlags::OVERVIEW_SUMMARY);
        }

        self.flush_ui(ctx);
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(svc) = &mut self.stream_service {
            svc.start();
            self.stream_connecting = true;
            self.error = None;
            self.pending_dirty
                .insert(DirtyFlags::STATUS | DirtyFlags::CONTROLS);
            self.flush_ui(ctx);
        } else if self.ensure_stream_service(ctx) {
            self.pending_dirty.insert(DirtyFlags::STATUS);
            self.flush_ui(ctx);
        }
    }

    fn on_surface_action(&mut self, _action_id: u16, _ctx: &mut WidgetContext<'_>) {}

    fn referenced_venues(&self) -> VenueMask {
        referenced_overlay_venues(&self.config)
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        let lang_now = ctx.host.language.current();
        let scheme_now = ctx.ui.theme.config.market_scheme;
        let tz_now = ctx.host.current_time_zone(ctx.reactive);

        self.last_language = lang_now;
        self.last_market_scheme = scheme_now;
        self.last_time_zone = tz_now;

        if let Some(toolbar) = &mut self.toolbar_handle {
            toolbar.sync_theme(ctx.ui.window, &ctx.ui.theme);
        }
        if let Some(view) = &mut self.overview_view {
            view.apply_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        }
        if let Some(view) = &mut self.factors_view {
            view.apply_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        }
        self.pending_dirty.insert(
            DirtyFlags::CONTROLS
                | DirtyFlags::OVERVIEW_SUMMARY
                | DirtyFlags::FACTORS_SUMMARY
                | DirtyFlags::OVERVIEW_BASE
                | DirtyFlags::OVERVIEW_HOVER
                | DirtyFlags::FACTOR_BASE
                | DirtyFlags::FACTOR_HOVER
                | DirtyFlags::STATUS,
        );
        self.flush_ui(ctx);
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        Some(FearAndGreedWarm {
            account_id: self.account_id.clone()?,
            snapshot: Arc::clone(self.snapshot.as_ref()?),
            config: self.config.clone(),
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.active_picker = None;
        self.dismiss_all_popovers(ctx);
        if let Some(mut view) = self.overview_view.take() {
            view.unmount_overlays(ctx.ui.window);
        }
        if let Some(mut view) = self.factors_view.take() {
            view.unmount_overlays(ctx.ui.window);
        }
        if let Some(svc) = &mut self.stream_service {
            svc.shutdown();
        }
        if let Some(svc) = &mut self.price_service {
            svc.shutdown();
        }
        if ctx.ui.window.is_alive(self.header_slot) {
            ctx.ui.window.clear_children(self.header_slot);
        }
        if ctx.ui.window.is_alive(self.body_slot) {
            ctx.ui.window.clear_children(self.body_slot);
        }
    }
}
