use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use config::{
    hub::ConfigHub,
    secret::{InMemorySecretStore, SecretStore},
};
use data_core::{
    download::BoxFuture,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::sync::{Notify, watch};

use crate::app::{
    ai_catalog::{find_catalog_entry, model_file_path},
    ai_runtime::{AiModelRuntimeState, AiRuntimeError, SwappableLocalTranslator, TestModelLoader},
};

const SMALLEST_MODEL_ID: &str = "hy_mt2_1_8b_1_25bit";

struct TrackedBackend {
    active_backends: Arc<AtomicUsize>,
}

impl TrackedBackend {
    fn new(active_backends: Arc<AtomicUsize>, max_concurrent: &AtomicUsize) -> Self {
        let now = active_backends.fetch_add(1, Ordering::AcqRel) + 1;
        max_concurrent.fetch_max(now, Ordering::AcqRel);
        Self { active_backends }
    }
}

impl Drop for TrackedBackend {
    fn drop(&mut self) {
        self.active_backends.fetch_sub(1, Ordering::AcqRel);
    }
}

impl LocalTranslator for TrackedBackend {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let target = target_language.to_owned();
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(id, text)| (id, format!("[{target}] {text}")))
                .collect())
        })
    }
}

fn build_test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn create_config_hub(
    tmp: &TempDir,
    model_dir: Option<PathBuf>,
    selected_model_id: Option<&str>,
) -> Arc<ConfigHub> {
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let cfg_path = tmp.path().join("config.json");
    let (hub, _) = ConfigHub::open_at(cfg_path, secrets).expect("open config hub");
    hub.update(|cfg| {
        cfg.translation.model_directory = model_dir;
        cfg.translation.selected_model_id = selected_model_id.map(SmolStr::new);
        Ok(())
    })
    .expect("seed translation config");
    Arc::new(hub)
}

fn install_sized_model_file(dir: &Path, model_id: &str) -> PathBuf {
    let entry = find_catalog_entry(model_id).expect("catalog entry");
    let path = model_file_path(dir, &entry);
    let file = File::create(&path).expect("create fake model file");
    file.set_len(entry.size_bytes)
        .expect("set fake model file length");
    path
}

async fn wait_for_status(
    rx: &mut watch::Receiver<LocalTranslationStatus>,
    target: LocalTranslationStatus,
) {
    if *rx.borrow_and_update() == target {
        return;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            rx.changed().await.expect("status channel open");
            if *rx.borrow_and_update() == target {
                break;
            }
        }
    })
    .await
    .expect("timed out waiting for translation status");
}

#[test]
fn boot_with_configured_model_stays_standby_with_zero_loads() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let models_dir = tmp.path().join("models");
        std::fs::create_dir_all(&models_dir).expect("mkdir models");
        install_sized_model_file(&models_dir, SMALLEST_MODEL_ID);

        let config = create_config_hub(&tmp, Some(models_dir), Some(SMALLEST_MODEL_ID));
        let load_calls = Arc::new(AtomicUsize::new(0));
        let load_calls_cb = Arc::clone(&load_calls);
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));
        let loader: TestModelLoader = Arc::new(move |_, _| {
            load_calls_cb.fetch_add(1, Ordering::AcqRel);
            let a = Arc::clone(&active);
            let m = Arc::clone(&max_conc);
            Box::pin(
                async move { Ok(Arc::new(TrackedBackend::new(a, &m)) as Arc<dyn LocalTranslator>) },
            )
        });

        let translator = SwappableLocalTranslator::new_for_test(handle, config, Some(loader), true);

        assert_eq!(translator.status(), LocalTranslationStatus::Standby);
        assert_eq!(translator.state(), AiModelRuntimeState::Unloaded);
        assert!(!translator.is_model_loaded());

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(translator.status(), LocalTranslationStatus::Standby);
        assert_eq!(translator.state(), AiModelRuntimeState::Unloaded);
        assert_eq!(load_calls.load(Ordering::Acquire), 0);
    });
}

