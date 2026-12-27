use std::{cell::RefCell, rc::Rc, sync::Arc};

use ahash::AHashMap;
use i18n::t;
use kytrix_model::{calendar::MarketSessionKind, ports::MarketCalendarSource};
use market_model::{
    instrument::InstrumentSelection,
    ports::{CatalogReader, MarketDataSource},
    venue::{CapabilityId, VenueId, VenueMask, VenueRoute, venues_supporting_mask},
};
use smol_str::SmolStr;
use ui::{
    controls::{
        button::ButtonTone,
        feedback::{ToastItem, ToastTone},
    },
    finance::treemap::TreemapColorScale,
    kit::icon::IconName,
    math::{LogicalPoint, LogicalRect},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    header::mount_leading_header,
    identity::WidgetId,
    persistence::WidgetConfig,
    services::VenueHostRequest,
    status::{
        ACTION_CONFIGURE_CREDENTIALS, ACTION_OPEN_CONNECTION_CENTER, FailureSpec, LocalizedText,
        NoticeSpec, WidgetStatusState, action_connect_venue, decode_connect_venue,
        venue_waiting_notice,
    },
};

use crate::{
    config::{
        EquityColorMetric, EquityLayoutMode, MarketHeatmapConfig, MarketHeatmapTab,
        PerpColorMetric, RefreshCadence,
    },
    detail_card::HeatmapDetailCard,
    model::{
        EquityBuildOptions, HeatmapSceneData, HeatmapTiming, MarketHeatmapError, MarketHeatmapWarm,
        PerpBuildOptions, SpotBuildOptions, UsUniverseSnapshot, VenuePerpSnapshot,
        VenueSpotSnapshot, build_equity_scene, combine_perp_snapshots, combine_spot_snapshots,
        format_countdown, is_us_equity_loaded, perp_readable_venues, perp_routes_of,
        spot_readable_venues, spot_routes_of, unix_millis_now,
    },
    render::{
        BodyHandles, BodySyncState, ContextMenuAction, HeaderHandles, HeaderSyncState,
        POINTER_MOVE_EPSILON_PX, UiAction, UiActionQueue, clear_children_and_layout_cache,
        close_context_menu, dismiss_options_popover, handle_options_popover_dismissed, mount_body,
        mount_header, open_tile_context_menu, refresh_body_theme_or_locale, sync_body, sync_header,
        sync_search_visuals, toggle_options_popover, update_countdown_text, update_hover_in_place,
    },
    service::{MarketHeatmapEvent, MarketHeatmapPollTarget, MarketHeatmapService, eval_us_session},
    us_universe::{UsGroupId, UsUniverseKind},
};

const GEOMETRY_EPSILON_PX: f32 = 0.5;

pub struct MarketHeatmapWidget {
    body_slot: NodeId,
    header_slot: NodeId,
    config: MarketHeatmapConfig,
    catalog: Option<Arc<dyn CatalogReader>>,
    market: Option<Arc<dyn MarketDataSource>>,
    calendar: Option<Arc<dyn MarketCalendarSource>>,
    timing: HeatmapTiming,
    service: Option<MarketHeatmapService>,
    spot_venues: Vec<VenueId>,
    perp_venues: Vec<VenueId>,
    loaded_spot_venues: Vec<VenueId>,
    loaded_perp_venues: Vec<VenueId>,
    us_equity_loaded: bool,
    spot_explicit_empty: bool,
    perp_explicit_empty: bool,
    active_venues: Vec<VenueId>,
    active_routes: Vec<(VenueId, Vec<VenueRoute>)>,
    last_spot_routes: AHashMap<VenueId, Vec<VenueRoute>>,
    last_perp_routes: AHashMap<VenueId, Vec<VenueRoute>>,
    spot_venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    perp_venue_cache: AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    us_universe_cache: AHashMap<UsUniverseKind, Arc<UsUniverseSnapshot>>,
    spot_next_refresh_at_ms: Option<i64>,
    perp_next_refresh_at_ms: Option<i64>,
    us_next_refresh_at_ms: Option<i64>,
    active_poll_tab: Option<MarketHeatmapTab>,
    active_us_universe: Option<UsUniverseKind>,
    active_sector: Option<UsGroupId>,
    us_session: MarketSessionKind,
    search_query: SmolStr,
    scene: HeatmapSceneData,
    scene_version: u64,
    has_loaded_snapshot: bool,
    is_loading: bool,
    awaiting_market: bool,
    last_error: Option<MarketHeatmapError>,
    countdown_text: Option<SmolStr>,
    hovered: Option<usize>,
    pointer_world: Option<LogicalPoint>,
    header_handles: HeaderHandles,
    body_handles: BodyHandles,
    detail_card: HeatmapDetailCard,
    actions: UiActionQueue,
    last_host_catalog_gen: u64,
    last_catalog_gen: Option<u64>,
    last_venue_tracker_gen: u64,
    last_stage_rect: Option<LogicalRect>,
    last_body_width: Option<f32>,
    pending_config_dirty: bool,
    header_dirty: bool,
    body_dirty: bool,
}

impl MarketHeatmapWidget {
    fn ensure_service(&mut self, ctx: &WidgetContext<'_>) {
        if self.catalog.is_none() {
            self.catalog = ctx.host.service::<dyn CatalogReader>();
        }
        if self.market.is_none() {
            self.market = ctx.host.service::<dyn MarketDataSource>();
        }
        if self.calendar.is_none() {
            self.calendar = ctx.host.service::<dyn MarketCalendarSource>();
            if let Some(service) = self.service.as_mut() {
                service.set_calendar(self.calendar.clone());
            }
        }
        if self.service.is_none()
            && let (Some(catalog), Some(market)) = (&self.catalog, &self.market)
        {
            self.service = Some(MarketHeatmapService::new(
                Arc::clone(catalog),
                Arc::clone(market),
                self.calendar.clone(),
                self.timing,
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            ));
        }
    }

    fn effective_spot_venues(&self) -> Vec<VenueId> {
        if !self.config.spot.venues.is_empty() {
            return self.config.spot.venues.clone();
        }
        if self.spot_explicit_empty {
            return Vec::new();
        }
        if !self.loaded_spot_venues.is_empty() {
            return self.loaded_spot_venues.clone();
        }
        self.spot_venues.clone()
    }

    fn effective_perp_venues(&self) -> Vec<VenueId> {
        if !self.config.perps.venues.is_empty() {
            return self.config.perps.venues.clone();
        }
        if self.perp_explicit_empty {
            return Vec::new();
        }
        if !self.loaded_perp_venues.is_empty() {
            return self.loaded_perp_venues.clone();
        }
        self.perp_venues.clone()
    }

    fn is_selected_empty_for_active_tab(&self) -> bool {
        match self.config.active_tab {
            MarketHeatmapTab::Spot => {
                self.spot_explicit_empty && self.config.spot.venues.is_empty()
            }
            MarketHeatmapTab::Perps => {
                self.perp_explicit_empty && self.config.perps.venues.is_empty()
            }
            MarketHeatmapTab::UsStocks => false,
        }
    }

