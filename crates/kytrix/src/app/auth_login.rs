use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use config::{
    hub::ConfigHub,
    schema::{AccountMeta, LinkedAccountMeta},
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{ports::KytrixAuthService, session::AccountIdentity};
use smol_str::SmolStr;
use tokio::runtime::Handle;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{BrandLoader, ToastItem, ToastTone},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::context::UiContext,
    math::px,
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, MarketColorScheme, TextRole, Theme},
    tree::NodeId,
};

pub fn account_meta_from_identity(identity: &AccountIdentity) -> AccountMeta {
    AccountMeta {
        user_id: identity.user_id.clone(),
        display_name: identity.display_name.clone(),
        plan: SmolStr::new_static(identity.plan.as_str()),
        identities: identity
            .identities
            .iter()
            .map(|id| LinkedAccountMeta {
                provider: SmolStr::new_static(id.provider.as_str()),
                display_handle: id.display_handle.clone(),
                avatar_url: id.avatar_url.clone(),
            })
            .collect(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserLoginEvent {
    OpenUrl(SmolStr),
    Succeeded(AccountIdentity),
    Failed(SmolStr),
    Cancelled,
}

enum LoginFlowMsg {
    Started {
        flow_id: u64,
        authorize_url: SmolStr,
    },
    Completed {
        flow_id: u64,
        outcome: Result<AccountIdentity, SmolStr>,
    },
}

pub struct BrowserLoginFlow {
    active: bool,
    current_flow_id: u64,
    last_error: Option<SmolStr>,
    state_gen: u64,
    tx: Sender<LoginFlowMsg>,
    rx: Receiver<LoginFlowMsg>,
    cancel_requested: Rc<Cell<bool>>,
    modal_handle: Option<ModalHandle>,
    cancel_btn: Option<ButtonHandle>,
    rendered_key: Option<(MarketColorScheme, Locale)>,
}

impl Default for BrowserLoginFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserLoginFlow {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            active: false,
            current_flow_id: 0,
            last_error: None,
            state_gen: 0,
            tx,
            rx,
            cancel_requested: Rc::new(Cell::new(false)),
            modal_handle: None,
            cancel_btn: None,
            rendered_key: None,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn clear_error(&mut self) {
        if self.last_error.take().is_some() {
            self.state_gen = self.state_gen.wrapping_add(1);
        }
    }

    pub const fn generation(&self) -> u64 {
        self.state_gen
    }

    pub fn waiting_modal_node(&self) -> Option<NodeId> {
        self.modal_handle.map(|h| h.panel())
    }

    pub fn cancel_button_node(&self) -> Option<NodeId> {
        self.cancel_btn.as_ref().map(ButtonHandle::root)
    }

    pub fn start(
        &mut self,
        auth: &Arc<dyn KytrixAuthService>,
        config: &Arc<ConfigHub>,
        runtime: &Handle,
        dispatcher: &Dispatcher,
    ) -> bool {
        if self.active {
            return false;
        }
        self.active = true;
        self.last_error = None;
        self.cancel_requested.set(false);
        self.current_flow_id = self.current_flow_id.wrapping_add(1).max(1);
        self.state_gen = self.state_gen.wrapping_add(1);

        let flow_id = self.current_flow_id;
        let auth_svc = Arc::clone(auth);
        let config_hub = Arc::clone(config);
        let disp = dispatcher.clone();
        let tx = self.tx.clone();

        runtime.spawn(async move {
            match auth_svc.start_browser_login().await {
                Ok((started, completion)) => {
                    let _ = tx.send(LoginFlowMsg::Started {
                        flow_id,
                        authorize_url: started.authorize_url,
                    });
                    disp.wake();
                    let outcome = match completion.await {
                        Ok(identity) => {
                            let meta = account_meta_from_identity(&identity);
                            let _ = config_hub.update(|cfg| {
                                cfg.account = Some(meta);
                                Ok(())
                            });
                            Ok(identity)
                        }
                        Err(err) => Err(SmolStr::new(err.to_string())),
                    };
                    let _ = tx.send(LoginFlowMsg::Completed { flow_id, outcome });
                    disp.wake();
                }
                Err(err) => {
                    let _ = tx.send(LoginFlowMsg::Completed {
                        flow_id,
                        outcome: Err(SmolStr::new(err.to_string())),
                    });
                    disp.wake();
                }
            }
        });

        true
    }

    pub fn cancel(&mut self, auth: &Arc<dyn KytrixAuthService>) -> bool {
        if !self.active {
            return false;
        }
        self.active = false;
        self.cancel_requested.set(false);
        self.current_flow_id = self.current_flow_id.wrapping_add(1).max(1);
        self.state_gen = self.state_gen.wrapping_add(1);
        auth.cancel_pending_login();
        true
    }

    pub fn handle_escape(&mut self, auth: &Arc<dyn KytrixAuthService>) -> bool {
        self.cancel(auth)
    }

    pub fn poll(&mut self, auth: &Arc<dyn KytrixAuthService>) -> Vec<BrowserLoginEvent> {
        let mut events = Vec::new();
        if self.cancel_requested.replace(false) && self.cancel(auth) {
            events.push(BrowserLoginEvent::Cancelled);
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                LoginFlowMsg::Started {
                    flow_id,
                    authorize_url,
                } => {
                    if self.active && flow_id == self.current_flow_id {
                        events.push(BrowserLoginEvent::OpenUrl(authorize_url));
                    }
                }
                LoginFlowMsg::Completed { flow_id, outcome } => {
                    if !self.active || flow_id != self.current_flow_id {
                        continue;
                    }
                    self.active = false;
                    self.state_gen = self.state_gen.wrapping_add(1);
                    match outcome {
                        Ok(identity) => {
                            self.last_error = None;
                            events.push(BrowserLoginEvent::Succeeded(identity));
                        }
                        Err(err) => {
                            self.last_error = Some(err.clone());
                            events.push(BrowserLoginEvent::Failed(err));
                        }
                    }
                }
            }
        }
        events
    }

    pub fn failure_toast(tr: &Translate, detail: &str) -> ToastItem {
        ToastItem::new(ToastTone::Danger, tr.text("shell.settings.sign_in_browser"))
            .detail(SmolStr::new(detail))
    }

    pub fn sync(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        if !self.active {
            if let Some(handle) = self.modal_handle.take() {
                let _ = handle.dismiss(window);
            }
            self.cancel_btn = None;
            self.rendered_key = None;
            return;
        }

        let key = (theme.config.market_scheme, tr.locale());
        let alive = self
            .modal_handle
            .as_ref()
            .is_some_and(|h| window.is_alive(h.panel()));
        if alive && self.rendered_key == Some(key) {
            return;
        }

        let is_entering = self.modal_handle.is_none();
        if let Some(old) = self.modal_handle.take() {
            let _ = window.close_overlay_immediately(old.id());
        }

        let mut ui = UiContext::new(window, Arc::clone(theme));
        let sp = ui.theme.spacing;
        let handle = ModalShell::new(tr.text("shell.settings.sign_in_browser"))
            .preset(ModalPreset::Confirm)
            .dismissible(false)
            .show_close_button(false)
            .show_footer(true)
            .animate_enter(is_entering)
            .mount(&mut ui, None);

        let wait_row = ui.mount_box(
            handle.body(),
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.md, px(0.0)),
            VisualStyle::default(),
        );
        BrandLoader::new(px(24.0)).mount(&mut ui, wait_row);
        ui.mount_text(
            wait_row,
            tr.text("shell.settings.sign_in_waiting"),
            TextRole::Body,
            ui.theme.palette.text_secondary,
            LayoutStyle::default().flex_grow(1.0),
        );

        let footer = handle.footer().expect("sign-in waiting footer");
        let cancel_flag = Rc::clone(&self.cancel_requested);
        let cancel_btn = Button::new(tr.text("shell.settings.cancel_sign_in"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(&mut ui, footer, move || {
                cancel_flag.set(true);
            });

        self.modal_handle = Some(handle);
        self.cancel_btn = Some(cancel_btn);
        self.rendered_key = Some(key);
    }
}
