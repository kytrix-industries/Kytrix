use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use ahash::{AHashMap, AHashSet};
use config::schema::{AppConfig, DownloadSite};
use data_core::download::{
    DownloadFailure, DownloadId, DownloadRequest, DownloadStatus, DownloadTask,
};
use i18n::{locale::Locale, translate::Translate};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use tokio::runtime::Handle;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, ProgressBar,
            ProgressBarHandle,
        },
        forms::{SectionCard, SettingRow},
        input::{TextInput, TextInputHandle},
        select::{Select, SelectHandle, SelectOption},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, clamp_f32, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};

use super::modal::{
    ActionQueue, AsyncResult, AsyncResultSender, FocusRegistry, FocusedField, SettingsAction,
    SettingsContext, SettingsEvent, push_action,
};
use crate::app::ai_runtime::{AiModelRuntimeState, SwappableLocalTranslator};
#[cfg(not(ai_translation))]
use crate::app::services::ROUTE_MODEL_DOWNLOAD;

#[derive(Clone, Debug)]
pub enum AiAction {
    EditModelDir(SmolStr),
    CommitModelDir,
    ResetModelDir,
    SetDownloadSite(DownloadSite),
    SelectActiveModel(Option<SmolStr>),
    StartDownload(SmolStr),
    PauseDownload(DownloadId),
    ResumeDownload(DownloadId),
    DeleteModel(SmolStr),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct ModelDiskStatus {
    pub installed: bool,
    pub has_partial: bool,
}

#[derive(Default)]
pub(super) struct AiModelsState {
    pub dir_draft: Option<SmolStr>,
    pub dir_draft_rev: u64,
    pub deleting: AHashSet<SmolStr>,
    pub status_error: Option<SmolStr>,
    pub scanned_dir: Option<PathBuf>,
    pub scan_generation: u64,
    pub disk_statuses: AHashMap<&'static str, ModelDiskStatus>,
    pub disk_status_rev: u64,
}

impl AiModelsState {
    pub(super) fn disk_status(&self, id: &str) -> ModelDiskStatus {
        self.disk_statuses.get(id).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug)]
struct CatalogEntry {
    id: &'static str,
    display_name: &'static str,
    filename: &'static str,
    size_bytes: u64,
    #[cfg(not(ai_translation))]
    hugging_face_url: &'static str,
    #[cfg(not(ai_translation))]
    model_scope_url: &'static str,
}

#[cfg(not(ai_translation))]
const FALLBACK_MODEL_MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;

#[cfg(not(ai_translation))]
const FALLBACK_MODELS: [CatalogEntry; 8] = [
    CatalogEntry {
        id: "hy_mt2_1_8b_q4_k_m",
        display_name: "HY-MT2-1.8B-Q4_K_M",
        filename: "HY-MT2-1.8B-Q4_K_M.gguf",
        size_bytes: 1_133_080_448,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q4_K_M.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_q6_k",
        display_name: "HY-MT2-1.8B-Q6_K",
        filename: "HY-MT2-1.8B-Q6_K.gguf",
        size_bytes: 1_474_785_120,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q6_K.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_q8_0",
        display_name: "HY-MT2-1.8B-Q8_0",
        filename: "HY-MT2-1.8B-Q8_0.gguf",
        size_bytes: 1_908_528_192,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-GGUF/resolve/main/Hy-MT2-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-GGUF/resolve/master/Hy-MT2-Q8_0.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_2bit",
        display_name: "HY-MT2-1.8B-2Bit",
        filename: "HY-MT2-1.8B-2Bit.gguf",
        size_bytes: 600_534_880,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-2Bit-GGUF/resolve/main/Hy-MT2-1.8B-2Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-2bit-GGUF/resolve/master/Hy-MT2-1.8B-2Bit.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_1_8b_1_25bit",
        display_name: "HY-MT2-1.8B-1.25Bit",
        filename: "HY-MT2-1.8B-1.25Bit.gguf",
        size_bytes: 461_860_800,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-1.8B-1.25Bit-GGUF/resolve/main/Hy-MT2-1.8B-1.25Bit.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-1.8B-1.25bit-GGUF/resolve/master/Hy-MT2-1.8B-1.25Bit.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q4_k_m",
        display_name: "HY-MT2-7B-Q4_K_M",
        filename: "HY-MT2-7B-Q4_K_M.gguf",
        size_bytes: 4_624_648_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q4_K_M.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q4_K_M.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q6_k",
        display_name: "HY-MT2-7B-Q6_K",
        filename: "HY-MT2-7B-Q6_K.gguf",
        size_bytes: 6_164_482_720,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q6_K.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q6_K.gguf",
    },
    CatalogEntry {
        id: "hy_mt2_7b_q8_0",
        display_name: "HY-MT2-7B-Q8_0",
        filename: "HY-MT2-7B-Q8_0.gguf",
        size_bytes: 7_981_928_896,
        hugging_face_url: "https://huggingface.co/tencent/Hy-MT2-7B-GGUF/resolve/main/Hy-MT2-7B-Q8_0.gguf",
        model_scope_url: "https://www.modelscope.cn/models/Tencent-Hunyuan/Hy-MT2-7B-GGUF/resolve/master/Hy-MT2-7B-Q8_0.gguf",
    },
];

fn catalog_entries() -> SmallVec<[CatalogEntry; 8]> {
    #[cfg(ai_translation)]
    {
        local_ai::catalog::all_models()
            .iter()
            .map(|spec| CatalogEntry {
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

fn find_catalog_entry(id: &str) -> Option<CatalogEntry> {
    #[cfg(ai_translation)]
    {
        local_ai::catalog::model_by_id(id).map(|spec| CatalogEntry {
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

pub(super) fn effective_models_dir(cfg: &AppConfig) -> PathBuf {
    cfg.translation
        .model_directory
        .clone()
        .unwrap_or_else(config::paths::default_models_dir)
}

fn entry_path(dir: &Path, entry: &CatalogEntry) -> PathBuf {
    #[cfg(ai_translation)]
    {
        if let Some(spec) = local_ai::catalog::model_by_id(entry.id) {
            return local_ai::catalog::model_path(dir, spec);
        }
    }
    dir.join(entry.filename)
}

fn is_entry_installed(dir: &Path, entry: &CatalogEntry) -> bool {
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

fn scan_models_dir_blocking(dir: &Path) -> Vec<(&'static str, ModelDiskStatus)> {
    let entries = catalog_entries();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let dest = entry_path(dir, &entry);
        let installed = is_entry_installed(dir, &entry);
        let has_partial = if installed {
            false
        } else {
            download::partial::partial_path(&dest).is_some_and(|p| p.exists())
        };
        out.push((
            entry.id,
            ModelDiskStatus {
                installed,
                has_partial,
            },
        ));
    }
    out
}

pub(super) fn trigger_disk_scan(
    dir: PathBuf,
    state: &mut AiModelsState,
    runtime: &Handle,
    async_tx: &AsyncResultSender,
) {
    state.scan_generation = state.scan_generation.wrapping_add(1).max(1);
    let generation = state.scan_generation;
    state.scanned_dir = Some(dir.clone());
    let tx = async_tx.clone();
    runtime.spawn_blocking(move || {
        let statuses = scan_models_dir_blocking(&dir);
        tx.send(AsyncResult::AiDiskScanFinished {
            generation,
            dir,
            statuses,
        });
    });
}

fn build_download_request(
    entry: &CatalogEntry,
    site: DownloadSite,
    dir: &Path,
) -> Result<DownloadRequest, SmolStr> {
    #[cfg(ai_translation)]
    {
        let spec = local_ai::catalog::model_by_id(entry.id)
            .ok_or_else(|| SmolStr::new_static("unknown model id"))?;
        local_ai::catalog::download_request_for(spec, site, dir)
            .map_err(|err| SmolStr::new(err.to_string()))
    }
    #[cfg(not(ai_translation))]
    {
        let raw_url = match site {
            DownloadSite::HuggingFace => entry.hugging_face_url,
            DownloadSite::ModelScope => entry.model_scope_url,
        };
        let url = url::Url::parse(raw_url).map_err(|err| SmolStr::new(err.to_string()))?;
        Ok(DownloadRequest {
            id: DownloadId::new_v4(),
            url,
            destination: dir.join(entry.filename),
            route_key: SmolStr::new_static(ROUTE_MODEL_DOWNLOAD),
            expected_size: Some(entry.size_bytes),
            expected_sha256: None,
            max_bytes: FALLBACK_MODEL_MAX_BYTES,
        })
    }
}

pub fn format_model_size(bytes: u64) -> SmolStr {
    const GIB: f64 = 1_073_741_824.0;
    const MIB: f64 = 1_048_576.0;
    if bytes >= 1_073_741_824 {
        format_smolstr!("{:.2} GB", bytes as f64 / GIB)
    } else {
        format_smolstr!("{:.0} MB", bytes as f64 / MIB)
    }
}

fn format_download_failure(failure: DownloadFailure, tr: &Translate) -> SmolStr {
    let reason = match failure {
        DownloadFailure::InvalidDestination => {
            tr.text("settings_ui.ai.download_failed_destination")
        }
        DownloadFailure::Proxy => tr.text("settings_ui.ai.download_failed_route"),
        DownloadFailure::Network => tr.text("settings_ui.ai.download_failed_transport"),
        DownloadFailure::HttpStatus(code) => tr.format(
            "settings_ui.ai.download_failed_status",
            &[("status", &code)],
        ),
        DownloadFailure::Redirect => tr.text("settings_ui.ai.download_failed_redirect"),
        DownloadFailure::RangeRejected => tr.text("settings_ui.ai.download_failed_range"),
        DownloadFailure::TooLarge => tr.text("settings_ui.ai.download_failed_too_large"),
        DownloadFailure::SizeMismatch | DownloadFailure::ChecksumMismatch => {
            tr.text("settings_ui.ai.download_failed_task")
        }
        DownloadFailure::Io => tr.text("settings_ui.ai.download_failed_io"),
        DownloadFailure::Cancelled => tr.text("settings_ui.ai.download_failed_cancelled"),
        DownloadFailure::DuplicateId => tr.text("settings_ui.ai.download_failed_task"),
    };
    tr.format("settings_ui.ai.download_failed", &[("reason", &reason)])
}

fn remove_file_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(super) fn apply_action(
    action: AiAction,
    state: &mut AiModelsState,
    ctx: &SettingsContext<'_>,
    async_tx: &AsyncResultSender,
    events: &mut Vec<SettingsEvent>,
) -> Result<(), SmolStr> {
    let cfg = ctx.services.config.current();
    match action {
        AiAction::EditModelDir(value) => {
            state.dir_draft = Some(value);
            state.dir_draft_rev = state.dir_draft_rev.wrapping_add(1);
            state.status_error = None;
            Ok(())
        }
        AiAction::CommitModelDir => {
            let Some(raw) = state.dir_draft.take() else {
                return Ok(());
            };
            state.dir_draft_rev = state.dir_draft_rev.wrapping_add(1);
            let trimmed = raw.trim();
            let default_dir = config::paths::default_models_dir();
            let next_opt = if trimmed.is_empty() || Path::new(trimmed) == default_dir.as_path() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
            let next_dir = next_opt.clone().unwrap_or(default_dir);
            ctx.services
                .config
                .update(|c| {
                    c.translation.model_directory = next_opt;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);

            state.scan_generation = state.scan_generation.wrapping_add(1).max(1);
            let generation = state.scan_generation;
            state.scanned_dir = Some(next_dir.clone());
            let selected_id = cfg.translation.selected_model_id.clone();
            let config = Arc::clone(&ctx.services.config);
            let translator = Arc::clone(&ctx.services.ai_translator);
            let runtime = ctx.services.runtime.clone();
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let scan_dir = next_dir.clone();
                let statuses = runtime
                    .spawn_blocking(move || scan_models_dir_blocking(&scan_dir))
                    .await
                    .unwrap_or_default();
                let still_installed = selected_id.as_deref().is_some_and(|id| {
                    statuses
                        .iter()
                        .any(|(entry_id, st)| *entry_id == id && st.installed)
                });
                if selected_id.is_some() && !still_installed {
                    let _ = config.update(|c| {
                        c.translation.selected_model_id = None;
                        Ok(())
                    });
                    let _ = translator.unload_with_timeout().await;
                }
                tx.send(AsyncResult::AiDiskScanFinished {
                    generation,
                    dir: next_dir,
                    statuses,
                });
            });
            Ok(())
        }
        AiAction::ResetModelDir => {
            state.dir_draft = None;
            state.dir_draft_rev = state.dir_draft_rev.wrapping_add(1);
            ctx.services
                .config
                .update(|c| {
                    c.translation.model_directory = None;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            state.scanned_dir = None;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        AiAction::SetDownloadSite(site) => {
            ctx.services
                .config
                .update(|c| {
                    c.translation.download_site = site;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);
            Ok(())
        }
        AiAction::SelectActiveModel(selection) => {
            state.status_error = None;
            let dir = effective_models_dir(&cfg);
            let load_target = match &selection {
                Some(id) => {
                    let Some(entry) = find_catalog_entry(id.as_str()) else {
                        return Ok(());
                    };
                    if !state.disk_status(entry.id).installed {
                        return Ok(());
                    }
                    Some((id.clone(), entry_path(&dir, &entry)))
                }
                None => None,
            };
            ctx.services
                .config
                .update(|c| {
                    c.translation.selected_model_id = selection;
                    Ok(())
                })
                .map_err(|err| SmolStr::new(err.to_string()))?;
            events.push(SettingsEvent::ConfigChanged);

            let translator = Arc::clone(&ctx.services.ai_translator);
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                let res = match load_target {
                    Some((id, path)) => translator.load_model(id, path).await,
                    None => translator.unload_with_timeout().await,
                };
                tx.send(AsyncResult::ModelLoadFinished {
                    error: res.err().map(|e| SmolStr::new(e.to_string())),
                });
            });
            Ok(())
        }
        AiAction::StartDownload(model_id) => {
            let Some(entry) = find_catalog_entry(model_id.as_str()) else {
                return Ok(());
            };
            state.status_error = None;
            let dir = effective_models_dir(&cfg);
            let dest = entry_path(&dir, &entry);
            let existing_failed = ctx
                .downloads
                .iter()
                .find(|t| t.destination == dest && matches!(t.status, DownloadStatus::Failed(_)))
                .map(|t| t.id);
            let req = match build_download_request(&entry, cfg.translation.download_site, &dir) {
                Ok(r) => r,
                Err(err) => {
                    state.status_error = Some(err);
                    return Ok(());
                }
            };
            let downloads = Arc::clone(&ctx.services.downloads);
            let runtime = ctx.services.runtime.clone();
            let tx = async_tx.clone();
            ctx.services.runtime.spawn(async move {
                if let Some(old_id) = existing_failed {
                    downloads.delete(old_id).await;
                }
                let mkdir_dir = dir;
                let mkdir_res = runtime
                    .spawn_blocking(move || fs::create_dir_all(mkdir_dir))
                    .await;
                let outcome: Result<(), SmolStr> = match mkdir_res {
                    Ok(Ok(())) => downloads
                        .enqueue(req)
                        .await
                        .map_err(|err| SmolStr::new(err.to_string())),
                    Ok(Err(err)) => Err(SmolStr::new(err.to_string())),
                    Err(err) => Err(SmolStr::new(err.to_string())),
                };
                tx.send(AsyncResult::ModelDownloadEnqueued {
                    error: outcome.err(),
                });
            });
            Ok(())
        }
        AiAction::PauseDownload(id) => {
            let downloads = Arc::clone(&ctx.services.downloads);
            ctx.services.runtime.spawn(async move {
                downloads.pause(id).await;
            });
            Ok(())
        }
        AiAction::ResumeDownload(id) => {
            let downloads = Arc::clone(&ctx.services.downloads);
            ctx.services.runtime.spawn(async move {
                downloads.resume(id).await;
            });
            Ok(())
        }
        AiAction::DeleteModel(model_id) => {
            if state.deleting.contains(&model_id) {
                return Ok(());
            }
            let Some(entry) = find_catalog_entry(model_id.as_str()) else {
                return Ok(());
            };
            state.status_error = None;
            state.deleting.insert(model_id.clone());

            let dir = effective_models_dir(&cfg);
            let dest = entry_path(&dir, &entry);
            let part = download::partial::partial_path(&dest);
            let active_task_id = ctx
                .downloads
                .iter()
                .find(|t| t.destination == dest)
                .map(|t| t.id);

            let was_selected =
                cfg.translation.selected_model_id.as_deref() == Some(model_id.as_str());
            let was_loaded =
                ctx.services.ai_translator.loaded_model_id().as_deref() == Some(model_id.as_str());

            if was_selected {
                ctx.services
                    .config
                    .update(|c| {
                        c.translation.selected_model_id = None;
                        Ok(())
                    })
                    .map_err(|err| SmolStr::new(err.to_string()))?;
                events.push(SettingsEvent::ConfigChanged);
            }

            let translator = Arc::clone(&ctx.services.ai_translator);
            let downloads = Arc::clone(&ctx.services.downloads);
            let runtime = ctx.services.runtime.clone();
            let tx = async_tx.clone();
            let needs_unload = was_selected || was_loaded;
            ctx.services.runtime.spawn(async move {
                if needs_unload && let Err(err) = translator.unload_with_timeout().await {
                    tx.send(AsyncResult::ModelDeleted {
                        model_id,
                        error: Some(SmolStr::new(err.to_string())),
                    });
                    return;
                }
                if let Some(task_id) = active_task_id {
                    downloads.delete(task_id).await;
                }
                let remove_res = runtime
                    .spawn_blocking(move || -> io::Result<()> {
                        remove_file_if_exists(&dest)?;
                        if let Some(part_path) = part {
                            remove_file_if_exists(&part_path)?;
                        }
                        Ok(())
                    })
                    .await;
                let error = match remove_res {
                    Ok(Ok(())) => None,
                    Ok(Err(err)) => Some(SmolStr::new(err.to_string())),
                    Err(err) => Some(SmolStr::new(err.to_string())),
                };
                tx.send(AsyncResult::ModelDeleted { model_id, error });
            });
            Ok(())
        }
    }
}

enum RowDisplayMode {
    Deleting,
    Downloading {
        task_id: DownloadId,
        label_node: NodeId,
        progress_bar: ProgressBarHandle,
        last_label: SmolStr,
        last_pct: u8,
    },
    Pausing,
    Paused {
        task_id: DownloadId,
        label_node: NodeId,
        progress_bar: ProgressBarHandle,
        last_label: SmolStr,
        last_pct: u8,
    },
    Failed(DownloadFailure),
    Installed {
        runtime_tag: u8,
        is_selected: bool,
    },
    NotDownloaded {
        has_partial: bool,
    },
}

struct AiModelRowHandles {
    entry: CatalogEntry,
    active_badge_node: NodeId,
    active_badge_visible: bool,
    status_col: NodeId,
    btn_col: NodeId,
    mode: RowDisplayMode,
    had_active_task: bool,
}

pub(super) struct AiModelsView {
    parent: NodeId,
    banner_insert_idx: usize,
    supported: bool,
    actions: ActionQueue,
    error_banner: Option<AlertBannerHandle>,
    last_error: Option<SmolStr>,
    dir_input: TextInputHandle,
    last_dir_display: SmolStr,
    commit_btn: ButtonHandle,
    last_commit_disabled: bool,
    reset_btn: ButtonHandle,
    last_reset_disabled: bool,
    site_select: SelectHandle,
    last_site: DownloadSite,
    runtime_badge_wrap: NodeId,
    runtime_badge: BadgeHandle,
    last_runtime_tag: u8,
    active_model_select: SelectHandle,
    active_model_ids: Rc<RefCell<Vec<SmolStr>>>,
    last_installed_mask: u64,
    last_selected_model_id: Option<SmolStr>,
    rows: SmallVec<[AiModelRowHandles; 8]>,
    last_cfg: Arc<AppConfig>,
    last_dir: PathBuf,
    last_downloads_gen: u64,
    last_ai_state_gen: u64,
    last_disk_status_rev: u64,
    last_dir_draft_rev: u64,
    last_ai_rev: u64,
}

impl AiModelsView {
    pub(super) fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        cfg: &Arc<AppConfig>,
        state: &mut AiModelsState,
        ctx: &SettingsContext<'_>,
        async_tx: &AsyncResultSender,
        ai_rev: u64,
    ) {
        let dir = effective_models_dir(cfg);
        if state.scanned_dir.as_ref() != Some(&dir) {
            trigger_disk_scan(dir.clone(), state, &ctx.services.runtime, async_tx);
        }

        let unchanged = Arc::ptr_eq(&self.last_cfg, cfg)
            && self.last_downloads_gen == ctx.downloads_gen
            && self.last_ai_state_gen == ctx.ai_state_gen
            && self.last_disk_status_rev == state.disk_status_rev
            && self.last_dir_draft_rev == state.dir_draft_rev
            && self.last_ai_rev == ai_rev
            && self.last_dir == dir;
        if unchanged {
            return;
        }

        let tr = ctx.tr;
        let locale = tr.locale();

        if self.last_error != state.status_error {
            match (&mut self.error_banner, &state.status_error) {
                (Some(banner), Some(err)) => {
                    banner.set_content(window, AlertTone::Danger, err.clone(), None, theme);
                }
                (None, Some(err)) => {
                    let mut ui_ctx = UiContext::new(window, Arc::clone(theme));
                    let banner = AlertBanner::new(err.clone(), AlertTone::Danger)
                        .mount(&mut ui_ctx, self.parent);
                    let _ =
                        window.reorder_child(self.parent, banner.root(), self.banner_insert_idx);
                    self.error_banner = Some(banner);
                }
                (Some(banner), None) => {
                    window.remove_node(banner.root());
                    self.error_banner = None;
                }
                (None, None) => {}
            }
            self.last_error = state.status_error.clone();
        }

        let dir_display = state
            .dir_draft
            .clone()
            .unwrap_or_else(|| SmolStr::new(dir.to_string_lossy().as_ref()));
        if self.last_dir_display != dir_display {
            if self.dir_input.value(window) != dir_display.as_str() {
                let _ = self
                    .dir_input
                    .set_value(window, dir_display.as_str(), false);
            }
            self.last_dir_display = dir_display;
        }

        let commit_disabled = state.dir_draft.is_none();
        if self.last_commit_disabled != commit_disabled {
            let _ = self.commit_btn.set_disabled(window, commit_disabled, theme);
            self.last_commit_disabled = commit_disabled;
        }

        let reset_disabled = cfg.translation.model_directory.is_none() && state.dir_draft.is_none();
        if self.last_reset_disabled != reset_disabled {
            let _ = self.reset_btn.set_disabled(window, reset_disabled, theme);
            self.last_reset_disabled = reset_disabled;
        }

        if self.last_site != cfg.translation.download_site {
            let idx = match cfg.translation.download_site {
                DownloadSite::HuggingFace => 0,
                DownloadSite::ModelScope => 1,
            };
            self.site_select.set_selected(window, Some(idx), theme);
            self.last_site = cfg.translation.download_site;
        }

        let runtime_tag = global_runtime_tag(ctx.ai_state);
        if self.last_runtime_tag != runtime_tag {
            if let Some((text, tone)) = runtime_badge_spec(ctx.ai_state, locale) {
                self.runtime_badge.set_content(window, text, tone, theme);
                let _ = window.set_layout_style(self.runtime_badge_wrap, LayoutStyle::default());
            } else {
                let _ = window.set_layout_style(
                    self.runtime_badge_wrap,
                    LayoutStyle::default().display_none(),
                );
            }
            self.last_runtime_tag = runtime_tag;
        }

        let installed_mask = compute_installed_mask(&self.rows, state);
        let selected_id = cfg.translation.selected_model_id.as_deref();
        if self.last_installed_mask != installed_mask {
            let (options, ids, selected_idx) =
                build_active_model_select_options(&self.rows, state, selected_id, locale);
            let is_empty = ids.is_empty();
            *self.active_model_ids.borrow_mut() = ids;
            self.active_model_select
                .set_options(window, options, selected_idx, theme);
            self.active_model_select
                .set_disabled(window, is_empty || !self.supported, theme);
            self.last_installed_mask = installed_mask;
            self.last_selected_model_id = cfg.translation.selected_model_id.clone();
        } else if self.last_selected_model_id.as_deref() != selected_id {
            let selected_idx = if installed_mask == 0 {
                None
            } else {
                let ids = self.active_model_ids.borrow();
                Some(
                    selected_id
                        .and_then(|sid| ids.iter().position(|id| id.as_str() == sid))
                        .map_or(0, |pos| pos + 1),
                )
            };
            self.active_model_select
                .set_selected(window, selected_idx, theme);
            self.last_selected_model_id = cfg.translation.selected_model_id.clone();
        }

        let mut need_rescan = false;
        for row in &mut self.rows {
            let dest = entry_path(&dir, &row.entry);
            let task = ctx.downloads.iter().find(|t| t.destination == dest);
            let active_now = task.is_some_and(|t| !matches!(t.status, DownloadStatus::Completed));
            if row.had_active_task && !active_now {
                need_rescan = true;
            }
            row.had_active_task = active_now;

            let is_selected = selected_id == Some(row.entry.id);
            if row.active_badge_visible != is_selected {
                let lay = if is_selected {
                    LayoutStyle::default()
                } else {
                    LayoutStyle::default().display_none()
                };
                let _ = window.set_layout_style(row.active_badge_node, lay);
                row.active_badge_visible = is_selected;
            }

            let disk = state.disk_status(row.entry.id);
            let is_deleting = state.deleting.contains(row.entry.id);

            patch_model_row(
                window,
                theme,
                row,
                ModelRowInput {
                    task,
                    installed: disk.installed,
                    has_partial: disk.has_partial,
                    is_deleting,
                    is_selected,
                    supported: self.supported,
                },
                ctx,
                &self.actions,
            );
        }

        if need_rescan {
            trigger_disk_scan(dir.clone(), state, &ctx.services.runtime, async_tx);
        }

        self.last_cfg = Arc::clone(cfg);
        self.last_dir = dir;
        self.last_downloads_gen = ctx.downloads_gen;
        self.last_ai_state_gen = ctx.ai_state_gen;
        self.last_disk_status_rev = state.disk_status_rev;
        self.last_dir_draft_rev = state.dir_draft_rev;
        self.last_ai_rev = ai_rev;
    }
}

pub(super) struct AiModelsMount<'a> {
    pub cfg: &'a Arc<AppConfig>,
    pub state: &'a mut AiModelsState,
    pub ctx: &'a SettingsContext<'a>,
    pub focus: &'a mut FocusRegistry,
    pub actions: &'a ActionQueue,
    pub async_tx: &'a AsyncResultSender,
    pub ai_rev: u64,
}

pub(super) fn mount_ai_models(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    args: AiModelsMount<'_>,
) -> AiModelsView {
    let AiModelsMount {
        cfg,
        state,
        ctx,
        focus,
        actions,
        async_tx,
        ai_rev,
    } = args;
    let tr = ctx.tr;
    let locale = tr.locale();
    let sp = ui.theme.spacing;
    let supported = SwappableLocalTranslator::is_build_supported();
    let banner_insert_idx = if supported {
        0
    } else {
        AlertBanner::new(
            tr.text("prediction_selector.translate_tooltip_unavailable"),
            AlertTone::Info,
        )
        .mount(ui, parent);
        1
    };

    let error_banner = state
        .status_error
        .as_ref()
        .map(|err| AlertBanner::new(err.clone(), AlertTone::Danger).mount(ui, parent));

    let dir = effective_models_dir(cfg);
    if state.scanned_dir.as_ref() != Some(&dir) {
        trigger_disk_scan(dir.clone(), state, &ctx.services.runtime, async_tx);
    }

    let dir_display = state
        .dir_draft
        .clone()
        .unwrap_or_else(|| SmolStr::new(dir.to_string_lossy().as_ref()));
    let entries = catalog_entries();

    let cfg_card = SectionCard::new()
        .title(tr.text("settings_ui.ai.translation.title"))
        .mount(ui, parent);

    let dir_header = ui.mount_box(
        cfg_card,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );
    ui.mount_text(
        dir_header,
        tr.text("settings_ui.ai.model_directory"),
        TextRole::ControlLabel,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    ui.mount_text(
        dir_header,
        tr.text("settings_ui.ai.model_directory_description"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default(),
    );

    let dir_row = ui.mount_box(
        cfg_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let dir_input_wrap = ui.mount_box(
        dir_row,
        LayoutStyle::default().row().flex_grow(1.0),
        VisualStyle::default(),
    );
    let dir_change_actions = Rc::clone(actions);
    let dir_submit_actions = Rc::clone(actions);
    let dir_input = TextInput::new(dir_display.clone())
        .placeholder(SmolStr::new(
            config::paths::default_models_dir()
                .to_string_lossy()
                .as_ref(),
        ))
        .size(ControlSize::Sm)
        .focused(focus.is_focused(FocusedField::ModelDir))
        .mount_with(
            ui,
            dir_input_wrap,
            move |next| {
                push_action(
                    &dir_change_actions,
                    SettingsAction::FocusField(FocusedField::ModelDir),
                );
                push_action(
                    &dir_change_actions,
                    SettingsAction::Ai(AiAction::EditModelDir(next)),
                );
            },
            move |_| {
                push_action(
                    &dir_submit_actions,
                    SettingsAction::Ai(AiAction::CommitModelDir),
                );
            },
        );
    let dir_text_node = dir_input.text_node();
    let dir_focus_actions = Rc::clone(actions);
    ui.window
        .on_event(dir_text_node, EventPhase::Target, move |ev, _| {
            match ev.event {
                RoutedEvent::FocusIn => {
                    push_action(
                        &dir_focus_actions,
                        SettingsAction::FocusField(FocusedField::ModelDir),
                    );
                }
                RoutedEvent::FocusOut => {
                    push_action(
                        &dir_focus_actions,
                        SettingsAction::BlurField(FocusedField::ModelDir),
                    );
                }
                _ => {}
            }
            Propagation::Continue
        });
    let dir_click_actions = Rc::clone(actions);
    ui.window
        .on_event(dir_input.root(), EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                push_action(
                    &dir_click_actions,
                    SettingsAction::FocusField(FocusedField::ModelDir),
                );
            }
            Propagation::Continue
        });
    focus.register(FocusedField::ModelDir, dir_text_node);

    let commit_disabled = state.dir_draft.is_none();
    let commit_actions = actions.clone();
    let commit_btn = Button::new(tr.text("common.confirm"))
        .tone(ButtonTone::Default)
        .size(ControlSize::Sm)
        .disabled(commit_disabled)
        .mount_with(ui, dir_row, move || {
            push_action(
                &commit_actions,
                SettingsAction::Ai(AiAction::CommitModelDir),
            );
        });
    let reset_label = match locale {
        Locale::En => SmolStr::new_static("Default"),
        Locale::ZhCn => SmolStr::new_static("默认"),
    };
    let reset_disabled = cfg.translation.model_directory.is_none() && state.dir_draft.is_none();
    let reset_actions = actions.clone();
    let reset_btn = Button::new(reset_label)
        .tone(ButtonTone::Ghost)
        .size(ControlSize::Sm)
        .disabled(reset_disabled)
        .mount_with(ui, dir_row, move || {
            push_action(&reset_actions, SettingsAction::Ai(AiAction::ResetModelDir));
        });

    Separator::horizontal().mount(ui, cfg_card);

    let (_, site_slot) = SettingRow::new(tr.text("settings_ui.ai.download_site"))
        .description(tr.text("settings_ui.ai.download_site_description"))
        .mount(ui, cfg_card);
    let site_selected = match cfg.translation.download_site {
        DownloadSite::HuggingFace => 0,
        DownloadSite::ModelScope => 1,
    };
    let site_actions = actions.clone();
    let site_select = Select::new(
        vec![
            SelectOption::new(
                "huggingface",
                tr.text("settings_ui.ai.download_site_huggingface"),
            ),
            SelectOption::new(
                "modelscope",
                tr.text("settings_ui.ai.download_site_modelscope"),
            ),
        ],
        Some(site_selected),
    )
    .size(ControlSize::Sm)
    .width(px(200.0))
    .mount_with(ui, site_slot, move |idx| {
        let next = if idx == 0 {
            DownloadSite::HuggingFace
        } else {
            DownloadSite::ModelScope
        };
        push_action(
            &site_actions,
            SettingsAction::Ai(AiAction::SetDownloadSite(next)),
        );
    });

    Separator::horizontal().mount(ui, cfg_card);

    let (_, active_slot) = SettingRow::new(tr.text("settings_ui.ai.model_in_use"))
        .description(tr.text("settings_ui.ai.model_in_use_description"))
        .mount(ui, cfg_card);

    let runtime_tag = global_runtime_tag(ctx.ai_state);
    let init_badge_spec = runtime_badge_spec(ctx.ai_state, locale);
    let runtime_badge_wrap = ui.mount_box(
        active_slot,
        if init_badge_spec.is_some() {
            LayoutStyle::default()
        } else {
            LayoutStyle::default().display_none()
        },
        VisualStyle::default(),
    );
    let (init_badge_text, init_badge_tone) =
        init_badge_spec.unwrap_or((SmolStr::new_static(""), BadgeTone::Neutral));
    let runtime_badge = Badge::new(init_badge_text)
        .tone(init_badge_tone)
        .mount(ui, runtime_badge_wrap);

    let selected_id = cfg.translation.selected_model_id.as_deref();
    let (init_options, init_ids, init_sel_idx) =
        build_active_model_select_options_entries(&entries, state, selected_id, locale);
    let init_empty = init_ids.is_empty();
    let active_model_ids = Rc::new(RefCell::new(init_ids));
    let ids_for_cb = Rc::clone(&active_model_ids);
    let select_actions = actions.clone();
    let active_model_select = Select::new(init_options, init_sel_idx)
        .placeholder(tr.text("settings_ui.ai.no_downloaded_models"))
        .size(ControlSize::Sm)
        .width(px(200.0))
        .popup_min_width(px(260.0))
        .disabled(init_empty || !supported)
        .mount_with(ui, active_slot, move |idx| {
            let next = if idx == 0 {
                None
            } else {
                ids_for_cb.borrow().get(idx - 1).cloned()
            };
            push_action(
                &select_actions,
                SettingsAction::Ai(AiAction::SelectActiveModel(next)),
            );
        });

    let table_card = SectionCard::new()
        .title(tr.text("settings_ui.ai.models"))
        .mount(ui, parent);

    let hdr = ui.mount_box(
        table_card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xxs))
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.model_name"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().flex_grow(1.0),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.size"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(68.0)),
    );
    ui.mount_text(
        hdr,
        tr.text("settings_ui.ai.status"),
        TextRole::Meta,
        ui.theme.palette.text_muted,
        LayoutStyle::default().width(px(160.0)),
    );
    ui.mount_box(
        hdr,
        LayoutStyle::default().width(px(124.0)),
        VisualStyle::default(),
    );

    let mut rows = SmallVec::with_capacity(entries.len());
    for entry in entries {
        Separator::horizontal().mount(ui, table_card);
        let dest = entry_path(&dir, &entry);
        let task = ctx.downloads.iter().find(|t| t.destination == dest);
        let disk = state.disk_status(entry.id);
        let is_deleting = state.deleting.contains(entry.id);
        let is_selected = selected_id == Some(entry.id);

        rows.push(mount_model_row(
            ui,
            table_card,
            entry,
            ModelRowInput {
                task,
                installed: disk.installed,
                has_partial: disk.has_partial,
                is_deleting,
                is_selected,
                supported,
            },
            ctx,
            actions,
        ));
    }

    let last_installed_mask = compute_installed_mask(&rows, state);

    AiModelsView {
        parent,
        banner_insert_idx,
        supported,
        actions: Rc::clone(actions),
        error_banner,
        last_error: state.status_error.clone(),
        dir_input,
        last_dir_display: dir_display,
        commit_btn,
        last_commit_disabled: commit_disabled,
        reset_btn,
        last_reset_disabled: reset_disabled,
        site_select,
        last_site: cfg.translation.download_site,
        runtime_badge_wrap,
        runtime_badge,
        last_runtime_tag: runtime_tag,
        active_model_select,
        active_model_ids,
        last_installed_mask,
        last_selected_model_id: cfg.translation.selected_model_id.clone(),
        rows,
        last_cfg: Arc::clone(cfg),
        last_dir: dir,
        last_downloads_gen: ctx.downloads_gen,
        last_ai_state_gen: ctx.ai_state_gen,
        last_disk_status_rev: state.disk_status_rev,
        last_dir_draft_rev: state.dir_draft_rev,
        last_ai_rev: ai_rev,
    }
}

fn global_runtime_tag(ai_state: &AiModelRuntimeState) -> u8 {
    match ai_state {
        AiModelRuntimeState::Unloaded => 0,
        AiModelRuntimeState::Loading(_) => 1,
        AiModelRuntimeState::Loaded(_) => 2,
        AiModelRuntimeState::Failed { .. } => 3,
    }
}

fn row_runtime_tag(ai_state: &AiModelRuntimeState, model_id: &str) -> u8 {
    match ai_state {
        AiModelRuntimeState::Loaded(id) if id == model_id => 1,
        AiModelRuntimeState::Loading(id) if id == model_id => 2,
        AiModelRuntimeState::Failed { model_id: id, .. } if id == model_id => 3,
        _ => 0,
    }
}

fn runtime_badge_spec(
    ai_state: &AiModelRuntimeState,
    locale: Locale,
) -> Option<(SmolStr, BadgeTone)> {
    match ai_state {
        AiModelRuntimeState::Unloaded => None,
        AiModelRuntimeState::Loading(_) => Some((
            match locale {
                Locale::En => SmolStr::new_static("Loading"),
                Locale::ZhCn => SmolStr::new_static("加载中"),
            },
            BadgeTone::Info,
        )),
        AiModelRuntimeState::Loaded(_) => Some((
            match locale {
                Locale::En => SmolStr::new_static("Loaded"),
                Locale::ZhCn => SmolStr::new_static("已加载"),
            },
            BadgeTone::Success,
        )),
        AiModelRuntimeState::Failed { .. } => Some((
            match locale {
                Locale::En => SmolStr::new_static("Load failed"),
                Locale::ZhCn => SmolStr::new_static("加载失败"),
            },
            BadgeTone::Danger,
        )),
    }
}

fn compute_installed_mask(rows: &[AiModelRowHandles], state: &AiModelsState) -> u64 {
    let mut mask = 0u64;
    for (idx, row) in rows.iter().enumerate() {
        if idx < 64 && state.disk_status(row.entry.id).installed {
            mask |= 1u64 << idx;
        }
    }
    mask
}

fn build_active_model_select_options(
    rows: &[AiModelRowHandles],
    state: &AiModelsState,
    selected_id: Option<&str>,
    locale: Locale,
) -> (Vec<SelectOption>, Vec<SmolStr>, Option<usize>) {
    let entries: SmallVec<[CatalogEntry; 8]> = rows.iter().map(|r| r.entry).collect();
    build_active_model_select_options_entries(&entries, state, selected_id, locale)
}

fn build_active_model_select_options_entries(
    entries: &[CatalogEntry],
    state: &AiModelsState,
    selected_id: Option<&str>,
    locale: Locale,
) -> (Vec<SelectOption>, Vec<SmolStr>, Option<usize>) {
    let mut installed_entries: SmallVec<[CatalogEntry; 8]> = SmallVec::new();
    for &entry in entries {
        if state.disk_status(entry.id).installed {
            installed_entries.push(entry);
        }
    }
    if installed_entries.is_empty() {
        return (Vec::new(), Vec::new(), None);
    }
    let none_label = match locale {
        Locale::En => SmolStr::new_static("Disabled"),
        Locale::ZhCn => SmolStr::new_static("未启用"),
    };
    let mut options = Vec::with_capacity(installed_entries.len() + 1);
    options.push(SelectOption::new("none", none_label));
    let mut model_ids = Vec::with_capacity(installed_entries.len());
    let mut selected_idx = 0usize;
    for (idx, entry) in installed_entries.iter().enumerate() {
        if selected_id == Some(entry.id) {
            selected_idx = idx + 1;
        }
        model_ids.push(SmolStr::new_static(entry.id));
        options.push(
            SelectOption::new(entry.id, entry.display_name)
                .meta(format_model_size(entry.size_bytes)),
        );
    }
    (options, model_ids, Some(selected_idx))
}

struct ModelRowInput<'a> {
    task: Option<&'a DownloadTask>,
    installed: bool,
    has_partial: bool,
    is_deleting: bool,
    is_selected: bool,
    supported: bool,
}

fn mount_model_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    entry: CatalogEntry,
    input: ModelRowInput<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> AiModelRowHandles {
    let tr = ctx.tr;
    let sp = ui.theme.spacing;
    let row = ui.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .padding(LogicalEdges::xy(sp.sm, sp.xs))
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );

    let name_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .align_center()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    ui.mount_text(
        name_col,
        SmolStr::new_static(entry.display_name),
        TextRole::Body,
        ui.theme.palette.text_primary,
        LayoutStyle::default(),
    );
    let active_tag = match tr.locale() {
        Locale::En => SmolStr::new_static("Active"),
        Locale::ZhCn => SmolStr::new_static("使用中"),
    };
    let active_badge_node = ui.mount_box(
        name_col,
        if input.is_selected {
            LayoutStyle::default()
        } else {
            LayoutStyle::default().display_none()
        },
        VisualStyle::default(),
    );
    Badge::new(active_tag)
        .tone(BadgeTone::Accent)
        .mount(ui, active_badge_node);

    ui.mount_text(
        row,
        format_model_size(entry.size_bytes),
        TextRole::Numeric,
        ui.theme.palette.text_secondary,
        LayoutStyle::default().width(px(68.0)).flex_shrink(0.0),
    );

    let status_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .column()
            .width(px(160.0))
            .flex_shrink(0.0)
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );

    let btn_col = ui.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .width(px(124.0))
            .flex_shrink(0.0)
            .justify_end()
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let had_active_task = input
        .task
        .is_some_and(|t| !matches!(t.status, DownloadStatus::Completed));
    let mode = mount_row_dynamic_slots(ui, &entry, status_col, btn_col, &input, ctx, actions);

    AiModelRowHandles {
        entry,
        active_badge_node,
        active_badge_visible: input.is_selected,
        status_col,
        btn_col,
        mode,
        had_active_task,
    }
}

fn patch_model_row(
    window: &mut Window,
    theme: &Arc<Theme>,
    row: &mut AiModelRowHandles,
    input: ModelRowInput<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) {
    let tr = ctx.tr;
    if !input.is_deleting
        && let Some(t) = input.task
        && !matches!(t.status, DownloadStatus::Completed)
    {
        let total = t.total_bytes.unwrap_or(row.entry.size_bytes).max(1);
        let pct = ((t.downloaded_bytes.saturating_mul(100)) / total).min(100) as u8;
        let frac = clamp_f32(t.downloaded_bytes as f32 / total as f32, 0.0, 1.0);
        match (&mut row.mode, t.status) {
            (
                RowDisplayMode::Downloading {
                    task_id,
                    label_node,
                    progress_bar,
                    last_label,
                    last_pct,
                },
                DownloadStatus::Downloading,
            ) if *task_id == t.id => {
                let speed = format_smolstr!("{:.1} MB/s", t.mb_per_second().max(0.0));
                let label = tr.format(
                    "settings_ui.ai.downloading_progress",
                    &[("speed", &speed), ("percent", &pct)],
                );
                if label != *last_label {
                    let _ = window.set_text_paint_only(*label_node, label.clone());
                    *last_label = label;
                }
                if pct != *last_pct {
                    let _ = progress_bar.set_value(window, frac);
                    *last_pct = pct;
                }
                return;
            }
            (
                RowDisplayMode::Paused {
                    task_id,
                    label_node,
                    progress_bar,
                    last_label,
                    last_pct,
                },
                DownloadStatus::Paused,
            ) if *task_id == t.id => {
                let label = tr.format("settings_ui.ai.paused_progress", &[("percent", &pct)]);
                if label != *last_label {
                    let _ = window.set_text_paint_only(*label_node, label.clone());
                    *last_label = label;
                }
                if pct != *last_pct {
                    let _ = progress_bar.set_value(window, frac);
                    *last_pct = pct;
                }
                return;
            }
            (RowDisplayMode::Pausing, DownloadStatus::Pausing)
            | (RowDisplayMode::Deleting, DownloadStatus::Deleting) => {
                return;
            }
            (RowDisplayMode::Failed(prev_fail), DownloadStatus::Failed(next_fail))
                if *prev_fail == next_fail =>
            {
                return;
            }
            _ => {}
        }
    } else if input.is_deleting {
        if matches!(row.mode, RowDisplayMode::Deleting) {
            return;
        }
    } else if input.installed {
        let rt_tag = row_runtime_tag(ctx.ai_state, row.entry.id);
        if matches!(
            row.mode,
            RowDisplayMode::Installed {
                runtime_tag,
                is_selected,
            } if runtime_tag == rt_tag && is_selected == input.is_selected
        ) {
            return;
        }
    } else if matches!(
        row.mode,
        RowDisplayMode::NotDownloaded { has_partial } if has_partial == input.has_partial
    ) {
        return;
    }

    window.clear_children(row.status_col);
    window.clear_children(row.btn_col);
    let mut ui = UiContext::new(window, Arc::clone(theme));
    row.mode = mount_row_dynamic_slots(
        &mut ui,
        &row.entry,
        row.status_col,
        row.btn_col,
        &input,
        ctx,
        actions,
    );
}

fn mount_row_dynamic_slots(
    ui: &mut UiContext<'_>,
    entry: &CatalogEntry,
    status_col: NodeId,
    btn_col: NodeId,
    input: &ModelRowInput<'_>,
    ctx: &SettingsContext<'_>,
    actions: &ActionQueue,
) -> RowDisplayMode {
    let ModelRowInput {
        task,
        installed,
        has_partial,
        is_deleting,
        is_selected,
        supported,
    } = *input;
    let tr = ctx.tr;

    if is_deleting {
        Badge::new(tr.text("settings_ui.ai.deleting"))
            .tone(BadgeTone::Warning)
            .mount(ui, status_col);
        return RowDisplayMode::Deleting;
    }

    if let Some(t) = task
        && !matches!(t.status, DownloadStatus::Completed)
    {
        let total = t.total_bytes.unwrap_or(entry.size_bytes).max(1);
        let pct = ((t.downloaded_bytes.saturating_mul(100)) / total).min(100) as u8;
        let frac = clamp_f32(t.downloaded_bytes as f32 / total as f32, 0.0, 1.0);
        match t.status {
            DownloadStatus::Downloading => {
                let speed = format_smolstr!("{:.1} MB/s", t.mb_per_second().max(0.0));
                let label = tr.format(
                    "settings_ui.ai.downloading_progress",
                    &[("speed", &speed), ("percent", &pct)],
                );
                let mut label_style = ui.theme.text_style(TextRole::Meta, ui.theme.palette.info);
                label_style = label_style
                    .tabular()
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1));
                let label_node = ui.mount_text_styled(
                    status_col,
                    label.clone(),
                    label_style,
                    LayoutStyle::default().width_percent(1.0),
                );
                let progress_bar = ProgressBar::new(frac)
                    .height(px(3.0))
                    .tone(BadgeTone::Info)
                    .mount(ui, status_col);

                let task_id = t.id;
                let pause_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.pause"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &pause_actions,
                            SettingsAction::Ai(AiAction::PauseDownload(task_id)),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
                return RowDisplayMode::Downloading {
                    task_id: t.id,
                    label_node,
                    progress_bar,
                    last_label: label,
                    last_pct: pct,
                };
            }
            DownloadStatus::Pausing => {
                Badge::new(tr.text("settings_ui.ai.pausing"))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);
                return RowDisplayMode::Pausing;
            }
            DownloadStatus::Paused => {
                let label = tr.format("settings_ui.ai.paused_progress", &[("percent", &pct)]);
                let mut label_style = ui
                    .theme
                    .text_style(TextRole::Meta, ui.theme.palette.warning);
                label_style = label_style
                    .tabular()
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1));
                let label_node = ui.mount_text_styled(
                    status_col,
                    label.clone(),
                    label_style,
                    LayoutStyle::default().width_percent(1.0),
                );
                let progress_bar = ProgressBar::new(frac)
                    .height(px(3.0))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);

