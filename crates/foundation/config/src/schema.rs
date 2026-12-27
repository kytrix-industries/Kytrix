use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv6Addr},
    path::PathBuf,
};

use i18n::locale::Locale;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smol_str::SmolStr;
use time::UtcOffset;
use url::Url;

use crate::error::ConfigError;

pub const MAX_PROXIES: usize = 256;
pub const MAX_ROUTE_OVERRIDES: usize = 256;
pub const MAX_AUDIO_CUE_OVERRIDES: usize = 256;
pub const MAX_PROXY_HOST_LEN: usize = 255;
pub const MAX_AUDIO_ID_LEN: usize = 128;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MarketColorScheme {
    #[default]
    #[serde(rename = "international")]
    International,
    #[serde(rename = "asia")]
    Asia,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DataTimeZone(i8);

impl DataTimeZone {
    pub const MIN_HOURS: i8 = -12;
    pub const MAX_HOURS: i8 = 14;
    pub const UTC: Self = Self(0);

    pub fn new(hours: i8) -> Result<Self, ConfigError> {
        if !(Self::MIN_HOURS..=Self::MAX_HOURS).contains(&hours) {
            return Err(ConfigError::InvalidTimeZone { offset: hours });
        }
        Ok(Self(hours))
    }

    pub const fn hours(self) -> i8 {
        self.0
    }

    pub fn utc_offset(self) -> UtcOffset {
        UtcOffset::from_hms(self.0, 0, 0).expect("validated data time zone offset")
    }
}

impl Serialize for DataTimeZone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i8(self.0)
    }
}

