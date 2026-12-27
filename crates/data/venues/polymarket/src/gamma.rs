use std::fmt;

use ahash::AHashSet;
use data_core::decimal::Decimal;
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventCard, PredictionEventDetail, PredictionEventRef, PredictionEventsPage,
        PredictionEventsQuery, PredictionEventsSort, PredictionLeg, PredictionLegRef,
        PredictionMarket, PredictionMarketRef, PredictionMarketStatus, PredictionOptionSummary,
        PredictionOracleStatus, aggregate_oracle_status,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use market_runtime::adapter::VenueContext;
use serde::{
    Deserialize, Deserializer,
    de::{self, SeqAccess, Visitor},
};
use smol_str::{SmolStr, format_smolstr};
use url::Url;

use crate::{
    adapter::validate_predict_route,
    categories::{all_categories, classify_tags, resolve_category_filter},
    http_client::{
        ConditionIdCache, WireId, WireNumber, decode_json_error, extend_url, get_json,
        parse_iso_timestamp,
    },
};

const DEFAULT_PAGE_SIZE: usize = 20;
const MAX_PAGE_SIZE: usize = 100;
const MAX_CARD_TAGS: usize = 6;
pub const MAX_CHILD_EVENT_PAGES: usize = 32;
pub const MAX_EVENT_MARKETS: usize = 2_048;

#[derive(Deserialize)]
pub struct GammaTagDto {
    #[serde(default, rename = "id")]
    pub id: Option<WireId>,
    #[serde(default, rename = "slug")]
    pub slug: Option<SmolStr>,
    #[serde(default, rename = "label")]
    pub label: Option<SmolStr>,
}

enum StringListField {
    Parsed(Vec<SmolStr>),
    JsonStr(SmolStr),
}

impl StringListField {
    fn into_vec(self) -> Result<Vec<SmolStr>, MarketError> {
        match self {
            Self::Parsed(items) => Ok(items),
            Self::JsonStr(raw) => {
                if raw.trim().is_empty() {
                    return Ok(Vec::new());
                }
                serde_json::from_str::<Vec<SmolStr>>(raw.as_str()).map_err(|_| {
                    MarketError::Protocol {
                        reason: SmolStr::new_static(
                            "malformed polymarket stringified string array",
                        ),
                    }
                })
            }
        }
    }

    fn primary_yes_index(self) -> Result<usize, MarketError> {
        if let Self::JsonStr(ref raw) = self
            && raw.as_str() == r#"["Yes","No"]"#
        {
            return Ok(0);
        }
        let outcomes = self.into_vec()?;
        Ok(outcomes
            .iter()
            .position(|o| o.trim().eq_ignore_ascii_case("yes"))
            .unwrap_or(0))
    }
}

struct StringListFieldVisitor;

impl<'de> Visitor<'de> for StringListFieldVisitor {
    type Value = StringListField;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of strings or a JSON-encoded string array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<SmolStr>()? {
            out.push(item);
        }
        Ok(StringListField::Parsed(out))
    }

    fn visit_str<E: de::Error>(self, raw: &str) -> Result<Self::Value, E> {
        Ok(StringListField::JsonStr(SmolStr::new(raw)))
    }
}

impl<'de> Deserialize<'de> for StringListField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StringListFieldVisitor)
    }
}

enum DecimalListField {
    Parsed(Vec<Option<Decimal>>),
    Malformed,
}

impl DecimalListField {
    fn into_vec(self) -> Result<Vec<Option<Decimal>>, MarketError> {
        match self {
            Self::Parsed(items) => Ok(items),
            Self::Malformed => Err(MarketError::Protocol {
                reason: SmolStr::new_static("malformed polymarket stringified decimal array"),
            }),
        }
    }
}

fn valid_unit_probability(value: Decimal) -> Option<Decimal> {
    (value >= Decimal::ZERO && value <= Decimal::ONE).then_some(value)
}

fn valid_delta(value: Decimal) -> Option<Decimal> {
    (value >= -Decimal::ONE && value <= Decimal::ONE).then_some(value)
}

fn valid_tick_size(value: Decimal) -> Option<Decimal> {
    (value > Decimal::ZERO && value <= Decimal::ONE).then_some(value)
}

fn valid_non_negative(value: Decimal) -> Option<Decimal> {
    (!value.is_sign_negative()).then_some(value)
}