    fn active_color_scale(&self) -> TreemapColorScale {
        match self.config.active_tab {
            MarketHeatmapTab::Spot => TreemapColorScale::MarketDelta,
            MarketHeatmapTab::Perps => match self.config.perps.color_metric {
                PerpColorMetric::Change24h => TreemapColorScale::MarketDelta,
                PerpColorMetric::FundingApr => TreemapColorScale::FundingApr,
            },
            MarketHeatmapTab::UsStocks => match self.config.us_stocks.color_metric {
                EquityColorMetric::Change1d | EquityColorMetric::ExtendedHours => {
                    TreemapColorScale::MarketDelta
                }
                EquityColorMetric::RelativeVolume => TreemapColorScale::RelativeVolume,
            },
        }
    }

    fn clear_hover_state(&mut self, ctx: &mut WidgetContext<'_>) {
        self.hovered = None;
        self.pointer_world = None;
        self.body_handles.hovered_tile_cell.set(None);
        self.body_handles.last_pointer_pos_cell.set(None);
        self.detail_card.hide(ctx.ui.window, &ctx.ui.theme);
        self.body_handles.treemap_pool.set_hovered(
            ctx.ui.window,
            &ctx.ui.theme,
            &self.body_handles.treemap_items,
            None,
        );
    }

