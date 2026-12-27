use data_core::{
    address::{EvmAddress, SolanaAddress, WalletAddress},
    decimal::Decimal,
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent,
        CalendarEventMetrics, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue,
        CalendarPolarity, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoEtfSnapshot, CryptoFearAndGreedSeries, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, EtfAsset, EtfAssetTable, EtfFlowRow, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot, FiniteF64, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem,
        NewsKind, OptFiniteF64, SecondOfDay, UsStocksFearAndGreedSeries, WalletAssetKind,
        WalletChain, WalletSelection, WalletTransfer, WalletTxKind, XFeedEvent, XMedia, XPost,
        XPostContent, XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus,
        XTextSegment, XUserProfile, compare_wallet_selections, parse_x_handle_or_url,
    },
    error::{KytrixError, MutationUnknown},
    session::{
        AccountIdentity, LinkedIdentity, OAuthProvider, PlanCode, PlanFeatures, SessionEntitlements,
    },
};
use smol_str::{SmolStr, format_smolstr};
use url::Url;

use crate::{
    auth::service::is_valid_lowercase_uuid,
    media_cache::{has_clean_raw_url, has_control_char},
    wire::{
        borrowed::{
            BorrowedCalendarEvent, BorrowedCalendarMetricValue, BorrowedCryptoEtfSnapshot,
            BorrowedEconomicCalendarDetail, BorrowedEconomicCalendarRange,
            BorrowedEconomicCalendarSnapshot, BorrowedMarketIndexIntradaySeries,
            BorrowedMarketIndexQuote, BorrowedMarketIndicesCatalog, BorrowedNewsEvent,
            BorrowedNewsItem, BorrowedPushEvent, BorrowedResponsePayload, BorrowedServerFrame,
            BorrowedSessionState, BorrowedTopic, BorrowedWalletTransfer, BorrowedXFeedEvent,
            BorrowedXMedia, BorrowedXPost, BorrowedXPostContent, BorrowedXPostReference,
            BorrowedXPostsBatch, BorrowedXSelection, BorrowedXUserProfile,
        },
        codec::{decode_borrowed_server_frame, decode_server_frame_with},
        schema::{
            self as wire, MAX_AMOUNT_STR_LEN, MAX_AUTH_CHALLENGE_TTL_MS, MAX_CALENDAR_COUNTRY_LEN,
            MAX_CALENDAR_CURRENCY_LEN, MAX_CALENDAR_DESC_LEN, MAX_CALENDAR_EVENTS,
            MAX_CALENDAR_HISTORY_LIMIT, MAX_CALENDAR_ID_LEN, MAX_CALENDAR_METRIC_LEN,
            MAX_CALENDAR_NAME_LEN, MAX_CALENDAR_RANGE_DAYS, MAX_CALENDAR_REF_LEN,
            MAX_CALENDAR_SOURCE_LEN, MAX_CALENDAR_UNIT_LEN, MAX_CNN_INDICATOR_POINTS,
            MAX_CNN_INDICATORS, MAX_DISPLAY_HANDLE_LEN, MAX_DISPLAY_NAME_LEN, MAX_ETF_ASSETS,
            MAX_ETF_ROWS, MAX_ETF_TICKER_LEN, MAX_ETF_TICKERS, MAX_EVENT_ID_LEN,
            MAX_FEAR_AND_GREED_HISTORY_POINTS, MAX_FEAR_AND_GREED_SCORE_BPS, MAX_INDEX_CATEGORIES,
            MAX_INDEX_CURRENCY_LEN, MAX_INDEX_DEFINITIONS, MAX_INDEX_INTRADAY_POINTS,
            MAX_INDEX_MARKET_ID_LEN, MAX_INDEX_PRICE_DECIMALS, MAX_LINKED_IDENTITIES,
            MAX_NEWS_CHANNEL_LEN, MAX_NEWS_CONTENT_LEN, MAX_NEWS_ID_LEN, MAX_NEWS_SNAPSHOT,
            MAX_NEWS_TITLE_LEN, MAX_NONCE_LEN, MAX_SUBSCRIPTION_TOPICS, MAX_TOKEN_SYMBOL_LEN,
            MAX_TOPIC_CODE_LEN, MAX_TX_HASH_LEN, MAX_URL_LEN, MAX_USER_ID_LEN,
            MAX_WALLET_ADDRESS_LEN, MAX_WALLET_SELECTIONS, MAX_WALLET_TOKEN_DECIMALS,
            MAX_X_DESCRIPTION_LEN, MAX_X_MEDIA_ITEMS, MAX_X_POSTS, MAX_X_POSTS_LIMIT,
            MAX_X_PROFILES, MAX_X_SELECTIONS, MAX_X_TEXT_SEGMENT_LEN, MAX_X_TEXT_SEGMENTS,
            MAX_X_USERNAME_LEN, WireError, calendar_days_between, is_valid_calendar_date,
        },
    },
    ws::protocol::{RpcFailure, SubscriptionTopic},
};

pub const MAX_X_MEDIA_URL_BYTES: usize = 2_048;
pub const MAX_X_MEDIA_DIMENSION: u32 = 16_384;
pub const MAX_X_MEDIA_PIXELS: u64 = 100_000_000;
pub const MAX_AMOUNT_STR_BYTES: usize = 128;

const ETH_MAX_UINT256_DECIMAL: &str =
    "115792089237316195423570985008687907853269984665640564039457584007913129639935";