struct DecimalSeqVisitor;

impl<'de> Visitor<'de> for DecimalSeqVisitor {
    type Value = Vec<Option<Decimal>>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of numbers")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<WireNumber>()? {
            out.push(item.to_decimal().and_then(valid_unit_probability));
        }
        Ok(out)
    }
}

struct DecimalListFieldVisitor;

impl<'de> Visitor<'de> for DecimalListFieldVisitor {
    type Value = DecimalListField;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of numbers or a JSON-encoded number array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
        DecimalSeqVisitor
            .visit_seq(seq)
            .map(DecimalListField::Parsed)
    }

    fn visit_str<E: de::Error>(self, raw: &str) -> Result<Self::Value, E> {
        if raw.trim().is_empty() {
            return Ok(DecimalListField::Parsed(Vec::new()));
        }
        let mut de = serde_json::Deserializer::from_str(raw);
        match de.deserialize_seq(DecimalSeqVisitor) {
            Ok(items) if de.end().is_ok() => Ok(DecimalListField::Parsed(items)),
            _ => Ok(DecimalListField::Malformed),
        }
    }
}

impl<'de> Deserialize<'de> for DecimalListField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(DecimalListFieldVisitor)
    }
}

#[derive(Deserialize)]
struct GammaMarketDto {
    #[serde(rename = "id")]
    id: WireId,
    #[serde(default, rename = "conditionId")]
    condition_id: Option<SmolStr>,
    #[serde(default, rename = "question")]
    question: Option<SmolStr>,
    #[serde(default, rename = "groupItemTitle")]
    group_item_title: Option<SmolStr>,
    #[serde(default, rename = "description")]
    description: Option<SmolStr>,
    #[serde(default, rename = "version")]
    version: Option<SmolStr>,
    #[serde(default, rename = "clobTokenIds")]
    clob_token_ids: Option<StringListField>,
    #[serde(default, rename = "positionIds")]
    position_ids: Option<StringListField>,
    #[serde(default, rename = "outcomes")]
    outcomes: Option<StringListField>,
    #[serde(default, rename = "outcomePrices")]
    outcome_prices: Option<DecimalListField>,
    #[serde(default, rename = "volume")]
    volume: WireNumber,
    #[serde(default, rename = "volume24hr")]
    volume24hr: WireNumber,
    #[serde(default, rename = "liquidity")]
    liquidity: WireNumber,
    #[serde(default, rename = "openInterest")]
    open_interest: WireNumber,
    #[serde(default, rename = "oneDayPriceChange")]
    one_day_price_change: WireNumber,
    #[serde(default, rename = "bestBid")]
    best_bid: WireNumber,
    #[serde(default, rename = "bestAsk")]
    best_ask: WireNumber,
    #[serde(default, rename = "spread")]
    spread: WireNumber,
    #[serde(default, rename = "orderPriceMinTickSize")]
    order_price_min_tick_size: WireNumber,
    #[serde(default, rename = "closedTime")]
    closed_time: Option<SmolStr>,
    #[serde(default, rename = "endDate")]
    end_date: Option<SmolStr>,
    #[serde(default, rename = "umaResolutionStatus")]
    uma_resolution_status: Option<SmolStr>,
    #[serde(default, rename = "resolutionStatus")]
    resolution_status: Option<SmolStr>,
    #[serde(default, rename = "umaResolutionStatuses")]
    uma_resolution_statuses: Option<StringListField>,
    #[serde(default, rename = "active")]
    active: Option<bool>,
    #[serde(default, rename = "closed")]
    closed: Option<bool>,
}

#[derive(Deserialize)]
struct GammaEventDto {
    #[serde(rename = "id")]
    id: WireId,
    #[serde(default, rename = "title")]
    title: Option<SmolStr>,
    #[serde(default, rename = "slug")]
    slug: Option<SmolStr>,
    #[serde(default, rename = "description")]
    description: Option<SmolStr>,
    #[serde(default, rename = "resolutionSource")]
    resolution_source: Option<SmolStr>,
    #[serde(default, rename = "negRisk")]
    neg_risk: Option<bool>,
    #[serde(default, rename = "volume")]
    volume: WireNumber,
    #[serde(default, rename = "volume24hr")]
    volume24hr: WireNumber,
    #[serde(default, rename = "liquidity")]
    liquidity: WireNumber,
    #[serde(default, rename = "openInterest")]
    open_interest: WireNumber,
    #[serde(default, rename = "endDate")]
    end_date: Option<SmolStr>,
    #[serde(default, rename = "tags")]
    tags: Vec<GammaTagDto>,
    #[serde(default, rename = "markets")]
    markets: Vec<GammaMarketDto>,
}