impl<'de> Deserialize<'de> for DataTimeZone {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hours = i8::deserialize(deserializer)?;
        Self::new(hours).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinkedAccountMeta {
    pub provider: SmolStr,
    pub display_handle: Option<SmolStr>,
    #[serde(default)]
    pub avatar_url: Option<SmolStr>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AccountMeta {
    pub user_id: SmolStr,
    pub display_name: SmolStr,
    pub plan: SmolStr,
    #[serde(default)]
    pub identities: Vec<LinkedAccountMeta>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ProxyProtocol {
    #[serde(rename = "http")]
    Http,
    #[serde(rename = "socks5")]
    Socks5,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NamedProxyConfig {
    pub protocol: ProxyProtocol,
    pub host: SmolStr,
    pub port: u16,
    #[serde(default)]
    pub username: Option<SmolStr>,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default)]
    pub resolve_dns_at_remote: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ProxyRoute {
    #[default]
    #[serde(rename = "direct")]
    Direct,
    #[serde(rename = "system")]
    System,
    #[serde(rename = "named")]
    Named { name: SmolStr },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSettings {
    pub proxies: BTreeMap<SmolStr, NamedProxyConfig>,
    pub default_route: ProxyRoute,
    pub route_overrides: BTreeMap<SmolStr, ProxyRoute>,
}

impl NetworkSettings {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.proxies.len() > MAX_PROXIES {
            return Err(ConfigError::TooManyEntries {
                field: "network.proxies",
                actual: self.proxies.len(),
                max: MAX_PROXIES,
            });
        }
        if self.route_overrides.len() > MAX_ROUTE_OVERRIDES {
            return Err(ConfigError::TooManyEntries {
                field: "network.route_overrides",
                actual: self.route_overrides.len(),
                max: MAX_ROUTE_OVERRIDES,
            });
        }
        for (name, cfg) in &self.proxies {
            validate_proxy_entry(name, cfg)?;
        }
        self.validate_route(&self.default_route)?;
        for route in self.route_overrides.values() {
            self.validate_route(route)?;
        }
        Ok(())
    }

    pub fn upsert_proxy(
        &mut self,
        name: SmolStr,
        cfg: NamedProxyConfig,
    ) -> Result<(), ConfigError> {
        validate_proxy_entry(&name, &cfg)?;
        if !self.proxies.contains_key(&name) && self.proxies.len() >= MAX_PROXIES {
            return Err(ConfigError::TooManyEntries {
                field: "network.proxies",
                actual: self.proxies.len() + 1,
                max: MAX_PROXIES,
            });
        }
        self.proxies.insert(name, cfg);
        Ok(())
    }

    pub fn remove_proxy(&mut self, name: &str) -> Result<NamedProxyConfig, ConfigError> {
        if matches!(&self.default_route, ProxyRoute::Named { name: target } if target == name) {
            return Err(ConfigError::ProxyInUse {
                name: SmolStr::new(name),
                reference: SmolStr::new_static("default_route"),
            });
        }
        for (route_key, route) in &self.route_overrides {
            if matches!(route, ProxyRoute::Named { name: target } if target == name) {
                return Err(ConfigError::ProxyInUse {
                    name: SmolStr::new(name),
                    reference: route_key.clone(),
                });
            }
        }
        self.proxies
            .remove(name)
            .ok_or_else(|| ConfigError::UnknownProxy {
                name: SmolStr::new(name),
            })
    }

    pub fn route_for(&self, key: &str) -> &ProxyRoute {
        self.route_overrides.get(key).unwrap_or(&self.default_route)
    }

    fn validate_route(&self, route: &ProxyRoute) -> Result<(), ConfigError> {
        if let ProxyRoute::Named { name } = route
            && !self.proxies.contains_key(name)
        {
            return Err(ConfigError::UnknownProxy { name: name.clone() });
        }
        Ok(())
    }
}

pub fn is_valid_proxy_host(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_PROXY_HOST_LEN {
        return false;
    }
    if host
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<Ipv6Addr>().is_ok();
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn validate_proxy_entry(name: &str, cfg: &NamedProxyConfig) -> Result<(), ConfigError> {
    if !is_valid_proxy_name(name) {
        return Err(ConfigError::InvalidProxyName {
            name: SmolStr::new(name),
        });
    }
    if cfg.host.trim().is_empty() {
        return Err(ConfigError::EmptyProxyHost {
            name: SmolStr::new(name),
        });
    }
    if !is_valid_proxy_host(cfg.host.as_str()) {
        return Err(ConfigError::InvalidProxyHost {
            name: SmolStr::new(name),
            host: cfg.host.clone(),
        });
    }
    if cfg.port == 0 {
        return Err(ConfigError::ZeroProxyPort {
            name: SmolStr::new(name),
        });
    }
    Ok(())
}

fn is_valid_proxy_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BinanceSpotHttpOrigin {
    #[default]
    #[serde(rename = "https://api.binance.com")]
    Api,
    #[serde(rename = "https://api1.binance.com")]
    Api1,
    #[serde(rename = "https://api2.binance.com")]
    Api2,
    #[serde(rename = "https://api3.binance.com")]
    Api3,
    #[serde(rename = "https://api4.binance.com")]
    Api4,
}

impl BinanceSpotHttpOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Api => "https://api.binance.com",
            Self::Api1 => "https://api1.binance.com",
            Self::Api2 => "https://api2.binance.com",
            Self::Api3 => "https://api3.binance.com",
            Self::Api4 => "https://api4.binance.com",
        }
    }

    pub fn url(self) -> Url {
        Url::parse(self.as_str()).expect("static binance http origin is valid url")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BinanceSpotWsOrigin {
    #[default]
    #[serde(rename = "wss://stream.binance.com:9443")]
    Port9443,
    #[serde(rename = "wss://stream.binance.com:443")]
    Port443,
}

impl BinanceSpotWsOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Port9443 => "wss://stream.binance.com:9443",
            Self::Port443 => "wss://stream.binance.com:443",
        }
    }

