use std::fmt;

use ahash::AHashSet;
use data_core::decimal::Decimal;
use market_model::{
    error::MarketError,
    prediction::{
        PredictionEventCard, PredictionEventDetail, PredictionEventRef, PredictionEventsPage,
        PredictionEventsQuery, PredictionLeg, PredictionLegRef, PredictionMarket,
        PredictionMarketRef, PredictionMarketStatus, PredictionOptionSummary,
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
pub const MAX_CHILD_EVENT_PAGES: usize = 32;
pub const MAX_EVENT_MARKETS: usize = 2_048;

#[derive(Deserialize)]
pub struct GammaTagDto {
    #[serde(default, rename = "id")]
    pub id: Option<WireId>,
    #[serde(default, rename = "slug")]
    pub slug: Option<SmolStr>,
}

enum StringListField {
    Parsed(Vec<SmolStr>),
    Malformed,
}

impl StringListField {
    fn into_vec(self) -> Result<Vec<SmolStr>, MarketError> {
        match self {
            Self::Parsed(items) => Ok(items),
            Self::Malformed => Err(MarketError::Protocol {
                reason: SmolStr::new_static("malformed polymarket stringified string array"),
            }),
        }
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
        if raw.trim().is_empty() {
            return Ok(StringListField::Parsed(Vec::new()));
        }
        match serde_json::from_str::<Vec<SmolStr>>(raw) {
            Ok(items) => Ok(StringListField::Parsed(items)),
            Err(_) => Ok(StringListField::Malformed),
        }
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

struct DecimalListFieldVisitor;

impl<'de> Visitor<'de> for DecimalListFieldVisitor {
    type Value = DecimalListField;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of numbers or a JSON-encoded number array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element::<WireNumber>()? {
            out.push(item.to_decimal().and_then(valid_unit_probability));
        }
        Ok(DecimalListField::Parsed(out))
    }

    fn visit_str<E: de::Error>(self, raw: &str) -> Result<Self::Value, E> {
        if raw.trim().is_empty() {
            return Ok(DecimalListField::Parsed(Vec::new()));
        }
        match serde_json::from_str::<Vec<WireNumber>>(raw) {
            Ok(items) => Ok(DecimalListField::Parsed(
                items
                    .into_iter()
                    .map(|n| n.to_decimal().and_then(valid_unit_probability))
                    .collect(),
            )),
            Err(_) => Ok(DecimalListField::Malformed),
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
    volume: Option<WireNumber>,
    #[serde(default, rename = "volume24hr")]
    volume24hr: Option<WireNumber>,
    #[serde(default, rename = "liquidity")]
    liquidity: Option<WireNumber>,
    #[serde(default, rename = "endDate")]
    end_date: Option<SmolStr>,
    #[serde(default, rename = "umaResolutionStatus")]
    uma_resolution_status: Option<SmolStr>,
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
    volume: Option<WireNumber>,
    #[serde(default, rename = "volume24hr")]
    volume24hr: Option<WireNumber>,
    #[serde(default, rename = "liquidity")]
    liquidity: Option<WireNumber>,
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
        let mut params: Vec<(&str, &str)> = Vec::with_capacity(6);
        params.push(("closed", "false"));
        params.push(("order", "volume24hr"));
        params.push(("ascending", "false"));
        params.push(("limit", limit_str.as_str()));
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

    Ok(PredictionEventDetail {
        event,
        title: parent_title,
        description: trimmed_non_empty(parent.description.as_deref()),
        resolution_source: trimmed_non_empty(parent.resolution_source.as_deref()),
        mutually_exclusive: parent.neg_risk,
        volume: parent.volume.and_then(WireNumber::to_decimal),
        volume_24h: parent.volume24hr.and_then(WireNumber::to_decimal),
        liquidity: parent.liquidity.and_then(WireNumber::to_decimal),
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

fn resolve_market_status(raw: &GammaMarketDto) -> PredictionMarketStatus {
    if raw
        .uma_resolution_status
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("resolved"))
    {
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
    let volume = raw
        .volume
        .and_then(WireNumber::to_decimal)
        .or_else(|| raw.volume24hr.and_then(WireNumber::to_decimal));
    let liquidity = raw.liquidity.and_then(WireNumber::to_decimal);
    let end_time = raw.end_date.as_deref().and_then(parse_iso_timestamp);
    let options = extract_event_options(raw.markets)?;
    Ok(Some(PredictionEventCard {
        event: PredictionEventRef {
            route: route.clone(),
            event_id,
        },
        title,
        category,
        options,
        volume,
        liquidity,
        end_time,
    }))
}

fn extract_event_options(
    markets: Vec<GammaMarketDto>,
) -> Result<Vec<PredictionOptionSummary>, MarketError> {
    let mut supported: Vec<GammaMarketDto> = markets
        .into_iter()
        .filter(|m| is_supported_version(m.version.as_deref()))
        .collect();
    if supported.is_empty() {
        return Ok(Vec::new());
    }
    if supported.len() == 1 {
        let single = supported.pop().expect("single supported market");
        let outcomes = take_outcomes(single.outcomes)?;
        let prices = take_outcome_prices(single.outcome_prices)?;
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
                PredictionOptionSummary {
                    label,
                    probability: prices.get(idx).copied().flatten(),
                }
            })
            .collect();
        return Ok(options);
    }

    let has_open = supported.iter().any(is_market_open);
    let mut options = Vec::with_capacity(supported.len());
    for market in supported {
        if has_open && !is_market_open(&market) {
            continue;
        }
        let market_id = market.id.to_smol_str();
        let label = market_display_label(&market, &market_id);
        let outcomes = take_outcomes(market.outcomes)?;
        let prices = take_outcome_prices(market.outcome_prices)?;
        let primary_idx = outcomes
            .iter()
            .position(|o| o.trim().eq_ignore_ascii_case("yes"))
            .unwrap_or(0);
        options.push(PredictionOptionSummary {
            label,
            probability: prices.get(primary_idx).copied().flatten(),
        });
    }
    options.sort_by_key(|opt| std::cmp::Reverse(opt.probability));
    Ok(options)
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
        let status = resolve_market_status(&raw);
        let label = market_display_label(&raw, &market_id);
        let volume = raw.volume.and_then(WireNumber::to_decimal);
        let volume_24h = raw.volume24hr.and_then(WireNumber::to_decimal);
        let liquidity = raw.liquidity.and_then(WireNumber::to_decimal);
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
            resolved_outcome,
            headline,
            volume,
            volume_24h,
            liquidity,
            end_time,
            description,
            condition_id,
            legs,
            default_leg,
        });
    }
    Ok(())
}