#[derive(Deserialize)]
struct GammaEventsKeysetResponse {
    #[serde(default, rename = "events")]
    events: Vec<GammaEventDto>,
    #[serde(default, rename = "next_cursor")]
    next_cursor: Option<SmolStr>,
}

#[derive(Deserialize)]
struct GammaSearchPaginationDto {
    #[serde(default, rename = "hasMore")]
    has_more: bool,
}

#[derive(Deserialize)]
struct GammaPublicSearchResponse {
    #[serde(default, rename = "events")]
    events: Vec<GammaEventDto>,
    #[serde(default, rename = "pagination")]
    pagination: Option<GammaSearchPaginationDto>,
}

pub fn decode_events_page_json(bytes: &[u8]) -> Result<Vec<PredictionEventCard>, MarketError> {
    let resp: GammaEventsKeysetResponse =
        serde_json::from_slice(bytes).map_err(|err| decode_json_error("gamma events page", err))?;
    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let mut events = Vec::with_capacity(resp.events.len());
    for raw in resp.events {
        if let Some(card) = map_event_card(&route, raw)? {
            events.push(card);
        }
    }
    Ok(events)
}

fn keyset_order_params(sort: PredictionEventsSort) -> (&'static str, &'static str, bool) {
    match sort {
        PredictionEventsSort::Liquidity => ("liquidity", "false", false),
        PredictionEventsSort::OpenInterest => ("openInterest", "false", false),
        PredictionEventsSort::EndTime => ("endDate", "true", true),
        PredictionEventsSort::Volume24h
        | PredictionEventsSort::Change24h
        | PredictionEventsSort::ImpliedApy
        | PredictionEventsSort::Spread => ("volume24hr", "false", false),
    }
}

fn now_utc_iso_seconds() -> SmolStr {
    let secs = jiff::Timestamp::now().as_second();
    let ts = jiff::Timestamp::from_second(secs).unwrap_or_else(|_| jiff::Timestamp::now());
    format_smolstr!("{ts}")
}

pub(crate) async fn fetch_events_page(
    ctx: &VenueContext,
    base_url: &Url,
    query: PredictionEventsQuery,
) -> Result<PredictionEventsPage, MarketError> {
    if query.venue != VenueId::Polymarket {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported venue for polymarket adapter"),
        });
    }
    let category_filter = resolve_category_filter(query.category.as_deref())?;
    let limit = if query.page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        query.page_size.min(MAX_PAGE_SIZE)
    };
    let limit_str = format_smolstr!("{limit}");
    let search = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (raw_events, next_cursor) = if let Some(search_query) = search {
        let page = parse_search_page(query.cursor.as_deref())?;
        let page_str = format_smolstr!("{page}");
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(5);
        params.push(("q", search_query));
        params.push(("events_status", "active"));
        params.push(("limit_per_type", limit_str.as_str()));
        params.push(("page", page_str.as_str()));
        if let Some(cat) = category_filter {
            params.push(("events_tag", cat.key));
        }
        let url = extend_url(base_url, &["public-search"], &params);
        let resp: GammaPublicSearchResponse = get_json(ctx, url, false).await?;
        let has_more = resp.pagination.is_some_and(|p| p.has_more) && !resp.events.is_empty();
        let next = if has_more {
            page.checked_add(1).map(|n| format_smolstr!("{n}"))
        } else {
            None
        };
        (resp.events, next)
    } else {
        let input_cursor = query
            .cursor
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let (order_field, ascending, need_end_date_min) = keyset_order_params(query.sort);
        let end_date_min = need_end_date_min.then(now_utc_iso_seconds);
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(7);
        params.push(("closed", "false"));
        params.push(("order", order_field));
        params.push(("ascending", ascending));
        params.push(("limit", limit_str.as_str()));
        if let Some(min_iso) = end_date_min.as_deref() {
            params.push(("end_date_min", min_iso));
        }
        if let Some(cat) = category_filter {
            params.push(("tag_id", cat.tag_id));
        }
        if let Some(cursor) = input_cursor {
            params.push(("after_cursor", cursor));
        }
        let url = extend_url(base_url, &["events", "keyset"], &params);
        let resp: GammaEventsKeysetResponse = get_json(ctx, url, false).await?;
        let next = if resp.events.is_empty() {
            None
        } else {
            resp.next_cursor.filter(|c| {
                let trimmed = c.trim();
                !trimmed.is_empty() && Some(trimmed) != input_cursor
            })
        };
        (resp.events, next)
    };

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let mut events = Vec::with_capacity(raw_events.len());
    for raw in raw_events {
        if let Some(card) = map_event_card(&route, raw)? {
            events.push(card);
        }
    }

    Ok(PredictionEventsPage {
        events,
        categories: all_categories(),
        next_cursor,
    })
}

