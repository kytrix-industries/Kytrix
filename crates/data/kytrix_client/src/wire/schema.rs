use std::{collections::HashSet, fmt};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const WS_SUBPROTOCOL_V1: &str = "kytrix.v1";
pub const MAX_CLIENT_WS_FRAME_BYTES: usize = 16 * 1024;
pub const MAX_SERVER_WS_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

pub const MAX_SUBSCRIPTION_TOPICS: usize = 256;
pub const MAX_TOPIC_CODE_LEN: usize = 64;
pub const MAX_X_SEARCH_QUERY_LEN: usize = 64;
pub const MAX_WALLET_ADDRESS_LEN: usize = 128;
pub const MAX_AUTH_TOKEN_LEN: usize = 4_096;
pub const MAX_USER_ID_LEN: usize = 64;
pub const MAX_DISPLAY_NAME_LEN: usize = 64;
pub const MAX_LINKED_IDENTITIES: usize = 16;
pub const MAX_DISPLAY_HANDLE_LEN: usize = 128;
pub const MAX_NONCE_LEN: usize = 256;
pub const MAX_X_POSTS_LIMIT: u16 = 100;
pub const DEFAULT_X_POSTS_LIMIT: u16 = 20;
pub const MAX_X_POSTS: usize = 100;
pub const MAX_X_PROFILES: usize = 300;
pub const MAX_X_SELECTIONS: usize = 5_000;
pub const MAX_WALLET_SELECTIONS: usize = 5_000;
pub const MAX_X_TEXT_SEGMENTS: usize = 1_000;
pub const MAX_X_MEDIA_ITEMS: usize = 4;
pub const MAX_URL_LEN: usize = 2_048;
pub const MAX_X_MEDIA_DIMENSION: u32 = 16_384;
pub const MAX_X_MEDIA_PIXELS: u64 = 100_000_000;
pub const MAX_NEWS_SNAPSHOT: usize = 50;
pub const MAX_CALENDAR_EVENTS: usize = 4_096;
pub const MAX_CALENDAR_RANGE_DAYS: i64 = 93;
pub const MAX_CALENDAR_HISTORY_LIMIT: u16 = 60;
pub const DEFAULT_CALENDAR_HISTORY_LIMIT: u16 = 36;
pub const MAX_CALENDAR_ID_LEN: usize = 128;
pub const MAX_CALENDAR_NAME_LEN: usize = 256;
pub const MAX_CALENDAR_COUNTRY_LEN: usize = 16;
pub const MAX_CALENDAR_CURRENCY_LEN: usize = 8;
pub const MAX_CALENDAR_METRIC_LEN: usize = 64;
pub const MAX_CALENDAR_UNIT_LEN: usize = 24;
pub const MAX_CALENDAR_REF_LEN: usize = 64;
pub const MAX_CALENDAR_SOURCE_LEN: usize = 128;
pub const MAX_CALENDAR_DESC_LEN: usize = 4_096;
pub const MAX_ETF_ASSETS: usize = 16;
pub const MAX_ETF_TICKERS: usize = 64;
pub const MAX_ETF_ROWS: usize = 16_384;
pub const MAX_INDEX_CATEGORIES: usize = 256;
pub const MAX_INDEX_DEFINITIONS: usize = 4_096;
pub const MAX_INDEX_INTRADAY_POINTS: usize = 240;
pub const MAX_INDEX_PRICE_DECIMALS: u8 = 6;
pub const MAX_INDEX_MARKET_ID_LEN: usize = 16;
pub const MAX_INDEX_CURRENCY_LEN: usize = 8;
pub const MAX_SHIPPING_SHIPS: usize = 8_192;
pub const MAX_SHIPPING_POSITIONS: usize = 8_192;
pub const MAX_SHIPPING_REMOVED: usize = 8_192;
pub const MAX_NEWS_ID_LEN: usize = 256;
pub const MAX_NEWS_CHANNEL_LEN: usize = 128;
pub const MAX_NEWS_TITLE_LEN: usize = 512;
pub const MAX_NEWS_CONTENT_LEN: usize = 16_384;
pub const MAX_X_USERNAME_LEN: usize = 32;
pub const MAX_X_DESCRIPTION_LEN: usize = 1_024;
pub const MAX_SHIPPING_HEADING_DEG: u16 = 359;
pub const MAX_EVENT_ID_LEN: usize = 512;
pub const MAX_TX_HASH_LEN: usize = 128;
pub const MAX_TOKEN_SYMBOL_LEN: usize = 64;
pub const MAX_AMOUNT_STR_LEN: usize = 128;
pub const MAX_FEAR_AND_GREED_SCORE_BPS: u16 = 10_000;
pub const MAX_FEAR_AND_GREED_HISTORY_POINTS: usize = 5_000;
pub const MAX_CNN_INDICATORS: usize = 7;
pub const MAX_CNN_INDICATOR_POINTS: usize = 400;
pub const MAX_WALLET_TOKEN_DECIMALS: u8 = 36;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WireError {
    #[error("wire frame size {actual} exceeds maximum {max}")]
    FrameTooLarge { actual: usize, max: usize },
    #[error("wire frame decode failed")]
    DecodeFailed,
    #[error("invalid wire field `{0}`")]
    InvalidField(&'static str),
    #[error("wire limit exceeded `{0}`")]
    LimitExceeded(&'static str),
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, bitcode::Encode, bitcode::Decode,
)]
pub struct CalendarDate {
    pub year: i16,
    pub month: u8,
    pub day: u8,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PlanCode {
    Free,
    Plus,
    Pro,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    Google,
    #[serde(rename = "github")]
    GitHub,
    Microsoft,
    Telegram,
    Discord,
    X,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct LinkedIdentity {
    pub provider: OAuthProvider,
    pub display_handle: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct AccountIdentity {
    pub user_id: String,
    pub display_name: String,
    pub plan: PlanCode,
    pub identities: Vec<LinkedIdentity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct PlanFeatures {
    pub news: bool,
    pub crypto_etf: bool,
    pub economic_calendar: bool,
    pub fear_and_greed: bool,
    pub pentagon_pizza_index: bool,
    pub shipping_chokepoints: bool,
    pub market_indices: u32,
    pub ethereum_wallet: u32,
    pub solana_wallet: u32,
    pub x_feed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct SessionState {
    pub identity: AccountIdentity,
    pub features: PlanFeatures,
    pub next_change_at_ms: Option<i64>,
    pub revision: u64,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ShippingArea {
    Hormuz,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WalletChain {
    Ethereum,
    Solana,
}

impl WalletChain {
    pub const ALL: [Self; 2] = [Self::Ethereum, Self::Solana];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ethereum => "ethereum",
            Self::Solana => "solana",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "ethereum" => Some(Self::Ethereum),
            "solana" => Some(Self::Solana),
            _ => None,
        }
    }
}

impl fmt::Display for WalletChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, bitcode::Encode, bitcode::Decode)]
pub enum Topic {
    News,
    MarketIndicesCatalog,
    MarketIndex(String),
    CryptoEtf,
    EconomicCalendar,
    FearAndGreed,
    PentagonPizzaIndex,
    ShippingChokepoints(ShippingArea),
    EthereumWallet,
    SolanaWallet,
    XFeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub enum ErrorCode {
    Unauthorized,
    InvalidInput,
    FeatureNotEntitled,
    QuotaExceeded,
    NotFound,
    Conflict,
    RateLimited,
    UpstreamUnavailable,
    Timeout,
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub enum DisconnectReason {
    DeviceReplaced,
    RefreshTokenReuse,
    UserRevoked,
    UserDisabled,
    TokenExpired,
    SlowClient,
    ServerShutdown,
    ProtocolError,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct RejectedTopic {
    pub topic: Topic,
    pub error: ErrorCode,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct ClientFrame {
    pub id: u32,
    pub request: ClientRequest,
}

impl ClientFrame {
    pub fn validate_bounds(&self) -> Result<(), WireError> {
        if self.id == 0 {
            return Err(WireError::InvalidField("id"));
        }
        match &self.request {
            ClientRequest::SetSubscriptions { topics } => {
                if topics.len() > MAX_SUBSCRIPTION_TOPICS {
                    return Err(WireError::LimitExceeded("topics"));
                }
                for topic in topics {
                    validate_topic(topic)?;
                }
                Ok(())
            }
            ClientRequest::Reauthenticate {
                access_token,
                dpop_proof,
            } => {
                validate_bounded_no_ctrl(access_token, 1, MAX_AUTH_TOKEN_LEN, "access_token")?;
                validate_bounded_no_ctrl(dpop_proof, 1, MAX_AUTH_TOKEN_LEN, "dpop_proof")
            }
            ClientRequest::SearchXUsers { query } => {
                validate_trimmed_non_empty_no_ctrl(query, MAX_X_SEARCH_QUERY_LEN, "query")
            }
            ClientRequest::GetXPosts { x_user_id, limit } => {
                if let Some(id) = x_user_id {
                    validate_snowflake_id(*id, "x_user_id")?;
                }
                if let Some(lim) = limit {
                    if *lim == 0 {
                        return Err(WireError::InvalidField("limit"));
                    }
                    if *lim > MAX_X_POSTS_LIMIT {
                        return Err(WireError::LimitExceeded("limit"));
                    }
                }
                Ok(())
            }
            ClientRequest::ListXSelections | ClientRequest::ListWalletSelections { .. } => Ok(()),
            ClientRequest::AddXSelection { x_user_id }
            | ClientRequest::RemoveXSelection { x_user_id } => {
                validate_snowflake_id(*x_user_id, "x_user_id")
            }
            ClientRequest::AddWalletSelection { address, .. }
            | ClientRequest::RemoveWalletSelection { address, .. } => {
                validate_trimmed_non_empty_no_ctrl(address, MAX_WALLET_ADDRESS_LEN, "address")
            }
            ClientRequest::GetEconomicCalendarRange { from, to } => {
                validate_calendar_date(*from).map_err(|_| WireError::InvalidField("from"))?;
                validate_calendar_date(*to).map_err(|_| WireError::InvalidField("to"))?;
                if from > to {
                    return Err(WireError::InvalidField("to"));
                }
                if calendar_days_between(*from, *to)
                    .is_none_or(|days| days > MAX_CALENDAR_RANGE_DAYS)
                {
                    return Err(WireError::LimitExceeded("range"));
                }
                Ok(())
            }
            ClientRequest::GetEconomicCalendarDetail {
                event_id,
                series_id,
                history_limit,
            } => {
                validate_trimmed_non_empty_no_ctrl(event_id, MAX_CALENDAR_ID_LEN, "event_id")?;
                if let Some(sid) = series_id {
                    validate_trimmed_non_empty_no_ctrl(sid, MAX_CALENDAR_ID_LEN, "series_id")?;
                }
                if let Some(lim) = history_limit {
                    if *lim == 0 {
                        return Err(WireError::InvalidField("history_limit"));
                    }
                    if *lim > MAX_CALENDAR_HISTORY_LIMIT {
                        return Err(WireError::LimitExceeded("history_limit"));
                    }
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub enum ClientRequest {
    SetSubscriptions {
        topics: Vec<Topic>,
    },
    Reauthenticate {
        access_token: String,
        dpop_proof: String,
    },
    SearchXUsers {
        query: String,
    },
    GetXPosts {
        x_user_id: Option<u64>,
        limit: Option<u16>,
    },
    ListXSelections,
    AddXSelection {
        x_user_id: u64,
    },
    RemoveXSelection {
        x_user_id: u64,
    },
    ListWalletSelections {
        chain: WalletChain,
    },
    AddWalletSelection {
        chain: WalletChain,
        address: String,
    },
    RemoveWalletSelection {
        chain: WalletChain,
        address: String,
    },
    GetEconomicCalendarRange {
        from: CalendarDate,
        to: CalendarDate,
    },
    GetEconomicCalendarDetail {
        event_id: String,
        series_id: Option<String>,
        history_limit: Option<u16>,
    },
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub enum ResponsePayload {
    Ack,
    SubscriptionsAck {
        accepted: Vec<Topic>,
        rejected: Vec<RejectedTopic>,
    },
    XUsers(Vec<XUserProfile>),
    XPosts(XPostsBatch),
    XSelections(Vec<XSelection>),
    WalletSelections(Vec<WalletSelection>),
    EconomicCalendarRange(EconomicCalendarRange),
    EconomicCalendarDetail(EconomicCalendarDetail),
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub enum PushEvent {
    News(NewsEvent),
    MarketIndicesCatalog(MarketIndicesCatalog),
    MarketIndexQuote(MarketIndexQuote),
    CryptoEtf(CryptoEtfSnapshot),
    EconomicCalendar(EconomicCalendarSnapshot),
    FearAndGreed(FearAndGreedSnapshot),
    PentagonPizzaIndex(PentagonPizzaIndexSnapshot),
    ShippingChokepoints(ShippingUpdate),
    WalletTransfer(WalletTransfer),
    XFeed(XFeedEvent),
    MarketIndexIntraday(MarketIndexIntradaySeries),
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub enum ServerFrame {
    SessionState(SessionState),
    Response {
        id: u32,
        result: Result<ResponsePayload, ErrorCode>,
    },
    Push(PushEvent),
    AuthChallenge {
        nonce: String,
        expires_at_ms: i64,
    },
    Disconnected(DisconnectReason),
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum NewsKind {
    General,
    Crypto,
    Political,
}

impl NewsKind {
    pub const ALL: [Self; 3] = [Self::General, Self::Crypto, Self::Political];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Crypto => "crypto",
            Self::Political => "political",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "general" => Some(Self::General),
            "crypto" => Some(Self::Crypto),
            "political" => Some(Self::Political),
            _ => None,
        }
    }
}

impl fmt::Display for NewsKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum NewsSource {
    Telegram,
    FinancialJuice,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct NewsItem {
    pub id: String,
    pub kind: NewsKind,
    pub source: NewsSource,
    pub channel: Option<String>,
    pub title: Option<String>,
    pub content: String,
    pub url: Option<String>,
    pub published_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub enum NewsEvent {
    Snapshot(Vec<NewsItem>),
    Item(NewsItem),
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct LocalizedLabel {
    pub en: String,
    pub zh: String,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndexCategory {
    pub code: String,
    pub name: LocalizedLabel,
}

#[repr(u8)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MarketIndexAssetClass {
    #[default]
    EquityIndex = 0,
    Forex = 1,
    BondYield = 2,
    Commodity = 3,
    Volatility = 4,
    Crypto = 5,
    Other = 6,
}

impl MarketIndexAssetClass {
    pub const ALL: [Self; 7] = [
        Self::EquityIndex,
        Self::Forex,
        Self::BondYield,
        Self::Commodity,
        Self::Volatility,
        Self::Crypto,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EquityIndex => "equity_index",
            Self::Forex => "forex",
            Self::BondYield => "bond_yield",
            Self::Commodity => "commodity",
            Self::Volatility => "volatility",
            Self::Crypto => "crypto",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "equity_index" => Some(Self::EquityIndex),
            "forex" => Some(Self::Forex),
            "bond_yield" => Some(Self::BondYield),
            "commodity" => Some(Self::Commodity),
            "volatility" => Some(Self::Volatility),
            "crypto" => Some(Self::Crypto),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

impl fmt::Display for MarketIndexAssetClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndexDefinition {
    pub code: String,
    pub category: String,
    pub name: LocalizedLabel,
    pub asset_class: MarketIndexAssetClass,
    pub price_decimals: u8,
    pub market_id: Option<String>,
    pub currency: Option<String>,
    pub featured: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndicesCatalog {
    pub revision: u64,
    pub categories: Vec<MarketIndexCategory>,
    pub indices: Vec<MarketIndexDefinition>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndexQuote {
    pub code: String,
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndexIntradayPoint {
    pub timestamp_ms: i64,
    pub price: f64,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct MarketIndexIntradaySeries {
    pub code: String,
    pub prev_close_price: f64,
    pub is_previous_session: bool,
    pub points: Vec<MarketIndexIntradayPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bitcode::Encode, bitcode::Decode)]
pub enum EtfAsset {
    Btc,
    Eth,
    Sol,
    Hype,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct EtfFlowRow {
    pub date: CalendarDate,
    pub values: Vec<Option<f64>>,
    pub total: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct EtfAssetTable {
    pub asset: EtfAsset,
    pub tickers: Vec<String>,
    pub rows: Vec<EtfFlowRow>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CryptoEtfSnapshot {
    pub assets: Vec<EtfAssetTable>,
    pub updated_at_ms: i64,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CalendarImportance {
    Unspecified,
    Low,
    Medium,
    High,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CalendarCategory {
    Unspecified,
    CentralBank,
    Inflation,
    Employment,
    Growth,
    Manufacturing,
    Consumer,
    Trade,
    Housing,
    Bonds,
    Confidence,
    Speech,
    Holiday,
    Other,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CalendarPolarity {
    Neutral,
    HigherIsStronger,
    LowerIsStronger,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CalendarMetricValue {
    pub display: String,
    pub numeric: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CalendarEvent {
    pub event_id: String,
    pub series_id: Option<String>,
    pub date: CalendarDate,
    pub seconds_of_day: Option<u32>,
    pub country_code: String,
    pub currency: Option<String>,
    pub category: CalendarCategory,
    pub name: String,
    pub importance: CalendarImportance,
    pub reference: Option<String>,
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
    pub revised_previous: Option<CalendarMetricValue>,
    pub polarity: CalendarPolarity,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct EconomicCalendarSnapshot {
    pub window_start: CalendarDate,
    pub window_end: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct EconomicCalendarRange {
    pub from: CalendarDate,
    pub to: CalendarDate,
    pub events: Vec<CalendarEvent>,
    pub fetched_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CalendarHistoryPoint {
    pub date: CalendarDate,
    pub reference: Option<String>,
    pub actual: Option<CalendarMetricValue>,
    pub forecast: Option<CalendarMetricValue>,
    pub previous: Option<CalendarMetricValue>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct EconomicCalendarDetail {
    pub event_id: String,
    pub series_id: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
    pub source_url: Option<String>,
    pub history: Vec<CalendarHistoryPoint>,
}

#[repr(u8)]
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, bitcode::Encode, bitcode::Decode,
)]
pub enum CnnIndicatorKind {
    MarketMomentumSp500 = 0,
    StockPriceStrength = 1,
    StockPriceBreadth = 2,
    PutCallOptions = 3,
    MarketVolatilityVix = 4,
    SafeHavenDemand = 5,
    JunkBondDemand = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct FearAndGreedHistoryPoint {
    pub date: CalendarDate,
    pub score_bps: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct CryptoFearAndGreedSeries {
    pub current_score_bps: u16,
    pub history: Vec<FearAndGreedHistoryPoint>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CnnIndicatorPoint {
    pub date: CalendarDate,
    pub value: f64,
    pub reference: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct CnnIndicatorSeries {
    pub kind: CnnIndicatorKind,
    pub current_score_bps: u16,
    pub latest_value: Option<f64>,
    pub history: Vec<CnnIndicatorPoint>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct UsStocksFearAndGreedSeries {
    pub current_score_bps: u16,
    pub history: Vec<FearAndGreedHistoryPoint>,
    pub indicators: Vec<CnnIndicatorSeries>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct FearAndGreedSnapshot {
    pub crypto: Option<CryptoFearAndGreedSeries>,
    pub us_stocks: Option<UsStocksFearAndGreedSeries>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct PentagonPizzaIndexSnapshot {
    pub defcon_level: u8,
    pub observed_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct ShippingShip {
    pub mmsi: u32,
    pub name: String,
    pub ship_type: u8,
    pub flag: Option<String>,
    pub destination: Option<String>,
    pub imo: Option<u32>,
    pub callsign: Option<String>,
    pub length_m: Option<u16>,
    pub width_m: Option<u16>,
    pub static_updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct ShippingPosition {
    pub mmsi: u32,
    pub lat_microdeg: i32,
    pub lon_microdeg: i32,
    pub heading: Option<u16>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct ShippingUpdate {
    pub area: ShippingArea,
    pub epoch: u64,
    pub seq: u64,
    pub base_seq: u64,
    pub keyframe: bool,
    pub ships: Vec<ShippingShip>,
    pub positions: Vec<ShippingPosition>,
    pub removed: Vec<u32>,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct WalletSelection {
    pub address: String,
    pub created_at_ms: i64,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WalletAssetKind {
    Native,
    Erc20,
    Spl,
    Internal,
    Unknown,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WalletTxKind {
    Transfer,
    Swap,
    Mint,
    Burn,
    Contract,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, bitcode::Encode, bitcode::Decode)]
pub struct WalletTransfer {
    pub chain: WalletChain,
    pub event_id: String,
    pub tx_hash: String,
    pub from_address: Option<String>,
    pub to_address: Option<String>,
    pub amount: String,
    pub token_symbol: String,
    pub token_address: Option<String>,
    pub token_decimals: Option<u8>,
    pub asset_kind: WalletAssetKind,
    pub tx_kind: WalletTxKind,
    pub usd_value: Option<f64>,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XUserProfile {
    pub x_user_id: u64,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub verified: bool,
    pub revision: u64,
    pub description: String,
    pub followers_count: u64,
    pub following_count: u64,
    pub protected: bool,
}

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    bitcode::Encode,
    bitcode::Decode,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum XSelectionStatus {
    Pending,
    Active,
    Paused,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XSelection {
    pub x_user_id: u64,
    pub status: XSelectionStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub profile: Option<XUserProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XTextSegment {
    pub text: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub enum XMedia {
    Image {
        image_url: String,
        width: u32,
        height: u32,
    },
    Video {
        playback_url: String,
        thumbnail_url: String,
        width: u32,
        height: u32,
    },
    Gif {
        animation_url: String,
        image_url: String,
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XPostContent {
    pub post_id: u64,
    pub timestamp_ms: i64,
    pub x_user_id: u64,
    pub text_segments: Vec<XTextSegment>,
    pub media: Vec<XMedia>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XRepostedPost {
    pub content: XPostContent,
    pub quote: Option<XPostContent>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub enum XPostReference {
    Repost(XRepostedPost),
    Quote(XPostContent),
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XPost {
    pub content: XPostContent,
    pub reference: Option<XPostReference>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub struct XPostsBatch {
    pub posts: Vec<XPost>,
    pub profiles: Vec<XUserProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq, bitcode::Encode, bitcode::Decode)]
pub enum XFeedEvent {
    Profile(XUserProfile),
    Post {
        post: XPost,
        profiles: Vec<XUserProfile>,
    },
}

pub fn validate_server_frame_bounds(frame: &ServerFrame) -> Result<(), WireError> {
    match frame {
        ServerFrame::SessionState(state) => {
            validate_bounded_no_ctrl(&state.identity.user_id, 1, MAX_USER_ID_LEN, "user_id")?;
            validate_bounded_no_ctrl(
                &state.identity.display_name,
                1,
                MAX_DISPLAY_NAME_LEN,
                "display_name",
            )?;
            if state.identity.identities.len() > MAX_LINKED_IDENTITIES {
                return Err(WireError::LimitExceeded("identities"));
            }
            for ident in &state.identity.identities {
                if let Some(handle) = &ident.display_handle {
                    validate_bounded_no_ctrl(handle, 0, MAX_DISPLAY_HANDLE_LEN, "display_handle")?;
                }
            }
            Ok(())
        }
        ServerFrame::Response { id, result } => {
            if *id == 0 {
                return Err(WireError::InvalidField("id"));
            }
            let Ok(payload) = result else {
                return Ok(());
            };
            match payload {
                ResponsePayload::Ack => Ok(()),
                ResponsePayload::SubscriptionsAck { accepted, rejected } => {
                    if accepted.len() > MAX_SUBSCRIPTION_TOPICS {
                        return Err(WireError::LimitExceeded("accepted"));
                    }
                    if rejected.len() > MAX_SUBSCRIPTION_TOPICS {
                        return Err(WireError::LimitExceeded("rejected"));
                    }
                    for topic in accepted {
                        validate_topic(topic)?;
                    }
                    for entry in rejected {
                        validate_topic(&entry.topic)?;
                    }
                    Ok(())
                }
                ResponsePayload::XUsers(profiles) => {
                    if profiles.len() > MAX_X_PROFILES {
                        return Err(WireError::LimitExceeded("profiles"));
                    }
                    for profile in profiles {
                        validate_x_user_profile(profile)?;
                    }
                    Ok(())
                }
                ResponsePayload::XPosts(batch) => {
                    if batch.posts.len() > MAX_X_POSTS {
                        return Err(WireError::LimitExceeded("posts"));
                    }
                    if batch.profiles.len() > MAX_X_PROFILES {
                        return Err(WireError::LimitExceeded("profiles"));
                    }
                    for post in &batch.posts {
                        validate_x_post(post)?;
                    }
                    for profile in &batch.profiles {
                        validate_x_user_profile(profile)?;
                    }
                    Ok(())
                }
                ResponsePayload::XSelections(selections) => {
                    if selections.len() > MAX_X_SELECTIONS {
                        return Err(WireError::LimitExceeded("selections"));
                    }
                    for sel in selections {
                        validate_snowflake_id(sel.x_user_id, "x_user_id")?;
                        if let Some(profile) = &sel.profile {
                            validate_x_user_profile(profile)?;
                        }
                    }
                    Ok(())
                }
                ResponsePayload::WalletSelections(selections) => {
                    if selections.len() > MAX_WALLET_SELECTIONS {
                        return Err(WireError::LimitExceeded("selections"));
                    }
                    for sel in selections {
                        validate_bounded_no_ctrl(
                            &sel.address,
                            1,
                            MAX_WALLET_ADDRESS_LEN,
                            "address",
                        )?;
                    }
                    Ok(())
                }
                ResponsePayload::EconomicCalendarRange(range) => {
                    validate_economic_calendar_range(range)
                }
                ResponsePayload::EconomicCalendarDetail(detail) => {
                    validate_economic_calendar_detail(detail)
                }
            }
        }
        ServerFrame::Push(push) => validate_push_event(push),
        ServerFrame::AuthChallenge {
            nonce,
            expires_at_ms,
        } => {
            if nonce.len() > MAX_NONCE_LEN {
                return Err(WireError::LimitExceeded("nonce"));
            }
            if nonce.is_empty() || !nonce.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(WireError::InvalidField("nonce"));
            }
            if *expires_at_ms <= 0 {
                return Err(WireError::InvalidField("expires_at_ms"));
            }
            Ok(())
        }
        ServerFrame::Disconnected(_) => Ok(()),
    }
}

pub(crate) fn deduplicate_topics(topics: &mut Vec<Topic>) {
    let mut seen = HashSet::with_capacity(topics.len());
    topics.retain(|topic| seen.insert(topic.clone()));
}

fn validate_index_code(code: &str, field: &'static str) -> Result<(), WireError> {
    if code.len() > MAX_TOPIC_CODE_LEN {
        return Err(WireError::LimitExceeded(field));
    }
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(WireError::InvalidField(field));
    }
    Ok(())
}

fn validate_topic(topic: &Topic) -> Result<(), WireError> {
    if let Topic::MarketIndex(code) = topic {
        validate_index_code(code, "topic")?;
    }
    Ok(())
}

fn has_control_char(value: &str) -> bool {
    if value.is_ascii() {
        value.bytes().any(|b| b < 0x20 || b == 0x7f)
    } else {
        value.chars().any(char::is_control)
    }
}

fn validate_bounded_no_ctrl(
    value: &str,
    min_len: usize,
    max_len: usize,
    field: &'static str,
) -> Result<(), WireError> {
    if value.len() > max_len {
        return Err(WireError::LimitExceeded(field));
    }
    if value.len() < min_len || has_control_char(value) {
        return Err(WireError::InvalidField(field));
    }
    Ok(())
}

fn validate_trimmed_non_empty_no_ctrl(
    value: &str,
    max_len: usize,
    field: &'static str,
) -> Result<(), WireError> {
    if value.len() > max_len {
        return Err(WireError::LimitExceeded(field));
    }
    if value.trim().is_empty() || has_control_char(value) {
        return Err(WireError::InvalidField(field));
    }
    Ok(())
}

fn validate_bounded_len(
    value: &str,
    min_len: usize,
    max_len: usize,
    field: &'static str,
) -> Result<(), WireError> {
    if value.len() > max_len {
        return Err(WireError::LimitExceeded(field));
    }
    if value.len() < min_len {
        return Err(WireError::InvalidField(field));
    }
    Ok(())
}

fn validate_snowflake_id(id: u64, field: &'static str) -> Result<(), WireError> {
    if !(1..=i64::MAX as u64).contains(&id) {
        return Err(WireError::InvalidField(field));
    }
    Ok(())
}

pub fn is_valid_calendar_date(date: CalendarDate) -> bool {
    if !(1970..=2100).contains(&date.year) || !(1..=12).contains(&date.month) {
        return false;
    }
    let is_leap = (date.year % 4 == 0 && date.year % 100 != 0) || date.year % 400 == 0;
    let max_day = match date.month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    (1..=max_day).contains(&date.day)
}

pub fn calendar_days_between(from: CalendarDate, to: CalendarDate) -> Option<i64> {
    if !is_valid_calendar_date(from) || !is_valid_calendar_date(to) {
        return None;
    }
    let to_days = |date: CalendarDate| -> i64 {
        let mut y = i64::from(date.year);
        let m = i64::from(date.month);
        let d = i64::from(date.day);
        if m <= 2 {
            y -= 1;
        }
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    };
    Some(to_days(to) - to_days(from))
}

fn validate_calendar_date(date: CalendarDate) -> Result<(), WireError> {
    if !is_valid_calendar_date(date) {
        return Err(WireError::InvalidField("date"));
    }
    Ok(())
}

fn validate_calendar_metric_value(val: &CalendarMetricValue) -> Result<(), WireError> {
    validate_trimmed_non_empty_no_ctrl(&val.display, MAX_CALENDAR_METRIC_LEN, "display")?;
    if val.numeric.is_some_and(|n| !n.is_finite()) {
        return Err(WireError::InvalidField("numeric"));
    }
    if let Some(unit) = &val.unit {
        validate_trimmed_non_empty_no_ctrl(unit, MAX_CALENDAR_UNIT_LEN, "unit")?;
    }
    Ok(())
}

fn validate_calendar_event(event: &CalendarEvent) -> Result<(), WireError> {
    validate_trimmed_non_empty_no_ctrl(&event.event_id, MAX_CALENDAR_ID_LEN, "event_id")?;
    if let Some(sid) = &event.series_id {
        validate_trimmed_non_empty_no_ctrl(sid, MAX_CALENDAR_ID_LEN, "series_id")?;
    }
    validate_calendar_date(event.date)?;
    if event.seconds_of_day.is_some_and(|s| s >= 86_400) {
        return Err(WireError::InvalidField("seconds_of_day"));
    }
    validate_trimmed_non_empty_no_ctrl(
        &event.country_code,
        MAX_CALENDAR_COUNTRY_LEN,
        "country_code",
    )?;
    if let Some(cur) = &event.currency {
        if cur.len() > MAX_CALENDAR_CURRENCY_LEN {
            return Err(WireError::LimitExceeded("currency"));
        }
        if cur.len() < 2 || !cur.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(WireError::InvalidField("currency"));
        }
    }
    validate_trimmed_non_empty_no_ctrl(&event.name, MAX_CALENDAR_NAME_LEN, "name")?;
    if let Some(reference) = &event.reference {
        validate_bounded_no_ctrl(reference, 1, MAX_CALENDAR_REF_LEN, "reference")?;
    }
    if let Some(actual) = &event.actual {
        validate_calendar_metric_value(actual)?;
    }
    if let Some(forecast) = &event.forecast {
        validate_calendar_metric_value(forecast)?;
    }
    if let Some(previous) = &event.previous {
        validate_calendar_metric_value(previous)?;
    }
    if let Some(revised_previous) = &event.revised_previous {
        validate_calendar_metric_value(revised_previous)?;
    }
    Ok(())
}

fn validate_economic_calendar_snapshot(snap: &EconomicCalendarSnapshot) -> Result<(), WireError> {
    if snap.events.len() > MAX_CALENDAR_EVENTS {
        return Err(WireError::LimitExceeded("events"));
    }
    validate_calendar_date(snap.window_start)?;
    validate_calendar_date(snap.window_end)?;
    if snap.window_start > snap.window_end {
        return Err(WireError::InvalidField("window_end"));
    }
    if snap.updated_at_ms <= 0 {
        return Err(WireError::InvalidField("updated_at_ms"));
    }
    for event in &snap.events {
        validate_calendar_event(event)?;
    }
    Ok(())
}

fn validate_economic_calendar_range(range: &EconomicCalendarRange) -> Result<(), WireError> {
    if range.events.len() > MAX_CALENDAR_EVENTS {
        return Err(WireError::LimitExceeded("events"));
    }
    validate_calendar_date(range.from)?;
    validate_calendar_date(range.to)?;
    if range.from > range.to {
        return Err(WireError::InvalidField("to"));
    }
    if calendar_days_between(range.from, range.to).is_none_or(|d| d > MAX_CALENDAR_RANGE_DAYS) {
        return Err(WireError::LimitExceeded("range"));
    }
    if range.fetched_at_ms <= 0 {
        return Err(WireError::InvalidField("fetched_at_ms"));
    }
    for event in &range.events {
        validate_calendar_event(event)?;
    }
    Ok(())
}

fn validate_economic_calendar_detail(detail: &EconomicCalendarDetail) -> Result<(), WireError> {
    validate_trimmed_non_empty_no_ctrl(&detail.event_id, MAX_CALENDAR_ID_LEN, "event_id")?;
    if let Some(sid) = &detail.series_id {
        validate_trimmed_non_empty_no_ctrl(sid, MAX_CALENDAR_ID_LEN, "series_id")?;
    }
    if let Some(desc) = &detail.description {
        validate_bounded_no_ctrl(desc, 1, MAX_CALENDAR_DESC_LEN, "description")?;
    }
    if let Some(src) = &detail.source {
        validate_trimmed_non_empty_no_ctrl(src, MAX_CALENDAR_SOURCE_LEN, "source")?;
    }
    if let Some(url) = &detail.source_url {
        if url.len() > MAX_URL_LEN {
            return Err(WireError::LimitExceeded("source_url"));
        }
        if !crate::ws::codec::validate_http_or_https_url(url) {
            return Err(WireError::InvalidField("source_url"));
        }
    }
    if detail.history.len() > usize::from(MAX_CALENDAR_HISTORY_LIMIT) {
        return Err(WireError::LimitExceeded("history"));
    }
    for pt in &detail.history {
        validate_calendar_date(pt.date)?;
        if let Some(reference) = &pt.reference {
            validate_bounded_no_ctrl(reference, 1, MAX_CALENDAR_REF_LEN, "reference")?;
        }
        if let Some(actual) = &pt.actual {
            validate_calendar_metric_value(actual)?;
        }
        if let Some(forecast) = &pt.forecast {
            validate_calendar_metric_value(forecast)?;
        }
        if let Some(previous) = &pt.previous {
            validate_calendar_metric_value(previous)?;
        }
    }
    Ok(())
}

pub fn validate_fear_and_greed_snapshot(snap: &FearAndGreedSnapshot) -> Result<(), WireError> {
    if snap.updated_at_ms <= 0 {
        return Err(WireError::InvalidField("updated_at_ms"));
    }
    if let Some(crypto) = &snap.crypto {
        if crypto.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
            return Err(WireError::InvalidField("current_score_bps"));
        }
        if crypto.updated_at_ms <= 0 {
            return Err(WireError::InvalidField("updated_at_ms"));
        }
        if crypto.history.len() > MAX_FEAR_AND_GREED_HISTORY_POINTS {
            return Err(WireError::LimitExceeded("history"));
        }
        for p in &crypto.history {
            validate_calendar_date(p.date)?;
            if p.score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                return Err(WireError::InvalidField("score_bps"));
            }
        }
    }
    if let Some(us) = &snap.us_stocks {
        if us.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
            return Err(WireError::InvalidField("current_score_bps"));
        }
        if us.updated_at_ms <= 0 {
            return Err(WireError::InvalidField("updated_at_ms"));
        }
        if us.history.len() > MAX_FEAR_AND_GREED_HISTORY_POINTS {
            return Err(WireError::LimitExceeded("history"));
        }
        for p in &us.history {
            validate_calendar_date(p.date)?;
            if p.score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                return Err(WireError::InvalidField("score_bps"));
            }
        }
        if us.indicators.len() > MAX_CNN_INDICATORS {
            return Err(WireError::LimitExceeded("indicators"));
        }
        let mut seen_mask: u8 = 0;
        for ind in &us.indicators {
            let bit = 1u8 << (ind.kind as u8);
            if (seen_mask & bit) != 0 {
                return Err(WireError::InvalidField("kind"));
            }
            seen_mask |= bit;
            if ind.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                return Err(WireError::InvalidField("current_score_bps"));
            }
            if !ind.latest_value.is_none_or(f64::is_finite) {
                return Err(WireError::InvalidField("latest_value"));
            }
            if ind.history.len() > MAX_CNN_INDICATOR_POINTS {
                return Err(WireError::LimitExceeded("history"));
            }
            if ind.updated_at_ms <= 0 {
                return Err(WireError::InvalidField("updated_at_ms"));
            }
            for pt in &ind.history {
                validate_calendar_date(pt.date)?;
                if !pt.value.is_finite() {
                    return Err(WireError::InvalidField("value"));
                }
                if !pt.reference.is_none_or(f64::is_finite) {
                    return Err(WireError::InvalidField("reference"));
                }
            }
        }
    }
    Ok(())
}

fn validate_news_item(item: &NewsItem) -> Result<(), WireError> {
    validate_bounded_len(&item.id, 1, MAX_NEWS_ID_LEN, "id")?;
    if let Some(channel) = &item.channel {
        validate_bounded_len(channel, 0, MAX_NEWS_CHANNEL_LEN, "channel")?;
    }
    if let Some(title) = &item.title {
        validate_bounded_len(title, 0, MAX_NEWS_TITLE_LEN, "title")?;
    }
    validate_bounded_len(&item.content, 1, MAX_NEWS_CONTENT_LEN, "content")?;
    if let Some(url) = &item.url {
        validate_bounded_len(url, 0, MAX_URL_LEN, "url")?;
    }
    if item.published_at_ms <= 0 {
        return Err(WireError::InvalidField("published_at_ms"));
    }
    Ok(())
}

fn validate_x_user_profile(profile: &XUserProfile) -> Result<(), WireError> {
    validate_snowflake_id(profile.x_user_id, "x_user_id")?;
    validate_bounded_len(&profile.username, 1, MAX_X_USERNAME_LEN, "username")?;
    validate_bounded_len(
        &profile.display_name,
        0,
        MAX_DISPLAY_NAME_LEN,
        "display_name",
    )?;
    validate_bounded_len(&profile.avatar_url, 0, MAX_URL_LEN, "avatar_url")?;
    validate_bounded_len(
        &profile.description,
        0,
        MAX_X_DESCRIPTION_LEN,
        "description",
    )
}

fn validate_x_media(media: &XMedia) -> Result<(), WireError> {
    let (width, height) = match media {
        XMedia::Image {
            image_url,
            width,
            height,
        } => {
            validate_bounded_len(image_url, 0, MAX_URL_LEN, "image_url")?;
            (*width, *height)
        }
        XMedia::Video {
            playback_url,
            thumbnail_url,
            width,
            height,
        } => {
            validate_bounded_len(playback_url, 0, MAX_URL_LEN, "playback_url")?;
            validate_bounded_len(thumbnail_url, 0, MAX_URL_LEN, "thumbnail_url")?;
            (*width, *height)
        }
        XMedia::Gif {
            animation_url,
            image_url,
            width,
            height,
        } => {
            validate_bounded_len(animation_url, 0, MAX_URL_LEN, "animation_url")?;
            validate_bounded_len(image_url, 0, MAX_URL_LEN, "image_url")?;
            (*width, *height)
        }
    };
    if width > MAX_X_MEDIA_DIMENSION || height > MAX_X_MEDIA_DIMENSION {
        return Err(WireError::LimitExceeded("media_dimension"));
    }
    if u64::from(width) * u64::from(height) > MAX_X_MEDIA_PIXELS {
        return Err(WireError::LimitExceeded("media_pixels"));
    }
    Ok(())
}

fn validate_x_post_content(content: &XPostContent) -> Result<(), WireError> {
    validate_snowflake_id(content.post_id, "post_id")?;
    validate_snowflake_id(content.x_user_id, "x_user_id")?;
    if content.timestamp_ms <= 0 {
        return Err(WireError::InvalidField("timestamp_ms"));
    }
    if content.text_segments.len() > MAX_X_TEXT_SEGMENTS {
        return Err(WireError::LimitExceeded("text_segments"));
    }
    for segment in &content.text_segments {
        if let Some(url) = &segment.url {
            validate_bounded_len(url, 0, MAX_URL_LEN, "url")?;
        }
    }
    if content.media.len() > MAX_X_MEDIA_ITEMS {
        return Err(WireError::LimitExceeded("media"));
    }
    for media in &content.media {
        validate_x_media(media)?;
    }
    Ok(())
}

fn validate_x_post(post: &XPost) -> Result<(), WireError> {
    validate_x_post_content(&post.content)?;
    if let Some(reference) = &post.reference {
        match reference {
            XPostReference::Repost(reposted) => {
                validate_x_post_content(&reposted.content)?;
                if let Some(quote) = &reposted.quote {
                    validate_x_post_content(quote)?;
                }
            }
            XPostReference::Quote(quote) => {
                validate_x_post_content(quote)?;
            }
        }
    }
    Ok(())
}

fn validate_push_event(push: &PushEvent) -> Result<(), WireError> {
    match push {
        PushEvent::News(NewsEvent::Snapshot(items)) => {
            if items.len() > MAX_NEWS_SNAPSHOT {
                return Err(WireError::LimitExceeded("news_items"));
            }
            for item in items {
                validate_news_item(item)?;
            }
            Ok(())
        }
        PushEvent::News(NewsEvent::Item(item)) => validate_news_item(item),
        PushEvent::MarketIndicesCatalog(catalog) => {
            if catalog.categories.len() > MAX_INDEX_CATEGORIES {
                return Err(WireError::LimitExceeded("categories"));
            }
            if catalog.indices.len() > MAX_INDEX_DEFINITIONS {
                return Err(WireError::LimitExceeded("indices"));
            }
            for cat in &catalog.categories {
                validate_trimmed_non_empty_no_ctrl(&cat.code, MAX_TOPIC_CODE_LEN, "code")?;
                validate_trimmed_non_empty_no_ctrl(&cat.name.en, 256, "name_en")?;
                validate_trimmed_non_empty_no_ctrl(&cat.name.zh, 256, "name_zh")?;
            }
            for idx in &catalog.indices {
                validate_index_code(&idx.code, "code")?;
                validate_trimmed_non_empty_no_ctrl(&idx.category, MAX_TOPIC_CODE_LEN, "category")?;
                validate_trimmed_non_empty_no_ctrl(&idx.name.en, 256, "name_en")?;
                validate_trimmed_non_empty_no_ctrl(&idx.name.zh, 256, "name_zh")?;
                if idx.price_decimals > MAX_INDEX_PRICE_DECIMALS {
                    return Err(WireError::LimitExceeded("price_decimals"));
                }
                if let Some(mic) = &idx.market_id {
                    if mic.len() > MAX_INDEX_MARKET_ID_LEN {
                        return Err(WireError::LimitExceeded("market_id"));
                    }
                    if mic.is_empty()
                        || !mic
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    {
                        return Err(WireError::InvalidField("market_id"));
                    }
                }
                if let Some(ccy) = &idx.currency {
                    if ccy.len() > MAX_INDEX_CURRENCY_LEN {
                        return Err(WireError::LimitExceeded("currency"));
                    }
                    if ccy.len() < 2 || !ccy.bytes().all(|b| b.is_ascii_uppercase()) {
                        return Err(WireError::InvalidField("currency"));
                    }
                }
            }
            Ok(())
        }
        PushEvent::MarketIndexQuote(quote) => {
            validate_index_code(&quote.code, "code")?;
            if !(quote.last_price.is_finite()
                && quote.open_price.is_finite()
                && quote.high_price.is_finite()
                && quote.low_price.is_finite()
                && quote.prev_close_price.is_finite()
                && quote.change_pct.is_finite())
            {
                return Err(WireError::InvalidField("price"));
            }
            if quote.timestamp_ms <= 0 {
                return Err(WireError::InvalidField("timestamp_ms"));
            }
            Ok(())
        }
        PushEvent::MarketIndexIntraday(series) => {
            validate_index_code(&series.code, "code")?;
            if !series.prev_close_price.is_finite() {
                return Err(WireError::InvalidField("prev_close_price"));
            }
            if series.points.len() > MAX_INDEX_INTRADAY_POINTS {
                return Err(WireError::LimitExceeded("points"));
            }
            let mut prev_ts = 0i64;
            for pt in &series.points {
                if pt.timestamp_ms <= 0 || pt.timestamp_ms < prev_ts {
                    return Err(WireError::InvalidField("timestamp_ms"));
                }
                if !pt.price.is_finite() {
                    return Err(WireError::InvalidField("price"));
                }
                prev_ts = pt.timestamp_ms;
            }
            Ok(())
        }
        PushEvent::CryptoEtf(snap) => {
            if snap.assets.len() > MAX_ETF_ASSETS {
                return Err(WireError::LimitExceeded("assets"));
            }
            if snap.updated_at_ms <= 0 {
                return Err(WireError::InvalidField("updated_at_ms"));
            }
            for table in &snap.assets {
                if table.tickers.len() > MAX_ETF_TICKERS {
                    return Err(WireError::LimitExceeded("tickers"));
                }
                if table.rows.len() > MAX_ETF_ROWS {
                    return Err(WireError::LimitExceeded("rows"));
                }
                for row in &table.rows {
                    validate_calendar_date(row.date)?;
                    if row.values.len() != table.tickers.len() {
                        return Err(WireError::InvalidField("values"));
                    }
                    if row
                        .values
                        .iter()
                        .any(|opt| opt.is_some_and(|v| !v.is_finite()))
                    {
                        return Err(WireError::InvalidField("values"));
                    }
                    if row.total.is_some_and(|t| !t.is_finite()) {
                        return Err(WireError::InvalidField("total"));
                    }
                }
            }
            Ok(())
        }
        PushEvent::EconomicCalendar(snap) => validate_economic_calendar_snapshot(snap),
        PushEvent::FearAndGreed(snap) => validate_fear_and_greed_snapshot(snap),
        PushEvent::PentagonPizzaIndex(snap) => {
            if !(1..=5).contains(&snap.defcon_level) {
                return Err(WireError::InvalidField("defcon_level"));
            }
            if snap.observed_at_ms <= 0 {
                return Err(WireError::InvalidField("observed_at_ms"));
            }
            if snap.updated_at_ms <= 0 {
                return Err(WireError::InvalidField("updated_at_ms"));
            }
            Ok(())
        }
        PushEvent::ShippingChokepoints(update) => {
            if update.ships.len() > MAX_SHIPPING_SHIPS {
                return Err(WireError::LimitExceeded("ships"));
            }
            if update.positions.len() > MAX_SHIPPING_POSITIONS {
                return Err(WireError::LimitExceeded("positions"));
            }
            if update.removed.len() > MAX_SHIPPING_REMOVED {
                return Err(WireError::LimitExceeded("removed"));
            }
            if update.timestamp_ms <= 0 {
                return Err(WireError::InvalidField("timestamp_ms"));
            }
            if update.keyframe {
                if !update.removed.is_empty() {
                    return Err(WireError::InvalidField("removed"));
                }
                if update.base_seq != 0 {
                    return Err(WireError::InvalidField("base_seq"));
                }
            } else if update.seq <= update.base_seq {
                return Err(WireError::InvalidField("seq"));
            }
            for ship in &update.ships {
                if ship.mmsi == 0 {
                    return Err(WireError::InvalidField("mmsi"));
                }
            }
            for pos in &update.positions {
                if pos.mmsi == 0 {
                    return Err(WireError::InvalidField("mmsi"));
                }
                if !(-90_000_000..=90_000_000).contains(&pos.lat_microdeg) {
                    return Err(WireError::InvalidField("lat_microdeg"));
                }
                if !(-180_000_000..=180_000_000).contains(&pos.lon_microdeg) {
                    return Err(WireError::InvalidField("lon_microdeg"));
                }
                if pos.heading.is_some_and(|h| h > MAX_SHIPPING_HEADING_DEG) {
                    return Err(WireError::InvalidField("heading"));
                }
            }
            if update.removed.contains(&0) {
                return Err(WireError::InvalidField("removed"));
            }
            Ok(())
        }
        PushEvent::WalletTransfer(transfer) => {
            validate_bounded_no_ctrl(&transfer.event_id, 1, MAX_EVENT_ID_LEN, "event_id")?;
            validate_bounded_no_ctrl(&transfer.tx_hash, 1, MAX_TX_HASH_LEN, "tx_hash")?;
            validate_bounded_no_ctrl(
                &transfer.token_symbol,
                1,
                MAX_TOKEN_SYMBOL_LEN,
                "token_symbol",
            )?;
            validate_bounded_no_ctrl(&transfer.amount, 1, MAX_AMOUNT_STR_LEN, "amount")?;
            if let Some(addr) = &transfer.from_address {
                validate_bounded_no_ctrl(addr, 0, MAX_WALLET_ADDRESS_LEN, "from_address")?;
            }
            if let Some(addr) = &transfer.to_address {
                validate_bounded_no_ctrl(addr, 0, MAX_WALLET_ADDRESS_LEN, "to_address")?;
            }
            if let Some(addr) = &transfer.token_address {
                validate_bounded_no_ctrl(addr, 1, MAX_WALLET_ADDRESS_LEN, "token_address")?;
            }
            if transfer
                .token_decimals
                .is_some_and(|d| d > MAX_WALLET_TOKEN_DECIMALS)
            {
                return Err(WireError::LimitExceeded("token_decimals"));
            }
            if transfer
                .usd_value
                .is_some_and(|v| !(v.is_finite() && v >= 0.0))
            {
                return Err(WireError::InvalidField("usd_value"));
            }
            if transfer.timestamp_ms <= 0 {
                return Err(WireError::InvalidField("timestamp_ms"));
            }
            Ok(())
        }
        PushEvent::XFeed(event) => match event {
            XFeedEvent::Profile(profile) => validate_x_user_profile(profile),
            XFeedEvent::Post { post, profiles } => {
                if profiles.len() > MAX_X_PROFILES {
                    return Err(WireError::LimitExceeded("profiles"));
                }
                for profile in profiles {
                    validate_x_user_profile(profile)?;
                }
                validate_x_post(post)
            }
        },
    }
}
