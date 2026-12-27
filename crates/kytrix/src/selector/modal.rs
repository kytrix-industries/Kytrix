use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use config::{
    hub::{NetworkSnapshot, VenuesSnapshot},
    schema::NetworkSettings,
};
use i18n::{locale::Locale, translate::Translate};
use market_model::{error::VenueLoadState, venue::VenueId};
use tokio::sync::watch;
use ui::{
    app::Window,
    event::KeyCode,
    interaction::PopupId,
    math::LogicalSize,
    theme::{Theme, ThemeConfig},
};
use widget::services::{InstrumentPickedCallback, InstrumentPickerRequest, PickerHandle};

use crate::{
    app::services::ShellServices,
    selector::{
        trading::{TradingSelector, snapshot_venue_states},
        venue_connect::SelectorShellRequest,
    },
};

pub struct InstrumentSelectorModal {
    active: Option<Box<TradingSelector>>,
    generation: u64,
    active_generation: Arc<AtomicU64>,
    pending_unmount: Vec<PopupId>,
    pending_shell_requests: Vec<SelectorShellRequest>,
    venue_states_rx: Option<watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>>,
    venues_cfg_rx: Option<watch::Receiver<Arc<VenuesSnapshot>>>,
    catalog_gen_rx: Option<watch::Receiver<u64>>,
    network_rx: Option<watch::Receiver<Arc<NetworkSnapshot>>>,
    last_catalog_gen: u64,
    last_venue_states: [(VenueLoadState, bool); VenueId::ALL.len()],
    last_network: Option<NetworkSettings>,
    last_network_gen: u64,
    last_locale: Option<Locale>,
    last_theme_config: Option<ThemeConfig>,
    last_viewport: LogicalSize,
}

impl Default for InstrumentSelectorModal {
    fn default() -> Self {
        Self::new()
    }
}

impl InstrumentSelectorModal {
    pub fn new() -> Self {
        Self {
            active: None,
            generation: 0,
            active_generation: Arc::new(AtomicU64::new(0)),
            pending_unmount: Vec::new(),
            pending_shell_requests: Vec::new(),
            venue_states_rx: None,
            venues_cfg_rx: None,
            catalog_gen_rx: None,
            network_rx: None,
            last_catalog_gen: 0,
            last_venue_states: std::array::from_fn(|_| (VenueLoadState::Unloaded, false)),
            last_network: None,
            last_network_gen: 0,
            last_locale: None,
            last_theme_config: None,
            last_viewport: LogicalSize::ZERO,
        }
    }

    pub fn open(
        &mut self,
        request: InstrumentPickerRequest,
        callback: InstrumentPickedCallback,
        services: &ShellServices,
        tr: &Translate,
    ) -> PickerHandle {
        self.close();
        self.generation = self.generation.wrapping_add(1).max(1);
        let my_gen = self.generation;
        self.active_generation.store(my_gen, Ordering::Release);

        let mut venue_states_rx = services.venue_directory.subscribe_states();
        let _ = venue_states_rx.borrow_and_update();
        let mut venues_cfg_rx = services.config.subscribe_venues();
        let _ = venues_cfg_rx.borrow_and_update();
        let mut catalog_gen_rx = services.catalog.subscribe_generation();
        let _ = catalog_gen_rx.borrow_and_update();
        let mut network_rx = services.config.subscribe_network();
        let net_snap = network_rx.borrow_and_update().clone();

        self.venue_states_rx = Some(venue_states_rx);
        self.venues_cfg_rx = Some(venues_cfg_rx);
        self.catalog_gen_rx = Some(catalog_gen_rx);
        self.network_rx = Some(network_rx);

        let venue_states = snapshot_venue_states(services.venue_directory.as_ref());
        let catalog = services.catalog.snapshot();
        let network = net_snap.settings.clone();
        self.last_catalog_gen = catalog.generation();
        self.last_venue_states = venue_states.clone();
        self.last_network = Some(network.clone());
        self.last_network_gen = net_snap.generation;
        self.last_locale = Some(tr.locale());

        self.active = Some(Box::new(TradingSelector::new_with_states(
            request,
            catalog,
            Arc::clone(&services.venue_directory),
            venue_states,
            network,
            tr.clone(),
            callback,
        )));

        let active_gen = Arc::clone(&self.active_generation);
        PickerHandle::new(move || {
            let _ = active_gen.compare_exchange(my_gen, 0, Ordering::AcqRel, Ordering::Acquire);
        })
    }

    pub fn is_open(&self) -> bool {
        self.active.as_ref().is_some_and(|sel| !sel.is_closed())
            && self.active_generation.load(Ordering::Acquire) == self.generation
            && self.generation != 0
    }

    pub fn close(&mut self) {
        self.active_generation.store(0, Ordering::Release);
        self.venue_states_rx = None;
        self.venues_cfg_rx = None;
        self.catalog_gen_rx = None;
        self.network_rx = None;
        if let Some(mut active) = self.active.take() {
            self.pending_shell_requests
                .extend(active.drain_shell_requests());
            active.cancel();
            if let Some(pid) = active.mounted_overlay() {
                self.pending_unmount.push(pid);
            }
        }
    }