const SOL_MAX_U64_DECIMAL: &str = "18446744073709551615";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedAuthChallenge {
    pub nonce: SmolStr,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawWalletSelection {
    pub address: SmolStr,
    pub created_at_ms: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedPushEvent {
    News(NewsEvent),
    MarketIndicesCatalog(MarketIndicesCatalog),
    MarketIndexQuote(MarketIndexQuote),
    CryptoEtf(CryptoEtfSnapshot),
    EconomicCalendar(EconomicCalendarSnapshot),
    FearAndGreed(FearAndGreedSnapshot),
    WalletTransfer(WalletTransfer),
    XFeed(XFeedEvent),
    MarketIndexIntraday(MarketIndexIntradaySeries),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedResponsePayload {
    Ack,
    SubscriptionsAck {
        accepted: Vec<SubscriptionTopic>,
        rejected: Vec<(SubscriptionTopic, KytrixError)>,
    },
    XResolvedProfile(XUserProfile),
    XPosts(XPostsBatch),
    XSelections(Vec<XSelection>),
    WalletSelections(Vec<RawWalletSelection>),
    EconomicCalendarRange(EconomicCalendarRange),
    EconomicCalendarDetail(EconomicCalendarDetail),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedServerFrame {
    SessionState {
        identity: AccountIdentity,
        entitlements: SessionEntitlements,
    },
    Response {
        id: u32,
        result: Result<DecodedResponsePayload, wire::ErrorCode>,
    },
    Push(DecodedPushEvent),
    AuthChallenge(DecodedAuthChallenge),
    Disconnected(wire::DisconnectReason),
}

pub(crate) fn protocol_err(reason: &'static str) -> KytrixError {
    KytrixError::Protocol {
        reason: SmolStr::new_static(reason),
    }
}

pub(crate) fn invalid_arg(reason: &'static str) -> KytrixError {
    KytrixError::InvalidArgument {
        reason: SmolStr::new_static(reason),
    }
}

pub fn decode_server_frame(
    raw: &[u8],
    buf: &mut bitcode::Buffer,
) -> Result<wire::ServerFrame, KytrixError> {
    decode_server_frame_with(raw, buf).map_err(map_wire_error)
}

pub fn decode_server_frame_model(
    raw: &[u8],
    buf: &mut bitcode::Buffer,
    now_secs: i64,
) -> Result<DecodedServerFrame, KytrixError> {
    let borrowed = decode_borrowed_server_frame(raw, buf).map_err(map_wire_error)?;
    match borrowed {
        BorrowedServerFrame::SessionState(state) => {
            let (identity, entitlements) = decode_borrowed_session_state(state)?;
            Ok(DecodedServerFrame::SessionState {
                identity,
                entitlements,
            })
        }
        BorrowedServerFrame::Response { id, result } => {
            if id == 0 {
                return Err(protocol_err("invalid server wire field: id"));
            }
            let decoded_result = match result {
                Ok(payload) => Ok(decode_borrowed_response_payload(payload)?),
                Err(code) => Err(code),
            };
            Ok(DecodedServerFrame::Response {
                id,
                result: decoded_result,
            })
        }
        BorrowedServerFrame::Push(push) => {
            decode_borrowed_push_event(push).map(DecodedServerFrame::Push)
        }
        BorrowedServerFrame::AuthChallenge {
            nonce,
            expires_at_ms,
        } => decode_auth_challenge(nonce, expires_at_ms, now_secs)
            .map(DecodedServerFrame::AuthChallenge),
        BorrowedServerFrame::Disconnected(reason) => Ok(DecodedServerFrame::Disconnected(reason)),
    }
}

fn map_wire_error(err: WireError) -> KytrixError {
    match err {
        WireError::FrameTooLarge { .. } => protocol_err("server frame exceeds max size"),
        WireError::DecodeFailed => protocol_err("malformed server wire frame"),
        WireError::InvalidField(field) => KytrixError::Protocol {
            reason: format_smolstr!("invalid server wire field: {field}"),
        },
        WireError::LimitExceeded(field) => KytrixError::Protocol {
            reason: format_smolstr!("server wire limit exceeded: {field}"),
        },
    }
}

pub(crate) fn decode_error_code(code: wire::ErrorCode) -> RpcFailure {
    match code {
        wire::ErrorCode::Unauthorized => RpcFailure::Rejected(KytrixError::Authentication),
        wire::ErrorCode::InvalidInput => RpcFailure::Rejected(invalid_arg("invalid input")),
        wire::ErrorCode::FeatureNotEntitled => {
            RpcFailure::Rejected(KytrixError::EntitlementRequired)
        }
        wire::ErrorCode::QuotaExceeded => RpcFailure::Rejected(KytrixError::QuotaExceeded),
        wire::ErrorCode::NotFound => RpcFailure::Rejected(KytrixError::NotFound),
        wire::ErrorCode::Conflict => RpcFailure::Rejected(invalid_arg("conflict")),
        wire::ErrorCode::RateLimited => RpcFailure::Rejected(KytrixError::RateLimited),
        wire::ErrorCode::UpstreamUnavailable => {
            RpcFailure::Rejected(KytrixError::UpstreamUnavailable)
        }
        wire::ErrorCode::Timeout => RpcFailure::Rejected(KytrixError::Timeout),
        wire::ErrorCode::Internal => RpcFailure::Unknown(MutationUnknown::ServerUnknown),
    }
}

pub(crate) fn decode_topic_error(code: wire::ErrorCode) -> KytrixError {
    match decode_error_code(code) {
        RpcFailure::Rejected(err) => err,
        RpcFailure::Unknown(_) => protocol_err("internal server topic error"),
    }
}

pub fn decode_auth_challenge(
    nonce: &str,
    expires_at_ms: i64,
    now_secs: i64,
) -> Result<DecodedAuthChallenge, KytrixError> {
    if nonce.is_empty()
        || nonce.len() > MAX_NONCE_LEN
        || !nonce.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(protocol_err("invalid auth challenge nonce"));
    }
    let now_ms = now_secs.saturating_mul(1_000);
    if expires_at_ms <= now_ms {
        return Err(protocol_err("auth challenge already expired"));
    }
    if expires_at_ms.saturating_sub(now_ms) > MAX_AUTH_CHALLENGE_TTL_MS {
        return Err(protocol_err("auth challenge ttl exceeds maximum"));
    }
    Ok(DecodedAuthChallenge {
        nonce: SmolStr::new(nonce),
        expires_at_ms,
    })
}

fn decode_borrowed_response_payload(
    payload: BorrowedResponsePayload<'_>,
) -> Result<DecodedResponsePayload, KytrixError> {
    match payload {
        BorrowedResponsePayload::Ack => Ok(DecodedResponsePayload::Ack),
        BorrowedResponsePayload::SubscriptionsAck { accepted, rejected } => {
            if accepted.len() > MAX_SUBSCRIPTION_TOPICS || rejected.len() > MAX_SUBSCRIPTION_TOPICS
            {
                return Err(protocol_err("subscriptions ack exceeds limit"));
            }
            let mut decoded_accepted = Vec::with_capacity(accepted.len());
            for topic in accepted {
                decoded_accepted.push(decode_borrowed_topic(topic)?);
            }
            let mut decoded_rejected = Vec::with_capacity(rejected.len());
            for entry in rejected {
                decoded_rejected.push((
                    decode_borrowed_topic(entry.topic)?,
                    decode_topic_error(entry.error),
                ));
            }
            Ok(DecodedResponsePayload::SubscriptionsAck {
                accepted: decoded_accepted,
                rejected: decoded_rejected,
            })
        }
        BorrowedResponsePayload::XResolvedProfile(profile) => {
            decode_borrowed_x_user_profile(profile).map(DecodedResponsePayload::XResolvedProfile)
        }
        BorrowedResponsePayload::XPosts(batch) => {
            decode_borrowed_x_posts_batch(batch).map(DecodedResponsePayload::XPosts)
        }
        BorrowedResponsePayload::XSelections(selections) => {
            decode_borrowed_x_selections(selections).map(DecodedResponsePayload::XSelections)
        }
        BorrowedResponsePayload::WalletSelections(selections) => {
            if selections.len() > MAX_WALLET_SELECTIONS {
                return Err(protocol_err("wallet selections exceed limit"));
            }
            let mut out = Vec::with_capacity(selections.len());
            for sel in selections {
                if sel.address.is_empty()
                    || sel.address.len() > MAX_WALLET_ADDRESS_LEN
                    || has_control_char(sel.address)
                {
                    return Err(protocol_err("invalid wallet selection address"));
                }
                out.push(RawWalletSelection {
                    address: SmolStr::new(sel.address),
                    created_at_ms: decode_timestamp(sel.created_at_ms)?,
                });
            }
            Ok(DecodedResponsePayload::WalletSelections(out))
        }
        BorrowedResponsePayload::EconomicCalendarRange(range) => {
            decode_borrowed_economic_calendar_range(range)
                .map(DecodedResponsePayload::EconomicCalendarRange)
        }
        BorrowedResponsePayload::EconomicCalendarDetail(detail) => {
            decode_borrowed_economic_calendar_detail(detail)
                .map(DecodedResponsePayload::EconomicCalendarDetail)
        }
    }
}

fn decode_borrowed_session_state(
    state: BorrowedSessionState<'_>,
) -> Result<(AccountIdentity, SessionEntitlements), KytrixError> {
    if state.identity.user_id.len() > MAX_USER_ID_LEN
        || !is_valid_lowercase_uuid(state.identity.user_id)
    {
        return Err(protocol_err("invalid session user_id"));
    }
    if state.identity.display_name.len() > MAX_DISPLAY_NAME_LEN
        || has_control_char(state.identity.display_name)
    {
        return Err(protocol_err("invalid session display_name"));
    }
    let display_name = state.identity.display_name.trim();
    if display_name.is_empty() {
        return Err(protocol_err("invalid session display_name"));
    }
    if state.identity.identities.len() > MAX_LINKED_IDENTITIES {
        return Err(protocol_err("session linked identities exceed limit"));
    }

    let plan = decode_plan_code(state.identity.plan);
    let mut identities = Vec::with_capacity(state.identity.identities.len());
    for linked in state.identity.identities {
        if let Some(handle) = linked.display_handle
            && (handle.len() > MAX_DISPLAY_HANDLE_LEN || has_control_char(handle))
        {
            return Err(protocol_err("invalid session linked handle"));
        }
        if let Some(url) = linked.avatar_url
            && !validate_http_or_https_url(url)
        {
            return Err(protocol_err("invalid session linked avatar url"));
        }
        identities.push(LinkedIdentity {
            provider: decode_oauth_provider(linked.provider),
            display_handle: linked.display_handle.map(SmolStr::new),
            avatar_url: linked.avatar_url.map(SmolStr::new),
        });
    }

    let next_change_at = match state.next_change_at_ms {
        Some(ms) => Some(decode_timestamp(ms)?),
        None => None,
    };

    let identity = AccountIdentity {
        user_id: SmolStr::new(state.identity.user_id),
        display_name: SmolStr::new(display_name),
        plan,
        identities,
    };
    let entitlements = SessionEntitlements {
        revision: state.revision,
        plan,
        features: PlanFeatures {
            news: state.features.news,
            crypto_etf: state.features.crypto_etf,
            economic_calendar: state.features.economic_calendar,
            fear_and_greed: state.features.fear_and_greed,
            market_indices: state.features.market_indices,
            ethereum_wallet: state.features.ethereum_wallet,
            solana_wallet: state.features.solana_wallet,
            x_feed: state.features.x_feed,
        },
        next_change_at,
    };
    Ok((identity, entitlements))
}

pub fn decode_session_state(
    state: wire::SessionState,
) -> Result<(AccountIdentity, SessionEntitlements), KytrixError> {
    let borrowed_idents = state
        .identity
        .identities
        .iter()
        .map(|l| crate::wire::borrowed::BorrowedLinkedIdentity {
            provider: l.provider,
            display_handle: l.display_handle.as_deref(),
            avatar_url: l.avatar_url.as_deref(),
        })
        .collect();
    decode_borrowed_session_state(BorrowedSessionState {
        identity: crate::wire::borrowed::BorrowedAccountIdentity {
            user_id: state.identity.user_id.as_str(),
            display_name: state.identity.display_name.as_str(),
            plan: state.identity.plan,
            identities: borrowed_idents,
        },
        features: state.features,
        next_change_at_ms: state.next_change_at_ms,
        revision: state.revision,
    })
}

fn decode_plan_code(plan: wire::PlanCode) -> PlanCode {
    match plan {
        wire::PlanCode::Free => PlanCode::Free,
        wire::PlanCode::Plus => PlanCode::Plus,
        wire::PlanCode::Pro => PlanCode::Pro,
    }
}

fn decode_oauth_provider(provider: wire::OAuthProvider) -> OAuthProvider {
    match provider {
        wire::OAuthProvider::Google => OAuthProvider::Google,
        wire::OAuthProvider::GitHub => OAuthProvider::GitHub,
        wire::OAuthProvider::Microsoft => OAuthProvider::Microsoft,
        wire::OAuthProvider::Telegram => OAuthProvider::Telegram,
        wire::OAuthProvider::Discord => OAuthProvider::Discord,
        wire::OAuthProvider::X => OAuthProvider::X,
    }
}

pub(crate) fn encode_topic(topic: &SubscriptionTopic) -> wire::Topic {
    match topic {
        SubscriptionTopic::News => wire::Topic::News,
        SubscriptionTopic::MarketIndicesCatalog => wire::Topic::MarketIndicesCatalog,
        SubscriptionTopic::MarketIndex(code) => wire::Topic::MarketIndex(code.to_string()),
        SubscriptionTopic::CryptoEtf => wire::Topic::CryptoEtf,
        SubscriptionTopic::EconomicCalendar => wire::Topic::EconomicCalendar,
        SubscriptionTopic::FearAndGreed => wire::Topic::FearAndGreed,
        SubscriptionTopic::EthereumWallet => wire::Topic::EthereumWallet,
        SubscriptionTopic::SolanaWallet => wire::Topic::SolanaWallet,
        SubscriptionTopic::XFeed => wire::Topic::XFeed,
    }
}

fn decode_borrowed_topic(topic: BorrowedTopic<'_>) -> Result<SubscriptionTopic, KytrixError> {
    match topic {
        BorrowedTopic::News => Ok(SubscriptionTopic::News),
        BorrowedTopic::MarketIndicesCatalog => Ok(SubscriptionTopic::MarketIndicesCatalog),
        BorrowedTopic::MarketIndex(code) => {
            let valid =
                validate_index_code(code).map_err(|_| protocol_err("invalid index topic"))?;
            Ok(SubscriptionTopic::MarketIndex(valid))
        }
        BorrowedTopic::CryptoEtf => Ok(SubscriptionTopic::CryptoEtf),
        BorrowedTopic::EconomicCalendar => Ok(SubscriptionTopic::EconomicCalendar),
        BorrowedTopic::FearAndGreed => Ok(SubscriptionTopic::FearAndGreed),
        BorrowedTopic::EthereumWallet => Ok(SubscriptionTopic::EthereumWallet),
        BorrowedTopic::SolanaWallet => Ok(SubscriptionTopic::SolanaWallet),
        BorrowedTopic::XFeed => Ok(SubscriptionTopic::XFeed),
    }
}

#[cfg(test)]
pub(crate) fn decode_topic(topic: wire::Topic) -> Result<SubscriptionTopic, KytrixError> {
    match topic {
        wire::Topic::News => Ok(SubscriptionTopic::News),
        wire::Topic::MarketIndicesCatalog => Ok(SubscriptionTopic::MarketIndicesCatalog),
        wire::Topic::MarketIndex(code) => {
            let valid =
                validate_index_code(&code).map_err(|_| protocol_err("invalid index topic"))?;
            Ok(SubscriptionTopic::MarketIndex(valid))
        }
        wire::Topic::CryptoEtf => Ok(SubscriptionTopic::CryptoEtf),
        wire::Topic::EconomicCalendar => Ok(SubscriptionTopic::EconomicCalendar),
        wire::Topic::FearAndGreed => Ok(SubscriptionTopic::FearAndGreed),
        wire::Topic::EthereumWallet => Ok(SubscriptionTopic::EthereumWallet),
        wire::Topic::SolanaWallet => Ok(SubscriptionTopic::SolanaWallet),
        wire::Topic::XFeed => Ok(SubscriptionTopic::XFeed),
    }
}

fn decode_borrowed_push_event(
    event: BorrowedPushEvent<'_>,
) -> Result<DecodedPushEvent, KytrixError> {
    match event {
        BorrowedPushEvent::News(ev) => decode_borrowed_news_event(ev).map(DecodedPushEvent::News),
        BorrowedPushEvent::MarketIndicesCatalog(cat) => {
            decode_borrowed_market_indices_catalog(cat).map(DecodedPushEvent::MarketIndicesCatalog)
        }
        BorrowedPushEvent::MarketIndexQuote(q) => {
            decode_borrowed_market_index_quote(q).map(DecodedPushEvent::MarketIndexQuote)
        }
        BorrowedPushEvent::CryptoEtf(etf) => {
            decode_borrowed_crypto_etf(etf).map(DecodedPushEvent::CryptoEtf)
        }
        BorrowedPushEvent::EconomicCalendar(cal) => {
            decode_borrowed_economic_calendar(cal).map(DecodedPushEvent::EconomicCalendar)
        }
        BorrowedPushEvent::FearAndGreed(fg) => {
            decode_fear_and_greed(fg).map(DecodedPushEvent::FearAndGreed)
        }
        BorrowedPushEvent::WalletTransfer(wt) => {
            decode_borrowed_wallet_transfer(wt).map(DecodedPushEvent::WalletTransfer)
        }
        BorrowedPushEvent::XFeed(x) => decode_borrowed_x_feed_event(x).map(DecodedPushEvent::XFeed),
        BorrowedPushEvent::MarketIndexIntraday(series) => {
            decode_borrowed_market_index_intraday(series).map(DecodedPushEvent::MarketIndexIntraday)
        }
    }
}

pub fn decode_push_event(event: wire::PushEvent) -> Result<DecodedPushEvent, KytrixError> {
    match event {
        wire::PushEvent::News(ev) => decode_news_event(ev).map(DecodedPushEvent::News),
        wire::PushEvent::MarketIndicesCatalog(cat) => {
            decode_market_indices_catalog(cat).map(DecodedPushEvent::MarketIndicesCatalog)
        }
        wire::PushEvent::MarketIndexQuote(q) => {
            decode_market_index_quote(q).map(DecodedPushEvent::MarketIndexQuote)
        }
        wire::PushEvent::CryptoEtf(etf) => decode_crypto_etf(etf).map(DecodedPushEvent::CryptoEtf),
        wire::PushEvent::EconomicCalendar(cal) => {
            decode_economic_calendar(cal).map(DecodedPushEvent::EconomicCalendar)
        }
        wire::PushEvent::FearAndGreed(fg) => {
            decode_fear_and_greed(fg).map(DecodedPushEvent::FearAndGreed)
        }
        wire::PushEvent::WalletTransfer(wt) => {
            decode_wallet_transfer(wt).map(DecodedPushEvent::WalletTransfer)
        }
        wire::PushEvent::XFeed(x) => decode_x_feed_event(x).map(DecodedPushEvent::XFeed),
        wire::PushEvent::MarketIndexIntraday(series) => {
            decode_market_index_intraday(series).map(DecodedPushEvent::MarketIndexIntraday)
        }
    }
}

fn decode_timestamp(ms: i64) -> Result<UnixMillis, KytrixError> {
    UnixMillis::new(ms).ok_or_else(|| protocol_err("negative timestamp_ms"))
}

fn decode_positive_timestamp(ms: i64, reason: &'static str) -> Result<UnixMillis, KytrixError> {
    if ms <= 0 {
        return Err(protocol_err(reason));
    }
    decode_timestamp(ms)
}

const fn decode_calendar_date(date: wire::CalendarDate) -> CalendarDate {
    CalendarDate {
        year: date.year,
        month: date.month,
        day: date.day,
    }
}

pub(crate) const fn encode_calendar_date(date: CalendarDate) -> wire::CalendarDate {
    wire::CalendarDate {
        year: date.year,
        month: date.month,
        day: date.day,
    }
}

fn decode_borrowed_news_item(item: BorrowedNewsItem<'_>) -> Result<NewsItem, KytrixError> {
    if item.id.is_empty() || item.id.len() > MAX_NEWS_ID_LEN {
        return Err(protocol_err("invalid news item id"));
    }
    if let Some(channel) = item.channel
        && channel.len() > MAX_NEWS_CHANNEL_LEN
    {
        return Err(protocol_err("invalid news item channel"));
    }
    if let Some(title) = item.title
        && title.len() > MAX_NEWS_TITLE_LEN
    {
        return Err(protocol_err("invalid news item title"));
    }
    if item.content.is_empty() || item.content.len() > MAX_NEWS_CONTENT_LEN {
        return Err(protocol_err("invalid news item content"));
    }
    if let Some(url) = item.url
        && !validate_http_or_https_url(url)
    {
        return Err(protocol_err("invalid news item url"));
    }
    Ok(NewsItem {
        id: SmolStr::new(item.id),
        kind: match item.kind {
            wire::NewsKind::General => NewsKind::General,
            wire::NewsKind::Crypto => NewsKind::Crypto,
            wire::NewsKind::Political => NewsKind::Political,
        },
        channel: item.channel.map(SmolStr::new),
        title: item.title.map(SmolStr::new),
        content: SmolStr::new(item.content),
        url: item.url.map(SmolStr::new),
        published_at_ms: decode_positive_timestamp(
            item.published_at_ms,
            "invalid news published_at_ms",
        )?,
    })
}

fn decode_borrowed_news_event(event: BorrowedNewsEvent<'_>) -> Result<NewsEvent, KytrixError> {
    match event {
        BorrowedNewsEvent::Snapshot(items) => {
            if items.len() > MAX_NEWS_SNAPSHOT {
                return Err(protocol_err("news snapshot exceeds limit"));
            }
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(decode_borrowed_news_item(item)?);
            }
            Ok(NewsEvent::Snapshot(decoded))
        }
        BorrowedNewsEvent::Item(item) => decode_borrowed_news_item(item).map(NewsEvent::Item),
    }
}

pub fn decode_news_event(event: wire::NewsEvent) -> Result<NewsEvent, KytrixError> {
    match event {
        wire::NewsEvent::Snapshot(items) => {
            if items.len() > MAX_NEWS_SNAPSHOT {
                return Err(protocol_err("news snapshot exceeds limit"));
            }
            let mut decoded = Vec::with_capacity(items.len());
            for item in items {
                decoded.push(decode_news_item(item)?);
            }
            Ok(NewsEvent::Snapshot(decoded))
        }
        wire::NewsEvent::Item(item) => decode_news_item(item).map(NewsEvent::Item),
    }
}

pub fn decode_news_item(item: wire::NewsItem) -> Result<NewsItem, KytrixError> {
    decode_borrowed_news_item(BorrowedNewsItem {
        id: item.id.as_str(),
        kind: item.kind,
        channel: item.channel.as_deref(),
        title: item.title.as_deref(),
        content: item.content.as_str(),
        url: item.url.as_deref(),
        published_at_ms: item.published_at_ms,
    })
}

pub fn decode_market_index_asset_class(
    asset_class: wire::MarketIndexAssetClass,
) -> MarketIndexAssetClass {
    match asset_class {
        wire::MarketIndexAssetClass::EquityIndex => MarketIndexAssetClass::EquityIndex,
        wire::MarketIndexAssetClass::Forex => MarketIndexAssetClass::Forex,
        wire::MarketIndexAssetClass::BondYield => MarketIndexAssetClass::BondYield,
        wire::MarketIndexAssetClass::Commodity => MarketIndexAssetClass::Commodity,
        wire::MarketIndexAssetClass::Volatility => MarketIndexAssetClass::Volatility,
        wire::MarketIndexAssetClass::Crypto => MarketIndexAssetClass::Crypto,
        wire::MarketIndexAssetClass::Other => MarketIndexAssetClass::Other,
    }
}

fn decode_borrowed_market_indices_catalog(
    catalog: BorrowedMarketIndicesCatalog<'_>,
) -> Result<MarketIndicesCatalog, KytrixError> {
    if catalog.categories.len() > MAX_INDEX_CATEGORIES
        || catalog.indices.len() > MAX_INDEX_DEFINITIONS
    {
        return Err(protocol_err("market indices catalog exceeds limit"));
    }
    let mut categories = Vec::with_capacity(catalog.categories.len());
    for cat in catalog.categories {
        if cat.code.len() > MAX_TOPIC_CODE_LEN
            || cat.code.trim().is_empty()
            || has_control_char(cat.code)
        {
            return Err(protocol_err("invalid catalog category code"));
        }
        if cat.name.en.len() > MAX_CALENDAR_NAME_LEN
            || cat.name.en.trim().is_empty()
            || has_control_char(cat.name.en)
            || cat.name.zh.len() > MAX_CALENDAR_NAME_LEN
            || cat.name.zh.trim().is_empty()
            || has_control_char(cat.name.zh)
        {
            return Err(protocol_err("invalid catalog category name"));
        }
        categories.push(MarketIndexCategory {
            code: SmolStr::new(cat.code),
            name: LocalizedLabel {
                en: SmolStr::new(cat.name.en),
                zh: SmolStr::new(cat.name.zh),
            },
        });
    }
    let mut indices = Vec::with_capacity(catalog.indices.len());
    for def in catalog.indices {
        let code =
            validate_index_code(def.code).map_err(|_| protocol_err("invalid catalog code"))?;
        if def.category.len() > MAX_TOPIC_CODE_LEN
            || def.category.trim().is_empty()
            || has_control_char(def.category)
        {
            return Err(protocol_err("invalid catalog index category"));
        }
        if def.name.en.len() > MAX_CALENDAR_NAME_LEN
            || def.name.en.trim().is_empty()
            || has_control_char(def.name.en)
            || def.name.zh.len() > MAX_CALENDAR_NAME_LEN
            || def.name.zh.trim().is_empty()
            || has_control_char(def.name.zh)
        {
            return Err(protocol_err("invalid catalog index name"));
        }
        if def.price_decimals > MAX_INDEX_PRICE_DECIMALS {
            return Err(protocol_err("invalid catalog price_decimals"));
        }
        let market_id = match def.market_id {
            Some(mic) => {
                if mic.is_empty()
                    || mic.len() > MAX_INDEX_MARKET_ID_LEN
                    || !mic
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                {
                    return Err(protocol_err("invalid catalog market_id"));
                }
                Some(
                    AsciiCode16::new(mic)
                        .ok_or_else(|| protocol_err("invalid catalog market_id"))?,
                )
            }
            None => None,
        };
        let currency = match def.currency {
            Some(ccy) => {
                if !(2..=MAX_INDEX_CURRENCY_LEN).contains(&ccy.len())
                    || !ccy.bytes().all(|b| b.is_ascii_uppercase())
                {
                    return Err(protocol_err("invalid catalog currency"));
                }
                Some(AsciiCode8::new(ccy).ok_or_else(|| protocol_err("invalid catalog currency"))?)
            }
            None => None,
        };
        indices.push(MarketIndexDefinition {
            code,
            category: SmolStr::new(def.category),
            name: LocalizedLabel {
                en: SmolStr::new(def.name.en),
                zh: SmolStr::new(def.name.zh),
            },
            asset_class: decode_market_index_asset_class(def.asset_class),
            price_decimals: def.price_decimals,
            market_id,
            currency,
            featured: def.featured,
        });
    }
    Ok(MarketIndicesCatalog {
        revision: catalog.revision,
        categories,
        indices,
    })
}

pub fn decode_market_indices_catalog(
    catalog: wire::MarketIndicesCatalog,
) -> Result<MarketIndicesCatalog, KytrixError> {
    let borrowed_cats = catalog
        .categories
        .iter()
        .map(|c| crate::wire::borrowed::BorrowedMarketIndexCategory {
            code: c.code.as_str(),
            name: crate::wire::borrowed::BorrowedLocalizedLabel {
                en: c.name.en.as_str(),
                zh: c.name.zh.as_str(),
            },
        })
        .collect();
    let borrowed_indices = catalog
        .indices
        .iter()
        .map(|d| crate::wire::borrowed::BorrowedMarketIndexDefinition {
            code: d.code.as_str(),
            category: d.category.as_str(),
            name: crate::wire::borrowed::BorrowedLocalizedLabel {
                en: d.name.en.as_str(),
                zh: d.name.zh.as_str(),
            },
            asset_class: d.asset_class,
            price_decimals: d.price_decimals,
            market_id: d.market_id.as_deref(),
            currency: d.currency.as_deref(),
            featured: d.featured,
        })
        .collect();
    decode_borrowed_market_indices_catalog(BorrowedMarketIndicesCatalog {
        revision: catalog.revision,
        categories: borrowed_cats,
        indices: borrowed_indices,
    })
}

fn decode_borrowed_market_index_intraday(
    series: BorrowedMarketIndexIntradaySeries<'_>,
) -> Result<MarketIndexIntradaySeries, KytrixError> {
    let code =
        validate_index_code(series.code).map_err(|_| protocol_err("invalid intraday code"))?;
    let prev_close_price = FiniteF64::new(series.prev_close_price)
        .ok_or_else(|| protocol_err("non-finite intraday prev_close_price"))?;
    if series.points.len() > MAX_INDEX_INTRADAY_POINTS {
        return Err(protocol_err("intraday points exceed limit"));
    }
    let mut prev_ts = 0i64;
    let mut bad_ts = false;
    let mut bad_price = false;
    let points: Vec<MarketIndexIntradayPoint> = series
        .points
        .into_iter()
        .map(|pt| {
            let timestamp_ms = match UnixMillis::new(pt.timestamp_ms) {
                Some(ts) if pt.timestamp_ms > 0 && pt.timestamp_ms >= prev_ts => {
                    prev_ts = pt.timestamp_ms;
                    ts
                }
                _ => {
                    bad_ts = true;
                    UnixMillis::ZERO
                }
            };
            let price = match FiniteF64::new(pt.price) {
                Some(p) => p,
                None => {
                    bad_price = true;
                    FiniteF64::ZERO
                }
            };
            MarketIndexIntradayPoint {
                timestamp_ms,
                price,
            }
        })
        .collect();
    if bad_ts {
        return Err(protocol_err("invalid intraday point timestamp"));
    }
    if bad_price {
        return Err(protocol_err("non-finite intraday point price"));
    }
    Ok(MarketIndexIntradaySeries {
        code,
        prev_close_price,
        is_previous_session: series.is_previous_session,
        points,
    })
}

pub fn decode_market_index_intraday(
    series: wire::MarketIndexIntradaySeries,
) -> Result<MarketIndexIntradaySeries, KytrixError> {
    decode_borrowed_market_index_intraday(BorrowedMarketIndexIntradaySeries {
        code: series.code.as_str(),
        prev_close_price: series.prev_close_price,
        is_previous_session: series.is_previous_session,
        points: series.points,
    })
}

fn decode_borrowed_market_index_quote(
    quote: BorrowedMarketIndexQuote<'_>,
) -> Result<MarketIndexQuote, KytrixError> {
    let code = validate_index_code(quote.code).map_err(|_| protocol_err("invalid quote code"))?;
    let last_price = FiniteF64::new(quote.last_price)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    let open_price = FiniteF64::new(quote.open_price)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    let high_price = FiniteF64::new(quote.high_price)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    let low_price = FiniteF64::new(quote.low_price)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    let prev_close_price = FiniteF64::new(quote.prev_close_price)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    let change_pct = FiniteF64::new(quote.change_pct)
        .ok_or_else(|| protocol_err("non-finite market index quote"))?;
    Ok(MarketIndexQuote {
        code,
        last_price,
        open_price,
        high_price,
        low_price,
        prev_close_price,
        change_pct,
        is_trading: quote.is_trading,
        timestamp_ms: decode_positive_timestamp(quote.timestamp_ms, "invalid quote timestamp_ms")?,
    })
}

pub fn decode_market_index_quote(
    quote: wire::MarketIndexQuote,
) -> Result<MarketIndexQuote, KytrixError> {
    decode_borrowed_market_index_quote(BorrowedMarketIndexQuote {
        code: quote.code.as_str(),
        last_price: quote.last_price,
        open_price: quote.open_price,
        high_price: quote.high_price,
        low_price: quote.low_price,
        prev_close_price: quote.prev_close_price,
        change_pct: quote.change_pct,
        is_trading: quote.is_trading,
        timestamp_ms: quote.timestamp_ms,
    })
}

fn decode_borrowed_crypto_etf(
    snapshot: BorrowedCryptoEtfSnapshot<'_>,
) -> Result<CryptoEtfSnapshot, KytrixError> {
    if snapshot.assets.len() > MAX_ETF_ASSETS {
        return Err(protocol_err("crypto etf assets exceed limit"));
    }
    let updated_at_ms =
        decode_positive_timestamp(snapshot.updated_at_ms, "invalid crypto etf updated_at_ms")?;
    let mut assets = Vec::with_capacity(snapshot.assets.len());
    for table in snapshot.assets {
        if table.tickers.len() > MAX_ETF_TICKERS || table.rows.len() > MAX_ETF_ROWS {
            return Err(protocol_err("crypto etf table exceeds limit"));
        }
        let asset = match table.asset {
            wire::EtfAsset::Btc => EtfAsset::Btc,
            wire::EtfAsset::Eth => EtfAsset::Eth,
            wire::EtfAsset::Sol => EtfAsset::Sol,
            wire::EtfAsset::Hype => EtfAsset::Hype,
        };
        let mut tickers = Vec::with_capacity(table.tickers.len());
        for ticker in table.tickers {
            if ticker.len() > MAX_ETF_TICKER_LEN
                || ticker.trim().is_empty()
                || has_control_char(ticker)
            {
                return Err(protocol_err("invalid crypto etf ticker"));
            }
            tickers.push(SmolStr::new(ticker));
        }
        let expected_width = tickers.len();
        for row in &table.rows {
            if !is_valid_calendar_date(row.date) {
                return Err(protocol_err("invalid crypto etf row date"));
            }
            if row.values.len() != expected_width {
                return Err(protocol_err("crypto etf row width mismatch"));
            }
            if row.values.iter().any(|v| v.is_some_and(|x| !x.is_finite()))
                || row.total.is_some_and(|x| !x.is_finite())
            {
                return Err(protocol_err("non-finite crypto etf flow"));
            }
        }
        let rows: Vec<EtfFlowRow> = table
            .rows
            .into_iter()
            .map(|row| EtfFlowRow {
                date: decode_calendar_date(row.date),
                values: row
                    .values
                    .into_iter()
                    .map(|v| OptFiniteF64::from_option(v).unwrap_or(OptFiniteF64::NONE))
                    .collect(),
                total: OptFiniteF64::from_option(row.total).unwrap_or(OptFiniteF64::NONE),
            })
            .collect();
        assets.push(EtfAssetTable {
            asset,
            tickers,
            rows,
        });
    }
    Ok(CryptoEtfSnapshot {
        assets,
        updated_at_ms,
    })
}

pub fn decode_crypto_etf(
    snapshot: wire::CryptoEtfSnapshot,
) -> Result<CryptoEtfSnapshot, KytrixError> {
    let assets = snapshot
        .assets
        .iter()
        .map(|table| crate::wire::borrowed::BorrowedEtfAssetTable {
            asset: table.asset,
            tickers: table.tickers.iter().map(String::as_str).collect(),
            rows: table.rows.clone(),
        })
        .collect();
    decode_borrowed_crypto_etf(BorrowedCryptoEtfSnapshot {
        assets,
        updated_at_ms: snapshot.updated_at_ms,
    })
}

fn decode_calendar_category(category: wire::CalendarCategory) -> CalendarCategory {
    match category {
        wire::CalendarCategory::Unspecified => CalendarCategory::Unspecified,
        wire::CalendarCategory::CentralBank => CalendarCategory::CentralBank,
        wire::CalendarCategory::Inflation => CalendarCategory::Inflation,
        wire::CalendarCategory::Employment => CalendarCategory::Employment,
        wire::CalendarCategory::Growth => CalendarCategory::Growth,
        wire::CalendarCategory::Manufacturing => CalendarCategory::Manufacturing,
        wire::CalendarCategory::Consumer => CalendarCategory::Consumer,
        wire::CalendarCategory::Trade => CalendarCategory::Trade,
        wire::CalendarCategory::Housing => CalendarCategory::Housing,
        wire::CalendarCategory::Bonds => CalendarCategory::Bonds,
        wire::CalendarCategory::Confidence => CalendarCategory::Confidence,
        wire::CalendarCategory::Speech => CalendarCategory::Speech,
        wire::CalendarCategory::Holiday => CalendarCategory::Holiday,
        wire::CalendarCategory::Other => CalendarCategory::Other,
    }
}

fn decode_calendar_importance(importance: wire::CalendarImportance) -> CalendarImportance {
    match importance {
        wire::CalendarImportance::Unspecified => CalendarImportance::Unspecified,
        wire::CalendarImportance::Low => CalendarImportance::Low,
        wire::CalendarImportance::Medium => CalendarImportance::Medium,
        wire::CalendarImportance::High => CalendarImportance::High,
    }
}

fn decode_calendar_polarity(polarity: wire::CalendarPolarity) -> CalendarPolarity {
    match polarity {
        wire::CalendarPolarity::Neutral => CalendarPolarity::Neutral,
        wire::CalendarPolarity::HigherIsStronger => CalendarPolarity::HigherIsStronger,
        wire::CalendarPolarity::LowerIsStronger => CalendarPolarity::LowerIsStronger,
    }
}

fn decode_borrowed_calendar_metric(
    metric: BorrowedCalendarMetricValue<'_>,
) -> Result<CalendarMetricValue, KytrixError> {
    if metric.display.len() > MAX_CALENDAR_METRIC_LEN
        || metric.display.trim().is_empty()
        || has_control_char(metric.display)
    {
        return Err(protocol_err("invalid calendar metric display"));
    }
    let numeric = OptFiniteF64::from_option(metric.numeric)
        .ok_or_else(|| protocol_err("non-finite calendar metric numeric"))?;
    if let Some(unit) = metric.unit
        && (unit.len() > MAX_CALENDAR_UNIT_LEN || unit.trim().is_empty() || has_control_char(unit))
    {
        return Err(protocol_err("invalid calendar metric unit"));
    }
    Ok(CalendarMetricValue {
        display: SmolStr::new(metric.display),
        numeric,
        unit: metric.unit.map(SmolStr::new),
    })
}

fn decode_borrowed_calendar_event(
    ev: BorrowedCalendarEvent<'_>,
) -> Result<CalendarEvent, KytrixError> {
    if ev.event_id.len() > MAX_CALENDAR_ID_LEN
        || ev.event_id.trim().is_empty()
        || has_control_char(ev.event_id)
    {
        return Err(protocol_err("invalid calendar event_id"));
    }
    if let Some(sid) = ev.series_id
        && (sid.len() > MAX_CALENDAR_ID_LEN || sid.trim().is_empty() || has_control_char(sid))
    {
        return Err(protocol_err("invalid calendar series_id"));
    }
    if !is_valid_calendar_date(ev.date) {
        return Err(protocol_err("invalid calendar event date"));
    }
    let seconds_of_day = match ev.seconds_of_day {
        Some(s) => Some(
            SecondOfDay::new(s).ok_or_else(|| protocol_err("invalid calendar seconds_of_day"))?,
        ),
        None => None,
    };
    if ev.country_code.len() > MAX_CALENDAR_COUNTRY_LEN
        || ev.country_code.trim().is_empty()
        || has_control_char(ev.country_code)
    {
        return Err(protocol_err("invalid calendar country_code"));
    }
    let country_code = AsciiCode16::new(ev.country_code)
        .ok_or_else(|| protocol_err("invalid calendar country_code"))?;
    let currency = match ev.currency {
        Some(cur) => {
            if !(2..=MAX_CALENDAR_CURRENCY_LEN).contains(&cur.len())
                || !cur.bytes().all(|b| b.is_ascii_uppercase())
            {
                return Err(protocol_err("invalid calendar currency"));
            }
            Some(AsciiCode8::new(cur).ok_or_else(|| protocol_err("invalid calendar currency"))?)
        }
        None => None,
    };
    if ev.name.len() > MAX_CALENDAR_NAME_LEN
        || ev.name.trim().is_empty()
        || has_control_char(ev.name)
    {
        return Err(protocol_err("invalid calendar event name"));
    }
    if let Some(r) = ev.reference
        && (r.is_empty() || r.len() > MAX_CALENDAR_REF_LEN || has_control_char(r))
    {
        return Err(protocol_err("invalid calendar reference"));
    }
    let actual = ev.actual.map(decode_borrowed_calendar_metric).transpose()?;
    let forecast = ev
        .forecast
        .map(decode_borrowed_calendar_metric)
        .transpose()?;
    let previous = ev
        .previous
        .map(decode_borrowed_calendar_metric)
        .transpose()?;
    let revised_previous = ev
        .revised_previous
        .map(decode_borrowed_calendar_metric)
        .transpose()?;
    let metrics = CalendarEventMetrics {
        actual,
        forecast,
        previous,
        revised_previous,
    };
    Ok(CalendarEvent {
        event_id: SmolStr::new(ev.event_id),
        series_id: ev.series_id.map(SmolStr::new),
        date: decode_calendar_date(ev.date),
        seconds_of_day,
        country_code,
        currency,
        category: decode_calendar_category(ev.category),
        name: SmolStr::new(ev.name),
        importance: decode_calendar_importance(ev.importance),
        reference: ev.reference.map(SmolStr::new),
        metrics,
        polarity: decode_calendar_polarity(ev.polarity),
    })
}

fn borrow_metric(m: &wire::CalendarMetricValue) -> BorrowedCalendarMetricValue<'_> {
    BorrowedCalendarMetricValue {
        display: m.display.as_str(),
        numeric: m.numeric,
        unit: m.unit.as_deref(),
    }
}

fn borrow_calendar_event(ev: &wire::CalendarEvent) -> BorrowedCalendarEvent<'_> {
    BorrowedCalendarEvent {
        event_id: ev.event_id.as_str(),
        series_id: ev.series_id.as_deref(),
        date: ev.date,
        seconds_of_day: ev.seconds_of_day,
        country_code: ev.country_code.as_str(),
        currency: ev.currency.as_deref(),
        category: ev.category,
        name: ev.name.as_str(),
        importance: ev.importance,
        reference: ev.reference.as_deref(),
        actual: ev.actual.as_ref().map(borrow_metric),
        forecast: ev.forecast.as_ref().map(borrow_metric),
        previous: ev.previous.as_ref().map(borrow_metric),
        revised_previous: ev.revised_previous.as_ref().map(borrow_metric),
        polarity: ev.polarity,
    }
}

