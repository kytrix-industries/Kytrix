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
    ModelNotLoaded,
    Loading,
    Ready,
}

impl LocalTranslationStatus {
    pub const fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

pub trait LocalTranslationService: LocalTranslator {
    fn status(&self) -> LocalTranslationStatus;
    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus>;
}
