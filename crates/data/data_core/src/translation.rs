use smol_str::SmolStr;
use tokio::sync::watch;

use crate::download::BoxFuture;

pub trait LocalTranslator: Send + Sync {
    fn is_build_supported(&self) -> bool {
        true
    }

    fn is_model_loaded(&self) -> bool {
        true
    }

    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>>;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LocalTranslationStatus {
    #[default]
    Unavailable,
    ModelUnset,
    ModelFileMissing,
    Standby,
    Loading,
    Ready,
    Failed,
}

impl LocalTranslationStatus {
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }

    pub const fn is_loading(self) -> bool {
        matches!(self, Self::Loading)
    }

    pub const fn can_auto_load(self) -> bool {
        matches!(self, Self::Standby)
    }
}

pub trait LocalTranslationService: LocalTranslator {
    fn status(&self) -> LocalTranslationStatus;
    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus>;
    fn ensure_model_loaded(&self) -> LocalTranslationStatus;
}