pub fn decode_calendar_event(ev: wire::CalendarEvent) -> Result<CalendarEvent, KytrixError> {
    decode_borrowed_calendar_event(borrow_calendar_event(&ev))
}

fn decode_borrowed_economic_calendar(
    snapshot: BorrowedEconomicCalendarSnapshot<'_>,
) -> Result<EconomicCalendarSnapshot, KytrixError> {
    if snapshot.events.len() > MAX_CALENDAR_EVENTS {
        return Err(protocol_err("economic calendar events exceed limit"));
    }
    if !is_valid_calendar_date(snapshot.window_start)
        || !is_valid_calendar_date(snapshot.window_end)
        || snapshot.window_start > snapshot.window_end
    {
        return Err(protocol_err("invalid economic calendar window"));
    }
    let updated_at_ms =
        decode_positive_timestamp(snapshot.updated_at_ms, "invalid calendar updated_at_ms")?;
    let mut events = Vec::with_capacity(snapshot.events.len());
    for ev in snapshot.events {
        events.push(decode_borrowed_calendar_event(ev)?);
    }
    Ok(EconomicCalendarSnapshot {
        window_start: decode_calendar_date(snapshot.window_start),
        window_end: decode_calendar_date(snapshot.window_end),
        events,
        updated_at_ms,
    })
}

