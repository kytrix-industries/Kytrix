use std::{
    collections::BTreeMap,
    error::Error as StdError,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Once,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use ahash::{AHashMap, AHashSet};
use i18n::locale::Locale;
use parking_lot::Mutex;
use platform_keyring::{api::Keyring, error::KeyringError};
use proptest::prelude::*;
use serde::{Serialize, Serializer};
use smol_str::SmolStr;
use tempfile::TempDir;
use time::UtcOffset;
use tokio::runtime::Builder;
use zeroize::Zeroizing;

use crate::{
    error::{ConfigError, SecretError},
    hub::{
        AudioSnapshot, ConfigHub, NetworkSnapshot, PersistError, PinnedMarketsSnapshot,
        VenuesSnapshot,
    },
    paths::{self, cache_dir, config_dir, config_file, default_models_dir, workspaces_file},
    schema::{
        AccountMeta, AppConfig, AudioSettings, BinanceSpotHttpOrigin, BinanceSpotWsOrigin,
        DEFAULT_PINNED_MARKETS, DataTimeZone, DownloadSite, LinkedAccountMeta, LongbridgeRegion,
        MAX_AUDIO_CUE_OVERRIDES, MAX_PINNED_MARKETS, MAX_PROXIES, MAX_ROUTE_OVERRIDES,
        MarketColorScheme, NamedProxyConfig, NetworkSettings, OkxRegion, ProxyProtocol, ProxyRoute,
        TranslationSettings, VenueSettings, default_pinned_markets, is_valid_market_mic,
        is_valid_proxy_host, validate_pinned_markets,
    },
    secret::{
        DEFAULT_KEYRING_SERVICE, InMemorySecretStore, KEYRING_CHUNK_BYTES, KeyringSecretStore,
        MAX_SECRET_BYTES, SecretKey, SecretStore,
    },
    storage::{
        MAX_CONFIG_BYTES, RecoveryInfo, copy_backup_exclusive, create_backup_file,
        is_transient_sharing_error, load_or_recover, parent_dir, read_optional_file,
        recover_corrupt_file, retry_sharing_io, save_atomic,
    },
};

static LOGGER_INIT: Once = Once::new();

struct TestLogger;

impl log::Log for TestLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _record: &log::Record<'_>) {}

    fn flush(&self) {}
}

static TEST_LOGGER: TestLogger = TestLogger;

fn ensure_test_logger() {
    LOGGER_INIT.call_once(|| {
        let _ = log::set_logger(&TEST_LOGGER);
        log::set_max_level(log::LevelFilter::Warn);
    });
}

fn test_runtime() -> tokio::runtime::Runtime {
    Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn sample_proxy() -> NamedProxyConfig {
    NamedProxyConfig {
        protocol: ProxyProtocol::Http,
        host: SmolStr::new_static("127.0.0.1"),
        port: 7890,
        username: Some(SmolStr::new_static("alice")),
        has_password: true,
        resolve_dns_at_remote: false,
    }
}

fn dir_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

struct ToggleSerialize {
    fail: bool,
}

impl Serialize for ToggleSerialize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.fail {
            Err(serde::ser::Error::custom(
                "intentional serialization failure",
            ))
        } else {
            serializer.serialize_bool(true)
        }
    }
}

struct BlockingGate {
    entered: std::sync::Condvar,
    released: std::sync::Condvar,
    finished: std::sync::Condvar,
    state: std::sync::Mutex<(bool, bool, bool)>,
}

impl BlockingGate {
    fn new() -> Self {
        Self {
            entered: std::sync::Condvar::new(),
            released: std::sync::Condvar::new(),
            finished: std::sync::Condvar::new(),
            state: std::sync::Mutex::new((false, false, false)),
        }
    }

    fn wait_until_entered(&self) {
        let mut guard = self.state.lock().unwrap();
        while !guard.0 {
            guard = self.entered.wait(guard).unwrap();
        }
    }

    fn release(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.1 = true;
        self.released.notify_all();
    }

    fn enter_and_block(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.0 = true;
        self.entered.notify_all();
        while !guard.1 {
            guard = self.released.wait(guard).unwrap();
        }
    }

    fn mark_finished(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.2 = true;
        self.finished.notify_all();
    }

    fn wait_until_finished(&self) {
        let mut guard = self.state.lock().unwrap();
        while !guard.2 {
            guard = self.finished.wait(guard).unwrap();
        }
    }
}

struct MockKeyringBackend {
    entries: Mutex<AHashMap<(SmolStr, SmolStr), Zeroizing<String>>>,
    fail_with: Mutex<Option<fn() -> KeyringError>>,
    fail_on_account: Mutex<Option<SmolStr>>,
    panic_on_call: Mutex<bool>,
    gate: Mutex<Option<Arc<BlockingGate>>>,
    windows_utf16_limit: Option<usize>,
    calls: AtomicUsize,
}

impl MockKeyringBackend {
    fn new() -> Self {
        Self {
            entries: Mutex::new(AHashMap::new()),
            fail_with: Mutex::new(None),
            fail_on_account: Mutex::new(None),
            panic_on_call: Mutex::new(false),
            gate: Mutex::new(None),
            windows_utf16_limit: None,
            calls: AtomicUsize::new(0),
        }
    }

    fn with_windows_utf16_limit() -> Self {
        Self {
            windows_utf16_limit: Some(2560),
            ..Self::new()
        }
    }

    fn set_error(&self, factory: Option<fn() -> KeyringError>) {
        *self.fail_with.lock() = factory;
    }

    fn set_fail_on_account(&self, account: Option<&str>) {
        *self.fail_on_account.lock() = account.map(SmolStr::new);
    }

    fn set_panic(&self, value: bool) {
        *self.panic_on_call.lock() = value;
    }

    fn set_gate(&self, gate: Option<Arc<BlockingGate>>) {
        *self.gate.lock() = gate;
    }

    fn entry_count(&self) -> usize {
        self.entries.lock().len()
    }

    fn remove_raw(&self, service: &str, account: &str) {
        self.entries
            .lock()
            .remove(&(SmolStr::new(service), SmolStr::new(account)));
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn validate_and_gate(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Arc<BlockingGate>>, KeyringError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().clone();
        if let Some(gate_ref) = gate.as_ref() {
            gate_ref.enter_and_block();
        }
        if *self.panic_on_call.lock() {
            panic!("mock keyring panic");
        }
        if let Some(factory) = *self.fail_with.lock() {
            return Err(factory());
        }
        if self
            .fail_on_account
            .lock()
            .as_deref()
            .is_some_and(|target| target == account)
        {
            return Err(KeyringError::Io(SmolStr::new_static(
                "injected account write failure",
            )));
        }
        if service.is_empty() || account.is_empty() {
            return Err(KeyringError::Io(SmolStr::new_static(
                "empty keyring identifier",
            )));
        }
        if account.bytes().any(|b| b.is_ascii_control() || b == b'/') {
            return Err(KeyringError::Io(SmolStr::new_static(
                "invalid character in keyring account",
            )));
        }
        if account.len() > 512 {
            return Err(KeyringError::Io(SmolStr::new_static(
                "keyring account exceeds backend limit",
            )));
        }
        Ok(gate)
    }
}

impl Keyring for MockKeyringBackend {
    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
        let gate = self.validate_and_gate(service, account)?;
        let key = (SmolStr::new(service), SmolStr::new(account));
        let value = self.entries.lock().get(&key).cloned();
        if let Some(gate) = gate {
            gate.mark_finished();
        }
        Ok(value)
    }

    fn set(
        &self,
        service: &str,
        account: &str,
        secret: Zeroizing<String>,
    ) -> Result<(), KeyringError> {
        let gate = self.validate_and_gate(service, account)?;
        if let Some(max_utf16_bytes) = self.windows_utf16_limit {
            let utf16_bytes = secret.encode_utf16().count() * 2;
            if utf16_bytes > max_utf16_bytes {
                return Err(KeyringError::Io(SmolStr::new(format!(
                    "password encoded as UTF-16 exceeds {max_utf16_bytes} bytes ({utf16_bytes})"
                ))));
            }
        }
        let key = (SmolStr::new(service), SmolStr::new(account));
        self.entries.lock().insert(key, secret);
        if let Some(gate) = gate {
            gate.mark_finished();
        }
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), KeyringError> {
        let gate = self.validate_and_gate(service, account)?;
        let key = (SmolStr::new(service), SmolStr::new(account));
        self.entries.lock().remove(&key);
        if let Some(gate) = gate {
            gate.mark_finished();
        }
        Ok(())
    }
}

fn arb_locale() -> impl Strategy<Value = Locale> {
    prop_oneof![Just(Locale::En), Just(Locale::ZhCn)]
}

fn arb_market_color_scheme() -> impl Strategy<Value = MarketColorScheme> {
    prop_oneof![
        Just(MarketColorScheme::International),
        Just(MarketColorScheme::Asia),
    ]
}

fn arb_data_time_zone() -> impl Strategy<Value = DataTimeZone> {
    (DataTimeZone::MIN_HOURS..=DataTimeZone::MAX_HOURS)
        .prop_map(|hours| DataTimeZone::new(hours).unwrap())
}

fn arb_linked_account_meta() -> impl Strategy<Value = LinkedAccountMeta> {
    (
        prop_oneof![
            Just("google"),
            Just("github"),
            Just("microsoft"),
            Just("telegram"),
            Just("discord"),
            Just("x"),
        ],
        proptest::option::of("[a-z0-9_@.-]{1,24}".prop_map(SmolStr::new)),
        proptest::option::of("https://example\\.com/[a-z0-9]{1,12}\\.png".prop_map(SmolStr::new)),
    )
        .prop_map(|(provider, display_handle, avatar_url)| LinkedAccountMeta {
            provider: SmolStr::new_static(provider),
            display_handle,
            avatar_url,
        })
}

fn arb_account_meta() -> impl Strategy<Value = AccountMeta> {
    (
        "[a-z0-9_-]{1,16}",
        "[a-zA-Z0-9 _-]{1,24}",
        prop_oneof![Just("free"), Just("plus"), Just("pro")],
        prop::collection::vec(arb_linked_account_meta(), 0..4),
    )
        .prop_map(|(user_id, display_name, plan, identities)| AccountMeta {
            user_id: SmolStr::new(user_id),
            display_name: SmolStr::new(display_name),
            plan: SmolStr::new_static(plan),
            identities,
        })
}

fn arb_valid_proxy_name() -> impl Strategy<Value = SmolStr> {
    "[A-Za-z0-9._-]{1,24}".prop_map(SmolStr::new)
}

fn arb_named_proxy() -> impl Strategy<Value = NamedProxyConfig> {
    (
        prop_oneof![Just(ProxyProtocol::Http), Just(ProxyProtocol::Socks5)],
        "[a-z0-9]{1,8}(\\.[a-z0-9]{1,8}){0,2}",
        1u16..=u16::MAX,
        proptest::option::of("[a-zA-Z0-9_]{1,16}".prop_map(SmolStr::new)),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(protocol, host, port, username, has_password, resolve_dns_at_remote)| {
                NamedProxyConfig {
                    protocol,
                    host: SmolStr::new(host),
                    port,
                    username,
                    has_password,
                    resolve_dns_at_remote,
                }
            },
        )
}

fn arb_network_settings() -> impl Strategy<Value = NetworkSettings> {
    (
        prop::collection::btree_map(arb_valid_proxy_name(), arb_named_proxy(), 0..4),
        prop::collection::vec("[a-z]{3,12}", 0..4),
        0usize..8,
        any::<bool>(),
    )
        .prop_map(|(proxies, override_keys, default_pick, prefer_system)| {
            let names: Vec<SmolStr> = proxies.keys().cloned().collect();
            let default_route = if !names.is_empty() && default_pick % 3 == 0 {
                ProxyRoute::Named {
                    name: names[default_pick % names.len()].clone(),
                }
            } else if prefer_system {
                ProxyRoute::System
            } else {
                ProxyRoute::Direct
            };
            let mut route_overrides = BTreeMap::new();
            for (idx, key) in override_keys.into_iter().enumerate() {
                let route = if !names.is_empty() && idx.is_multiple_of(2) {
                    ProxyRoute::Named {
                        name: names[idx % names.len()].clone(),
                    }
                } else if idx % 3 == 1 {
                    ProxyRoute::System
                } else {
                    ProxyRoute::Direct
                };
                route_overrides.insert(SmolStr::new(key), route);
            }
            NetworkSettings {
                proxies,
                default_route,
                route_overrides,
            }
        })
}

