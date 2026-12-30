use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use config::{
    hub::VenuesSnapshot,
    schema::{AppConfig, MAX_PINNED_MARKETS},
};
use data_core::{
    download::DownloadTask,
    translation::{LocalTranslationService, LocalTranslator},
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::session::{AuthSessionState, SessionEntitlements};
use market_model::{
    error::VenueLoadState,
    venue::{VenueId, VenueMask},
};
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use ui::{
    app::{LocalLayer, Window},
    canvas::CanvasCapability,
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        feedback::{ToastHost, ToastItem, ToastTone},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::{InputKind, KeyCode, KeyState, Modifiers},
    math::{LogicalEdges, px},
    reactive::ReactiveRuntime,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, ThemeSignal},
    tree::NodeId,
};
use widget::{
    follow::FollowMissingTabPolicy,
    pane::workspace::WorkspaceManager,
    persistence::{WorkspaceId, WorkspaceStore, WorkspacesDocument},
    registry::WidgetRegistry,
    services::{
        InstrumentPickedCallback, InstrumentPickerRequest, PickerHandle, VenueHostRequest,
        WidgetHost,
    },
};

use crate::{
    app::{
        ai_runtime::AiModelRuntimeState,
        auth_login::{BrowserLoginEvent, BrowserLoginFlow, account_meta_from_identity},
        avatar::AvatarController,
        services::{ShellServices, audio_policy_from_settings, theme_config_from_app_config},
    },
    chrome::{
        connection_center::ConnectionCenterAction,
        credentials_modal::{CredentialsModalEvent, LongbridgeCredentialsModal},
        kalshi_credentials_modal::{KalshiCredentialsModal, KalshiCredentialsModalEvent},
        kytrix_popover::{KytrixPopover, KytrixPopoverAction, KytrixPopoverInput},
        sessions_popover::SessionsPopoverAction,
        statusbar::{STATUSBAR_HEIGHT, StatusBar, StatusBarSources},
        titlebar::{TITLEBAR_HEIGHT, TitleBar, TitleBarAction, TitleBarState},
        workspace_popover::{WorkspacePopover, WorkspacePopoverAction, WorkspacePopoverInput},
    },
    selector::{modal::InstrumentSelectorModal, venue_connect::SelectorShellRequest},
    settings::{
        modal::{SettingsContext, SettingsEvent, SettingsModal},
        search::SettingsPageId,
    },
    updater::{
        controller::UpdaterPhase,
        dialog::{UpdaterDialog, UpdaterDialogEvent},
    },
};

const WORKSPACE_SAVE_DEBOUNCE: Duration = Duration::from_millis(350);
pub const WORKSPACE_INSET_X_PX: f32 = 4.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShellHostCommand {
    OpenUrl(SmolStr),
    CopyClipboard(SmolStr),
    Minimize,
    ToggleMaximize,
    CloseWindow,
}

struct PendingPickerRequest {
    request: InstrumentPickerRequest,
    callback: InstrumentPickedCallback,
    cancelled: Arc<AtomicBool>,
}

type PendingPickerQueue = Rc<RefCell<Vec<PendingPickerRequest>>>;
type PendingCommandQueue = Arc<parking_lot::Mutex<Vec<ShellHostCommand>>>;
type PendingToastQueue = Arc<parking_lot::Mutex<Vec<ToastItem>>>;
type PendingVenueRequestQueue = Rc<RefCell<Vec<VenueHostRequest>>>;

pub struct ShellApp {
    services: ShellServices,
    registry: WidgetRegistry,
    host: WidgetHost,
    workspace_store: Arc<WorkspaceStore>,
    manager: WorkspaceManager,
    widget_runtime_handles: widget_registry::host_services::WidgetHostRuntimeHandles,
    titlebar: TitleBar,
    workspace_popover: WorkspacePopover,
    kytrix_popover: KytrixPopover,
    statusbar: StatusBar,
    settings_modal: SettingsModal,
    selector_modal: InstrumentSelectorModal,
    credentials_modal: LongbridgeCredentialsModal,
    kalshi_credentials_modal: KalshiCredentialsModal,
    active_picker_handle: Option<(PickerHandle, Arc<AtomicBool>)>,
    updater_dialog: UpdaterDialog,
    avatar_controller: AvatarController,
    auth_login: BrowserLoginFlow,
    toast_host: ToastHost,
    recovery_modal: Option<ModalHandle>,
    recovery_dismiss_requested: Rc<Cell<bool>>,
    backdrop_node: NodeId,
    workspace_slot_node: NodeId,
    pending_pickers: PendingPickerQueue,
    pending_commands: PendingCommandQueue,
    pending_widget_toasts: PendingToastQueue,
    venue_requests: PendingVenueRequestQueue,
    venue_states_rx: watch::Receiver<Arc<[(VenueId, VenueLoadState)]>>,
    venues_cfg_rx: watch::Receiver<Arc<VenuesSnapshot>>,
    catalog_gen_rx: watch::Receiver<u64>,
    auth_rx: watch::Receiver<AuthSessionState>,
    entitlements_rx: watch::Receiver<Option<SessionEntitlements>>,
    downloads_rx: watch::Receiver<Arc<[DownloadTask]>>,
    updater_rx: watch::Receiver<UpdaterPhase>,
    ai_state_rx: watch::Receiver<AiModelRuntimeState>,
    cached_auth_state: AuthSessionState,
    auth_gen: u64,
    cached_entitlements: Option<SessionEntitlements>,
    entitlements_gen: u64,
    cached_downloads: Arc<[DownloadTask]>,
    downloads_gen: u64,
    cached_updater_phase: UpdaterPhase,
    updater_gen: u64,
    cached_ai_state: AiModelRuntimeState,
    ai_state_gen: u64,
    watch_cancel: CancellationToken,
    manually_disconnected: VenueMask,
    auto_connect_attempted: VenueMask,
    active_workspace_id: WorkspaceId,
    is_maximized: bool,
    macos_traffic_light_inset: Option<u16>,
    workspace_slot_raised: bool,
    last_cursor: ui::style::Cursor,
}

