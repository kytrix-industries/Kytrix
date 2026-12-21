use std::collections::BTreeMap;

use ahash::AHashSet;
use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletTxKind};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::math::clamp_f64;
use widget::persistence::{WidgetConfig, WidgetConfigSchemaVersion};

use crate::address::WalletKey;

pub const DEFAULT_LARGE_USD: f64 = 50_000.0;
pub const DEFAULT_WHALE_USD: f64 = 250_000.0;
pub const DEFAULT_MIN_AUDIO_USD: f64 = 10_000.0;
pub const DEFAULT_MIN_TOAST_USD: f64 = 100_000.0;
pub const MAX_ALIAS_CHARS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainFilter {
    #[default]
    All,
    Ethereum,
    Solana,
}

impl ChainFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Ethereum, Self::Solana];

    pub const fn mask(self) -> u8 {
        match self {
            Self::All => 0b11,
            Self::Ethereum => 0b01,
            Self::Solana => 0b10,
        }
    }

    pub const fn matches(self, chain: WalletChain) -> bool {
        matches!(
            (self, chain),
            (Self::All, _)
                | (Self::Ethereum, WalletChain::Ethereum)
                | (Self::Solana, WalletChain::Solana)
        )
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.crypto_wallets.all_chains",
            Self::Ethereum => "widget.crypto_wallets.chain_eth",
            Self::Solana => "widget.crypto_wallets.chain_sol",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectionFilter {
    #[default]
    All,
    Incoming,
    Outgoing,
    SelfTransfer,
}

impl DirectionFilter {
    pub const ALL: [Self; 4] = [
        Self::All,
        Self::Incoming,
        Self::Outgoing,
        Self::SelfTransfer,
    ];

    pub const fn mask(self) -> u8 {
        match self {
            Self::All => 0b1111,
            Self::Incoming => 0b0001,
            Self::Outgoing => 0b0010,
            Self::SelfTransfer => 0b0100,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.crypto_wallets.dir_all",
            Self::Incoming => "widget.crypto_wallets.dir_in",
            Self::Outgoing => "widget.crypto_wallets.dir_out",
            Self::SelfTransfer => "widget.crypto_wallets.dir_self",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryWindow {
    M15,
    #[default]
    H1,
    H4,
    H24,
}

impl SummaryWindow {
    pub const ALL: [Self; 4] = [Self::M15, Self::H1, Self::H4, Self::H24];

    pub const fn duration_ms(self) -> i64 {
        match self {
            Self::M15 => 900_000,
            Self::H1 => 3_600_000,
            Self::H4 => 14_400_000,
            Self::H24 => 86_400_000,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::M15 => "widget.crypto_wallets.window_15m",
            Self::H1 => "widget.crypto_wallets.window_1h",
            Self::H4 => "widget.crypto_wallets.window_4h",
            Self::H24 => "widget.crypto_wallets.window_24h",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MinUsdFilter {
    #[default]
    All,
    U100,
    U1K,
    U10K,
    U100K,
    U1M,
}

impl MinUsdFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::U100,
        Self::U1K,
        Self::U10K,
        Self::U100K,
        Self::U1M,
    ];

    pub const fn bucket_index(self) -> u8 {
        match self {
            Self::All => 0,
            Self::U100 => 1,
            Self::U1K => 2,
            Self::U10K => 3,
            Self::U100K => 4,
            Self::U1M => 5,
        }
    }

    pub fn bucket_for_usd(usd: f64) -> u8 {
        if !(usd.is_finite() && usd >= 100.0) {
            return 0;
        }
        if usd >= 1_000_000.0 {
            5
        } else if usd >= 100_000.0 {
            4
        } else if usd >= 10_000.0 {
            3
        } else if usd >= 1_000.0 {
            2
        } else {
            1
        }
    }

    pub const fn threshold_f64(self) -> f64 {
        match self {
            Self::All => 0.0,
            Self::U100 => 100.0,
            Self::U1K => 1_000.0,
            Self::U10K => 10_000.0,
            Self::U100K => 100_000.0,
            Self::U1M => 1_000_000.0,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::All => "widget.crypto_wallets.min_usd_all",
            Self::U100 => "widget.crypto_wallets.min_usd_100",
            Self::U1K => "widget.crypto_wallets.min_usd_1k",
            Self::U10K => "widget.crypto_wallets.min_usd_10k",
            Self::U100K => "widget.crypto_wallets.min_usd_100k",
            Self::U1M => "widget.crypto_wallets.min_usd_1m",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetKindMask(pub u8);

impl Default for AssetKindMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl AssetKindMask {
    pub const ALL: Self = Self(0b0001_1111);

    pub const fn contains(self, kind: WalletAssetKind) -> bool {
        (self.0 & kind.bit()) != 0
    }

    pub const fn is_all(self) -> bool {
        (self.0 & Self::ALL.0) == Self::ALL.0
    }

    pub fn from_indices(indices: &[usize]) -> Self {
        if indices.is_empty() {
            return Self::ALL;
        }
        let mut bits = 0u8;
        for &idx in indices {
            if let Some(kind) = WalletAssetKind::ALL.get(idx) {
                bits |= kind.bit();
            }
        }
        if bits == 0 { Self::ALL } else { Self(bits) }
    }

    pub fn to_indices(self) -> Vec<usize> {
        if self.is_all() {
            return Vec::new();
        }
        WalletAssetKind::ALL
            .iter()
            .enumerate()
            .filter_map(|(idx, &k)| self.contains(k).then_some(idx))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TxKindMask(pub u8);

impl Default for TxKindMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl TxKindMask {
    pub const ALL: Self = Self(0b0011_1111);

    pub const fn contains(self, kind: WalletTxKind) -> bool {
        (self.0 & kind.bit()) != 0
    }

    pub const fn is_all(self) -> bool {
        (self.0 & Self::ALL.0) == Self::ALL.0
    }

    pub fn from_indices(indices: &[usize]) -> Self {
        if indices.is_empty() {
            return Self::ALL;
        }
        let mut bits = 0u8;
        for &idx in indices {
            if let Some(kind) = WalletTxKind::ALL.get(idx) {
                bits |= kind.bit();
            }
        }
        if bits == 0 { Self::ALL } else { Self(bits) }
    }

    pub fn to_indices(self) -> Vec<usize> {
        if self.is_all() {
            return Vec::new();
        }
        WalletTxKind::ALL
            .iter()
            .enumerate()
            .filter_map(|(idx, &k)| self.contains(k).then_some(idx))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EthExplorer {
    #[default]
    Etherscan,
    Arkham,
    DeBank,
    Blockscout,
}

impl EthExplorer {
    pub const ALL: [Self; 4] = [
        Self::Etherscan,
        Self::Arkham,
        Self::DeBank,
        Self::Blockscout,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Etherscan => "widget.crypto_wallets.explorer_etherscan",
            Self::Arkham => "widget.crypto_wallets.explorer_arkham",
            Self::DeBank => "widget.crypto_wallets.explorer_debank",
            Self::Blockscout => "widget.crypto_wallets.explorer_blockscout",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolExplorer {
    #[default]
    Solscan,
    Arkham,
    Birdeye,
    Gmgn,
}

impl SolExplorer {
    pub const ALL: [Self; 4] = [Self::Solscan, Self::Arkham, Self::Birdeye, Self::Gmgn];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Solscan => "widget.crypto_wallets.explorer_solscan",
            Self::Arkham => "widget.crypto_wallets.explorer_arkham",
            Self::Birdeye => "widget.crypto_wallets.explorer_birdeye",
            Self::Gmgn => "widget.crypto_wallets.explorer_gmgn",
        }
    }
}

fn default_large_usd() -> f64 {
    DEFAULT_LARGE_USD
}

fn default_whale_usd() -> f64 {
    DEFAULT_WHALE_USD
}

fn default_min_audio_usd() -> f64 {
    DEFAULT_MIN_AUDIO_USD
}

fn default_min_toast_usd() -> f64 {
    DEFAULT_MIN_TOAST_USD
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CryptoWalletsConfig {
    #[serde(default)]
    pub chain_filter: ChainFilter,
    #[serde(default)]
    pub direction_filter: DirectionFilter,
    #[serde(default)]
    pub summary_window: SummaryWindow,
    #[serde(default)]
    pub min_usd: MinUsdFilter,
    #[serde(default)]
    pub asset_kind_mask: AssetKindMask,
    #[serde(default)]
    pub tx_kind_mask: TxKindMask,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_wallets: Vec<WalletKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_token: Option<SmolStr>,
    #[serde(default)]
    pub hide_dust_spam: bool,
    #[serde(default)]
    pub eth_explorer: EthExplorer,
    #[serde(default)]
    pub sol_explorer: SolExplorer,
    #[serde(default = "default_large_usd")]
    pub large_usd: f64,
    #[serde(default = "default_whale_usd")]
    pub whale_usd: f64,
    #[serde(default)]
    pub sound_enabled: bool,
    #[serde(default = "default_min_audio_usd")]
    pub min_audio_usd: f64,
    #[serde(default)]
    pub toast_enabled: bool,
    #[serde(default = "default_min_toast_usd")]
    pub min_toast_usd: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<WalletKey, SmolStr>,
}

impl Default for CryptoWalletsConfig {
    fn default() -> Self {
        Self {
            chain_filter: ChainFilter::default(),
            direction_filter: DirectionFilter::default(),
            summary_window: SummaryWindow::default(),
            min_usd: MinUsdFilter::default(),
            asset_kind_mask: AssetKindMask::ALL,
            tx_kind_mask: TxKindMask::ALL,
            selected_wallets: Vec::new(),
            selected_token: None,
            hide_dust_spam: false,
            eth_explorer: EthExplorer::default(),
            sol_explorer: SolExplorer::default(),
            large_usd: DEFAULT_LARGE_USD,
            whale_usd: DEFAULT_WHALE_USD,
            sound_enabled: false,
            min_audio_usd: DEFAULT_MIN_AUDIO_USD,
            toast_enabled: false,
            min_toast_usd: DEFAULT_MIN_TOAST_USD,
            aliases: BTreeMap::new(),
        }
    }
}

impl CryptoWalletsConfig {
    pub fn sanitize(&mut self) {
        self.large_usd = if self.large_usd.is_finite() && self.large_usd > 0.0 {
            clamp_f64(self.large_usd, 100.0, 100_000_000.0)
        } else {
            DEFAULT_LARGE_USD
        };
        let whale_floor = self.large_usd;
        self.whale_usd = if self.whale_usd.is_finite() && self.whale_usd > 0.0 {
            clamp_f64(self.whale_usd, whale_floor, 1_000_000_000.0)
        } else {
            DEFAULT_WHALE_USD.max(whale_floor)
        };
        self.min_audio_usd = if self.min_audio_usd.is_finite() && self.min_audio_usd >= 0.0 {
            clamp_f64(self.min_audio_usd, 0.0, 100_000_000.0)
        } else {
            DEFAULT_MIN_AUDIO_USD
        };
        self.min_toast_usd = if self.min_toast_usd.is_finite() && self.min_toast_usd >= 0.0 {
            clamp_f64(self.min_toast_usd, 0.0, 100_000_000.0)
        } else {
            DEFAULT_MIN_TOAST_USD
        };

        let asset_bits = self.asset_kind_mask.0 & AssetKindMask::ALL.0;
        self.asset_kind_mask = if asset_bits == 0 {
            AssetKindMask::ALL
        } else {
            AssetKindMask(asset_bits)
        };

        let tx_bits = self.tx_kind_mask.0 & TxKindMask::ALL.0;
        self.tx_kind_mask = if tx_bits == 0 {
            TxKindMask::ALL
        } else {
            TxKindMask(tx_bits)
        };

        self.selected_wallets.sort();
        self.selected_wallets.dedup();
        let mut seen = AHashSet::with_capacity(self.selected_wallets.len());
        self.selected_wallets.retain(|w| seen.insert(w.clone()));

        self.selected_token = self
            .selected_token
            .take()
            .map(|t| SmolStr::new(t.trim()))
            .filter(|t| !t.is_empty());

        let mut cleaned_aliases = BTreeMap::new();
        for (key, raw_alias) in std::mem::take(&mut self.aliases) {
            let trimmed = sanitize_alias(raw_alias.as_str());
            if !trimmed.is_empty() {
                cleaned_aliases.insert(key, trimmed);
            }
        }
        self.aliases = cleaned_aliases;
    }

    pub fn active_filter_count(&self) -> usize {
        usize::from(self.min_usd != MinUsdFilter::All)
            + usize::from(!self.selected_wallets.is_empty())
            + usize::from(self.selected_token.is_some())
            + usize::from(!self.asset_kind_mask.is_all())
            + usize::from(!self.tx_kind_mask.is_all())
            + usize::from(self.hide_dust_spam)
    }

    pub fn has_any_active_filter(&self) -> bool {
        self.chain_filter != ChainFilter::All
            || self.direction_filter != DirectionFilter::All
            || self.active_filter_count() > 0
    }

    pub fn reset_popover_filters(&mut self) {
        self.min_usd = MinUsdFilter::All;
        self.selected_wallets.clear();
        self.selected_token = None;
        self.asset_kind_mask = AssetKindMask::ALL;
        self.tx_kind_mask = TxKindMask::ALL;
        self.hide_dust_spam = false;
    }

    pub fn reset_all_filters(&mut self) {
        self.chain_filter = ChainFilter::All;
        self.direction_filter = DirectionFilter::All;
        self.reset_popover_filters();
    }
}

impl WidgetConfig for CryptoWalletsConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

pub fn sanitize_alias(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SmolStr::new_static("");
    }
    let mut out = String::new();
    for ch in trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ALIAS_CHARS)
    {
        out.push(ch);
    }
    SmolStr::new(out.trim())
}
