use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use config::{
    hub::{NetworkSnapshot, PinnedMarketsSnapshot},
    schema::MAX_PINNED_MARKETS,
};
use data_core::ws_metrics::WsConnectionMetrics;
use i18n::{locale::Locale, translate::Translate};
use jiff::Timestamp;
use kytrix_model::{
    calendar::{
        MarketCalendarState, MarketEvalSnapshot, MarketSessionKind, PinnedMarketEval,
        PinnedMarketEvalVec, format_utc_clock,
    },
    domains::AsciiCode16,
    ports::MarketCalendarSource,
};
use market_model::{
    error::VenueLoadState,
    ports::VenueDirectory,
    venue::{VenueId, VenueMask},
};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
};
use tokio_util::sync::CancellationToken;
use ui::{
    app::Window,
    color::Color,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
    },
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{IconSize, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};

use crate::chrome::{
    connection_center::{
        ConnectionCenter, ConnectionCenterAction, ConnectionCenterInput, VenueBarSummary,
        aggregate_bar_venues, brand_icon_for_venue, health_color, venue_chip_health,
    },
    sessions_popover::{
        SessionsPopover, SessionsPopoverAction, SessionsPopoverInput, session_status_color,
    },
};

pub const STATUSBAR_HEIGHT: f32 = 24.0;
pub const STATUSBAR_INSET_X_PX: f32 = 4.0;
pub const CHIP_BUDGET_PX: f32 = 58.0;
pub const SUMMARY_AND_DIVIDER_BUDGET_PX: f32 = 64.0;
pub const COMPACT_HYSTERESIS_PX: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePopover {
    None,
    Sessions,
    Connections,
}

#[derive(Clone, PartialEq, Eq)]
struct LeftSlotStructureKey {
    theme: ThemeConfig,
    locale: Locale,
    calendar_gen: u64,
    pinned_key: SmallVec<[u16; MAX_PINNED_MARKETS]>,
}

struct PinnedMarketItemNodes {
    item_node: NodeId,
    mic: AsciiCode16,
    mic_node: NodeId,
    status_node: NodeId,
    last_status: MarketSessionKind,
}

