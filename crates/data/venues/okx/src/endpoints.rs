use std::time::Duration;

use ahash::AHashMap;
use arc_swap::ArcSwap;
use config::schema::OkxRegion;
use data_core::decimal::Decimal;
use market_model::{
    error::MarketError,
    instrument::{Instrument, ListingInfo, ListingKey},
    market::{Adjustment, StatisticsTimeFrame, TimeFrame},
    venue::{
        CapabilityId, CapabilitySet, OKX_SPOT, OKX_SWAP, VenueId, VenueRoute, venue_descriptor,
    },
};
use market_runtime::ws_pool::KeepaliveSpec;
use smol_str::{SmolStr, format_smolstr};
use transport::{
    proxy::router::RouteKey,
    ws::{Utf8Bytes, WsMessage},
};
use url::Url;

pub(crate) const OKX_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:okx");
pub(crate) const OKX_GLOBAL_HTTP: &str = "https://openapi.okx.com";
pub(crate) const OKX_GLOBAL_WS: &str = "wss://ws.okx.com";
pub(crate) const OKX_US_AU_HTTP: &str = "https://us.okx.com";
pub(crate) const OKX_US_AU_WS: &str = "wss://wsus.okx.com";
pub(crate) const OKX_EU_HTTP: &str = "https://eea.okx.com";
pub(crate) const OKX_EU_WS: &str = "wss://wseea.okx.com";
pub(crate) const OKX_WS_PUBLIC_PATH: &str = "/ws/v5/public";
pub(crate) const OKX_WS_BUSINESS_PATH: &str = "/ws/v5/business";
pub(crate) const OKX_ORDER_BOOK_MAX_DEPTH: u16 = 400;
pub(crate) const OKX_CANDLES_MAX_LIMIT: usize = 300;
pub(crate) const OKX_HISTORY_CANDLES_MAX_LIMIT: usize = 100;
pub(crate) const OKX_TRADES_MAX_LIMIT: usize = 500;
pub(crate) const OKX_RUBIK_MAX_LIMIT: usize = 100;
pub(crate) const OKX_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
pub(crate) const OKX_HEARTBEAT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const OKX_TIMEFRAMES: &[TimeFrame] = &[
    TimeFrame::Minute1,
    TimeFrame::Minute3,
    TimeFrame::Minute5,
    TimeFrame::Minute15,
    TimeFrame::Minute30,
    TimeFrame::Hour1,
    TimeFrame::Hour2,
    TimeFrame::Hour4,
    TimeFrame::Hour6,
    TimeFrame::Hour12,
    TimeFrame::Day1,
    TimeFrame::Day2,
    TimeFrame::Day3,
    TimeFrame::Week1,
    TimeFrame::Month1,
    TimeFrame::Month3,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OkxEndpoints {
    pub http_origin: SmolStr,
    pub ws_origin: SmolStr,
}

impl OkxEndpoints {
    pub fn new(http_origin: impl Into<SmolStr>, ws_origin: impl Into<SmolStr>) -> Self {
        Self {
            http_origin: http_origin.into(),
            ws_origin: ws_origin.into(),
        }
    }

    pub const fn for_region(region: OkxRegion) -> Self {
        match region {
            OkxRegion::Global => Self {
                http_origin: SmolStr::new_static(OKX_GLOBAL_HTTP),
                ws_origin: SmolStr::new_static(OKX_GLOBAL_WS),
            },
            OkxRegion::UnitedStatesAustralia => Self {
                http_origin: SmolStr::new_static(OKX_US_AU_HTTP),
                ws_origin: SmolStr::new_static(OKX_US_AU_WS),
            },
            OkxRegion::Europe => Self {
                http_origin: SmolStr::new_static(OKX_EU_HTTP),
                ws_origin: SmolStr::new_static(OKX_EU_WS),
            },
        }
    }

    pub fn http_base_url(&self) -> Result<Url, MarketError> {
        Url::parse(self.http_origin.trim_end_matches('/')).map_err(|_| {
            MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid okx http url"),
            }
        })
    }

    pub fn http_url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, MarketError> {
        let base = self.http_base_url()?;
        Ok(build_http_url(&base, path, query))
    }

    pub fn ws_public_url(&self) -> SmolStr {
        format_smolstr!(
            "{}{OKX_WS_PUBLIC_PATH}",
            self.ws_origin.trim_end_matches('/')
        )
    }

    pub fn ws_business_url(&self) -> SmolStr {
        format_smolstr!(
            "{}{OKX_WS_BUSINESS_PATH}",
            self.ws_origin.trim_end_matches('/')
        )
    }
}

