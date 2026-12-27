use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum I18nError {
    #[error("unclosed placeholder in template for key `{key}`")]
    UnclosedPlaceholder { key: SmolStr },
    #[error("empty placeholder name in template for key `{key}`")]
    EmptyPlaceholder { key: SmolStr },
    #[error("invalid placeholder name `{name}` in template for key `{key}`")]
    InvalidPlaceholder { key: SmolStr, name: SmolStr },
}
