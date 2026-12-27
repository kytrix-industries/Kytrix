use data_core::time::UnixMillis;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
pub enum PlanCode {
    #[default]
    #[serde(rename = "free")]
    Free,
    #[serde(rename = "plus")]
    Plus,
    #[serde(rename = "pro")]
    Pro,
}

impl PlanCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Plus => "plus",
            Self::Pro => "pro",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum OAuthProvider {
    #[serde(rename = "google")]
    Google,
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "microsoft")]
    Microsoft,
    #[serde(rename = "telegram")]
    Telegram,
    #[serde(rename = "discord")]
    Discord,
    #[serde(rename = "x")]
    X,
}

impl OAuthProvider {
    pub const ALL: [Self; 6] = [
        Self::Google,
        Self::GitHub,
        Self::Microsoft,
        Self::Telegram,
        Self::Discord,
        Self::X,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::GitHub => "github",
            Self::Microsoft => "microsoft",
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::X => "x",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinkedIdentity {
    pub provider: OAuthProvider,
    pub display_handle: Option<SmolStr>,
    #[serde(default)]
    pub avatar_url: Option<SmolStr>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AccountIdentity {
    pub user_id: SmolStr,
    pub display_name: SmolStr,
    pub plan: PlanCode,
    pub identities: Vec<LinkedIdentity>,
}

impl AccountIdentity {
    pub fn primary_identity(&self) -> Option<&LinkedIdentity> {
        self.identities.first()
    }

    pub fn primary_avatar_url(&self) -> Option<&str> {
        self.identities
            .iter()
            .find_map(|ident| ident.avatar_url.as_deref().filter(|url| !url.is_empty()))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlanFeatures {
    pub news: bool,
    pub crypto_etf: bool,
    pub economic_calendar: bool,
    pub fear_and_greed: bool,
    pub market_indices: u32,
    pub ethereum_wallet: u32,
    pub solana_wallet: u32,
    pub x_feed: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SessionEntitlements {
    pub revision: u64,
    pub plan: PlanCode,
    pub features: PlanFeatures,
    pub next_change_at: Option<UnixMillis>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthSessionState {
    SignedOut,
    SignedIn(AccountIdentity),
    RefreshOutcomeUnknown,
    Invalidated,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginFlowStarted {
    pub authorize_url: SmolStr,
}