pub fn decode_economic_calendar(
    snapshot: wire::EconomicCalendarSnapshot,
) -> Result<EconomicCalendarSnapshot, KytrixError> {
    let borrowed_events = snapshot.events.iter().map(borrow_calendar_event).collect();
    decode_borrowed_economic_calendar(BorrowedEconomicCalendarSnapshot {
        window_start: snapshot.window_start,
        window_end: snapshot.window_end,
        events: borrowed_events,
        updated_at_ms: snapshot.updated_at_ms,
    })
}

fn decode_borrowed_economic_calendar_range(
    range: BorrowedEconomicCalendarRange<'_>,
) -> Result<EconomicCalendarRange, KytrixError> {
    if range.events.len() > MAX_CALENDAR_EVENTS {
        return Err(protocol_err("economic calendar range events exceed limit"));
    }
    if !is_valid_calendar_date(range.from)
        || !is_valid_calendar_date(range.to)
        || range.from > range.to
        || calendar_days_between(range.from, range.to)
            .is_none_or(|days| days > MAX_CALENDAR_RANGE_DAYS)
    {
        return Err(protocol_err("invalid economic calendar range"));
    }
    let fetched_at_ms =
        decode_positive_timestamp(range.fetched_at_ms, "invalid calendar fetched_at_ms")?;
    let mut events = Vec::with_capacity(range.events.len());
    for ev in range.events {
        events.push(decode_borrowed_calendar_event(ev)?);
    }
    Ok(EconomicCalendarRange {
        from: decode_calendar_date(range.from),
        to: decode_calendar_date(range.to),
        events,
        fetched_at_ms,
    })
}

