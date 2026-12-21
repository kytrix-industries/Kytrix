use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use i18n::{locale::Locale, translate::Translate};
use platform_desktop_window::file_dialog::OpenFileDialogSpec;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{AlertBanner, AlertBannerHandle, AlertTone},
        forms::FormField,
        input::{SecretInput, SecretInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::context::UiContext,
    math::px,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};
use zeroize::Zeroizing;

use crate::app::services::ShellServices;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KalshiCredentialsModalEvent {
    Saved {
        auto_connect: bool,
    },
    Error {
        title: SmolStr,
        detail: Option<SmolStr>,
    },
    Closed,
}

enum KalshiCredAction {
    DraftKeyId(SmolStr),
    DraftRsaKey(SmolStr),
    ImportPem,
    Save,
    Cancel,
    DismissedExternally(u64),
}

enum KalshiCredAsyncResult {
    Loaded {
        op_gen: u64,
        key_id: Option<Zeroizing<String>>,
        rsa_private_key: Option<Zeroizing<String>>,
    },
    PemImported {
        op_gen: u64,
        result: Result<Zeroizing<String>, SmolStr>,
    },
    PemImportCancelled {
        op_gen: u64,
    },
    Saved {
        op_gen: u64,
        error: Option<SmolStr>,
    },
}

pub struct KalshiCredentialsModal {
    open: bool,
    auto_connect_on_save: bool,
    loading: bool,
    importing: bool,
    saving: bool,
    key_id: Zeroizing<String>,
    rsa_private_key: Zeroizing<String>,
    imported_seq: u64,
    error: Option<SmolStr>,
    generation: u64,
    async_tx: Sender<KalshiCredAsyncResult>,
    async_rx: Receiver<KalshiCredAsyncResult>,
    actions: Rc<RefCell<Vec<KalshiCredAction>>>,
    pending_events: Vec<KalshiCredentialsModalEvent>,
    dispatcher: Option<Dispatcher>,
    modal_handle: Option<ModalHandle>,
    loading_node: Option<NodeId>,
    alert_slot: Option<NodeId>,
    alert_banner: Option<AlertBannerHandle>,
    key_id_input: Option<SecretInputHandle>,
    rsa_key_input: Option<SecretInputHandle>,
    import_pem_btn: Option<ButtonHandle>,
    cancel_btn: Option<ButtonHandle>,
    save_btn: Option<ButtonHandle>,
    needs_focus_first: bool,
    last_shell_key: Option<(ThemeConfig, Locale, bool, bool)>,
    last_loading: bool,
    last_importing: bool,
    last_imported_seq: u64,
    last_error: Option<SmolStr>,
}

impl Default for KalshiCredentialsModal {
    fn default() -> Self {
        Self::new()
    }
}

impl KalshiCredentialsModal {
    pub fn new() -> Self {
        let (async_tx, async_rx) = mpsc::channel();
        Self {
            open: false,
            auto_connect_on_save: false,
            loading: false,
            importing: false,
            saving: false,
            key_id: Zeroizing::new(String::new()),
            rsa_private_key: Zeroizing::new(String::new()),
            imported_seq: 0,
            error: None,
            generation: 0,
            async_tx,
            async_rx,
            actions: Rc::new(RefCell::new(Vec::new())),
            pending_events: Vec::new(),
            dispatcher: None,
            modal_handle: None,
            loading_node: None,
            alert_slot: None,
            alert_banner: None,
            key_id_input: None,
            rsa_key_input: None,
            import_pem_btn: None,
            cancel_btn: None,
            save_btn: None,
            needs_focus_first: false,
            last_shell_key: None,
            last_loading: false,
            last_importing: false,
            last_imported_seq: 0,
            last_error: None,
        }
    }