struct LeftSlotNodes {
    structure: LeftSlotStructureKey,
    collapsed_icon: Option<NodeId>,
    items: SmallVec<[PinnedMarketItemNodes; MAX_PINNED_MARKETS]>,
    dividers: SmallVec<[NodeId; MAX_PINNED_MARKETS - 1]>,
    last_open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ConnectionBarSignature {
    theme: ThemeConfig,
    locale: Locale,
    open: bool,
    compact_mode: bool,
    venues: [VenueBarSummary; VenueId::ALL.len()],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RightSlotStructureKey {
    theme: ThemeConfig,
    active_ws_mask: VenueMask,
    compact_mode: bool,
}

struct VenueChipNodes {
    venue: VenueId,
    chip_node: NodeId,
    rtt_node: NodeId,
    last_color: Color,
    last_rtt_ms: Option<u32>,
    last_rtt_len: usize,
}

struct RightSlotNodes {
    structure: RightSlotStructureKey,
    chips: SmallVec<[VenueChipNodes; VenueId::ALL.len()]>,
    divider_node: Option<NodeId>,
    summary_group: NodeId,
    summary_icon: NodeId,
    summary_text: NodeId,
    last_loaded_count: usize,
    last_open: bool,
    last_theme: ThemeConfig,
    last_locale: Locale,
}

pub struct StatusBarSources {
    pub runtime: Handle,
    pub dispatcher: Dispatcher,
    pub market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    pub kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    pub venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    pub venue_directory: Arc<dyn VenueDirectory>,
    pub network_rx: watch::Receiver<Arc<NetworkSnapshot>>,
    pub market_calendar: Arc<dyn MarketCalendarSource>,
    pub pinned_markets_rx: watch::Receiver<Arc<PinnedMarketsSnapshot>>,
    pub clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

pub struct StatusBar {
    root: NodeId,
    left_slot: NodeId,
    right_slot: NodeId,
    root_width_px: Rc<Cell<f32>>,
    left_width_px: Rc<Cell<f32>>,
    last_viewport_w: f32,
    compact_mode: bool,
    compact_mode_flag: Arc<AtomicBool>,
    sessions_popover: SessionsPopover,
    connection_center: ConnectionCenter,
    last_popover: ActivePopover,
    active_popover: Rc<Cell<ActivePopover>>,
    sessions_popover_flag: Arc<AtomicBool>,
    sessions_notify: Arc<Notify>,
    connections_popover_flag: Arc<AtomicBool>,
    clock: Arc<dyn Fn() -> Timestamp + Send + Sync>,
    market_ws_rx: watch::Receiver<Arc<[WsConnectionMetrics]>>,
    kytrix_ws_rx: watch::Receiver<Option<WsConnectionMetrics>>,
    venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    venue_directory: Arc<dyn VenueDirectory>,
    network_rx: watch::Receiver<Arc<NetworkSnapshot>>,
    market_calendar: Arc<dyn MarketCalendarSource>,
    market_calendar_rx: watch::Receiver<Arc<MarketCalendarState>>,
    pinned_markets_rx: watch::Receiver<Arc<PinnedMarketsSnapshot>>,
    telemetry_dirty: Arc<AtomicBool>,
    cached_market_ws: Arc<[WsConnectionMetrics]>,
    cached_kytrix_ws: Option<WsConnectionMetrics>,
    cached_venue_states: Arc<[(VenueId, VenueLoadState)]>,
    cached_network: Arc<NetworkSnapshot>,
    cached_venues: [VenueBarSummary; VenueId::ALL.len()],
    cached_calendar: Arc<MarketCalendarState>,
    cached_pinned: Arc<PinnedMarketsSnapshot>,
    pinned_scratch: PinnedMarketEvalVec,
    all_markets_scratch: Vec<MarketEvalSnapshot>,
    next_pinned_transition_sec: Arc<AtomicI64>,
    last_eval_sec: i64,
    last_all_eval_sec: i64,
    next_all_transition_sec: i64,
    last_all_eval_calendar_gen: u64,
    all_eval_gen: u64,
    market_ws_gen: u64,
    kytrix_ws_gen: u64,
    venue_states_gen: u64,
    network_gen: u64,
    left_nodes: Option<LeftSlotNodes>,
    right_nodes: Option<RightSlotNodes>,
    last_conn_bar_sig: Option<ConnectionBarSignature>,
    cancel: CancellationToken,
}

impl StatusBar {
    pub fn mount(
        window: &mut Window,
        bar_parent: NodeId,
        theme: &Arc<Theme>,
        sources: StatusBarSources,
    ) -> Self {
        let StatusBarSources {
            runtime,
            dispatcher,
            market_ws_rx,
            kytrix_ws_rx,
            venue_states_rx,
            venue_directory,
            network_rx,
            market_calendar,
            pinned_markets_rx,
            clock,
        } = sources;
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let active_popover = Rc::new(Cell::new(ActivePopover::None));

        let root = ctx.mount_box(
            bar_parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(theme.chrome.status_bar)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(theme.chrome.status_bar)
                .padding(LogicalEdges::xy(px(STATUSBAR_INSET_X_PX), px(0.0)))
                .align_center()
                .justify_between()
                .gap(theme.spacing.sm, px(0.0)),
            VisualStyle::default(),
        );
        let left_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_cursor(left_slot, Cursor::Pointer);
        ctx.set_focusable(left_slot, FocusPolicy::TabStop);
        ctx.set_a11y(
            left_slot,
            accesskit::Role::Button,
            SmolStr::new_static("Global Markets"),
            None,
        );
        attach_button_motion(&mut ctx, left_slot, Color::TRANSPARENT, None, false);
        let sess_toggle_ref = Rc::clone(&active_popover);
        wire_click_handler(&mut ctx, left_slot, false, move || {
            let next = match sess_toggle_ref.get() {
                ActivePopover::Sessions => ActivePopover::None,
                _ => ActivePopover::Sessions,
            };
            sess_toggle_ref.set(next);
        });
        let right_slot = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .height(px(18.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_cursor(right_slot, Cursor::Pointer);
        ctx.set_focusable(right_slot, FocusPolicy::TabStop);
        ctx.set_a11y(
            right_slot,
            accesskit::Role::Button,
            SmolStr::new_static("Connections"),
            None,
        );
        attach_button_motion(&mut ctx, right_slot, Color::TRANSPARENT, None, false);
        let conn_toggle_ref = Rc::clone(&active_popover);
        wire_click_handler(&mut ctx, right_slot, false, move || {
            let next = match conn_toggle_ref.get() {
                ActivePopover::Connections => ActivePopover::None,
                _ => ActivePopover::Connections,
            };
            conn_toggle_ref.set(next);
        });

        let root_width_px = Rc::new(Cell::new(0.0_f32));
        let left_width_px = Rc::new(Cell::new(0.0_f32));
        let rw = Rc::clone(&root_width_px);
        let rw_disp = dispatcher.clone();
        ctx.window.on_layout_change(root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            if (rw.get() - w).abs() > 0.1 {
                rw.set(w);
                rw_disp.wake();
            }
        });
        let lw = Rc::clone(&left_width_px);
        let lw_disp = dispatcher.clone();
        ctx.window.on_layout_change(left_slot, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            if (lw.get() - w).abs() > 0.1 {
                lw.set(w);
                lw_disp.wake();
            }
        });

        let cancel = CancellationToken::new();
        let sessions_popover_flag = Arc::new(AtomicBool::new(false));
        let sessions_notify = Arc::new(Notify::new());
        let connections_popover_flag = Arc::new(AtomicBool::new(false));
        let compact_mode_flag = Arc::new(AtomicBool::new(false));
        let telemetry_dirty = Arc::new(AtomicBool::new(true));

        let market_calendar_rx = market_calendar.subscribe();
        let cached_calendar = market_calendar.current();
        let cached_pinned = pinned_markets_rx.borrow().clone();
        let init_now = clock();
        let mut init_scratch = PinnedMarketEvalVec::new();
        let init_next_ts = cached_calendar
            .calendar
            .evaluate_pinned_into(&cached_pinned.mics, init_now, &mut init_scratch)
            .unwrap_or(i64::MAX);
        let next_pinned_transition_sec = Arc::new(AtomicI64::new(init_next_ts));

        let sess_cancel = cancel.clone();
        let sess_clock = Arc::clone(&clock);
        let sess_open = Arc::clone(&sessions_popover_flag);
        let sess_notify = Arc::clone(&sessions_notify);
        let sess_disp = dispatcher.clone();
        let bg_next_ts = Arc::clone(&next_pinned_transition_sec);
        let mut cal_rx = market_calendar.subscribe();
        let mut pin_rx = pinned_markets_rx.clone();
        let mut bg_cal = cal_rx.borrow_and_update().clone();
        let mut bg_pin = pin_rx.borrow_and_update().clone();
        let mut bg_scratch = PinnedMarketEvalVec::new();
        let mut last_bg_sec = init_now.as_second();
        runtime.spawn(async move {
            let mut cal_open = true;
            let mut pin_open = true;
            let mut bg_pin_stale = false;
            let mut timer_armed = false;
            let mut timer_open_mode = false;
            let mut timer_target_ts = i64::MAX;
            let sleep = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(sleep);
            loop {
                let is_open = sess_open.load(Ordering::Relaxed);
                if is_open {
                    if !timer_armed || !timer_open_mode {
                        let now = sess_clock();
                        let subsec_ns = now.subsec_nanosecond().clamp(0, 999_999_999) as u64;
                        let remain_ns = 1_000_000_000u64.saturating_sub(subsec_ns).max(10_000_000);
                        sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + Duration::from_nanos(remain_ns));
                        timer_armed = true;
                        timer_open_mode = true;
                    }
                } else {
                    let next_ts = bg_next_ts.load(Ordering::Relaxed);
                    if next_ts == i64::MAX {
                        timer_armed = false;
                        timer_open_mode = false;
                        timer_target_ts = i64::MAX;
                    } else if !timer_armed || timer_open_mode || timer_target_ts != next_ts {
                        let now_sec = sess_clock().as_second();
                        let delta_s = next_ts.saturating_sub(now_sec).clamp(1, 3600) as u64;
                        sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + Duration::from_secs(delta_s));
                        timer_armed = true;
                        timer_open_mode = false;
                        timer_target_ts = next_ts;
                    }
                }

                tokio::select! {
                    () = sess_cancel.cancelled() => break,
                    () = sess_notify.notified() => {
                        if bg_pin_stale && !sess_open.load(Ordering::Relaxed) {
                            bg_pin = pin_rx.borrow_and_update().clone();
                            bg_pin_stale = false;
                        }
                    }
                    res = cal_rx.changed(), if cal_open => {
                        if res.is_ok() {
                            bg_cal = cal_rx.borrow_and_update().clone();
                            if bg_pin_stale {
                                bg_pin = pin_rx.borrow_and_update().clone();
                                bg_pin_stale = false;
                            }
                            let now = sess_clock();
                            let next_ts = bg_cal
                                .calendar
                                .evaluate_pinned_into(&bg_pin.mics, now, &mut bg_scratch)
                                .unwrap_or(i64::MAX);
                            bg_next_ts.store(next_ts, Ordering::Relaxed);
                            sess_disp.wake();
                        } else {
                            cal_open = false;
                        }
                    }
                    res = pin_rx.changed(), if pin_open => {
                        if res.is_ok() {
                            if sess_open.load(Ordering::Relaxed) {
                                bg_pin_stale = true;
                            } else {
                                bg_pin = pin_rx.borrow_and_update().clone();
                                bg_pin_stale = false;
                                let now = sess_clock();
                                let next_ts = bg_cal
                                    .calendar
                                    .evaluate_pinned_into(&bg_pin.mics, now, &mut bg_scratch)
                                    .unwrap_or(i64::MAX);
                                bg_next_ts.store(next_ts, Ordering::Relaxed);
                            }
                            sess_disp.wake();
                        } else {
                            pin_open = false;
                        }
                    }
                    () = &mut sleep, if timer_armed => {
                        timer_armed = false;
                        if bg_pin_stale {
                            bg_pin = pin_rx.borrow_and_update().clone();
                            bg_pin_stale = false;
                        }
                        let now = sess_clock();
                        let now_sec = now.as_second();
                        if now_sec == last_bg_sec {
                            continue;
                        }
                        if !sess_open.load(Ordering::Relaxed)
                            && now_sec < bg_next_ts.load(Ordering::Relaxed)
                            && now_sec >= last_bg_sec
                        {
                            last_bg_sec = now_sec;
                            continue;
                        }
                        last_bg_sec = now_sec;
                        let next_ts = bg_cal
                            .calendar
                            .evaluate_pinned_into(&bg_pin.mics, now, &mut bg_scratch)
                            .unwrap_or(i64::MAX);
                        bg_next_ts.store(next_ts, Ordering::Relaxed);
                        sess_disp.wake();
                    }
                }
            }
        });

        let ws_cancel = cancel.clone();
        let dirty_flag = Arc::clone(&telemetry_dirty);
        let conn_open = Arc::clone(&connections_popover_flag);
        let compact_flag = Arc::clone(&compact_mode_flag);
        let mut m_rx = market_ws_rx.clone();
        let mut k_rx = kytrix_ws_rx.clone();
        let mut v_rx = venue_states_rx.clone();
        let mut n_rx = network_rx.clone();
        let mut bg_venue_states = v_rx.borrow_and_update().clone();
        let init_ws = m_rx.borrow_and_update().clone();
        let mut last_bg_venues = aggregate_bar_venues(bg_venue_states.as_ref(), init_ws.as_ref());
        let mut bg_venues_stale = false;
        let _ = k_rx.borrow_and_update();
        let _ = n_rx.borrow_and_update();
        runtime.spawn(async move {
            let mut market_open = true;
            let mut kytrix_open = true;
            let mut venue_open = true;
            let mut network_open = true;
            while market_open || kytrix_open || venue_open || network_open {
                tokio::select! {
                    () = ws_cancel.cancelled() => break,
                    res = m_rx.changed(), if market_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            if conn_open.load(Ordering::Relaxed) {
                                bg_venues_stale = true;
                                dispatcher.wake();
                            } else if compact_flag.load(Ordering::Relaxed) {
                                bg_venues_stale = true;
                            } else {
                                let next_venues = {
                                    let ws = m_rx.borrow_and_update();
                                    aggregate_bar_venues(
                                        bg_venue_states.as_ref(),
                                        ws.as_ref(),
                                    )
                                };
                                if bg_venues_stale || next_venues != last_bg_venues {
                                    last_bg_venues = next_venues;
                                    bg_venues_stale = false;
                                    dispatcher.wake();
                                }
                            }
                        } else {
                            market_open = false;
                        }
                    }
                    res = k_rx.changed(), if kytrix_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            if conn_open.load(Ordering::Relaxed) {
                                dispatcher.wake();
                            }
                        } else {
                            kytrix_open = false;
                        }
                    }
                    res = v_rx.changed(), if venue_open => {
                        if res.is_ok() {
                            bg_venue_states = v_rx.borrow_and_update().clone();
                            let next_venues = {
                                let ws = m_rx.borrow();
                                aggregate_bar_venues(bg_venue_states.as_ref(), ws.as_ref())
                            };
                            last_bg_venues = next_venues;
                            bg_venues_stale = false;
                            dirty_flag.store(true, Ordering::Release);
                            dispatcher.wake();
                        } else {
                            venue_open = false;
                        }
                    }
                    res = n_rx.changed(), if network_open => {
                        if res.is_ok() {
                            dirty_flag.store(true, Ordering::Release);
                            if conn_open.load(Ordering::Relaxed) {
                                dispatcher.wake();
                            }
                        } else {
                            network_open = false;
                        }
                    }
                }
            }
        });

        let cached_market_ws = market_ws_rx.borrow().clone();
        let cached_kytrix_ws = kytrix_ws_rx.borrow().clone();
        let cached_venue_states = venue_states_rx.borrow().clone();
        let cached_network = network_rx.borrow().clone();
        let cached_venues =
            aggregate_bar_venues(cached_venue_states.as_ref(), cached_market_ws.as_ref());
        let last_viewport_w = window.viewport().width.0;

        Self {
            root,
            left_slot,
            right_slot,
            root_width_px,
            left_width_px,
            last_viewport_w,
            compact_mode: false,
            compact_mode_flag,
            sessions_popover: SessionsPopover::new(),
            connection_center: ConnectionCenter::new(),
            last_popover: ActivePopover::None,
            active_popover,
            sessions_popover_flag,
            sessions_notify,
            connections_popover_flag,
            clock,
            market_ws_rx,
            kytrix_ws_rx,
            venue_states_rx,
            venue_directory,
            network_rx,
            market_calendar,
            market_calendar_rx,
            pinned_markets_rx,
            telemetry_dirty,
            cached_market_ws,
            cached_kytrix_ws,
            cached_venue_states,
            cached_network,
            cached_venues,
            cached_calendar,
            cached_pinned,
            pinned_scratch: PinnedMarketEvalVec::new(),
            all_markets_scratch: Vec::new(),
            next_pinned_transition_sec,
            last_eval_sec: i64::MIN,
            last_all_eval_sec: i64::MIN,
            next_all_transition_sec: i64::MIN,
            last_all_eval_calendar_gen: 0,
            all_eval_gen: 0,
            market_ws_gen: 1,
            kytrix_ws_gen: 1,
            venue_states_gen: 1,
            network_gen: 1,
            left_nodes: None,
            right_nodes: None,
            last_conn_bar_sig: None,
            cancel,
        }
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) -> bool {
        let _ = self.telemetry_dirty.swap(false, Ordering::AcqRel);
        let first_sync = self.last_conn_bar_sig.is_none();
        let market_changed = self.market_ws_rx.has_changed().unwrap_or(false);
        let kytrix_changed = self.kytrix_ws_rx.has_changed().unwrap_or(false);
        let venue_changed = self.venue_states_rx.has_changed().unwrap_or(false);
        let network_changed = self.network_rx.has_changed().unwrap_or(false);
        let calendar_changed = self.market_calendar_rx.has_changed().unwrap_or(false);
        let pinned_changed = self.pinned_markets_rx.has_changed().unwrap_or(false);

        if market_changed {
            self.cached_market_ws = self.market_ws_rx.borrow_and_update().clone();
            self.market_ws_gen = self.market_ws_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_market_ws = self.market_ws_rx.borrow_and_update().clone();
        }
        if kytrix_changed {
            self.cached_kytrix_ws = self.kytrix_ws_rx.borrow_and_update().clone();
            self.kytrix_ws_gen = self.kytrix_ws_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_kytrix_ws = self.kytrix_ws_rx.borrow_and_update().clone();
        }
        if venue_changed {
            self.cached_venue_states = self.venue_states_rx.borrow_and_update().clone();
            self.venue_states_gen = self.venue_states_gen.wrapping_add(1).max(1);
        } else if first_sync {
            self.cached_venue_states = self.venue_states_rx.borrow_and_update().clone();
        }
        if network_changed || first_sync {
            self.cached_network = self.network_rx.borrow_and_update().clone();
            if network_changed {
                self.network_gen = self.network_gen.wrapping_add(1).max(1);
            }
        }
        if calendar_changed {
            self.cached_calendar = self.market_calendar_rx.borrow_and_update().clone();
        } else if first_sync {
            let _ = self.market_calendar_rx.borrow_and_update();
            self.cached_calendar = self.market_calendar.current();
        }
        if pinned_changed || first_sync {
            self.cached_pinned = self.pinned_markets_rx.borrow_and_update().clone();
        }
        if market_changed || venue_changed || first_sync {
            self.cached_venues = aggregate_bar_venues(
                self.cached_venue_states.as_ref(),
                self.cached_market_ws.as_ref(),
            );
        }

        self.update_responsive_tier(window);

        let current_popover = self.active_popover.get();
        let sessions_open = current_popover == ActivePopover::Sessions;
        if self.sessions_popover_flag.load(Ordering::Relaxed) != sessions_open {
            self.sessions_popover_flag
                .store(sessions_open, Ordering::Relaxed);
            self.sessions_notify.notify_one();
        }
        let connections_open = current_popover == ActivePopover::Connections;
        if self.connections_popover_flag.load(Ordering::Relaxed) != connections_open {
            self.connections_popover_flag
                .store(connections_open, Ordering::Relaxed);
        }

        let now = (self.clock)();
        let now_sec = now.as_second();
        let mut dirty = false;

        let left_alive_matching = self.left_nodes.as_ref().is_some_and(|n| {
            n.structure.theme == theme.config
                && n.structure.locale == tr.locale()
                && n.structure.calendar_gen == self.cached_calendar.generation
                && n.last_open == sessions_open
                && n.collapsed_icon.is_none_or(|ic| window.is_alive(ic))
                && n.items.iter().all(|item| {
                    window.is_alive(item.item_node)
                        && window.is_alive(item.mic_node)
                        && window.is_alive(item.status_node)
                })
                && n.dividers.iter().all(|&div| window.is_alive(div))
        });
        let next_ts = self.next_pinned_transition_sec.load(Ordering::Relaxed);
        let can_skip_session_eval = !first_sync
            && !calendar_changed
            && !pinned_changed
            && now_sec >= self.last_eval_sec
            && now_sec < next_ts
            && left_alive_matching;

        if !can_skip_session_eval {
            let computed_next_ts = self
                .cached_calendar
                .calendar
                .evaluate_pinned_into(&self.cached_pinned.mics, now, &mut self.pinned_scratch)
                .unwrap_or(i64::MAX);
            self.next_pinned_transition_sec
                .store(computed_next_ts, Ordering::Relaxed);
            self.last_eval_sec = now_sec;
            if self.sync_left_slot(window, theme, tr, sessions_open) {
                dirty = true;
            }
        }

        let conn_sig = ConnectionBarSignature {
            theme: theme.config,
            locale: tr.locale(),
            open: current_popover == ActivePopover::Connections,
            compact_mode: self.compact_mode,
            venues: self.cached_venues,
        };
        if self.sync_right_slot(window, theme, tr, &conn_sig) {
            dirty = true;
        }

        if self.sync_popover(window, theme, current_popover, now, tr) {
            dirty = true;
        }
        dirty
    }

    fn sync_left_slot(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        open: bool,
    ) -> bool {
        let left_alive = self.left_nodes.as_ref().is_some_and(|n| {
            n.collapsed_icon.is_none_or(|ic| window.is_alive(ic))
                && n.items.iter().all(|item| {
                    window.is_alive(item.item_node)
                        && window.is_alive(item.mic_node)
                        && window.is_alive(item.status_node)
                })
                && n.dividers.iter().all(|&div| window.is_alive(div))
        });

        let pinned_key: SmallVec<[u16; MAX_PINNED_MARKETS]> =
            self.pinned_scratch.iter().map(|e| e.market_idx).collect();
        let structure = LeftSlotStructureKey {
            theme: theme.config,
            locale: tr.locale(),
            calendar_gen: self.cached_calendar.generation,
            pinned_key,
        };

        let can_patch_same_items = left_alive
            && self
                .left_nodes
                .as_ref()
                .is_some_and(|n| n.structure == structure);

        if can_patch_same_items {
            let mut mutated = false;
            let left_slot = self.left_slot;
            let nodes = self.left_nodes.as_mut().expect("alive left slot nodes");

            if open != nodes.last_open {
                apply_slot_button_visual(window, left_slot, theme, open);
                if let Some(icon_node) = nodes.collapsed_icon {
                    let ic_color = if open {
                        theme.palette.text_primary
                    } else {
                        theme.palette.text_secondary
                    };
                    Icon::new(IconName::Calendar)
                        .size(IconSize::Xs.px())
                        .color(ic_color)
                        .update_node(window, icon_node, ic_color);
                }
                nodes.last_open = open;
                mutated = true;
            }

            for (eval, item) in self.pinned_scratch.iter().zip(nodes.items.iter_mut()) {
                if eval.status != item.last_status {
                    let status_color = session_status_color(eval.status, theme);
                    let _ = window.set_text(item.status_node, tr.text(eval.status.i18n_key()));
                    window.set_text_color(item.status_node, status_color);
                    item.last_status = eval.status;
                    mutated = true;
                }
            }

            return mutated;
        }

        let can_patch_pinned_delta = left_alive
            && !self.pinned_scratch.is_empty()
            && self.left_nodes.as_ref().is_some_and(|n| {
                !n.items.is_empty()
                    && n.structure.theme == structure.theme
                    && n.structure.locale == structure.locale
                    && n.structure.calendar_gen == structure.calendar_gen
            });

        if can_patch_pinned_delta {
            let left_slot = self.left_slot;
            let nodes = self.left_nodes.as_mut().expect("alive left slot nodes");
            if open != nodes.last_open {
                apply_slot_button_visual(window, left_slot, theme, open);
                nodes.last_open = open;
            }
            while nodes.items.len() > self.pinned_scratch.len() {
                if let Some(item) = nodes.items.pop() {
                    window.remove_node(item.item_node);
                }
                if let Some(div) = nodes.dividers.pop() {
                    window.remove_node(div);
                }
            }
            for (eval, item) in self.pinned_scratch.iter().zip(nodes.items.iter_mut()) {
                if item.mic != eval.mic {
                    let _ = window.set_text(item.mic_node, eval.mic.as_str());
                    item.mic = eval.mic;
                }
                if eval.status != item.last_status {
                    let status_color = session_status_color(eval.status, theme);
                    let _ = window.set_text(item.status_node, tr.text(eval.status.i18n_key()));
                    window.set_text_color(item.status_node, status_color);
                    item.last_status = eval.status;
                }
            }
            if nodes.items.len() < self.pinned_scratch.len() {
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                for eval in &self.pinned_scratch[nodes.items.len()..] {
                    let div = ctx.mount_box(
                        left_slot,
                        LayoutStyle::default()
                            .width(px(1.0))
                            .height(px(10.0))
                            .flex_shrink(0.0),
                        VisualStyle::default().with_background(theme.palette.divider),
                    );
                    ctx.window.set_pointer_transparent(div, true);
                    nodes.dividers.push(div);
                    nodes.items.push(mount_pinned_market_item(
                        &mut ctx, left_slot, theme, eval, tr,
                    ));
                }
            }
            nodes.structure = structure;
            return true;
        }

        apply_slot_button_visual(window, self.left_slot, theme, open);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        ctx.set_visual_style(self.root, VisualStyle::default());
        ctx.clear_children(self.left_slot);

        let mut collapsed_icon = None;
        let mut items = SmallVec::new();
        let mut dividers = SmallVec::new();

        if self.pinned_scratch.is_empty() {
            ctx.window.set_a11y_label(
                self.left_slot,
                tr.text("shell.market_hours.collapsed_trigger_a11y"),
            );
            ctx.window
                .set_tooltip(self.left_slot, Some(tr.text("shell.market_hours.title")));
            let ic_color = if open {
                theme.palette.text_primary
            } else {
                theme.palette.text_secondary
            };
            let icon_node = Icon::new(IconName::Calendar)
                .size(IconSize::Xs.px())
                .color(ic_color)
                .mount(&mut ctx, self.left_slot);
            ctx.window.set_pointer_transparent(icon_node, true);
            collapsed_icon = Some(icon_node);
        } else {
            ctx.window
                .set_a11y_label(self.left_slot, tr.text("shell.market_hours.title"));
            ctx.window.set_tooltip(self.left_slot, None);
            for (idx, eval) in self.pinned_scratch.iter().enumerate() {
                if idx > 0 {
                    let div = ctx.mount_box(
                        self.left_slot,
                        LayoutStyle::default()
                            .width(px(1.0))
                            .height(px(10.0))
                            .flex_shrink(0.0),
                        VisualStyle::default().with_background(theme.palette.divider),
                    );
                    ctx.window.set_pointer_transparent(div, true);
                    dividers.push(div);
                }
                items.push(mount_pinned_market_item(
                    &mut ctx,
                    self.left_slot,
                    theme,
                    eval,
                    tr,
                ));
            }
        }

        self.left_nodes = Some(LeftSlotNodes {
            structure,
            collapsed_icon,
            items,
            dividers,
            last_open: open,
        });
        true
    }

    fn update_responsive_tier(&mut self, window: &Window) {
        let viewport_w = window.viewport().width.0;
        let root_w = if (self.last_viewport_w - viewport_w).abs() > 0.1 {
            self.last_viewport_w = viewport_w;
            viewport_w
        } else if self.root_width_px.get() > 0.0 {
            self.root_width_px.get()
        } else {
            viewport_w
        };
        if root_w <= 0.0 {
            return;
        }
        let left_w = self.left_width_px.get();
        let avail_right_w = (root_w - left_w - STATUSBAR_INSET_X_PX * 2.0 - 8.0).max(0.0);
        let active_ws_count = self
            .cached_venues
            .iter()
            .filter(|v| v.has_active_ws)
            .count();
        if active_ws_count == 0 {
            return;
        }
        let expanded_needed_w =
            (active_ws_count as f32) * CHIP_BUDGET_PX + SUMMARY_AND_DIVIDER_BUDGET_PX;
        if !self.compact_mode && avail_right_w < expanded_needed_w {
            self.compact_mode = true;
            self.compact_mode_flag.store(true, Ordering::Relaxed);
        } else if self.compact_mode && avail_right_w >= expanded_needed_w + COMPACT_HYSTERESIS_PX {
            self.compact_mode = false;
            self.compact_mode_flag.store(false, Ordering::Relaxed);
        }
    }

    fn sync_right_slot(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        sig: &ConnectionBarSignature,
    ) -> bool {
        let nodes_alive = self.right_nodes.as_ref().is_some_and(|n| {
            window.is_alive(n.summary_group)
                && window.is_alive(n.summary_icon)
                && window.is_alive(n.summary_text)
                && n.chips
                    .iter()
                    .all(|c| window.is_alive(c.chip_node) && window.is_alive(c.rtt_node))
        });

        if nodes_alive && self.last_conn_bar_sig == Some(*sig) {
            return false;
        }

        let mut active_ws_mask = VenueMask::EMPTY;
        for &venue in &VenueId::ALL {
            if sig.venues[venue as usize].has_active_ws {
                active_ws_mask.insert(venue);
            }
        }
        let show_expanded_chips = !sig.compact_mode && !active_ws_mask.is_empty();
        let structure = RightSlotStructureKey {
            theme: sig.theme,
            active_ws_mask: if show_expanded_chips {
                active_ws_mask
            } else {
                VenueMask::EMPTY
            },
            compact_mode: sig.compact_mode || active_ws_mask.is_empty(),
        };

        let loaded_count = sig.venues.iter().filter(|v| v.loaded).count();
        let total_count = VenueId::ALL.len();

        let can_patch_in_place = nodes_alive
            && self
                .right_nodes
                .as_ref()
                .is_some_and(|n| n.structure == structure);

        if can_patch_in_place {
            let mut mutated = false;
            let right_slot = self.right_slot;
            let nodes = self.right_nodes.as_mut().expect("alive right slot nodes");

            for chip in &mut nodes.chips {
                let summary = &sig.venues[chip.venue as usize];
                let tone = venue_chip_health(summary);
                let rtt_color = health_color(tone, theme);
                if rtt_color != chip.last_color {
                    window.set_text_color(chip.rtt_node, rtt_color);
                    chip.last_color = rtt_color;
                    mutated = true;
                }
                if summary.max_rtt_ms != chip.last_rtt_ms {
                    let rtt_text = format_chip_rtt(summary.max_rtt_ms);
                    if rtt_text.len() == chip.last_rtt_len {
                        let _ = window.set_text_paint_only(chip.rtt_node, rtt_text);
                    } else {
                        chip.last_rtt_len = rtt_text.len();
                        let _ = window.set_text(chip.rtt_node, rtt_text);
                    }
                    chip.last_rtt_ms = summary.max_rtt_ms;
                    mutated = true;
                }
            }

            if sig.open != nodes.last_open || theme.config != nodes.last_theme {
                apply_slot_button_visual(window, right_slot, theme, sig.open);
                nodes.last_open = sig.open;
                nodes.last_theme = theme.config;
                mutated = true;
            }
            if sig.locale != nodes.last_locale {
                window.set_a11y_label(right_slot, tr.text("shell.connection_center.title"));
                nodes.last_locale = sig.locale;
                mutated = true;
            }
            if loaded_count != nodes.last_loaded_count {
                let was_zero = nodes.last_loaded_count == 0;
                let is_zero = loaded_count == 0;
                let summary_text = format_smolstr!("{loaded_count}/{total_count}");
                let _ = window.set_text(nodes.summary_text, summary_text);
                if was_zero != is_zero {
                    let neutral_color = if is_zero {
                        theme.palette.text_muted
                    } else {
                        theme.palette.text_secondary
                    };
                    Icon::new(IconName::Network)
                        .size(IconSize::Xs.px())
                        .color(neutral_color)
                        .update_node(window, nodes.summary_icon, neutral_color);
                    window.set_text_color(nodes.summary_text, neutral_color);
                }
                nodes.last_loaded_count = loaded_count;
                mutated = true;
            }

            self.last_conn_bar_sig = Some(*sig);
            return mutated;
        }

        apply_slot_button_visual(window, self.right_slot, theme, sig.open);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        ctx.window
            .set_a11y_label(self.right_slot, tr.text("shell.connection_center.title"));
        ctx.clear_children(self.right_slot);

        let mut chips = SmallVec::new();
        let mut divider_node = None;
        if show_expanded_chips {
            for venue in active_ws_mask.iter() {
                let summary = &sig.venues[venue as usize];
                let chip_nodes = mount_venue_ws_chip(&mut ctx, self.right_slot, venue, summary);
                chips.push(chip_nodes);
            }
            let div = ctx.mount_box(
                self.right_slot,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height(px(10.0))
                    .flex_shrink(0.0),
                VisualStyle::default().with_background(theme.palette.divider),
            );
            ctx.window.set_pointer_transparent(div, true);
            divider_node = Some(div);
        }

        let summary_group = ctx.mount_box(
            self.right_slot,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(summary_group, true);

        let neutral_color = if loaded_count == 0 {
            theme.palette.text_muted
        } else {
            theme.palette.text_secondary
        };
        let summary_icon = Icon::new(IconName::Network)
            .size(IconSize::Xs.px())
            .color(neutral_color)
            .mount(&mut ctx, summary_group);
        ctx.window.set_pointer_transparent(summary_icon, true);

        let summary_text = format_smolstr!("{loaded_count}/{total_count}");
        let label_style = theme
            .text_style(TextRole::CompactLabel, neutral_color)
            .tabular()
            .with_wrap(TextWrap::NoWrap);
        let summary_text_node = ctx.mount_text_styled(
            summary_group,
            summary_text,
            label_style,
            LayoutStyle::default().flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(summary_text_node, true);

        self.right_nodes = Some(RightSlotNodes {
            structure,
            chips,
            divider_node,
            summary_group,
            summary_icon,
            summary_text: summary_text_node,
            last_loaded_count: loaded_count,
            last_open: sig.open,
            last_theme: theme.config,
            last_locale: sig.locale,
        });
        self.last_conn_bar_sig = Some(*sig);
        true
    }

    pub fn drain_actions(&mut self) -> Vec<ConnectionCenterAction> {
        self.connection_center.drain_actions()
    }

    pub fn drain_session_actions(&mut self) -> Vec<SessionsPopoverAction> {
        self.sessions_popover.drain_actions()
    }

    pub const fn root_node(&self) -> NodeId {
        self.root
    }

    pub const fn left_slot_node(&self) -> NodeId {
        self.left_slot
    }

    pub const fn right_slot_node(&self) -> NodeId {
        self.right_slot
    }

    pub fn active_card_node(&self) -> Option<NodeId> {
        match self.active_popover.get() {
            ActivePopover::Sessions => self.sessions_popover.active_card_node(),
            ActivePopover::Connections => self.connection_center.active_card_node(),
            ActivePopover::None => None,
        }
    }

    pub fn sessions_utc_node(&self) -> Option<NodeId> {
        self.sessions_popover.utc_node()
    }

    pub fn sessions_scroll_viewport(&self) -> Option<NodeId> {
        self.sessions_popover.scroll_viewport_node()
    }

    pub fn sessions_pin_button_node(&self, mic: &str) -> Option<NodeId> {
        self.sessions_popover.pin_button_node(mic)
    }

    pub fn sessions_refresh_button_node(&self) -> Option<NodeId> {
        self.sessions_popover.refresh_button_node()
    }

    pub fn sessions_degraded_notice_node(&self) -> Option<NodeId> {
        self.sessions_popover.degraded_notice_node()
    }

    pub fn sessions_pinned_count_badge_node(&self) -> Option<NodeId> {
        self.sessions_popover.pinned_count_badge_node()
    }

    pub fn sessions_market_row_node(&self, mic: &str) -> Option<NodeId> {
        self.sessions_popover.market_row_node(mic)
    }

    pub fn left_slot_item_nodes(&self) -> Vec<(SmolStr, NodeId)> {
        self.left_nodes.as_ref().map_or_else(Vec::new, |n| {
            n.items
                .iter()
                .map(|i| (SmolStr::new(i.mic.as_str()), i.item_node))
                .collect()
        })
    }

    pub fn left_slot_divider_nodes(&self) -> Vec<NodeId> {
        self.left_nodes
            .as_ref()
            .map_or_else(Vec::new, |n| n.dividers.iter().copied().collect())
    }

    pub fn left_slot_collapsed_icon_node(&self) -> Option<NodeId> {
        self.left_nodes.as_ref().and_then(|n| n.collapsed_icon)
    }

    pub fn toggle_sessions_popover(&mut self) {
        let next = match self.active_popover.get() {
            ActivePopover::Sessions => ActivePopover::None,
            _ => ActivePopover::Sessions,
        };
        self.active_popover.set(next);
    }

    pub fn toggle_connection_popover(&mut self) {
        let next = match self.active_popover.get() {
            ActivePopover::Connections => ActivePopover::None,
            _ => ActivePopover::Connections,
        };
        self.active_popover.set(next);
    }

    pub fn toggle_ws_popover(&mut self) {
        self.toggle_connection_popover();
    }

    pub fn close_popovers(&mut self) {
        self.active_popover.set(ActivePopover::None);
    }

    pub fn sessions_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Sessions
    }

    pub fn connection_popover_open(&self) -> bool {
        self.active_popover.get() == ActivePopover::Connections
    }

    pub fn ws_popover_open(&self) -> bool {
        self.connection_popover_open()
    }

    pub fn popover_dirty(&self) -> bool {
        self.active_popover.get() != self.last_popover
    }

    pub const fn is_compact_mode(&self) -> bool {
        self.compact_mode
    }

    pub fn active_ws_venues(&self) -> VenueMask {
        let mut mask = VenueMask::EMPTY;
        for &venue in &VenueId::ALL {
            if self.cached_venues[venue as usize].has_active_ws {
                mask.insert(venue);
            }
        }
        mask
    }

    pub fn loaded_venue_count(&self) -> usize {
        self.cached_venues.iter().filter(|v| v.loaded).count()
    }

    pub fn right_slot_summary_node(&self) -> Option<NodeId> {
        self.right_nodes.as_ref().map(|n| n.summary_group)
    }

    pub fn right_slot_divider_node(&self) -> Option<NodeId> {
        self.right_nodes.as_ref().and_then(|n| n.divider_node)
    }

    pub fn right_slot_chip_nodes(&self) -> Vec<(VenueId, NodeId)> {
        self.right_nodes.as_ref().map_or_else(Vec::new, |n| {
            n.chips.iter().map(|c| (c.venue, c.chip_node)).collect()
        })
    }

    pub fn connection_center_scroll_viewport(&self) -> Option<NodeId> {
        self.connection_center.scroll_viewport_node()
    }

    pub fn connection_center_venue_card_nodes(&self) -> Option<[NodeId; VenueId::ALL.len()]> {
        self.connection_center.venue_card_nodes()
    }

    pub fn connection_center_kytrix_card_node(&self) -> Option<NodeId> {
        self.connection_center.kytrix_card_node()
    }

    fn sync_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        popover: ActivePopover,
        now: Timestamp,
        tr: &Translate,
    ) -> bool {
        let changed_kind = popover != self.last_popover;
        self.last_popover = popover;

        let mut dirty = false;

        if popover != ActivePopover::Sessions && self.sessions_popover.dismiss(window) {
            dirty = true;
        }

        if popover != ActivePopover::Connections && self.connection_center.dismiss(window) {
            dirty = true;
        }

        match popover {
            ActivePopover::None => dirty,
            ActivePopover::Sessions => {
                let now_sec = now.as_second();
                let calendar_gen = self.cached_calendar.generation;
                let same_sec_reuse = now_sec == self.last_all_eval_sec
                    && self.last_all_eval_calendar_gen == calendar_gen
                    && !changed_kind
                    && !self.all_markets_scratch.is_empty();
                let intra_minute_reuse = now_sec > self.last_all_eval_sec
                    && now_sec.div_euclid(60) == self.last_all_eval_sec.div_euclid(60)
                    && now_sec < self.next_all_transition_sec
                    && self.last_all_eval_calendar_gen == calendar_gen
                    && !changed_kind
                    && !self.all_markets_scratch.is_empty();
                if !(same_sec_reuse || intra_minute_reuse) {
                    self.cached_calendar
                        .calendar
                        .evaluate_all_into(now, &mut self.all_markets_scratch);
                    self.last_all_eval_sec = now_sec;
                    self.next_all_transition_sec = self
                        .all_markets_scratch
                        .iter()
                        .filter_map(|s| s.next_transition_ts)
                        .min()
                        .unwrap_or(i64::MAX);
                    self.last_all_eval_calendar_gen = calendar_gen;
                    self.all_eval_gen = self.all_eval_gen.wrapping_add(1).max(1);
                }
                let utc_clock = format_utc_clock(now);
                let active_ref = Rc::clone(&self.active_popover);
                let input = SessionsPopoverInput {
                    calendar_state: self.cached_calendar.as_ref(),
                    snapshots: self.all_markets_scratch.as_slice(),
                    utc_clock: utc_clock.as_str(),
                    pinned_mics: self.cached_pinned.mics.as_ref(),
                    pinned_gen: self.cached_pinned.generation,
                    eval_gen: self.all_eval_gen,
                    tr,
                    animate_enter: changed_kind,
                };
                if self.sessions_popover.sync(
                    window,
                    theme,
                    true,
                    self.left_slot,
                    input,
                    move || {
                        if active_ref.get() == ActivePopover::Sessions {
                            active_ref.set(ActivePopover::None);
                        }
                    },
                ) {
                    dirty = true;
                }
                dirty
            }
            ActivePopover::Connections => {
                if changed_kind {
                    self.venue_directory.probe_idle_venues();
                }
                let active_ref = Rc::clone(&self.active_popover);
                let input = ConnectionCenterInput {
                    venue_states: self.cached_venue_states.as_ref(),
                    market_ws: self.cached_market_ws.as_ref(),
                    kytrix_ws: self.cached_kytrix_ws.as_ref(),
                    venue_directory: self.venue_directory.as_ref(),
                    network: &self.cached_network.settings,
                    tr,
                    market_ws_gen: self.market_ws_gen,
                    kytrix_ws_gen: self.kytrix_ws_gen,
                    venue_states_gen: self.venue_states_gen,
                    network_gen: self.network_gen,
                    animate_enter: changed_kind,
                };
                if self.connection_center.sync(
                    window,
                    theme,
                    true,
                    self.right_slot,
                    input,
                    move || {
                        if active_ref.get() == ActivePopover::Connections {
                            active_ref.set(ActivePopover::None);
                        }
                    },
                ) {
                    dirty = true;
                }
                dirty
            }
        }
    }
}

