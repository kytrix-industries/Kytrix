use ahash::AHashMap;
use arc_swap::ArcSwap;
use market_model::{
    error::MarketError,
    instrument::ListingKey,
    market::TimeFrame,
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, VenueId, VenueRoute,
        venue_descriptor,
    },
};
use market_runtime::adapter::VenueContext;
use smol_str::{SmolStr, format_smolstr};
use transport::proxy::router::RouteKey;
use url::Url;

pub(crate) const BINANCE_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:binance");
pub(crate) const DEFAULT_SPOT_HTTP: &str = "https://api.binance.com";
pub(crate) const DEFAULT_PERP_HTTP: &str = "https://fapi.binance.com";
pub(crate) const DEFAULT_SPOT_WS: &str = "wss://stream.binance.com:9443";
pub(crate) const DEFAULT_PERP_WS: &str = "wss://fstream.binance.com";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinanceEndpoints {
    pub spot_http: SmolStr,
    pub perp_http: SmolStr,
    pub spot_ws: SmolStr,
    pub perp_ws: SmolStr,
}

impl Default for BinanceEndpoints {
    fn default() -> Self {
        Self {
            spot_http: SmolStr::new_static(DEFAULT_SPOT_HTTP),
            perp_http: SmolStr::new_static(DEFAULT_PERP_HTTP),
            spot_ws: SmolStr::new_static(DEFAULT_SPOT_WS),
            perp_ws: SmolStr::new_static(DEFAULT_PERP_WS),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinanceScope {
    Spot,
    UsdMPerp,
}

impl BinanceScope {
    pub fn from_route(route: &VenueRoute) -> Result<Self, MarketError> {
        if route.venue != VenueId::Binance {
            return Err(MarketError::InvalidRequest {
                reason: SmolStr::new_static("route venue is not binance"),
            });
        }
        match route.scope.as_str() {
            BINANCE_SPOT => Ok(Self::Spot),
            BINANCE_USD_M_PERP => Ok(Self::UsdMPerp),
            other => Err(MarketError::InvalidRequest {
                reason: format_smolstr!("unsupported binance scope: {other}"),
            }),
        }
    }

    pub fn require_perp(route: &VenueRoute, capability: CapabilityId) -> Result<(), MarketError> {
        match Self::from_route(route)? {
            Self::UsdMPerp => Ok(()),
            Self::Spot => Err(MarketError::unsupported_capability(
                route.clone(),
                capability,
            )),
        }
    }

    pub const fn capabilities(self) -> CapabilitySet {
        let target = match self {
            Self::Spot => BINANCE_SPOT,
            Self::UsdMPerp => BINANCE_USD_M_PERP,
        };
        let scopes = venue_descriptor(VenueId::Binance).scopes;
        let mut idx = 0;
        while idx < scopes.len() {
            if bytes_eq(scopes[idx].scope.as_bytes(), target.as_bytes()) {
                return scopes[idx].capabilities;
            }
            idx += 1;
        }
        CapabilitySet::EMPTY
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

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum WsChannelKind {
    Market,
    Depth,
}

pub(crate) fn resolve_http_origin(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
) -> SmolStr {
    match (endpoints, scope) {
        (Some(ep), BinanceScope::Spot) => ep.spot_http.clone(),
        (Some(ep), BinanceScope::UsdMPerp) => ep.perp_http.clone(),
        (None, BinanceScope::Spot) => SmolStr::new_static(
            ctx.venues_config
                .borrow()
                .settings
                .binance_spot_http
                .as_str(),
        ),
        (None, BinanceScope::UsdMPerp) => SmolStr::new_static(DEFAULT_PERP_HTTP),
    }
}

pub(crate) fn resolve_ws_endpoint(
    endpoints: Option<&BinanceEndpoints>,
    ctx: &VenueContext,
    scope: BinanceScope,
    channel: WsChannelKind,
) -> Result<(SmolStr, SmolStr), MarketError> {
    let origin = match (endpoints, scope) {
        (Some(ep), BinanceScope::Spot) => ep.spot_ws.clone(),
        (Some(ep), BinanceScope::UsdMPerp) => ep.perp_ws.clone(),
        (None, BinanceScope::Spot) => {
            SmolStr::new_static(ctx.venues_config.borrow().settings.binance_spot_ws.as_str())
        }
        (None, BinanceScope::UsdMPerp) => SmolStr::new_static(DEFAULT_PERP_WS),
    };
    let (pool_scope, path) = match (scope, channel) {
        (BinanceScope::Spot, _) => (SmolStr::new_static(BINANCE_SPOT), "/ws"),
        (BinanceScope::UsdMPerp, WsChannelKind::Market) => {
            (SmolStr::new_static("usd-m-perp:market"), "/market/stream")
        }
        (BinanceScope::UsdMPerp, WsChannelKind::Depth) => {
            (SmolStr::new_static("usd-m-perp:public"), "/public/stream")
        }
    };
    let url = url_with_path(origin.as_str(), path)?;
    Ok((pool_scope, SmolStr::new(url.as_str())))
}

pub(crate) fn url_with_path(origin: &str, path: &str) -> Result<Url, MarketError> {
    let mut url = Url::parse(origin).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid binance endpoint url"),
    })?;
    url.set_path(path);
    Ok(url)
}

pub(crate) fn clone_url_with_path(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    url
}

pub(crate) fn supported_timeframes(scope: BinanceScope) -> Vec<TimeFrame> {
    const COMMON: [TimeFrame; 15] = [
        TimeFrame::Minute1,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute15,
        TimeFrame::Minute30,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour4,
        TimeFrame::Hour6,
        TimeFrame::Hour8,
        TimeFrame::Hour12,
        TimeFrame::Day1,
        TimeFrame::Day3,
        TimeFrame::Week1,
        TimeFrame::Month1,
    ];
    match scope {
        BinanceScope::Spot => {
            let mut list = Vec::with_capacity(COMMON.len() + 1);
            list.push(TimeFrame::Second1);
            list.extend_from_slice(&COMMON);
            list
        }
        BinanceScope::UsdMPerp => COMMON.to_vec(),
    }
}

pub(crate) fn binance_interval(
    scope: BinanceScope,
    timeframe: TimeFrame,
) -> Result<&'static str, MarketError> {
    match timeframe {
        TimeFrame::Second1 if scope == BinanceScope::Spot => Ok("1s"),
        TimeFrame::Minute1 => Ok("1m"),
        TimeFrame::Minute3 => Ok("3m"),
        TimeFrame::Minute5 => Ok("5m"),
        TimeFrame::Minute15 => Ok("15m"),
        TimeFrame::Minute30 => Ok("30m"),
        TimeFrame::Hour1 => Ok("1h"),
        TimeFrame::Hour2 => Ok("2h"),
        TimeFrame::Hour4 => Ok("4h"),
        TimeFrame::Hour6 => Ok("6h"),
        TimeFrame::Hour8 => Ok("8h"),
        TimeFrame::Hour12 => Ok("12h"),
        TimeFrame::Day1 => Ok("1d"),
        TimeFrame::Day3 => Ok("3d"),
        TimeFrame::Week1 => Ok("1w"),
        TimeFrame::Month1 => Ok("1M"),
        other => Err(MarketError::InvalidRequest {
            reason: format_smolstr!("unsupported binance timeframe: {}", other.label()),
        }),
    }
}

pub(crate) const fn order_book_max_depth(scope: BinanceScope) -> u16 {
    match scope {
        BinanceScope::Spot => 5000,
        BinanceScope::UsdMPerp => 1000,
    }
}

pub(crate) fn depth_request_limit(scope: BinanceScope, depth: u16) -> Result<u16, MarketError> {
    if depth == 0 {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("order book depth must be greater than zero"),
        });
    }
    match scope {
        BinanceScope::Spot => Ok(depth.min(5000)),
        BinanceScope::UsdMPerp => {
            const TIERS: [u16; 7] = [5, 10, 20, 50, 100, 500, 1000];
            Ok(TIERS
                .iter()
                .copied()
                .find(|&tier| tier >= depth)
                .unwrap_or(1000))
        }
    }
}

