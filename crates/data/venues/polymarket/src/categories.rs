use market_model::{error::MarketError, prediction::PredictionCategory};
use smol_str::{SmolStr, format_smolstr};

use crate::{gamma::GammaTagDto, http_client::WireId};

pub struct CategorySpec {
    pub key: &'static str,
    pub label: &'static str,
    pub tag_id: &'static str,
    pub tag_id_num: u64,
}

const CATEGORIES: [CategorySpec; 8] = [
    CategorySpec {
        key: "politics",
        label: "Politics",
        tag_id: "2",
        tag_id_num: 2,
    },
    CategorySpec {
        key: "sports",
        label: "Sports",
        tag_id: "1",
        tag_id_num: 1,
    },
    CategorySpec {
        key: "crypto",
        label: "Crypto",
        tag_id: "21",
        tag_id_num: 21,
    },
    CategorySpec {
        key: "finance",
        label: "Finance",
        tag_id: "120",
        tag_id_num: 120,
    },
    CategorySpec {
        key: "economy",
        label: "Economy",
        tag_id: "100328",
        tag_id_num: 100_328,
    },
    CategorySpec {
        key: "tech",
        label: "Tech",
        tag_id: "1401",
        tag_id_num: 1_401,
    },
    CategorySpec {
        key: "culture",
        label: "Culture",
        tag_id: "596",
        tag_id_num: 596,
    },
    CategorySpec {
        key: "world",
        label: "World",
        tag_id: "101970",
        tag_id_num: 101_970,
    },
];

pub fn all_categories() -> Vec<PredictionCategory> {
    CATEGORIES
        .iter()
        .map(|spec| PredictionCategory {
            key: SmolStr::new_static(spec.key),
            label: SmolStr::new_static(spec.label),
        })
        .collect()
}

pub fn other_category() -> PredictionCategory {
    PredictionCategory {
        key: SmolStr::new_static("other"),
        label: SmolStr::new_static("Other"),
    }
}

pub fn resolve_category_filter(
    raw: Option<&str>,
) -> Result<Option<&'static CategorySpec>, MarketError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(None);
    }
    CATEGORIES
        .iter()
        .find(|spec| spec.key.eq_ignore_ascii_case(trimmed) || spec.tag_id == trimmed)
        .map(Some)
        .ok_or_else(|| MarketError::InvalidRequest {
            reason: format_smolstr!("unsupported polymarket category `{trimmed}`"),
        })
}

pub fn classify_tags(tags: &[GammaTagDto]) -> PredictionCategory {
    for tag in tags {
        match tag.id.as_ref() {
            Some(WireId::Int(num)) => {
                if let Some(spec) = CATEGORIES.iter().find(|spec| spec.tag_id_num == *num) {
                    return PredictionCategory {
                        key: SmolStr::new_static(spec.key),
                        label: SmolStr::new_static(spec.label),
                    };
                }
            }
            Some(WireId::Str(raw_id)) => {
                let id_str = raw_id.trim();
                if let Some(spec) = CATEGORIES.iter().find(|spec| spec.tag_id == id_str) {
                    return PredictionCategory {
                        key: SmolStr::new_static(spec.key),
                        label: SmolStr::new_static(spec.label),
                    };
                }
            }
            None => {}
        }
        if let Some(slug) = tag.slug.as_deref().map(str::trim)
            && let Some(spec) = CATEGORIES
                .iter()
                .find(|spec| spec.key.eq_ignore_ascii_case(slug))
        {
            return PredictionCategory {
                key: SmolStr::new_static(spec.key),
                label: SmolStr::new_static(spec.label),
            };
        }
    }
    other_category()
}
