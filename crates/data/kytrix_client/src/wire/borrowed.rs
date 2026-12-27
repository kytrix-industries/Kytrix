use crate::wire::schema::{
    CalendarCategory, CalendarDate, CalendarImportance, CalendarPolarity, DisconnectReason,
    ErrorCode, EtfAsset, EtfFlowRow, FearAndGreedSnapshot, MarketIndexAssetClass,
    MarketIndexIntradayPoint, NewsKind, OAuthProvider, PlanCode, PlanFeatures, WalletAssetKind,
    WalletChain, WalletTxKind, XSelectionStatus,
};

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedLinkedIdentity<'a> {
    pub provider: OAuthProvider,
    pub display_handle: Option<&'a str>,
    pub avatar_url: Option<&'a str>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedAccountIdentity<'a> {
    pub user_id: &'a str,
    pub display_name: &'a str,
    pub plan: PlanCode,
    pub identities: Vec<BorrowedLinkedIdentity<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedSessionState<'a> {
    pub identity: BorrowedAccountIdentity<'a>,
    pub features: PlanFeatures,
    pub next_change_at_ms: Option<i64>,
    pub revision: u64,
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedTopic<'a> {
    News,
    MarketIndicesCatalog,
    MarketIndex(&'a str),
    CryptoEtf,
    EconomicCalendar,
    FearAndGreed,
    EthereumWallet,
    SolanaWallet,
    XFeed,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedRejectedTopic<'a> {
    pub topic: BorrowedTopic<'a>,
    pub error: ErrorCode,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedNewsItem<'a> {
    pub id: &'a str,
    pub kind: NewsKind,
    pub channel: Option<&'a str>,
    pub title: Option<&'a str>,
    pub content: &'a str,
    pub url: Option<&'a str>,
    pub published_at_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedNewsEvent<'a> {
    Snapshot(Vec<BorrowedNewsItem<'a>>),
    Item(BorrowedNewsItem<'a>),
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedLocalizedLabel<'a> {
    pub en: &'a str,
    pub zh: &'a str,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedMarketIndexCategory<'a> {
    pub code: &'a str,
    pub name: BorrowedLocalizedLabel<'a>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedMarketIndexDefinition<'a> {
    pub code: &'a str,
    pub category: &'a str,
    pub name: BorrowedLocalizedLabel<'a>,
    pub asset_class: MarketIndexAssetClass,
    pub price_decimals: u8,
    pub market_id: Option<&'a str>,
    pub currency: Option<&'a str>,
    pub featured: bool,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedMarketIndicesCatalog<'a> {
    pub revision: u64,
    pub categories: Vec<BorrowedMarketIndexCategory<'a>>,
    pub indices: Vec<BorrowedMarketIndexDefinition<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedMarketIndexQuote<'a> {
    pub code: &'a str,
    pub last_price: f64,
    pub open_price: f64,
    pub high_price: f64,
    pub low_price: f64,
    pub prev_close_price: f64,
    pub change_pct: f64,
    pub is_trading: bool,
    pub timestamp_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedMarketIndexIntradaySeries<'a> {
    pub code: &'a str,
    pub prev_close_price: f64,
    pub is_previous_session: bool,
    pub points: Vec<MarketIndexIntradayPoint>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedEtfAssetTable<'a> {
    pub asset: EtfAsset,
    pub tickers: Vec<&'a str>,
    pub rows: Vec<EtfFlowRow>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedCryptoEtfSnapshot<'a> {
    pub assets: Vec<BorrowedEtfAssetTable<'a>>,
    pub updated_at_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedCalendarMetricValue<'a> {
    pub display: &'a str,
    pub numeric: Option<f64>,
    pub unit: Option<&'a str>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedCalendarEvent<'a> {
    pub event_id: &'a str,
    pub series_id: Option<&'a str>,
    pub date: CalendarDate,
    pub seconds_of_day: Option<u32>,
    pub country_code: &'a str,
    pub currency: Option<&'a str>,
    pub category: CalendarCategory,
    pub name: &'a str,
    pub importance: CalendarImportance,
    pub reference: Option<&'a str>,
    pub actual: Option<BorrowedCalendarMetricValue<'a>>,
    pub forecast: Option<BorrowedCalendarMetricValue<'a>>,
    pub previous: Option<BorrowedCalendarMetricValue<'a>>,
    pub revised_previous: Option<BorrowedCalendarMetricValue<'a>>,
    pub polarity: CalendarPolarity,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedEconomicCalendarSnapshot<'a> {
    pub window_start: CalendarDate,
    pub window_end: CalendarDate,
    pub events: Vec<BorrowedCalendarEvent<'a>>,
    pub updated_at_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedEconomicCalendarRange<'a> {
    pub from: CalendarDate,
    pub to: CalendarDate,
    pub events: Vec<BorrowedCalendarEvent<'a>>,
    pub fetched_at_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedCalendarHistoryPoint<'a> {
    pub date: CalendarDate,
    pub reference: Option<&'a str>,
    pub actual: Option<BorrowedCalendarMetricValue<'a>>,
    pub forecast: Option<BorrowedCalendarMetricValue<'a>>,
    pub previous: Option<BorrowedCalendarMetricValue<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedEconomicCalendarDetail<'a> {
    pub event_id: &'a str,
    pub series_id: Option<&'a str>,
    pub description: Option<&'a str>,
    pub source: Option<&'a str>,
    pub source_url: Option<&'a str>,
    pub history: Vec<BorrowedCalendarHistoryPoint<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedWalletSelection<'a> {
    pub address: &'a str,
    pub created_at_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedWalletTransfer<'a> {
    pub chain: WalletChain,
    pub event_id: &'a str,
    pub tx_hash: &'a str,
    pub from_address: Option<&'a str>,
    pub to_address: Option<&'a str>,
    pub amount: &'a str,
    pub token_symbol: &'a str,
    pub token_address: Option<&'a str>,
    pub token_decimals: Option<u8>,
    pub asset_kind: WalletAssetKind,
    pub tx_kind: WalletTxKind,
    pub usd_value: Option<f64>,
    pub timestamp_ms: i64,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXUserProfile<'a> {
    pub x_user_id: u64,
    pub username: &'a str,
    pub display_name: &'a str,
    pub avatar_url: &'a str,
    pub verified: bool,
    pub revision: u64,
    pub description: &'a str,
    pub followers_count: u64,
    pub following_count: u64,
    pub protected: bool,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXSelection<'a> {
    pub x_user_id: u64,
    pub status: XSelectionStatus,
    pub swaps_used_30d: u32,
    pub swaps_limit_30d: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub profile: Option<BorrowedXUserProfile<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXTextSegment<'a> {
    pub text: &'a str,
    pub url: Option<&'a str>,
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedXMedia<'a> {
    Image {
        image_url: &'a str,
        width: u32,
        height: u32,
    },
    Video {
        playback_url: &'a str,
        thumbnail_url: &'a str,
        width: u32,
        height: u32,
    },
    Gif {
        animation_url: &'a str,
        image_url: &'a str,
        width: u32,
        height: u32,
    },
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXPostContent<'a> {
    pub post_id: u64,
    pub timestamp_ms: i64,
    pub x_user_id: u64,
    pub text_segments: Vec<BorrowedXTextSegment<'a>>,
    pub media: Vec<BorrowedXMedia<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXRepostedPost<'a> {
    pub content: BorrowedXPostContent<'a>,
    pub quote: Option<BorrowedXPostContent<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedXPostReference<'a> {
    Repost(BorrowedXRepostedPost<'a>),
    Quote(BorrowedXPostContent<'a>),
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXPost<'a> {
    pub content: BorrowedXPostContent<'a>,
    pub edit_root_id: u64,
    pub is_self_thread: bool,
    pub is_backfill: bool,
    pub stage: u8,
    pub reference: Option<BorrowedXPostReference<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) struct BorrowedXPostsBatch<'a> {
    pub posts: Vec<BorrowedXPost<'a>>,
    pub profiles: Vec<BorrowedXUserProfile<'a>>,
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedXFeedEvent<'a> {
    Profile(BorrowedXUserProfile<'a>),
    Post {
        post: BorrowedXPost<'a>,
        profiles: Vec<BorrowedXUserProfile<'a>>,
    },
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedResponsePayload<'a> {
    Ack,
    SubscriptionsAck {
        accepted: Vec<BorrowedTopic<'a>>,
        rejected: Vec<BorrowedRejectedTopic<'a>>,
    },
    XResolvedProfile(BorrowedXUserProfile<'a>),
    XPosts(BorrowedXPostsBatch<'a>),
    XSelections(Vec<BorrowedXSelection<'a>>),
    WalletSelections(Vec<BorrowedWalletSelection<'a>>),
    EconomicCalendarRange(BorrowedEconomicCalendarRange<'a>),
    EconomicCalendarDetail(BorrowedEconomicCalendarDetail<'a>),
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedPushEvent<'a> {
    News(BorrowedNewsEvent<'a>),
    MarketIndicesCatalog(BorrowedMarketIndicesCatalog<'a>),
    MarketIndexQuote(BorrowedMarketIndexQuote<'a>),
    CryptoEtf(BorrowedCryptoEtfSnapshot<'a>),
    EconomicCalendar(BorrowedEconomicCalendarSnapshot<'a>),
    FearAndGreed(FearAndGreedSnapshot),
    WalletTransfer(BorrowedWalletTransfer<'a>),
    XFeed(BorrowedXFeedEvent<'a>),
    MarketIndexIntraday(BorrowedMarketIndexIntradaySeries<'a>),
}

#[derive(bitcode::Decode)]
pub(crate) enum BorrowedServerFrame<'a> {
    SessionState(BorrowedSessionState<'a>),
    Response {
        id: u32,
        result: Result<BorrowedResponsePayload<'a>, ErrorCode>,
    },
    Push(BorrowedPushEvent<'a>),
    AuthChallenge {
        nonce: &'a str,
        expires_at_ms: i64,
    },
    Disconnected(DisconnectReason),
}