struct CatalogEntry {
    listing: ListingKey,
    native_upper: SmolStr,
    is_active: bool,
}

#[derive(Default)]
pub struct CatalogIndex {
    spot_symbol_to_native: AHashMap<SmolStr, SmolStr>,
    perp_symbol_to_native: AHashMap<SmolStr, SmolStr>,
    spot_native_to_listing: AHashMap<SmolStr, CatalogEntry>,
    perp_native_to_listing: AHashMap<SmolStr, CatalogEntry>,
}

impl CatalogIndex {
    pub fn with_capacities(spot_cap: usize, perp_cap: usize) -> Self {
        Self {
            spot_symbol_to_native: AHashMap::with_capacity(spot_cap),
            perp_symbol_to_native: AHashMap::with_capacity(perp_cap),
            spot_native_to_listing: AHashMap::with_capacity(spot_cap),
            perp_native_to_listing: AHashMap::with_capacity(perp_cap),
        }
    }

    pub fn insert(&mut self, listing: ListingKey, native_symbol: &str, is_active: bool) {
        let Ok(scope) = BinanceScope::from_route(&listing.route) else {
            return;
        };
        let upper = to_ascii_upper(native_symbol);
        let (sym_map, native_map) = match scope {
            BinanceScope::Spot => (
                &mut self.spot_symbol_to_native,
                &mut self.spot_native_to_listing,
            ),
            BinanceScope::UsdMPerp => (
                &mut self.perp_symbol_to_native,
                &mut self.perp_native_to_listing,
            ),
        };
        sym_map.insert(listing.symbol.clone(), upper.clone());
        native_map.insert(
            upper.clone(),
            CatalogEntry {
                listing,
                native_upper: upper,
                is_active,
            },
        );
    }