pub fn decode_economic_calendar_range(
    range: wire::EconomicCalendarRange,
) -> Result<EconomicCalendarRange, KytrixError> {
    let borrowed_events = range.events.iter().map(borrow_calendar_event).collect();
    decode_borrowed_economic_calendar_range(BorrowedEconomicCalendarRange {
        from: range.from,
        to: range.to,
        events: borrowed_events,
        fetched_at_ms: range.fetched_at_ms,
    })
}

fn decode_borrowed_economic_calendar_detail(
    detail: BorrowedEconomicCalendarDetail<'_>,
) -> Result<EconomicCalendarDetail, KytrixError> {
    if detail.event_id.len() > MAX_CALENDAR_ID_LEN
        || detail.event_id.trim().is_empty()
        || has_control_char(detail.event_id)
    {
        return Err(protocol_err("invalid calendar detail event_id"));
    }
    if let Some(sid) = detail.series_id
        && (sid.len() > MAX_CALENDAR_ID_LEN || sid.trim().is_empty() || has_control_char(sid))
    {
        return Err(protocol_err("invalid calendar detail series_id"));
    }
    if let Some(desc) = detail.description
        && (desc.is_empty() || desc.len() > MAX_CALENDAR_DESC_LEN || has_control_char(desc))
    {
        return Err(protocol_err("invalid calendar detail description"));
    }
    if let Some(src) = detail.source
        && (src.len() > MAX_CALENDAR_SOURCE_LEN || src.trim().is_empty() || has_control_char(src))
    {
        return Err(protocol_err("invalid calendar detail source"));
    }
    if let Some(url) = detail.source_url
        && !validate_http_or_https_url(url)
    {
        return Err(protocol_err("invalid calendar detail source_url"));
    }
    if detail.history.len() > usize::from(MAX_CALENDAR_HISTORY_LIMIT) {
        return Err(protocol_err("calendar detail history exceeds limit"));
    }
    let mut history = Vec::with_capacity(detail.history.len());
    for pt in detail.history {
        if !is_valid_calendar_date(pt.date) {
            return Err(protocol_err("invalid calendar history date"));
        }
        if let Some(r) = pt.reference
            && (r.is_empty() || r.len() > MAX_CALENDAR_REF_LEN || has_control_char(r))
        {
            return Err(protocol_err("invalid calendar history reference"));
        }
        history.push(CalendarHistoryPoint {
            date: decode_calendar_date(pt.date),
            reference: pt.reference.map(SmolStr::new),
            actual: pt.actual.map(decode_borrowed_calendar_metric).transpose()?,
            forecast: pt
                .forecast
                .map(decode_borrowed_calendar_metric)
                .transpose()?,
            previous: pt
                .previous
                .map(decode_borrowed_calendar_metric)
                .transpose()?,
        });
    }
    Ok(EconomicCalendarDetail {
        event_id: SmolStr::new(detail.event_id),
        series_id: detail.series_id.map(SmolStr::new),
        description: detail.description.map(SmolStr::new),
        source: detail.source.map(SmolStr::new),
        source_url: detail.source_url.map(SmolStr::new),
        history,
    })
}

pub fn decode_economic_calendar_detail(
    detail: wire::EconomicCalendarDetail,
) -> Result<EconomicCalendarDetail, KytrixError> {
    let borrowed_history = detail
        .history
        .iter()
        .map(|pt| crate::wire::borrowed::BorrowedCalendarHistoryPoint {
            date: pt.date,
            reference: pt.reference.as_deref(),
            actual: pt.actual.as_ref().map(borrow_metric),
            forecast: pt.forecast.as_ref().map(borrow_metric),
            previous: pt.previous.as_ref().map(borrow_metric),
        })
        .collect();
    decode_borrowed_economic_calendar_detail(BorrowedEconomicCalendarDetail {
        event_id: detail.event_id.as_str(),
        series_id: detail.series_id.as_deref(),
        description: detail.description.as_deref(),
        source: detail.source.as_deref(),
        source_url: detail.source_url.as_deref(),
        history: borrowed_history,
    })
}

fn decode_cnn_indicator_kind(kind: wire::CnnIndicatorKind) -> CnnIndicatorKind {
    match kind {
        wire::CnnIndicatorKind::MarketMomentumSp500 => CnnIndicatorKind::MarketMomentumSp500,
        wire::CnnIndicatorKind::StockPriceStrength => CnnIndicatorKind::StockPriceStrength,
        wire::CnnIndicatorKind::StockPriceBreadth => CnnIndicatorKind::StockPriceBreadth,
        wire::CnnIndicatorKind::PutCallOptions => CnnIndicatorKind::PutCallOptions,
        wire::CnnIndicatorKind::MarketVolatilityVix => CnnIndicatorKind::MarketVolatilityVix,
        wire::CnnIndicatorKind::SafeHavenDemand => CnnIndicatorKind::SafeHavenDemand,
        wire::CnnIndicatorKind::JunkBondDemand => CnnIndicatorKind::JunkBondDemand,
    }
}