pub(crate) fn build_http_url(base: &Url, path: &str, query: &[(&str, &str)]) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for &(key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OkxScope {
    Spot,
    Swap,
}

impl OkxScope {
    pub const fn inst_type(self) -> &'static str {
        match self {
            Self::Spot => "SPOT",
            Self::Swap => "SWAP",
        }
    }

    pub const fn scope_name(self) -> &'static str {
        match self {
            Self::Spot => OKX_SPOT,
            Self::Swap => OKX_SWAP,
        }
    }
}

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

pub const fn scope_capabilities(scope: OkxScope) -> CapabilitySet {
    let target = scope.scope_name().as_bytes();
    let scopes = venue_descriptor(VenueId::Okx).scopes;
    let mut i = 0;
    while i < scopes.len() {
        if bytes_eq(scopes[i].scope.as_bytes(), target) {
            return scopes[i].capabilities;
        }
        i += 1;
    }
    CapabilitySet::EMPTY
}

pub fn parse_scope(route: &VenueRoute) -> Result<OkxScope, MarketError> {
    if route.venue != VenueId::Okx {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("route venue must be okx"),
        });
    }
    match route.scope.as_str() {
        OKX_SPOT => Ok(OkxScope::Spot),
        OKX_SWAP => Ok(OkxScope::Swap),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported okx scope"),
        }),
    }
}

pub(crate) fn require_swap_scope(
    route: &VenueRoute,
    capability: CapabilityId,
) -> Result<(), MarketError> {
    match parse_scope(route)? {
        OkxScope::Swap => Ok(()),
        OkxScope::Spot => Err(MarketError::unsupported_capability(
            route.clone(),
            capability,
        )),
    }
}

#[derive(Clone, Debug)]
pub struct SwapCatalogEntry {
    pub listing: ListingKey,
    pub is_linear_stable_perp: bool,
    pub is_inverse: bool,
    pub contract_size: Option<Decimal>,
}

#[derive(Default)]
pub struct CatalogIndex {
    spot_listing_to_native: AHashMap<SmolStr, SmolStr>,
    swap_listing_to_native: AHashMap<SmolStr, SmolStr>,
    spot_native_to_listing: AHashMap<SmolStr, ListingKey>,
    swap_native_to_entry: AHashMap<SmolStr, SwapCatalogEntry>,
}

impl CatalogIndex {
    pub fn from_listings(listings: &[ListingInfo]) -> Self {
        let mut spot_listing_to_native = AHashMap::with_capacity(listings.len() / 2 + 1);
        let mut swap_listing_to_native = AHashMap::with_capacity(listings.len() / 2 + 1);
        let mut spot_native_to_listing = AHashMap::with_capacity(listings.len() / 2 + 1);
        let mut swap_native_to_entry = AHashMap::with_capacity(listings.len() / 2 + 1);

        for item in listings {
            let Ok(scope) = parse_scope(&item.key.route) else {
                continue;
            };
            match scope {
                OkxScope::Spot => {
                    spot_listing_to_native
                        .insert(item.key.symbol.clone(), item.native_symbol.clone());
                    spot_native_to_listing.insert(item.native_symbol.clone(), item.key.clone());
                }
                OkxScope::Swap => {
                    let (is_linear_stable_perp, is_inverse) = match &item.instrument {
                        Instrument::Perpetual { quote, settle, .. } => (
                            matches!(quote.as_str(), "USDT" | "USDC") && settle == quote,
                            settle != quote,
                        ),
                        _ => (false, false),
                    };
                    swap_listing_to_native
                        .insert(item.key.symbol.clone(), item.native_symbol.clone());
                    swap_native_to_entry.insert(
                        item.native_symbol.clone(),
                        SwapCatalogEntry {
                            listing: item.key.clone(),
                            is_linear_stable_perp,
                            is_inverse,
                            contract_size: item.contract_size,
                        },
                    );
                }
            }
        }

        Self {
            spot_listing_to_native,
            swap_listing_to_native,
            spot_native_to_listing,
            swap_native_to_entry,
        }
    }