    fn enter_waiting_for_market(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.active_poll_tab = None;
        self.active_us_universe = None;
        self.awaiting_market = true;
        self.active_venues.clear();
        self.active_routes.clear();
        self.is_loading = false;
        self.last_error = None;
        self.countdown_text = None;
        self.scene = HeatmapSceneData::empty(self.active_color_scale());
        self.scene_version = self.scene_version.wrapping_add(1).max(1);
        self.has_loaded_snapshot = false;
        self.clear_hover_state(ctx);
        self.header_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn enter_empty_selection(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        self.active_poll_tab = None;
        self.active_us_universe = None;
        self.awaiting_market = false;
        self.active_venues.clear();
        self.active_routes.clear();
        self.is_loading = false;
        self.last_error = None;
        self.countdown_text = None;
        self.scene = HeatmapSceneData::empty(self.active_color_scale());
        self.scene_version = self.scene_version.wrapping_add(1).max(1);
        self.has_loaded_snapshot = false;
        self.clear_hover_state(ctx);
        self.header_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn rebuild_scene_from_cache(&mut self, ctx: &mut WidgetContext<'_>) -> bool {
        let next_scene = match self.config.active_tab {
            MarketHeatmapTab::Spot => {
                if self.active_venues.is_empty() {
                    return false;
                }
                let mut snaps = Vec::with_capacity(self.active_venues.len());
                for &v in &self.active_venues {
                    let Some(s) = self.spot_venue_cache.get(&v) else {
                        return false;
                    };
                    snaps.push(Arc::clone(s));
                }
                match combine_spot_snapshots(
                    &self.active_venues,
                    &snaps,
                    SpotBuildOptions {
                        tile_limit: self.config.tile_limit.count(),
                        area_scale: self.config.area_scale,
                        exclude_stablecoins: self.config.spot.exclude_stablecoins,
                        exclude_majors: self.config.spot.exclude_majors,
                    },
                ) {
                    Ok(scene) => scene,
                    Err(err) => {
                        self.last_error = Some(err);
                        self.body_dirty = true;
                        self.sync_surface_status(ctx);
                        return false;
                    }
                }
            }
            MarketHeatmapTab::Perps => {
                if self.active_venues.is_empty() {
                    return false;
                }
                let mut snaps = Vec::with_capacity(self.active_venues.len());
                for &v in &self.active_venues {
                    let Some(s) = self.perp_venue_cache.get(&v) else {
                        return false;
                    };
                    snaps.push(Arc::clone(s));
                }
                match combine_perp_snapshots(
                    &self.active_venues,
                    &snaps,
                    PerpBuildOptions {
                        size_metric: self.config.perps.size_metric,
                        color_metric: self.config.perps.color_metric,
                        tile_limit: self.config.tile_limit.count(),
                        area_scale: self.config.area_scale,
                        exclude_stablecoins: self.config.perps.exclude_stablecoins,
                        exclude_majors: self.config.perps.exclude_majors,
                    },
                ) {
                    Ok(scene) => scene,
                    Err(err) => {
                        self.last_error = Some(err);
                        self.body_dirty = true;
                        self.sync_surface_status(ctx);
                        return false;
                    }
                }
            }
            MarketHeatmapTab::UsStocks => {
                let Some(snap) = self.us_universe_cache.get(&self.config.us_stocks.universe) else {
                    return false;
                };
                build_equity_scene(
                    &snap.snapshots,
                    EquityBuildOptions {
                        universe: self.config.us_stocks.universe,
                        size_metric: self.config.us_stocks.size_metric,
                        color_metric: self.config.us_stocks.color_metric,
                        layout_mode: self.config.us_stocks.layout_mode,
                        active_sector: self.active_sector,
                        tile_limit: self.config.tile_limit.count(),
                        area_scale: self.config.area_scale,
                        session: self.us_session,
                    },
                )
            }
        };

        let changed = self.scene != next_scene || !self.has_loaded_snapshot;
        self.scene = next_scene;
        self.has_loaded_snapshot = true;
        if changed {
            self.scene_version = self.scene_version.wrapping_add(1).max(1);
            self.clear_hover_state(ctx);
            self.body_dirty = true;
        }
        true
    }

    fn reconcile_catalog(&mut self, ctx: &mut WidgetContext<'_>) {
        self.ensure_service(ctx);
        self.last_host_catalog_gen = ctx.host.catalog.generation();
        self.last_catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());

        let (Some(catalog), Some(_market)) = (self.catalog.clone(), self.market.as_ref()) else {
            self.loaded_spot_venues.clear();
            self.loaded_perp_venues.clear();
            self.us_equity_loaded = false;
            self.enter_waiting_for_market(ctx);
            return;
        };

        let snapshot = catalog.snapshot();
        self.loaded_spot_venues = spot_readable_venues(&snapshot);
        self.loaded_perp_venues = perp_readable_venues(&snapshot);
        self.us_equity_loaded = is_us_equity_loaded(&snapshot);

        self.spot_venue_cache
            .retain(|v, _| self.loaded_spot_venues.contains(v));
        self.last_spot_routes
            .retain(|v, _| self.loaded_spot_venues.contains(v));
        for &v in &self.loaded_spot_venues {
            let routes = spot_routes_of(&snapshot, v);
            if self.last_spot_routes.get(&v).is_some_and(|p| p != &routes) {
                self.spot_venue_cache.remove(&v);
            }
            self.last_spot_routes.insert(v, routes);
        }

        self.perp_venue_cache
            .retain(|v, _| self.loaded_perp_venues.contains(v));
        self.last_perp_routes
            .retain(|v, _| self.loaded_perp_venues.contains(v));
        for &v in &self.loaded_perp_venues {
            let routes = perp_routes_of(&snapshot, v);
            if self.last_perp_routes.get(&v).is_some_and(|p| p != &routes) {
                self.perp_venue_cache.remove(&v);
            }
            self.last_perp_routes.insert(v, routes);
        }

        if !self.us_equity_loaded {
            self.us_universe_cache.clear();
        }

        let was_awaiting = self.awaiting_market;
        match self.config.active_tab {
            MarketHeatmapTab::Spot => {
                if self.loaded_spot_venues.is_empty() {
                    self.enter_waiting_for_market(ctx);
                    return;
                }
                if self.is_selected_empty_for_active_tab() {
                    self.enter_empty_selection(ctx);
                    return;
                }
                let desired = self.effective_spot_venues();
                let route_map: Vec<(VenueId, Vec<VenueRoute>)> = desired
                    .iter()
                    .filter(|v| self.loaded_spot_venues.contains(v))
                    .map(|&v| (v, spot_routes_of(&snapshot, v)))
                    .filter(|(_, routes)| !routes.is_empty())
                    .collect();
                if route_map.is_empty() {
                    self.enter_waiting_for_market(ctx);
                    return;
                }
                self.awaiting_market = false;
                let next_active: Vec<VenueId> = route_map.iter().map(|(v, _)| *v).collect();
                if was_awaiting
                    || self.active_poll_tab != Some(MarketHeatmapTab::Spot)
                    || self.active_venues != next_active
                    || self.active_routes != route_map
                {
                    self.active_venues = next_active;
                    self.active_routes = route_map;
                    self.last_error = None;
                    self.start_active_poll(ctx, true);
                }
            }
            MarketHeatmapTab::Perps => {
                if self.loaded_perp_venues.is_empty() {
                    self.enter_waiting_for_market(ctx);
                    return;
                }
                if self.is_selected_empty_for_active_tab() {
                    self.enter_empty_selection(ctx);
                    return;
                }
                let desired = self.effective_perp_venues();
                let route_map: Vec<(VenueId, Vec<VenueRoute>)> = desired
                    .iter()
                    .filter(|v| self.loaded_perp_venues.contains(v))
                    .map(|&v| (v, perp_routes_of(&snapshot, v)))
                    .filter(|(_, routes)| !routes.is_empty())
                    .collect();
                if route_map.is_empty() {
                    self.enter_waiting_for_market(ctx);
                    return;
                }
                self.awaiting_market = false;
                let next_active: Vec<VenueId> = route_map.iter().map(|(v, _)| *v).collect();
                if was_awaiting
                    || self.active_poll_tab != Some(MarketHeatmapTab::Perps)
                    || self.active_venues != next_active
                    || self.active_routes != route_map
                {
                    self.active_venues = next_active;
                    self.active_routes = route_map;
                    self.last_error = None;
                    self.start_active_poll(ctx, true);
                }
            }
            MarketHeatmapTab::UsStocks => {
                let (session, _) = eval_us_session(self.calendar.as_ref());
                self.us_session = session;
                if !self.us_equity_loaded {
                    self.enter_waiting_for_market(ctx);
                    return;
                }
                self.awaiting_market = false;
                let universe = self.config.us_stocks.universe;
                if was_awaiting
                    || self.active_poll_tab != Some(MarketHeatmapTab::UsStocks)
                    || self.active_us_universe != Some(universe)
                {
                    self.active_venues.clear();
                    self.active_routes.clear();
                    self.active_us_universe = Some(universe);
                    self.last_error = None;
                    self.start_active_poll(ctx, true);
                }
            }
        }
        if was_awaiting {
            self.header_dirty = true;
            self.body_dirty = true;
        }
    }

    fn start_active_poll(&mut self, ctx: &mut WidgetContext<'_>, use_cache: bool) {
        self.ensure_service(ctx);
        if self.service.is_none() {
            return;
        }
        let refresh_interval = self
            .timing
            .effective_refresh_interval(self.config.refresh_cadence);
        let tab = self.config.active_tab;

        let target = match tab {
            MarketHeatmapTab::Spot => {
                if self.active_venues.is_empty() || self.active_routes.is_empty() {
                    return;
                }
                let cache = if use_cache {
                    self.spot_venue_cache.clone()
                } else {
                    AHashMap::new()
                };
                let all_cached = self.active_venues.iter().all(|v| cache.contains_key(v));
                self.active_poll_tab = Some(tab);
                self.last_error = None;
                if !all_cached {
                    self.is_loading = true;
                    self.countdown_text = None;
                } else {
                    self.rebuild_scene_from_cache(ctx);
                }
                MarketHeatmapPollTarget::Spot {
                    venues: self.active_venues.clone(),
                    route_map: self.active_routes.clone(),
                    cached: cache,
                }
            }
            MarketHeatmapTab::Perps => {
                if self.active_venues.is_empty() || self.active_routes.is_empty() {
                    return;
                }
                let cache = if use_cache {
                    self.perp_venue_cache.clone()
                } else {
                    AHashMap::new()
                };
                let all_cached = self.active_venues.iter().all(|v| cache.contains_key(v));
                self.active_poll_tab = Some(tab);
                self.last_error = None;
                if !all_cached {
                    self.is_loading = true;
                    self.countdown_text = None;
                } else {
                    self.rebuild_scene_from_cache(ctx);
                }
                MarketHeatmapPollTarget::Perps {
                    venues: self.active_venues.clone(),
                    route_map: self.active_routes.clone(),
                    cached: cache,
                }
            }
            MarketHeatmapTab::UsStocks => {
                let universe = self.config.us_stocks.universe;
                let cached = if use_cache {
                    self.us_universe_cache.get(&universe).cloned()
                } else {
                    None
                };
                self.active_poll_tab = Some(tab);
                self.active_us_universe = Some(universe);
                self.last_error = None;
                if cached.is_none() {
                    self.is_loading = true;
                    self.countdown_text = None;
                } else {
                    self.rebuild_scene_from_cache(ctx);
                }
                MarketHeatmapPollTarget::UsStocks { universe, cached }
            }
        };
        if let Some(service) = self.service.as_mut() {
            service.start_target(target, refresh_interval);
        }
        self.header_dirty = true;
        self.body_dirty = true;
        self.sync_surface_status(ctx);
    }

    fn waiting_candidates(&self) -> Vec<VenueId> {
        match self.config.active_tab {
            MarketHeatmapTab::Spot => {
                if !self.config.spot.venues.is_empty() {
                    self.config.spot.venues.clone()
                } else {
                    self.spot_venues.clone()
                }
            }
            MarketHeatmapTab::Perps => {
                if !self.config.perps.venues.is_empty() {
                    self.config.perps.venues.clone()
                } else {
                    self.perp_venues.clone()
                }
            }
            MarketHeatmapTab::UsStocks => vec![VenueId::Longbridge],
        }
    }

    fn sync_surface_status(&self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market {
            let candidates = self.waiting_candidates();
            let notice = if candidates.len() == 1 {
                let venue = candidates[0];
                venue_waiting_notice(
                    venue,
                    &ctx.host.venue_state(venue),
                    ctx.host.needs_credentials(venue),
                    &ctx.host.language,
                    None,
                )
            } else {
                let tr = ctx.host.language.translate();
                let mut spec =
                    NoticeSpec::new(LocalizedText::key("widget.common.no_venue_connected_title"))
                        .with_description(LocalizedText::key(
                            "widget.common.no_venue_connected_desc",
                        ))
                        .with_icon(Some(IconName::WifiSlash));
                for (idx, &venue) in candidates.iter().take(3).enumerate() {
                    let venue_name = ctx.host.language.text(venue.display_name_key());
                    let label = tr.format("widget.common.connect_venue", &[("venue", &venue_name)]);
                    let tone = if idx == 0 {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Default
                    };
                    spec = spec.with_action(
                        action_connect_venue(venue),
                        LocalizedText::literal(label),
                        tone,
                    );
                }
                spec
            };
            ctx.set_status(WidgetStatusState::Waiting(notice), false);
            return;
        }

        if self.is_selected_empty_for_active_tab() {
            ctx.set_status(WidgetStatusState::Ready, true);
            return;
        }

        if let Some(error) = &self.last_error {
            let failure = FailureSpec::new(
                error.code(),
                LocalizedText::literal(error.localize(&ctx.host.language)),
            );
            ctx.set_status(WidgetStatusState::Failed(failure), self.has_loaded_snapshot);
            return;
        }

        if self.has_loaded_snapshot {
            ctx.set_status(WidgetStatusState::Ready, true);
        } else if self.is_loading {
            ctx.set_status(WidgetStatusState::Connecting, false);
        } else {
            ctx.set_status(WidgetStatusState::Loading, false);
        }
    }

    fn drain_service_events(&mut self, ctx: &mut WidgetContext<'_>) {
        let events = match self.service.as_mut() {
            Some(service) => service.drain_events(),
            None => return,
        };
        for event in events {
            match event {
                MarketHeatmapEvent::Loading { tab } => {
                    if self.config.active_tab != tab || self.awaiting_market {
                        continue;
                    }
                    self.is_loading = true;
                    self.last_error = None;
                    self.countdown_text = None;
                    self.body_dirty = true;
                    self.sync_surface_status(ctx);
                }
                MarketHeatmapEvent::SpotData {
                    venues,
                    venue_cache,
                    next_refresh_at_ms,
                } => {
                    if self.config.active_tab != MarketHeatmapTab::Spot
                        || self.active_venues != venues
                        || self.awaiting_market
                    {
                        continue;
                    }
                    self.spot_venue_cache = venue_cache;
                    self.spot_next_refresh_at_ms = Some(next_refresh_at_ms);
                    self.is_loading = false;
                    self.last_error = None;
                    let remaining_ms = next_refresh_at_ms.saturating_sub(unix_millis_now());
                    self.countdown_text = Some(format_countdown(remaining_ms));
                    let _ = self.rebuild_scene_from_cache(ctx);
                    self.header_dirty = true;
                    self.body_dirty = true;
                    self.sync_surface_status(ctx);
                }
                MarketHeatmapEvent::PerpData {
                    venues,
                    venue_cache,
                    next_refresh_at_ms,
                } => {
                    if self.config.active_tab != MarketHeatmapTab::Perps
                        || self.active_venues != venues
                        || self.awaiting_market
                    {
                        continue;
                    }
                    self.perp_venue_cache = venue_cache;
                    self.perp_next_refresh_at_ms = Some(next_refresh_at_ms);
                    self.is_loading = false;
                    self.last_error = None;
                    let remaining_ms = next_refresh_at_ms.saturating_sub(unix_millis_now());
                    self.countdown_text = Some(format_countdown(remaining_ms));
                    let _ = self.rebuild_scene_from_cache(ctx);
                    self.header_dirty = true;
                    self.body_dirty = true;
                    self.sync_surface_status(ctx);
                }
                MarketHeatmapEvent::UsStocksData {
                    universe,
                    snapshot,
                    session,
                    next_refresh_at_ms,
                } => {
                    if self.config.active_tab != MarketHeatmapTab::UsStocks
                        || self.config.us_stocks.universe != universe
                        || self.awaiting_market
                    {
                        continue;
                    }
                    self.us_universe_cache.insert(universe, snapshot);
                    self.us_session = session;
                    self.us_next_refresh_at_ms = next_refresh_at_ms;
                    self.is_loading = false;
                    self.last_error = None;
                    self.countdown_text = next_refresh_at_ms.map(|deadline| {
                        format_countdown(deadline.saturating_sub(unix_millis_now()))
                    });
                    let _ = self.rebuild_scene_from_cache(ctx);
                    self.header_dirty = true;
                    self.body_dirty = true;
                    self.sync_surface_status(ctx);
                }
                MarketHeatmapEvent::CountdownTick { tab, remaining_ms } => {
                    if self.config.active_tab != tab
                        || self.awaiting_market
                        || self.is_loading
                        || self.last_error.is_some()
                    {
                        continue;
                    }
                    let next_label = format_countdown(remaining_ms);
                    if self.countdown_text.as_ref() != Some(&next_label) {
                        self.countdown_text = Some(next_label.clone());
                        if !self.body_dirty
                            && !update_countdown_text(
                                ctx.ui.window,
                                &ctx.ui.theme,
                                &mut self.body_handles,
                                &next_label,
                                &ctx.host.language,
                            )
                        {
                            self.body_dirty = true;
                        }
                    }
                }
                MarketHeatmapEvent::Failed { tab, error } => {
                    if self.config.active_tab != tab || self.awaiting_market {
                        continue;
                    }
                    if error.is_catalog_not_loaded() {
                        self.enter_waiting_for_market(ctx);
                        continue;
                    }
                    self.is_loading = false;
                    self.countdown_text = None;
                    self.last_error = Some(error);
                    self.body_dirty = true;
                    self.sync_surface_status(ctx);
                }
            }
        }
    }

    fn handle_switch_tab(&mut self, tab: MarketHeatmapTab, ctx: &mut WidgetContext<'_>) {
        if self.config.active_tab == tab {
            return;
        }
        dismiss_options_popover(
            ctx.ui.window,
            &ctx.ui.theme,
            &mut self.body_handles,
            &self.config,
            self.last_body_width.unwrap_or(0.0),
        );
        close_context_menu(ctx.ui.window, &mut self.body_handles);
        self.clear_hover_state(ctx);
        self.config.active_tab = tab;
        self.active_sector = None;
        self.has_loaded_snapshot = false;
        self.last_error = None;
        self.countdown_text = None;
        self.scene = HeatmapSceneData::empty(self.active_color_scale());
        self.scene_version = self.scene_version.wrapping_add(1).max(1);
        ctx.mark_config_dirty();
        self.header_dirty = true;
        self.body_dirty = true;
        self.reconcile_catalog(ctx);
    }

    fn handle_select_spot_venues(&mut self, indices: Vec<usize>, ctx: &mut WidgetContext<'_>) {
        let mut next: Vec<VenueId> = indices
            .into_iter()
            .filter_map(|idx| self.spot_venues.get(idx).copied())
            .collect();
        next.sort_unstable();
        next.dedup();
        let prev = self.effective_spot_venues();
        self.spot_explicit_empty = next.is_empty();
        if next == self.config.spot.venues && !self.spot_explicit_empty && next == prev {
            return;
        }
        self.config.spot.venues = next;
        for &venue in &self.config.spot.venues {
            if !prev.contains(&venue) && !self.loaded_spot_venues.contains(&venue) {
                ctx.request_venue_action(VenueHostRequest::Connect(venue));
            }
        }
        ctx.mark_config_dirty();
        self.clear_hover_state(ctx);
        self.header_dirty = true;
        self.body_dirty = true;
        self.reconcile_catalog(ctx);
    }

    fn handle_select_perp_venues(&mut self, indices: Vec<usize>, ctx: &mut WidgetContext<'_>) {
        let mut next: Vec<VenueId> = indices
            .into_iter()
            .filter_map(|idx| self.perp_venues.get(idx).copied())
            .collect();
        next.sort_unstable();
        next.dedup();
        let prev = self.effective_perp_venues();
        self.perp_explicit_empty = next.is_empty();
        if next == self.config.perps.venues && !self.perp_explicit_empty && next == prev {
            return;
        }
        self.config.perps.venues = next;
        for &venue in &self.config.perps.venues {
            if !prev.contains(&venue) && !self.loaded_perp_venues.contains(&venue) {
                ctx.request_venue_action(VenueHostRequest::Connect(venue));
            }
        }
        ctx.mark_config_dirty();
        self.clear_hover_state(ctx);
        self.header_dirty = true;
        self.body_dirty = true;
        self.reconcile_catalog(ctx);
    }

    fn handle_select_us_universe(&mut self, universe: UsUniverseKind, ctx: &mut WidgetContext<'_>) {
        if self.config.us_stocks.universe == universe {
            return;
        }
        self.config.us_stocks.universe = universe;
        self.active_sector = None;
        self.has_loaded_snapshot = false;
        self.clear_hover_state(ctx);
        ctx.mark_config_dirty();
        self.body_dirty = true;
        self.reconcile_catalog(ctx);
    }

    fn handle_pure_view_change(&mut self, ctx: &mut WidgetContext<'_>) {
        ctx.mark_config_dirty();
        let _ = self.rebuild_scene_from_cache(ctx);
        self.body_dirty = true;
    }

    fn handle_refresh_cadence(&mut self, cadence: RefreshCadence, ctx: &mut WidgetContext<'_>) {
        if self.config.refresh_cadence == cadence {
            return;
        }
        self.config.refresh_cadence = cadence;
        ctx.mark_config_dirty();
        self.body_dirty = true;
        if !self.awaiting_market && !self.is_selected_empty_for_active_tab() {
            self.start_active_poll(ctx, true);
        }
    }

    fn handle_manual_refresh(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.awaiting_market || self.is_loading || self.is_selected_empty_for_active_tab() {
            return;
        }
        if self.last_error.is_some() {
            self.start_active_poll(ctx, false);
            return;
        }
        let queued = self
            .service
            .as_ref()
            .is_some_and(MarketHeatmapService::trigger_refresh);
        if queued {
            self.is_loading = true;
            self.countdown_text = None;
            self.body_dirty = true;
            self.sync_surface_status(ctx);
        } else {
            self.start_active_poll(ctx, false);
        }
    }

    fn handle_context_action(&mut self, action: ContextMenuAction, ctx: &mut WidgetContext<'_>) {
        match action {
            ContextMenuAction::LinkListing(key) => {
                ctx.publish_follow(InstrumentSelection::new(key));
            }
            ContextMenuAction::FocusSector(group) => {
                if self.config.active_tab == MarketHeatmapTab::UsStocks
                    && self.active_sector != Some(group)
                {
                    self.active_sector = Some(group);
                    let _ = self.rebuild_scene_from_cache(ctx);
                    self.body_dirty = true;
                }
            }
            ContextMenuAction::ClearSector => {
                if self.active_sector.take().is_some() {
                    let _ = self.rebuild_scene_from_cache(ctx);
                    self.body_dirty = true;
                }
            }
            ContextMenuAction::CopySymbol(symbol) => {
                ctx.host.set_clipboard(symbol.as_str());
                let msg = t!(
                    ctx.host.language.translate(),
                    "widget.market_heatmap.copied_toast",
                    symbol = symbol.as_str(),
                );
                ctx.push_toast(ToastItem::new(ToastTone::Success, msg));
            }
        }
    }

    fn apply_stage_geometry(&mut self, rect: LogicalRect, ctx: &mut WidgetContext<'_>) -> bool {
        if !rect.is_finite() || rect.size.width.0 <= 1.0 || rect.size.height.0 <= 1.0 {
            return false;
        }
        let (origin_changed, size_changed) = match self.last_stage_rect {
            Some(prev) => (
                (prev.origin.x.0 - rect.origin.x.0).abs() > GEOMETRY_EPSILON_PX
                    || (prev.origin.y.0 - rect.origin.y.0).abs() > GEOMETRY_EPSILON_PX,
                (prev.size.width.0 - rect.size.width.0).abs() > GEOMETRY_EPSILON_PX
                    || (prev.size.height.0 - rect.size.height.0).abs() > GEOMETRY_EPSILON_PX,
            ),
            None => (false, true),
        };
        if !origin_changed && !size_changed {
            return false;
        }
        self.last_stage_rect = Some(rect);
        self.clear_hover_state(ctx);
        if size_changed {
            self.body_dirty = true;
        }
        true
    }

    fn apply_body_width(&mut self, width: f32) {
        if !width.is_finite() || width <= 1.0 {
            return;
        }
        if self
            .last_body_width
            .is_none_or(|prev| (prev - width).abs() > GEOMETRY_EPSILON_PX)
        {
            self.last_body_width = Some(width);
            self.body_dirty = true;
        }
    }

    fn refresh_flags(&self) -> (bool, bool) {
        let refresh_disabled =
            self.awaiting_market || self.is_selected_empty_for_active_tab() || self.is_loading;
        let refresh_paused = !refresh_disabled
            && self.last_error.is_none()
            && self.config.active_tab == MarketHeatmapTab::UsStocks
            && self.us_session == MarketSessionKind::Closed;
        (refresh_disabled, refresh_paused)
    }

    fn flush_header(&mut self, ctx: &mut WidgetContext<'_>) {
        let state = HeaderSyncState {
            active_tab: self.config.active_tab,
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        sync_header(&mut ctx.ui, &mut self.header_handles, &state);
        self.header_dirty = false;
    }

    fn flush_body(&mut self, ctx: &mut WidgetContext<'_>) {
        let eff_spot = self.effective_spot_venues();
        let eff_perp = self.effective_perp_venues();
        let (refresh_disabled, refresh_paused) = self.refresh_flags();
        let state = BodySyncState {
            config: &self.config,
            spot_venues: &self.spot_venues,
            effective_spot_venues: &eff_spot,
            perp_venues: &self.perp_venues,
            effective_perp_venues: &eff_perp,
            active_sector: self.active_sector,
            search_query: self.search_query.as_str(),
            scene: &self.scene,
            scene_version: self.scene_version,
            us_session: self.us_session,
            awaiting_market: self.awaiting_market,
            selected_empty: self.is_selected_empty_for_active_tab(),
            has_loaded_snapshot: self.has_loaded_snapshot,
            refresh_disabled,
            refresh_paused,
            countdown_text: self.countdown_text.as_ref(),
            hovered: self.hovered,
            stage_size: self.last_stage_rect.map(|r| r.size),
            body_width: self.last_body_width.unwrap_or(0.0),
            lang: &ctx.host.language,
        };
        sync_body(&mut ctx.ui, &mut self.body_handles, &state);
        self.body_dirty = false;
    }
}

impl Widget for MarketHeatmapWidget {
    type Config = MarketHeatmapConfig;
    type Warm = MarketHeatmapWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.market_heatmap"),
        "widget.names.market_heatmap",
        WidgetCategory::Market,
        IconName::Grid,
        MarketHeatmapConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.market_heatmap")
    .with_instrument_role(InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )))
    .with_min_size(320.0, 200.0);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let catalog = ctx.host.service::<dyn CatalogReader>();
        let market = ctx.host.service::<dyn MarketDataSource>();
        let calendar = ctx.host.service::<dyn MarketCalendarSource>();
        let timing = ctx
            .host
            .service::<HeatmapTiming>()
            .map(|t| *t)
            .unwrap_or_default();
        let service = match (&catalog, &market) {
            (Some(c), Some(m)) => Some(MarketHeatmapService::new(
                Arc::clone(c),
                Arc::clone(m),
                calendar.clone(),
                timing,
                ctx.host.runtime.clone(),
                ctx.host.dispatcher.clone(),
            )),
            _ => None,
        };

