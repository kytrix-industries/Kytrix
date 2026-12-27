use std::fmt;

use smol_str::SmolStr;

use crate::{locale::Locale, template::StaticTemplate};

#[derive(Clone, Copy, Debug)]
pub struct StaticEntry {
    pub key: &'static str,
    pub template: StaticTemplate,
}

const _: () = assert!(std::mem::size_of::<StaticEntry>() <= 40);

#[inline]
pub const fn hash_key(key: &str, seed: u64) -> u64 {
    let bytes = key.as_bytes();
    let len = bytes.len();
    let mut h = seed ^ ((len as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let mut i = 0usize;
    while i + 8 <= len {
        let chunk = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        h = (h ^ chunk).wrapping_mul(0x517c_c1b7_2722_0a95);
        h = h.rotate_left(27);
        i += 8;
    }
    if i + 4 <= len {
        let chunk = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as u64;
        h = (h ^ chunk).wrapping_mul(0x517c_c1b7_2722_0a95);
        i += 4;
    }
    while i < len {
        h = (h ^ (bytes[i] as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
        i += 1;
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

#[inline]
pub const fn mph_slot(h: u64, disp: u32, len: usize) -> usize {
    let x =
        (h ^ (disp as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0xff51_afd7_ed55_8ccd);
    let mixed = x ^ (x >> 32);
    (((mixed as u128) * (len as u128)) >> 64) as usize
}

const fn bytes_lt(a: &[u8], b: &[u8]) -> bool {
    let min_len = if a.len() < b.len() { a.len() } else { b.len() };
    let mut i = 0usize;
    while i < min_len {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
        i += 1;
    }
    a.len() < b.len()
}

const fn is_strictly_sorted(entries: &[StaticEntry]) -> bool {
    let mut i = 1usize;
    while i < entries.len() {
        if !bytes_lt(entries[i - 1].key.as_bytes(), entries[i].key.as_bytes()) {
            return false;
        }
        i += 1;
    }
    true
}

#[derive(Debug)]
enum CatalogBackend {
    Sorted {
        tables: [&'static [StaticEntry]; 2],
    },
    Mph {
        seed: u64,
        displacements: &'static [u32],
        keys: &'static [&'static str],
        templates: [&'static [StaticTemplate]; 2],
    },
}

impl CatalogBackend {
    #[inline]
    fn find(&self, locale: Locale, key: &str) -> Option<&'static StaticTemplate> {
        match self {
            Self::Sorted { tables } => {
                let entries = tables[locale.index()];
                entries
                    .binary_search_by_key(&key, |entry| entry.key)
                    .ok()
                    .map(|idx| &entries[idx].template)
            }
            Self::Mph {
                seed,
                displacements,
                keys,
                templates,
            } => {
                if keys.is_empty() {
                    return None;
                }
                let h = hash_key(key, *seed);
                let bucket = (h as usize) & (displacements.len() - 1);
                let slot = mph_slot(h, displacements[bucket], keys.len());
                if keys[slot] == key {
                    Some(&templates[locale.index()][slot])
                } else {
                    None
                }
            }
        }
    }

    fn keys(&self, locale: Locale) -> Vec<SmolStr> {
        match self {
            Self::Sorted { tables } => tables[locale.index()]
                .iter()
                .map(|entry| SmolStr::new_static(entry.key))
                .collect(),
            Self::Mph { keys, .. } => {
                let mut out: Vec<SmolStr> =
                    keys.iter().map(|key| SmolStr::new_static(key)).collect();
                out.sort();
                out
            }
        }
    }
}

#[derive(Debug)]
pub struct I18n {
    backend: CatalogBackend,
}

impl I18n {
    pub const fn from_static(en: &'static [StaticEntry], zh_cn: &'static [StaticEntry]) -> Self {
        assert!(is_strictly_sorted(en), "en static catalog must be sorted");
        assert!(
            is_strictly_sorted(zh_cn),
            "zh-CN static catalog must be sorted"
        );
        Self {
            backend: CatalogBackend::Sorted {
                tables: [en, zh_cn],
            },
        }
    }

    pub const fn from_mph(
        seed: u64,
        displacements: &'static [u32],
        keys: &'static [&'static str],
        en: &'static [StaticTemplate],
        zh_cn: &'static [StaticTemplate],
    ) -> Self {
        assert!(
            keys.len() == en.len() && keys.len() == zh_cn.len(),
            "mph tables must have identical lengths"
        );
        assert!(
            keys.is_empty() || displacements.len().is_power_of_two(),
            "mph displacements length must be a power of two"
        );
        Self {
            backend: CatalogBackend::Mph {
                seed,
                displacements,
                keys,
                templates: [en, zh_cn],
            },
        }
    }

    #[inline]
    pub fn try_text(&self, locale: Locale, key: &str) -> Option<SmolStr> {
        self.backend
            .find(locale, key)
            .map(StaticTemplate::render_static)
    }

    #[inline]
    pub fn text(&self, locale: Locale, key: &str) -> SmolStr {
        self.try_text(locale, key)
            .unwrap_or_else(|| SmolStr::new(key))
    }

    #[inline]
    pub fn try_format(
        &self,
        locale: Locale,
        key: &str,
        args: &[(&str, &dyn fmt::Display)],
    ) -> Option<SmolStr> {
        self.backend.find(locale, key).map(|tpl| tpl.render(args))
    }

    #[inline]
    pub fn format(&self, locale: Locale, key: &str, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        self.try_format(locale, key, args)
            .unwrap_or_else(|| SmolStr::new(key))
    }

    pub fn keys(&self, locale: Locale) -> Vec<SmolStr> {
        self.backend.keys(locale)
    }

    pub fn placeholders(&self, locale: Locale, key: &str) -> Option<Vec<SmolStr>> {
        self.backend
            .find(locale, key)
            .map(StaticTemplate::param_names)
    }
}