fn decode_fear_and_greed_history(
    points: Vec<wire::FearAndGreedHistoryPoint>,
) -> Result<Vec<FearAndGreedHistoryPoint>, KytrixError> {
    if points.len() > MAX_FEAR_AND_GREED_HISTORY_POINTS {
        return Err(protocol_err("fear and greed history exceeds limit"));
    }
    let mut bad_date = false;
    let mut bad_score = false;
    let out: Vec<FearAndGreedHistoryPoint> = points
        .into_iter()
        .map(|pt| {
            if !is_valid_calendar_date(pt.date) {
                bad_date = true;
            }
            if pt.score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                bad_score = true;
            }
            FearAndGreedHistoryPoint {
                date: decode_calendar_date(pt.date),
                score_bps: pt.score_bps,
            }
        })
        .collect();
    if bad_date {
        return Err(protocol_err("invalid fear and greed history date"));
    }
    if bad_score {
        return Err(protocol_err("invalid fear and greed score_bps"));
    }
    Ok(out)
}

pub fn decode_fear_and_greed(
    snapshot: wire::FearAndGreedSnapshot,
) -> Result<FearAndGreedSnapshot, KytrixError> {
    let updated_at_ms = decode_positive_timestamp(
        snapshot.updated_at_ms,
        "invalid fear and greed updated_at_ms",
    )?;
    let crypto = match snapshot.crypto {
        Some(c) => {
            if c.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                return Err(protocol_err("invalid fear and greed current_score_bps"));
            }
            Some(CryptoFearAndGreedSeries {
                current_score_bps: c.current_score_bps,
                history: decode_fear_and_greed_history(c.history)?,
                updated_at_ms: decode_positive_timestamp(
                    c.updated_at_ms,
                    "invalid crypto fear and greed updated_at_ms",
                )?,
            })
        }
        None => None,
    };
    let us_stocks = match snapshot.us_stocks {
        Some(us) => {
            if us.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                return Err(protocol_err("invalid fear and greed current_score_bps"));
            }
            if us.indicators.len() > MAX_CNN_INDICATORS {
                return Err(protocol_err("cnn indicators exceed limit"));
            }
            let mut seen_mask = 0u8;
            let mut indicators = Vec::with_capacity(us.indicators.len());
            for ind in us.indicators {
                let bit = 1u8 << (ind.kind as u8);
                if (seen_mask & bit) != 0 {
                    return Err(protocol_err("duplicate cnn indicator kind"));
                }
                seen_mask |= bit;
                if ind.current_score_bps > MAX_FEAR_AND_GREED_SCORE_BPS {
                    return Err(protocol_err("invalid cnn indicator current_score_bps"));
                }
                let latest_value = OptFiniteF64::from_option(ind.latest_value)
                    .ok_or_else(|| protocol_err("non-finite cnn latest_value"))?;
                if ind.history.len() > MAX_CNN_INDICATOR_POINTS {
                    return Err(protocol_err("cnn indicator history exceeds limit"));
                }
                let mut bad_date = false;
                let mut bad_value = false;
                let mut bad_ref = false;
                let history: Vec<CnnIndicatorPoint> = ind
                    .history
                    .into_iter()
                    .map(|pt| {
                        if !is_valid_calendar_date(pt.date) {
                            bad_date = true;
                        }
                        let value = match FiniteF64::new(pt.value) {
                            Some(v) => v,
                            None => {
                                bad_value = true;
                                FiniteF64::ZERO
                            }
                        };
                        let reference = match OptFiniteF64::from_option(pt.reference) {
                            Some(r) => r,
                            None => {
                                bad_ref = true;
                                OptFiniteF64::NONE
                            }
                        };
                        CnnIndicatorPoint {
                            date: decode_calendar_date(pt.date),
                            value,
                            reference,
                        }
                    })
                    .collect();
                if bad_date {
                    return Err(protocol_err("invalid cnn indicator date"));
                }
                if bad_value {
                    return Err(protocol_err("non-finite cnn indicator value"));
                }
                if bad_ref {
                    return Err(protocol_err("non-finite cnn indicator reference"));
                }
                indicators.push(CnnIndicatorSeries {
                    kind: decode_cnn_indicator_kind(ind.kind),
                    current_score_bps: ind.current_score_bps,
                    latest_value,
                    history,
                    updated_at_ms: decode_positive_timestamp(
                        ind.updated_at_ms,
                        "invalid cnn indicator updated_at_ms",
                    )?,
                });
            }
            Some(UsStocksFearAndGreedSeries {
                current_score_bps: us.current_score_bps,
                history: decode_fear_and_greed_history(us.history)?,
                indicators,
                updated_at_ms: decode_positive_timestamp(
                    us.updated_at_ms,
                    "invalid us stocks fear and greed updated_at_ms",
                )?,
            })
        }
        None => None,
    };
    Ok(FearAndGreedSnapshot {
        crypto,
        us_stocks,
        updated_at_ms,
    })
}

pub(crate) fn encode_wallet_chain(chain: WalletChain) -> wire::WalletChain {
    match chain {
        WalletChain::Ethereum => wire::WalletChain::Ethereum,
        WalletChain::Solana => wire::WalletChain::Solana,
    }
}

fn decode_wallet_chain(chain: wire::WalletChain) -> WalletChain {
    match chain {
        wire::WalletChain::Ethereum => WalletChain::Ethereum,
        wire::WalletChain::Solana => WalletChain::Solana,
    }
}

pub fn decode_raw_wallet_selections(
    chain: WalletChain,
    items: Vec<RawWalletSelection>,
) -> Result<Vec<WalletSelection>, KytrixError> {
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        let address = normalize_server_wallet_address(chain, item.address.as_str())?;
        decoded.push(WalletSelection {
            address,
            created_at_ms: item.created_at_ms,
        });
    }
    decoded.sort_by(compare_wallet_selections);
    Ok(decoded)
}

pub fn decode_wallet_selections(
    chain: WalletChain,
    items: Vec<wire::WalletSelection>,
) -> Result<Vec<WalletSelection>, KytrixError> {
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        let address = normalize_server_wallet_address(chain, &item.address)?;
        decoded.push(WalletSelection {
            address,
            created_at_ms: decode_timestamp(item.created_at_ms)?,
        });
    }
    decoded.sort_by(compare_wallet_selections);
    Ok(decoded)
}

fn normalize_server_wallet_address(
    chain: WalletChain,
    raw: &str,
) -> Result<WalletAddress, KytrixError> {
    if raw.trim() != raw {
        return Err(protocol_err("invalid wallet address in server payload"));
    }
    match chain {
        WalletChain::Ethereum => WalletAddress::parse_evm_case_insensitive(raw)
            .map_err(|_| protocol_err("invalid ethereum address in server payload")),
        WalletChain::Solana => WalletAddress::parse_solana(raw)
            .map_err(|_| protocol_err("invalid solana address in server payload")),
    }
}

fn validate_wallet_text_field(
    value: &str,
    max_len: usize,
    reason: &'static str,
) -> Result<(), KytrixError> {
    if value.is_empty() || value.len() > max_len || has_control_char(value) {
        return Err(protocol_err(reason));
    }
    Ok(())
}

fn decode_wallet_asset_kind(kind: wire::WalletAssetKind) -> WalletAssetKind {
    match kind {
        wire::WalletAssetKind::Native => WalletAssetKind::Native,
        wire::WalletAssetKind::Erc20 => WalletAssetKind::Erc20,
        wire::WalletAssetKind::Spl => WalletAssetKind::Spl,
        wire::WalletAssetKind::Internal => WalletAssetKind::Internal,
        wire::WalletAssetKind::Unknown => WalletAssetKind::Unknown,
    }
}

fn decode_wallet_tx_kind(kind: wire::WalletTxKind) -> WalletTxKind {
    match kind {
        wire::WalletTxKind::Transfer => WalletTxKind::Transfer,
        wire::WalletTxKind::Swap => WalletTxKind::Swap,
        wire::WalletTxKind::Mint => WalletTxKind::Mint,
        wire::WalletTxKind::Burn => WalletTxKind::Burn,
        wire::WalletTxKind::Contract => WalletTxKind::Contract,
        wire::WalletTxKind::Unknown => WalletTxKind::Unknown,
    }
}

fn decode_borrowed_wallet_transfer(
    transfer: BorrowedWalletTransfer<'_>,
) -> Result<WalletTransfer, KytrixError> {
    validate_wallet_text_field(
        transfer.event_id,
        MAX_EVENT_ID_LEN,
        "invalid wallet event_id",
    )?;
    validate_wallet_text_field(transfer.tx_hash, MAX_TX_HASH_LEN, "invalid wallet tx_hash")?;
    validate_wallet_text_field(
        transfer.token_symbol,
        MAX_TOKEN_SYMBOL_LEN,
        "invalid wallet token_symbol",
    )?;
    validate_wallet_text_field(
        transfer.amount,
        MAX_AMOUNT_STR_LEN,
        "invalid wallet transfer amount",
    )?;
    let timestamp_ms =
        decode_positive_timestamp(transfer.timestamp_ms, "invalid wallet timestamp_ms")?;
    let chain = decode_wallet_chain(transfer.chain);
    let from_address = match transfer.from_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, addr)?),
        None => None,
    };
    let to_address = match transfer.to_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, addr)?),
        None => None,
    };
    let max_int = match chain {
        WalletChain::Ethereum => ETH_MAX_UINT256_DECIMAL,
        WalletChain::Solana => SOL_MAX_U64_DECIMAL,
    };
    if !validate_decimal_uint_bound(transfer.amount, max_int) {
        return Err(protocol_err("invalid wallet transfer amount"));
    }
    let amount = transfer
        .amount
        .parse::<Decimal>()
        .map_err(|_| protocol_err("invalid wallet transfer amount"))?;
    if amount.is_sign_negative() {
        return Err(protocol_err("invalid wallet transfer amount"));
    }
    let token_address = match transfer.token_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, addr)?),
        None => None,
    };
    if transfer
        .token_decimals
        .is_some_and(|d| d > MAX_WALLET_TOKEN_DECIMALS)
    {
        return Err(protocol_err("invalid wallet token_decimals"));
    }
    let usd_value = match transfer.usd_value {
        Some(v) => {
            if !(v.is_finite() && v >= 0.0) {
                return Err(protocol_err("invalid wallet usd_value"));
            }
            let clean = if v == 0.0 { 0.0 } else { v };
            let dec =
                Decimal::try_from(clean).map_err(|_| protocol_err("invalid wallet usd_value"))?;
            Some(dec)
        }
        None => None,
    };
    Ok(WalletTransfer {
        chain,
        event_id: SmolStr::new(transfer.event_id),
        tx_hash: SmolStr::new(transfer.tx_hash),
        from_address,
        to_address,
        amount,
        token_symbol: SmolStr::new(transfer.token_symbol),
        token_address,
        token_decimals: transfer.token_decimals,
        asset_kind: decode_wallet_asset_kind(transfer.asset_kind),
        tx_kind: decode_wallet_tx_kind(transfer.tx_kind),
        usd_value,
        timestamp_ms,
    })
}