pub(crate) async fn fetch_event_detail(
    ctx: &VenueContext,
    base_url: &Url,
    condition_cache: &ConditionIdCache,
    event: PredictionEventRef,
) -> Result<PredictionEventDetail, MarketError> {
    validate_predict_route(&event.route)?;
    let event_id = event.event_id.trim();
    if event_id.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("prediction event id must not be empty"),
        });
    }

    let detail_url = extend_url(base_url, &["events", event_id], &[]);
    let first_child_url = extend_url(
        base_url,
        &["events", "keyset"],
        &[
            ("parent_event_id", event_id),
            ("include_children", "true"),
            ("limit", "100"),
        ],
    );

    let (parent_res, first_child_res) = tokio::join!(
        get_json::<GammaEventDto>(ctx, detail_url, false),
        get_json::<GammaEventsKeysetResponse>(ctx, first_child_url, false),
    );
    let parent = parent_res?;
    let parent_id = parent.id.to_smol_str();
    let parent_title = event_display_title(&parent, &parent_id);
    let external_url = build_external_url(parent.slug.as_deref());
    let tags = extract_tags(&parent.tags);

    let mut seen_markets = AHashSet::with_capacity(parent.markets.len());
    let mut markets = Vec::with_capacity(parent.markets.len());
    append_event_markets(
        &event,
        &parent_id,
        &parent_title,
        true,
        parent.markets,
        condition_cache,
        &mut seen_markets,
        &mut markets,
    )?;

    let mut current_page = first_child_res?;
    let mut seen_cursors: AHashSet<SmolStr> = AHashSet::new();
    let mut page_count = 1usize;
    loop {
        let fetched_empty = current_page.events.is_empty();
        for child in current_page.events {
            if markets.len() >= MAX_EVENT_MARKETS {
                break;
            }
            let child_id = child.id.to_smol_str();
            let child_title = event_display_title(&child, &child_id);
            append_event_markets(
                &event,
                &child_id,
                &child_title,
                false,
                child.markets,
                condition_cache,
                &mut seen_markets,
                &mut markets,
            )?;
        }
        if markets.len() >= MAX_EVENT_MARKETS || page_count >= MAX_CHILD_EVENT_PAGES {
            break;
        }
        let next = current_page.next_cursor.filter(|c| !c.trim().is_empty());
        let Some(cursor) = next.filter(|c| !fetched_empty && seen_cursors.insert(c.clone())) else {
            break;
        };
        let child_url = extend_url(
            base_url,
            &["events", "keyset"],
            &[
                ("parent_event_id", event_id),
                ("include_children", "true"),
                ("limit", "100"),
                ("after_cursor", cursor.as_str()),
            ],
        );
        current_page = get_json(ctx, child_url, false).await?;
        page_count += 1;
    }

    let oracle_status = aggregate_oracle_status(markets.iter().map(|m| m.oracle_status));
    let open_interest = parent
        .open_interest
        .to_decimal()
        .and_then(valid_non_negative)
        .or_else(|| sum_optional_decimals(markets.iter().filter_map(|m| m.open_interest)));
    let close_time = if !markets.is_empty() && markets.iter().all(|m| m.close_time.is_some()) {
        markets.iter().filter_map(|m| m.close_time).max()
    } else {
        None
    };

    Ok(PredictionEventDetail {
        event,
        title: parent_title,
        description: trimmed_non_empty(parent.description.as_deref()),
        resolution_source: trimmed_non_empty(parent.resolution_source.as_deref()),
        external_url,
        oracle_status,
        tags,
        mutually_exclusive: parent.neg_risk,
        volume: parent.volume.to_decimal(),
        volume_24h: parent.volume24hr.to_decimal(),
        liquidity: parent.liquidity.to_decimal(),
        open_interest,
        close_time,
        end_time: parent.end_date.as_deref().and_then(parse_iso_timestamp),
        markets,
    })
}