                let task_id = t.id;
                let resume_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.resume"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &resume_actions,
                            SettingsAction::Ai(AiAction::ResumeDownload(task_id)),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
                return RowDisplayMode::Paused {
                    task_id: t.id,
                    label_node,
                    progress_bar,
                    last_label: label,
                    last_pct: pct,
                };
            }
            DownloadStatus::Deleting => {
                Badge::new(tr.text("settings_ui.ai.deleting"))
                    .tone(BadgeTone::Warning)
                    .mount(ui, status_col);
                return RowDisplayMode::Deleting;
            }
            DownloadStatus::Failed(failure) => {
                ui.mount_text(
                    status_col,
                    format_download_failure(failure, tr),
                    TextRole::Meta,
                    ui.theme.palette.danger,
                    LayoutStyle::default(),
                );
                let retry_id = SmolStr::new_static(entry.id);
                let retry_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.retry"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &retry_actions,
                            SettingsAction::Ai(AiAction::StartDownload(retry_id.clone())),
                        );
                    });

                let del_id = SmolStr::new_static(entry.id);
                let del_actions = actions.clone();
                Button::new(tr.text("settings_ui.ai.delete"))
                    .tone(ButtonTone::Danger)
                    .size(ControlSize::Xs)
                    .mount_with(ui, btn_col, move || {
                        push_action(
                            &del_actions,
                            SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                        );
                    });
                return RowDisplayMode::Failed(failure);
            }
            DownloadStatus::Completed => {}
        }
    }

    if installed {
        let rt_tag = row_runtime_tag(ctx.ai_state, entry.id);
        let (badge_text, tone) = match rt_tag {
            1 => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Loaded"),
                    Locale::ZhCn => SmolStr::new_static("已加载"),
                },
                BadgeTone::Success,
            ),
            2 => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Loading"),
                    Locale::ZhCn => SmolStr::new_static("加载中"),
                },
                BadgeTone::Info,
            ),
            3 => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Load failed"),
                    Locale::ZhCn => SmolStr::new_static("加载失败"),
                },
                BadgeTone::Danger,
            ),
            _ => (
                match tr.locale() {
                    Locale::En => SmolStr::new_static("Installed"),
                    Locale::ZhCn => SmolStr::new_static("已下载"),
                },
                BadgeTone::Success,
            ),
        };
        Badge::new(badge_text).tone(tone).mount(ui, status_col);

        if !is_selected && supported {
            let use_label = match tr.locale() {
                Locale::En => SmolStr::new_static("Use"),
                Locale::ZhCn => SmolStr::new_static("使用"),
            };
            let use_id = SmolStr::new_static(entry.id);
            let use_actions = actions.clone();
            Button::new(use_label)
                .tone(ButtonTone::Default)
                .size(ControlSize::Xs)
                .mount_with(ui, btn_col, move || {
                    push_action(
                        &use_actions,
                        SettingsAction::Ai(AiAction::SelectActiveModel(Some(use_id.clone()))),
                    );
                });
        }

        let del_id = SmolStr::new_static(entry.id);
        let del_actions = actions.clone();
        Button::new(tr.text("settings_ui.ai.delete"))
            .tone(ButtonTone::Danger)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Trash)
            .mount_with(ui, btn_col, move || {
                push_action(
                    &del_actions,
                    SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                );
            });
        RowDisplayMode::Installed {
            runtime_tag: rt_tag,
            is_selected,
        }
    } else {
        let status_label = if has_partial {
            match tr.locale() {
                Locale::En => SmolStr::new_static("Partial download"),
                Locale::ZhCn => SmolStr::new_static("部分已下载"),
            }
        } else {
            match tr.locale() {
                Locale::En => SmolStr::new_static("Not downloaded"),
                Locale::ZhCn => SmolStr::new_static("未下载"),
            }
        };
        ui.mount_text(
            status_col,
            status_label,
            TextRole::Meta,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let dl_id = SmolStr::new_static(entry.id);
        let dl_actions = actions.clone();
        Button::new(tr.text("settings_ui.ai.download"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .disabled(!supported)
            .mount_with(ui, btn_col, move || {
                push_action(
                    &dl_actions,
                    SettingsAction::Ai(AiAction::StartDownload(dl_id.clone())),
                );
            });

        if has_partial {
            let del_id = SmolStr::new_static(entry.id);
            let del_actions = actions.clone();
            Button::new(tr.text("settings_ui.ai.delete"))
                .tone(ButtonTone::Danger)
                .size(ControlSize::Xs)
                .mount_with(ui, btn_col, move || {
                    push_action(
                        &del_actions,
                        SettingsAction::Ai(AiAction::DeleteModel(del_id.clone())),
                    );
                });
        }
        RowDisplayMode::NotDownloaded { has_partial }
    }
}