    pub fn resolve_native_ref(&self, scope: OkxScope, symbol: &str) -> Option<&str> {
        let map = match scope {
            OkxScope::Spot => &self.spot_listing_to_native,
            OkxScope::Swap => &self.swap_listing_to_native,
        };
        map.get(symbol).map(SmolStr::as_str)
    }

    pub fn resolve_listing_ref(&self, scope: OkxScope, inst_id: &str) -> Option<&ListingKey> {
        match scope {
            OkxScope::Spot => self.spot_native_to_listing.get(inst_id),
            OkxScope::Swap => self.swap_native_to_entry.get(inst_id).map(|e| &e.listing),
        }
    }

    pub fn swap_inverse_contract_size(&self, inst_id: &str) -> Option<Decimal> {
        self.swap_native_to_entry
            .get(inst_id)
            .filter(|entry| entry.is_inverse)
            .and_then(|entry| entry.contract_size)
    }

    pub fn resolve_listing(&self, route: &VenueRoute, inst_id: &str) -> Option<ListingKey> {
        let scope = parse_scope(route).ok()?;
        self.resolve_listing_ref(scope, inst_id).cloned()
    }

    pub fn resolve_linear_perp_listing(
        &self,
        route: &VenueRoute,
        inst_id: &str,
    ) -> Option<ListingKey> {
        if !matches!(parse_scope(route), Ok(OkxScope::Swap)) {
            return None;
        }
        self.swap_native_to_entry
            .get(inst_id)
            .filter(|entry| entry.is_linear_stable_perp)
            .map(|entry| entry.listing.clone())
    }
}

fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| !matches!(b, b'/' | b':' | b'-' | b'#' | b' ' | b'\t' | b'\n' | b'\r'))
}

fn format_upper_pair(base: &str, quote: &str, suffix: &str) -> SmolStr {
    let total = base.len() + 1 + quote.len() + suffix.len();
    if total <= 64 && base.is_ascii() && quote.is_ascii() {
        let mut buf = [0u8; 64];
        let mut pos = 0;
        for &b in base.as_bytes() {
            buf[pos] = b.to_ascii_uppercase();
            pos += 1;
        }
        buf[pos] = b'-';
        pos += 1;
        for &b in quote.as_bytes() {
            buf[pos] = b.to_ascii_uppercase();
            pos += 1;
        }
        let sfx = suffix.as_bytes();
        buf[pos..pos + sfx.len()].copy_from_slice(sfx);
        pos += sfx.len();
        if let Ok(s) = std::str::from_utf8(&buf[..pos]) {
            return SmolStr::new(s);
        }
    }
    let mut out = String::with_capacity(total);
    for ch in base.chars() {
        out.push(ch.to_ascii_uppercase());
    }
    out.push('-');
    for ch in quote.chars() {
        out.push(ch.to_ascii_uppercase());
    }
    out.push_str(suffix);
    SmolStr::from(out)
}

fn parse_spot_inst_id(symbol: &str) -> Option<SmolStr> {
    let (base, quote) = symbol.split_once('/')?;
    if !is_valid_segment(base) || !is_valid_segment(quote) {
        return None;
    }
    Some(format_upper_pair(base, quote, ""))
}

fn parse_swap_inst_id(symbol: &str) -> Option<SmolStr> {
    let (base, rest) = symbol.split_once('/')?;
    let (quote, settle) = rest.split_once(':')?;
    if !is_valid_segment(base) || !is_valid_segment(quote) || !is_valid_segment(settle) {
        return None;
    }
    Some(format_upper_pair(base, quote, "-SWAP"))
}