fn parse_search_page(cursor: Option<&str>) -> Result<u32, MarketError> {
    let Some(raw) = cursor.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(1);
    };
    let page =
        raw.parse::<u32>()
            .ok()
            .filter(|&p| p >= 1)
            .ok_or_else(|| MarketError::InvalidRequest {
                reason: format_smolstr!("invalid polymarket search page cursor `{raw}`"),
            })?;
    Ok(page)
}

fn build_external_url(slug: Option<&str>) -> Option<SmolStr> {
    let trimmed = slug?.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && !matches!(b, b'/' | b'?' | b'#'))
    {
        return None;
    }
    Some(format_smolstr!("https://polymarket.com/event/{trimmed}"))
}

fn extract_tags(raw_tags: &[GammaTagDto]) -> Vec<SmolStr> {
    if raw_tags.is_empty() {
        return Vec::new();
    }
    let mut tags = Vec::with_capacity(raw_tags.len().min(MAX_CARD_TAGS));
    for tag in raw_tags {
        if tags.len() >= MAX_CARD_TAGS {
            break;
        }
        let chosen = tag
            .label
            .as_ref()
            .and_then(|s| {
                let t = s.trim();
                (!t.is_empty()).then_some((s, t))
            })
            .or_else(|| {
                tag.slug.as_ref().and_then(|s| {
                    let t = s.trim();
                    (!t.is_empty()).then_some((s, t))
                })
            });
        if let Some((orig, trimmed)) = chosen
            && !tags
                .iter()
                .any(|t: &SmolStr| t.eq_ignore_ascii_case(trimmed))
        {
            if trimmed.len() == orig.len() {
                tags.push(orig.clone());
            } else {
                tags.push(SmolStr::new(trimmed));
            }
        }
    }
    tags
}

fn sum_optional_decimals(iter: impl Iterator<Item = Decimal>) -> Option<Decimal> {
    let mut total = Decimal::ZERO;
    let mut saw_any = false;
    for value in iter {
        total = total.saturating_add(value);
        saw_any = true;
    }
    saw_any.then_some(total)
}

fn event_display_title(raw: &GammaEventDto, fallback_id: &SmolStr) -> SmolStr {
    raw.title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| raw.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(SmolStr::new)
        .unwrap_or_else(|| fallback_id.clone())
}

fn market_display_label(raw: &GammaMarketDto, fallback_id: &SmolStr) -> SmolStr {
    raw.group_item_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw.question
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(SmolStr::new)
        .unwrap_or_else(|| fallback_id.clone())
}

fn trimmed_non_empty(raw: Option<&str>) -> Option<SmolStr> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(SmolStr::new)
}

fn is_market_open(raw: &GammaMarketDto) -> bool {
    raw.active.unwrap_or(true) && !raw.closed.unwrap_or(false)
}

fn parse_oracle_status_str(raw: &str) -> Option<PredictionOracleStatus> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("disputed") {
        Some(PredictionOracleStatus::Disputed)
    } else if trimmed.eq_ignore_ascii_case("proposed") {
        Some(PredictionOracleStatus::Proposed)
    } else if trimmed.eq_ignore_ascii_case("resolved") {
        Some(PredictionOracleStatus::Resolved)
    } else {
        None
    }
}

fn resolve_oracle_status(raw: &mut GammaMarketDto) -> PredictionOracleStatus {
    if let Some(status) = raw
        .uma_resolution_status
        .as_deref()
        .and_then(parse_oracle_status_str)
    {
        return status;
    }
    if let Some(status) = raw
        .resolution_status
        .as_deref()
        .and_then(parse_oracle_status_str)
    {
        return status;
    }
    if let Some(history) = raw.uma_resolution_statuses.take()
        && let Ok(items) = history.into_vec()
        && let Some(status) = items
            .iter()
            .rev()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .and_then(parse_oracle_status_str)
    {
        return status;
    }
    PredictionOracleStatus::Active
}

