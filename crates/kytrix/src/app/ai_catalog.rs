use std::{
    fs,
    path::{Path, PathBuf},
};

use config::schema::AppConfig;
use smallvec::SmallVec;
use smol_str::SmolStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AiModelCatalogEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub filename: &'static str,
    pub size_bytes: u64,
    #[cfg(not(ai_translation))]
    pub hugging_face_url: &'static str,
    #[cfg(not(ai_translation))]
    pub model_scope_url: &'static str,
}

#[cfg(not(ai_translation))]
const FALLBACK_MODELS: [AiModelCatalogEntry; 8] = [
    AiModelCatalogEntry {
        id: "hy_mt2_1_8b_q4_k_m",
        display_name: "HY-MT2-1.8B-Q4_K_M",
        filename: "HY-MT2-1.8B-Q4_K_M.gguf",
        size_bytes: 1_133_080_448,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q4_K_M.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_1_8b_q6_k",
        display_name: "HY-MT2-1.8B-Q6_K",
        filename: "HY-MT2-1.8B-Q6_K.gguf",
        size_bytes: 1_474_785_120,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q6_K.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_1_8b_q8_0",
        display_name: "HY-MT2-1.8B-Q8_0",
        filename: "HY-MT2-1.8B-Q8_0.gguf",
        size_bytes: 1_908_528_192,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q8_0.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_1_8b_2bit",
        display_name: "HY-MT2-1.8B-2Bit",
        filename: "HY-MT2-1.8B-2Bit.gguf",
        size_bytes: 600_534_880,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-2Bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_1_8b_1_25bit",
        display_name: "HY-MT2-1.8B-1.25Bit",
        filename: "HY-MT2-1.8B-1.25Bit.gguf",
        size_bytes: 461_860_800,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF/resolve/main/Hy-MT2-1.8B-1.25Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-1.25bit-GGUF/resolve/master/Hy-MT2-1.8B-1.25Bit.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_7b_q4_k_m",
        display_name: "HY-MT2-7B-Q4_K_M",
        filename: "HY-MT2-7B-Q4_K_M.gguf",
        size_bytes: 4_624_648_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q4_K_M.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_7b_q6_k",
        display_name: "HY-MT2-7B-Q6_K",
        filename: "HY-MT2-7B-Q6_K.gguf",
        size_bytes: 6_164_482_720,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q6_K.gguf",
    },
    AiModelCatalogEntry {
        id: "hy_mt2_7b_q8_0",
        display_name: "HY-MT2-7B-Q8_0",
        filename: "HY-MT2-7B-Q8_0.gguf",
        size_bytes: 7_981_928_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q8_0.gguf",
    },
];

pub fn catalog_entries() -> SmallVec<[AiModelCatalogEntry; 8]> {
    #[cfg(ai_translation)]
    {
        local_ai::catalog::all_models()
            .iter()
            .map(|spec| AiModelCatalogEntry {
                id: spec.id,
                display_name: spec.display_name,
                filename: spec.filename,
                size_bytes: spec.size_bytes,
            })
            .collect()
    }
    #[cfg(not(ai_translation))]
    {
        SmallVec::from_slice(&FALLBACK_MODELS)
    }
}

pub fn find_catalog_entry(id: &str) -> Option<AiModelCatalogEntry> {
    #[cfg(ai_translation)]
    {
        local_ai::catalog::model_by_id(id).map(|spec| AiModelCatalogEntry {
            id: spec.id,
            display_name: spec.display_name,
            filename: spec.filename,
            size_bytes: spec.size_bytes,
        })
    }
    #[cfg(not(ai_translation))]
    {
        FALLBACK_MODELS.iter().copied().find(|entry| entry.id == id)
    }
}

pub fn effective_models_dir(cfg: &AppConfig) -> PathBuf {
    cfg.translation
        .model_directory
        .clone()
        .unwrap_or_else(config::paths::default_models_dir)
}

pub fn model_file_path(dir: &Path, entry: &AiModelCatalogEntry) -> PathBuf {
    #[cfg(ai_translation)]
    {
        if let Some(spec) = local_ai::catalog::model_by_id(entry.id) {
            return local_ai::catalog::model_path(dir, spec);
        }
    }
    dir.join(entry.filename)
}

pub fn is_model_file_installed(dir: &Path, entry: &AiModelCatalogEntry) -> bool {
    #[cfg(ai_translation)]
    {
        if let Some(spec) = local_ai::catalog::model_by_id(entry.id) {
            return local_ai::catalog::is_model_installed(dir, spec);
        }
    }
    let Ok(meta) = fs::metadata(dir.join(entry.filename)) else {
        return false;
    };
    meta.is_file() && meta.len() == entry.size_bytes
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfiguredModelResolution {
    Unset,
    Missing {
        model_id: SmolStr,
        expected_path: PathBuf,
    },
    Installed {
        model_id: SmolStr,
        path: PathBuf,
    },
}

pub fn resolve_configured_model_blocking(cfg: &AppConfig) -> ConfiguredModelResolution {
    let Some(model_id) = cfg.translation.selected_model_id.as_ref() else {
        return ConfiguredModelResolution::Unset;
    };
    let dir = effective_models_dir(cfg);
    let Some(entry) = find_catalog_entry(model_id.as_str()) else {
        return ConfiguredModelResolution::Missing {
            model_id: model_id.clone(),
            expected_path: dir.join(model_id.as_str()),
        };
    };
    let path = model_file_path(&dir, &entry);
    if is_model_file_installed(&dir, &entry) {
        ConfiguredModelResolution::Installed {
            model_id: model_id.clone(),
            path,
        }
    } else {
        ConfiguredModelResolution::Missing {
            model_id: model_id.clone(),
            expected_path: path,
        }
    }
}
