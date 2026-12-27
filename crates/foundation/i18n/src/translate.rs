use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use smol_str::SmolStr;

use crate::{catalog::I18n, locale::Locale};

#[derive(Debug)]
struct TranslateInner {
    catalog: Arc<I18n>,
    active: AtomicU8,
}

#[derive(Clone, Debug)]
pub struct Translate {
    inner: Arc<TranslateInner>,
}

const _: () = assert!(std::mem::size_of::<Translate>() == std::mem::size_of::<usize>());

impl Translate {
    pub fn new(catalog: Arc<I18n>, initial: Locale) -> Self {
        Self {
            inner: Arc::new(TranslateInner {
                catalog,
                active: AtomicU8::new(initial as u8),
            }),
        }
    }

    #[inline]
    pub fn locale(&self) -> Locale {
        Locale::from_u8(self.inner.active.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn set_locale(&self, locale: Locale) -> bool {
        let prev = self.inner.active.swap(locale as u8, Ordering::Relaxed);
        prev != locale as u8
    }

    #[inline]
    pub fn catalog(&self) -> &Arc<I18n> {
        &self.inner.catalog
    }

    #[inline]
    pub fn try_text(&self, key: &str) -> Option<SmolStr> {
        self.inner.catalog.try_text(self.locale(), key)
    }

    #[inline]
    pub fn text(&self, key: &str) -> SmolStr {
        self.inner.catalog.text(self.locale(), key)
    }

    #[inline]
    pub fn try_format(&self, key: &str, args: &[(&str, &dyn fmt::Display)]) -> Option<SmolStr> {
        self.inner.catalog.try_format(self.locale(), key, args)
    }

    #[inline]
    pub fn format(&self, key: &str, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        self.inner.catalog.format(self.locale(), key, args)
    }
}

#[macro_export]
macro_rules! t {
    ($translate:expr, $key:expr $(,)?) => {
        $translate.text($key)
    };
    ($translate:expr, $key:expr, $($name:ident $(= $value:expr)?),+ $(,)?) => {{
        let args: &[(&str, &dyn ::std::fmt::Display)] = &[
            $(
                (stringify!($name), $crate::__t_arg!($name $(= $value)?)),
            )+
        ];
        $translate.format($key, args)
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __t_arg {
    ($name:ident = $value:expr) => {
        &$value
    };
    ($name:ident) => {
        &$name
    };
}