pub fn decode_wallet_transfer(
    transfer: wire::WalletTransfer,
) -> Result<WalletTransfer, KytrixError> {
    decode_borrowed_wallet_transfer(BorrowedWalletTransfer {
        chain: transfer.chain,
        event_id: transfer.event_id.as_str(),
        tx_hash: transfer.tx_hash.as_str(),
        from_address: transfer.from_address.as_deref(),
        to_address: transfer.to_address.as_deref(),
        amount: transfer.amount.as_str(),
        token_symbol: transfer.token_symbol.as_str(),
        token_address: transfer.token_address.as_deref(),
        token_decimals: transfer.token_decimals,
        asset_kind: transfer.asset_kind,
        tx_kind: transfer.tx_kind,
        usd_value: transfer.usd_value,
        timestamp_ms: transfer.timestamp_ms,
    })
}

#[inline]
fn has_ws_or_control_char(value: &str) -> bool {
    if value.is_ascii() {
        value.bytes().any(|b| b <= 0x20 || b == 0x7f)
    } else {
        value.chars().any(|c| c.is_whitespace() || c.is_control())
    }
}

#[inline]
fn decode_borrowed_x_user_profile(
    profile: BorrowedXUserProfile<'_>,
) -> Result<XUserProfile, KytrixError> {
    if !(1..=i64::MAX as u64).contains(&profile.x_user_id) {
        return Err(protocol_err("invalid x user id"));
    }
    if profile.username.len() > MAX_X_USERNAME_LEN
        || profile.username.is_empty()
        || has_ws_or_control_char(profile.username)
    {
        return Err(protocol_err("invalid x username"));
    }
    if profile.display_name.len() > MAX_DISPLAY_NAME_LEN {
        return Err(protocol_err("invalid x display_name"));
    }
    if profile.avatar_url.len() > MAX_URL_LEN
        || (!profile.avatar_url.is_empty() && !validate_http_or_https_url(profile.avatar_url))
    {
        return Err(protocol_err("invalid x user avatar url"));
    }
    if profile.description.len() > MAX_X_DESCRIPTION_LEN {
        return Err(protocol_err("invalid x description"));
    }
    Ok(XUserProfile {
        x_user_id: profile.x_user_id,
        username: SmolStr::new(profile.username),
        display_name: SmolStr::new(profile.display_name),
        avatar_url: SmolStr::new(profile.avatar_url),
        verified: profile.verified,
        revision: profile.revision,
        description: SmolStr::new(profile.description),
        followers_count: profile.followers_count,
        following_count: profile.following_count,
        protected: profile.protected,
    })
}

fn borrow_x_profile(profile: &wire::XUserProfile) -> BorrowedXUserProfile<'_> {
    BorrowedXUserProfile {
        x_user_id: profile.x_user_id,
        username: profile.username.as_str(),
        display_name: profile.display_name.as_str(),
        avatar_url: profile.avatar_url.as_str(),
        verified: profile.verified,
        revision: profile.revision,
        description: profile.description.as_str(),
        followers_count: profile.followers_count,
        following_count: profile.following_count,
        protected: profile.protected,
    }
}

pub fn decode_x_user_profile(profile: wire::XUserProfile) -> Result<XUserProfile, KytrixError> {
    decode_borrowed_x_user_profile(borrow_x_profile(&profile))
}

pub fn decode_x_user_profiles(
    profiles: Vec<wire::XUserProfile>,
) -> Result<Vec<XUserProfile>, KytrixError> {
    if profiles.len() > MAX_X_PROFILES {
        return Err(protocol_err("x profiles exceed limit"));
    }
    let mut decoded = Vec::with_capacity(profiles.len());
    for profile in profiles {
        decoded.push(decode_x_user_profile(profile)?);
    }
    Ok(decoded)
}

fn decode_borrowed_x_selections(
    selections: Vec<BorrowedXSelection<'_>>,
) -> Result<Vec<XSelection>, KytrixError> {
    if selections.len() > MAX_X_SELECTIONS {
        return Err(protocol_err("x selections exceed limit"));
    }
    let mut decoded = Vec::with_capacity(selections.len());
    for sel in selections {
        if !(1..=i64::MAX as u64).contains(&sel.x_user_id) {
            return Err(protocol_err("invalid x selection user id"));
        }
        let profile = match sel.profile {
            Some(p) => Some(decode_borrowed_x_user_profile(p)?),
            None => None,
        };
        decoded.push(XSelection {
            x_user_id: sel.x_user_id,
            status: match sel.status {
                wire::XSelectionStatus::Active => XSelectionStatus::Active,
                wire::XSelectionStatus::PausedByQuota => XSelectionStatus::PausedByQuota,
            },
            swaps_used_30d: sel.swaps_used_30d,
            swaps_limit_30d: sel.swaps_limit_30d,
            created_at_ms: decode_timestamp(sel.created_at_ms)?,
            updated_at_ms: decode_timestamp(sel.updated_at_ms)?,
            profile,
        });
    }
    Ok(decoded)
}

pub fn decode_x_selections(
    selections: Vec<wire::XSelection>,
) -> Result<Vec<XSelection>, KytrixError> {
    let borrowed = selections
        .iter()
        .map(|sel| BorrowedXSelection {
            x_user_id: sel.x_user_id,
            status: sel.status,
            swaps_used_30d: sel.swaps_used_30d,
            swaps_limit_30d: sel.swaps_limit_30d,
            created_at_ms: sel.created_at_ms,
            updated_at_ms: sel.updated_at_ms,
            profile: sel.profile.as_ref().map(borrow_x_profile),
        })
        .collect();
    decode_borrowed_x_selections(borrowed)
}

fn decode_borrowed_x_media(media: BorrowedXMedia<'_>) -> Result<XMedia, KytrixError> {
    match media {
        BorrowedXMedia::Image {
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(image_url) || !validate_media_dims(width, height) {
                return Err(protocol_err("invalid x image media"));
            }
            Ok(XMedia::Image {
                image_url: SmolStr::new(image_url),
                width,
                height,
            })
        }
        BorrowedXMedia::Video {
            playback_url,
            thumbnail_url,
            width,
            height,
        } => {
            if !validate_https_url(playback_url)
                || !validate_https_url(thumbnail_url)
                || !validate_media_dims(width, height)
            {
                return Err(protocol_err("invalid x video media"));
            }
            Ok(XMedia::Video {
                playback_url: SmolStr::new(playback_url),
                thumbnail_url: SmolStr::new(thumbnail_url),
                width,
                height,
            })
        }
        BorrowedXMedia::Gif {
            animation_url,
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(animation_url)
                || !validate_https_url(image_url)
                || !validate_media_dims(width, height)
            {
                return Err(protocol_err("invalid x gif media"));
            }
            Ok(XMedia::Gif {
                animation_url: SmolStr::new(animation_url),
                image_url: SmolStr::new(image_url),
                width,
                height,
            })
        }
    }
}

#[inline]
fn decode_borrowed_x_post_content(
    content: BorrowedXPostContent<'_>,
) -> Result<XPostContent, KytrixError> {
    if !(1..=i64::MAX as u64).contains(&content.post_id)
        || !(1..=i64::MAX as u64).contains(&content.x_user_id)
    {
        return Err(protocol_err("invalid x post id"));
    }
    let timestamp_ms =
        decode_positive_timestamp(content.timestamp_ms, "invalid x post timestamp_ms")?;
    if content.text_segments.len() > MAX_X_TEXT_SEGMENTS {
        return Err(protocol_err("x text segments exceed limit"));
    }
    let mut text_segments = Vec::with_capacity(content.text_segments.len());
    for seg in content.text_segments {
        if seg.text.len() > MAX_X_TEXT_SEGMENT_LEN {
            return Err(protocol_err("x text segment exceeds limit"));
        }
        let (text, url) = match seg.url {
            Some(u) => {
                if !validate_http_or_https_url(u) {
                    return Err(protocol_err("invalid x text segment url"));
                }
                let text = SmolStr::new(seg.text);
                let url = if u == seg.text {
                    text.clone()
                } else {
                    SmolStr::new(u)
                };
                (text, Some(url))
            }
            None => (SmolStr::new(seg.text), None),
        };
        text_segments.push(XTextSegment { text, url });
    }
    if content.media.len() > MAX_X_MEDIA_ITEMS {
        return Err(protocol_err("x post media exceeds limit"));
    }
    let mut media = Vec::with_capacity(content.media.len());
    for item in content.media {
        media.push(decode_borrowed_x_media(item)?);
    }
    Ok(XPostContent {
        post_id: content.post_id,
        timestamp_ms,
        x_user_id: content.x_user_id,
        text_segments,
        media,
    })
}

#[inline]
fn decode_borrowed_x_post(post: BorrowedXPost<'_>) -> Result<XPost, KytrixError> {
    let content = decode_borrowed_x_post_content(post.content)?;
    if !(1..=i64::MAX as u64).contains(&post.edit_root_id) {
        return Err(protocol_err("invalid x edit_root_id"));
    }
    if post.stage == 0 {
        return Err(protocol_err("invalid x post stage"));
    }
    let reference = match post.reference {
        Some(BorrowedXPostReference::Repost(reposted)) => {
            let inner = decode_borrowed_x_post_content(reposted.content)?;
            let quote = match reposted.quote {
                Some(q) => Some(decode_borrowed_x_post_content(q)?),
                None => None,
            };
            Some(Box::new(XPostReference::Repost(XRepostedPost {
                content: inner,
                quote,
            })))
        }
        Some(BorrowedXPostReference::Quote(q)) => Some(Box::new(XPostReference::Quote(
            decode_borrowed_x_post_content(q)?,
        ))),
        None => None,
    };
    Ok(XPost {
        content,
        edit_root_id: post.edit_root_id,
        is_self_thread: post.is_self_thread,
        is_backfill: post.is_backfill,
        stage: post.stage,
        reference,
    })
}

fn borrow_x_content(content: &wire::XPostContent) -> BorrowedXPostContent<'_> {
    BorrowedXPostContent {
        post_id: content.post_id,
        timestamp_ms: content.timestamp_ms,
        x_user_id: content.x_user_id,
        text_segments: content
            .text_segments
            .iter()
            .map(|s| crate::wire::borrowed::BorrowedXTextSegment {
                text: s.text.as_str(),
                url: s.url.as_deref(),
            })
            .collect(),
        media: content
            .media
            .iter()
            .map(|m| match m {
                wire::XMedia::Image {
                    image_url,
                    width,
                    height,
                } => BorrowedXMedia::Image {
                    image_url: image_url.as_str(),
                    width: *width,
                    height: *height,
                },
                wire::XMedia::Video {
                    playback_url,
                    thumbnail_url,
                    width,
                    height,
                } => BorrowedXMedia::Video {
                    playback_url: playback_url.as_str(),
                    thumbnail_url: thumbnail_url.as_str(),
                    width: *width,
                    height: *height,
                },
                wire::XMedia::Gif {
                    animation_url,
                    image_url,
                    width,
                    height,
                } => BorrowedXMedia::Gif {
                    animation_url: animation_url.as_str(),
                    image_url: image_url.as_str(),
                    width: *width,
                    height: *height,
                },
            })
            .collect(),
    }
}