fn resolve_market_status(
    raw: &GammaMarketDto,
    oracle_status: PredictionOracleStatus,
) -> PredictionMarketStatus {
    if oracle_status == PredictionOracleStatus::Resolved {
        PredictionMarketStatus::Resolved
    } else if is_market_open(raw) {
        PredictionMarketStatus::Open
    } else {
        PredictionMarketStatus::Closed
    }
}

fn is_supported_version(version: Option<&str>) -> bool {
    match version.map(str::trim) {
        None => true,
        Some(v) => v.is_empty() || v.eq_ignore_ascii_case("v1") || v.eq_ignore_ascii_case("v2"),
    }
}

fn take_market_tokens(market: &mut GammaMarketDto) -> Result<Option<Vec<SmolStr>>, MarketError> {
    let field = match market.version.as_deref().map(str::trim) {
        None => market.clob_token_ids.take(),
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case("v1") => market.clob_token_ids.take(),
        Some(v) if v.eq_ignore_ascii_case("v2") => market.position_ids.take(),
        Some(_) => return Ok(None),
    };
    let tokens = match field {
        Some(list) => list.into_vec()?,
        None => Vec::new(),
    };
    Ok(Some(tokens))
}

fn take_outcomes(field: Option<StringListField>) -> Result<Vec<SmolStr>, MarketError> {
    match field {
        Some(list) => list.into_vec(),
        None => Ok(Vec::new()),
    }
}

fn take_outcome_prices(
    field: Option<DecimalListField>,
) -> Result<Vec<Option<Decimal>>, MarketError> {
    match field {
        Some(list) => list.into_vec(),
        None => Ok(Vec::new()),
    }
}

struct MarketQuoteSummary {
    best_bid: Option<Decimal>,
    best_ask: Option<Decimal>,
    spread: Option<Decimal>,
    change_24h: Option<Decimal>,
}

fn extract_market_quote(raw: &GammaMarketDto) -> MarketQuoteSummary {
    let raw_bid = raw.best_bid.to_decimal().and_then(valid_unit_probability);
    let raw_ask = raw.best_ask.to_decimal().and_then(valid_unit_probability);
    let (best_bid, best_ask) = match (raw_bid, raw_ask) {
        (Some(b), Some(a)) if b > a => (None, None),
        pair => pair,
    };
    let spread = raw
        .spread
        .to_decimal()
        .and_then(valid_unit_probability)
        .or_else(|| match (best_bid, best_ask) {
            (Some(b), Some(a)) => Some(a - b),
            _ => None,
        });
    let change_24h = raw.one_day_price_change.to_decimal().and_then(valid_delta);
    MarketQuoteSummary {
        best_bid,
        best_ask,
        spread,
        change_24h,
    }
}

struct CardMarketsSummary {
    options: Vec<PredictionOptionSummary>,
    oracle_status: PredictionOracleStatus,
    quote: MarketQuoteSummary,
    market_open_interest: Option<Decimal>,
}

fn map_event_card(
    route: &VenueRoute,
    raw: GammaEventDto,
) -> Result<Option<PredictionEventCard>, MarketError> {
    let event_id = raw.id.to_smol_str();
    if event_id.trim().is_empty() {
        return Ok(None);
    }
    let title = event_display_title(&raw, &event_id);
    let category = classify_tags(&raw.tags);
    let tags = extract_tags(&raw.tags);
    let volume_24h = raw.volume24hr.to_decimal().and_then(valid_non_negative);
    let volume = raw
        .volume
        .to_decimal()
        .and_then(valid_non_negative)
        .or(volume_24h);
    let liquidity = raw.liquidity.to_decimal().and_then(valid_non_negative);
    let event_open_interest = raw.open_interest.to_decimal().and_then(valid_non_negative);
    let end_time = raw.end_date.as_deref().and_then(parse_iso_timestamp);
    let summary = extract_card_markets_summary(raw.markets)?;
    let open_interest = event_open_interest.or(summary.market_open_interest);
    Ok(Some(PredictionEventCard {
        event: PredictionEventRef {
            route: route.clone(),
            event_id,
        },
        title,
        category,
        tags,
        oracle_status: summary.oracle_status,
        options: summary.options,
        volume,
        volume_24h,
        change_24h: summary.quote.change_24h,
        best_bid: summary.quote.best_bid,
        best_ask: summary.quote.best_ask,
        spread: summary.quote.spread,
        liquidity,
        open_interest,
        end_time,
    }))
}