    pub fn set_dispatcher(&mut self, dispatcher: Dispatcher) {
        self.dispatcher = Some(dispatcher);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_importing(&self) -> bool {
        self.importing
    }

    pub fn auto_connect_on_save(&self) -> bool {
        self.auto_connect_on_save
    }

    pub fn active_modal_node(&self) -> Option<NodeId> {
        self.modal_handle.as_ref().map(ModalHandle::panel)
    }

    pub fn active_scrim_node(&self) -> Option<NodeId> {
        self.modal_handle.as_ref().map(ModalHandle::scrim)
    }

    pub fn key_id_node(&self) -> Option<NodeId> {
        self.key_id_input.as_ref().map(SecretInputHandle::text_node)
    }

    pub fn rsa_key_node(&self) -> Option<NodeId> {
        self.rsa_key_input
            .as_ref()
            .map(SecretInputHandle::text_node)
    }

    pub fn import_pem_button_node(&self) -> Option<NodeId> {
        self.import_pem_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn save_button_node(&self) -> Option<NodeId> {
        self.save_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn cancel_button_node(&self) -> Option<NodeId> {
        self.cancel_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn alert_banner_node(&self) -> Option<NodeId> {
        self.alert_banner.as_ref().map(AlertBannerHandle::root)
    }

    pub fn open(&mut self, services: &ShellServices, auto_connect_on_save: bool) {
        self.generation = self.generation.wrapping_add(1).max(1);
        let op_gen = self.generation;
        self.open = true;
        self.auto_connect_on_save = auto_connect_on_save;
        self.importing = false;
        self.saving = false;
        self.error = None;
        self.clear_drafts();
        self.actions.borrow_mut().clear();
        self.needs_focus_first = true;
        self.last_shell_key = None;

        let has_existing = services.config.current().venues.kalshi_has_credentials;
        self.loading = has_existing;
        if has_existing {
            let secrets = Arc::clone(&services.secrets);
            let tx = self.async_tx.clone();
            let disp = self.dispatcher.clone();
            services.runtime.spawn(async move {
                let key_id = secrets
                    .get(&venue_kalshi::credentials::api_key_id_secret_key())
                    .await
                    .ok()
                    .flatten();
                let rsa_private_key = secrets
                    .get(&venue_kalshi::credentials::rsa_private_key_secret_key())
                    .await
                    .ok()
                    .flatten();
                let _ = tx.send(KalshiCredAsyncResult::Loaded {
                    op_gen,
                    key_id,
                    rsa_private_key,
                });
                if let Some(d) = disp {
                    d.wake();
                }
            });
        }
    }

    pub fn handle_escape(&mut self) -> bool {
        if !self.open || self.saving {
            return false;
        }
        self.close_internal();
        true
    }

    pub fn drain_events(&mut self) -> Vec<KalshiCredentialsModalEvent> {
        self.poll_async(None);
        std::mem::take(&mut self.pending_events)
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        services: &ShellServices,
        tr: &Translate,
    ) {
        self.poll_async(Some(tr));
        self.process_ui_actions(services, tr);

        if !self.open {
            self.generation = self.generation.wrapping_add(1).max(1);
            if let Some(handle) = self.modal_handle.take() {
                let _ = handle.dismiss(window);
            }
            self.clear_handles();
            return;
        }

        let shell_key = (
            theme.config,
            tr.locale(),
            self.auto_connect_on_save,
            self.saving,
        );
        let alive = self
            .modal_handle
            .as_ref()
            .is_some_and(|h| window.is_alive(h.panel()));
        let need_mount = !alive || self.last_shell_key != Some(shell_key);

        if need_mount {
            let is_entering = self.modal_handle.is_none();
            let prev_focused = if is_entering {
                None
            } else {
                let focused = window.focused_node();
                if focused == self.key_id_node() {
                    Some(0usize)
                } else if focused == self.rsa_key_node() {
                    Some(1usize)
                } else {
                    None
                }
            };
            if let Some(old) = self.modal_handle.take() {
                let _ = window.close_overlay_immediately(old.id());
            }
            self.clear_handles();
            self.mount_shell(window, theme, tr, is_entering);
            self.last_shell_key = Some(shell_key);
            self.last_loading = self.loading;
            self.last_importing = self.importing;
            self.last_imported_seq = self.imported_seq;
            self.last_error = self.error.clone();

            if let Some(idx) = prev_focused {
                let target = if idx == 0 {
                    self.key_id_node()
                } else {
                    self.rsa_key_node()
                };
                if let Some(node) = target {
                    let _ = window.focus_node(node, false);
                }
            } else if self.needs_focus_first
                && !self.loading
                && let Some(node) = self.key_id_node()
            {
                let _ = window.focus_node(node, false);
                self.needs_focus_first = false;
            }
            window.mark_scene_dirty();
            return;
        }

        let mut dirty = false;

        if self.last_loading != self.loading {
            self.last_loading = self.loading;
            if let Some(node) = self.loading_node
                && window.is_alive(node)
            {
                let lay = if self.loading {
                    LayoutStyle::default()
                } else {
                    LayoutStyle::default().display_none()
                };
                let _ = window.set_layout_style(node, lay);
            }
            if let Some(inp) = &mut self.key_id_input {
                inp.set_loading(window, self.loading, theme);
                if !self.loading && inp.value(window) != self.key_id.as_str() {
                    inp.set_value(window, self.key_id.as_str(), false);
                }
            }
            if let Some(inp) = &mut self.rsa_key_input {
                inp.set_loading(window, self.loading, theme);
                if !self.loading && inp.value(window) != self.rsa_private_key.as_str() {
                    inp.set_value(window, self.rsa_private_key.as_str(), false);
                }
            }
            if let Some(btn) = &mut self.import_pem_btn {
                btn.set_disabled(window, self.saving || self.loading || self.importing, theme);
            }
            if let Some(btn) = &mut self.save_btn {
                btn.set_disabled(window, self.saving || self.loading || self.importing, theme);
            }
            dirty = true;
        }

        if self.last_importing != self.importing {
            self.last_importing = self.importing;
            if let Some(inp) = &mut self.rsa_key_input {
                inp.set_disabled(window, self.saving || self.importing, theme);
            }
            if let Some(btn) = &mut self.import_pem_btn {
                btn.set_loading(window, self.importing, theme);
                btn.set_disabled(window, self.saving || self.loading || self.importing, theme);
            }
            if let Some(btn) = &mut self.save_btn {
                btn.set_disabled(window, self.saving || self.loading || self.importing, theme);
            }
            dirty = true;
        }

        if self.last_imported_seq != self.imported_seq {
            self.last_imported_seq = self.imported_seq;
            if let Some(inp) = &mut self.rsa_key_input
                && inp.value(window) != self.rsa_private_key.as_str()
            {
                inp.set_value(window, self.rsa_private_key.as_str(), false);
                dirty = true;
            }
        }

        if self.last_error != self.error {
            self.last_error = self.error.clone();
            if let (Some(slot), Some(banner)) = (self.alert_slot, &mut self.alert_banner)
                && window.is_alive(slot)
                && window.is_alive(banner.root())
            {
                match &self.error {
                    Some(err) => {
                        let _ = window.set_layout_style(
                            slot,
                            LayoutStyle::default().column().width_percent(1.0),
                        );
                        banner.set_content(window, AlertTone::Danger, err.clone(), None, theme);
                    }
                    None => {
                        let _ =
                            window.set_layout_style(slot, LayoutStyle::default().display_none());
                    }
                }
            }
            dirty = true;
        }

        if self.needs_focus_first
            && !self.loading
            && let Some(node) = self.key_id_node()
        {
            let _ = window.focus_node(node, false);
            self.needs_focus_first = false;
            dirty = true;
        }

        if dirty {
            window.mark_scene_dirty();
        }
    }

    fn clear_drafts(&mut self) {
        self.key_id = Zeroizing::new(String::new());
        self.rsa_private_key = Zeroizing::new(String::new());
    }

    fn clear_handles(&mut self) {
        self.loading_node = None;
        self.alert_slot = None;
        self.alert_banner = None;
        self.key_id_input = None;
        self.rsa_key_input = None;
        self.import_pem_btn = None;
        self.cancel_btn = None;
        self.save_btn = None;
    }

    fn close_internal(&mut self) {
        if self.open {
            self.open = false;
            self.importing = false;
            self.saving = false;
            self.loading = false;
            self.error = None;
            self.clear_drafts();
            self.pending_events
                .push(KalshiCredentialsModalEvent::Closed);
        }
    }

    fn poll_async(&mut self, tr: Option<&Translate>) {
        while let Ok(res) = self.async_rx.try_recv() {
            match res {
                KalshiCredAsyncResult::Loaded {
                    op_gen,
                    key_id,
                    rsa_private_key,
                } => {
                    if op_gen != self.generation || !self.open {
                        continue;
                    }
                    self.loading = false;
                    if let Some(v) = key_id {
                        self.key_id = v;
                    }
                    if let Some(v) = rsa_private_key {
                        self.rsa_private_key = v;
                    }
                }
                KalshiCredAsyncResult::PemImported { op_gen, result } => {
                    if op_gen != self.generation || !self.open {
                        continue;
                    }
                    self.importing = false;
                    match result {
                        Ok(pem) => {
                            self.rsa_private_key = pem;
                            self.imported_seq = self.imported_seq.wrapping_add(1);
                            self.error = None;
                        }
                        Err(err) => {
                            self.error = Some(err);
                        }
                    }
                }
                KalshiCredAsyncResult::PemImportCancelled { op_gen } => {
                    if op_gen != self.generation || !self.open {
                        continue;
                    }
                    self.importing = false;
                }
                KalshiCredAsyncResult::Saved { op_gen, error } => {
                    if op_gen != self.generation {
                        continue;
                    }
                    self.saving = false;
                    if let Some(err) = error {
                        self.error = Some(err.clone());
                        let title = tr.map_or_else(
                            || SmolStr::new_static("Failed to save settings"),
                            |t| t.text("settings_ui.save_failed.title"),
                        );
                        self.pending_events
                            .push(KalshiCredentialsModalEvent::Error {
                                title,
                                detail: Some(err),
                            });
                    } else {
                        let auto_connect = self.auto_connect_on_save;
                        self.open = false;
                        self.loading = false;
                        self.importing = false;
                        self.error = None;
                        self.clear_drafts();
                        self.pending_events
                            .push(KalshiCredentialsModalEvent::Saved { auto_connect });
                    }
                }
            }
        }
    }

    fn process_ui_actions(&mut self, services: &ShellServices, tr: &Translate) {
        let queued: Vec<KalshiCredAction> = self.actions.borrow_mut().drain(..).collect();
        for action in queued {
            match action {
                KalshiCredAction::DraftKeyId(val) => {
                    self.key_id = Zeroizing::new(val.to_string());
                    self.error = None;
                }
                KalshiCredAction::DraftRsaKey(val) => {
                    self.rsa_private_key = Zeroizing::new(val.to_string());
                    self.error = None;
                }
                KalshiCredAction::ImportPem => {
                    self.start_import_pem(services, tr);
                }
                KalshiCredAction::Cancel => {
                    if !self.saving {
                        self.close_internal();
                    }
                }
                KalshiCredAction::DismissedExternally(op_gen) => {
                    if op_gen == self.generation && self.open && !self.saving {
                        self.close_internal();
                    }
                }
                KalshiCredAction::Save => {
                    self.start_save(services, tr);
                }
            }
        }
    }

    fn start_import_pem(&mut self, services: &ShellServices, tr: &Translate) {
        if !self.open || self.saving || self.loading || self.importing {
            return;
        }
        self.importing = true;
        self.error = None;
        let op_gen = self.generation;
        let file_picker = Arc::clone(&services.file_picker);
        let title = tr.text("shell.credentials.import_pem");
        let import_failed_label = tr.text("shell.credentials.import_pem_failed");
        let invalid_pem_label = tr.text("shell.credentials.invalid_pem");
        let tx = self.async_tx.clone();
        let disp = self.dispatcher.clone();
        services.runtime.spawn(async move {
            let spec = OpenFileDialogSpec::new(title).with_extensions(["pem", "key"]);
            let Some(path) = file_picker.pick_open_file(spec).await else {
                let _ = tx.send(KalshiCredAsyncResult::PemImportCancelled { op_gen });
                if let Some(d) = disp {
                    d.wake();
                }
                return;
            };
            let outcome: Result<Zeroizing<String>, SmolStr> = match tokio::fs::read(&path).await {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(raw) => {
                        let raw_z = Zeroizing::new(raw);
                        match venue_kalshi::credentials::parse_and_normalize_rsa_key(raw_z.as_str())
                        {
                            Ok((normalized, _)) => Ok(normalized),
                            Err(_) => Err(invalid_pem_label),
                        }
                    }
                    Err(err) => Err(format_smolstr!("{import_failed_label}: {err}")),
                },
                Err(err) => Err(format_smolstr!("{import_failed_label}: {err}")),
            };
            let _ = tx.send(KalshiCredAsyncResult::PemImported {
                op_gen,
                result: outcome,
            });
            if let Some(d) = disp {
                d.wake();
            }
        });
    }

    fn start_save(&mut self, services: &ShellServices, tr: &Translate) {
        if !self.open || self.saving || self.loading || self.importing {
            return;
        }
        let key_id = Zeroizing::new(self.key_id.trim().to_owned());
        if key_id.is_empty() {
            self.error = Some(tr.text("shell.credentials.key_id_required"));
            return;
        }
        if self.rsa_private_key.trim().is_empty() {
            self.error = Some(tr.text("shell.credentials.rsa_private_key_required"));
            return;
        }
        let normalized_pem = match venue_kalshi::credentials::parse_and_normalize_rsa_key(
            self.rsa_private_key.as_str(),
        ) {
            Ok((pem, _)) => pem,
            Err(_) => {
                self.error = Some(tr.text("shell.credentials.invalid_pem"));
                return;
            }
        };

        self.saving = true;
        self.error = None;
        let op_gen = self.generation;
        let secrets = Arc::clone(&services.secrets);
        let config = Arc::clone(&services.config);
        let tx = self.async_tx.clone();
        let disp = self.dispatcher.clone();
        services.runtime.spawn(async move {
            let save_result: Result<(), SmolStr> = async {
                secrets
                    .set(&venue_kalshi::credentials::api_key_id_secret_key(), key_id)
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                secrets
                    .set(
                        &venue_kalshi::credentials::rsa_private_key_secret_key(),
                        normalized_pem,
                    )
                    .await
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                config
                    .update(|cfg| {
                        cfg.venues.kalshi_has_credentials = true;
                        Ok(())
                    })
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                config.bump_kalshi_credentials();
                Ok(())
            }
            .await;
            let _ = tx.send(KalshiCredAsyncResult::Saved {
                op_gen,
                error: save_result.err(),
            });
            if let Some(d) = disp {
                d.wake();
            }
        });
    }

    fn mount_shell(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        animate_enter: bool,
    ) {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let my_gen = self.generation;
        let dismiss_actions = Rc::clone(&self.actions);
        let handle = ModalShell::new(tr.text("shell.credentials.kalshi_title"))
            .preset(ModalPreset::Form)
            .width(px(520.0))
            .dismissible(!self.saving)
            .show_close_button(!self.saving)
            .show_footer(true)
            .animate_enter(animate_enter)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    dismiss_actions
                        .borrow_mut()
                        .push(KalshiCredAction::DismissedExternally(my_gen));
                })),
            );
        let body = handle.body();
        let footer = handle.footer().expect("kalshi credentials modal footer");