impl ShellApp {
    pub fn mount(
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        services: ShellServices,
        dispatcher: Dispatcher,
        macos_traffic_light_inset: Option<u16>,
        canvas_cap: CanvasCapability,
    ) -> Self {
        let i18n_store = i18n_locales::catalog::embedded();
        let initial_cfg = services.config.current();
        window.set_locale(Some(initial_cfg.locale.as_str()));
        let translate = Translate::new(i18n_store, initial_cfg.locale);
        let theme_cfg = theme_config_from_app_config(&initial_cfg);
        let theme_signal = ThemeSignal::new(reactive, theme_cfg);

        let mut host = WidgetHost::new(
            reactive,
            services.runtime.clone(),
            dispatcher,
            theme_signal,
            translate,
        );
        host.set_time_zone(reactive, initial_cfg.data_time_zone.utc_offset());
        match services.auth.session_state() {
            AuthSessionState::SignedIn(id) => {
                host.account.set(Some(id.user_id));
            }
            _ => {
                if let Some(acc) = &initial_cfg.account {
                    host.account.set(Some(acc.user_id.clone()));
                }
            }
        }

        host.services
            .insert::<dyn market_model::ports::VenueDirectory>(Arc::clone(
                &services.venue_directory,
            ));
        host.services
            .insert::<dyn market_model::ports::CatalogReader>(Arc::clone(&services.catalog));
        host.services
            .insert::<dyn market_model::ports::MarketDataSource>(Arc::clone(&services.market_data));
        host.services
            .insert::<dyn market_model::ports::HyperliquidWalletSource>(Arc::clone(
                &services.hl_wallet,
            ));
        host.services
            .insert::<dyn kytrix_model::ports::KytrixDataSource>(Arc::clone(&services.kytrix_data));
        host.services
            .insert::<dyn kytrix_model::ports::MediaStore>(Arc::clone(&services.media_store));
        host.services
            .insert::<dyn kytrix_model::ports::MarketCalendarSource>(Arc::clone(
                &services.market_calendar,
            ));
        host.services.insert::<dyn LocalTranslationService>(
            Arc::clone(&services.ai_translator) as Arc<dyn LocalTranslationService>
        );
        host.services.insert::<dyn LocalTranslator>(
            Arc::clone(&services.ai_translator) as Arc<dyn LocalTranslator>
        );
        host.venue_states
            .sync_from_directory(services.venue_directory.as_ref());

        let pending_commands: PendingCommandQueue = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let cmd_url = Arc::clone(&pending_commands);
        host.set_open_url(move |url| {
            cmd_url
                .lock()
                .push(ShellHostCommand::OpenUrl(SmolStr::new(url)));
        });
        let cmd_clip = Arc::clone(&pending_commands);
        host.set_clipboard_handler(move |text| {
            cmd_clip
                .lock()
                .push(ShellHostCommand::CopyClipboard(SmolStr::new(text)));
        });

        let pending_widget_toasts: PendingToastQueue =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let toast_q = Arc::clone(&pending_widget_toasts);
        let toast_wake = host.dispatcher.clone();
        host.set_push_toast_handler(move |item| {
            toast_q.lock().push(item);
            toast_wake.wake();
        });

        let pending_pickers: PendingPickerQueue = Rc::new(RefCell::new(Vec::new()));
        let pick_q = Rc::clone(&pending_pickers);
        host.set_instrument_picker(move |request, callback| {
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancel_flag = Arc::clone(&cancelled);
            pick_q.borrow_mut().push(PendingPickerRequest {
                request,
                callback,
                cancelled,
            });
            PickerHandle::new(move || {
                cancel_flag.store(true, Ordering::Release);
            })
        });

        let venue_requests: PendingVenueRequestQueue = Rc::new(RefCell::new(Vec::new()));
        let venue_q = Rc::clone(&venue_requests);
        host.set_venue_action_handler(move |request| {
            venue_q.borrow_mut().push(request);
        });

        let registry =
            widget_registry::catalogue::build_registry(canvas_cap).expect("widget registry");
        let mut sound_cues = Vec::new();
        for reg in registry.iter() {
            for cue in reg.descriptor().sound_cues {
                if let Some(preset_idx) = audio::catalog::preset_index(cue.default_preset) {
                    sound_cues.push((
                        cue.cue_id,
                        audio::types::CueRoute {
                            preset_idx,
                            priority: cue.priority,
                        },
                    ));
                }
            }
        }
        services.audio.register_cues(&sound_cues);
        services
            .audio
            .apply_policy(&audio_policy_from_settings(&initial_cfg.audio));
        host.services
            .insert::<audio::hub::AudioHub>(Arc::clone(&services.audio));
        let (widget_runtime_handles, hl_recovery) =
            widget_registry::host_services::WidgetHostRuntimeHandles::install(
                &host,
                services.hyperliquid_wallets_path.clone(),
            );
        if let Some(recovery) = hl_recovery {
            let backup = recovery.backup_path.display().to_string();
            let title = host.language.translate().format(
                "widget.hyperliquid_wallet.error.address_book_recovered",
                &[("path", &backup)],
            );
            let mut item = ToastItem::new(ToastTone::Warning, title);
            if !recovery.reason.is_empty() {
                item = item.detail(SmolStr::new(recovery.reason));
            }
            pending_widget_toasts.lock().push(item);
        }
        let default_ws_name = match initial_cfg.locale {
            Locale::En => "Workspace 1",
            Locale::ZhCn => "工作区 1",
        };
        let (workspace_store, _ws_recovery) = WorkspaceStore::open_at(
            services.workspaces_path.clone(),
            &services.runtime,
            default_ws_name,
            WORKSPACE_SAVE_DEBOUNCE,
        )
        .unwrap_or_else(|_| {
            let fallback = std::env::temp_dir().join("kytrix-workspaces-fallback.json");
            WorkspaceStore::open_at(
                fallback,
                &services.runtime,
                default_ws_name,
                WORKSPACE_SAVE_DEBOUNCE,
            )
            .expect("fallback workspace store")
        });
        let workspace_store = Arc::new(workspace_store);
        let initial_doc: WorkspacesDocument = workspace_store.current();

        let theme = host.current_theme(reactive);
        let (backdrop_node, titlebar, workspace_slot_node, statusbar, toast_host) = {
            let mut ui = UiContext::new(window, Arc::clone(&theme));
            let root = ui.root();
            ui.set_layout_style(root, LayoutStyle::default().fill());
            let backdrop = ui.mount_box(
                root,
                LayoutStyle::default().column().fill(),
                VisualStyle::default(),
            );
            let title_slot = ui.mount_box(
                backdrop,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(TITLEBAR_HEIGHT))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let workspace_slot = ui.mount_box(
                backdrop,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0))
                    .padding(LogicalEdges::xy(px(WORKSPACE_INSET_X_PX), px(0.0))),
                VisualStyle::default(),
            );
            let status_slot = ui.mount_box(
                backdrop,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(STATUSBAR_HEIGHT))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let toasts = ToastHost::mount(&mut ui);
            drop(ui);