fn extract_card_markets_summary(
    mut markets: Vec<GammaMarketDto>,
) -> Result<CardMarketsSummary, MarketError> {
    markets.retain(|m| is_supported_version(m.version.as_deref()));
    if markets.is_empty() {
        return Ok(CardMarketsSummary {
            options: Vec::new(),
            oracle_status: PredictionOracleStatus::Active,
            quote: MarketQuoteSummary {
                best_bid: None,
                best_ask: None,
                spread: None,
                change_24h: None,
            },
            market_open_interest: None,
        });
    }
    if markets.len() == 1 {
        let mut single = markets.pop().expect("single supported market");
        let market_open_interest = single
            .open_interest
            .to_decimal()
            .and_then(valid_non_negative);
        let oracle_status = resolve_oracle_status(&mut single);
        let quote = extract_market_quote(&single);
        let outcomes = take_outcomes(single.outcomes)?;
        let prices = take_outcome_prices(single.outcome_prices)?;
        let is_binary = outcomes.len() == 2;
        let options = outcomes
            .into_iter()
            .enumerate()
            .map(|(idx, raw_label)| {
                let trimmed = raw_label.trim();
                let label = if trimmed.is_empty() {
                    format_smolstr!("Outcome {}", idx + 1)
                } else if trimmed.len() == raw_label.len() {
                    raw_label
                } else {
                    SmolStr::new(trimmed)
                };
                let opt_change = match idx {
                    0 => quote.change_24h,
                    1 if is_binary => quote.change_24h.map(|d| -d),
                    _ => None,
                };
                PredictionOptionSummary {
                    label,
                    probability: prices.get(idx).copied().flatten(),
                    change_24h: opt_change,
                }
            })
            .collect();
        return Ok(CardMarketsSummary {
            options,
            oracle_status,
            quote,
            market_open_interest,
        });
    }

    let has_open = markets.iter().any(is_market_open);
    let mut saw_any_oracle = false;
    let mut saw_active_oracle = false;
    let mut saw_proposed_oracle = false;
    let mut saw_disputed_oracle = false;
    let mut oi_total = Decimal::ZERO;
    let mut has_oi = false;
    let mut options = Vec::with_capacity(markets.len());
    let mut has_headline = false;
    let mut headline_prob: Option<Decimal> = None;
    let mut headline_quote = MarketQuoteSummary {
        best_bid: None,
        best_ask: None,
        spread: None,
        change_24h: None,
    };

    for mut market in markets {
        if let Some(oi) = market
            .open_interest
            .to_decimal()
            .and_then(valid_non_negative)
        {
            oi_total = oi_total.saturating_add(oi);
            has_oi = true;
        }
        saw_any_oracle = true;
        match resolve_oracle_status(&mut market) {
            PredictionOracleStatus::Disputed => saw_disputed_oracle = true,
            PredictionOracleStatus::Proposed => saw_proposed_oracle = true,
            PredictionOracleStatus::Active => saw_active_oracle = true,
            PredictionOracleStatus::Resolved => {}
        }
        if has_open && !is_market_open(&market) {
            continue;
        }
        let market_id = market.id.to_smol_str();
        let label = market_display_label(&market, &market_id);
        let quote = extract_market_quote(&market);
        let primary_idx = match market.outcomes {
            Some(list) => list.primary_yes_index()?,
            None => 0,
        };
        let prices = take_outcome_prices(market.outcome_prices)?;
        let probability = prices.get(primary_idx).copied().flatten();
        if !has_headline || probability > headline_prob {
            has_headline = true;
            headline_prob = probability;
            headline_quote = MarketQuoteSummary {
                best_bid: quote.best_bid,
                best_ask: quote.best_ask,
                spread: quote.spread,
                change_24h: quote.change_24h,
            };
        }
        options.push(PredictionOptionSummary {
            label,
            probability,
            change_24h: quote.change_24h,
        });
    }
    options.sort_by_key(|opt| std::cmp::Reverse(opt.probability));
    let oracle_status = if saw_disputed_oracle {
        PredictionOracleStatus::Disputed
    } else if saw_proposed_oracle {
        PredictionOracleStatus::Proposed
    } else if saw_active_oracle || !saw_any_oracle {
        PredictionOracleStatus::Active
    } else {
        PredictionOracleStatus::Resolved
    };
    Ok(CardMarketsSummary {
        options,
        oracle_status,
        quote: headline_quote,
        market_open_interest: has_oi.then_some(oi_total),
    })
}