        ctx.mount_text(
            body,
            tr.text("shell.credentials.kalshi_subtitle"),
            TextRole::Meta,
            theme.palette.text_secondary,
            LayoutStyle::default().width_percent(1.0),
        );

        let loading_node = ctx.mount_text(
            body,
            tr.text("common.loading"),
            TextRole::Meta,
            theme.palette.text_muted,
            if self.loading {
                LayoutStyle::default()
            } else {
                LayoutStyle::default().display_none()
            },
        );

        let alert_slot = ctx.mount_box(
            body,
            if self.error.is_some() {
                LayoutStyle::default().column().width_percent(1.0)
            } else {
                LayoutStyle::default().display_none()
            },
            VisualStyle::default(),
        );
        let banner_text = self
            .error
            .clone()
            .unwrap_or_else(|| SmolStr::new_static(""));
        let alert_banner =
            AlertBanner::new(banner_text, AlertTone::Danger).mount(&mut ctx, alert_slot);

        let key_id_field = FormField::new(tr.text("shell.credentials.key_id"))
            .required(true)
            .mount(&mut ctx, body);
        let kid_change = Rc::clone(&self.actions);
        let kid_submit = Rc::clone(&self.actions);
        let key_id_input = SecretInput::new(self.key_id.as_str())
            .placeholder(tr.text("shell.credentials.key_id_placeholder"))
            .size(ControlSize::Sm)
            .loading(self.loading)
            .disabled(self.saving)
            .a11y_label(tr.text("shell.credentials.key_id"))
            .mount_with(
                &mut ctx,
                key_id_field.slot(),
                move |next| {
                    kid_change
                        .borrow_mut()
                        .push(KalshiCredAction::DraftKeyId(next));
                },
                move |_| {
                    kid_submit.borrow_mut().push(KalshiCredAction::Save);
                },
            );

