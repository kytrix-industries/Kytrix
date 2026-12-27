use std::sync::{Arc, LazyLock};

use i18n::catalog::I18n;

include!(concat!(env!("OUT_DIR"), "/embedded_locales.rs"));

pub const EMBEDDED_CATALOG: I18n = I18n::from_mph(
    MPH_SEED,
    MPH_DISPLACEMENTS,
    KEYS,
    EN_TEMPLATES,
    ZH_CN_TEMPLATES,
);

static EMBEDDED: LazyLock<Arc<I18n>> = LazyLock::new(|| {
    Arc::new(I18n::from_mph(
        MPH_SEED,
        MPH_DISPLACEMENTS,
        KEYS,
        EN_TEMPLATES,
        ZH_CN_TEMPLATES,
    ))
});

pub const fn embedded_ref() -> &'static I18n {
    &EMBEDDED_CATALOG
}

pub fn embedded() -> Arc<I18n> {
    Arc::clone(&EMBEDDED)
}