fn resolve_inst_id_for_scope(
    catalog: &ArcSwap<CatalogIndex>,
    scope: OkxScope,
    listing: &ListingKey,
) -> Result<SmolStr, MarketError> {
    if let Some(inst_id) = catalog
        .load()
        .resolve_native_ref(scope, listing.symbol.as_str())
    {
        return Ok(SmolStr::new(inst_id));
    }
    match scope {
        OkxScope::Spot => parse_spot_inst_id(&listing.symbol),
        OkxScope::Swap => parse_swap_inst_id(&listing.symbol),
    }
    .ok_or_else(|| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid okx listing symbol"),
    })
}

pub(crate) fn resolve_listing_inst_id(
    catalog: &ArcSwap<CatalogIndex>,
    listing: &ListingKey,
) -> Result<(OkxScope, SmolStr), MarketError> {
    let scope = parse_scope(&listing.route)?;
    let inst_id = resolve_inst_id_for_scope(catalog, scope, listing)?;
    Ok((scope, inst_id))
}

pub(crate) fn resolve_swap_inst_id(
    catalog: &ArcSwap<CatalogIndex>,
    listing: &ListingKey,
    capability: CapabilityId,
) -> Result<SmolStr, MarketError> {
    require_swap_scope(&listing.route, capability)?;
    resolve_inst_id_for_scope(catalog, OkxScope::Swap, listing)
}

pub(crate) fn validate_adjustment(adjustment: Adjustment) -> Result<(), MarketError> {
    if adjustment != Adjustment::None {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("okx only supports unadjusted candles"),
        });
    }
    Ok(())
}

pub(crate) fn validate_depth(depth: u16) -> Result<u16, MarketError> {
    if depth == 0 {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("order book depth must be greater than zero"),
        });
    }
    Ok(depth.min(OKX_ORDER_BOOK_MAX_DEPTH))
}

pub(crate) fn okx_bar(timeframe: TimeFrame) -> Result<&'static str, MarketError> {
    match timeframe {
        TimeFrame::Minute1 => Ok("1m"),
        TimeFrame::Minute3 => Ok("3m"),
        TimeFrame::Minute5 => Ok("5m"),
        TimeFrame::Minute15 => Ok("15m"),
        TimeFrame::Minute30 => Ok("30m"),
        TimeFrame::Hour1 => Ok("1H"),
        TimeFrame::Hour2 => Ok("2H"),
        TimeFrame::Hour4 => Ok("4H"),
        TimeFrame::Hour6 => Ok("6H"),
        TimeFrame::Hour12 => Ok("12H"),
        TimeFrame::Day1 => Ok("1D"),
        TimeFrame::Day2 => Ok("2D"),
        TimeFrame::Day3 => Ok("3D"),
        TimeFrame::Week1 => Ok("1W"),
        TimeFrame::Month1 => Ok("1M"),
        TimeFrame::Month3 => Ok("3M"),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported okx timeframe"),
        }),
    }
}

pub(crate) const fn okx_stats_period(timeframe: StatisticsTimeFrame) -> &'static str {
    match timeframe {
        StatisticsTimeFrame::Minute5 => "5m",
        StatisticsTimeFrame::Minute15 => "15m",
        StatisticsTimeFrame::Minute30 => "30m",
        StatisticsTimeFrame::Hour1 => "1H",
        StatisticsTimeFrame::Hour2 => "2H",
        StatisticsTimeFrame::Hour4 => "4H",
        StatisticsTimeFrame::Hour6 => "6H",
        StatisticsTimeFrame::Hour12 => "12H",
        StatisticsTimeFrame::Day1 => "1D",
    }
}

pub fn okx_heartbeat() -> KeepaliveSpec {
    KeepaliveSpec::new(
        OKX_HEARTBEAT_INTERVAL,
        false,
        WsMessage::Text(Utf8Bytes::from_static("ping")),
    )
    .with_expected_response(
        WsMessage::Text(Utf8Bytes::from_static("pong")),
        OKX_HEARTBEAT_RESPONSE_TIMEOUT,
    )
}