impl Drop for StatusBar {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn apply_slot_button_visual(window: &mut Window, slot_btn: NodeId, theme: &Arc<Theme>, open: bool) {
    let rest_bg = if open {
        theme.palette.accent_soft
    } else {
        Color::TRANSPARENT
    };
    let vis = if open {
        VisualStyle::default()
            .with_background(rest_bg)
            .with_radius(theme.radius.base)
    } else {
        VisualStyle::default().with_radius(theme.radius.base)
    };
    let mut ctx = UiContext::new(window, Arc::clone(theme));
    ctx.set_visual_style(slot_btn, vis);
    attach_button_motion(&mut ctx, slot_btn, rest_bg, None, false);
}

fn format_chip_rtt(max_rtt_ms: Option<u32>) -> SmolStr {
    match max_rtt_ms {
        Some(mut ms) => {
            let mut buf = [0u8; 16];
            let mut pos = buf.len() - 2;
            buf[pos] = b'm';
            buf[pos + 1] = b's';
            loop {
                pos -= 1;
                buf[pos] = b'0' + (ms % 10) as u8;
                ms /= 10;
                if ms == 0 {
                    break;
                }
            }
            SmolStr::new(std::str::from_utf8(&buf[pos..]).expect("ascii rtt"))
        }
        None => SmolStr::new_static("..."),
    }
}

fn mount_venue_ws_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    venue: VenueId,
    summary: &VenueBarSummary,
) -> VenueChipNodes {
    let theme = Arc::clone(&ctx.theme);
    let p = theme.palette;
    let chip_node = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(2.0), px(0.0)))
            .align_center()
            .gap(theme.spacing.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(chip_node, true);

    let icon_node = Icon::new(brand_icon_for_venue(venue))
        .size(IconSize::Xs.px())
        .color(p.text_secondary)
        .mount(ctx, chip_node);
    ctx.window.set_pointer_transparent(icon_node, true);

    let tone = venue_chip_health(summary);
    let rtt_color = health_color(tone, &theme);
    let rtt_text = format_chip_rtt(summary.max_rtt_ms);
    let rtt_len = rtt_text.len();
    let text_style = theme
        .text_style(TextRole::NumericCompact, rtt_color)
        .with_wrap(TextWrap::NoWrap);
    let rtt_node = ctx.mount_text_styled(
        chip_node,
        rtt_text,
        text_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(rtt_node, true);

    VenueChipNodes {
        venue,
        chip_node,
        rtt_node,
        last_color: rtt_color,
        last_rtt_ms: summary.max_rtt_ms,
        last_rtt_len: rtt_len,
    }
}

fn mount_pinned_market_item(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
    eval: &PinnedMarketEval,
    tr: &Translate,
) -> PinnedMarketItemNodes {
    let p = theme.palette;
    let item_node = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .height(px(18.0))
            .padding(LogicalEdges::xy(px(2.0), px(0.0)))
            .align_center()
            .gap(theme.spacing.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(item_node, true);

    let mic_style = theme
        .text_style(TextRole::NumericCompact, p.text_primary)
        .with_weight(600)
        .with_wrap(TextWrap::NoWrap);
    let mic_node = ctx.mount_text_styled(
        item_node,
        SmolStr::new(eval.mic.as_str()),
        mic_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(mic_node, true);

    let status_color = session_status_color(eval.status, theme);
    let status_style = theme
        .text_style(TextRole::CompactLabel, status_color)
        .with_wrap(TextWrap::NoWrap);
    let status_node = ctx.mount_text_styled(
        item_node,
        tr.text(eval.status.i18n_key()),
        status_style,
        LayoutStyle::default().flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(status_node, true);

    PinnedMarketItemNodes {
        item_node,
        mic: eval.mic,
        mic_node,
        status_node,
        last_status: eval.status,
    }
}