fn arb_venue_settings() -> impl Strategy<Value = VenueSettings> {
    (
        prop_oneof![
            Just(BinanceSpotHttpOrigin::Api),
            Just(BinanceSpotHttpOrigin::Api1),
            Just(BinanceSpotHttpOrigin::Api2),
            Just(BinanceSpotHttpOrigin::Api3),
            Just(BinanceSpotHttpOrigin::Api4),
        ],
        prop_oneof![
            Just(BinanceSpotWsOrigin::Port9443),
            Just(BinanceSpotWsOrigin::Port443),
        ],
        prop_oneof![
            Just(OkxRegion::Global),
            Just(OkxRegion::UnitedStatesAustralia),
            Just(OkxRegion::Europe),
        ],
        prop_oneof![
            Just(LongbridgeRegion::Global),
            Just(LongbridgeRegion::China)
        ],
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(
                binance_spot_http,
                binance_spot_ws,
                okx_region,
                longbridge_region,
                longbridge_has_credentials,
                kalshi_has_credentials,
            )| VenueSettings {
                binance_spot_http,
                binance_spot_ws,
                okx_region,
                longbridge_region,
                longbridge_has_credentials,
                kalshi_has_credentials,
            },
        )
}

fn arb_translation_settings() -> impl Strategy<Value = TranslationSettings> {
    (
        proptest::option::of("[a-z0-9_/.-]{1,24}".prop_map(PathBuf::from)),
        proptest::option::of("[a-z0-9_-]{1,16}".prop_map(SmolStr::new)),
        prop_oneof![
            Just(DownloadSite::HuggingFace),
            Just(DownloadSite::ModelScope),
        ],
    )
        .prop_map(
            |(model_directory, selected_model_id, download_site)| TranslationSettings {
                model_directory,
                selected_model_id,
                download_site,
            },
        )
}

fn arb_pinned_markets() -> impl Strategy<Value = Vec<SmolStr>> {
    prop::collection::btree_set(
        "[A-Z0-9]{1,16}".prop_map(SmolStr::new),
        0..=MAX_PINNED_MARKETS,
    )
    .prop_map(|set| set.into_iter().collect())
}

fn arb_audio_settings() -> impl Strategy<Value = AudioSettings> {
    (
        any::<bool>(),
        0u8..=100u8,
        0u8..=100u8,
        prop::collection::btree_map(
            "[a-z0-9._-]{1,24}".prop_map(SmolStr::new),
            "[a-z0-9_-]{1,24}".prop_map(SmolStr::new),
            0..4,
        ),
    )
        .prop_map(
            |(muted, master_volume, alerts_volume, cue_overrides)| AudioSettings {
                muted,
                master_volume,
                alerts_volume,
                cue_overrides,
            },
        )
}

fn arb_app_config() -> impl Strategy<Value = AppConfig> {
    (
        arb_market_color_scheme(),
        any::<bool>(),
        arb_locale(),
        arb_data_time_zone(),
        proptest::option::of(arb_account_meta()),
        arb_network_settings(),
        arb_venue_settings(),
        arb_translation_settings(),
        arb_pinned_markets(),
        arb_audio_settings(),
    )
        .prop_map(
            |(
                market_color_scheme,
                reduce_motion,
                locale,
                data_time_zone,
                account,
                network,
                venues,
                translation,
                pinned_markets,
                audio,
            )| AppConfig {
                market_color_scheme,
                reduce_motion,
                locale,
                data_time_zone,
                account,
                network,
                venues,
                translation,
                pinned_markets,
                audio,
            },
        )
}

#[test]
fn error_variants_display_and_source() {
    let rt = test_runtime();
    let join_err = rt.block_on(async {
        rt.handle()
            .spawn_blocking(|| -> () { panic!("join failure") })
            .await
            .unwrap_err()
    });

    let secret_errors = [
        (
            SecretError::Unavailable {
                reason: SmolStr::new_static("locked"),
            },
            "locked",
            false,
        ),
        (
            SecretError::Io {
                reason: SmolStr::new_static("pipe broken"),
            },
            "pipe broken",
            false,
        ),
        (
            SecretError::InvalidKey {
                reason: SmolStr::new_static("bad segment"),
            },
            "bad segment",
            false,
        ),
        (
            SecretError::TooLarge {
                actual: 5000,
                limit: MAX_SECRET_BYTES,
            },
            "5000",
            false,
        ),
        (SecretError::from(join_err), "join", true),
    ];

    for (err, expected_substr, has_source) in &secret_errors {
        assert!(err.to_string().contains(expected_substr));
        assert_eq!(err.source().is_some(), *has_source);
    }

    let json_err = serde_json::from_str::<AppConfig>("{").unwrap_err();
    let config_errors = [
        (
            ConfigError::Io {
                path: PathBuf::from("a.json"),
                source: io::Error::other("disk"),
            },
            "disk",
            true,
        ),
        (ConfigError::from(json_err), "json", true),
        (ConfigError::InvalidTimeZone { offset: 20 }, "20", false),
        (
            ConfigError::InvalidProxyName {
                name: SmolStr::new_static("bad:name"),
            },
            "bad:name",
            false,
        ),
        (
            ConfigError::EmptyProxyHost {
                name: SmolStr::new_static("p"),
            },
            "host cannot be empty",
            false,
        ),
        (
            ConfigError::InvalidProxyHost {
                name: SmolStr::new_static("p"),
                host: SmolStr::new_static("bad@host"),
            },
            "bad@host",
            false,
        ),
        (
            ConfigError::ZeroProxyPort {
                name: SmolStr::new_static("p"),
            },
            "port cannot be zero",
            false,
        ),
        (
            ConfigError::UnknownProxy {
                name: SmolStr::new_static("missing"),
            },
            "missing",
            false,
        ),
        (
            ConfigError::ProxyInUse {
                name: SmolStr::new_static("p"),
                reference: SmolStr::new_static("default_route"),
            },
            "default_route",
            false,
        ),
        (
            ConfigError::InvalidAudioVolume {
                field: "master_volume",
                value: 101,
            },
            "101",
            false,
        ),
        (
            ConfigError::InvalidAudioCueOverride {
                cue_id: SmolStr::new_static("news.alert"),
            },
            "news.alert",
            false,
        ),
        (
            ConfigError::TooManyEntries {
                field: "network.proxies",
                actual: 300,
                max: MAX_PROXIES,
            },
            "300",
            false,
        ),
        (
            ConfigError::from(SecretError::TooLarge {
                actual: 5000,
                limit: MAX_SECRET_BYTES,
            }),
            "5000",
            true,
        ),
        (
            ConfigError::TooManyPinnedMarkets { actual: 6, max: 5 },
            "maximum 5",
            false,
        ),
        (
            ConfigError::DuplicatePinnedMarket {
                mic: SmolStr::new_static("XNYS"),
            },
            "XNYS",
            false,
        ),
        (
            ConfigError::InvalidMarketMic {
                mic: SmolStr::new_static("bad-mic"),
            },
            "bad-mic",
            false,
        ),
    ];

    for (err, expected_substr, has_source) in &config_errors {
        assert!(err.to_string().contains(expected_substr));
        assert_eq!(err.source().is_some(), *has_source);
    }
}

#[test]
fn paths_helpers_and_fallback() {
    assert_eq!(
        paths::resolve_app_dir(Some(PathBuf::from("base")), "kytrix"),
        PathBuf::from("base").join("kytrix")
    );
    assert_eq!(
        paths::resolve_app_dir(None, "kytrix"),
        std::env::temp_dir().join("kytrix")
    );

    let cfg_dir = config_dir();
    assert_eq!(cfg_dir, paths::config_dir());
    assert!(cfg_dir.ends_with("kytrix"));
    assert_eq!(config_file(), cfg_dir.join("config.json"));
    assert_eq!(workspaces_file(), cfg_dir.join("workspaces.json"));
    assert!(default_models_dir().ends_with("models"));
    assert!(cache_dir().ends_with("kytrix"));
}

