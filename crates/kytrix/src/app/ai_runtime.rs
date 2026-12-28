use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use config::{hub::ConfigHub, schema::AppConfig};
use data_core::{
    download::BoxFuture,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use parking_lot::{Mutex, RwLock};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;

use crate::app::ai_catalog::{
    ConfiguredModelResolution, find_catalog_entry, resolve_configured_model_blocking,
};

pub const UNLOAD_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AiModelRuntimeState {
    Unloaded,
    Loading(SmolStr),
    Loaded(SmolStr),
    Failed { model_id: SmolStr, reason: SmolStr },
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum AiRuntimeError {
    #[error("local AI translation is unavailable in this build")]
    Unavailable,
    #[error("local AI model load was superseded")]
    Cancelled,
    #[error("local AI model unload timed out after 35s")]
    UnloadTimeout,
    #[error("local AI load error: {reason}")]
    LoadFailed { reason: SmolStr },
}

#[cfg(test)]
pub(super) type TestModelLoader = Arc<
    dyn Fn(SmolStr, PathBuf) -> BoxFuture<'static, Result<Arc<dyn LocalTranslator>, SmolStr>>
        + Send
        + Sync,
>;

fn initial_status_without_io(supported: bool, cfg: &AppConfig) -> LocalTranslationStatus {
    if !supported {
        return LocalTranslationStatus::Unavailable;
    }
    match cfg.translation.selected_model_id.as_deref() {
        None => LocalTranslationStatus::ModelUnset,
        Some(id) if find_catalog_entry(id).is_some() => LocalTranslationStatus::Standby,
        Some(_) => LocalTranslationStatus::ModelFileMissing,
    }
}

struct TranslatorCore {
    runtime: Handle,
    config: Arc<ConfigHub>,
    loaded: RwLock<Option<(SmolStr, Arc<dyn LocalTranslator>)>>,
    load_gen: AtomicU64,
    state_lock: Mutex<()>,
    op_lock: tokio::sync::Mutex<()>,
    state_tx: watch::Sender<AiModelRuntimeState>,
    status_tx: watch::Sender<LocalTranslationStatus>,
    #[cfg(test)]
    test_loader: Option<TestModelLoader>,
    #[cfg(test)]
    test_supported_override: Option<bool>,
}

impl TranslatorCore {
    fn is_supported(&self) -> bool {
        #[cfg(test)]
        if let Some(supported) = self.test_supported_override {
            return supported;
        }
        SwappableLocalTranslator::is_build_supported()
    }

    fn send_status_if_changed(&self, next: LocalTranslationStatus) {
        let _ = self.status_tx.send_if_modified(|cur| {
            if *cur == next {
                false
            } else {
                *cur = next;
                true
            }
        });
    }

    async fn resolve_status_for_cfg(&self, cfg: Arc<AppConfig>) -> LocalTranslationStatus {
        if !self.is_supported() {
            return LocalTranslationStatus::Unavailable;
        }
        if cfg.translation.selected_model_id.is_none() {
            return LocalTranslationStatus::ModelUnset;
        }
        let resolution = self
            .runtime
            .spawn_blocking(move || resolve_configured_model_blocking(&cfg))
            .await;
        match resolution {
            Ok(ConfiguredModelResolution::Installed { .. }) => LocalTranslationStatus::Standby,
            Ok(ConfiguredModelResolution::Unset) => LocalTranslationStatus::ModelUnset,
            Ok(ConfiguredModelResolution::Missing { .. }) => {
                LocalTranslationStatus::ModelFileMissing
            }
            Err(_) => LocalTranslationStatus::Failed,
        }
    }

    async fn reconcile_unloaded_status(&self, from_config_change: bool) {
        if !self.is_supported() {
            self.send_status_if_changed(LocalTranslationStatus::Unavailable);
            return;
        }
        let (gen_before, cfg) = {
            let _state_guard = self.state_lock.lock();
            if self.loaded.read().is_some() {
                return;
            }
            match &*self.state_tx.borrow() {
                AiModelRuntimeState::Loading(_) | AiModelRuntimeState::Loaded(_) => return,
                AiModelRuntimeState::Failed { .. } if !from_config_change => return,
                AiModelRuntimeState::Unloaded | AiModelRuntimeState::Failed { .. } => {}
            }
            (self.load_gen.load(Ordering::Acquire), self.config.current())
        };

        let next_status = self.resolve_status_for_cfg(Arc::clone(&cfg)).await;

        let _state_guard = self.state_lock.lock();
        if self.load_gen.load(Ordering::Acquire) != gen_before || self.loaded.read().is_some() {
            return;
        }
        let cur_cfg = self.config.current();
        if cur_cfg.translation.selected_model_id != cfg.translation.selected_model_id
            || cur_cfg.translation.model_directory != cfg.translation.model_directory
        {
            return;
        }
        let clear_failed = {
            let state_ref = self.state_tx.borrow();
            match &*state_ref {
                AiModelRuntimeState::Loading(_) | AiModelRuntimeState::Loaded(_) => return,
                AiModelRuntimeState::Failed { .. } if !from_config_change => return,
                AiModelRuntimeState::Failed { .. } => true,
                AiModelRuntimeState::Unloaded => false,
            }
        };
        if clear_failed {
            let _ = self.state_tx.send_replace(AiModelRuntimeState::Unloaded);
        }
        self.send_status_if_changed(next_status);
    }

    async fn drop_loaded_locked(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<(), AiRuntimeError> {
        let taken = self.loaded.write().take();
        if let Some((_, backend)) = taken {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(AiRuntimeError::UnloadTimeout);
            }
            let drop_task = self.runtime.spawn_blocking(move || drop(backend));
            tokio::time::timeout(remaining, drop_task)
                .await
                .map_err(|_| AiRuntimeError::UnloadTimeout)?
                .map_err(|_| AiRuntimeError::UnloadTimeout)?;
        }
        Ok(())
    }

    async fn load_backend(
        &self,
        model_id: SmolStr,
        path: PathBuf,
    ) -> Result<Arc<dyn LocalTranslator>, AiRuntimeError> {
        #[cfg(test)]
        if let Some(loader) = &self.test_loader {
            return (loader)(model_id, path)
                .await
                .map_err(|reason| AiRuntimeError::LoadFailed { reason });
        }
        #[cfg(ai_translation)]
        {
            let _ = model_id;
            let engine = local_ai::engine::LlamaEngine::load(
                path,
                local_ai::engine::LlamaModelConfig::default(),
            )
            .await
            .map_err(|err| AiRuntimeError::LoadFailed {
                reason: SmolStr::new(err.to_string()),
            })?;
            Ok(Arc::new(local_ai::translator::HyMt2Translator::new(engine)))
        }
        #[cfg(not(ai_translation))]
        {
            let _ = (model_id, path);
            Err(AiRuntimeError::Unavailable)
        }
    }

    async fn load_model_locked(
        &self,
        my_gen: u64,
        model_id: SmolStr,
        path: PathBuf,
    ) -> Result<(), AiRuntimeError> {
        if self.load_gen.load(Ordering::Acquire) != my_gen {
            return Err(AiRuntimeError::Cancelled);
        }

        let unload_deadline = tokio::time::Instant::now() + UNLOAD_TIMEOUT;
        if let Err(err) = self.drop_loaded_locked(unload_deadline).await {
            let _state_guard = self.state_lock.lock();
            if self.load_gen.load(Ordering::Acquire) == my_gen {
                let _ = self.state_tx.send_replace(AiModelRuntimeState::Failed {
                    model_id,
                    reason: SmolStr::new(err.to_string()),
                });
                self.send_status_if_changed(LocalTranslationStatus::Failed);
            }
            return Err(err);
        }

        if self.load_gen.load(Ordering::Acquire) != my_gen {
            return Err(AiRuntimeError::Cancelled);
        }

        let load_res = self.load_backend(model_id.clone(), path).await;

        if self.load_gen.load(Ordering::Acquire) != my_gen {
            if let Ok(backend) = load_res {
                let _ = self.runtime.spawn_blocking(move || drop(backend)).await;
            }
            return Err(AiRuntimeError::Cancelled);
        }

        let mut stale_backend = None;
        let outcome = {
            let _state_guard = self.state_lock.lock();
            if self.load_gen.load(Ordering::Acquire) != my_gen {
                if let Ok(backend) = load_res {
                    stale_backend = Some(backend);
                }
                Err(AiRuntimeError::Cancelled)
            } else {
                match load_res {
                    Ok(backend) => {
                        *self.loaded.write() = Some((model_id.clone(), backend));
                        let _ = self
                            .state_tx
                            .send_replace(AiModelRuntimeState::Loaded(model_id));
                        self.send_status_if_changed(LocalTranslationStatus::Ready);
                        Ok(())
                    }
                    Err(err) => {
                        let reason = match &err {
                            AiRuntimeError::LoadFailed { reason } => reason.clone(),
                            _ => SmolStr::new(err.to_string()),
                        };
                        let _ = self
                            .state_tx
                            .send_replace(AiModelRuntimeState::Failed { model_id, reason });
                        let next_status = if matches!(err, AiRuntimeError::Unavailable) {
                            LocalTranslationStatus::Unavailable
                        } else {
                            LocalTranslationStatus::Failed
                        };
                        self.send_status_if_changed(next_status);
                        Err(err)
                    }
                }
            }
        };
        if let Some(backend) = stale_backend {
            let _ = self.runtime.spawn_blocking(move || drop(backend)).await;
        }
        outcome
    }

    async fn run_lazy_load(self: Arc<Self>, my_gen: u64, cfg: Arc<AppConfig>) {
        let _op_guard = self.op_lock.lock().await;
        if self.load_gen.load(Ordering::Acquire) != my_gen {
            return;
        }
        let cfg_for_io = Arc::clone(&cfg);
        let resolution = match self
            .runtime
            .spawn_blocking(move || resolve_configured_model_blocking(&cfg_for_io))
            .await
        {
            Ok(res) => res,
            Err(_) => {
                let _state_guard = self.state_lock.lock();
                if self.load_gen.load(Ordering::Acquire) == my_gen {
                    let model_id = cfg
                        .translation
                        .selected_model_id
                        .clone()
                        .unwrap_or_default();
                    let _ = self.state_tx.send_replace(AiModelRuntimeState::Failed {
                        model_id,
                        reason: SmolStr::new_static("model resolution task failed"),
                    });
                    self.send_status_if_changed(LocalTranslationStatus::Failed);
                }
                return;
            }
        };
        if self.load_gen.load(Ordering::Acquire) != my_gen {
            return;
        }
        match resolution {
            ConfiguredModelResolution::Installed { model_id, path } => {
                let _ = self.load_model_locked(my_gen, model_id, path).await;
            }
            ConfiguredModelResolution::Unset => {
                let _state_guard = self.state_lock.lock();
                if self.load_gen.load(Ordering::Acquire) == my_gen {
                    let _ = self.state_tx.send_replace(AiModelRuntimeState::Unloaded);
                    self.send_status_if_changed(LocalTranslationStatus::ModelUnset);
                }
            }
            ConfiguredModelResolution::Missing { .. } => {
                let _state_guard = self.state_lock.lock();
                if self.load_gen.load(Ordering::Acquire) == my_gen {
                    let _ = self.state_tx.send_replace(AiModelRuntimeState::Unloaded);
                    self.send_status_if_changed(LocalTranslationStatus::ModelFileMissing);
                }
            }
        }
    }
}

pub struct SwappableLocalTranslator {
    core: Arc<TranslatorCore>,
    config_watch_cancel: CancellationToken,
}

impl SwappableLocalTranslator {
    pub fn new(runtime: Handle, config: Arc<ConfigHub>) -> Arc<Self> {
        Self::build(
            runtime,
            config,
            #[cfg(test)]
            None,
            #[cfg(test)]
            None,
        )
    }

    #[cfg(test)]
    pub(super) fn new_for_test(
        runtime: Handle,
        config: Arc<ConfigHub>,
        test_loader: Option<TestModelLoader>,
        supported: bool,
    ) -> Arc<Self> {
        Self::build(runtime, config, test_loader, Some(supported))
    }

    fn build(
        runtime: Handle,
        config: Arc<ConfigHub>,
        #[cfg(test)] test_loader: Option<TestModelLoader>,
        #[cfg(test)] test_supported_override: Option<bool>,
    ) -> Arc<Self> {
        #[cfg(test)]
        let supported = test_supported_override.unwrap_or_else(Self::is_build_supported);
        #[cfg(not(test))]
        let supported = Self::is_build_supported();

        let initial_cfg = config.current();
        let initial_status = initial_status_without_io(supported, &initial_cfg);
        let (state_tx, _) = watch::channel(AiModelRuntimeState::Unloaded);
        let (status_tx, _) = watch::channel(initial_status);
        let core = Arc::new(TranslatorCore {
            runtime,
            config,
            loaded: RwLock::new(None),
            load_gen: AtomicU64::new(0),
            state_lock: Mutex::new(()),
            op_lock: tokio::sync::Mutex::new(()),
            state_tx,
            status_tx,
            #[cfg(test)]
            test_loader,
            #[cfg(test)]
            test_supported_override,
        });

        let config_watch_cancel = CancellationToken::new();
        let watch_core = Arc::clone(&core);
        let watch_cancel = config_watch_cancel.clone();
        let mut cfg_rx = core.config.subscribe_config();
        let mut prev_selected = initial_cfg.translation.selected_model_id.clone();
        let mut prev_dir = initial_cfg.translation.model_directory.clone();
        core.runtime.spawn(async move {
            watch_core.reconcile_unloaded_status(false).await;
            loop {
                tokio::select! {
                    biased;
                    () = watch_cancel.cancelled() => break,
                    changed = cfg_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let next = cfg_rx.borrow_and_update().clone();
                        let next_selected = next.translation.selected_model_id.clone();
                        let next_dir = next.translation.model_directory.clone();
                        if next_selected != prev_selected || next_dir != prev_dir {
                            prev_selected = next_selected;
                            prev_dir = next_dir;
                            watch_core.reconcile_unloaded_status(true).await;
                        }
                    }
                }
            }
        });

        Arc::new(Self {
            core,
            config_watch_cancel,
        })
    }

    pub fn is_build_supported() -> bool {
        cfg!(ai_translation)
    }

    pub fn state(&self) -> AiModelRuntimeState {
        self.core.state_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<AiModelRuntimeState> {
        self.core.state_tx.subscribe()
    }

    pub fn refresh_status(&self) {
        let core = Arc::clone(&self.core);
        self.core.runtime.spawn(async move {
            core.reconcile_unloaded_status(false).await;
        });
    }

    pub fn set_custom_backend(&self, model_id: SmolStr, backend: Arc<dyn LocalTranslator>) {
        let _state_guard = self.core.state_lock.lock();
        self.core.load_gen.fetch_add(1, Ordering::AcqRel);
        *self.core.loaded.write() = Some((model_id.clone(), backend));
        let _ = self
            .core
            .state_tx
            .send_replace(AiModelRuntimeState::Loaded(model_id));
        self.core
            .send_status_if_changed(LocalTranslationStatus::Ready);
    }

    pub fn loaded_model_id(&self) -> Option<SmolStr> {
        self.core.loaded.read().as_ref().map(|(id, _)| id.clone())
    }

    pub async fn load_model(&self, model_id: SmolStr, path: PathBuf) -> Result<(), AiRuntimeError> {
        if !self.core.is_supported() {
            let _state_guard = self.core.state_lock.lock();
            self.core.load_gen.fetch_add(1, Ordering::AcqRel);
            let _ = self
                .core
                .state_tx
                .send_replace(AiModelRuntimeState::Failed {
                    model_id,
                    reason: SmolStr::new_static("local AI disabled"),
                });
            self.core
                .send_status_if_changed(LocalTranslationStatus::Unavailable);
            return Err(AiRuntimeError::Unavailable);
        }

        let my_gen = {
            let _state_guard = self.core.state_lock.lock();
            let my_gen = self.core.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let _ = self
                .core
                .state_tx
                .send_replace(AiModelRuntimeState::Loading(model_id.clone()));
            self.core
                .send_status_if_changed(LocalTranslationStatus::Loading);
            my_gen
        };

        let _op_guard = self.core.op_lock.lock().await;
        self.core.load_model_locked(my_gen, model_id, path).await
    }

    pub async fn unload_with_timeout(&self) -> Result<(), AiRuntimeError> {
        let deadline = tokio::time::Instant::now() + UNLOAD_TIMEOUT;
        let (my_gen, taken) = {
            let _state_guard = self.core.state_lock.lock();
            let my_gen = self.core.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let taken = self.core.loaded.write().take();
            (my_gen, taken)
        };

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let _op_guard = tokio::time::timeout(remaining, self.core.op_lock.lock())
            .await
            .map_err(|_| AiRuntimeError::UnloadTimeout)?;

        if let Some((_, backend)) = taken {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Err(AiRuntimeError::UnloadTimeout);
            }
            let drop_task = self.core.runtime.spawn_blocking(move || drop(backend));
            tokio::time::timeout(rem, drop_task)
                .await
                .map_err(|_| AiRuntimeError::UnloadTimeout)?
                .map_err(|_| AiRuntimeError::UnloadTimeout)?;
        }

        let next_status = self
            .core
            .resolve_status_for_cfg(self.core.config.current())
            .await;
        {
            let _state_guard = self.core.state_lock.lock();
            if self.core.load_gen.load(Ordering::Acquire) == my_gen {
                let _ = self
                    .core
                    .state_tx
                    .send_replace(AiModelRuntimeState::Unloaded);
                self.core.send_status_if_changed(next_status);
            }
        }
        Ok(())
    }
}

impl Drop for SwappableLocalTranslator {
    fn drop(&mut self) {
        self.config_watch_cancel.cancel();
    }
}

impl LocalTranslationService for SwappableLocalTranslator {
    fn status(&self) -> LocalTranslationStatus {
        *self.core.status_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.core.status_tx.subscribe()
    }

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        if !self.core.is_supported() {
            return LocalTranslationStatus::Unavailable;
        }
        let (my_gen, cfg) = {
            let _state_guard = self.core.state_lock.lock();
            if self.core.loaded.read().is_some() {
                return LocalTranslationStatus::Ready;
            }
            if matches!(
                *self.core.state_tx.borrow(),
                AiModelRuntimeState::Loading(_)
            ) {
                return LocalTranslationStatus::Loading;
            }
            let cfg = self.core.config.current();
            let Some(selected_id) = cfg.translation.selected_model_id.clone() else {
                let _ = self
                    .core
                    .state_tx
                    .send_replace(AiModelRuntimeState::Unloaded);
                self.core
                    .send_status_if_changed(LocalTranslationStatus::ModelUnset);
                return LocalTranslationStatus::ModelUnset;
            };
            if find_catalog_entry(selected_id.as_str()).is_none() {
                let _ = self
                    .core
                    .state_tx
                    .send_replace(AiModelRuntimeState::Unloaded);
                self.core
                    .send_status_if_changed(LocalTranslationStatus::ModelFileMissing);
                return LocalTranslationStatus::ModelFileMissing;
            }
            let my_gen = self.core.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
            let _ = self
                .core
                .state_tx
                .send_replace(AiModelRuntimeState::Loading(selected_id));
            self.core
                .send_status_if_changed(LocalTranslationStatus::Loading);
            (my_gen, cfg)
        };

        let core = Arc::clone(&self.core);
        self.core.runtime.spawn(async move {
            core.run_lazy_load(my_gen, cfg).await;
        });
        LocalTranslationStatus::Loading
    }
}

impl LocalTranslator for SwappableLocalTranslator {
    fn is_build_supported(&self) -> bool {
        self.core.is_supported()
    }

    fn is_model_loaded(&self) -> bool {
        self.core.loaded.read().is_some()
    }

    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let backend = self.core.loaded.read().as_ref().map(|(_, b)| Arc::clone(b));
        Box::pin(async move {
            let Some(translator) = backend else {
                return Err(SmolStr::new_static("no translation model loaded"));
            };
            translator.translate_batch(target_language, items).await
        })
    }
}