        let spot_mask = venues_supporting_mask(CapabilityId::AllTickers);
        let perp_mask = venues_supporting_mask(CapabilityId::PerpSnapshots);
        let spot_venues: Vec<VenueId> = spot_mask.iter().collect();
        let perp_venues: Vec<VenueId> = perp_mask.iter().collect();

        let mut config = init.config;
        config.normalize();
        let spot_before = config.spot.venues.len();
        config.spot.venues.retain(|&v| spot_mask.contains(v));
        let perp_before = config.perps.venues.len();
        config.perps.venues.retain(|&v| perp_mask.contains(v));
        let initial_config_dirty =
            config.spot.venues.len() != spot_before || config.perps.venues.len() != perp_before;

        let (
            warm_spot,
            warm_perp,
            warm_us,
            spot_next_refresh_at_ms,
            perp_next_refresh_at_ms,
            us_next_refresh_at_ms,
        ) = match init.warm {
            Some(warm) => (
                warm.spot_venue_cache,
                warm.perp_venue_cache,
                warm.us_universe_cache,
                warm.spot_next_refresh_at_ms,
                warm.perp_next_refresh_at_ms,
                warm.us_next_refresh_at_ms,
            ),
            None => (
                AHashMap::new(),
                AHashMap::new(),
                AHashMap::new(),
                None,
                None,
                None,
            ),
        };

