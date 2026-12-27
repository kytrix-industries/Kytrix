use std::{path::PathBuf, sync::Arc, time::Duration};

use data_core::{
    download::BoxFuture,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use parking_lot::RwLock;
use smol_str::SmolStr;
use thiserror::Error;
use tokio::{runtime::Handle, sync::watch};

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
    #[error("local AI model unload timed out after 35s")]
    UnloadTimeout,
    #[error("local AI load error: {reason}")]
    LoadFailed { reason: SmolStr },
}

const fn initial_unloaded_status() -> LocalTranslationStatus {
    if cfg!(ai_translation) {
        LocalTranslationStatus::ModelNotLoaded
    } else {
        LocalTranslationStatus::Unavailable
    }
}

pub struct SwappableLocalTranslator {
    runtime: Handle,
    inner: RwLock<Option<(SmolStr, Arc<dyn LocalTranslator>)>>,
    state_tx: watch::Sender<AiModelRuntimeState>,
    status_tx: watch::Sender<LocalTranslationStatus>,
}

impl SwappableLocalTranslator {
    pub fn new(runtime: Handle) -> Arc<Self> {
        let (state_tx, _) = watch::channel(AiModelRuntimeState::Unloaded);
        let (status_tx, _) = watch::channel(initial_unloaded_status());
        Arc::new(Self {
            runtime,
            inner: RwLock::new(None),
            state_tx,
            status_tx,
        })
    }

    pub fn is_build_supported() -> bool {
        cfg!(ai_translation)
    }

    pub fn state(&self) -> AiModelRuntimeState {
        self.state_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<AiModelRuntimeState> {
        self.state_tx.subscribe()
    }

    pub fn set_custom_backend(&self, model_id: SmolStr, backend: Arc<dyn LocalTranslator>) {
        *self.inner.write() = Some((model_id.clone(), backend));
        let _ = self
            .state_tx
            .send_replace(AiModelRuntimeState::Loaded(model_id));
        let _ = self.status_tx.send_replace(LocalTranslationStatus::Ready);
    }

    pub fn loaded_model_id(&self) -> Option<SmolStr> {
        self.inner.read().as_ref().map(|(id, _)| id.clone())
    }

    pub async fn load_model(&self, model_id: SmolStr, path: PathBuf) -> Result<(), AiRuntimeError> {
        let _ = self
            .state_tx
            .send_replace(AiModelRuntimeState::Loading(model_id.clone()));
        let _ = self.status_tx.send_replace(LocalTranslationStatus::Loading);
        #[cfg(ai_translation)]
        {
            let engine = match local_ai::engine::LlamaEngine::load(
                path,
                local_ai::engine::LlamaModelConfig::default(),
            )
            .await
            {
                Ok(engine) => engine,
                Err(err) => {
                    let reason = SmolStr::new(err.to_string());
                    let _ = self.state_tx.send_replace(AiModelRuntimeState::Failed {
                        model_id,
                        reason: reason.clone(),
                    });
                    let next_status = if self.inner.read().is_some() {
                        LocalTranslationStatus::Ready
                    } else {
                        LocalTranslationStatus::ModelNotLoaded
                    };
                    let _ = self.status_tx.send_replace(next_status);
                    return Err(AiRuntimeError::LoadFailed { reason });
                }
            };
            let loaded: Arc<dyn LocalTranslator> =
                Arc::new(local_ai::translator::HyMt2Translator::new(engine));
            *self.inner.write() = Some((model_id.clone(), loaded));
            let _ = self
                .state_tx
                .send_replace(AiModelRuntimeState::Loaded(model_id));
            let _ = self.status_tx.send_replace(LocalTranslationStatus::Ready);
            Ok(())
        }
        #[cfg(not(ai_translation))]
        {
            let _ = path;
            let _ = self.state_tx.send_replace(AiModelRuntimeState::Failed {
                model_id,
                reason: SmolStr::new_static("local AI disabled"),
            });
            let _ = self
                .status_tx
                .send_replace(LocalTranslationStatus::Unavailable);
            Err(AiRuntimeError::Unavailable)
        }
    }

    pub async fn unload_with_timeout(&self) -> Result<(), AiRuntimeError> {
        let taken = self.inner.write().take();
        let _ = self.state_tx.send_replace(AiModelRuntimeState::Unloaded);
        let _ = self.status_tx.send_replace(initial_unloaded_status());
        if let Some((_, backend)) = taken {
            let drop_task = self.runtime.spawn_blocking(move || drop(backend));
            tokio::time::timeout(UNLOAD_TIMEOUT, drop_task)
                .await
                .map_err(|_| AiRuntimeError::UnloadTimeout)?
                .map_err(|_| AiRuntimeError::UnloadTimeout)?;
        }
        Ok(())
    }
}

impl LocalTranslationService for SwappableLocalTranslator {
    fn status(&self) -> LocalTranslationStatus {
        *self.status_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }
}

impl LocalTranslator for SwappableLocalTranslator {
    fn is_build_supported(&self) -> bool {
        Self::is_build_supported()
    }

    fn is_model_loaded(&self) -> bool {
        self.inner.read().is_some()
    }

    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let backend = self.inner.read().as_ref().map(|(_, b)| Arc::clone(b));
        Box::pin(async move {
            let Some(translator) = backend else {
                return Err(SmolStr::new_static("no translation model loaded"));
            };
            translator.translate_batch(target_language, items).await
        })
    }
}