#[test]
fn concurrent_ensure_model_loaded_coalesces_into_single_load() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let models_dir = tmp.path().join("models");
        std::fs::create_dir_all(&models_dir).expect("mkdir models");
        install_sized_model_file(&models_dir, SMALLEST_MODEL_ID);

        let config = create_config_hub(&tmp, Some(models_dir), Some(SMALLEST_MODEL_ID));
        let load_calls = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));

        let load_calls_cb = Arc::clone(&load_calls);
        let started_cb = Arc::clone(&started);
        let release_cb = Arc::clone(&release);
        let active_cb = Arc::clone(&active);
        let max_conc_cb = Arc::clone(&max_conc);
        let loader: TestModelLoader = Arc::new(move |_, _| {
            load_calls_cb.fetch_add(1, Ordering::AcqRel);
            let started_inner = Arc::clone(&started_cb);
            let release_inner = Arc::clone(&release_cb);
            let a = Arc::clone(&active_cb);
            let m = Arc::clone(&max_conc_cb);
            Box::pin(async move {
                started_inner.notify_one();
                release_inner.notified().await;
                Ok(Arc::new(TrackedBackend::new(a, &m)) as Arc<dyn LocalTranslator>)
            })
        });

        let translator = SwappableLocalTranslator::new_for_test(handle, config, Some(loader), true);
        let mut status_rx = translator.subscribe_status();
        assert_eq!(translator.status(), LocalTranslationStatus::Standby);

        let s1 = translator.ensure_model_loaded();
        let s2 = translator.ensure_model_loaded();
        let s3 = translator.ensure_model_loaded();
        let s4 = translator.ensure_model_loaded();
        assert_eq!(s1, LocalTranslationStatus::Loading);
        assert_eq!(s2, LocalTranslationStatus::Loading);
        assert_eq!(s3, LocalTranslationStatus::Loading);
        assert_eq!(s4, LocalTranslationStatus::Loading);

        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .expect("loader started");
        assert_eq!(load_calls.load(Ordering::Acquire), 1);

        release.notify_one();
        wait_for_status(&mut status_rx, LocalTranslationStatus::Ready).await;

        assert_eq!(load_calls.load(Ordering::Acquire), 1);
        assert_eq!(
            translator.state(),
            AiModelRuntimeState::Loaded(SmolStr::new_static(SMALLEST_MODEL_ID))
        );
        assert_eq!(
            translator.ensure_model_loaded(),
            LocalTranslationStatus::Ready
        );
        assert_eq!(load_calls.load(Ordering::Acquire), 1);
        assert_eq!(max_conc.load(Ordering::Acquire), 1);
    });
}

#[test]
fn switching_models_drops_old_backend_before_loading_new_backend() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let config = create_config_hub(&tmp, None, None);
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));
        let active_cb = Arc::clone(&active);
        let max_conc_cb = Arc::clone(&max_conc);
        let loader: TestModelLoader = Arc::new(move |_, _| {
            let a = Arc::clone(&active_cb);
            let m = Arc::clone(&max_conc_cb);
            Box::pin(
                async move { Ok(Arc::new(TrackedBackend::new(a, &m)) as Arc<dyn LocalTranslator>) },
            )
        });

        let translator = SwappableLocalTranslator::new_for_test(handle, config, Some(loader), true);

        translator
            .load_model(SmolStr::new_static("model-a"), PathBuf::from("a.gguf"))
            .await
            .expect("load a");
        assert_eq!(active.load(Ordering::Acquire), 1);
        assert_eq!(max_conc.load(Ordering::Acquire), 1);

        translator
            .load_model(SmolStr::new_static("model-b"), PathBuf::from("b.gguf"))
            .await
            .expect("load b");
        assert_eq!(active.load(Ordering::Acquire), 1);
        assert!(max_conc.load(Ordering::Acquire) <= 1);
        assert_eq!(translator.loaded_model_id().as_deref(), Some("model-b"));

        translator.unload_with_timeout().await.expect("unload");
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert!(max_conc.load(Ordering::Acquire) <= 1);
    });
}

#[test]
fn overlapping_load_supersedes_earlier_load_and_drops_late_engine() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let config = create_config_hub(&tmp, None, None);
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));
        let a_started = Arc::new(Notify::new());
        let a_release = Arc::new(Notify::new());
        let b_started = Arc::new(AtomicUsize::new(0));

        let active_cb = Arc::clone(&active);
        let max_conc_cb = Arc::clone(&max_conc);
        let a_started_cb = Arc::clone(&a_started);
        let a_release_cb = Arc::clone(&a_release);
        let b_started_cb = Arc::clone(&b_started);
        let loader: TestModelLoader = Arc::new(move |model_id, _| {
            let a = Arc::clone(&active_cb);
            let m = Arc::clone(&max_conc_cb);
            let a_s = Arc::clone(&a_started_cb);
            let a_r = Arc::clone(&a_release_cb);
            let b_s = Arc::clone(&b_started_cb);
            Box::pin(async move {
                if model_id.as_str() == "model-a" {
                    a_s.notify_one();
                    a_r.notified().await;
                } else {
                    b_s.fetch_add(1, Ordering::AcqRel);
                }
                Ok(Arc::new(TrackedBackend::new(a, &m)) as Arc<dyn LocalTranslator>)
            })
        });

        let translator =
            SwappableLocalTranslator::new_for_test(handle.clone(), config, Some(loader), true);

        let t_a_tr = Arc::clone(&translator);
        let task_a = handle.spawn(async move {
            t_a_tr
                .load_model(SmolStr::new_static("model-a"), PathBuf::from("a.gguf"))
                .await
        });

        tokio::time::timeout(Duration::from_secs(5), a_started.notified())
            .await
            .expect("model-a started");

        let t_b_tr = Arc::clone(&translator);
        let task_b = handle.spawn(async move {
            t_b_tr
                .load_model(SmolStr::new_static("model-b"), PathBuf::from("b.gguf"))
                .await
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(b_started.load(Ordering::Acquire), 0);
        assert_eq!(
            translator.state(),
            AiModelRuntimeState::Loading(SmolStr::new_static("model-b"))
        );

        a_release.notify_one();

        let res_a = task_a.await.expect("join a");
        let res_b = task_b.await.expect("join b");
        assert_eq!(res_a, Err(AiRuntimeError::Cancelled));
        assert_eq!(res_b, Ok(()));
        assert_eq!(
            translator.state(),
            AiModelRuntimeState::Loaded(SmolStr::new_static("model-b"))
        );
        assert_eq!(translator.status(), LocalTranslationStatus::Ready);
        assert_eq!(active.load(Ordering::Acquire), 1);
        assert!(max_conc.load(Ordering::Acquire) <= 1);
    });
}