    pub fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        if let Some(active) = self.active.as_mut() {
            self.pending_shell_requests
                .extend(active.drain_shell_requests());
        }
        std::mem::take(&mut self.pending_shell_requests)
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        self.reconcile_closed();
        let handled = match self.active.as_mut() {
            Some(sel) => sel.handle_key(code),
            None => false,
        };
        if self.active.as_ref().is_some_and(|sel| sel.is_closed()) {
            self.close();
        }
        handled
    }

    pub fn tick(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
    ) {
        self.flush_pending_unmounts(window);
        self.reconcile_closed();
        self.flush_pending_unmounts(window);

        if self.active.is_none() {
            return;
        }

        let venue_states_changed = self
            .venue_states_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if venue_states_changed && let Some(rx) = &mut self.venue_states_rx {
            let _ = rx.borrow_and_update();
        }

        let venues_cfg_changed = self
            .venues_cfg_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if venues_cfg_changed && let Some(rx) = &mut self.venues_cfg_rx {
            let _ = rx.borrow_and_update();
        }

        let catalog_rx_changed = self
            .catalog_gen_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if catalog_rx_changed && let Some(rx) = &mut self.catalog_gen_rx {
            let _ = rx.borrow_and_update();
        }

        let network_rx_changed = self
            .network_rx
            .as_mut()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        let mut network_changed = false;
        if network_rx_changed && let Some(rx) = &mut self.network_rx {
            let snap = rx.borrow_and_update().clone();
            if snap.generation != self.last_network_gen
                || self.last_network.as_ref() != Some(&snap.settings)
            {
                self.last_network_gen = snap.generation;
                self.last_network = Some(snap.settings.clone());
                network_changed = true;
            }
        }

        let locale = tr.locale();
        let theme_cfg = theme.config;
        let viewport = window.viewport();

        let mut needs_rebuild = self.last_locale != Some(locale)
            || self.last_theme_config != Some(theme_cfg)
            || self.last_viewport != viewport;

        if venue_states_changed || venues_cfg_changed || catalog_rx_changed || network_changed {
            let venue_states = if venue_states_changed || venues_cfg_changed {
                snapshot_venue_states(services.venue_directory.as_ref())
            } else {
                self.last_venue_states.clone()
            };
            let catalog = services.catalog.snapshot();
            let catalog_gen = catalog.generation();
            let states_changed = venue_states != self.last_venue_states;
            let network = self
                .last_network
                .clone()
                .unwrap_or_else(|| services.config.current().network.clone());

            if catalog_gen != self.last_catalog_gen
                || catalog_rx_changed
                || states_changed
                || network_changed
            {
                self.last_catalog_gen = catalog_gen;
                self.last_venue_states = venue_states.clone();
                if let Some(sel) = self.active.as_mut() {
                    sel.sync_venue_states_with_snapshot(catalog, venue_states, network);
                }
                needs_rebuild = true;
            }
        }

        if let Some(sel) = self.active.as_mut() {
            if sel.drain_ui_actions() {
                needs_rebuild = true;
            }
            self.pending_shell_requests
                .extend(sel.drain_shell_requests());
        }

        if self.active.as_ref().is_some_and(|sel| sel.is_closed()) {
            if let Some(mut active) = self.active.take() {
                self.pending_shell_requests
                    .extend(active.drain_shell_requests());
                active.unmount_animated(window, theme);
            }
            self.venue_states_rx = None;
            self.venues_cfg_rx = None;
            self.catalog_gen_rx = None;
            self.network_rx = None;
            self.active_generation.store(0, Ordering::Release);
            return;
        }

        if needs_rebuild || self.active.as_ref().is_some_and(|sel| sel.is_dirty()) {
            self.rebuild(window, theme, tr);
        }
    }

    pub fn rebuild(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        self.flush_pending_unmounts(window);
        self.reconcile_closed();
        self.flush_pending_unmounts(window);

        self.last_locale = Some(tr.locale());
        self.last_theme_config = Some(theme.config);
        self.last_viewport = window.viewport();

        if let Some(sel) = self.active.as_mut() {
            sel.rebuild(window, theme, tr);
        }
    }

    pub fn trading(&self) -> Option<&TradingSelector> {
        if !self.is_open() {
            return None;
        }
        self.active.as_deref()
    }

    pub fn trading_mut(&mut self) -> Option<&mut TradingSelector> {
        self.reconcile_closed();
        self.active.as_deref_mut()
    }

    fn reconcile_closed(&mut self) {
        if self.active.is_none() {
            return;
        }
        let handle_dropped = self.generation != 0
            && self.active_generation.load(Ordering::Acquire) != self.generation;
        let closed = self.active.as_ref().is_some_and(|sel| sel.is_closed());
        if handle_dropped || closed {
            self.close();
        }
    }

    fn flush_pending_unmounts(&mut self, window: &mut Window) {
        for pid in self.pending_unmount.drain(..) {
            let _ = window.dismiss_overlay(pid);
        }
    }
}