fn append_event_markets(
    event: &PredictionEventRef,
    group_key: &SmolStr,
    group_label: &SmolStr,
    headline: bool,
    raw_markets: Vec<GammaMarketDto>,
    condition_cache: &ConditionIdCache,
    seen_markets: &mut AHashSet<SmolStr>,
    out: &mut Vec<PredictionMarket>,
) -> Result<(), MarketError> {
    for mut raw in raw_markets {
        if out.len() >= MAX_EVENT_MARKETS {
            break;
        }
        let Some(tokens) = take_market_tokens(&mut raw)? else {
            continue;
        };
        let market_id = raw.id.to_smol_str();
        if market_id.trim().is_empty() || !seen_markets.insert(market_id.clone()) {
            continue;
        }
        let oracle_status = resolve_oracle_status(&mut raw);
        let status = resolve_market_status(&raw, oracle_status);
        let label = market_display_label(&raw, &market_id);
        let quote = extract_market_quote(&raw);
        let volume = raw.volume.to_decimal().and_then(valid_non_negative);
        let volume_24h = raw.volume24hr.to_decimal().and_then(valid_non_negative);
        let liquidity = raw.liquidity.to_decimal().and_then(valid_non_negative);
        let open_interest = raw.open_interest.to_decimal().and_then(valid_non_negative);
        let tick_size = raw
            .order_price_min_tick_size
            .to_decimal()
            .and_then(valid_tick_size);
        let close_time = raw.closed_time.as_deref().and_then(parse_iso_timestamp);
        let end_time = raw.end_date.as_deref().and_then(parse_iso_timestamp);
        let description = trimmed_non_empty(raw.description.as_deref());
        let condition_id = trimmed_non_empty(raw.condition_id.as_deref());
        let outcomes = take_outcomes(raw.outcomes)?;
        let outcome_prices = take_outcome_prices(raw.outcome_prices)?;
        let market_ref = PredictionMarketRef {
            event: event.clone(),
            market_id,
        };
        let mut legs = Vec::with_capacity(tokens.len());
        for (idx, token_id) in tokens.into_iter().enumerate() {
            let trimmed = token_id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let leg_label = outcomes
                .get(idx)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(SmolStr::new)
                .unwrap_or_else(|| format_smolstr!("Outcome {}", idx + 1));
            legs.push(PredictionLeg {
                leg: PredictionLegRef {
                    market: market_ref.clone(),
                    leg_id: SmolStr::new(trimmed),
                },
                label: leg_label,
                probability: outcome_prices.get(idx).copied().flatten(),
            });
        }
        if legs.is_empty() {
            continue;
        }
        if let Some(cid) = condition_id.as_deref() {
            condition_cache.insert_many(legs.iter().map(|l| l.leg.leg_id.as_str()), cid);
        }
        let default_leg = legs
            .iter()
            .find(|l| l.label.eq_ignore_ascii_case("yes"))
            .or_else(|| legs.first())
            .map(|l| l.leg.clone());
        let resolved_outcome = if status == PredictionMarketStatus::Resolved {
            legs.iter()
                .find(|l| l.probability == Some(Decimal::ONE))
                .map(|l| l.label.clone())
        } else {
            None
        };
        out.push(PredictionMarket {
            market: market_ref,
            label,
            group_key: group_key.clone(),
            group_label: group_label.clone(),
            status,
            oracle_status,
            resolved_outcome,
            headline,
            volume,
            volume_24h,
            liquidity,
            open_interest,
            change_24h: quote.change_24h,
            best_bid: quote.best_bid,
            best_ask: quote.best_ask,
            tick_size,
            close_time,
            end_time,
            description,
            condition_id,
            legs,
            default_leg,
        });
    }
    Ok(())
}