        let initial_deadline = match config.active_tab {
            MarketHeatmapTab::Spot => spot_next_refresh_at_ms,
            MarketHeatmapTab::Perps => perp_next_refresh_at_ms,
            MarketHeatmapTab::UsStocks => us_next_refresh_at_ms,
        };
        let countdown_text = initial_deadline
            .map(|deadline| format_countdown(deadline.saturating_sub(unix_millis_now())));

        let (us_session, _) = eval_us_session(calendar.as_ref());
        let actions: UiActionQueue = Rc::new(RefCell::new(Vec::new()));

        let header_container = mount_leading_header(&mut ctx.ui, init.header_slot);
        let init_header_state = HeaderSyncState {
            active_tab: config.active_tab,
            actions: &actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        let header_handles = mount_header(&mut ctx.ui, header_container, &init_header_state);
        let body_handles = mount_body(
            &mut ctx.ui,
            init.body_slot,
            &config,
            &spot_venues,
            &perp_venues,
            &actions,
            &ctx.host.dispatcher,
            &ctx.host.language,
        );
        let detail_card = HeatmapDetailCard::mount(&mut ctx.ui);

        let last_stage_rect = ctx
            .ui
            .window
            .node_geometry(body_handles.stage_inner)
            .map(|g| g.world_rect)
            .filter(|r| r.is_finite() && r.size.width.0 > 1.0 && r.size.height.0 > 1.0);
        let last_body_width = ctx
            .ui
            .window
            .node_geometry(body_handles.body_root)
            .map(|g| g.world_rect.size.width.0)
            .filter(|w| w.is_finite() && *w > 1.0);

        let mut widget = Self {
            body_slot: init.body_slot,
            header_slot: init.header_slot,
            config,
            catalog,
            market,
            calendar,
            timing,
            service,
            spot_venues,
            perp_venues,
            loaded_spot_venues: Vec::new(),
            loaded_perp_venues: Vec::new(),
            us_equity_loaded: false,
            spot_explicit_empty: false,
            perp_explicit_empty: false,
            active_venues: Vec::new(),
            active_routes: Vec::new(),
            last_spot_routes: AHashMap::new(),
            last_perp_routes: AHashMap::new(),
            spot_venue_cache: warm_spot,
            perp_venue_cache: warm_perp,
            us_universe_cache: warm_us,
            spot_next_refresh_at_ms,
            perp_next_refresh_at_ms,
            us_next_refresh_at_ms,
            active_poll_tab: None,
            active_us_universe: None,
            active_sector: None,
            us_session,
            search_query: SmolStr::new_static(""),
            scene: HeatmapSceneData::default(),
            scene_version: 1,
            has_loaded_snapshot: false,
            is_loading: false,
            awaiting_market: false,
            last_error: None,
            countdown_text,
            hovered: None,
            pointer_world: None,
            header_handles,
            body_handles,
            detail_card,
            actions,
            last_host_catalog_gen: ctx.host.catalog.generation(),
            last_catalog_gen: None,
            last_venue_tracker_gen: ctx.host.venue_tracker_generation(),
            last_stage_rect,
            last_body_width,
            pending_config_dirty: initial_config_dirty,
            header_dirty: true,
            body_dirty: true,
        };

        widget.reconcile_catalog(ctx);
        widget.sync_surface_status(ctx);
        widget.flush_header(ctx);
        widget.flush_body(ctx);
        if widget.last_stage_rect.is_none() {
            ctx.host.dispatcher.wake();
        }
        widget
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.pending_config_dirty {
            self.pending_config_dirty = false;
            ctx.mark_config_dirty();
        }

        if self.catalog.is_none() || self.market.is_none() || self.calendar.is_none() {
            let had_core = self.catalog.is_some() && self.market.is_some();
            self.ensure_service(ctx);
            if !had_core && self.catalog.is_some() && self.market.is_some() {
                self.reconcile_catalog(ctx);
            }
        }

        let host_gen = ctx.host.catalog.generation();
        let catalog_gen = self.catalog.as_ref().map(|c| c.snapshot().generation());
        if host_gen != self.last_host_catalog_gen || catalog_gen != self.last_catalog_gen {
            self.reconcile_catalog(ctx);
        }

        let venue_gen = ctx.host.venue_tracker_generation();
        if venue_gen != self.last_venue_tracker_gen {
            self.last_venue_tracker_gen = venue_gen;
            self.sync_surface_status(ctx);
        }

        self.drain_service_events(ctx);

        let mut hover_dirty = false;
        let mut geom_cleared_hover = false;

        loop {
            let pending: Vec<UiAction> = std::mem::take(&mut *self.actions.borrow_mut());
            if pending.is_empty() {
                break;
            }
            for action in pending {
                match action {
                    UiAction::SwitchTab(tab) => self.handle_switch_tab(tab, ctx),
                    UiAction::SelectSpotVenues(indices) => {
                        self.handle_select_spot_venues(indices, ctx);
                    }
                    UiAction::SelectPerpVenues(indices) => {
                        self.handle_select_perp_venues(indices, ctx);
                    }
                    UiAction::SetPerpSizeMetric(metric) => {
                        if self.config.perps.size_metric != metric {
                            self.config.perps.size_metric = metric;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetPerpColorMetric(metric) => {
                        if self.config.perps.color_metric != metric {
                            self.config.perps.color_metric = metric;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SelectUsUniverse(universe) => {
                        self.handle_select_us_universe(universe, ctx);
                    }
                    UiAction::SetEquitySizeMetric(metric) => {
                        if self.config.us_stocks.size_metric != metric {
                            self.config.us_stocks.size_metric = metric;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetEquityColorMetric(metric) => {
                        if self.config.us_stocks.color_metric != metric {
                            self.config.us_stocks.color_metric = metric;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetEquityLayoutMode(mode) => {
                        if self.config.us_stocks.layout_mode != mode {
                            self.config.us_stocks.layout_mode = mode;
                            if mode == EquityLayoutMode::Flat {
                                self.active_sector = None;
                            }
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::ClearActiveSector => {
                        if self.active_sector.take().is_some() {
                            let _ = self.rebuild_scene_from_cache(ctx);
                            self.body_dirty = true;
                        }
                    }
                    UiAction::SetAreaScale(scale) => {
                        if self.config.area_scale != scale {
                            self.config.area_scale = scale;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetTileLimit(limit) => {
                        if self.config.tile_limit != limit {
                            self.config.tile_limit = limit;
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetRefreshCadence(cadence) => {
                        self.handle_refresh_cadence(cadence, ctx);
                    }
                    UiAction::ToggleExcludeStablecoins => {
                        let changed = match self.config.active_tab {
                            MarketHeatmapTab::Spot => {
                                self.config.spot.exclude_stablecoins =
                                    !self.config.spot.exclude_stablecoins;
                                true
                            }
                            MarketHeatmapTab::Perps => {
                                self.config.perps.exclude_stablecoins =
                                    !self.config.perps.exclude_stablecoins;
                                true
                            }
                            MarketHeatmapTab::UsStocks => false,
                        };
                        if changed {
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::ToggleExcludeMajors => {
                        let changed = match self.config.active_tab {
                            MarketHeatmapTab::Spot => {
                                self.config.spot.exclude_majors = !self.config.spot.exclude_majors;
                                true
                            }
                            MarketHeatmapTab::Perps => {
                                self.config.perps.exclude_majors =
                                    !self.config.perps.exclude_majors;
                                true
                            }
                            MarketHeatmapTab::UsStocks => false,
                        };
                        if changed {
                            self.handle_pure_view_change(ctx);
                        }
                    }
                    UiAction::SetSearchQuery(query) => {
                        if self.search_query != query {
                            self.search_query = query;
                            if !self.body_dirty {
                                sync_search_visuals(
                                    &mut ctx.ui,
                                    &mut self.body_handles,
                                    &self.scene,
                                    self.search_query.as_str(),
                                    self.hovered,
                                );
                            }
                        }
                    }
                    UiAction::ToggleOptionsPopover => {
                        close_context_menu(ctx.ui.window, &mut self.body_handles);
                        self.clear_hover_state(ctx);
                        toggle_options_popover(
                            &mut ctx.ui,
                            &mut self.body_handles,
                            &self.config,
                            self.last_body_width.unwrap_or(0.0),
                            &self.actions,
                            &ctx.host.dispatcher,
                            &ctx.host.language,
                        );
                    }
                    UiAction::OptionsPopoverDismissed => {
                        handle_options_popover_dismissed(
                            ctx.ui.window,
                            &ctx.ui.theme,
                            &mut self.body_handles,
                            &self.config,
                            self.last_body_width.unwrap_or(0.0),
                        );
                    }
                    UiAction::ManualRefresh => self.handle_manual_refresh(ctx),
                    UiAction::HoverTile(idx) => {
                        let valid = idx.filter(|&i| {
                            i < self.scene.tiles.len()
                                && self
                                    .body_handles
                                    .treemap_pool
                                    .fitted()
                                    .iter()
                                    .any(|ft| ft.index == i)
                        });
                        if self.hovered != valid {
                            self.hovered = valid;
                            hover_dirty = true;
                            geom_cleared_hover = false;
                        }
                    }
                    UiAction::ClickTile(idx) => {
                        close_context_menu(ctx.ui.window, &mut self.body_handles);
                        if let Some(tile) = self.scene.tiles.get(idx) {
                            ctx.publish_follow(InstrumentSelection::new(
                                tile.primary_listing.clone(),
                            ));
                        }
                    }
                    UiAction::ContextMenuTile(idx, pos) => {
                        self.clear_hover_state(ctx);
                        hover_dirty = false;
                        if let Some(tile) = self.scene.tiles.get(idx) {
                            open_tile_context_menu(
                                &mut ctx.ui,
                                &mut self.body_handles,
                                tile,
                                &self.config,
                                self.active_sector,
                                pos,
                                &self.actions,
                                &ctx.host.dispatcher,
                                &ctx.host.language,
                            );
                        }
                    }
                    UiAction::ClickGroup(group_idx) => {
                        close_context_menu(ctx.ui.window, &mut self.body_handles);
                        if let Some(group) = self.scene.groups.get(group_idx) {
                            self.active_sector = Some(group.group_id);
                            let _ = self.rebuild_scene_from_cache(ctx);
                            self.body_dirty = true;
                        }
                    }
                    UiAction::ExecuteContextAction(act) => {
                        self.handle_context_action(act, ctx);
                    }
                    UiAction::PointerMove(pos) => {
                        let moved_enough = self.pointer_world.is_none_or(|prev| {
                            (prev.x.0 - pos.x.0).abs() > POINTER_MOVE_EPSILON_PX
                                || (prev.y.0 - pos.y.0).abs() > POINTER_MOVE_EPSILON_PX
                        });
                        if moved_enough {
                            self.pointer_world = Some(pos);
                            if self.hovered.is_some() {
                                hover_dirty = true;
                            }
                        }
                    }
                    UiAction::PointerLeave => {
                        self.pointer_world = None;
                        if self.hovered.take().is_some() {
                            hover_dirty = true;
                        }
                    }
                    UiAction::StageGeometryChanged(rect) => {
                        if self.apply_stage_geometry(rect, ctx) {
                            hover_dirty = false;
                            geom_cleared_hover = true;
                        }
                    }
                    UiAction::BodyWidthChanged(width) => {
                        self.apply_body_width(width);
                    }
                }
            }
        }

        if let Some(geom) = ctx.ui.window.node_geometry(self.body_handles.stage_inner)
            && self.apply_stage_geometry(geom.world_rect, ctx)
        {
            hover_dirty = false;
            geom_cleared_hover = true;
        }
        if let Some(geom) = ctx.ui.window.node_geometry(self.body_handles.body_root) {
            self.apply_body_width(geom.world_rect.size.width.0);
        }

        if self.header_dirty {
            self.flush_header(ctx);
        }
        let was_body_dirty = self.body_dirty;
        if self.body_dirty {
            self.flush_body(ctx);
            if self.hovered.is_some_and(|idx| {
                !self
                    .body_handles
                    .treemap_pool
                    .fitted()
                    .iter()
                    .any(|ft| ft.index == idx)
            }) {
                self.clear_hover_state(ctx);
            }
        }
        if !geom_cleared_hover && (hover_dirty || (was_body_dirty && self.hovered.is_some())) {
            update_hover_in_place(
                &mut ctx.ui,
                &mut self.body_handles,
                &mut self.detail_card,
                &self.scene.tiles,
                self.hovered,
                self.pointer_world,
                &ctx.host.language,
            );
        }
    }

    fn retry(&mut self, ctx: &mut WidgetContext<'_>) {
        self.last_error = None;
        self.reconcile_catalog(ctx);
        if !self.awaiting_market && !self.is_selected_empty_for_active_tab() {
            self.start_active_poll(ctx, false);
        }
        self.sync_surface_status(ctx);
        self.flush_header(ctx);
        self.flush_body(ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        dismiss_options_popover(
            ctx.ui.window,
            &ctx.ui.theme,
            &mut self.body_handles,
            &self.config,
            self.last_body_width.unwrap_or(0.0),
        );
        close_context_menu(ctx.ui.window, &mut self.body_handles);
        self.sync_surface_status(ctx);
        ctx.surface
            .refresh_presentation(&mut ctx.ui, &ctx.host.language);
        let header_container = mount_leading_header(&mut ctx.ui, self.header_slot);
        let header_state = HeaderSyncState {
            active_tab: self.config.active_tab,
            actions: &self.actions,
            dispatcher: &ctx.host.dispatcher,
            lang: &ctx.host.language,
        };
        self.header_handles = mount_header(&mut ctx.ui, header_container, &header_state);
        self.header_dirty = false;

        let eff_spot = self.effective_spot_venues();
        let eff_perp = self.effective_perp_venues();
        let (refresh_disabled, refresh_paused) = self.refresh_flags();
        let body_state = BodySyncState {
            config: &self.config,
            spot_venues: &self.spot_venues,
            effective_spot_venues: &eff_spot,
            perp_venues: &self.perp_venues,
            effective_perp_venues: &eff_perp,
            active_sector: self.active_sector,
            search_query: self.search_query.as_str(),
            scene: &self.scene,
            scene_version: self.scene_version,
            us_session: self.us_session,
            awaiting_market: self.awaiting_market,
            selected_empty: self.is_selected_empty_for_active_tab(),
            has_loaded_snapshot: self.has_loaded_snapshot,
            refresh_disabled,
            refresh_paused,
            countdown_text: self.countdown_text.as_ref(),
            hovered: self.hovered,
            stage_size: self.last_stage_rect.map(|r| r.size),
            body_width: self.last_body_width.unwrap_or(0.0),
            lang: &ctx.host.language,
        };
        refresh_body_theme_or_locale(&mut ctx.ui, &mut self.body_handles, &body_state);
        self.body_dirty = true;
        self.flush_body(ctx);
        self.detail_card
            .apply_theme_or_locale(ctx.ui.window, &ctx.ui.theme, &ctx.host.language);
        if self.hovered.is_some() {
            update_hover_in_place(
                &mut ctx.ui,
                &mut self.body_handles,
                &mut self.detail_card,
                &self.scene.tiles,
                self.hovered,
                self.pointer_world,
                &ctx.host.language,
            );
        }
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        if let Some(venue) = decode_connect_venue(action_id) {
            ctx.request_venue_action(VenueHostRequest::Connect(venue));
        } else if action_id == ACTION_CONFIGURE_CREDENTIALS {
            let candidates = self.waiting_candidates();
            if let Some(venue) = candidates
                .iter()
                .copied()
                .find(|&v| ctx.host.needs_credentials(v))
                .or_else(|| candidates.first().copied())
            {
                ctx.request_venue_action(VenueHostRequest::ConfigureCredentials(venue));
            }
        } else if action_id == ACTION_OPEN_CONNECTION_CENTER {
            ctx.request_venue_action(VenueHostRequest::OpenConnectionCenter);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        match self.config.active_tab {
            MarketHeatmapTab::Spot => VenueMask::from_slice(&self.config.spot.venues),
            MarketHeatmapTab::Perps => VenueMask::from_slice(&self.config.perps.venues),
            MarketHeatmapTab::UsStocks => VenueMask::single(VenueId::Longbridge),
        }
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        if self.spot_venue_cache.is_empty()
            && self.perp_venue_cache.is_empty()
            && self.us_universe_cache.is_empty()
        {
            return None;
        }
        Some(MarketHeatmapWarm {
            active_tab: self.config.active_tab,
            spot_venue_cache: self.spot_venue_cache.clone(),
            perp_venue_cache: self.perp_venue_cache.clone(),
            us_universe_cache: self.us_universe_cache.clone(),
            spot_next_refresh_at_ms: self.spot_next_refresh_at_ms,
            perp_next_refresh_at_ms: self.perp_next_refresh_at_ms,
            us_next_refresh_at_ms: self.us_next_refresh_at_ms,
        })
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(service) = self.service.as_mut() {
            service.stop();
        }
        dismiss_options_popover(
            ctx.ui.window,
            &ctx.ui.theme,
            &mut self.body_handles,
            &self.config,
            self.last_body_width.unwrap_or(0.0),
        );
        close_context_menu(ctx.ui.window, &mut self.body_handles);
        self.detail_card.unmount(ctx.ui.window);
        clear_children_and_layout_cache(&mut ctx.ui, self.header_slot);
        clear_children_and_layout_cache(&mut ctx.ui, self.body_slot);
    }
}