#[test]
fn unload_during_in_flight_load_cancels_installation_and_converges() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let config = create_config_hub(&tmp, None, None);
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));
        let a_started = Arc::new(Notify::new());
        let a_release = Arc::new(Notify::new());

        let active_cb = Arc::clone(&active);
        let max_conc_cb = Arc::clone(&max_conc);
        let a_started_cb = Arc::clone(&a_started);
        let a_release_cb = Arc::clone(&a_release);
        let loader: TestModelLoader = Arc::new(move |_, _| {
            let a = Arc::clone(&active_cb);
            let m = Arc::clone(&max_conc_cb);
            let a_s = Arc::clone(&a_started_cb);
            let a_r = Arc::clone(&a_release_cb);
            Box::pin(async move {
                a_s.notify_one();
                a_r.notified().await;
                Ok(Arc::new(TrackedBackend::new(a, &m)) as Arc<dyn LocalTranslator>)
            })
        });

        let translator =
            SwappableLocalTranslator::new_for_test(handle.clone(), config, Some(loader), true);

        let t_a_tr = Arc::clone(&translator);
        let task_a = handle.spawn(async move {
            t_a_tr
                .load_model(SmolStr::new_static("model-a"), PathBuf::from("a.gguf"))
                .await
        });

        tokio::time::timeout(Duration::from_secs(5), a_started.notified())
            .await
            .expect("load started");

        let t_u_tr = Arc::clone(&translator);
        let task_unload = handle.spawn(async move { t_u_tr.unload_with_timeout().await });

        tokio::time::sleep(Duration::from_millis(30)).await;
        a_release.notify_one();

        let res_a = task_a.await.expect("join a");
        let res_u = task_unload.await.expect("join unload");
        assert_eq!(res_a, Err(AiRuntimeError::Cancelled));
        assert_eq!(res_u, Ok(()));
        assert_eq!(translator.state(), AiModelRuntimeState::Unloaded);
        assert_eq!(translator.loaded_model_id(), None);
        assert_eq!(translator.status(), LocalTranslationStatus::ModelUnset);
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert!(max_conc.load(Ordering::Acquire) <= 1);
    });
}

#[test]
fn missing_or_unknown_model_resolves_to_model_file_missing_off_thread() {
    let rt = build_test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let empty_models_dir = tmp.path().join("empty_models");
        std::fs::create_dir_all(&empty_models_dir).expect("mkdir empty models");

        let load_calls = Arc::new(AtomicUsize::new(0));
        let load_calls_cb = Arc::clone(&load_calls);
        let loader: TestModelLoader = Arc::new(move |_, _| {
            load_calls_cb.fetch_add(1, Ordering::AcqRel);
            Box::pin(async move { Err(SmolStr::new_static("unexpected load")) })
        });

        let cfg_missing = create_config_hub(
            &tmp,
            Some(empty_models_dir.clone()),
            Some(SMALLEST_MODEL_ID),
        );
        let translator_missing = SwappableLocalTranslator::new_for_test(
            handle.clone(),
            cfg_missing,
            Some(Arc::clone(&loader)),
            true,
        );
        let mut rx_missing = translator_missing.subscribe_status();
        wait_for_status(&mut rx_missing, LocalTranslationStatus::ModelFileMissing).await;
        assert_eq!(load_calls.load(Ordering::Acquire), 0);

        let ensure_res = translator_missing.ensure_model_loaded();
        assert_eq!(ensure_res, LocalTranslationStatus::Loading);
        wait_for_status(&mut rx_missing, LocalTranslationStatus::ModelFileMissing).await;
        assert_eq!(translator_missing.state(), AiModelRuntimeState::Unloaded);
        assert_eq!(load_calls.load(Ordering::Acquire), 0);
        drop(translator_missing);

        let tmp_unknown = TempDir::new().expect("tempdir unknown");
        let cfg_unknown = create_config_hub(
            &tmp_unknown,
            Some(empty_models_dir),
            Some("unknown_model_xyz"),
        );
        let translator_unknown =
            SwappableLocalTranslator::new_for_test(handle, cfg_unknown, Some(loader), true);
        assert_eq!(
            translator_unknown.status(),
            LocalTranslationStatus::ModelFileMissing
        );
        assert_eq!(
            translator_unknown.ensure_model_loaded(),
            LocalTranslationStatus::ModelFileMissing
        );
        assert_eq!(load_calls.load(Ordering::Acquire), 0);
    });
}