fn borrow_x_post(post: &wire::XPost) -> BorrowedXPost<'_> {
    BorrowedXPost {
        content: borrow_x_content(&post.content),
        edit_root_id: post.edit_root_id,
        is_self_thread: post.is_self_thread,
        is_backfill: post.is_backfill,
        stage: post.stage,
        reference: post.reference.as_ref().map(|r| match r {
            wire::XPostReference::Repost(rep) => {
                BorrowedXPostReference::Repost(crate::wire::borrowed::BorrowedXRepostedPost {
                    content: borrow_x_content(&rep.content),
                    quote: rep.quote.as_ref().map(borrow_x_content),
                })
            }
            wire::XPostReference::Quote(q) => BorrowedXPostReference::Quote(borrow_x_content(q)),
        }),
    }
}

pub fn decode_x_post(post: wire::XPost) -> Result<XPost, KytrixError> {
    decode_borrowed_x_post(borrow_x_post(&post))
}

fn decode_borrowed_x_posts_batch(
    batch: BorrowedXPostsBatch<'_>,
) -> Result<XPostsBatch, KytrixError> {
    if batch.posts.len() > MAX_X_POSTS || batch.profiles.len() > MAX_X_PROFILES {
        return Err(protocol_err("x posts batch exceeds limit"));
    }
    let mut posts = Vec::with_capacity(batch.posts.len());
    for post in batch.posts {
        posts.push(decode_borrowed_x_post(post)?);
    }
    let mut profiles = Vec::with_capacity(batch.profiles.len());
    for profile in batch.profiles {
        profiles.push(decode_borrowed_x_user_profile(profile)?);
    }
    Ok(XPostsBatch { posts, profiles })
}

pub fn decode_x_posts_batch(batch: wire::XPostsBatch) -> Result<XPostsBatch, KytrixError> {
    let borrowed = BorrowedXPostsBatch {
        posts: batch.posts.iter().map(borrow_x_post).collect(),
        profiles: batch.profiles.iter().map(borrow_x_profile).collect(),
    };
    decode_borrowed_x_posts_batch(borrowed)
}

fn decode_borrowed_x_feed_event(event: BorrowedXFeedEvent<'_>) -> Result<XFeedEvent, KytrixError> {
    match event {
        BorrowedXFeedEvent::Profile(p) => {
            decode_borrowed_x_user_profile(p).map(XFeedEvent::Profile)
        }
        BorrowedXFeedEvent::Post { post, profiles } => {
            if profiles.len() > MAX_X_PROFILES {
                return Err(protocol_err("x feed profiles exceed limit"));
            }
            let decoded_post = decode_borrowed_x_post(post)?;
            let mut decoded_profiles = Vec::with_capacity(profiles.len());
            for profile in profiles {
                decoded_profiles.push(decode_borrowed_x_user_profile(profile)?);
            }
            Ok(XFeedEvent::Post {
                post: decoded_post,
                profiles: decoded_profiles,
            })
        }
    }
}

pub fn decode_x_feed_event(event: wire::XFeedEvent) -> Result<XFeedEvent, KytrixError> {
    match event {
        wire::XFeedEvent::Profile(p) => decode_x_user_profile(p).map(XFeedEvent::Profile),
        wire::XFeedEvent::Post { post, profiles } => Ok(XFeedEvent::Post {
            post: decode_x_post(post)?,
            profiles: decode_x_user_profiles(profiles)?,
        }),
    }
}

pub fn validate_index_code(raw: &str) -> Result<SmolStr, KytrixError> {
    if raw.is_empty()
        || raw.len() > MAX_TOPIC_CODE_LEN
        || !raw.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid_arg("invalid market index code"));
    }
    Ok(SmolStr::new(raw))
}

pub fn validate_x_handle_or_url(raw: &str) -> Result<SmolStr, KytrixError> {
    parse_x_handle_or_url(raw)
}

pub fn validate_x_user_id_num(x_user_id: u64) -> Result<u64, KytrixError> {
    if (1..=i64::MAX as u64).contains(&x_user_id) {
        Ok(x_user_id)
    } else {
        Err(invalid_arg("invalid x user id"))
    }
}

pub fn validate_x_posts_limit(limit: Option<u16>) -> Result<Option<u16>, KytrixError> {
    if limit.is_none_or(|l| (1..=MAX_X_POSTS_LIMIT).contains(&l)) {
        Ok(limit)
    } else {
        Err(invalid_arg("invalid x posts limit"))
    }
}

pub fn validate_calendar_range(from: CalendarDate, to: CalendarDate) -> Result<(), KytrixError> {
    let w_from = encode_calendar_date(from);
    let w_to = encode_calendar_date(to);
    if !is_valid_calendar_date(w_from) || !is_valid_calendar_date(w_to) {
        return Err(invalid_arg("invalid calendar date"));
    }
    if from > to {
        return Err(invalid_arg("calendar range start must not exceed end"));
    }
    if calendar_days_between(w_from, w_to).is_none_or(|days| days > MAX_CALENDAR_RANGE_DAYS) {
        return Err(invalid_arg("calendar range exceeds maximum 93 days"));
    }
    Ok(())
}

pub fn validate_calendar_detail_args(
    event_id: &str,
    series_id: Option<&str>,
    history_limit: Option<u16>,
) -> Result<(SmolStr, Option<SmolStr>, Option<u16>), KytrixError> {
    let trimmed_event_id = event_id.trim();
    if trimmed_event_id.is_empty()
        || trimmed_event_id.len() > MAX_CALENDAR_ID_LEN
        || has_control_char(trimmed_event_id)
    {
        return Err(invalid_arg("invalid calendar event_id"));
    }
    let validated_series_id = match series_id {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_CALENDAR_ID_LEN
                || has_control_char(trimmed)
            {
                return Err(invalid_arg("invalid calendar series_id"));
            }
            Some(SmolStr::new(trimmed))
        }
        None => None,
    };
    if let Some(lim) = history_limit
        && (lim == 0 || lim > MAX_CALENDAR_HISTORY_LIMIT)
    {
        return Err(invalid_arg("invalid calendar history_limit"));
    }
    Ok((
        SmolStr::new(trimmed_event_id),
        validated_series_id,
        history_limit,
    ))
}

pub fn normalize_wallet_address(chain: WalletChain, raw: &str) -> Result<SmolStr, KytrixError> {
    match chain {
        WalletChain::Ethereum => EvmAddress::parse_case_insensitive(raw)
            .map(|addr| addr.to_hex())
            .map_err(|_| invalid_arg("invalid ethereum address")),
        WalletChain::Solana => {
            let trimmed = raw.trim();
            if !is_canonical_solana_address(trimmed) {
                return Err(invalid_arg("invalid solana address"));
            }
            Ok(SmolStr::new(trimmed))
        }
    }
}

pub fn is_canonical_solana_address(raw: &str) -> bool {
    SolanaAddress::parse(raw).is_ok()
}

pub fn validate_decimal_uint_bound(raw: &str, max_int: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_AMOUNT_STR_BYTES {
        return false;
    }
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((int_p, frac_p)) => (int_p, Some(frac_p)),
        None => (raw, None),
    };
    if int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || (int_part.len() > 1 && int_part.starts_with('0'))
    {
        return false;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    if int_part.len() > max_int.len() {
        return false;
    }
    if int_part.len() == max_int.len() {
        match int_part.cmp(max_int) {
            std::cmp::Ordering::Greater => return false,
            std::cmp::Ordering::Equal => {
                if let Some(frac) = frac_part
                    && frac.bytes().any(|b| b != b'0')
                {
                    return false;
                }
            }
            std::cmp::Ordering::Less => {}
        }
    }
    true
}

pub fn validate_media_dims(width: u32, height: u32) -> bool {
    if width == 0 && height == 0 {
        return true;
    }
    (1..=MAX_X_MEDIA_DIMENSION).contains(&width)
        && (1..=MAX_X_MEDIA_DIMENSION).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_X_MEDIA_PIXELS
}

const URL_TAIL_OK: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0usize;
    while b < 256 {
        let ch = b as u8;
        table[b] = ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                b'/' | b'?'
                    | b'#'
                    | b'-'
                    | b'.'
                    | b'_'
                    | b'~'
                    | b':'
                    | b'@'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
            );
        b += 1;
    }
    table
};

#[inline]
fn is_fast_valid_ascii_http_url(raw: &str, require_https: bool) -> bool {
    let rest = if let Some(r) = raw.strip_prefix("https://") {
        r
    } else if !require_https && let Some(r) = raw.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let bytes = rest.as_bytes();
    let auth_end = bytes
        .iter()
        .position(|&b| matches!(b, b'/' | b'?' | b'#'))
        .unwrap_or(bytes.len());
    let authority = &bytes[..auth_end];
    if authority.is_empty() || authority.len() > 253 {
        return false;
    }
    let (host, port) = match authority.iter().position(|&b| b == b':') {
        Some(colon) => (&authority[..colon], Some(&authority[colon + 1..])),
        None => (authority, None),
    };
    if let Some(p) = port {
        if p.is_empty() || p.len() > 5 {
            return false;
        }
        let mut val: u32 = 0;
        for &d in p {
            if !d.is_ascii_digit() {
                return false;
            }
            val = val * 10 + u32::from(d - b'0');
        }
        if val > u32::from(u16::MAX) {
            return false;
        }
    }
    if host.is_empty() || host[0] == b'.' || host[host.len() - 1] == b'.' {
        return false;
    }
    let mut has_dot = false;
    let mut label_start = 0usize;
    for (i, &b) in host.iter().enumerate() {
        if b == b'.' {
            let label = &host[label_start..i];
            if label.is_empty()
                || label.len() > 63
                || label[0] == b'-'
                || label[label.len() - 1] == b'-'
                || (label.len() >= 4
                    && label[0].eq_ignore_ascii_case(&b'x')
                    && label[1].eq_ignore_ascii_case(&b'n')
                    && label[2] == b'-'
                    && label[3] == b'-')
            {
                return false;
            }
            has_dot = true;
            label_start = i + 1;
        } else if !(b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
    }
    let last_label = &host[label_start..];
    if !has_dot
        || last_label.len() < 2
        || last_label.len() > 63
        || !last_label.iter().all(u8::is_ascii_alphabetic)
    {
        return false;
    }
    bytes[auth_end..].iter().all(|&b| URL_TAIL_OK[b as usize])
}

#[cold]
#[inline(never)]
fn validate_url_slow(raw: &str, require_https: bool) -> bool {
    if !has_clean_raw_url(raw) {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    let scheme_ok = if require_https {
        url.scheme() == "https"
    } else {
        matches!(url.scheme(), "http" | "https")
    };
    scheme_ok && url.host_str().is_some() && url.username().is_empty() && url.password().is_none()
}

pub fn validate_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES {
        return false;
    }
    if is_fast_valid_ascii_http_url(raw, true) {
        return true;
    }
    validate_url_slow(raw, true)
}

pub(crate) fn validate_http_or_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES {
        return false;
    }
    if is_fast_valid_ascii_http_url(raw, false) {
        return true;
    }
    validate_url_slow(raw, false)
}