    pub fn url(self) -> Url {
        Url::parse(self.as_str()).expect("static binance ws origin is valid url")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum OkxRegion {
    #[default]
    #[serde(rename = "global")]
    Global,
    #[serde(rename = "us-au")]
    UnitedStatesAustralia,
    #[serde(rename = "eu")]
    Europe,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum LongbridgeRegion {
    #[default]
    #[serde(rename = "global")]
    Global,
    #[serde(rename = "china")]
    China,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VenueSettings {
    pub binance_spot_http: BinanceSpotHttpOrigin,
    pub binance_spot_ws: BinanceSpotWsOrigin,
    pub okx_region: OkxRegion,
    pub longbridge_region: LongbridgeRegion,
    pub longbridge_has_credentials: bool,
    #[serde(default)]
    pub kalshi_has_credentials: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum DownloadSite {
    #[default]
    #[serde(rename = "hugging_face")]
    HuggingFace,
    #[serde(rename = "model_scope")]
    ModelScope,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    pub model_directory: Option<PathBuf>,
    pub selected_model_id: Option<SmolStr>,
    pub download_site: DownloadSite,
}

pub const MAX_PINNED_MARKETS: usize = 5;
pub const DEFAULT_PINNED_MARKETS: [&str; 4] = ["XNYS", "XLON", "XSHG", "FX"];

pub fn default_pinned_markets() -> Vec<SmolStr> {
    DEFAULT_PINNED_MARKETS
        .into_iter()
        .map(SmolStr::new_static)
        .collect()
}

pub fn is_valid_market_mic(mic: &str) -> bool {
    !mic.is_empty()
        && mic.len() <= 16
        && mic
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

pub fn validate_pinned_markets(mics: &[SmolStr]) -> Result<(), ConfigError> {
    if mics.len() > MAX_PINNED_MARKETS {
        return Err(ConfigError::TooManyPinnedMarkets {
            actual: mics.len(),
            max: MAX_PINNED_MARKETS,
        });
    }
    for (idx, mic) in mics.iter().enumerate() {
        if !is_valid_market_mic(mic.as_str()) {
            return Err(ConfigError::InvalidMarketMic { mic: mic.clone() });
        }
        if mics[..idx].iter().any(|prev| prev == mic) {
            return Err(ConfigError::DuplicatePinnedMarket { mic: mic.clone() });
        }
    }
    Ok(())
}

fn is_valid_audio_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_AUDIO_ID_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub muted: bool,
    pub master_volume: u8,
    pub alerts_volume: u8,
    pub cue_overrides: BTreeMap<SmolStr, SmolStr>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            muted: false,
            master_volume: 100,
            alerts_volume: 100,
            cue_overrides: BTreeMap::new(),
        }
    }
}

impl AudioSettings {
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (field, value) in [
            ("master_volume", self.master_volume),
            ("alerts_volume", self.alerts_volume),
        ] {
            if value > 100 {
                return Err(ConfigError::InvalidAudioVolume { field, value });
            }
        }
        if self.cue_overrides.len() > MAX_AUDIO_CUE_OVERRIDES {
            return Err(ConfigError::TooManyEntries {
                field: "audio.cue_overrides",
                actual: self.cue_overrides.len(),
                max: MAX_AUDIO_CUE_OVERRIDES,
            });
        }
        for (cue_id, preset_id) in &self.cue_overrides {
            if !is_valid_audio_identifier(cue_id.as_str())
                || !is_valid_audio_identifier(preset_id.as_str())
            {
                return Err(ConfigError::InvalidAudioCueOverride {
                    cue_id: cue_id.clone(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub market_color_scheme: MarketColorScheme,
    pub reduce_motion: bool,
    pub locale: Locale,
    pub data_time_zone: DataTimeZone,
    pub account: Option<AccountMeta>,
    pub network: NetworkSettings,
    pub venues: VenueSettings,
    pub translation: TranslationSettings,
    #[serde(default = "default_pinned_markets")]
    pub pinned_markets: Vec<SmolStr>,
    pub audio: AudioSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            market_color_scheme: MarketColorScheme::default(),
            reduce_motion: false,
            locale: Locale::default(),
            data_time_zone: DataTimeZone::default(),
            account: None,
            network: NetworkSettings::default(),
            venues: VenueSettings::default(),
            translation: TranslationSettings::default(),
            pinned_markets: default_pinned_markets(),
            audio: AudioSettings::default(),
        }
    }
}

impl AppConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.network.validate()?;
        validate_pinned_markets(&self.pinned_markets)?;
        self.audio.validate()?;
        Ok(())
    }
}