#[test]
fn schema_time_zone_and_enum_variants_roundtrip() {
    assert_eq!(DataTimeZone::default(), DataTimeZone::UTC);
    assert_eq!(DataTimeZone::UTC.hours(), 0);
    assert_eq!(DataTimeZone::UTC.utc_offset(), UtcOffset::UTC);
    let tz_min = DataTimeZone::new(DataTimeZone::MIN_HOURS).unwrap();
    let tz_max = DataTimeZone::new(DataTimeZone::MAX_HOURS).unwrap();
    let tz_pos = DataTimeZone::new(8).unwrap();
    assert_eq!(tz_min.hours(), -12);
    assert_eq!(tz_max.hours(), 14);
    assert_eq!(tz_pos.utc_offset(), UtcOffset::from_hms(8, 0, 0).unwrap());
    assert!(matches!(
        DataTimeZone::new(-13),
        Err(ConfigError::InvalidTimeZone { offset: -13 })
    ));
    assert!(matches!(
        DataTimeZone::new(15),
        Err(ConfigError::InvalidTimeZone { offset: 15 })
    ));
    assert_eq!(serde_json::to_string(&tz_pos).unwrap(), "8");
    assert_eq!(serde_json::from_str::<DataTimeZone>("8").unwrap(), tz_pos);
    assert_eq!(serde_json::from_str::<DataTimeZone>("-12").unwrap(), tz_min);
    assert_eq!(serde_json::from_str::<DataTimeZone>("14").unwrap(), tz_max);
    assert!(serde_json::from_str::<DataTimeZone>("15").is_err());
    assert!(serde_json::from_str::<DataTimeZone>("-13").is_err());
    assert!(serde_json::from_str::<DataTimeZone>("\"utc\"").is_err());

    let account = AccountMeta {
        user_id: SmolStr::new_static("u-1"),
        display_name: SmolStr::new_static("Alice"),
        plan: SmolStr::new_static("pro"),
        identities: vec![
            LinkedAccountMeta {
                provider: SmolStr::new_static("google"),
                display_handle: Some(SmolStr::new_static("alice@example.com")),
                avatar_url: Some(SmolStr::new_static(
                    "https://lh3.googleusercontent.com/a/alice",
                )),
            },
            LinkedAccountMeta {
                provider: SmolStr::new_static("github"),
                display_handle: None,
                avatar_url: None,
            },
        ],
    };
    let account_json = serde_json::to_string(&account).unwrap();
    assert_eq!(
        serde_json::from_str::<AccountMeta>(&account_json).unwrap(),
        account
    );
    let legacy_linked_meta: LinkedAccountMeta =
        serde_json::from_str(r#"{"provider":"google","display_handle":"alice@example.com"}"#)
            .unwrap();
    assert_eq!(legacy_linked_meta.avatar_url, None);
    let account_minimal: AccountMeta =
        serde_json::from_str(r#"{"user_id":"u-2","display_name":"Bob","plan":"free"}"#).unwrap();
    assert!(account_minimal.identities.is_empty());

    for (variant, expected) in [
        (ProxyProtocol::Http, "\"http\""),
        (ProxyProtocol::Socks5, "\"socks5\""),
    ] {
        let raw = serde_json::to_string(&variant).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(
            serde_json::from_str::<ProxyProtocol>(&raw).unwrap(),
            variant
        );
    }
    assert!(serde_json::from_str::<ProxyProtocol>("\"socks4\"").is_err());

    let proxy = sample_proxy();
    let minimal_proxy: NamedProxyConfig =
        serde_json::from_str(r#"{"protocol":"socks5","host":"localhost","port":1080}"#).unwrap();
    assert_eq!(minimal_proxy.username, None);
    assert!(!minimal_proxy.has_password);
    assert!(!minimal_proxy.resolve_dns_at_remote);
    let proxy_json = serde_json::to_string(&proxy).unwrap();
    assert!(!proxy_json.contains("\"password\""));
    assert_eq!(
        serde_json::from_str::<NamedProxyConfig>(&proxy_json).unwrap(),
        proxy
    );

    assert_eq!(ProxyRoute::default(), ProxyRoute::Direct);
    for (route, expected) in [
        (ProxyRoute::Direct, r#"{"kind":"direct"}"#),
        (ProxyRoute::System, r#"{"kind":"system"}"#),
        (
            ProxyRoute::Named {
                name: SmolStr::new_static("a"),
            },
            r#"{"kind":"named","name":"a"}"#,
        ),
    ] {
        let raw = serde_json::to_string(&route).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<ProxyRoute>(&raw).unwrap(), route);
    }
    assert!(serde_json::from_str::<ProxyRoute>(r#"{"kind":"invalid"}"#).is_err());

    assert_eq!(BinanceSpotHttpOrigin::default(), BinanceSpotHttpOrigin::Api);
    for (origin, expected) in [
        (BinanceSpotHttpOrigin::Api, "https://api.binance.com"),
        (BinanceSpotHttpOrigin::Api1, "https://api1.binance.com"),
        (BinanceSpotHttpOrigin::Api2, "https://api2.binance.com"),
        (BinanceSpotHttpOrigin::Api3, "https://api3.binance.com"),
        (BinanceSpotHttpOrigin::Api4, "https://api4.binance.com"),
    ] {
        assert_eq!(origin.as_str(), expected);
        assert_eq!(origin.url().as_str().trim_end_matches('/'), expected);
        let raw = serde_json::to_string(&origin).unwrap();
        assert_eq!(raw, format!("\"{expected}\""));
        assert_eq!(
            serde_json::from_str::<BinanceSpotHttpOrigin>(&raw).unwrap(),
            origin
        );
    }
    assert!(serde_json::from_str::<BinanceSpotHttpOrigin>("\"https://evil.example\"").is_err());

    assert_eq!(
        BinanceSpotWsOrigin::default(),
        BinanceSpotWsOrigin::Port9443
    );
    for (origin, expected) in [
        (
            BinanceSpotWsOrigin::Port9443,
            "wss://stream.binance.com:9443",
        ),
        (BinanceSpotWsOrigin::Port443, "wss://stream.binance.com:443"),
    ] {
        assert_eq!(origin.as_str(), expected);
        assert_eq!(origin.url().scheme(), "wss");
        let raw = serde_json::to_string(&origin).unwrap();
        assert_eq!(raw, format!("\"{expected}\""));
        assert_eq!(
            serde_json::from_str::<BinanceSpotWsOrigin>(&raw).unwrap(),
            origin
        );
    }
    assert!(serde_json::from_str::<BinanceSpotWsOrigin>("\"wss://bad:1\"").is_err());

    assert_eq!(OkxRegion::default(), OkxRegion::Global);
    for (region, expected) in [
        (OkxRegion::Global, "\"global\""),
        (OkxRegion::UnitedStatesAustralia, "\"us-au\""),
        (OkxRegion::Europe, "\"eu\""),
    ] {
        let raw = serde_json::to_string(&region).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<OkxRegion>(&raw).unwrap(), region);
    }
    assert!(serde_json::from_str::<OkxRegion>("\"jp\"").is_err());

    assert_eq!(LongbridgeRegion::default(), LongbridgeRegion::Global);
    for (region, expected) in [
        (LongbridgeRegion::Global, "\"global\""),
        (LongbridgeRegion::China, "\"china\""),
    ] {
        let raw = serde_json::to_string(&region).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(
            serde_json::from_str::<LongbridgeRegion>(&raw).unwrap(),
            region
        );
    }
    assert!(serde_json::from_str::<LongbridgeRegion>("\"sg\"").is_err());

    let default_venues = serde_json::from_str::<VenueSettings>("{}").unwrap();
    assert_eq!(default_venues, VenueSettings::default());
    assert!(!default_venues.kalshi_has_credentials);

    let kalshi_enabled: VenueSettings =
        serde_json::from_str(r#"{"kalshi_has_credentials":true}"#).unwrap();
    assert!(kalshi_enabled.kalshi_has_credentials);
    let kalshi_json = serde_json::to_string(&kalshi_enabled).unwrap();
    assert_eq!(
        serde_json::from_str::<VenueSettings>(&kalshi_json).unwrap(),
        kalshi_enabled
    );

    assert_eq!(DownloadSite::default(), DownloadSite::HuggingFace);
    for (site, expected) in [
        (DownloadSite::HuggingFace, "\"hugging_face\""),
        (DownloadSite::ModelScope, "\"model_scope\""),
    ] {
        let raw = serde_json::to_string(&site).unwrap();
        assert_eq!(raw, expected);
        assert_eq!(serde_json::from_str::<DownloadSite>(&raw).unwrap(), site);
    }
    assert!(serde_json::from_str::<DownloadSite>("\"other\"").is_err());

    assert_eq!(
        serde_json::from_str::<TranslationSettings>("{}").unwrap(),
        TranslationSettings::default()
    );

    assert_eq!(
        MarketColorScheme::default(),
        MarketColorScheme::International
    );
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let json = serde_json::to_string(&scheme).unwrap();
        assert_eq!(
            serde_json::from_str::<MarketColorScheme>(&json).unwrap(),
            scheme
        );
    }
    assert!(serde_json::from_str::<MarketColorScheme>("\"bad\"").is_err());

    assert_eq!(
        serde_json::from_str::<AppConfig>("{}").unwrap(),
        AppConfig::default()
    );

    let mut full = AppConfig {
        market_color_scheme: MarketColorScheme::Asia,
        reduce_motion: true,
        locale: Locale::ZhCn,
        data_time_zone: tz_pos,
        account: Some(account),
        network: NetworkSettings::default(),
        venues: VenueSettings {
            binance_spot_http: BinanceSpotHttpOrigin::Api2,
            binance_spot_ws: BinanceSpotWsOrigin::Port443,
            okx_region: OkxRegion::UnitedStatesAustralia,
            longbridge_region: LongbridgeRegion::China,
            longbridge_has_credentials: true,
            kalshi_has_credentials: true,
        },
        translation: TranslationSettings {
            model_directory: Some(PathBuf::from("custom_models")),
            selected_model_id: Some(SmolStr::new_static("qwen")),
            download_site: DownloadSite::ModelScope,
        },
        pinned_markets: vec![SmolStr::new_static("XNYS"), SmolStr::new_static("FX")],
        audio: AudioSettings {
            muted: true,
            master_volume: 85,
            alerts_volume: 70,
            cue_overrides: BTreeMap::from([(
                SmolStr::new_static("news.alert"),
                SmolStr::new_static("crystal_ping"),
            )]),
        },
    };
    full.network
        .upsert_proxy(SmolStr::new_static("corp-1_a.b"), proxy)
        .unwrap();
    full.network.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("corp-1_a.b"),
    };
    let full_json = serde_json::to_string_pretty(&full).unwrap();
    assert_eq!(serde_json::from_str::<AppConfig>(&full_json).unwrap(), full);
}

#[test]
fn network_settings_validation_and_mutation_boundaries() {
    let mut net: NetworkSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(net, NetworkSettings::default());
    assert!(net.validate().is_ok());

    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static(""), sample_proxy()),
        Err(ConfigError::InvalidProxyName { .. })
    ));
    assert!(matches!(
        net.upsert_proxy(SmolStr::new("a".repeat(65)), sample_proxy()),
        Err(ConfigError::InvalidProxyName { .. })
    ));
    for invalid in ["bad:name", "has space", "slash/name", "at@name"] {
        assert!(matches!(
            net.upsert_proxy(SmolStr::new(invalid), sample_proxy()),
            Err(ConfigError::InvalidProxyName { .. })
        ));
    }

    let max_len_name = SmolStr::new("a".repeat(64));
    net.upsert_proxy(max_len_name.clone(), sample_proxy())
        .unwrap();
    assert_eq!(net.remove_proxy(&max_len_name).unwrap(), sample_proxy());

    let mut empty_host = sample_proxy();
    empty_host.host = SmolStr::new_static("   ");
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("p1"), empty_host),
        Err(ConfigError::EmptyProxyHost { .. })
    ));

    let mut zero_port = sample_proxy();
    zero_port.port = 0;
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("p1"), zero_port),
        Err(ConfigError::ZeroProxyPort { .. })
    ));

    net.upsert_proxy(SmolStr::new_static("corp-1_a.b"), sample_proxy())
        .unwrap();
    net.upsert_proxy(SmolStr::new_static("backup"), sample_proxy())
        .unwrap();
    net.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("corp-1_a.b"),
    };
    net.route_overrides.insert(
        SmolStr::new_static("binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("backup"),
        },
    );
    net.route_overrides
        .insert(SmolStr::new_static("okx"), ProxyRoute::System);
    assert!(net.validate().is_ok());

    assert_eq!(
        net.route_for("binance"),
        &ProxyRoute::Named {
            name: SmolStr::new_static("backup"),
        }
    );
    assert_eq!(net.route_for("okx"), &ProxyRoute::System);
    assert_eq!(
        net.route_for("unknown-venue"),
        &ProxyRoute::Named {
            name: SmolStr::new_static("corp-1_a.b"),
        }
    );

    assert!(matches!(
        net.remove_proxy("corp-1_a.b"),
        Err(ConfigError::ProxyInUse { reference, .. }) if reference == "default_route"
    ));
    assert!(matches!(
        net.remove_proxy("backup"),
        Err(ConfigError::ProxyInUse { reference, .. }) if reference == "binance"
    ));

    net.route_overrides.remove("binance");
    let removed = net.remove_proxy("backup").unwrap();
    assert_eq!(removed, sample_proxy());
    assert!(matches!(
        net.remove_proxy("backup"),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let mut invalid_entry = NetworkSettings::default();
    let mut broken = sample_proxy();
    broken.port = 0;
    invalid_entry
        .proxies
        .insert(SmolStr::new_static("p"), broken);
    assert!(matches!(
        invalid_entry.validate(),
        Err(ConfigError::ZeroProxyPort { .. })
    ));

    let invalid_default = NetworkSettings {
        default_route: ProxyRoute::Named {
            name: SmolStr::new_static("ghost"),
        },
        ..NetworkSettings::default()
    };
    assert!(matches!(
        invalid_default.validate(),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let mut invalid_override = NetworkSettings::default();
    invalid_override.route_overrides.insert(
        SmolStr::new_static("binance"),
        ProxyRoute::Named {
            name: SmolStr::new_static("ghost"),
        },
    );
    assert!(matches!(
        invalid_override.validate(),
        Err(ConfigError::UnknownProxy { .. })
    ));
}

#[test]
fn audio_settings_serde_backward_compatibility_and_validation() {
    let default_audio = AudioSettings::default();
    assert!(!default_audio.muted);
    assert_eq!(default_audio.master_volume, 100);
    assert_eq!(default_audio.alerts_volume, 100);
    assert!(default_audio.cue_overrides.is_empty());
    assert!(default_audio.validate().is_ok());

    let legacy_cfg: AppConfig =
        serde_json::from_str(r#"{"reduce_motion":true,"locale":"zh-CN"}"#).unwrap();
    assert!(legacy_cfg.reduce_motion);
    assert_eq!(legacy_cfg.locale, Locale::ZhCn);
    assert_eq!(legacy_cfg.audio, AudioSettings::default());

    let empty_audio: AudioSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(empty_audio, AudioSettings::default());

    let partial_audio: AudioSettings = serde_json::from_str(r#"{"muted":true}"#).unwrap();
    assert!(partial_audio.muted);
    assert_eq!(partial_audio.master_volume, 100);
    assert_eq!(partial_audio.alerts_volume, 100);
    assert!(partial_audio.cue_overrides.is_empty());

    let boundary_ok = AudioSettings {
        muted: false,
        master_volume: 100,
        alerts_volume: 0,
        cue_overrides: BTreeMap::from([(
            SmolStr::new_static("news.alert"),
            SmolStr::new_static("news_chime"),
        )]),
    };
    assert!(boundary_ok.validate().is_ok());
    let json = serde_json::to_string(&boundary_ok).unwrap();
    assert_eq!(
        serde_json::from_str::<AudioSettings>(&json).unwrap(),
        boundary_ok
    );

    for bad_val in [101u8, 255u8] {
        let bad_master = AudioSettings {
            master_volume: bad_val,
            ..AudioSettings::default()
        };
        assert!(matches!(
            bad_master.validate(),
            Err(ConfigError::InvalidAudioVolume {
                field: "master_volume",
                value,
            }) if value == bad_val
        ));

        let bad_alerts = AudioSettings {
            alerts_volume: bad_val,
            ..AudioSettings::default()
        };
        assert!(matches!(
            bad_alerts.validate(),
            Err(ConfigError::InvalidAudioVolume {
                field: "alerts_volume",
                value,
            }) if value == bad_val
        ));
    }

    for invalid_key in ["", "   ", "\t\n"] {
        let mut settings = AudioSettings::default();
        settings
            .cue_overrides
            .insert(SmolStr::new(invalid_key), SmolStr::new_static("news_chime"));
        assert!(matches!(
            settings.validate(),
            Err(ConfigError::InvalidAudioCueOverride { cue_id }) if cue_id == invalid_key
        ));
    }

    for invalid_val in ["", "   ", "\r\n"] {
        let mut settings = AudioSettings::default();
        settings
            .cue_overrides
            .insert(SmolStr::new_static("news.alert"), SmolStr::new(invalid_val));
        assert!(matches!(
            settings.validate(),
            Err(ConfigError::InvalidAudioCueOverride { cue_id }) if cue_id == "news.alert"
        ));
    }
}

#[test]
fn audio_settings_ignores_legacy_ui_volume_on_roundtrip() {
    let legacy_audio_json = r#"{"muted":false,"master_volume":80,"alerts_volume":65,"ui_volume":50,"cue_overrides":{}}"#;
    let decoded: AudioSettings = serde_json::from_str(legacy_audio_json).unwrap();
    assert!(!decoded.muted);
    assert_eq!(decoded.master_volume, 80);
    assert_eq!(decoded.alerts_volume, 65);
    assert!(decoded.cue_overrides.is_empty());
    assert!(decoded.validate().is_ok());
    let reserialized = serde_json::to_string(&decoded).unwrap();
    assert!(!reserialized.contains("ui_volume"));

    let legacy_cfg_json = r#"{"audio":{"master_volume":75,"alerts_volume":40,"ui_volume":50,"legacy_extra":{"nested":[1,2]}},"unknown_top_level":true}"#;
    let decoded_cfg: AppConfig = serde_json::from_str(legacy_cfg_json).unwrap();
    assert_eq!(decoded_cfg.audio.master_volume, 75);
    assert_eq!(decoded_cfg.audio.alerts_volume, 40);
    assert!(decoded_cfg.validate().is_ok());
    let reserialized_cfg = serde_json::to_string(&decoded_cfg).unwrap();
    assert!(!reserialized_cfg.contains("ui_volume"));
    assert!(!reserialized_cfg.contains("legacy_extra"));
    assert!(!reserialized_cfg.contains("unknown_top_level"));

    let legacy_out_of_range: AudioSettings =
        serde_json::from_str(r#"{"master_volume":101,"alerts_volume":50,"ui_volume":50}"#).unwrap();
    assert!(matches!(
        legacy_out_of_range.validate(),
        Err(ConfigError::InvalidAudioVolume {
            field: "master_volume",
            value: 101,
        })
    ));
}

#[test]
fn storage_atomic_save_temp_cleanup_and_corrupt_recovery() {
    let dir = TempDir::new().unwrap();

    assert_eq!(parent_dir(Path::new("sub/config.json")), Path::new("sub"));
    assert_eq!(parent_dir(Path::new("config.json")), Path::new("."));
    assert_eq!(parent_dir(Path::new("")), Path::new("."));

    let missing_path = dir.path().join("nested").join("config.json");
    let (loaded, recovery) = load_or_recover::<AppConfig>(&missing_path).unwrap();
    assert_eq!(loaded, AppConfig::default());
    assert!(recovery.is_none());
    assert!(!missing_path.exists());

    let custom = AppConfig {
        reduce_motion: true,
        ..AppConfig::default()
    };
    save_atomic(&missing_path, &custom).unwrap();
    let raw = fs::read_to_string(&missing_path).unwrap();
    assert!(raw.ends_with('\n'));
    assert_eq!(
        dir_entry_names(missing_path.parent().unwrap()),
        vec!["config.json".to_owned()]
    );

    let (reloaded, recovery) = load_or_recover::<AppConfig>(&missing_path).unwrap();
    assert_eq!(reloaded, custom);
    assert!(recovery.is_none());

    let toggle_dir = dir.path().join("toggle");
    let toggle_path = toggle_dir.join("toggle.json");
    save_atomic(&toggle_path, &ToggleSerialize { fail: false }).unwrap();
    assert!(matches!(
        save_atomic(&toggle_path, &ToggleSerialize { fail: true }),
        Err(ConfigError::Json(_))
    ));
    assert_eq!(fs::read_to_string(&toggle_path).unwrap(), "true\n");
    assert_eq!(dir_entry_names(&toggle_dir), vec!["toggle.json".to_owned()]);

    let blocker = dir.path().join("blocker");
    fs::write(&blocker, b"file").unwrap();
    assert!(matches!(
        save_atomic(&blocker.join("child.json"), &custom),
        Err(ConfigError::Io { .. })
    ));

    let dir_target = dir.path().join("existing_dir");
    fs::create_dir(&dir_target).unwrap();
    assert!(matches!(
        save_atomic(&dir_target, &custom),
        Err(ConfigError::Io { .. })
    ));
    assert_eq!(dir_entry_names(&dir_target), Vec::<String>::new());
    assert!(matches!(
        load_or_recover::<AppConfig>(&dir_target),
        Err(ConfigError::Io { .. })
    ));

    let corrupt_dir = dir.path().join("corrupt_dir");
    fs::create_dir(&corrupt_dir).unwrap();
    let corrupt_path = corrupt_dir.join("corrupt.json");
    fs::write(&corrupt_path, b"{not valid json").unwrap();
    let (recovered, info1) = load_or_recover::<AppConfig>(&corrupt_path).unwrap();
    assert_eq!(recovered, AppConfig::default());
    let info1: RecoveryInfo = info1.unwrap();
    assert!(!info1.reason.is_empty());
    assert!(
        info1
            .backup_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("corrupt.json.corrupt-1.bak")
    );
    assert_eq!(fs::read(&info1.backup_path).unwrap(), b"{not valid json");
    assert_eq!(
        load_or_recover::<AppConfig>(&corrupt_path).unwrap(),
        (AppConfig::default(), None)
    );

    fs::write(&corrupt_path, b"second corruption").unwrap();
    let (_, info2) = load_or_recover::<AppConfig>(&corrupt_path).unwrap();
    let info2 = info2.unwrap();
    assert!(
        info2
            .backup_path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("corrupt.json.corrupt-2.bak")
    );
    assert_eq!(fs::read(&info2.backup_path).unwrap(), b"second corruption");
    assert_eq!(
        dir_entry_names(&corrupt_dir),
        vec![
            "corrupt.json".to_owned(),
            "corrupt.json.corrupt-1.bak".to_owned(),
            "corrupt.json.corrupt-2.bak".to_owned(),
        ]
    );

    assert!(matches!(
        create_backup_file(&corrupt_path, 2),
        Err(ConfigError::Io { .. })
    ));
    assert!(matches!(
        recover_corrupt_file(
            &corrupt_path,
            SmolStr::new_static("exhausted"),
            &AppConfig::default(),
            2
        ),
        Err(ConfigError::Io { .. })
    ));

    let nonexistent = dir.path().join("never_existed.json");
    assert!(matches!(
        recover_corrupt_file(
            &nonexistent,
            SmolStr::new_static("missing"),
            &AppConfig::default(),
            4
        ),
        Err(ConfigError::Io { .. })
    ));

    let oversized_path = dir.path().join("oversized.json");
    fs::write(&oversized_path, vec![b' '; 64]).unwrap();
    assert!(matches!(
        read_optional_file(&oversized_path, 32),
        Err(ConfigError::Io { .. })
    ));
    assert_eq!(MAX_CONFIG_BYTES, 4 * 1024 * 1024);
    assert!(is_transient_sharing_error(&io::Error::from_raw_os_error(5)));
    assert!(is_transient_sharing_error(&io::Error::from_raw_os_error(
        32
    )));
    assert!(!is_transient_sharing_error(&io::Error::from_raw_os_error(
        2
    )));

    let mut transient_attempts = 0u32;
    retry_sharing_io((), 3, |s| {
        transient_attempts += 1;
        if transient_attempts < 3 {
            Err((s, io::Error::from_raw_os_error(32)))
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(transient_attempts, 3);
    assert!(retry_sharing_io((), 1, |s| Err((s, io::Error::from_raw_os_error(5)))).is_err());

    let copy_dst = dir.path().join("exclusive_backup.bak");
    copy_backup_exclusive(&oversized_path, &copy_dst).unwrap();
    assert_eq!(fs::read(&copy_dst).unwrap().len(), 64);
    assert_eq!(
        copy_backup_exclusive(&oversized_path, &copy_dst)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
}

#[test]
fn proxy_host_and_collection_bounds_validation() {
    for valid in [
        "127.0.0.1",
        "proxy.corp.local",
        "localhost",
        "::1",
        "[::1]",
        "[2001:db8::1]",
    ] {
        assert!(is_valid_proxy_host(valid), "expected valid host: {valid}");
    }
    for invalid in [
        "",
        "   ",
        "127.0.0.1 ",
        " 127.0.0.1",
        "host\r\nEvil: 1",
        "user:pass@evil.com",
        "host/path",
        ".leading.dot",
        "trailing.dot.",
        "double..dot",
        "[not-ipv6]",
        &"a".repeat(256),
    ] {
        assert!(
            !is_valid_proxy_host(invalid),
            "expected invalid host: {invalid}"
        );
    }

    let mut net = NetworkSettings::default();
    let mut bad_host = sample_proxy();
    bad_host.host = SmolStr::new_static("user:pass@evil.com");
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("p1"), bad_host),
        Err(ConfigError::InvalidProxyHost { .. })
    ));

    for i in 0..MAX_PROXIES {
        net.upsert_proxy(SmolStr::new(format!("p{i}")), sample_proxy())
            .unwrap();
    }
    assert!(matches!(
        net.upsert_proxy(SmolStr::new_static("overflow"), sample_proxy()),
        Err(ConfigError::TooManyEntries {
            field: "network.proxies",
            ..
        })
    ));
    net.proxies
        .insert(SmolStr::new_static("overflow"), sample_proxy());
    assert!(matches!(
        net.validate(),
        Err(ConfigError::TooManyEntries {
            field: "network.proxies",
            ..
        })
    ));

    let mut over_routes = NetworkSettings::default();
    for i in 0..=MAX_ROUTE_OVERRIDES {
        over_routes
            .route_overrides
            .insert(SmolStr::new(format!("r{i}")), ProxyRoute::Direct);
    }
    assert!(matches!(
        over_routes.validate(),
        Err(ConfigError::TooManyEntries {
            field: "network.route_overrides",
            ..
        })
    ));

    let mut over_audio = AudioSettings::default();
    for i in 0..=MAX_AUDIO_CUE_OVERRIDES {
        over_audio.cue_overrides.insert(
            SmolStr::new(format!("cue.{i}")),
            SmolStr::new_static("preset_1"),
        );
    }
    assert!(matches!(
        over_audio.validate(),
        Err(ConfigError::TooManyEntries {
            field: "audio.cue_overrides",
            ..
        })
    ));
}

#[test]
fn config_hub_lifecycle_atomicity_and_subscriptions() {
    let dir = TempDir::new().unwrap();
    let hub_dir = dir.path().join("hub");
    let path = hub_dir.join("config.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());

    let (hub, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    assert_eq!(hub.path(), path.as_path());
    assert!(Arc::ptr_eq(hub.secrets(), &secrets));
    assert!(format!("{hub:?}").contains("ConfigHub"));
    assert_eq!(*hub.current(), AppConfig::default());
    assert_eq!(**hub.load(), AppConfig::default());

    let mut cfg_rx = hub.subscribe_config();
    let mut net_rx = hub.subscribe_network();
    let mut venues_rx = hub.subscribe_venues();
    let pinned_rx = hub.subscribe_pinned_markets();
    let mut audio_rx = hub.subscribe_audio();

    let noop_before = hub.current();
    let noop_after = hub.update(|_| Ok(())).unwrap();
    assert!(Arc::ptr_eq(&noop_before, &noop_after));
    assert!(!cfg_rx.has_changed().unwrap());
    hub.flush().unwrap();
    assert!(!path.exists());

    let init_net: NetworkSnapshot = (**net_rx.borrow()).clone();
    assert_eq!(init_net.generation, 1);
    let init_venues: VenuesSnapshot = (**venues_rx.borrow()).clone();
    assert_eq!(init_venues.generation, 1);
    assert_eq!(init_venues.longbridge_credentials_generation, 1);
    assert_eq!(init_venues.kalshi_credentials_generation, 1);
    let init_pinned: PinnedMarketsSnapshot = (**pinned_rx.borrow()).clone();
    assert_eq!(init_pinned.generation, 1);
    assert_eq!(
        init_pinned.mics.as_ref(),
        default_pinned_markets().as_slice()
    );
    let init_audio: AudioSnapshot = (**audio_rx.borrow()).clone();
    assert_eq!(init_audio.generation, 1);
    assert_eq!(init_audio.settings, AudioSettings::default());

    let updated = hub
        .update(|cfg| {
            cfg.reduce_motion = true;
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .unwrap();
    assert!(updated.reduce_motion);
    assert!(cfg_rx.has_changed().unwrap());
    assert!(cfg_rx.borrow_and_update().reduce_motion);
    assert!(!net_rx.has_changed().unwrap());
    assert!(!venues_rx.has_changed().unwrap());
    assert!(!pinned_rx.has_changed().unwrap());
    assert!(!audio_rx.has_changed().unwrap());
    hub.flush().unwrap();
    assert_eq!(dir_entry_names(&hub_dir), vec!["config.json".to_owned()]);

    hub.update(|cfg| {
        cfg.network
            .upsert_proxy(SmolStr::new_static("corp"), sample_proxy())?;
        cfg.network.default_route = ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        };
        Ok(())
    })
    .unwrap();
    assert!(net_rx.has_changed().unwrap());
    let net_snap = net_rx.borrow_and_update().clone();
    assert_eq!(net_snap.generation, 2);
    assert_eq!(
        net_snap.settings.default_route,
        ProxyRoute::Named {
            name: SmolStr::new_static("corp"),
        }
    );
    assert!(!venues_rx.has_changed().unwrap());
    assert!(!audio_rx.has_changed().unwrap());

    hub.update(|cfg| {
        cfg.venues.okx_region = OkxRegion::Europe;
        cfg.venues.longbridge_has_credentials = true;
        Ok(())
    })
    .unwrap();
    assert!(!net_rx.has_changed().unwrap());
    assert!(venues_rx.has_changed().unwrap());
    assert!(!audio_rx.has_changed().unwrap());
    let venues_snap = venues_rx.borrow_and_update().clone();
    assert_eq!(venues_snap.generation, 2);
    assert_eq!(venues_snap.longbridge_credentials_generation, 2);
    assert_eq!(venues_snap.settings.okx_region, OkxRegion::Europe);
    assert!(venues_snap.settings.longbridge_has_credentials);

    hub.update(|cfg| {
        cfg.audio.muted = true;
        cfg.audio.master_volume = 80;
        cfg.audio.cue_overrides.insert(
            SmolStr::new_static("news.alert"),
            SmolStr::new_static("crystal_ping"),
        );
        Ok(())
    })
    .unwrap();
    assert!(!net_rx.has_changed().unwrap());
    assert!(!venues_rx.has_changed().unwrap());
    assert!(audio_rx.has_changed().unwrap());
    let audio_snap = audio_rx.borrow_and_update().clone();
    assert_eq!(audio_snap.generation, 2);
    assert!(audio_snap.settings.muted);
    assert_eq!(audio_snap.settings.master_volume, 80);
    assert_eq!(
        audio_snap
            .settings
            .cue_overrides
            .get("news.alert")
            .map(SmolStr::as_str),
        Some("crystal_ping")
    );

    let bumped = hub.bump_longbridge_credentials();
    assert_eq!(bumped, 3);
    assert!(venues_rx.has_changed().unwrap());
    let bumped_snap = venues_rx.borrow_and_update().clone();
    assert_eq!(bumped_snap.generation, 3);
    assert_eq!(bumped_snap.longbridge_credentials_generation, 3);
    assert_eq!(bumped_snap.kalshi_credentials_generation, 1);

    let kalshi_bumped = hub.bump_kalshi_credentials();
    assert_eq!(kalshi_bumped, 2);
    assert!(venues_rx.has_changed().unwrap());
    let kalshi_bumped_snap = venues_rx.borrow_and_update().clone();
    assert_eq!(kalshi_bumped_snap.generation, 4);
    assert_eq!(kalshi_bumped_snap.longbridge_credentials_generation, 3);
    assert_eq!(kalshi_bumped_snap.kalshi_credentials_generation, 2);

    let net_bumped = hub.bump_network_secrets();
    assert_eq!(net_bumped, 3);
    assert!(net_rx.has_changed().unwrap());
    let net_bumped_snap = net_rx.borrow_and_update().clone();
    assert_eq!(net_bumped_snap.generation, 3);
    assert_eq!(net_bumped_snap.settings, net_snap.settings);

    let before_err = hub.current();
    assert!(matches!(
        hub.update(|cfg| {
            cfg.market_color_scheme = MarketColorScheme::Asia;
            Err(ConfigError::InvalidTimeZone { offset: 99 })
        }),
        Err(ConfigError::InvalidTimeZone { offset: 99 })
    ));
    assert_eq!(hub.current(), before_err);

    assert!(matches!(
        hub.update(|cfg| {
            cfg.network.default_route = ProxyRoute::Named {
                name: SmolStr::new_static("nonexistent"),
            };
            Ok(())
        }),
        Err(ConfigError::UnknownProxy { .. })
    ));
    assert_eq!(hub.current(), before_err);
    assert!(!net_rx.has_changed().unwrap());
    hub.flush().unwrap();
    assert_eq!(dir_entry_names(&hub_dir), vec!["config.json".to_owned()]);

    assert!(matches!(
        hub.update(|cfg| {
            cfg.audio.master_volume = 101;
            Ok(())
        }),
        Err(ConfigError::InvalidAudioVolume {
            field: "master_volume",
            value: 101,
        })
    ));
    assert_eq!(hub.current(), before_err);
    assert!(!audio_rx.has_changed().unwrap());

    assert!(matches!(
        hub.update(|cfg| {
            cfg.audio
                .cue_overrides
                .insert(SmolStr::new_static("news.alert"), SmolStr::new_static(" "));
            Ok(())
        }),
        Err(ConfigError::InvalidAudioCueOverride { cue_id }) if cue_id == "news.alert"
    ));
    assert_eq!(hub.current(), before_err);
    assert!(!audio_rx.has_changed().unwrap());

    hub.flush().unwrap();
    let (reopened, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    assert_eq!(*reopened.current(), *before_err);

    ensure_test_logger();
    let mut err_rx = hub.subscribe_persist_errors();
    assert_eq!(*err_rx.borrow(), None);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let updated_in_mem = hub
        .update(|cfg| {
            cfg.market_color_scheme = MarketColorScheme::Asia;
            Ok(())
        })
        .unwrap();
    assert_eq!(updated_in_mem.market_color_scheme, MarketColorScheme::Asia);
    assert_eq!(hub.current(), updated_in_mem);
    assert!(matches!(hub.flush(), Err(ConfigError::Io { .. })));
    assert!(matches!(hub.flush(), Err(ConfigError::Io { .. })));
    assert!(err_rx.has_changed().unwrap());
    let persist_err = err_rx.borrow_and_update().clone().unwrap();
    assert!(persist_err.seq >= 1);
    assert!(!persist_err.message.is_empty());

    assert!(matches!(
        ConfigHub::open_at(path.clone(), Arc::clone(&secrets)),
        Err(ConfigError::Io { .. })
    ));

    fs::remove_dir(&path).unwrap();
    hub.update(|cfg| {
        cfg.market_color_scheme = MarketColorScheme::International;
        Ok(())
    })
    .unwrap();
    hub.flush().unwrap();
    assert!(err_rx.has_changed().unwrap());
    assert_eq!(*err_rx.borrow_and_update(), None);
    let (recovered_after_io, recovery) = ConfigHub::open_at(path, Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    assert_eq!(
        recovered_after_io.current().market_color_scheme,
        MarketColorScheme::International
    );

    let invalid_net_path = dir.path().join("invalid_net.json");
    let mut bad_cfg = AppConfig::default();
    bad_cfg.network.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("missing"),
    };
    save_atomic(&invalid_net_path, &bad_cfg).unwrap();
    let (net_rec_hub, net_recovery) =
        ConfigHub::open_at(invalid_net_path, Arc::clone(&secrets)).unwrap();
    assert_eq!(*net_rec_hub.current(), AppConfig::default());
    let net_recovery = net_recovery.unwrap();
    assert!(net_recovery.reason.contains("missing"));
    assert!(net_recovery.backup_path.exists());

    let invalid_audio_path = dir.path().join("invalid_audio.json");
    let mut bad_audio_cfg = AppConfig::default();
    bad_audio_cfg.audio.alerts_volume = 150;
    save_atomic(&invalid_audio_path, &bad_audio_cfg).unwrap();
    let (audio_rec_hub, audio_recovery) =
        ConfigHub::open_at(invalid_audio_path, Arc::clone(&secrets)).unwrap();
    assert_eq!(*audio_rec_hub.current(), AppConfig::default());
    let audio_recovery = audio_recovery.unwrap();
    assert!(audio_recovery.reason.contains("alerts_volume"));
    assert!(audio_recovery.backup_path.exists());

    let corrupt_hub_dir = dir.path().join("corrupt_hub");
    fs::create_dir(&corrupt_hub_dir).unwrap();
    let corrupt_hub_path = corrupt_hub_dir.join("config.json");
    fs::write(&corrupt_hub_path, b"not-json").unwrap();
    let (recovered_hub, recovery) =
        ConfigHub::open_at(corrupt_hub_path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_some());
    assert_eq!(*recovered_hub.current(), AppConfig::default());
    assert_eq!(
        dir_entry_names(&corrupt_hub_dir),
        vec![
            "config.json".to_owned(),
            "config.json.corrupt-1.bak".to_owned(),
        ]
    );
    let (reloaded_after_recovery, clean_recovery) =
        ConfigHub::open_at(corrupt_hub_path, secrets).unwrap();
    assert!(clean_recovery.is_none());
    assert_eq!(*reloaded_after_recovery.current(), AppConfig::default());
}

#[test]
fn config_hub_concurrent_readers_and_writers() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("concurrent.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (hub, _) = ConfigHub::open_at(path.clone(), secrets).unwrap();
    let hub = Arc::new(hub);
    let done = Arc::new(AtomicBool::new(false));

    std::thread::scope(|scope| {
        for _ in 0..4 {
            let reader_hub = Arc::clone(&hub);
            let reader_done = Arc::clone(&done);
            scope.spawn(move || {
                let net_rx = reader_hub.subscribe_network();
                let venues_rx = reader_hub.subscribe_venues();
                let pinned_rx = reader_hub.subscribe_pinned_markets();
                let audio_rx = reader_hub.subscribe_audio();
                let mut last_net_gen = 0u64;
                let mut last_venues_gen = 0u64;
                let mut last_lb_cred_gen = 0u64;
                let mut last_kalshi_cred_gen = 0u64;
                let mut last_pinned_gen = 0u64;
                let mut last_audio_gen = 0u64;
                while !reader_done.load(Ordering::Acquire) {
                    let snapshot = reader_hub.current();
                    assert!(snapshot.validate().is_ok());

                    let net_gen = net_rx.borrow().generation;
                    assert!(net_gen >= last_net_gen);
                    last_net_gen = net_gen;

                    let venues_snap = venues_rx.borrow().clone();
                    assert!(venues_snap.generation >= last_venues_gen);
                    assert!(venues_snap.longbridge_credentials_generation >= last_lb_cred_gen);
                    assert!(venues_snap.kalshi_credentials_generation >= last_kalshi_cred_gen);
                    last_venues_gen = venues_snap.generation;
                    last_lb_cred_gen = venues_snap.longbridge_credentials_generation;
                    last_kalshi_cred_gen = venues_snap.kalshi_credentials_generation;

                    let pinned_gen = pinned_rx.borrow().generation;
                    assert!(pinned_gen >= last_pinned_gen);
                    last_pinned_gen = pinned_gen;

                    let audio_snap = audio_rx.borrow().clone();
                    assert!(audio_snap.generation >= last_audio_gen);
                    assert!(audio_snap.settings.validate().is_ok());
                    last_audio_gen = audio_snap.generation;
                    std::thread::yield_now();
                }
            });
        }

        for step in 0..20u16 {
            hub.update(|cfg| {
                cfg.reduce_motion = step % 2 == 0;
                let name = SmolStr::new(format!("node-{step}"));
                let mut proxy = sample_proxy();
                proxy.port = 8000 + step;
                cfg.network.upsert_proxy(name.clone(), proxy)?;
                cfg.network.default_route = ProxyRoute::Named { name };
                cfg.venues.longbridge_has_credentials = step % 3 == 0;
                cfg.venues.kalshi_has_credentials = step % 5 == 0;
                cfg.audio.master_volume = (step % 101) as u8;
                cfg.audio.muted = step % 4 == 0;
                Ok(())
            })
            .unwrap();
            hub.bump_longbridge_credentials();
            hub.bump_kalshi_credentials();
            hub.bump_network_secrets();
        }
        done.store(true, Ordering::Release);
    });

    hub.flush().unwrap();
    let (reopened, recovery) =
        ConfigHub::open_at(path, Arc::new(InMemorySecretStore::new())).unwrap();
    assert!(recovery.is_none());
    assert_eq!(*reopened.current(), *hub.current());
    assert_eq!(
        dir_entry_names(dir.path()),
        vec!["concurrent.json".to_owned()]
    );
}

#[test]
fn secret_keys_and_in_memory_store() {
    let oauth = SecretKey::KytrixOAuth;
    let proxy = SecretKey::ProxyPassword(SmolStr::new_static("corp"));
    let proxy_other = SecretKey::ProxyPassword(SmolStr::new_static("home"));
    let venue = SecretKey::VenueCredential {
        venue: SmolStr::new_static("longbridge"),
        slot: SmolStr::new_static("app_secret"),
    };
    let venue_diff_venue = SecretKey::VenueCredential {
        venue: SmolStr::new_static("okx"),
        slot: SmolStr::new_static("app_secret"),
    };
    let venue_diff_slot = SecretKey::VenueCredential {
        venue: SmolStr::new_static("longbridge"),
        slot: SmolStr::new_static("token"),
    };

    assert_eq!(oauth.storage_key(), "oauth");
    assert_eq!(proxy.storage_key(), "proxy:corp");
    assert_eq!(venue.storage_key(), "venue:longbridge:app_secret");
    assert_ne!(oauth, proxy);
    assert_ne!(proxy, proxy_other);
    assert_ne!(venue, venue_diff_venue);
    assert_ne!(venue, venue_diff_slot);

    let mut keys = AHashSet::new();
    keys.insert(oauth.clone());
    keys.insert(proxy.clone());
    keys.insert(venue.clone());
    assert_eq!(keys.len(), 3);

    let rt = test_runtime();
    rt.block_on(async {
        let store = InMemorySecretStore::new();
        assert_eq!(store.get(&oauth).await.unwrap(), None);
        let unpolled_set = store.set(&oauth, Zeroizing::new("never-polled".to_owned()));
        drop(unpolled_set);
        assert_eq!(store.get(&oauth).await.unwrap(), None);

        store
            .set(&oauth, Zeroizing::new("secret-token-value".to_owned()))
            .await
            .unwrap();
        let unpolled_del = store.delete(&oauth);
        drop(unpolled_del);
        assert!(store.get(&oauth).await.unwrap().is_some());

        let colon_collision = SecretKey::VenueCredential {
            venue: SmolStr::new_static("a:b"),
            slot: SmolStr::new_static("c"),
        };
        assert!(matches!(
            store
                .set(&colon_collision, Zeroizing::new("x".to_owned()))
                .await,
            Err(SecretError::InvalidKey { .. })
        ));
        assert!(matches!(
            store.get(&colon_collision).await,
            Err(SecretError::InvalidKey { .. })
        ));
        assert!(matches!(
            store.delete(&colon_collision).await,
            Err(SecretError::InvalidKey { .. })
        ));
        let debug_text = format!("{store:?}");
        assert!(debug_text.contains("count: 1"));
        assert!(!debug_text.contains("secret-token-value"));
        assert_eq!(
            store
                .get(&oauth)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("secret-token-value")
        );

        let exact_limit = Zeroizing::new("a".repeat(MAX_SECRET_BYTES));
        store.set(&proxy, exact_limit).await.unwrap();
        assert_eq!(
            store.get(&proxy).await.unwrap().unwrap().len(),
            MAX_SECRET_BYTES
        );

        let oversized = Zeroizing::new("a".repeat(MAX_SECRET_BYTES + 1));
        assert!(matches!(
            store.set(&venue, oversized).await,
            Err(SecretError::TooLarge {
                actual,
                limit: MAX_SECRET_BYTES
            }) if actual == MAX_SECRET_BYTES + 1
        ));

        store.delete(&oauth).await.unwrap();
        assert_eq!(store.get(&oauth).await.unwrap(), None);
        store.delete(&oauth).await.unwrap();
    });
}

#[test]
fn keyring_error_mapping_and_store_constructors() {
    assert!(matches!(
        SecretError::from(KeyringError::Unavailable(SmolStr::new_static("locked"))),
        SecretError::Unavailable { reason } if reason == "locked"
    ));
    assert!(matches!(
        SecretError::from(KeyringError::Io(SmolStr::new_static("pipe broken"))),
        SecretError::Io { reason } if reason == "pipe broken"
    ));

    let rt = test_runtime();
    let default_store = KeyringSecretStore::new(rt.handle().clone());
    assert_eq!(default_store.service(), DEFAULT_KEYRING_SERVICE);
    assert!(format!("{default_store:?}").contains(DEFAULT_KEYRING_SERVICE));

    let custom_store = KeyringSecretStore::with_service(rt.handle().clone(), "custom.service");
    assert_eq!(custom_store.service(), "custom.service");
}

#[test]
fn keyring_secret_store_mock_fault_matrix_and_cancellation() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    let backend = Arc::new(MockKeyringBackend::new());
    let store = Arc::new(KeyringSecretStore::with_backend(
        handle,
        Arc::clone(&backend),
        "test.service",
    ));
    assert_eq!(store.service(), "test.service");
    assert!(format!("{store:?}").contains("test.service"));

    rt.block_on(async {
        let key = SecretKey::ProxyPassword(SmolStr::new_static("corp"));
        assert_eq!(store.get(&key).await.unwrap(), None);
        store
            .set(&key, Zeroizing::new("pw123".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("pw123")
        );

        let calls_before_oversized = backend.call_count();
        let oversized = Zeroizing::new("x".repeat(MAX_SECRET_BYTES + 1));
        assert!(matches!(
            store.set(&key, oversized).await,
            Err(SecretError::TooLarge {
                actual,
                limit: MAX_SECRET_BYTES
            }) if actual == MAX_SECRET_BYTES + 1
        ));
        assert_eq!(backend.call_count(), calls_before_oversized);

        store.delete(&key).await.unwrap();
        assert_eq!(store.get(&key).await.unwrap(), None);

        let valid_proxy = SecretKey::ProxyPassword(SmolStr::new_static("corp"));
        assert!(backend.validate_and_gate("test.service", "ok").is_ok());
        assert!(matches!(
            backend.validate_and_gate("", "ok"),
            Err(KeyringError::Io(_))
        ));
        assert!(matches!(
            backend.validate_and_gate("test.service", ""),
            Err(KeyringError::Io(_))
        ));
        let empty_service_store =
            KeyringSecretStore::with_backend(rt.handle().clone(), Arc::clone(&backend), "");
        assert!(matches!(
            empty_service_store.get(&valid_proxy).await,
            Err(SecretError::Io { .. })
        ));

        let empty_proxy = SecretKey::ProxyPassword(SmolStr::new_static(""));
        assert!(matches!(
            store.get(&empty_proxy).await,
            Err(SecretError::InvalidKey { .. })
        ));

        let bad_char_key = SecretKey::ProxyPassword(SmolStr::new_static("bad/name\n"));
        assert!(matches!(
            store.get(&bad_char_key).await,
            Err(SecretError::InvalidKey { .. })
        ));
        assert!(matches!(
            store
                .set(&bad_char_key, Zeroizing::new("v".to_owned()))
                .await,
            Err(SecretError::InvalidKey { .. })
        ));
        assert!(matches!(
            store.delete(&bad_char_key).await,
            Err(SecretError::InvalidKey { .. })
        ));

        let too_long_key = SecretKey::ProxyPassword(SmolStr::new("a".repeat(200)));
        assert!(matches!(
            store
                .set(&too_long_key, Zeroizing::new("v".to_owned()))
                .await,
            Err(SecretError::InvalidKey { .. })
        ));

        backend.set_error(Some(|| {
            KeyringError::Unavailable(SmolStr::new_static("locked"))
        }));
        assert!(matches!(
            store.get(&key).await,
            Err(SecretError::Unavailable { .. })
        ));
        assert!(matches!(
            store.set(&key, Zeroizing::new("a".to_owned())).await,
            Err(SecretError::Unavailable { .. })
        ));
        assert!(matches!(
            store.delete(&key).await,
            Err(SecretError::Unavailable { .. })
        ));

        backend.set_error(Some(|| KeyringError::Io(SmolStr::new_static("io fail"))));
        assert!(matches!(store.get(&key).await, Err(SecretError::Io { .. })));
        assert!(matches!(
            store.set(&key, Zeroizing::new("a".to_owned())).await,
            Err(SecretError::Io { .. })
        ));
        assert!(matches!(
            store.delete(&key).await,
            Err(SecretError::Io { .. })
        ));
        backend.set_error(None);

        backend.set_panic(true);
        assert!(matches!(store.get(&key).await, Err(SecretError::Join(_))));
        assert!(matches!(
            store.set(&key, Zeroizing::new("a".to_owned())).await,
            Err(SecretError::Join(_))
        ));
        assert!(matches!(
            store.delete(&key).await,
            Err(SecretError::Join(_))
        ));
        backend.set_panic(false);

        let gate = Arc::new(BlockingGate::new());
        backend.set_gate(Some(Arc::clone(&gate)));
        let cancelled_store = Arc::clone(&store);
        let cancelled_key = key.clone();
        let task = tokio::spawn(async move {
            cancelled_store
                .set(&cancelled_key, Zeroizing::new("in-flight".to_owned()))
                .await
        });
        let wait_gate = Arc::clone(&gate);
        rt.handle()
            .spawn_blocking(move || wait_gate.wait_until_entered())
            .await
            .unwrap();
        task.abort();
        let abort_err = task.await.unwrap_err();
        assert!(abort_err.is_cancelled());

        backend.set_gate(None);
        gate.release();
        let finish_gate = Arc::clone(&gate);
        rt.handle()
            .spawn_blocking(move || finish_gate.wait_until_finished())
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("in-flight")
        );

        store
            .set(&key, Zeroizing::new("post-cancel".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("post-cancel")
        );
    });
}

#[test]
fn keyring_secret_store_windows_utf16_chunking_kalshi_pem_oauth_and_rollback() {
    let rt = test_runtime();
    let backend = Arc::new(MockKeyringBackend::with_windows_utf16_limit());
    let store =
        KeyringSecretStore::with_backend(rt.handle().clone(), Arc::clone(&backend), "test.windows");

    rt.block_on(async {
        let kalshi_key = SecretKey::VenueCredential {
            venue: SmolStr::new_static("kalshi"),
            slot: SmolStr::new_static("rsa_private_key"),
        };
        let kalshi_pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
            "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQC0123456789abc\n".repeat(25)
        );
        assert!(kalshi_pem.len() > 1600 && kalshi_pem.len() < 2000);
        assert!(kalshi_pem.encode_utf16().count() * 2 > 2560);

        store
            .set(&kalshi_key, Zeroizing::new(kalshi_pem.clone()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&kalshi_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(kalshi_pem.as_str())
        );
        assert_eq!(backend.entry_count(), 3);

        let oauth_key = SecretKey::KytrixOAuth;
        let max_oauth = "A".repeat(MAX_SECRET_BYTES);
        store
            .set(&oauth_key, Zeroizing::new(max_oauth.clone()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&oauth_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(max_oauth.as_str())
        );

        let multibyte = "中😀".repeat(585);
        assert!(multibyte.len() > KEYRING_CHUNK_BYTES * 3 && multibyte.len() <= MAX_SECRET_BYTES);
        store
            .set(&oauth_key, Zeroizing::new(multibyte.clone()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&oauth_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(multibyte.as_str())
        );

        let shrunk = "B".repeat(KEYRING_CHUNK_BYTES + 20);
        store
            .set(&oauth_key, Zeroizing::new(shrunk.clone()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&oauth_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(shrunk.as_str())
        );
        assert_eq!(backend.entry_count(), 6);

        let prefix_secret = "\x1ekytrix:chunked:v1:2";
        store
            .set(&oauth_key, Zeroizing::new(prefix_secret.to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&oauth_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(prefix_secret)
        );

        store
            .set(&kalshi_key, Zeroizing::new("short-key".to_owned()))
            .await
            .unwrap();
        assert_eq!(
            store
                .get(&kalshi_key)
                .await
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("short-key")
        );
        assert_eq!(backend.entry_count(), 3);

        store.delete(&oauth_key).await.unwrap();
        store.delete(&kalshi_key).await.unwrap();
        assert_eq!(backend.entry_count(), 0);

        store
            .set(&kalshi_key, Zeroizing::new(kalshi_pem.clone()))
            .await
            .unwrap();
        backend.remove_raw("test.windows", "venue:kalshi:rsa_private_key#1");
        assert!(matches!(
            store.get(&kalshi_key).await,
            Err(SecretError::Io { .. })
        ));
        store.delete(&kalshi_key).await.unwrap();
        assert_eq!(backend.entry_count(), 0);

        backend.set_fail_on_account(Some("venue:kalshi:rsa_private_key#1"));
        assert!(matches!(
            store
                .set(&kalshi_key, Zeroizing::new(kalshi_pem.clone()))
                .await,
            Err(SecretError::Io { .. })
        ));
        assert_eq!(backend.entry_count(), 0);

        backend.set_fail_on_account(Some("venue:kalshi:rsa_private_key"));
        assert!(matches!(
            store.set(&kalshi_key, Zeroizing::new(kalshi_pem)).await,
            Err(SecretError::Io { .. })
        ));
        assert_eq!(backend.entry_count(), 0);
        backend.set_fail_on_account(None);
    });
}

proptest! {
    #[test]
    fn proptest_data_time_zone_bounds_and_json_roundtrip(hours in any::<i8>()) {
        let in_bounds = (DataTimeZone::MIN_HOURS..=DataTimeZone::MAX_HOURS).contains(&hours);
        let constructed = DataTimeZone::new(hours);
        let parsed = serde_json::from_str::<DataTimeZone>(&hours.to_string());
        if in_bounds {
            let tz = constructed.unwrap();
            prop_assert_eq!(tz.hours(), hours);
            prop_assert_eq!(tz.utc_offset(), UtcOffset::from_hms(hours, 0, 0).unwrap());
            let encoded = serde_json::to_string(&tz).unwrap();
            prop_assert_eq!(serde_json::from_str::<DataTimeZone>(&encoded).unwrap(), tz);
            prop_assert_eq!(parsed.unwrap(), tz);
        } else {
            let is_invalid_tz = matches!(
                constructed,
                Err(ConfigError::InvalidTimeZone { offset }) if offset == hours
            );
            prop_assert!(is_invalid_tz);
            prop_assert!(parsed.is_err());
        }
    }

    #[test]
    fn proptest_proxy_name_validation_boundaries(name in "[\\x00-\\x7f]{0,80}") {
        let expected_valid = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
        let mut net = NetworkSettings::default();
        let res = net.upsert_proxy(SmolStr::new(&name), sample_proxy());
        prop_assert_eq!(res.is_ok(), expected_valid);
        if expected_valid {
            prop_assert!(net.validate().is_ok());
        } else {
            let is_invalid_name = matches!(res, Err(ConfigError::InvalidProxyName { .. }));
            prop_assert!(is_invalid_name);
        }
    }

    #[test]
    fn proptest_app_config_json_roundtrip(cfg in arb_app_config()) {
        prop_assert!(cfg.validate().is_ok());
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        let decoded: AppConfig = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(decoded, cfg);
    }

    #[test]
    fn proptest_pinned_markets_validation_boundaries(
        mics in prop::collection::vec("[A-Za-z0-9_.-]{0,20}", 0..7)
    ) {
        let smol_mics: Vec<SmolStr> = mics.iter().map(SmolStr::new).collect();
        let res = validate_pinned_markets(&smol_mics);
        if smol_mics.len() > MAX_PINNED_MARKETS {
            let is_too_many = matches!(
                res,
                Err(ConfigError::TooManyPinnedMarkets { actual, max })
                    if actual == smol_mics.len() && max == MAX_PINNED_MARKETS
            );
            prop_assert!(is_too_many);
        } else {
            let mut expected_err = None;
            for (idx, mic) in smol_mics.iter().enumerate() {
                if !is_valid_market_mic(mic.as_str()) {
                    expected_err = Some("invalid");
                    break;
                }
                if smol_mics[..idx].iter().any(|prev| prev == mic) {
                    expected_err = Some("duplicate");
                    break;
                }
            }
            match expected_err {
                None => prop_assert!(res.is_ok()),
                Some("invalid") => {
                    let is_invalid = matches!(res, Err(ConfigError::InvalidMarketMic { .. }));
                    prop_assert!(is_invalid);
                }
                Some("duplicate") => {
                    let is_dup = matches!(res, Err(ConfigError::DuplicatePinnedMarket { .. }));
                    prop_assert!(is_dup);
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn proptest_audio_settings_volume_bounds(
        muted in any::<bool>(),
        master_volume in any::<u8>(),
        alerts_volume in any::<u8>(),
    ) {
        let settings = AudioSettings {
            muted,
            master_volume,
            alerts_volume,
            cue_overrides: BTreeMap::new(),
        };
        let res = settings.validate();
        if master_volume > 100 {
            let is_master_err = matches!(
                res,
                Err(ConfigError::InvalidAudioVolume {
                    field: "master_volume",
                    value,
                }) if value == master_volume
            );
            prop_assert!(is_master_err);
        } else if alerts_volume > 100 {
            let is_alerts_err = matches!(
                res,
                Err(ConfigError::InvalidAudioVolume {
                    field: "alerts_volume",
                    value,
                }) if value == alerts_volume
            );
            prop_assert!(is_alerts_err);
        } else {
            prop_assert!(res.is_ok());
        }
    }

    #[test]
    fn proptest_audio_settings_cue_override_validation(
        cue_id in "[ \\t\\na-z0-9._-]{0,16}",
        preset_id in "[ \\t\\na-z0-9_-]{0,16}",
    ) {
        let mut settings = AudioSettings::default();
        settings
            .cue_overrides
            .insert(SmolStr::new(&cue_id), SmolStr::new(&preset_id));
        let expected_valid = !cue_id.is_empty()
            && !preset_id.is_empty()
            && cue_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            && preset_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        let res = settings.validate();
        prop_assert_eq!(res.is_ok(), expected_valid);
        if !expected_valid {
            let is_cue_err = matches!(
                res,
                Err(ConfigError::InvalidAudioCueOverride { cue_id: err_cue }) if err_cue == cue_id
            );
            prop_assert!(is_cue_err);
        }
    }

    #[test]
    fn proptest_audio_settings_json_roundtrip(audio in arb_audio_settings()) {
        prop_assert!(audio.validate().is_ok());
        let json = serde_json::to_string(&audio).unwrap();
        let decoded: AudioSettings = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(decoded, audio);
    }

    #[test]
    fn proptest_secret_key_validated_storage_key_injective(
        v1 in "[A-Za-z0-9._-]{1,12}",
        s1 in "[A-Za-z0-9._-]{1,12}",
        v2 in "[A-Za-z0-9._-]{1,12}",
        s2 in "[A-Za-z0-9._-]{1,12}",
    ) {
        let k1 = SecretKey::VenueCredential {
            venue: SmolStr::new(&v1),
            slot: SmolStr::new(&s1),
        };
        let k2 = SecretKey::VenueCredential {
            venue: SmolStr::new(&v2),
            slot: SmolStr::new(&s2),
        };
        let sk1 = k1.validated_storage_key().unwrap();
        let sk2 = k2.validated_storage_key().unwrap();
        prop_assert_eq!(k1 == k2, sk1 == sk2);
        prop_assert_eq!(sk1, k1.storage_key());
    }

    #[test]
    fn proptest_proxy_host_rejects_control_whitespace_and_injection(host in "[\\x00-\\x7f]{0,40}") {
        let ok = is_valid_proxy_host(&host);
        if host.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'@' | b'/' | b'?' | b'#')) {
            prop_assert!(!ok);
        }
    }

    #[test]
    fn proptest_config_hub_disk_roundtrip(cfg in arb_app_config()) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("prop_hub.json");
        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let (hub, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
        prop_assert!(recovery.is_none());

        hub.update(|target| {
            *target = cfg.clone();
            Ok(())
        })
        .unwrap();
        hub.flush().unwrap();
        prop_assert_eq!(dir_entry_names(dir.path()), vec!["prop_hub.json".to_owned()]);

        let (reopened, reopened_recovery) = ConfigHub::open_at(path, secrets).unwrap();
        prop_assert!(reopened_recovery.is_none());
        prop_assert_eq!((*reopened.current()).clone(), cfg);
    }
}

#[test]
fn config_hub_longbridge_credentials_generation_isolation() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("isolation.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
    let (hub, _) = ConfigHub::open_at(path, secrets).unwrap();

    let mut venues_rx = hub.subscribe_venues();
    let mut net_rx = hub.subscribe_network();
    assert_eq!(venues_rx.borrow().generation, 1);
    assert_eq!(venues_rx.borrow().longbridge_credentials_generation, 1);
    assert_eq!(net_rx.borrow().generation, 1);

    hub.update(|cfg| {
        cfg.venues.binance_spot_http = BinanceSpotHttpOrigin::Api1;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 2);
    assert_eq!(snap.longbridge_credentials_generation, 1);
    assert_eq!(snap.settings.binance_spot_http, BinanceSpotHttpOrigin::Api1);

    hub.update(|cfg| {
        cfg.venues.binance_spot_ws = BinanceSpotWsOrigin::Port443;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 3);
    assert_eq!(snap.longbridge_credentials_generation, 1);
    assert_eq!(snap.settings.binance_spot_ws, BinanceSpotWsOrigin::Port443);

    hub.update(|cfg| {
        cfg.venues.okx_region = OkxRegion::UnitedStatesAustralia;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 4);
    assert_eq!(snap.longbridge_credentials_generation, 1);
    assert_eq!(snap.settings.okx_region, OkxRegion::UnitedStatesAustralia);

    hub.update(|cfg| {
        cfg.venues.longbridge_region = LongbridgeRegion::China;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 5);
    assert_eq!(snap.longbridge_credentials_generation, 1);
    assert_eq!(snap.settings.longbridge_region, LongbridgeRegion::China);

    hub.update(|cfg| {
        cfg.venues.longbridge_has_credentials = true;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 6);
    assert_eq!(snap.longbridge_credentials_generation, 2);
    assert!(snap.settings.longbridge_has_credentials);

    hub.update(|cfg| {
        cfg.venues.longbridge_has_credentials = false;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 7);
    assert_eq!(snap.longbridge_credentials_generation, 3);
    assert!(!snap.settings.longbridge_has_credentials);

    let bumped_cred_gen = hub.bump_longbridge_credentials();
    assert_eq!(bumped_cred_gen, 4);
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 8);
    assert_eq!(snap.longbridge_credentials_generation, 4);
    assert_eq!(snap.kalshi_credentials_generation, 1);
    assert!(!net_rx.has_changed().unwrap());

    hub.update(|cfg| {
        cfg.venues.kalshi_has_credentials = true;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 9);
    assert_eq!(snap.longbridge_credentials_generation, 4);
    assert_eq!(snap.kalshi_credentials_generation, 2);
    assert!(snap.settings.kalshi_has_credentials);

    hub.update(|cfg| {
        cfg.venues.kalshi_has_credentials = false;
        Ok(())
    })
    .unwrap();
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 10);
    assert_eq!(snap.longbridge_credentials_generation, 4);
    assert_eq!(snap.kalshi_credentials_generation, 3);
    assert!(!snap.settings.kalshi_has_credentials);

    let bumped_kalshi_gen = hub.bump_kalshi_credentials();
    assert_eq!(bumped_kalshi_gen, 4);
    assert!(venues_rx.has_changed().unwrap());
    let snap = venues_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 11);
    assert_eq!(snap.longbridge_credentials_generation, 4);
    assert_eq!(snap.kalshi_credentials_generation, 4);
    assert!(!net_rx.has_changed().unwrap());

    let bumped_net_gen = hub.bump_network_secrets();
    assert_eq!(bumped_net_gen, 2);
    assert!(net_rx.has_changed().unwrap());
    let net_snap = net_rx.borrow_and_update().clone();
    assert_eq!(net_snap.generation, 2);
    assert_eq!(net_snap.settings, NetworkSettings::default());
    assert!(!venues_rx.has_changed().unwrap());
}

#[test]
fn pinned_markets_defaults_validation_and_hub_isolation() {
    assert_eq!(MAX_PINNED_MARKETS, 5);
    assert_eq!(DEFAULT_PINNED_MARKETS, ["XNYS", "XLON", "XSHG", "FX"]);
    let defaults = default_pinned_markets();
    assert_eq!(defaults, ["XNYS", "XLON", "XSHG", "FX"]);
    assert_eq!(AppConfig::default().pinned_markets, defaults);

    let from_empty_obj: AppConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(from_empty_obj, AppConfig::default());
    assert_eq!(from_empty_obj.pinned_markets, defaults);

    let from_explicit_empty: AppConfig = serde_json::from_str(r#"{"pinned_markets":[]}"#).unwrap();
    assert!(from_explicit_empty.pinned_markets.is_empty());
    assert!(from_explicit_empty.validate().is_ok());

    assert!(is_valid_market_mic("A"));
    assert!(is_valid_market_mic("XNYS"));
    assert!(is_valid_market_mic("M123456789012345"));
    assert!(!is_valid_market_mic(""));
    assert!(!is_valid_market_mic("M1234567890123456"));
    assert!(!is_valid_market_mic("xnys"));
    assert!(!is_valid_market_mic("US-EQ"));
    assert!(!is_valid_market_mic("FX "));

    for valid in [
        vec![],
        vec![SmolStr::new_static("XNYS")],
        vec![SmolStr::new_static("XNYS"), SmolStr::new_static("FX")],
        vec![
            SmolStr::new_static("XNYS"),
            SmolStr::new_static("XLON"),
            SmolStr::new_static("XSHG"),
        ],
        defaults.clone(),
        vec![
            SmolStr::new_static("XNYS"),
            SmolStr::new_static("XLON"),
            SmolStr::new_static("XSHG"),
            SmolStr::new_static("FX"),
            SmolStr::new_static("XNAS"),
        ],
    ] {
        assert!(validate_pinned_markets(&valid).is_ok());
    }

    assert!(matches!(
        validate_pinned_markets(&[
            SmolStr::new_static("XNYS"),
            SmolStr::new_static("XLON"),
            SmolStr::new_static("XSHG"),
            SmolStr::new_static("FX"),
            SmolStr::new_static("XNAS"),
            SmolStr::new_static("XCME"),
        ]),
        Err(ConfigError::TooManyPinnedMarkets { actual: 6, max: 5 })
    ));
    assert!(matches!(
        validate_pinned_markets(&[
            SmolStr::new_static("XNYS"),
            SmolStr::new_static("XNYS"),
        ]),
        Err(ConfigError::DuplicatePinnedMarket { mic }) if mic == "XNYS"
    ));
    for bad in ["", "xnys", "bad-mic", "TOO_LONG_MIC_12345"] {
        assert!(matches!(
            validate_pinned_markets(&[SmolStr::new(bad)]),
            Err(ConfigError::InvalidMarketMic { mic }) if mic == bad
        ));
    }

    let mut invalid_cfg = AppConfig {
        pinned_markets: vec![SmolStr::new_static("bad")],
        ..AppConfig::default()
    };
    assert!(matches!(
        invalid_cfg.validate(),
        Err(ConfigError::InvalidMarketMic { .. })
    ));
    invalid_cfg.pinned_markets = defaults.clone();
    invalid_cfg.network.default_route = ProxyRoute::Named {
        name: SmolStr::new_static("missing"),
    };
    assert!(matches!(
        invalid_cfg.validate(),
        Err(ConfigError::UnknownProxy { .. })
    ));

    let dir = TempDir::new().unwrap();
    let bad_disk_path = dir.path().join("bad_pinned.json");
    let bad_disk_cfg = AppConfig {
        pinned_markets: vec![SmolStr::new_static("XNYS"), SmolStr::new_static("XNYS")],
        ..AppConfig::default()
    };
    save_atomic(&bad_disk_path, &bad_disk_cfg).unwrap();
    let (recovered_pinned_hub, pinned_recovery) =
        ConfigHub::open_at(bad_disk_path, Arc::new(InMemorySecretStore::new())).unwrap();
    assert_eq!(*recovered_pinned_hub.current(), AppConfig::default());
    let pinned_recovery = pinned_recovery.unwrap();
    assert!(pinned_recovery.reason.contains("XNYS"));
    assert!(pinned_recovery.backup_path.exists());

    let hub_path = dir.path().join("pinned_hub.json");
    let (hub, _) = ConfigHub::open_at(hub_path, Arc::new(InMemorySecretStore::new())).unwrap();
    let mut pinned_rx = hub.subscribe_pinned_markets();
    let mut net_rx = hub.subscribe_network();
    assert_eq!(pinned_rx.borrow().generation, 1);
    assert_eq!(pinned_rx.borrow().mics.as_ref(), defaults.as_slice());

    hub.update(|cfg| {
        cfg.locale = Locale::ZhCn;
        cfg.network.default_route = ProxyRoute::System;
        Ok(())
    })
    .unwrap();
    assert!(net_rx.has_changed().unwrap());
    let _ = net_rx.borrow_and_update();
    assert!(!pinned_rx.has_changed().unwrap());
    assert_eq!(pinned_rx.borrow().generation, 1);

    hub.update(|cfg| {
        cfg.pinned_markets = defaults.clone();
        Ok(())
    })
    .unwrap();
    assert!(!pinned_rx.has_changed().unwrap());
    assert_eq!(pinned_rx.borrow().generation, 1);

    hub.update(|cfg| {
        cfg.pinned_markets = vec![SmolStr::new_static("XCME"), SmolStr::new_static("XHKG")];
        Ok(())
    })
    .unwrap();
    assert!(pinned_rx.has_changed().unwrap());
    let snap = pinned_rx.borrow_and_update().clone();
    assert_eq!(snap.generation, 2);
    assert_eq!(
        snap.mics.as_ref(),
        [SmolStr::new_static("XCME"), SmolStr::new_static("XHKG")]
    );
    assert!(!net_rx.has_changed().unwrap());

    assert!(matches!(
        hub.update(|cfg| {
            cfg.pinned_markets.push(SmolStr::new_static("bad-mic"));
            Ok(())
        }),
        Err(ConfigError::InvalidMarketMic { .. })
    ));
    assert!(!pinned_rx.has_changed().unwrap());
    assert_eq!(
        hub.current().pinned_markets,
        [SmolStr::new_static("XCME"), SmolStr::new_static("XHKG")]
    );

    hub.update(|cfg| {
        cfg.pinned_markets.clear();
        Ok(())
    })
    .unwrap();
    assert!(pinned_rx.has_changed().unwrap());
    let empty_snap = pinned_rx.borrow_and_update().clone();
    assert_eq!(empty_snap.generation, 3);
    assert!(empty_snap.mics.is_empty());
}

#[test]
fn config_hub_drop_flushes_pending_and_coalesces_rapid_updates() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("drop_flush.json");
    let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());

    let err_a = PersistError {
        seq: 1,
        message: SmolStr::new_static("disk full"),
    };
    let err_b = err_a.clone();
    assert_eq!(err_a, err_b);
    assert!(format!("{err_a:?}").contains("disk full"));

    let (hub, recovery) = ConfigHub::open_at(path.clone(), Arc::clone(&secrets)).unwrap();
    assert!(recovery.is_none());
    hub.flush().unwrap();

    for step in 0..64u8 {
        hub.update(|cfg| {
            cfg.reduce_motion = step % 2 == 1;
            cfg.audio.master_volume = step;
            Ok(())
        })
        .unwrap();
    }
    let expected = (*hub.current()).clone();
    assert_eq!(expected.audio.master_volume, 63);
    assert!(expected.reduce_motion);

    drop(hub);

    let (reopened, reopened_recovery) = ConfigHub::open_at(path, secrets).unwrap();
    assert!(reopened_recovery.is_none());
    assert_eq!(*reopened.current(), expected);
    assert_eq!(
        dir_entry_names(dir.path()),
        vec!["drop_flush.json".to_owned()]
    );
}