        let rsa_field = FormField::new(tr.text("shell.credentials.rsa_private_key"))
            .required(true)
            .mount(&mut ctx, body);
        let rsa_row = ctx.mount_box(
            rsa_field.slot(),
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(theme.spacing.xs, px(0.0)),
            VisualStyle::default(),
        );
        let rsa_input_wrap = ctx.mount_box(
            rsa_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let rsa_change = Rc::clone(&self.actions);
        let rsa_submit = Rc::clone(&self.actions);
        let rsa_key_input = SecretInput::new(self.rsa_private_key.as_str())
            .placeholder(tr.text("shell.credentials.paste_pem_placeholder"))
            .size(ControlSize::Sm)
            .loading(self.loading)
            .disabled(self.saving || self.importing)
            .a11y_label(tr.text("shell.credentials.rsa_private_key"))
            .mount_with(
                &mut ctx,
                rsa_input_wrap,
                move |next| {
                    rsa_change
                        .borrow_mut()
                        .push(KalshiCredAction::DraftRsaKey(next));
                },
                move |_| {
                    rsa_submit.borrow_mut().push(KalshiCredAction::Save);
                },
            );
        let import_actions = Rc::clone(&self.actions);
        let import_pem_btn = Button::new(tr.text("shell.credentials.import_pem"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .disabled(self.saving || self.loading || self.importing)
            .loading(self.importing)
            .mount_with(&mut ctx, rsa_row, move || {
                import_actions
                    .borrow_mut()
                    .push(KalshiCredAction::ImportPem);
            });

        let cancel_actions = Rc::clone(&self.actions);
        let cancel_btn = Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .disabled(self.saving)
            .mount_with(&mut ctx, footer, move || {
                cancel_actions.borrow_mut().push(KalshiCredAction::Cancel);
            });

        let save_label = if self.auto_connect_on_save {
            tr.text("shell.credentials.save_and_connect")
        } else {
            tr.text("common.confirm")
        };
        let save_actions = Rc::clone(&self.actions);
        let save_btn = Button::new(save_label)
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(self.saving || self.loading || self.importing)
            .loading(self.saving)
            .mount_with(&mut ctx, footer, move || {
                save_actions.borrow_mut().push(KalshiCredAction::Save);
            });

        self.modal_handle = Some(handle);
        self.loading_node = Some(loading_node);
        self.alert_slot = Some(alert_slot);
        self.alert_banner = Some(alert_banner);
        self.key_id_input = Some(key_id_input);
        self.rsa_key_input = Some(rsa_key_input);
        self.import_pem_btn = Some(import_pem_btn);
        self.cancel_btn = Some(cancel_btn);
        self.save_btn = Some(save_btn);
    }
}