            let tb = TitleBar::mount(window, title_slot, &theme);
            let sb = StatusBar::mount(
                window,
                status_slot,
                &theme,
                StatusBarSources {
                    runtime: services.runtime.clone(),
                    dispatcher: host.dispatcher.clone(),
                    market_ws_rx: services.market_ws_metrics.clone(),
                    kytrix_ws_rx: services.kytrix_ws_metrics.clone(),
                    venue_states_rx: services.venue_directory.subscribe_states(),
                    venue_directory: Arc::clone(&services.venue_directory),
                    network_rx: services.config.subscribe_network(),
                    market_calendar: Arc::clone(&services.market_calendar),
                    pinned_markets_rx: services.config.subscribe_pinned_markets(),
                    clock: Arc::clone(&services.clock),
                },
            );
            (backdrop, tb, workspace_slot, sb, toasts)
        };

        let mut manager = WorkspaceManager::mount(
            window,
            reactive,
            workspace_slot_node,
            initial_doc,
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        );
        let store_save = Arc::clone(&workspace_store);
        manager.set_on_save(move |doc| {
            let _ = store_save.schedule_save(doc);
        });

        let active_workspace_id = manager.active_id().clone();
        let workspace_popover = WorkspacePopover::mount();
        let kytrix_popover = KytrixPopover::new();
        let mut settings_modal = SettingsModal::new();
        settings_modal.set_dispatcher(host.dispatcher.clone());
        let selector_modal = InstrumentSelectorModal::new();
        let mut credentials_modal = LongbridgeCredentialsModal::new();
        credentials_modal.set_dispatcher(host.dispatcher.clone());
        let mut kalshi_credentials_modal = KalshiCredentialsModal::new();
        kalshi_credentials_modal.set_dispatcher(host.dispatcher.clone());
        services.updater.set_dispatcher(host.dispatcher.clone());
        let updater_dialog = UpdaterDialog::new();
        let mut avatar_controller = AvatarController::new();
        avatar_controller.set_executor(services.runtime.clone(), host.dispatcher.clone());
        if let AuthSessionState::SignedIn(id) = services.auth.session_state() {
            avatar_controller.ensure_loaded(
                &id,
                &services.avatar_store,
                &services.runtime,
                &host.dispatcher,
            );
        }
        let auth_login = BrowserLoginFlow::new();

        let venue_states_rx = services.venue_directory.subscribe_states();
        let venues_cfg_rx = services.config.subscribe_venues();
        let catalog_gen_rx = services.catalog.subscribe_generation();
        let mut auth_rx = services.auth.subscribe_session();
        let mut entitlements_rx = services.kytrix_data.subscribe_entitlements();
        let mut downloads_rx = services.downloads.subscribe();
        let mut updater_rx = services.updater.subscribe();
        let mut ai_state_rx = services.ai_translator.subscribe();

        let cached_auth_state = auth_rx.borrow_and_update().clone();
        let cached_entitlements = *entitlements_rx.borrow_and_update();
        let cached_downloads = downloads_rx.borrow_and_update().clone();
        let cached_updater_phase = updater_rx.borrow_and_update().clone();
        let cached_ai_state = ai_state_rx.borrow_and_update().clone();

        let watch_cancel = CancellationToken::new();
        {
            let cancel = watch_cancel.clone();
            let disp = host.dispatcher.clone();
            let mut w_updater = updater_rx.clone();
            let mut w_downloads = downloads_rx.clone();
            let mut w_auth = auth_rx.clone();
            let mut w_entitlements = entitlements_rx.clone();
            let mut w_ai_state = ai_state_rx.clone();
            let mut w_catalog = catalog_gen_rx.clone();
            let _ = w_updater.borrow_and_update();
            let _ = w_downloads.borrow_and_update();
            let _ = w_auth.borrow_and_update();
            let _ = w_entitlements.borrow_and_update();
            let _ = w_ai_state.borrow_and_update();
            let _ = w_catalog.borrow_and_update();
            services.runtime.spawn(async move {
                let mut updater_open = true;
                let mut downloads_open = true;
                let mut auth_open = true;
                let mut entitlements_open = true;
                let mut ai_open = true;
                let mut catalog_open = true;
                while updater_open
                    || downloads_open
                    || auth_open
                    || entitlements_open
                    || ai_open
                    || catalog_open
                {
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        res = w_updater.changed(), if updater_open => {
                            if res.is_ok() {
                                let _ = w_updater.borrow_and_update();
                                disp.wake();
                            } else {
                                updater_open = false;
                            }
                        }
                        res = w_downloads.changed(), if downloads_open => {
                            if res.is_ok() {
                                let _ = w_downloads.borrow_and_update();
                                disp.wake();
                            } else {
                                downloads_open = false;
                            }
                        }
                        res = w_auth.changed(), if auth_open => {
                            if res.is_ok() {
                                let _ = w_auth.borrow_and_update();
                                disp.wake();
                            } else {
                                auth_open = false;
                            }
                        }
                        res = w_entitlements.changed(), if entitlements_open => {
                            if res.is_ok() {
                                let _ = w_entitlements.borrow_and_update();
                                disp.wake();
                            } else {
                                entitlements_open = false;
                            }
                        }
                        res = w_ai_state.changed(), if ai_open => {
                            if res.is_ok() {
                                let _ = w_ai_state.borrow_and_update();
                                disp.wake();
                            } else {
                                ai_open = false;
                            }
                        }
                        res = w_catalog.changed(), if catalog_open => {
                            if res.is_ok() {
                                let _ = w_catalog.borrow_and_update();
                                disp.wake();
                            } else {
                                catalog_open = false;
                            }
                        }
                    }
                }
            });
        }

        let mut app = Self {
            services,
            registry,
            host,
            workspace_store,
            manager,
            widget_runtime_handles,
            titlebar,
            workspace_popover,
            kytrix_popover,
            statusbar,
            settings_modal,
            selector_modal,
            credentials_modal,
            kalshi_credentials_modal,
            active_picker_handle: None,
            updater_dialog,
            avatar_controller,
            auth_login,
            toast_host,
            recovery_modal: None,
            recovery_dismiss_requested: Rc::new(Cell::new(false)),
            backdrop_node,
            workspace_slot_node,
            pending_pickers,
            pending_commands,
            pending_widget_toasts,
            venue_requests,
            venue_states_rx,
            venues_cfg_rx,
            catalog_gen_rx,
            auth_rx,
            entitlements_rx,
            downloads_rx,
            updater_rx,
            ai_state_rx,
            cached_auth_state,
            auth_gen: 1,
            cached_entitlements,
            entitlements_gen: 1,
            cached_downloads,
            downloads_gen: 1,
            cached_updater_phase,
            updater_gen: 1,
            cached_ai_state,
            ai_state_gen: 1,
            watch_cancel,
            manually_disconnected: VenueMask::EMPTY,
            auto_connect_attempted: VenueMask::EMPTY,
            active_workspace_id,
            is_maximized: false,
            macos_traffic_light_inset,
            workspace_slot_raised: false,
            last_cursor: ui::style::Cursor::Default,
        };

        if app.services.config_recovery.is_some() {
            app.mount_recovery_dialog(window, reactive);
        }
        app.reconcile_workspace_venues();
        app.tick_frame(window, reactive, 0.0);
        app
    }

    pub fn services(&self) -> &ShellServices {
        &self.services
    }

    pub fn host(&self) -> &WidgetHost {
        &self.host
    }

    pub fn manager(&self) -> &WorkspaceManager {
        &self.manager
    }

    pub fn manager_mut(&mut self) -> &mut WorkspaceManager {
        &mut self.manager
    }

    pub fn workspace_popover(&self) -> &WorkspacePopover {
        &self.workspace_popover
    }

    pub fn workspace_popover_mut(&mut self) -> &mut WorkspacePopover {
        &mut self.workspace_popover
    }

    pub fn kytrix_popover(&self) -> &KytrixPopover {
        &self.kytrix_popover
    }

    pub fn kytrix_popover_mut(&mut self) -> &mut KytrixPopover {
        &mut self.kytrix_popover
    }

    pub fn avatar_controller(&self) -> &AvatarController {
        &self.avatar_controller
    }

    pub fn avatar_controller_mut(&mut self) -> &mut AvatarController {
        &mut self.avatar_controller
    }

    pub fn auth_login(&self) -> &BrowserLoginFlow {
        &self.auth_login
    }

    pub fn auth_login_mut(&mut self) -> &mut BrowserLoginFlow {
        &mut self.auth_login
    }

    pub fn settings_modal(&self) -> &SettingsModal {
        &self.settings_modal
    }

    pub fn settings_modal_mut(&mut self) -> &mut SettingsModal {
        &mut self.settings_modal
    }

    pub fn selector_modal(&self) -> &InstrumentSelectorModal {
        &self.selector_modal
    }

    pub fn selector_modal_mut(&mut self) -> &mut InstrumentSelectorModal {
        &mut self.selector_modal
    }

    pub fn updater_dialog(&self) -> &UpdaterDialog {
        &self.updater_dialog
    }

    pub fn updater_dialog_mut(&mut self) -> &mut UpdaterDialog {
        &mut self.updater_dialog
    }

    pub fn statusbar(&self) -> &StatusBar {
        &self.statusbar
    }

    pub fn statusbar_mut(&mut self) -> &mut StatusBar {
        &mut self.statusbar
    }

    pub fn credentials_modal(&self) -> &LongbridgeCredentialsModal {
        &self.credentials_modal
    }

    pub fn credentials_modal_mut(&mut self) -> &mut LongbridgeCredentialsModal {
        &mut self.credentials_modal
    }

    pub fn kalshi_credentials_modal(&self) -> &KalshiCredentialsModal {
        &self.kalshi_credentials_modal
    }

    pub fn kalshi_credentials_modal_mut(&mut self) -> &mut KalshiCredentialsModal {
        &mut self.kalshi_credentials_modal
    }

    pub const fn manually_disconnected(&self) -> VenueMask {
        self.manually_disconnected
    }

    pub const fn auto_connect_attempted(&self) -> VenueMask {
        self.auto_connect_attempted
    }

    pub fn titlebar(&self) -> &TitleBar {
        &self.titlebar
    }

    pub const fn workspace_slot_node(&self) -> NodeId {
        self.workspace_slot_node
    }

    pub fn has_recovery_alert(&self) -> bool {
        self.recovery_modal.is_some()
    }

    pub fn dismiss_recovery_alert(&mut self, window: &mut Window) {
        if let Some(handle) = self.recovery_modal.take() {
            let _ = handle.dismiss(window);
        }
    }

    pub fn current_cursor(&self) -> ui::style::Cursor {
        self.last_cursor
    }

    pub fn has_blocking_overlay(&self) -> bool {
        self.workspace_popover.is_open()
            || self.kytrix_popover.is_open()
            || self.statusbar.sessions_popover_open()
            || self.statusbar.connection_popover_open()
            || self.settings_modal.is_open()
            || self.selector_modal.is_open()
            || self.credentials_modal.is_open()
            || self.kalshi_credentials_modal.is_open()
            || self.updater_dialog.is_open()
            || self.auth_login.is_active()
            || self.recovery_modal.is_some()
    }

    pub fn set_maximized(&mut self, maximized: bool) {
        self.is_maximized = maximized;
    }

    pub fn drain_host_commands(&self) -> Vec<ShellHostCommand> {
        self.pending_commands.lock().drain(..).collect()
    }

    pub fn open_instrument_picker(
        &mut self,
        request: InstrumentPickerRequest,
        callback: InstrumentPickedCallback,
    ) -> PickerHandle {
        let tr = self.host.language.translate();
        self.selector_modal
            .open(request, callback, &self.services, tr)
    }

    pub fn handle_input(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        input: &InputKind,
    ) -> bool {
        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            ..
        } = input
            && self.handle_global_shortcut(window, reactive, *code, *modifiers)
        {
            return true;
        }
        let outcome = window.handle_input(input);
        match input {
            InputKind::PointerMove { .. }
            | InputKind::PointerEnter { .. }
            | InputKind::PointerDown { .. }
            | InputKind::PointerUp { .. }
            | InputKind::PointerCancel => {
                self.last_cursor = outcome.cursor;
            }
            InputKind::PointerLeave if window.pointer_capture().is_none() => {
                self.last_cursor = ui::style::Cursor::Default;
            }
            InputKind::WindowFocusChanged { focused: false } => {
                self.manager
                    .stage_mut()
                    .cancel_active_drag(window, reactive, &self.host);
                self.last_cursor = ui::style::Cursor::Default;
            }
            InputKind::WindowBackdropModeChanged(_) => {
                let theme = self.host.current_theme(reactive);
                window.apply_window_backdrop_theme(&theme);
            }
            _ => {}
        }
        outcome.handled
    }

    fn handle_global_shortcut(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        code: KeyCode,
        modifiers: Modifiers,
    ) -> bool {
        if code == KeyCode::Escape {
            if self.credentials_modal.handle_escape() {
                return true;
            }
            if self.kalshi_credentials_modal.handle_escape() {
                return true;
            }
            if self.auth_login.handle_escape(&self.services.auth) {
                return true;
            }
            if window.open_overlay_count() > 1 {
                return false;
            }
            if self.credentials_modal.is_open()
                || self.kalshi_credentials_modal.is_open()
                || self.auth_login.is_active()
            {
                return false;
            }
            if self.recovery_modal.is_some() {
                self.dismiss_recovery_alert(window);
                return true;
            }
            if self.updater_dialog.handle_escape() {
                return true;
            }
            if self.selector_modal.is_open() {
                self.selector_modal.handle_key(KeyCode::Escape);
                return true;
            }
            if self.settings_modal.handle_escape() {
                return true;
            }
            if self.workspace_popover.handle_escape() {
                return true;
            }
            if self.kytrix_popover.handle_escape() {
                return true;
            }
            if self.statusbar.sessions_popover_open() || self.statusbar.connection_popover_open() {
                self.statusbar.close_popovers();
                return true;
            }
            if self.manager.is_dragging() {
                self.manager
                    .stage_mut()
                    .cancel_active_drag(window, reactive, &self.host);
                self.last_cursor = ui::style::Cursor::Default;
                return true;
            }
            return false;
        }

        if !self.credentials_modal.is_open()
            && !self.kalshi_credentials_modal.is_open()
            && !self.auth_login.is_active()
            && !self.settings_modal.is_open()
            && !self.updater_dialog.is_open()
            && self.selector_modal.is_open()
            && self.selector_modal.handle_key(code)
        {
            return true;
        }

        if !self.credentials_modal.is_open()
            && !self.kalshi_credentials_modal.is_open()
            && !self.auth_login.is_active()
            && modifiers.primary_command()
            && code == KeyCode::Comma
        {
            if self.settings_modal.is_open() {
                self.settings_modal.close();
            } else {
                self.workspace_popover.close();
                self.kytrix_popover.close();
                self.statusbar.close_popovers();
                self.settings_modal.open(SettingsPageId::Appearance);
            }
            return true;
        }

        if modifiers.primary_command()
            && !self.credentials_modal.is_open()
            && !self.kalshi_credentials_modal.is_open()
            && !self.auth_login.is_active()
            && !self.settings_modal.is_open()
            && !self.selector_modal.is_open()
            && !self.updater_dialog.is_open()
            && !self.workspace_popover.has_active_form()
            && let Some(idx) = digit_shortcut_index(code)
            && let Some(entry) = self.manager.entries().get(idx).cloned()
        {
            self.workspace_popover.close();
            self.kytrix_popover.close();
            if self.manager.switch_workspace(
                &entry.id,
                window,
                reactive,
                &self.registry,
                &self.host,
            ) {
                self.active_workspace_id = self.manager.active_id().clone();
                self.on_workspace_switched();
            }
            return true;
        }

        false
    }

    pub fn tick_frame(
        &mut self,
        window: &mut Window,
        reactive: &mut ReactiveRuntime,
        _dt_s: f64,
    ) -> bool {
        self.host.dispatcher.run_pending();
        if self.recovery_dismiss_requested.replace(false) {
            self.dismiss_recovery_alert(window);
        }

        let venue_states_changed = self.venue_states_rx.has_changed().unwrap_or(false);
        let venues_cfg_changed = self.venues_cfg_rx.has_changed().unwrap_or(false);
        if venue_states_changed || venues_cfg_changed {
            let _ = self.venue_states_rx.borrow_and_update();
            let _ = self.venues_cfg_rx.borrow_and_update();
            self.sync_venue_tracker();
        }
        if self.catalog_gen_rx.has_changed().unwrap_or(false) {
            let _ = self.catalog_gen_rx.borrow_and_update();
            self.host.catalog.bump();
        }
        if self.auth_rx.has_changed().unwrap_or(false) {
            let auth = self.auth_rx.borrow_and_update().clone();
            self.on_auth_state_updated(&auth);
            self.cached_auth_state = auth;
            self.auth_gen = self.auth_gen.wrapping_add(1).max(1);
        }
        let _ = self.avatar_controller.poll_ready();

        self.manager
            .tick_pending(window, reactive, &self.registry, &self.host);

        let current_ws_id = self.manager.active_id().clone();
        if current_ws_id != self.active_workspace_id {
            self.active_workspace_id = current_ws_id;
            self.on_workspace_switched();
        }

        let want_raised = self.manager.is_drag_visual_active();
        if want_raised != self.workspace_slot_raised {
            self.workspace_slot_raised = want_raised;
            window.set_local_layer(
                self.workspace_slot_node,
                if want_raised {
                    LocalLayer::Overlay
                } else {
                    LocalLayer::Base
                },
            );
        }
        if self.manager.drag_state(window).phase.is_dragging() {
            self.last_cursor = ui::style::Cursor::Grabbing;
        }

        if self
            .active_picker_handle
            .as_ref()
            .is_some_and(|(_, cancelled)| cancelled.load(Ordering::Acquire))
        {
            self.active_picker_handle = None;
        }

        let queued_pickers: Vec<_> = self.pending_pickers.borrow_mut().drain(..).collect();
        for pending in queued_pickers {
            if pending.cancelled.load(Ordering::Acquire) {
                continue;
            }
            let tr = self.host.language.translate();
            let handle =
                self.selector_modal
                    .open(pending.request, pending.callback, &self.services, tr);
            self.active_picker_handle = Some((handle, pending.cancelled));
        }

        let mut theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate().clone();

        let _ = self
            .workspace_popover
            .process_events(window, self.manager.entries(), &tr);

        for action in self.titlebar.drain_actions() {
            match action {
                TitleBarAction::ToggleWorkspaces => {
                    let next = !self.workspace_popover.is_open();
                    self.statusbar.close_popovers();
                    self.kytrix_popover.close();
                    self.workspace_popover.set_open(next);
                }
                TitleBarAction::ToggleKytrixMenu => {
                    let next = !self.kytrix_popover.is_open();
                    self.statusbar.close_popovers();
                    self.workspace_popover.close();
                    self.kytrix_popover.set_open(next);
                }
                TitleBarAction::Minimize => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::Minimize);
                }
                TitleBarAction::ToggleMaximize => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::ToggleMaximize);
                }
                TitleBarAction::CloseWindow => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::CloseWindow);
                }
            }
        }

        if self.statusbar.popover_dirty()
            && (self.statusbar.sessions_popover_open() || self.statusbar.connection_popover_open())
        {
            self.workspace_popover.close();
            self.kytrix_popover.close();
        }

        for action in self.statusbar.drain_actions() {
            match action {
                ConnectionCenterAction::Connect(venue) => {
                    self.connect_venue(venue, true);
                }
                ConnectionCenterAction::CancelLoad(venue) => {
                    self.services.venue_directory.cancel_load(venue);
                }
                ConnectionCenterAction::Refresh(venue) => {
                    self.spawn_load_venue(venue);
                }
                ConnectionCenterAction::Disconnect(venue) => {
                    self.disconnect_venue(venue);
                }
                ConnectionCenterAction::ConfigureCredentials(venue) => {
                    self.statusbar.close_popovers();
                    self.open_credentials_modal(venue, true);
                }
                ConnectionCenterAction::OpenNetworkSettings => {
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::ProxyRoutes);
                }
                ConnectionCenterAction::OpenVenueSettings => {
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::MarketSources);
                }
            }
        }

        for action in self.statusbar.drain_session_actions() {
            match action {
                SessionsPopoverAction::TogglePin(mic) => {
                    if let Err(err) = self.services.config.update(|cfg: &mut AppConfig| {
                        toggle_pinned_market(&mut cfg.pinned_markets, mic.as_str())
                    }) {
                        let item = ToastItem::new(
                            ToastTone::Danger,
                            tr.text("shell.market_hours.pin_save_failed"),
                        )
                        .detail(SmolStr::new(err.to_string()));
                        self.toast_host.push(window, item, &theme);
                    }
                }
                SessionsPopoverAction::RefreshCalendar => {
                    self.services.market_calendar.refresh_now();
                }
            }
        }

        let venue_reqs: Vec<VenueHostRequest> =
            self.venue_requests.borrow_mut().drain(..).collect();
        for req in venue_reqs {
            match req {
                VenueHostRequest::Connect(venue) => {
                    self.connect_venue(venue, false);
                }
                VenueHostRequest::ConfigureCredentials(venue) => {
                    self.open_credentials_modal(venue, true);
                }
                VenueHostRequest::OpenConnectionCenter => {
                    self.workspace_popover.close();
                    self.kytrix_popover.close();
                    if !self.statusbar.connection_popover_open() {
                        self.statusbar.toggle_connection_popover();
                    }
                }
            }
        }

        for action in self.workspace_popover.drain_actions() {
            match action {
                WorkspacePopoverAction::SwitchWorkspace(id) => {
                    if self.manager.switch_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    ) {
                        self.active_workspace_id = self.manager.active_id().clone();
                        self.on_workspace_switched();
                    }
                }
                WorkspacePopoverAction::AddWorkspace(name) => {
                    if self
                        .manager
                        .add_workspace(name, window, reactive, &self.registry, &self.host)
                        .is_ok()
                    {
                        self.active_workspace_id = self.manager.active_id().clone();
                        self.on_workspace_switched();
                    }
                }
                WorkspacePopoverAction::RenameWorkspace(id, name) => {
                    let _ = self.manager.rename_workspace(&id, name.as_str());
                }
                WorkspacePopoverAction::DeleteWorkspace(id) => {
                    if self.manager.delete_workspace(
                        &id,
                        window,
                        reactive,
                        &self.registry,
                        &self.host,
                    ) {
                        let next_ws = self.manager.active_id().clone();
                        if next_ws != self.active_workspace_id {
                            self.active_workspace_id = next_ws;
                            self.on_workspace_switched();
                        }
                    }
                }
            }
        }

        for action in self.kytrix_popover.drain_actions() {
            match action {
                KytrixPopoverAction::OpenAccountSettings => {
                    self.kytrix_popover.close();
                    self.workspace_popover.close();
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::Account);
                }
                KytrixPopoverAction::StartSignIn => {
                    self.kytrix_popover.close();
                    self.workspace_popover.close();
                    self.statusbar.close_popovers();
                    self.auth_login.start(
                        &self.services.auth,
                        &self.services.config,
                        &self.services.runtime,
                        &self.host.dispatcher,
                    );
                }
                KytrixPopoverAction::OpenSettings => {
                    self.kytrix_popover.close();
                    self.workspace_popover.close();
                    self.statusbar.close_popovers();
                    self.settings_modal.open(SettingsPageId::Appearance);
                }
                KytrixPopoverAction::OpenUpdater => {
                    self.kytrix_popover.close();
                    self.workspace_popover.close();
                    self.statusbar.close_popovers();
                    self.updater_dialog.open();
                }
            }
        }

        if self.updater_rx.has_changed().unwrap_or(false) {
            self.cached_updater_phase = self.updater_rx.borrow_and_update().clone();
            self.updater_gen = self.updater_gen.wrapping_add(1).max(1);
        }
        if self.entitlements_rx.has_changed().unwrap_or(false) {
            self.cached_entitlements = *self.entitlements_rx.borrow_and_update();
            self.entitlements_gen = self.entitlements_gen.wrapping_add(1).max(1);
        }
        if self.downloads_rx.has_changed().unwrap_or(false) {
            self.cached_downloads = self.downloads_rx.borrow_and_update().clone();
            self.downloads_gen = self.downloads_gen.wrapping_add(1).max(1);
        }
        if self.ai_state_rx.has_changed().unwrap_or(false) {
            self.cached_ai_state = self.ai_state_rx.borrow_and_update().clone();
            self.ai_state_gen = self.ai_state_gen.wrapping_add(1).max(1);
        }

        let settings_ctx = SettingsContext {
            services: &self.services,
            registry: &self.registry,
            updater: &self.services.updater,
            updater_phase: &self.cached_updater_phase,
            updater_gen: self.updater_gen,
            auth_state: &self.cached_auth_state,
            auth_gen: self.auth_gen,
            entitlements: self.cached_entitlements.as_ref(),
            entitlements_gen: self.entitlements_gen,
            login_error: self.auth_login.last_error(),
            downloads: self.cached_downloads.as_ref(),
            downloads_gen: self.downloads_gen,
            ai_state: &self.cached_ai_state,
            ai_state_gen: self.ai_state_gen,
            tr: &tr,
            viewport: window.viewport(),
        };
        let settings_events = self.settings_modal.drain_events(&settings_ctx);
        for ev in settings_events {
            match ev {
                SettingsEvent::ConfigChanged => {
                    self.sync_theme_and_locale(window, reactive);
                    theme = self.host.current_theme(reactive);
                }
                SettingsEvent::StartBrowserSignIn => {
                    self.auth_login.start(
                        &self.services.auth,
                        &self.services.config,
                        &self.services.runtime,
                        &self.host.dispatcher,
                    );
                }
                SettingsEvent::OpenUrl(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                SettingsEvent::CopyClipboard(text) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::CopyClipboard(text));
                }
                SettingsEvent::OpenUpdaterDialog => {
                    self.settings_modal.close();
                    self.updater_dialog.open();
                }
                SettingsEvent::OpenLongbridgeCredentials => {
                    self.credentials_modal.open(&self.services, false);
                }
                SettingsEvent::OpenKalshiCredentials => {
                    self.kalshi_credentials_modal.open(&self.services, false);
                }
                SettingsEvent::NotifyError { title, detail } => {
                    let mut item = ToastItem::new(ToastTone::Danger, title);
                    if let Some(d) = detail {
                        item = item.detail(d);
                    }
                    self.toast_host.push(window, item, &theme);
                }
                SettingsEvent::Closed => {}
            }
        }

        for ev in self.auth_login.poll(&self.services.auth) {
            match ev {
                BrowserLoginEvent::OpenUrl(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                BrowserLoginEvent::Succeeded(identity) => {
                    let next_auth = AuthSessionState::SignedIn(identity);
                    self.on_auth_state_updated(&next_auth);
                    self.cached_auth_state = next_auth;
                    self.auth_gen = self.auth_gen.wrapping_add(1).max(1);
                }
                BrowserLoginEvent::Failed(detail) => {
                    let item = BrowserLoginFlow::failure_toast(&tr, &detail);
                    self.toast_host.push(window, item, &theme);
                }
                BrowserLoginEvent::Cancelled => {}
            }
        }
        if self.auth_rx.has_changed().unwrap_or(false) {
            let auth = self.auth_rx.borrow_and_update().clone();
            self.on_auth_state_updated(&auth);
            self.cached_auth_state = auth;
            self.auth_gen = self.auth_gen.wrapping_add(1).max(1);
        }
        if self.updater_rx.has_changed().unwrap_or(false) {
            self.cached_updater_phase = self.updater_rx.borrow_and_update().clone();
            self.updater_gen = self.updater_gen.wrapping_add(1).max(1);
        }

        for ev in self.credentials_modal.drain_events() {
            match ev {
                CredentialsModalEvent::Saved { auto_connect } => {
                    self.sync_venue_tracker();
                    self.host.venue_states.bump();
                    if auto_connect {
                        self.manually_disconnected.remove(VenueId::Longbridge);
                        self.auto_connect_attempted.insert(VenueId::Longbridge);
                        self.spawn_load_venue(VenueId::Longbridge);
                    }
                }
                CredentialsModalEvent::Error { title, detail } => {
                    let mut item = ToastItem::new(ToastTone::Danger, title);
                    if let Some(d) = detail {
                        item = item.detail(d);
                    }
                    self.toast_host.push(window, item, &theme);
                }
                CredentialsModalEvent::Closed => {}
            }
        }

        for ev in self.kalshi_credentials_modal.drain_events() {
            match ev {
                KalshiCredentialsModalEvent::Saved { auto_connect } => {
                    self.sync_venue_tracker();
                    self.host.venue_states.bump();
                    if auto_connect {
                        self.manually_disconnected.remove(VenueId::Kalshi);
                        self.auto_connect_attempted.insert(VenueId::Kalshi);
                        self.spawn_load_venue(VenueId::Kalshi);
                    }
                }
                KalshiCredentialsModalEvent::Error { title, detail } => {
                    let mut item = ToastItem::new(ToastTone::Danger, title);
                    if let Some(d) = detail {
                        item = item.detail(d);
                    }
                    self.toast_host.push(window, item, &theme);
                }
                KalshiCredentialsModalEvent::Closed => {}
            }
        }

        for ev in self.updater_dialog.drain_events() {
            match ev {
                UpdaterDialogEvent::OpenReleasePage(url) => {
                    self.pending_commands
                        .lock()
                        .push(ShellHostCommand::OpenUrl(url));
                }
                UpdaterDialogEvent::Closed => {}
            }
        }

        if self.services.updater.quit_requested() {
            self.pending_commands
                .lock()
                .push(ShellHostCommand::CloseWindow);
        }

        if self.settings_modal.is_open()
            || self.selector_modal.is_open()
            || self.credentials_modal.is_open()
            || self.kalshi_credentials_modal.is_open()
            || self.updater_dialog.is_open()
            || self.auth_login.is_active()
            || self.recovery_modal.is_some()
        {
            self.kytrix_popover.close();
        }

        let tr_now = self.host.language.translate().clone();
        let entries = self.manager.entries();
        let active_id = self.manager.active_id();
        let active_ws_index = entries.iter().position(|e| &e.id == active_id).unwrap_or(0);
        let active_ws_name = entries
            .get(active_ws_index)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| SmolStr::new_static("Workspace 1"));

        let titlebar_state = TitleBarState {
            active_workspace_name: active_ws_name,
            active_workspace_index: active_ws_index,
            has_update_indicator: self.cached_updater_phase.has_actionable_update(),
            is_maximized: self.is_maximized,
            macos_traffic_light_inset: self.macos_traffic_light_inset,
            workspaces_open: self.workspace_popover.is_open(),
            kytrix_open: self.kytrix_popover.is_open(),
        };

        self.titlebar.sync(window, &theme, &titlebar_state, &tr_now);
        self.statusbar.sync(window, &theme, &tr_now);

        self.workspace_popover.sync(
            window,
            &theme,
            WorkspacePopoverInput {
                viewport: window.viewport(),
                anchor: self.titlebar.workspace_trigger_node(),
                entries,
                active_id: Some(active_id),
                tr: &tr_now,
            },
        );

        let update_ver_label = self.cached_updater_phase.version_label();
        self.kytrix_popover.sync(
            window,
            &theme,
            KytrixPopoverInput {
                anchor: Some(self.titlebar.kytrix_trigger_node()),
                auth_state: &self.cached_auth_state,
                entitlements: self.cached_entitlements.as_ref(),
                avatar: &mut self.avatar_controller,
                pkg_version: env!("CARGO_PKG_VERSION"),
                has_actionable_update: self.cached_updater_phase.has_actionable_update(),
                update_version_label: update_ver_label.as_deref(),
                tr: &tr_now,
                animate_enter: true,
            },
        );

        let settings_ctx_render = SettingsContext {
            services: &self.services,
            registry: &self.registry,
            updater: &self.services.updater,
            updater_phase: &self.cached_updater_phase,
            updater_gen: self.updater_gen,
            auth_state: &self.cached_auth_state,
            auth_gen: self.auth_gen,
            entitlements: self.cached_entitlements.as_ref(),
            entitlements_gen: self.entitlements_gen,
            login_error: self.auth_login.last_error(),
            downloads: self.cached_downloads.as_ref(),
            downloads_gen: self.downloads_gen,
            ai_state: &self.cached_ai_state,
            ai_state_gen: self.ai_state_gen,
            tr: &tr_now,
            viewport: window.viewport(),
        };
        self.settings_modal.sync(
            window,
            reactive,
            &theme,
            &settings_ctx_render,
            &mut self.avatar_controller,
        );
        self.auth_login.sync(window, &theme, &tr_now);

        self.selector_modal
            .tick(window, &theme, &self.services, &tr_now);
        for req in self.selector_modal.drain_shell_requests() {
            match req {
                SelectorShellRequest::ConnectVenue(venue) => {
                    self.connect_venue(venue, false);
                }
                SelectorShellRequest::CancelVenue(venue) => {
                    self.services.venue_directory.cancel_load(venue);
                }
                SelectorShellRequest::ConfigureCredentials(venue) => {
                    self.open_credentials_modal(venue, true);
                }
                SelectorShellRequest::OpenProxySettings => {
                    self.settings_modal.open(SettingsPageId::ProxyRoutes);
                }
            }
        }
        if !self.selector_modal.is_open() {
            self.active_picker_handle = None;
        }

        self.credentials_modal
            .sync(window, &theme, &self.services, &tr_now);
        self.kalshi_credentials_modal
            .sync(window, &theme, &self.services, &tr_now);

        self.updater_dialog.rebuild(
            window,
            &theme,
            &self.services.updater,
            &self.cached_updater_phase,
            window.viewport(),
            &tr_now,
        );

        let queued_toasts: Vec<ToastItem> = self.pending_widget_toasts.lock().drain(..).collect();
        for item in queued_toasts {
            self.toast_host.push(window, item, &theme);
        }
        self.toast_host.tick(window, window.clock_s(), &theme);

        self.manager.is_animating(window)
    }

    pub fn reconcile_workspace_venues(&mut self) {
        let needed = self
            .manager
            .active_referenced_venues()
            .difference(self.manually_disconnected)
            .difference(self.auto_connect_attempted);
        for venue in needed.iter() {
            let state = self.services.venue_directory.venue_state(venue);
            if matches!(state, VenueLoadState::Unloaded)
                && !self.services.venue_directory.needs_credentials(venue)
            {
                self.auto_connect_attempted.insert(venue);
                self.spawn_load_venue(venue);
            }
        }
    }

    fn on_workspace_switched(&mut self) {
        for venue in VenueId::ALL {
            if matches!(
                self.services.venue_directory.venue_state(venue),
                VenueLoadState::Unloaded
            ) {
                self.auto_connect_attempted.remove(venue);
            }
        }
        self.reconcile_workspace_venues();
    }

    fn sync_venue_tracker(&self) {
        let snap = self.venue_states_rx.borrow();
        let dir = &self.services.venue_directory;
        self.host
            .venue_states
            .sync_from_snapshot(snap.as_ref(), |v| dir.needs_credentials(v));
    }

    fn open_credentials_modal(&mut self, venue: VenueId, auto_connect: bool) {
        match venue {
            VenueId::Longbridge => self.credentials_modal.open(&self.services, auto_connect),
            VenueId::Kalshi => self
                .kalshi_credentials_modal
                .open(&self.services, auto_connect),
            _ => {}
        }
    }

    fn connect_venue(&mut self, venue: VenueId, close_popovers: bool) {
        self.manually_disconnected.remove(venue);
        if self.services.venue_directory.needs_credentials(venue) {
            if close_popovers {
                self.statusbar.close_popovers();
            }
            self.open_credentials_modal(venue, true);
        } else {
            self.auto_connect_attempted.insert(venue);
            self.spawn_load_venue(venue);
        }
    }

    fn disconnect_venue(&mut self, venue: VenueId) {
        self.manually_disconnected.insert(venue);
        self.spawn_disconnect_venue(venue);
    }

    fn spawn_load_venue(&self, venue: VenueId) {
        let dir = Arc::clone(&self.services.venue_directory);
        let disp = self.host.dispatcher.clone();
        self.services.runtime.spawn(async move {
            let _ = dir.load(venue).await;
            disp.wake();
        });
    }

    fn spawn_disconnect_venue(&self, venue: VenueId) {
        let dir = Arc::clone(&self.services.venue_directory);
        let disp = self.host.dispatcher.clone();
        self.services.runtime.spawn(async move {
            dir.disconnect(venue).await;
            disp.wake();
        });
    }

    pub fn sync_theme_and_locale(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let cfg = self.services.config.current();
        let next_theme_cfg = theme_config_from_app_config(&cfg);
        self.host.theme.set_config(reactive, next_theme_cfg);
        self.host.language.set_language(reactive, cfg.locale);
        window.set_locale(Some(cfg.locale.as_str()));
        self.host
            .set_time_zone(reactive, cfg.data_time_zone.utc_offset());

        let theme = self.host.current_theme(reactive);
        let _ = window.set_visual_style(self.backdrop_node, VisualStyle::default());
        window.apply_window_backdrop_theme(&theme);
        self.manager
            .refresh_theme_or_locale(window, reactive, &self.host);
    }

    pub fn post_layout(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        self.manager
            .post_layout_pending(window, reactive, &self.host);
    }

    fn on_auth_state_updated(&mut self, auth: &AuthSessionState) {
        match auth {
            AuthSessionState::SignedIn(identity) => {
                self.host.account.set(Some(identity.user_id.clone()));
                self.auth_login.clear_error();
                let meta = account_meta_from_identity(identity);
                let cur = self.services.config.current();
                if cur.account.as_ref() != Some(&meta) {
                    let _ = self.services.config.update(|cfg: &mut AppConfig| {
                        cfg.account = Some(meta);
                        Ok(())
                    });
                }
                self.avatar_controller.ensure_loaded(
                    identity,
                    &self.services.avatar_store,
                    &self.services.runtime,
                    &self.host.dispatcher,
                );
            }
            AuthSessionState::SignedOut
            | AuthSessionState::Invalidated
            | AuthSessionState::RefreshOutcomeUnknown => {
                self.host.account.set(None);
                self.avatar_controller.clear_session();
                if self.services.config.current().account.is_some() {
                    let _ = self.services.config.update(|cfg: &mut AppConfig| {
                        cfg.account = None;
                        Ok(())
                    });
                }
            }
        }
    }

    fn mount_recovery_dialog(&mut self, window: &mut Window, reactive: &mut ReactiveRuntime) {
        let Some(info) = self.services.config_recovery.clone() else {
            return;
        };
        let theme = self.host.current_theme(reactive);
        let tr = self.host.language.translate();
        let title = tr.text("startup.config_reset_title");
        let detail = format_smolstr!(
            "{} ({})",
            tr.text("startup.config_reset_title"),
            info.backup_path.display()
        );

        let mut ui = UiContext::new(window, theme);
        let dismiss_on_overlay = Rc::clone(&self.recovery_dismiss_requested);
        let handle = ModalShell::new(title)
            .preset(ModalPreset::Confirm)
            .show_footer(true)
            .mount(
                &mut ui,
                Some(Box::new(move |_, _| {
                    dismiss_on_overlay.set(true);
                })),
            );
        ui.mount_text(
            handle.body(),
            detail,
            TextRole::Body,
            ui.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let footer = handle.footer().expect("recovery dialog footer");
        let dismiss = Rc::clone(&self.recovery_dismiss_requested);
        Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .mount_with(&mut ui, footer, move || {
                dismiss.set(true);
            });
        self.recovery_modal = Some(handle);
    }

    pub fn shutdown(&mut self) {
        self.watch_cancel.cancel();
        let doc = self.manager.snapshot_document();
        let _ = self.workspace_store.schedule_save(doc);
        let store = Arc::clone(&self.workspace_store);
        let _ = self.services.runtime.block_on(store.flush());
        let _ = self.services.config.flush();
        self.widget_runtime_handles.shutdown();
        self.services.updater.shutdown();
        if let Some(transport) = &self.services.transport {
            let t = Arc::clone(transport);
            self.services
                .runtime
                .block_on(t.shutdown(Duration::from_secs(2)));
        }
    }
}

impl Drop for ShellApp {
    fn drop(&mut self) {
        self.watch_cancel.cancel();
    }
}

fn toggle_pinned_market(
    pinned: &mut Vec<SmolStr>,
    mic: &str,
) -> Result<(), config::error::ConfigError> {
    if let Some(pos) = pinned.iter().position(|m| m.as_str() == mic) {
        pinned.remove(pos);
    } else if pinned.len() < MAX_PINNED_MARKETS {
        pinned.push(SmolStr::new(mic));
    }
    Ok(())
}

fn digit_shortcut_index(code: KeyCode) -> Option<usize> {
    match code {
        KeyCode::Digit1 => Some(0),
        KeyCode::Digit2 => Some(1),
        KeyCode::Digit3 => Some(2),
        KeyCode::Digit4 => Some(3),
        KeyCode::Digit5 => Some(4),
        KeyCode::Digit6 => Some(5),
        KeyCode::Digit7 => Some(6),
        KeyCode::Digit8 => Some(7),
        KeyCode::Digit9 => Some(8),
        _ => None,
    }
}