    fn lookup_entry(&self, scope: BinanceScope, native_symbol: &str) -> Option<&CatalogEntry> {
        let map = match scope {
            BinanceScope::Spot => &self.spot_native_to_listing,
            BinanceScope::UsdMPerp => &self.perp_native_to_listing,
        };
        if !native_symbol.bytes().any(|b| b.is_ascii_lowercase()) {
            return map.get(native_symbol);
        }
        if native_symbol.is_ascii() && native_symbol.len() <= 64 {
            let mut buf = [0u8; 64];
            for (dst, &src) in buf.iter_mut().zip(native_symbol.as_bytes()) {
                *dst = src.to_ascii_uppercase();
            }
            let key = std::str::from_utf8(&buf[..native_symbol.len()]).ok()?;
            return map.get(key);
        }
        let upper = to_ascii_upper(native_symbol);
        map.get(upper.as_str())
    }

    pub fn lookup_native_symbol(&self, scope: BinanceScope, unified_symbol: &str) -> Option<&str> {
        let map = match scope {
            BinanceScope::Spot => &self.spot_symbol_to_native,
            BinanceScope::UsdMPerp => &self.perp_symbol_to_native,
        };
        map.get(unified_symbol).map(SmolStr::as_str)
    }

    pub fn resolve_native_ref(
        &self,
        scope: BinanceScope,
        native_symbol: &str,
    ) -> Option<&ListingKey> {
        self.lookup_entry(scope, native_symbol)
            .map(|entry| &entry.listing)
    }

    pub fn resolve_native(&self, route: &VenueRoute, native_symbol: &str) -> Option<ListingKey> {
        let scope = BinanceScope::from_route(route).ok()?;
        self.resolve_native_ref(scope, native_symbol).cloned()
    }

    pub fn resolve_active_native_ref(
        &self,
        scope: BinanceScope,
        native_symbol: &str,
    ) -> Option<(&ListingKey, &SmolStr)> {
        self.lookup_entry(scope, native_symbol)
            .filter(|entry| entry.is_active)
            .map(|entry| (&entry.listing, &entry.native_upper))
    }

    pub fn resolve_active_native(
        &self,
        route: &VenueRoute,
        native_symbol: &str,
    ) -> Option<ListingKey> {
        let scope = BinanceScope::from_route(route).ok()?;
        self.resolve_active_native_ref(scope, native_symbol)
            .map(|(listing, _)| listing.clone())
    }
}

pub(crate) fn to_ascii_upper(raw: &str) -> SmolStr {
    if !raw.bytes().any(|b| b.is_ascii_lowercase()) {
        return SmolStr::new(raw);
    }
    raw.chars().map(|c| c.to_ascii_uppercase()).collect()
}

fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b':' | b'-' | b'#'))
}

fn concat_upper(base: &str, quote: &str) -> SmolStr {
    base.chars()
        .chain(quote.chars())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub(crate) fn normalize_cold_start_symbol(
    scope: BinanceScope,
    raw: &str,
) -> Result<SmolStr, MarketError> {
    let Some((base, rest)) = raw.split_once('/') else {
        return Err(MarketError::InvalidRequest {
            reason: format_smolstr!("invalid binance normalized symbol: {raw}"),
        });
    };
    match scope {
        BinanceScope::Spot => {
            if !is_valid_segment(base) || !is_valid_segment(rest) {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance spot symbol: {raw}"),
                });
            }
            Ok(concat_upper(base, rest))
        }
        BinanceScope::UsdMPerp => {
            let Some((quote, settle)) = rest.split_once(':') else {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance perp symbol: {raw}"),
                });
            };
            if !is_valid_segment(base) || !is_valid_segment(quote) || !is_valid_segment(settle) {
                return Err(MarketError::InvalidRequest {
                    reason: format_smolstr!("invalid binance perp symbol: {raw}"),
                });
            }
            Ok(concat_upper(base, quote))
        }
    }
}

pub(crate) fn resolve_listing(
    listing: &ListingKey,
    catalog: &ArcSwap<CatalogIndex>,
) -> Result<(BinanceScope, SmolStr), MarketError> {
    let scope = BinanceScope::from_route(&listing.route)?;
    let guard = catalog.load();
    if let Some(native) = guard.lookup_native_symbol(scope, listing.symbol.as_str()) {
        return Ok((scope, SmolStr::new(native)));
    }
    let symbol = normalize_cold_start_symbol(scope, listing.symbol.as_str())?;
    Ok((scope, symbol))
}

pub(crate) fn lowercase_symbol(symbol: &str) -> SmolStr {
    symbol.chars().map(|c| c.to_ascii_lowercase()).collect()
}
