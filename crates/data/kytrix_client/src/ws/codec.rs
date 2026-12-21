use data_core::{
    address::{EvmAddress, SolanaAddress},
    time::UnixMillis,
};
use kytrix_model::{
    domains::{
        CalendarCategory, CalendarDate, CalendarEvent, CalendarHistoryPoint, CalendarImportance,
        CalendarMetricValue, CalendarPolarity, CnnIndicatorKind, CnnIndicatorPoint,
        CnnIndicatorSeries, CryptoEtfSnapshot, CryptoFearAndGreedSeries, EconomicCalendarDetail,
        EconomicCalendarRange, EconomicCalendarSnapshot, EtfAsset, EtfAssetTable, EtfFlowRow,
        FearAndGreedHistoryPoint, FearAndGreedSnapshot, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem,
        NewsKind, NewsSource, PentagonPizzaIndexSnapshot, ShippingArea, ShippingPosition,
        ShippingShip, ShippingUpdate, UsStocksFearAndGreedSeries, WalletAssetKind, WalletChain,
        WalletSelection, WalletTransfer, WalletTxKind, XFeedEvent, XMedia, XPost, XPostContent,
        XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus, XTextSegment,
        XUserProfile, compare_wallet_selections,
    },
    error::{KytrixError, MutationUnknown},
    session::{
        AccountIdentity, LinkedIdentity, OAuthProvider, PlanCode, PlanFeatures, SessionEntitlements,
    },
};
use smol_str::SmolStr;
use url::Url;

use crate::{
    auth::service::is_valid_lowercase_uuid,
    wire::{
        codec::decode_server_frame_with,
        schema::{
            self as wire, MAX_CALENDAR_COUNTRY_LEN, MAX_CALENDAR_CURRENCY_LEN,
            MAX_CALENDAR_DESC_LEN, MAX_CALENDAR_HISTORY_LIMIT, MAX_CALENDAR_ID_LEN,
            MAX_CALENDAR_METRIC_LEN, MAX_CALENDAR_NAME_LEN, MAX_CALENDAR_RANGE_DAYS,
            MAX_CALENDAR_REF_LEN, MAX_CALENDAR_SOURCE_LEN, MAX_CALENDAR_UNIT_LEN, MAX_EVENT_ID_LEN,
            MAX_INDEX_CURRENCY_LEN, MAX_INDEX_INTRADAY_POINTS, MAX_INDEX_MARKET_ID_LEN,
            MAX_INDEX_PRICE_DECIMALS, MAX_NONCE_LEN, MAX_TOKEN_SYMBOL_LEN, MAX_TOPIC_CODE_LEN,
            MAX_TX_HASH_LEN, MAX_WALLET_TOKEN_DECIMALS, MAX_X_POSTS_LIMIT, MAX_X_SEARCH_QUERY_LEN,
            WireError, calendar_days_between, is_valid_calendar_date,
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

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedPushEvent {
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

fn map_wire_error(err: WireError) -> KytrixError {
    match err {
        WireError::FrameTooLarge { .. } => protocol_err("server frame exceeds max size"),
        WireError::DecodeFailed => protocol_err("malformed server wire frame"),
        WireError::InvalidField(field) => {
            let reason = format!("invalid server wire field: {field}");
            KytrixError::Protocol {
                reason: SmolStr::new(reason),
            }
        }
        WireError::LimitExceeded(field) => {
            let reason = format!("server wire limit exceeded: {field}");
            KytrixError::Protocol {
                reason: SmolStr::new(reason),
            }
        }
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
    nonce: String,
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
    Ok(DecodedAuthChallenge {
        nonce: SmolStr::new(nonce),
        expires_at_ms,
    })
}

pub fn decode_session_state(
    state: wire::SessionState,
) -> Result<(AccountIdentity, SessionEntitlements), KytrixError> {
    if !is_valid_lowercase_uuid(&state.identity.user_id) {
        return Err(protocol_err("invalid session user_id"));
    }
    let display_name = state.identity.display_name.trim();
    if display_name.is_empty() || display_name.chars().any(char::is_control) {
        return Err(protocol_err("invalid session display_name"));
    }

    let plan = decode_plan_code(state.identity.plan);

    let mut identities = Vec::with_capacity(state.identity.identities.len());
    for linked in state.identity.identities {
        if let Some(handle) = &linked.display_handle
            && handle.chars().any(char::is_control)
        {
            return Err(protocol_err("invalid session linked handle"));
        }
        identities.push(LinkedIdentity {
            provider: decode_oauth_provider(linked.provider),
            display_handle: linked.display_handle.map(SmolStr::new),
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
            pentagon_pizza_index: state.features.pentagon_pizza_index,
            shipping_chokepoints: state.features.shipping_chokepoints,
            market_indices: state.features.market_indices,
            ethereum_wallet: state.features.ethereum_wallet,
            solana_wallet: state.features.solana_wallet,
            x_feed: state.features.x_feed,
        },
        next_change_at,
    };
    Ok((identity, entitlements))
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
        SubscriptionTopic::PentagonPizzaIndex => wire::Topic::PentagonPizzaIndex,
        SubscriptionTopic::ShippingChokepoints(area) => {
            wire::Topic::ShippingChokepoints(encode_shipping_area(*area))
        }
        SubscriptionTopic::EthereumWallet => wire::Topic::EthereumWallet,
        SubscriptionTopic::SolanaWallet => wire::Topic::SolanaWallet,
        SubscriptionTopic::XFeed => wire::Topic::XFeed,
    }
}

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
        wire::Topic::PentagonPizzaIndex => Ok(SubscriptionTopic::PentagonPizzaIndex),
        wire::Topic::ShippingChokepoints(area) => Ok(SubscriptionTopic::ShippingChokepoints(
            decode_shipping_area(area),
        )),
        wire::Topic::EthereumWallet => Ok(SubscriptionTopic::EthereumWallet),
        wire::Topic::SolanaWallet => Ok(SubscriptionTopic::SolanaWallet),
        wire::Topic::XFeed => Ok(SubscriptionTopic::XFeed),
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
        wire::PushEvent::PentagonPizzaIndex(pizza) => {
            decode_pentagon_pizza_index(pizza).map(DecodedPushEvent::PentagonPizzaIndex)
        }
        wire::PushEvent::ShippingChokepoints(ship) => {
            decode_shipping_update(ship).map(DecodedPushEvent::ShippingChokepoints)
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

fn decode_calendar_date(date: wire::CalendarDate) -> CalendarDate {
    CalendarDate {
        year: date.year,
        month: date.month,
        day: date.day,
    }
}

pub(crate) fn encode_calendar_date(date: CalendarDate) -> wire::CalendarDate {
    wire::CalendarDate {
        year: date.year,
        month: date.month,
        day: date.day,
    }
}

fn decode_localized_label(label: wire::LocalizedLabel) -> LocalizedLabel {
    LocalizedLabel {
        en: SmolStr::new(label.en),
        zh: SmolStr::new(label.zh),
    }
}

pub fn decode_news_event(event: wire::NewsEvent) -> Result<NewsEvent, KytrixError> {
    match event {
        wire::NewsEvent::Snapshot(items) => {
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
    if let Some(url) = &item.url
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
        source: match item.source {
            wire::NewsSource::Telegram => NewsSource::Telegram,
            wire::NewsSource::FinancialJuice => NewsSource::FinancialJuice,
        },
        channel: item.channel.map(SmolStr::new),
        title: item.title.map(SmolStr::new),
        content: SmolStr::new(item.content),
        url: item.url.map(SmolStr::new),
        published_at_ms: decode_timestamp(item.published_at_ms)?,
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

pub fn decode_market_indices_catalog(
    catalog: wire::MarketIndicesCatalog,
) -> Result<MarketIndicesCatalog, KytrixError> {
    let mut categories = Vec::with_capacity(catalog.categories.len());
    for cat in catalog.categories {
        if cat.code.len() > MAX_TOPIC_CODE_LEN
            || cat.code.trim().is_empty()
            || has_control_char(&cat.code)
        {
            return Err(protocol_err("invalid catalog category code"));
        }
        if cat.name.en.len() > MAX_CALENDAR_NAME_LEN
            || cat.name.en.trim().is_empty()
            || has_control_char(&cat.name.en)
            || cat.name.zh.len() > MAX_CALENDAR_NAME_LEN
            || cat.name.zh.trim().is_empty()
            || has_control_char(&cat.name.zh)
        {
            return Err(protocol_err("invalid catalog category name"));
        }
        categories.push(MarketIndexCategory {
            code: SmolStr::new(cat.code),
            name: decode_localized_label(cat.name),
        });
    }
    let mut indices = Vec::with_capacity(catalog.indices.len());
    for def in catalog.indices {
        let code =
            validate_index_code(&def.code).map_err(|_| protocol_err("invalid catalog code"))?;
        if def.category.len() > MAX_TOPIC_CODE_LEN
            || def.category.trim().is_empty()
            || has_control_char(&def.category)
        {
            return Err(protocol_err("invalid catalog index category"));
        }
        if def.name.en.len() > MAX_CALENDAR_NAME_LEN
            || def.name.en.trim().is_empty()
            || has_control_char(&def.name.en)
            || def.name.zh.len() > MAX_CALENDAR_NAME_LEN
            || def.name.zh.trim().is_empty()
            || has_control_char(&def.name.zh)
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
                Some(SmolStr::new(mic))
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
                Some(SmolStr::new(ccy))
            }
            None => None,
        };
        indices.push(MarketIndexDefinition {
            code,
            category: SmolStr::new(def.category),
            name: decode_localized_label(def.name),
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

pub fn decode_market_index_intraday(
    series: wire::MarketIndexIntradaySeries,
) -> Result<MarketIndexIntradaySeries, KytrixError> {
    let code =
        validate_index_code(&series.code).map_err(|_| protocol_err("invalid intraday code"))?;
    if !series.prev_close_price.is_finite() {
        return Err(protocol_err("non-finite intraday prev_close_price"));
    }
    if series.points.len() > MAX_INDEX_INTRADAY_POINTS {
        return Err(protocol_err("intraday points exceed limit"));
    }
    let mut points = Vec::with_capacity(series.points.len());
    let mut prev_ts = 0i64;
    for pt in series.points {
        if pt.timestamp_ms <= 0 || pt.timestamp_ms < prev_ts {
            return Err(protocol_err("invalid intraday point timestamp"));
        }
        if !pt.price.is_finite() {
            return Err(protocol_err("non-finite intraday point price"));
        }
        prev_ts = pt.timestamp_ms;
        points.push(MarketIndexIntradayPoint {
            timestamp_ms: decode_timestamp(pt.timestamp_ms)?,
            price: pt.price,
        });
    }
    Ok(MarketIndexIntradaySeries {
        code,
        prev_close_price: series.prev_close_price,
        is_previous_session: series.is_previous_session,
        points,
    })
}

pub fn decode_market_index_quote(
    quote: wire::MarketIndexQuote,
) -> Result<MarketIndexQuote, KytrixError> {
    let code = validate_index_code(&quote.code).map_err(|_| protocol_err("invalid quote code"))?;
    if !quote.last_price.is_finite()
        || !quote.open_price.is_finite()
        || !quote.high_price.is_finite()
        || !quote.low_price.is_finite()
        || !quote.prev_close_price.is_finite()
        || !quote.change_pct.is_finite()
    {
        return Err(protocol_err("non-finite market index quote"));
    }
    Ok(MarketIndexQuote {
        code,
        last_price: quote.last_price,
        open_price: quote.open_price,
        high_price: quote.high_price,
        low_price: quote.low_price,
        prev_close_price: quote.prev_close_price,
        change_pct: quote.change_pct,
        is_trading: quote.is_trading,
        timestamp_ms: decode_timestamp(quote.timestamp_ms)?,
    })
}

pub fn decode_crypto_etf(
    snapshot: wire::CryptoEtfSnapshot,
) -> Result<CryptoEtfSnapshot, KytrixError> {
    let mut assets = Vec::with_capacity(snapshot.assets.len());
    for table in snapshot.assets {
        let asset = match table.asset {
            wire::EtfAsset::Btc => EtfAsset::Btc,
            wire::EtfAsset::Eth => EtfAsset::Eth,
            wire::EtfAsset::Sol => EtfAsset::Sol,
            wire::EtfAsset::Hype => EtfAsset::Hype,
        };
        let tickers: Vec<SmolStr> = table.tickers.into_iter().map(SmolStr::new).collect();
        let mut rows = Vec::with_capacity(table.rows.len());
        for row in table.rows {
            if row.values.len() != tickers.len() {
                return Err(protocol_err("crypto etf row width mismatch"));
            }
            if row.values.iter().any(|v| v.is_some_and(|n| !n.is_finite()))
                || row.total.is_some_and(|n| !n.is_finite())
            {
                return Err(protocol_err("non-finite crypto etf flow"));
            }
            rows.push(EtfFlowRow {
                date: decode_calendar_date(row.date),
                values: row.values,
                total: row.total,
            });
        }
        assets.push(EtfAssetTable {
            asset,
            tickers,
            rows,
        });
    }
    Ok(CryptoEtfSnapshot {
        assets,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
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

fn has_control_char(value: &str) -> bool {
    if value.is_ascii() {
        value.bytes().any(|b| b < 0x20 || b == 0x7f)
    } else {
        value.chars().any(char::is_control)
    }
}

fn decode_calendar_metric_value(
    metric: wire::CalendarMetricValue,
) -> Result<CalendarMetricValue, KytrixError> {
    if metric.display.len() > MAX_CALENDAR_METRIC_LEN
        || metric.display.trim().is_empty()
        || has_control_char(&metric.display)
    {
        return Err(protocol_err("invalid calendar metric display"));
    }
    if metric.numeric.is_some_and(|n| !n.is_finite()) {
        return Err(protocol_err("non-finite calendar metric numeric"));
    }
    if let Some(unit) = &metric.unit
        && (unit.len() > MAX_CALENDAR_UNIT_LEN || unit.trim().is_empty() || has_control_char(unit))
    {
        return Err(protocol_err("invalid calendar metric unit"));
    }
    Ok(CalendarMetricValue {
        display: SmolStr::new(metric.display),
        numeric: metric.numeric,
        unit: metric.unit.map(SmolStr::new),
    })
}

pub fn decode_calendar_event(ev: wire::CalendarEvent) -> Result<CalendarEvent, KytrixError> {
    if ev.event_id.len() > MAX_CALENDAR_ID_LEN
        || ev.event_id.trim().is_empty()
        || has_control_char(&ev.event_id)
    {
        return Err(protocol_err("invalid calendar event_id"));
    }
    if let Some(sid) = &ev.series_id
        && (sid.len() > MAX_CALENDAR_ID_LEN || sid.trim().is_empty() || has_control_char(sid))
    {
        return Err(protocol_err("invalid calendar series_id"));
    }
    if !is_valid_calendar_date(ev.date) {
        return Err(protocol_err("invalid calendar event date"));
    }
    if ev.seconds_of_day.is_some_and(|s| s >= 86_400) {
        return Err(protocol_err("invalid calendar seconds_of_day"));
    }
    if ev.country_code.len() > MAX_CALENDAR_COUNTRY_LEN
        || ev.country_code.trim().is_empty()
        || has_control_char(&ev.country_code)
    {
        return Err(protocol_err("invalid calendar country_code"));
    }
    if let Some(cur) = &ev.currency
        && (!(2..=MAX_CALENDAR_CURRENCY_LEN).contains(&cur.len())
            || !cur.bytes().all(|b| b.is_ascii_uppercase()))
    {
        return Err(protocol_err("invalid calendar currency"));
    }
    if ev.name.len() > MAX_CALENDAR_NAME_LEN
        || ev.name.trim().is_empty()
        || has_control_char(&ev.name)
    {
        return Err(protocol_err("invalid calendar event name"));
    }
    if let Some(r) = &ev.reference
        && (r.is_empty() || r.len() > MAX_CALENDAR_REF_LEN || has_control_char(r))
    {
        return Err(protocol_err("invalid calendar reference"));
    }
    Ok(CalendarEvent {
        event_id: SmolStr::new(ev.event_id),
        series_id: ev.series_id.map(SmolStr::new),
        date: decode_calendar_date(ev.date),
        seconds_of_day: ev.seconds_of_day,
        country_code: SmolStr::new(ev.country_code),
        currency: ev.currency.map(SmolStr::new),
        category: decode_calendar_category(ev.category),
        name: SmolStr::new(ev.name),
        importance: decode_calendar_importance(ev.importance),
        reference: ev.reference.map(SmolStr::new),
        actual: ev.actual.map(decode_calendar_metric_value).transpose()?,
        forecast: ev.forecast.map(decode_calendar_metric_value).transpose()?,
        previous: ev.previous.map(decode_calendar_metric_value).transpose()?,
        revised_previous: ev
            .revised_previous
            .map(decode_calendar_metric_value)
            .transpose()?,
        polarity: decode_calendar_polarity(ev.polarity),
    })
}

pub fn decode_economic_calendar(
    snapshot: wire::EconomicCalendarSnapshot,
) -> Result<EconomicCalendarSnapshot, KytrixError> {
    if !is_valid_calendar_date(snapshot.window_start)
        || !is_valid_calendar_date(snapshot.window_end)
        || snapshot.window_start > snapshot.window_end
    {
        return Err(protocol_err("invalid economic calendar window"));
    }
    let mut events = Vec::with_capacity(snapshot.events.len());
    for ev in snapshot.events {
        events.push(decode_calendar_event(ev)?);
    }
    Ok(EconomicCalendarSnapshot {
        window_start: decode_calendar_date(snapshot.window_start),
        window_end: decode_calendar_date(snapshot.window_end),
        events,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub fn decode_economic_calendar_range(
    range: wire::EconomicCalendarRange,
) -> Result<EconomicCalendarRange, KytrixError> {
    if !is_valid_calendar_date(range.from)
        || !is_valid_calendar_date(range.to)
        || range.from > range.to
        || calendar_days_between(range.from, range.to)
            .is_none_or(|days| days > MAX_CALENDAR_RANGE_DAYS)
    {
        return Err(protocol_err("invalid economic calendar range"));
    }
    let mut events = Vec::with_capacity(range.events.len());
    for ev in range.events {
        events.push(decode_calendar_event(ev)?);
    }
    Ok(EconomicCalendarRange {
        from: decode_calendar_date(range.from),
        to: decode_calendar_date(range.to),
        events,
        fetched_at_ms: decode_timestamp(range.fetched_at_ms)?,
    })
}

pub fn decode_economic_calendar_detail(
    detail: wire::EconomicCalendarDetail,
) -> Result<EconomicCalendarDetail, KytrixError> {
    if detail.event_id.len() > MAX_CALENDAR_ID_LEN
        || detail.event_id.trim().is_empty()
        || detail.event_id.chars().any(char::is_control)
    {
        return Err(protocol_err("invalid calendar detail event_id"));
    }
    if let Some(sid) = &detail.series_id
        && (sid.len() > MAX_CALENDAR_ID_LEN
            || sid.trim().is_empty()
            || sid.chars().any(char::is_control))
    {
        return Err(protocol_err("invalid calendar detail series_id"));
    }
    if let Some(desc) = &detail.description
        && (desc.is_empty()
            || desc.len() > MAX_CALENDAR_DESC_LEN
            || desc.chars().any(char::is_control))
    {
        return Err(protocol_err("invalid calendar detail description"));
    }
    if let Some(src) = &detail.source
        && (src.len() > MAX_CALENDAR_SOURCE_LEN
            || src.trim().is_empty()
            || src.chars().any(char::is_control))
    {
        return Err(protocol_err("invalid calendar detail source"));
    }
    if let Some(url) = &detail.source_url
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
        if let Some(r) = &pt.reference
            && (r.is_empty() || r.len() > MAX_CALENDAR_REF_LEN || r.chars().any(char::is_control))
        {
            return Err(protocol_err("invalid calendar history reference"));
        }
        history.push(CalendarHistoryPoint {
            date: decode_calendar_date(pt.date),
            reference: pt.reference.map(SmolStr::new),
            actual: pt.actual.map(decode_calendar_metric_value).transpose()?,
            forecast: pt.forecast.map(decode_calendar_metric_value).transpose()?,
            previous: pt.previous.map(decode_calendar_metric_value).transpose()?,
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
) -> Vec<FearAndGreedHistoryPoint> {
    points
        .into_iter()
        .map(|pt| FearAndGreedHistoryPoint {
            date: decode_calendar_date(pt.date),
            score_bps: pt.score_bps,
        })
        .collect()
}

pub fn decode_fear_and_greed(
    snapshot: wire::FearAndGreedSnapshot,
) -> Result<FearAndGreedSnapshot, KytrixError> {
    let crypto = match snapshot.crypto {
        Some(c) => Some(CryptoFearAndGreedSeries {
            current_score_bps: c.current_score_bps,
            history: decode_fear_and_greed_history(c.history),
            updated_at_ms: decode_timestamp(c.updated_at_ms)?,
        }),
        None => None,
    };
    let us_stocks = match snapshot.us_stocks {
        Some(us) => {
            let mut indicators = Vec::with_capacity(us.indicators.len());
            for ind in us.indicators {
                let history = ind
                    .history
                    .into_iter()
                    .map(|pt| CnnIndicatorPoint {
                        date: decode_calendar_date(pt.date),
                        value: pt.value,
                        reference: pt.reference,
                    })
                    .collect();
                indicators.push(CnnIndicatorSeries {
                    kind: decode_cnn_indicator_kind(ind.kind),
                    current_score_bps: ind.current_score_bps,
                    latest_value: ind.latest_value,
                    history,
                    updated_at_ms: decode_timestamp(ind.updated_at_ms)?,
                });
            }
            Some(UsStocksFearAndGreedSeries {
                current_score_bps: us.current_score_bps,
                history: decode_fear_and_greed_history(us.history),
                indicators,
                updated_at_ms: decode_timestamp(us.updated_at_ms)?,
            })
        }
        None => None,
    };
    Ok(FearAndGreedSnapshot {
        crypto,
        us_stocks,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub fn decode_pentagon_pizza_index(
    snapshot: wire::PentagonPizzaIndexSnapshot,
) -> Result<PentagonPizzaIndexSnapshot, KytrixError> {
    Ok(PentagonPizzaIndexSnapshot {
        defcon_level: snapshot.defcon_level,
        observed_at_ms: decode_timestamp(snapshot.observed_at_ms)?,
        updated_at_ms: decode_timestamp(snapshot.updated_at_ms)?,
    })
}

pub(crate) fn encode_shipping_area(area: ShippingArea) -> wire::ShippingArea {
    match area {
        ShippingArea::Hormuz => wire::ShippingArea::Hormuz,
    }
}

pub(crate) fn decode_shipping_area(area: wire::ShippingArea) -> ShippingArea {
    match area {
        wire::ShippingArea::Hormuz => ShippingArea::Hormuz,
    }
}

pub fn decode_shipping_update(update: wire::ShippingUpdate) -> Result<ShippingUpdate, KytrixError> {
    let mut ships = Vec::with_capacity(update.ships.len());
    for s in update.ships {
        ships.push(ShippingShip {
            mmsi: s.mmsi,
            name: SmolStr::new(s.name),
            ship_type: s.ship_type,
            flag: s.flag.map(SmolStr::new),
            destination: s.destination.map(SmolStr::new),
            imo: s.imo,
            callsign: s.callsign.map(SmolStr::new),
            length_m: s.length_m,
            width_m: s.width_m,
            static_updated_at_ms: decode_timestamp(s.static_updated_at_ms)?,
        });
    }
    let mut positions = Vec::with_capacity(update.positions.len());
    for p in update.positions {
        positions.push(ShippingPosition {
            mmsi: p.mmsi,
            lat_microdeg: p.lat_microdeg,
            lon_microdeg: p.lon_microdeg,
            heading: p.heading,
            updated_at_ms: decode_timestamp(p.updated_at_ms)?,
        });
    }
    Ok(ShippingUpdate {
        area: decode_shipping_area(update.area),
        epoch: update.epoch,
        seq: update.seq,
        base_seq: update.base_seq,
        keyframe: update.keyframe,
        ships,
        positions,
        removed: update.removed,
        timestamp_ms: decode_timestamp(update.timestamp_ms)?,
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

fn normalize_server_wallet_address(chain: WalletChain, raw: &str) -> Result<SmolStr, KytrixError> {
    match chain {
        WalletChain::Ethereum => {
            if raw.trim() != raw {
                return Err(protocol_err("invalid ethereum address in server payload"));
            }
            EvmAddress::parse_case_insensitive(raw)
                .map(|addr| addr.to_hex())
                .map_err(|_| protocol_err("invalid ethereum address in server payload"))
        }
        WalletChain::Solana => {
            if !is_canonical_solana_address(raw) {
                return Err(protocol_err("invalid solana address in server payload"));
            }
            Ok(SmolStr::new(raw))
        }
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

pub fn decode_wallet_transfer(
    transfer: wire::WalletTransfer,
) -> Result<WalletTransfer, KytrixError> {
    validate_wallet_text_field(
        &transfer.event_id,
        MAX_EVENT_ID_LEN,
        "invalid wallet event_id",
    )?;
    validate_wallet_text_field(&transfer.tx_hash, MAX_TX_HASH_LEN, "invalid wallet tx_hash")?;
    validate_wallet_text_field(
        &transfer.token_symbol,
        MAX_TOKEN_SYMBOL_LEN,
        "invalid wallet token_symbol",
    )?;
    if transfer.timestamp_ms <= 0 {
        return Err(protocol_err("invalid wallet timestamp_ms"));
    }
    let chain = decode_wallet_chain(transfer.chain);
    let from_address = match transfer.from_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, &addr)?),
        None => None,
    };
    let to_address = match transfer.to_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, &addr)?),
        None => None,
    };
    let max_int = match chain {
        WalletChain::Ethereum => ETH_MAX_UINT256_DECIMAL,
        WalletChain::Solana => SOL_MAX_U64_DECIMAL,
    };
    if !validate_decimal_uint_bound(&transfer.amount, max_int) {
        return Err(protocol_err("invalid wallet transfer amount"));
    }
    let token_address = match transfer.token_address {
        Some(addr) => Some(normalize_server_wallet_address(chain, &addr)?),
        None => None,
    };
    if transfer
        .token_decimals
        .is_some_and(|d| d > MAX_WALLET_TOKEN_DECIMALS)
    {
        return Err(protocol_err("invalid wallet token_decimals"));
    }
    if transfer
        .usd_value
        .is_some_and(|v| !(v.is_finite() && v >= 0.0))
    {
        return Err(protocol_err("invalid wallet usd_value"));
    }
    Ok(WalletTransfer {
        chain,
        event_id: SmolStr::new(transfer.event_id),
        tx_hash: SmolStr::new(transfer.tx_hash),
        from_address,
        to_address,
        amount: SmolStr::new(transfer.amount),
        token_symbol: SmolStr::new(transfer.token_symbol),
        token_address,
        token_decimals: transfer.token_decimals,
        asset_kind: decode_wallet_asset_kind(transfer.asset_kind),
        tx_kind: decode_wallet_tx_kind(transfer.tx_kind),
        usd_value: transfer.usd_value,
        timestamp_ms: decode_timestamp(transfer.timestamp_ms)?,
    })
}

pub fn decode_x_user_profile(profile: wire::XUserProfile) -> Result<XUserProfile, KytrixError> {
    if !profile.avatar_url.is_empty() && !validate_http_or_https_url(&profile.avatar_url) {
        return Err(protocol_err("invalid x user avatar url"));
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

pub fn decode_x_user_profiles(
    profiles: Vec<wire::XUserProfile>,
) -> Result<Vec<XUserProfile>, KytrixError> {
    let mut decoded = Vec::with_capacity(profiles.len());
    for profile in profiles {
        decoded.push(decode_x_user_profile(profile)?);
    }
    Ok(decoded)
}

pub fn decode_x_selections(
    selections: Vec<wire::XSelection>,
) -> Result<Vec<XSelection>, KytrixError> {
    let mut decoded = Vec::with_capacity(selections.len());
    for sel in selections {
        let profile = match sel.profile {
            Some(p) => Some(decode_x_user_profile(p)?),
            None => None,
        };
        decoded.push(XSelection {
            x_user_id: sel.x_user_id,
            status: match sel.status {
                wire::XSelectionStatus::Pending => XSelectionStatus::Pending,
                wire::XSelectionStatus::Active => XSelectionStatus::Active,
                wire::XSelectionStatus::Paused => XSelectionStatus::Paused,
            },
            created_at_ms: decode_timestamp(sel.created_at_ms)?,
            updated_at_ms: decode_timestamp(sel.updated_at_ms)?,
            profile,
        });
    }
    Ok(decoded)
}

fn decode_x_media(media: wire::XMedia) -> Result<XMedia, KytrixError> {
    match media {
        wire::XMedia::Image {
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(&image_url) || !validate_media_dims(width, height) {
                return Err(protocol_err("invalid x image media"));
            }
            Ok(XMedia::Image {
                image_url: SmolStr::new(image_url),
                width,
                height,
            })
        }
        wire::XMedia::Video {
            playback_url,
            thumbnail_url,
            width,
            height,
        } => {
            if !validate_https_url(&playback_url)
                || !validate_https_url(&thumbnail_url)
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
        wire::XMedia::Gif {
            animation_url,
            image_url,
            width,
            height,
        } => {
            if !validate_https_url(&animation_url)
                || !validate_https_url(&image_url)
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

fn decode_x_post_content(content: wire::XPostContent) -> Result<XPostContent, KytrixError> {
    let mut text_segments = Vec::with_capacity(content.text_segments.len());
    for seg in content.text_segments {
        if let Some(url) = &seg.url
            && !validate_http_or_https_url(url)
        {
            return Err(protocol_err("invalid x text segment url"));
        }
        text_segments.push(XTextSegment {
            text: SmolStr::new(seg.text),
            url: seg.url.map(SmolStr::new),
        });
    }
    let mut media = Vec::with_capacity(content.media.len());
    for item in content.media {
        media.push(decode_x_media(item)?);
    }
    Ok(XPostContent {
        post_id: content.post_id,
        timestamp_ms: decode_timestamp(content.timestamp_ms)?,
        x_user_id: content.x_user_id,
        text_segments,
        media,
    })
}

pub fn decode_x_post(post: wire::XPost) -> Result<XPost, KytrixError> {
    let content = decode_x_post_content(post.content)?;
    let reference = match post.reference {
        Some(wire::XPostReference::Repost(reposted)) => {
            let inner = decode_x_post_content(reposted.content)?;
            let quote = match reposted.quote {
                Some(q) => Some(decode_x_post_content(q)?),
                None => None,
            };
            Some(XPostReference::Repost(XRepostedPost {
                content: inner,
                quote,
            }))
        }
        Some(wire::XPostReference::Quote(q)) => {
            Some(XPostReference::Quote(decode_x_post_content(q)?))
        }
        None => None,
    };
    Ok(XPost { content, reference })
}

pub fn decode_x_posts_batch(batch: wire::XPostsBatch) -> Result<XPostsBatch, KytrixError> {
    let mut posts = Vec::with_capacity(batch.posts.len());
    for post in batch.posts {
        posts.push(decode_x_post(post)?);
    }
    let profiles = decode_x_user_profiles(batch.profiles)?;
    Ok(XPostsBatch { posts, profiles })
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

pub fn validate_x_search_query(raw: &str) -> Result<SmolStr, KytrixError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_X_SEARCH_QUERY_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err(invalid_arg("invalid x search query"));
    }
    Ok(SmolStr::new(trimmed))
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
        || trimmed_event_id.chars().any(char::is_control)
    {
        return Err(invalid_arg("invalid calendar event_id"));
    }
    let validated_series_id = match series_id {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_CALENDAR_ID_LEN
                || trimmed.chars().any(char::is_control)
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

pub fn validate_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn validate_http_or_https_url(raw: &str) -> bool {
    if raw.len() > MAX_X_MEDIA_URL_BYTES || raw.chars().any(char::is_control) || raw != raw.trim() {
        return false;
    }
    let after_scheme = raw
        .split_once(':')
        .map_or("", |(_, rest)| rest)
        .trim_start_matches('/');
    let raw_authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if raw_authority.contains('@') {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}
