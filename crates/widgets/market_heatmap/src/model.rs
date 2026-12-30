use std::{
    cmp::Ordering,
    ops::Range,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ahash::AHashMap;
use data_core::{
    decimal::{Decimal, format_decimal_places, parse_decimal},
    error::LocalizedError as _,
};
use i18n::t;
use kytrix_model::calendar::MarketSessionKind;
use market_model::{
    error::MarketError,
    instrument::{CatalogSnapshot, InstrumentKind, ListingInfo, ListingKey},
    market::{EquitySnapshot, ExtendedHoursQuote, PerpMarketSnapshot, Ticker},
    venue::{
        BINANCE_USD_M_PERP, CapabilityId, HYPERLIQUID_CORE_PERP, OKX_SWAP, ScopeDescriptor,
        VenueId, VenueRoute, supported_venues,
    },
};
use rust_decimal::RoundingStrategy;
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use ui::{
    controls::{
        icon::IconName,
        treemap::{TreemapColorResolver, TreemapColorValue, TreemapScaleKind},
    },
    theme::Theme,
};
use widget::services::LanguageState;

use crate::{
    config::{
        AreaScaleMode, EquityColorMetric, EquityLayoutMode, EquitySizeMetric, MarketHeatmapTab,
        PerpColorMetric, PerpSizeMetric, RefreshCadence,
    },
    us_universe::{UsGroupId, UsUniverseKind, find_constituent, us_equity_route},
};

pub const MAX_TICKERS_PER_ROUTE: usize = 10_000;
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);
pub const SPOT_CHANGE_CLAMP_PCT: f64 = 10.0;
pub const PERP_CHANGE_CLAMP_PCT: f64 = 10.0;
pub const PERP_FUNDING_CLAMP_APR_PCT: f64 = 50.0;
pub const EQUITY_CHANGE_CLAMP_PCT: f64 = 3.0;
pub const EQUITY_RVOL_CLAMP: f64 = 3.0;

const USDT_CODE: &str = "USDT";
const USDC_CODE: &str = "USDC";
const MAX_VENUE_SLOTS: usize = 5;

const DISPLAY_UNITS: [(u64, &str); 6] = [
    (1_000_000_000_000_000, "Q"),
    (1_000_000_000_000, "T"),
    (1_000_000_000, "B"),
    (1_000_000, "M"),
    (1_000, "K"),
    (1, ""),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeatmapTiming {
    pub refresh_interval_override: Option<Duration>,
    pub attempt_timeout: Duration,
}

impl Default for HeatmapTiming {
    fn default() -> Self {
        Self {
            refresh_interval_override: None,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
        }
    }
}

impl HeatmapTiming {
    pub fn effective_refresh_interval(self, cadence: RefreshCadence) -> Duration {
        self.refresh_interval_override
            .unwrap_or_else(|| cadence.duration())
            .max(Duration::from_millis(1))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarketBreadth {
    pub up: usize,
    pub flat: usize,
    pub down: usize,
}

impl MarketBreadth {
    pub const fn total(self) -> usize {
        self.up + self.flat + self.down
    }

    pub fn up_ratio(self) -> f32 {
        let active = self.up + self.down;
        if active == 0 {
            0.5
        } else {
            (self.up as f32) / (active as f32)
        }
    }

    pub fn record_delta(&mut self, delta: Option<f64>) {
        match delta {
            Some(v) if v.is_finite() && v > 1e-4 => self.up += 1,
            Some(v) if v.is_finite() && v < -1e-4 => self.down += 1,
            _ => self.flat += 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VenueSpotBaseStats {
    pub base: SmolStr,
    pub usdt_listing: Option<ListingKey>,
    pub usdc_listing: Option<ListingKey>,
    pub usdt_notional: Decimal,
    pub usdc_notional: Decimal,
    pub last_price: Option<Decimal>,
    pub weighted_change_num: f64,
    pub weighted_change_den: f64,
}

#[derive(Clone, Debug)]
pub struct VenueSpotSnapshot {
    pub venue: VenueId,
    pub entries: Arc<[VenueSpotBaseStats]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotVenueBreakdown {
    pub venue: VenueId,
    pub usdt_listing: Option<ListingKey>,
    pub usdc_listing: Option<ListingKey>,
    pub usdt_notional: Option<Decimal>,
    pub usdc_notional: Option<Decimal>,
    pub subtotal: Decimal,
    pub usdt_label: Option<SmolStr>,
    pub usdc_label: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpotTileData {
    pub base: SmolStr,
    pub total_notional: Decimal,
    pub change_24h_pct: Option<f64>,
    pub last_price: Option<Decimal>,
    pub notional_label: SmolStr,
    pub change_label: SmolStr,
    pub last_price_label: SmolStr,
    pub venues: SmallVec<[SpotVenueBreakdown; MAX_VENUE_SLOTS]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VenuePerpBaseStats {
    pub base: SmolStr,
    pub primary_listing: ListingKey,
    pub quote_volume: Decimal,
    pub open_interest_notional: Decimal,
    pub mark_price: Option<Decimal>,
    pub last_price: Decimal,
    pub funding_rate: Option<Decimal>,
    pub funding_interval_hours: Option<u8>,
    pub weighted_change_num: f64,
    pub weighted_change_den: f64,
    pub weighted_funding_apr_num: f64,
    pub weighted_funding_apr_den: f64,
}

#[derive(Clone, Debug)]
pub struct VenuePerpSnapshot {
    pub venue: VenueId,
    pub entries: Arc<[VenuePerpBaseStats]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerpVenueBreakdown {
    pub venue: VenueId,
    pub listing: Option<ListingKey>,
    pub volume_24h: Option<Decimal>,
    pub open_interest_notional: Option<Decimal>,
    pub mark_price: Option<Decimal>,
    pub funding_rate: Option<Decimal>,
    pub funding_interval_hours: Option<u8>,
    pub funding_apr_pct: Option<f64>,
    pub vol_oi_label: Option<SmolStr>,
    pub funding_label: Option<SmolStr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerpTileData {
    pub base: SmolStr,
    pub total_volume_24h: Decimal,
    pub total_oi_notional: Decimal,
    pub change_24h_pct: Option<f64>,
    pub funding_apr_pct: Option<f64>,
    pub mark_price: Option<Decimal>,
    pub volume_label: SmolStr,
    pub oi_label: SmolStr,
    pub change_label: SmolStr,
    pub funding_apr_label: SmolStr,
    pub mark_price_label: SmolStr,
    pub venues: SmallVec<[PerpVenueBreakdown; MAX_VENUE_SLOTS]>,
}

#[derive(Clone, Debug)]
pub struct UsUniverseSnapshot {
    pub universe: UsUniverseKind,
    pub snapshots: Arc<[EquitySnapshot]>,
    pub fetched_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EquityTileData {
    pub symbol: SmolStr,
    pub company_name: SmolStr,
    pub group: UsGroupId,
    pub last_price: Decimal,
    pub change_1d_pct: Option<f64>,
    pub extended_pct: Option<f64>,
    pub turnover: Decimal,
    pub market_cap: Option<Decimal>,
    pub volume_ratio: Option<f64>,
    pub share_volume: Decimal,
    pub session: MarketSessionKind,
    pub last_price_label: SmolStr,
    pub change_1d_label: SmolStr,
    pub extended_label: SmolStr,
    pub turnover_label: SmolStr,
    pub market_cap_label: SmolStr,
    pub rvol_label: SmolStr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TilePayload {
    Spot(SpotTileData),
    Perp(PerpTileData),
    Equity(EquityTileData),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatmapColorScale {
    MarketDelta,
    FundingApr,
    RelativeVolume,
}

impl HeatmapColorScale {
    pub const fn scale_kind(self) -> TreemapScaleKind {
        match self {
            Self::MarketDelta | Self::FundingApr => TreemapScaleKind::Diverging,
            Self::RelativeVolume => TreemapScaleKind::Sequential,
        }
    }

    pub fn color_resolver(self, theme: &Theme) -> TreemapColorResolver {
        let p = &theme.palette;
        let base = TreemapColorResolver::default_for_theme(theme);
        match self {
            Self::MarketDelta => base,
            Self::FundingApr => base.with_neutral(p.section_card).with_diverging(
                p.chart_series[0].lerp(p.warning, 0.25),
                p.chart_series[1].lerp(p.chart_series[3], 0.45),
            ),
            Self::RelativeVolume => base
                .with_neutral(p.section_card)
                .with_sequential(p.accent, p.chart_series[0]),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatmapTile {
    pub id: SmolStr,
    pub symbol: SmolStr,
    pub title: SmolStr,
    pub subtitle: SmolStr,
    pub detail: SmolStr,
    pub search_text: SmolStr,
    pub weight: f64,
    pub color: TreemapColorValue,
    pub primary_listing: ListingKey,
    pub group: Option<UsGroupId>,
    pub payload: TilePayload,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatmapGroupMeta {
    pub group_id: UsGroupId,
    pub title_key: &'static str,
    pub meta_label: SmolStr,
    pub color: TreemapColorValue,
    pub weight: f64,
    pub items_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeatmapSceneData {
    pub tiles: Arc<[HeatmapTile]>,
    pub groups: Arc<[HeatmapGroupMeta]>,
    pub breadth: MarketBreadth,
    pub color_scale: HeatmapColorScale,
    pub legend_min_label: SmolStr,
    pub legend_mid_label: SmolStr,
    pub legend_max_label: SmolStr,
}

impl Default for HeatmapSceneData {
    fn default() -> Self {
        Self::empty(HeatmapColorScale::MarketDelta)
    }
}

impl HeatmapSceneData {
    pub fn empty(color_scale: HeatmapColorScale) -> Self {
        let (min_l, mid_l, max_l) = match color_scale {
            HeatmapColorScale::MarketDelta => ("-10%", "0%", "+10%"),
            HeatmapColorScale::FundingApr => ("-50%", "0%", "+50%"),
            HeatmapColorScale::RelativeVolume => ("0x", "1.5x", "3x+"),
        };
        Self {
            tiles: Arc::from([]),
            groups: Arc::from([]),
            breadth: MarketBreadth::default(),
            color_scale,
            legend_min_label: SmolStr::new_static(min_l),
            legend_mid_label: SmolStr::new_static(mid_l),
            legend_max_label: SmolStr::new_static(max_l),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MarketHeatmapWarm {
    pub active_tab: MarketHeatmapTab,
    pub spot_venue_cache: AHashMap<VenueId, Arc<VenueSpotSnapshot>>,
    pub perp_venue_cache: AHashMap<VenueId, Arc<VenuePerpSnapshot>>,
    pub us_universe_cache: AHashMap<UsUniverseKind, Arc<UsUniverseSnapshot>>,
    pub spot_next_refresh_at_ms: Option<i64>,
    pub perp_next_refresh_at_ms: Option<i64>,
    pub us_next_refresh_at_ms: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct RouteTickerAnswer {
    pub listings: Vec<ListingInfo>,
    pub tickers: Vec<Ticker>,
}

#[derive(Clone, Debug)]
pub struct RoutePerpAnswer {
    pub listings: Vec<ListingInfo>,
    pub snapshots: Vec<PerpMarketSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotBuildOptions {
    pub tile_limit: usize,
    pub area_scale: AreaScaleMode,
    pub exclude_stablecoins: bool,
    pub exclude_majors: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerpBuildOptions {
    pub size_metric: PerpSizeMetric,
    pub color_metric: PerpColorMetric,
    pub tile_limit: usize,
    pub area_scale: AreaScaleMode,
    pub exclude_stablecoins: bool,
    pub exclude_majors: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EquityBuildOptions {
    pub universe: UsUniverseKind,
    pub size_metric: EquitySizeMetric,
    pub color_metric: EquityColorMetric,
    pub layout_mode: EquityLayoutMode,
    pub active_sector: Option<UsGroupId>,
    pub tile_limit: usize,
    pub area_scale: AreaScaleMode,
    pub session: MarketSessionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum MarketHeatmapError {
    #[error("market request failed: {0}")]
    Market(#[source] MarketError),
    #[error("combined notional overflow for {pair}")]
    NotionalOverflow { pair: SmolStr },
    #[error("listing {listing:?} has no base asset code")]
    AssetNotNamed { listing: ListingKey },
    #[error("route {route:?} returned {count} entries, exceeding limit {limit}")]
    TooManyTickers {
        route: VenueRoute,
        count: usize,
        limit: usize,
    },
    #[error("market heatmap request timed out after {seconds}s")]
    Timeout { seconds: u64 },
}

impl MarketHeatmapError {
    pub fn code(&self) -> SmolStr {
        match self {
            Self::Market(_) => SmolStr::new_static("market_heatmap.market"),
            Self::NotionalOverflow { .. } => {
                SmolStr::new_static("market_heatmap.notional_overflow")
            }
            Self::AssetNotNamed { .. } => SmolStr::new_static("market_heatmap.asset_not_named"),
            Self::TooManyTickers { .. } => SmolStr::new_static("market_heatmap.too_many_tickers"),
            Self::Timeout { .. } => SmolStr::new_static("market_heatmap.timeout"),
        }
    }

    pub const fn is_catalog_not_loaded(&self) -> bool {
        matches!(self, Self::Market(MarketError::VenueNotLoaded(_)))
    }

    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::Market(error) => localize_market_error(error, lang),
            Self::NotionalOverflow { .. } => lang.text("error.market_heatmap.notional_overflow"),
            Self::AssetNotNamed { .. } => lang.text("error.market_heatmap.asset_not_named"),
            Self::TooManyTickers {
                route,
                count,
                limit,
            } => t!(
                lang.translate(),
                "error.market_heatmap.too_many_tickers",
                route = route_display_label(route, lang),
                count = count,
                limit = limit,
            ),
            Self::Timeout { seconds } => t!(
                lang.translate(),
                "error.market_heatmap.timeout",
                seconds = seconds,
            ),
        }
    }
}

fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::VenueNotLoaded(_) => lang.text("instrument_selector.market_not_loaded"),
        MarketError::CredentialsRequired(venue) => {
            let market = venue_display_name(*venue, lang);
            lang.translate().format(key, &[("market", &market)])
        }
        MarketError::UnsupportedCapability(details) => {
            let route_label = route_display_label(&details.route, lang);
            let cap_label = format_smolstr!("{:?}", details.capability);
            lang.translate()
                .format(key, &[("capability", &cap_label), ("route", &route_label)])
        }
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } => lang.translate().format(key, &[("operation", reason)]),
        _ => lang.text(key),
    }
}

pub fn is_stablecoin_base(base: &str) -> bool {
    matches!(
        base,
        "USDT"
            | "USDC"
            | "FDUSD"
            | "USD"
            | "USD1"
            | "USDS"
            | "USDE"
            | "DAI"
            | "TUSD"
            | "PYUSD"
            | "RLUSD"
            | "USDP"
            | "BUSD"
            | "USDG"
            | "BFUSD"
            | "XUSD"
            | "U"
            | "EUR"
            | "EURI"
    )
}

pub fn is_major_base(base: &str) -> bool {
    matches!(base, "BTC" | "ETH")
}

pub fn reads_all_tickers(scope: &ScopeDescriptor) -> bool {
    scope.has_catalog && scope.capabilities.contains(CapabilityId::AllTickers)
}

pub fn is_canonical_perp_route(route: &VenueRoute) -> bool {
    matches!(
        (route.venue, route.scope.as_str()),
        (VenueId::Binance, BINANCE_USD_M_PERP)
            | (VenueId::Okx, OKX_SWAP)
            | (VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP)
    )
}

fn is_spot_readable_scope(snapshot: &CatalogSnapshot, scope: &ScopeDescriptor) -> bool {
    reads_all_tickers(scope)
        && snapshot
            .listings_for_route(&scope.route)
            .iter()
            .any(|info| info.kind() == InstrumentKind::Spot && !info.status.is_terminal())
}

fn is_perp_readable_scope(snapshot: &CatalogSnapshot, scope: &ScopeDescriptor) -> bool {
    scope.has_catalog
        && scope.capabilities.contains(CapabilityId::PerpSnapshots)
        && is_canonical_perp_route(&scope.route)
        && snapshot
            .listings_for_route(&scope.route)
            .iter()
            .any(|info| info.kind() == InstrumentKind::Perpetual && !info.status.is_terminal())
}

pub fn spot_readable_venues(snapshot: &CatalogSnapshot) -> Vec<VenueId> {
    supported_venues()
        .iter()
        .copied()
        .filter(|&venue| {
            snapshot
                .scopes()
                .iter()
                .any(|scope| scope.route.venue == venue && is_spot_readable_scope(snapshot, scope))
        })
        .collect()
}

pub fn spot_routes_of(snapshot: &CatalogSnapshot, venue: VenueId) -> Vec<VenueRoute> {
    snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.route.venue == venue && is_spot_readable_scope(snapshot, scope))
        .map(|scope| scope.route.clone())
        .collect()
}

pub fn perp_readable_venues(snapshot: &CatalogSnapshot) -> Vec<VenueId> {
    supported_venues()
        .iter()
        .copied()
        .filter(|&venue| {
            snapshot
                .scopes()
                .iter()
                .any(|scope| scope.route.venue == venue && is_perp_readable_scope(snapshot, scope))
        })
        .collect()
}

pub fn perp_routes_of(snapshot: &CatalogSnapshot, venue: VenueId) -> Vec<VenueRoute> {
    snapshot
        .scopes()
        .iter()
        .filter(|scope| scope.route.venue == venue && is_perp_readable_scope(snapshot, scope))
        .map(|scope| scope.route.clone())
        .collect()
}

pub fn is_us_equity_loaded(snapshot: &CatalogSnapshot) -> bool {
    let target = us_equity_route();
    snapshot.scopes().iter().any(|scope| {
        scope.route == target
            && scope
                .capabilities
                .contains(CapabilityId::BatchEquitySnapshots)
    })
}

pub const fn venue_brand_icon(venue: VenueId) -> IconName {
    match venue {
        VenueId::Binance => IconName::BrandBinance,
        VenueId::Okx => IconName::BrandOkx,
        VenueId::Hyperliquid => IconName::BrandHyperliquid,
        VenueId::Longbridge => IconName::BrandLongbridge,
        VenueId::Polymarket => IconName::BrandPolymarket,
        VenueId::Kalshi => IconName::BrandKalshi,
    }
}

pub fn venue_display_name(venue: VenueId, lang: &LanguageState) -> SmolStr {
    lang.text(venue.display_name_key())
}

pub fn route_display_label(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let venue = venue_display_name(route.venue, lang);
    let scope = match route.scope.as_str() {
        "spot" | "core-spot" => "Spot",
        "usd-m-perp" | "core-perp" => "Perp",
        "swap" => "Swap",
        "us" => "US",
        other => other,
    };
    format_smolstr!("{venue} · {scope}")
}

#[derive(Clone, Copy)]
enum QuoteKind {
    Usdt,
    Usdc,
}

impl QuoteKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Usdt => USDT_CODE,
            Self::Usdc => USDC_CODE,
        }
    }
}

#[derive(Clone, Copy)]
struct FreshTicker {
    base_idx: usize,
    quote: QuoteKind,
    monotonic_id: Option<i64>,
    notional: Decimal,
    last: Decimal,
    open: Decimal,
}

fn is_fresher_ticker(candidate: &FreshTicker, current: &FreshTicker) -> bool {
    (
        candidate.monotonic_id,
        candidate.notional,
        candidate.last,
        candidate.open,
    ) > (
        current.monotonic_id,
        current.notional,
        current.last,
        current.open,
    )
}

pub fn parse_venue_spot_snapshot(
    venue: VenueId,
    answers: Vec<RouteTickerAnswer>,
) -> Result<VenueSpotSnapshot, MarketHeatmapError> {
    let total_listings: usize = answers.iter().map(|a| a.listings.len()).sum();
    let total_tickers: usize = answers.iter().map(|a| a.tickers.len()).sum();

    let mut base_indices: AHashMap<&str, usize> = AHashMap::with_capacity(total_listings / 2);
    let mut entries: Vec<VenueSpotBaseStats> = Vec::with_capacity(total_listings / 2);
    let mut listing_lookup: AHashMap<&ListingKey, (usize, QuoteKind)> =
        AHashMap::with_capacity(total_listings);

    for answer in &answers {
        for info in &answer.listings {
            if info.kind() != InstrumentKind::Spot || info.status.is_terminal() {
                continue;
            }
            let quote = match info.quote() {
                USDT_CODE => QuoteKind::Usdt,
                USDC_CODE => QuoteKind::Usdc,
                _ => continue,
            };
            let base = info.base();
            if base.is_empty() {
                return Err(MarketHeatmapError::AssetNotNamed {
                    listing: info.key.clone(),
                });
            }
            let base_idx = match base_indices.get(base) {
                Some(&idx) => idx,
                None => {
                    let idx = entries.len();
                    base_indices.insert(base, idx);
                    entries.push(VenueSpotBaseStats {
                        base: SmolStr::new(base),
                        usdt_listing: None,
                        usdc_listing: None,
                        usdt_notional: Decimal::ZERO,
                        usdc_notional: Decimal::ZERO,
                        last_price: None,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                    });
                    idx
                }
            };
            match quote {
                QuoteKind::Usdt => {
                    if entries[base_idx].usdt_listing.is_none() {
                        entries[base_idx].usdt_listing = Some(info.key.clone());
                    }
                }
                QuoteKind::Usdc => {
                    if entries[base_idx].usdc_listing.is_none() {
                        entries[base_idx].usdc_listing = Some(info.key.clone());
                    }
                }
            }
            listing_lookup.insert(&info.key, (base_idx, quote));
        }
    }

    let mut fresh: AHashMap<&ListingKey, FreshTicker> =
        AHashMap::with_capacity(total_tickers.min(listing_lookup.len()));

    for answer in &answers {
        for ticker in &answer.tickers {
            let Some(&(base_idx, quote)) = listing_lookup.get(&ticker.listing) else {
                continue;
            };
            let Some(notional) = ticker.quote_volume else {
                continue;
            };
            if notional.is_sign_negative() {
                continue;
            }
            let cand = FreshTicker {
                base_idx,
                quote,
                monotonic_id: ticker.monotonic_id,
                notional,
                last: ticker.last,
                open: ticker.open,
            };
            match fresh.get_mut(&ticker.listing) {
                Some(cur) => {
                    if is_fresher_ticker(&cand, cur) {
                        *cur = cand;
                    }
                }
                None => {
                    fresh.insert(&ticker.listing, cand);
                }
            }
        }
    }

    let mut best_price_notional: Vec<(Decimal, bool)> = vec![(Decimal::ZERO, false); entries.len()];

    for item in fresh.values() {
        let entry = &mut entries[item.base_idx];
        match item.quote {
            QuoteKind::Usdt => {
                entry.usdt_notional =
                    entry
                        .usdt_notional
                        .checked_add(item.notional)
                        .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                            pair: format_smolstr!("{}/{}", entry.base, item.quote.as_str()),
                        })?;
            }
            QuoteKind::Usdc => {
                entry.usdc_notional =
                    entry
                        .usdc_notional
                        .checked_add(item.notional)
                        .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                            pair: format_smolstr!("{}/{}", entry.base, item.quote.as_str()),
                        })?;
            }
        }
        if item.last > Decimal::ZERO {
            let is_usdt = matches!(item.quote, QuoteKind::Usdt);
            let (cur_vol, cur_is_usdt) = best_price_notional[item.base_idx];
            if entry.last_price.is_none()
                || item.notional > cur_vol
                || (item.notional == cur_vol && is_usdt && !cur_is_usdt)
            {
                entry.last_price = Some(item.last);
                best_price_notional[item.base_idx] = (item.notional, is_usdt);
            }
        }
        if item.open > Decimal::ZERO && item.notional > Decimal::ZERO {
            let n_f = decimal_to_f64(item.notional);
            let open_f = decimal_to_f64(item.open);
            let last_f = decimal_to_f64(item.last);
            if n_f.is_finite() && open_f.is_finite() && open_f > 0.0 && last_f.is_finite() {
                let change_pct = ((last_f - open_f) / open_f) * 100.0;
                entry.weighted_change_num += n_f * change_pct;
                entry.weighted_change_den += n_f;
            }
        }
    }

    Ok(VenueSpotSnapshot {
        venue,
        entries: entries.into(),
    })
}

#[derive(Clone, Copy, Default)]
struct SpotVenueAccumSlot<'a> {
    usdt_listing: Option<&'a ListingKey>,
    usdc_listing: Option<&'a ListingKey>,
    usdt_notional: Decimal,
    usdc_notional: Decimal,
}

struct SpotBaseAccum<'a> {
    base: &'a str,
    slots: [SpotVenueAccumSlot<'a>; MAX_VENUE_SLOTS],
    total_notional: Decimal,
    weighted_change_num: f64,
    weighted_change_den: f64,
    best_last_price: Option<Decimal>,
    best_last_notional: Decimal,
}

fn compare_spot_accum(left: &SpotBaseAccum<'_>, right: &SpotBaseAccum<'_>) -> Ordering {
    right
        .total_notional
        .cmp(&left.total_notional)
        .then_with(|| left.base.cmp(right.base))
}

pub fn combine_spot_snapshots(
    selected_venues: &[VenueId],
    snapshots: &[Arc<VenueSpotSnapshot>],
    options: SpotBuildOptions,
) -> Result<HeatmapSceneData, MarketHeatmapError> {
    let mut unique_venues: SmallVec<[VenueId; MAX_VENUE_SLOTS]> = SmallVec::new();
    for &v in selected_venues {
        if !unique_venues.contains(&v) && unique_venues.len() < MAX_VENUE_SLOTS {
            unique_venues.push(v);
        }
    }
    let tile_limit = options.tile_limit.max(1);
    if unique_venues.is_empty() {
        return Ok(HeatmapSceneData::empty(HeatmapColorScale::MarketDelta));
    }

    let est_bases = snapshots.iter().map(|s| s.entries.len()).max().unwrap_or(0);
    let mut base_map: AHashMap<&str, usize> = AHashMap::with_capacity(est_bases);
    let mut accums: Vec<SpotBaseAccum<'_>> = Vec::with_capacity(est_bases);

    for snap in snapshots {
        let Some(slot_idx) = unique_venues.iter().position(|&v| v == snap.venue) else {
            continue;
        };
        for entry in snap.entries.iter() {
            let base_str = entry.base.as_str();
            if options.exclude_stablecoins && is_stablecoin_base(base_str) {
                continue;
            }
            if options.exclude_majors && is_major_base(base_str) {
                continue;
            }
            let accum_idx = match base_map.get(base_str) {
                Some(&idx) => idx,
                None => {
                    let idx = accums.len();
                    base_map.insert(base_str, idx);
                    accums.push(SpotBaseAccum {
                        base: base_str,
                        slots: [SpotVenueAccumSlot::default(); MAX_VENUE_SLOTS],
                        total_notional: Decimal::ZERO,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                        best_last_price: None,
                        best_last_notional: Decimal::ZERO,
                    });
                    idx
                }
            };
            let accum = &mut accums[accum_idx];
            let slot = &mut accum.slots[slot_idx];
            if slot.usdt_listing.is_none() {
                slot.usdt_listing = entry.usdt_listing.as_ref();
            }
            if slot.usdc_listing.is_none() {
                slot.usdc_listing = entry.usdc_listing.as_ref();
            }
            let mut entry_sub = Decimal::ZERO;
            if !entry.usdt_notional.is_zero() {
                slot.usdt_notional = slot
                    .usdt_notional
                    .checked_add(entry.usdt_notional)
                    .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                        pair: format_smolstr!("{base_str}/{USDT_CODE}"),
                    })?;
                entry_sub = entry_sub.checked_add(entry.usdt_notional).ok_or_else(|| {
                    MarketHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    }
                })?;
                accum.total_notional = accum
                    .total_notional
                    .checked_add(entry.usdt_notional)
                    .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    })?;
            }
            if !entry.usdc_notional.is_zero() {
                slot.usdc_notional = slot
                    .usdc_notional
                    .checked_add(entry.usdc_notional)
                    .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                        pair: format_smolstr!("{base_str}/{USDC_CODE}"),
                    })?;
                entry_sub = entry_sub.checked_add(entry.usdc_notional).ok_or_else(|| {
                    MarketHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    }
                })?;
                accum.total_notional = accum
                    .total_notional
                    .checked_add(entry.usdc_notional)
                    .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                        pair: SmolStr::new(base_str),
                    })?;
            }
            if let Some(lp) = entry.last_price
                && (accum.best_last_price.is_none() || entry_sub > accum.best_last_notional)
            {
                accum.best_last_price = Some(lp);
                accum.best_last_notional = entry_sub;
            }
            accum.weighted_change_num += entry.weighted_change_num;
            accum.weighted_change_den += entry.weighted_change_den;
        }
    }

    accums.retain(|a| !a.total_notional.is_zero());
    if accums.is_empty() {
        return Ok(HeatmapSceneData::empty(HeatmapColorScale::MarketDelta));
    }

    if accums.len() > tile_limit {
        accums.select_nth_unstable_by(tile_limit, compare_spot_accum);
        accums.truncate(tile_limit);
    }
    accums.sort_unstable_by(compare_spot_accum);

    let max_notional = accums
        .first()
        .map(|a| decimal_to_f64(a.total_notional))
        .unwrap_or(0.0);

    let mut breadth = MarketBreadth::default();
    let mut tiles = Vec::with_capacity(accums.len());

    for accum in accums {
        let raw_weight = if max_notional.is_finite() && max_notional > 0.0 {
            (decimal_to_f64(accum.total_notional) / max_notional).max(1e-9)
        } else {
            1.0
        };
        let weight = options.area_scale.transform_weight(raw_weight).max(1e-9);
        let change_24h_pct = if accum.weighted_change_den > 0.0 {
            let v = accum.weighted_change_num / accum.weighted_change_den;
            v.is_finite().then_some(v)
        } else {
            None
        };
        breadth.record_delta(change_24h_pct);

        let mut venues: SmallVec<[SpotVenueBreakdown; MAX_VENUE_SLOTS]> =
            SmallVec::with_capacity(unique_venues.len());
        let mut primary_listing: Option<ListingKey> = None;

        for (slot_idx, &venue) in unique_venues.iter().enumerate() {
            let slot = &accum.slots[slot_idx];
            let usdt_notional = slot.usdt_listing.is_some().then_some(slot.usdt_notional);
            let usdc_notional = slot.usdc_listing.is_some().then_some(slot.usdc_notional);
            let subtotal = slot
                .usdt_notional
                .checked_add(slot.usdc_notional)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(accum.base),
                })?;
            venues.push(SpotVenueBreakdown {
                venue,
                usdt_listing: slot.usdt_listing.cloned(),
                usdc_listing: slot.usdc_listing.cloned(),
                usdt_notional,
                usdc_notional,
                subtotal,
                usdt_label: usdt_notional.map(format_integer_grouped),
                usdc_label: usdc_notional.map(format_integer_grouped),
            });
        }
        venues.sort_unstable_by(|left, right| {
            right
                .subtotal
                .cmp(&left.subtotal)
                .then_with(|| left.venue.cmp(&right.venue))
        });

        for vb in &venues {
            let chosen = match (&vb.usdt_listing, &vb.usdc_listing) {
                (Some(u), Some(c)) => {
                    if vb.usdc_notional.unwrap_or(Decimal::ZERO)
                        > vb.usdt_notional.unwrap_or(Decimal::ZERO)
                    {
                        Some(c)
                    } else {
                        Some(u)
                    }
                }
                (Some(u), None) => Some(u),
                (None, Some(c)) => Some(c),
                (None, None) => None,
            };
            if let Some(key) = chosen {
                primary_listing = Some(key.clone());
                break;
            }
        }

        let Some(primary_listing) = primary_listing else {
            continue;
        };

        let color = change_24h_pct.map_or(TreemapColorValue::Neutral, |pct| {
            TreemapColorValue::diverging(pct, SPOT_CHANGE_CLAMP_PCT)
        });
        let base_label = SmolStr::new(accum.base);
        let notional_label = format_usd_compact(accum.total_notional);
        let change_label = format_signed_pct(change_24h_pct);
        let last_price_label = accum
            .best_last_price
            .map_or_else(|| SmolStr::new_static("--"), format_price_usd);

        tiles.push(HeatmapTile {
            id: base_label.clone(),
            symbol: base_label.clone(),
            title: base_label.clone(),
            subtitle: change_label.clone(),
            detail: notional_label.clone(),
            search_text: SmolStr::new(accum.base.to_ascii_lowercase()),
            weight,
            color,
            primary_listing,
            group: None,
            payload: TilePayload::Spot(SpotTileData {
                base: base_label,
                total_notional: accum.total_notional,
                change_24h_pct,
                last_price: accum.best_last_price,
                notional_label,
                change_label,
                last_price_label,
                venues,
            }),
        });
    }

    Ok(HeatmapSceneData {
        tiles: tiles.into(),
        groups: Arc::from([]),
        breadth,
        color_scale: HeatmapColorScale::MarketDelta,
        legend_min_label: SmolStr::new_static("-10%"),
        legend_mid_label: SmolStr::new_static("0%"),
        legend_max_label: SmolStr::new_static("+10%"),
    })
}

pub fn funding_apr_from_rate(rate: Decimal, interval_hours: Option<u8>) -> Option<f64> {
    let rate_f = decimal_to_f64(rate);
    if !rate_f.is_finite() {
        return None;
    }
    let hours = f64::from(interval_hours.filter(|&h| h > 0).unwrap_or(8));
    let apr = rate_f * (24.0 / hours) * 365.0 * 100.0;
    apr.is_finite().then_some(apr)
}

pub fn parse_venue_perp_snapshot(
    venue: VenueId,
    answers: Vec<RoutePerpAnswer>,
) -> Result<VenuePerpSnapshot, MarketHeatmapError> {
    let total_listings: usize = answers.iter().map(|a| a.listings.len()).sum();
    let mut base_indices: AHashMap<&str, usize> = AHashMap::with_capacity(total_listings);
    let mut entries: Vec<VenuePerpBaseStats> = Vec::with_capacity(total_listings);
    let mut listing_lookup: AHashMap<&ListingKey, (usize, bool)> =
        AHashMap::with_capacity(total_listings);

    for answer in &answers {
        for info in &answer.listings {
            if info.kind() != InstrumentKind::Perpetual || info.status.is_terminal() {
                continue;
            }
            let quote = info.quote();
            let is_usdt = match quote {
                USDT_CODE => true,
                USDC_CODE | "USD" => false,
                _ => continue,
            };
            let base = info.base();
            if base.is_empty() {
                return Err(MarketHeatmapError::AssetNotNamed {
                    listing: info.key.clone(),
                });
            }
            let base_idx = match base_indices.get(base) {
                Some(&idx) => idx,
                None => {
                    let idx = entries.len();
                    base_indices.insert(base, idx);
                    entries.push(VenuePerpBaseStats {
                        base: SmolStr::new(base),
                        primary_listing: info.key.clone(),
                        quote_volume: Decimal::ZERO,
                        open_interest_notional: Decimal::ZERO,
                        mark_price: None,
                        last_price: Decimal::ZERO,
                        funding_rate: None,
                        funding_interval_hours: None,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                        weighted_funding_apr_num: 0.0,
                        weighted_funding_apr_den: 0.0,
                    });
                    idx
                }
            };
            listing_lookup.insert(&info.key, (base_idx, is_usdt));
        }
    }

    let mut best_primary_score: Vec<(Decimal, bool)> = vec![(Decimal::ZERO, false); entries.len()];

    for answer in &answers {
        for snap in &answer.snapshots {
            let Some(&(base_idx, is_usdt)) = listing_lookup.get(&snap.listing) else {
                continue;
            };
            let entry = &mut entries[base_idx];

            let qvol = snap
                .quote_volume
                .filter(|v| !v.is_sign_negative())
                .unwrap_or(Decimal::ZERO);
            let oi_usd = snap
                .open_interest_notional
                .filter(|v| !v.is_sign_negative())
                .or_else(|| {
                    let oi = snap.open_interest.filter(|v| !v.is_sign_negative())?;
                    let px = snap.mark_price.unwrap_or(snap.last);
                    if px > Decimal::ZERO {
                        oi.checked_mul(px)
                    } else {
                        None
                    }
                })
                .unwrap_or(Decimal::ZERO);

            entry.quote_volume = entry.quote_volume.checked_add(qvol).ok_or_else(|| {
                MarketHeatmapError::NotionalOverflow {
                    pair: entry.base.clone(),
                }
            })?;
            entry.open_interest_notional = entry
                .open_interest_notional
                .checked_add(oi_usd)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: entry.base.clone(),
                })?;

            let score = qvol.max(oi_usd);
            let (cur_score, cur_is_usdt) = best_primary_score[base_idx];
            if score > cur_score
                || (score == cur_score && is_usdt && !cur_is_usdt)
                || entry.last_price.is_zero()
            {
                best_primary_score[base_idx] = (score, is_usdt);
                entry.primary_listing = snap.listing.clone();
                if snap.last > Decimal::ZERO {
                    entry.last_price = snap.last;
                }
                if snap.mark_price.is_some_and(|p| p > Decimal::ZERO) {
                    entry.mark_price = snap.mark_price;
                }
                if snap.funding_rate.is_some() {
                    entry.funding_rate = snap.funding_rate;
                    entry.funding_interval_hours = snap.funding_interval_hours;
                }
            }

            let weight_f = decimal_to_f64(qvol.max(oi_usd));
            if snap.open > Decimal::ZERO && snap.last > Decimal::ZERO && weight_f > 0.0 {
                let open_f = decimal_to_f64(snap.open);
                let last_f = decimal_to_f64(snap.last);
                if open_f.is_finite() && open_f > 0.0 && last_f.is_finite() {
                    let change_pct = ((last_f - open_f) / open_f) * 100.0;
                    entry.weighted_change_num += weight_f * change_pct;
                    entry.weighted_change_den += weight_f;
                }
            }

            if let Some(rate) = snap.funding_rate
                && let Some(apr) = funding_apr_from_rate(rate, snap.funding_interval_hours)
            {
                let fw = if oi_usd > Decimal::ZERO {
                    decimal_to_f64(oi_usd)
                } else if qvol > Decimal::ZERO {
                    decimal_to_f64(qvol)
                } else {
                    1.0
                };
                if fw.is_finite() && fw > 0.0 {
                    entry.weighted_funding_apr_num += fw * apr;
                    entry.weighted_funding_apr_den += fw;
                }
            }
        }
    }

    Ok(VenuePerpSnapshot {
        venue,
        entries: entries.into(),
    })
}

#[derive(Clone, Copy, Default)]
struct PerpVenueAccumSlot<'a> {
    listing: Option<&'a ListingKey>,
    volume_24h: Decimal,
    oi_notional: Decimal,
    mark_price: Option<Decimal>,
    funding_rate: Option<Decimal>,
    funding_interval_hours: Option<u8>,
    funding_apr_num: f64,
    funding_apr_den: f64,
    listed: bool,
}

struct PerpBaseAccum<'a> {
    base: &'a str,
    slots: [PerpVenueAccumSlot<'a>; MAX_VENUE_SLOTS],
    total_volume_24h: Decimal,
    total_oi_notional: Decimal,
    weighted_change_num: f64,
    weighted_change_den: f64,
    weighted_funding_apr_num: f64,
    weighted_funding_apr_den: f64,
    best_mark_price: Option<Decimal>,
    best_mark_weight: Decimal,
}

impl PerpBaseAccum<'_> {
    fn rank_metric(&self, size_metric: PerpSizeMetric) -> Decimal {
        match size_metric {
            PerpSizeMetric::Volume24h => self.total_volume_24h,
            PerpSizeMetric::OpenInterest => self.total_oi_notional,
        }
    }
}

fn compare_perp_accum(
    left: &PerpBaseAccum<'_>,
    right: &PerpBaseAccum<'_>,
    size_metric: PerpSizeMetric,
) -> Ordering {
    right
        .rank_metric(size_metric)
        .cmp(&left.rank_metric(size_metric))
        .then_with(|| left.base.cmp(right.base))
}

pub fn combine_perp_snapshots(
    selected_venues: &[VenueId],
    snapshots: &[Arc<VenuePerpSnapshot>],
    options: PerpBuildOptions,
) -> Result<HeatmapSceneData, MarketHeatmapError> {
    let color_scale = match options.color_metric {
        PerpColorMetric::Change24h => HeatmapColorScale::MarketDelta,
        PerpColorMetric::FundingApr => HeatmapColorScale::FundingApr,
    };
    let mut unique_venues: SmallVec<[VenueId; MAX_VENUE_SLOTS]> = SmallVec::new();
    for &v in selected_venues {
        if !unique_venues.contains(&v) && unique_venues.len() < MAX_VENUE_SLOTS {
            unique_venues.push(v);
        }
    }
    let tile_limit = options.tile_limit.max(1);
    if unique_venues.is_empty() {
        return Ok(HeatmapSceneData::empty(color_scale));
    }

    let est_bases = snapshots.iter().map(|s| s.entries.len()).max().unwrap_or(0);
    let mut base_map: AHashMap<&str, usize> = AHashMap::with_capacity(est_bases);
    let mut accums: Vec<PerpBaseAccum<'_>> = Vec::with_capacity(est_bases);

    for snap in snapshots {
        let Some(slot_idx) = unique_venues.iter().position(|&v| v == snap.venue) else {
            continue;
        };
        for entry in snap.entries.iter() {
            let base_str = entry.base.as_str();
            if options.exclude_stablecoins && is_stablecoin_base(base_str) {
                continue;
            }
            if options.exclude_majors && is_major_base(base_str) {
                continue;
            }
            let accum_idx = match base_map.get(base_str) {
                Some(&idx) => idx,
                None => {
                    let idx = accums.len();
                    base_map.insert(base_str, idx);
                    accums.push(PerpBaseAccum {
                        base: base_str,
                        slots: [PerpVenueAccumSlot::default(); MAX_VENUE_SLOTS],
                        total_volume_24h: Decimal::ZERO,
                        total_oi_notional: Decimal::ZERO,
                        weighted_change_num: 0.0,
                        weighted_change_den: 0.0,
                        weighted_funding_apr_num: 0.0,
                        weighted_funding_apr_den: 0.0,
                        best_mark_price: None,
                        best_mark_weight: Decimal::ZERO,
                    });
                    idx
                }
            };
            let accum = &mut accums[accum_idx];
            let slot = &mut accum.slots[slot_idx];
            slot.listed = true;
            if slot.listing.is_none() {
                slot.listing = Some(&entry.primary_listing);
            }
            slot.volume_24h = slot
                .volume_24h
                .checked_add(entry.quote_volume)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(base_str),
                })?;
            slot.oi_notional = slot
                .oi_notional
                .checked_add(entry.open_interest_notional)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(base_str),
                })?;
            if slot.mark_price.is_none() {
                slot.mark_price = entry
                    .mark_price
                    .or_else(|| (entry.last_price > Decimal::ZERO).then_some(entry.last_price));
            }
            if slot.funding_rate.is_none() {
                slot.funding_rate = entry.funding_rate;
                slot.funding_interval_hours = entry.funding_interval_hours;
            }
            slot.funding_apr_num += entry.weighted_funding_apr_num;
            slot.funding_apr_den += entry.weighted_funding_apr_den;

            accum.total_volume_24h = accum
                .total_volume_24h
                .checked_add(entry.quote_volume)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(base_str),
                })?;
            accum.total_oi_notional = accum
                .total_oi_notional
                .checked_add(entry.open_interest_notional)
                .ok_or_else(|| MarketHeatmapError::NotionalOverflow {
                    pair: SmolStr::new(base_str),
                })?;
            accum.weighted_change_num += entry.weighted_change_num;
            accum.weighted_change_den += entry.weighted_change_den;
            accum.weighted_funding_apr_num += entry.weighted_funding_apr_num;
            accum.weighted_funding_apr_den += entry.weighted_funding_apr_den;

            let entry_metric = match options.size_metric {
                PerpSizeMetric::Volume24h => entry.quote_volume,
                PerpSizeMetric::OpenInterest => entry.open_interest_notional,
            };
            let mark = entry
                .mark_price
                .or_else(|| (entry.last_price > Decimal::ZERO).then_some(entry.last_price));
            if let Some(mp) = mark
                && (accum.best_mark_price.is_none() || entry_metric > accum.best_mark_weight)
            {
                accum.best_mark_price = Some(mp);
                accum.best_mark_weight = entry_metric;
            }
        }
    }

    accums.retain(|a| a.rank_metric(options.size_metric) > Decimal::ZERO);
    if accums.is_empty() {
        return Ok(HeatmapSceneData::empty(color_scale));
    }

    let sz_metric = options.size_metric;
    if accums.len() > tile_limit {
        accums.select_nth_unstable_by(tile_limit, |l, r| compare_perp_accum(l, r, sz_metric));
        accums.truncate(tile_limit);
    }
    accums.sort_unstable_by(|l, r| compare_perp_accum(l, r, sz_metric));

    let max_metric = accums
        .first()
        .map(|a| decimal_to_f64(a.rank_metric(sz_metric)))
        .unwrap_or(0.0);

    let mut breadth = MarketBreadth::default();
    let mut tiles = Vec::with_capacity(accums.len());

    for accum in accums {
        let metric_val = accum.rank_metric(sz_metric);
        let raw_weight = if max_metric.is_finite() && max_metric > 0.0 {
            (decimal_to_f64(metric_val) / max_metric).max(1e-9)
        } else {
            1.0
        };
        let weight = options.area_scale.transform_weight(raw_weight).max(1e-9);
        let change_24h_pct = if accum.weighted_change_den > 0.0 {
            let v = accum.weighted_change_num / accum.weighted_change_den;
            v.is_finite().then_some(v)
        } else {
            None
        };
        let funding_apr_pct = if accum.weighted_funding_apr_den > 0.0 {
            let v = accum.weighted_funding_apr_num / accum.weighted_funding_apr_den;
            v.is_finite().then_some(v)
        } else {
            None
        };
        breadth.record_delta(change_24h_pct);

        let mut venues: SmallVec<[PerpVenueBreakdown; MAX_VENUE_SLOTS]> =
            SmallVec::with_capacity(unique_venues.len());
        for (slot_idx, &venue) in unique_venues.iter().enumerate() {
            let slot = &accum.slots[slot_idx];
            let slot_apr = if slot.funding_apr_den > 0.0 {
                let v = slot.funding_apr_num / slot.funding_apr_den;
                v.is_finite().then_some(v)
            } else {
                slot.funding_rate
                    .and_then(|r| funding_apr_from_rate(r, slot.funding_interval_hours))
            };
            let vol_oi_label = slot.listed.then(|| {
                format_smolstr!(
                    "{} / {}",
                    format_usd_compact(slot.volume_24h),
                    format_usd_compact(slot.oi_notional),
                )
            });
            let funding_label = slot.listed.then(|| {
                format_funding_detail(slot.funding_rate, slot.funding_interval_hours, slot_apr)
            });
            venues.push(PerpVenueBreakdown {
                venue,
                listing: slot.listing.cloned(),
                volume_24h: slot.listed.then_some(slot.volume_24h),
                open_interest_notional: slot.listed.then_some(slot.oi_notional),
                mark_price: slot.mark_price,
                funding_rate: slot.funding_rate,
                funding_interval_hours: slot.funding_interval_hours,
                funding_apr_pct: slot_apr,
                vol_oi_label,
                funding_label,
            });
        }

        venues.sort_unstable_by(|left, right| {
            let lm = match sz_metric {
                PerpSizeMetric::Volume24h => left.volume_24h.unwrap_or(Decimal::ZERO),
                PerpSizeMetric::OpenInterest => {
                    left.open_interest_notional.unwrap_or(Decimal::ZERO)
                }
            };
            let rm = match sz_metric {
                PerpSizeMetric::Volume24h => right.volume_24h.unwrap_or(Decimal::ZERO),
                PerpSizeMetric::OpenInterest => {
                    right.open_interest_notional.unwrap_or(Decimal::ZERO)
                }
            };
            rm.cmp(&lm).then_with(|| left.venue.cmp(&right.venue))
        });

        let Some(primary_listing) = venues.iter().find_map(|vb| vb.listing.clone()) else {
            continue;
        };

        let volume_label = format_usd_compact(accum.total_volume_24h);
        let oi_label = format_usd_compact(accum.total_oi_notional);
        let change_label = format_signed_pct(change_24h_pct);
        let funding_apr_label = format_funding_apr(funding_apr_pct);
        let mark_price_label = accum
            .best_mark_price
            .map_or_else(|| SmolStr::new_static("--"), format_price_usd);

        let (color, subtitle) = match options.color_metric {
            PerpColorMetric::Change24h => (
                change_24h_pct.map_or(TreemapColorValue::Neutral, |pct| {
                    TreemapColorValue::diverging(pct, PERP_CHANGE_CLAMP_PCT)
                }),
                change_label.clone(),
            ),
            PerpColorMetric::FundingApr => (
                funding_apr_pct.map_or(TreemapColorValue::Neutral, |apr| {
                    TreemapColorValue::diverging(apr, PERP_FUNDING_CLAMP_APR_PCT)
                }),
                funding_apr_label.clone(),
            ),
        };
        let detail = match sz_metric {
            PerpSizeMetric::Volume24h => volume_label.clone(),
            PerpSizeMetric::OpenInterest => oi_label.clone(),
        };

        let base_label = SmolStr::new(accum.base);
        tiles.push(HeatmapTile {
            id: base_label.clone(),
            symbol: base_label.clone(),
            title: base_label.clone(),
            subtitle,
            detail,
            search_text: SmolStr::new(accum.base.to_ascii_lowercase()),
            weight,
            color,
            primary_listing,
            group: None,
            payload: TilePayload::Perp(PerpTileData {
                base: base_label,
                total_volume_24h: accum.total_volume_24h,
                total_oi_notional: accum.total_oi_notional,
                change_24h_pct,
                funding_apr_pct,
                mark_price: accum.best_mark_price,
                volume_label,
                oi_label,
                change_label,
                funding_apr_label,
                mark_price_label,
                venues,
            }),
        });
    }

    let (min_l, mid_l, max_l) = match options.color_metric {
        PerpColorMetric::Change24h => ("-10%", "0%", "+10%"),
        PerpColorMetric::FundingApr => ("-50%", "0%", "+50%"),
    };

    Ok(HeatmapSceneData {
        tiles: tiles.into(),
        groups: Arc::from([]),
        breadth,
        color_scale,
        legend_min_label: SmolStr::new_static(min_l),
        legend_mid_label: SmolStr::new_static(mid_l),
        legend_max_label: SmolStr::new_static(max_l),
    })
}

fn select_extended_quote(
    snap: &EquitySnapshot,
    session: MarketSessionKind,
) -> Option<&ExtendedHoursQuote> {
    match session {
        MarketSessionKind::Pre => snap
            .pre_market
            .as_deref()
            .or(snap.overnight.as_deref())
            .or(snap.post_market.as_deref()),
        MarketSessionKind::Post => snap
            .post_market
            .as_deref()
            .or(snap.overnight.as_deref())
            .or(snap.pre_market.as_deref()),
        MarketSessionKind::Overnight => snap
            .overnight
            .as_deref()
            .or(snap.post_market.as_deref())
            .or(snap.pre_market.as_deref()),
        MarketSessionKind::Open | MarketSessionKind::Closed | MarketSessionKind::Lunch => [
            snap.pre_market.as_deref(),
            snap.post_market.as_deref(),
            snap.overnight.as_deref(),
        ]
        .into_iter()
        .flatten()
        .max_by_key(|q| q.timestamp),
    }
}

fn compute_extended_change_pct(snap: &EquitySnapshot, session: MarketSessionKind) -> Option<f64> {
    let ext = select_extended_quote(snap, session)?;
    if ext.last <= Decimal::ZERO {
        return None;
    }
    let ref_price = ext
        .prev_close
        .filter(|&p| p > Decimal::ZERO)
        .or_else(|| (snap.last > Decimal::ZERO).then_some(snap.last))
        .or_else(|| snap.prev_close.filter(|&p| p > Decimal::ZERO))?;
    let last_f = decimal_to_f64(ext.last);
    let ref_f = decimal_to_f64(ref_price);
    if !(last_f.is_finite() && ref_f.is_finite() && ref_f > 0.0) {
        return None;
    }
    let pct = ((last_f - ref_f) / ref_f) * 100.0;
    pct.is_finite().then_some(pct)
}

fn compute_regular_change_pct(snap: &EquitySnapshot) -> Option<f64> {
    if let Some(frac) = snap.change_pct {
        let pct = decimal_to_f64(frac) * 100.0;
        if pct.is_finite() {
            return Some(pct);
        }
    }
    let prev = snap.prev_close.filter(|&p| p > Decimal::ZERO)?;
    if snap.last <= Decimal::ZERO {
        return None;
    }
    let last_f = decimal_to_f64(snap.last);
    let prev_f = decimal_to_f64(prev);
    if !(last_f.is_finite() && prev_f.is_finite() && prev_f > 0.0) {
        return None;
    }
    let pct = ((last_f - prev_f) / prev_f) * 100.0;
    pct.is_finite().then_some(pct)
}

fn equity_turnover(snap: &EquitySnapshot) -> Decimal {
    if let Some(t) = snap.turnover.filter(|&v| v > Decimal::ZERO) {
        return t;
    }
    if snap.last > Decimal::ZERO && snap.volume > Decimal::ZERO {
        snap.last.checked_mul(snap.volume).unwrap_or(Decimal::ZERO)
    } else {
        Decimal::ZERO
    }
}

struct RankedEquity {
    symbol: &'static str,
    name: &'static str,
    group: UsGroupId,
    listing: ListingKey,
    rank_value: Decimal,
    turnover: Decimal,
    market_cap: Option<Decimal>,
    last_price: Decimal,
    share_volume: Decimal,
    change_1d_pct: Option<f64>,
    extended_pct: Option<f64>,
    volume_ratio: Option<f64>,
    color_metric_val: Option<f64>,
}

pub fn build_equity_scene(
    snapshots: &[EquitySnapshot],
    options: EquityBuildOptions,
) -> HeatmapSceneData {
    let color_scale = match options.color_metric {
        EquityColorMetric::Change1d | EquityColorMetric::ExtendedHours => {
            HeatmapColorScale::MarketDelta
        }
        EquityColorMetric::RelativeVolume => HeatmapColorScale::RelativeVolume,
    };
    let tile_limit = options.tile_limit.max(1);
    if snapshots.is_empty() {
        return HeatmapSceneData::empty(color_scale);
    }

    let any_has_mcap = options.size_metric == EquitySizeMetric::MarketCap
        && snapshots
            .iter()
            .any(|s| s.market_cap.is_some_and(|m| m > Decimal::ZERO));

    let mut ranked: Vec<RankedEquity> = Vec::with_capacity(snapshots.len());
    for snap in snapshots {
        let base_sym = snap
            .listing
            .symbol
            .split_once('/')
            .map_or(snap.listing.symbol.as_str(), |(b, _)| b);
        let Some(constituent) = find_constituent(options.universe, base_sym) else {
            continue;
        };
        if let Some(filter_group) = options.active_sector
            && constituent.group != filter_group
        {
            continue;
        }
        let turnover = equity_turnover(snap);
        let market_cap = snap.market_cap.filter(|&v| v > Decimal::ZERO);
        let rank_value = match options.size_metric {
            EquitySizeMetric::Turnover => turnover,
            EquitySizeMetric::MarketCap => {
                if any_has_mcap {
                    market_cap.unwrap_or(Decimal::ZERO)
                } else {
                    turnover
                }
            }
        };
        if rank_value <= Decimal::ZERO {
            continue;
        }
        let change_1d_pct = compute_regular_change_pct(snap);
        let extended_pct = compute_extended_change_pct(snap, options.session);
        let volume_ratio = snap
            .volume_ratio
            .filter(|v| !v.is_sign_negative())
            .map(decimal_to_f64)
            .filter(|v| v.is_finite());

        let color_metric_val = match options.color_metric {
            EquityColorMetric::Change1d => change_1d_pct,
            EquityColorMetric::ExtendedHours => extended_pct,
            EquityColorMetric::RelativeVolume => volume_ratio,
        };

        ranked.push(RankedEquity {
            symbol: constituent.symbol,
            name: constituent.name,
            group: constituent.group,
            listing: snap.listing.clone(),
            rank_value,
            turnover,
            market_cap,
            last_price: snap.last,
            share_volume: snap.volume,
            change_1d_pct,
            extended_pct,
            volume_ratio,
            color_metric_val,
        });
    }

    if ranked.is_empty() {
        return HeatmapSceneData::empty(color_scale);
    }

    let cmp_ranked = |l: &RankedEquity, r: &RankedEquity| {
        r.rank_value
            .cmp(&l.rank_value)
            .then_with(|| l.symbol.cmp(r.symbol))
    };
    if ranked.len() > tile_limit {
        ranked.select_nth_unstable_by(tile_limit, cmp_ranked);
        ranked.truncate(tile_limit);
    }
    ranked.sort_unstable_by(cmp_ranked);

    let max_val = ranked
        .first()
        .map(|r| decimal_to_f64(r.rank_value))
        .unwrap_or(0.0);

    let mut breadth = MarketBreadth::default();
    let mut prepared: Vec<(HeatmapTile, Option<f64>)> = Vec::with_capacity(ranked.len());

    for item in ranked {
        let raw_weight = if max_val.is_finite() && max_val > 0.0 {
            (decimal_to_f64(item.rank_value) / max_val).max(1e-9)
        } else {
            1.0
        };
        let weight = options.area_scale.transform_weight(raw_weight).max(1e-9);

        let breadth_delta = match options.color_metric {
            EquityColorMetric::ExtendedHours => item.extended_pct.or(item.change_1d_pct),
            EquityColorMetric::Change1d | EquityColorMetric::RelativeVolume => item.change_1d_pct,
        };
        breadth.record_delta(breadth_delta);

        let change_1d_label = format_signed_pct(item.change_1d_pct);
        let extended_label = format_signed_pct(item.extended_pct);
        let turnover_label = format_usd_compact(item.turnover);
        let market_cap_label = item
            .market_cap
            .map_or_else(|| SmolStr::new_static("--"), format_usd_compact);
        let rvol_label = format_rvol(item.volume_ratio);
        let last_price_label = if item.last_price > Decimal::ZERO {
            format_price_usd(item.last_price)
        } else {
            SmolStr::new_static("--")
        };

        let (color, subtitle) = match options.color_metric {
            EquityColorMetric::Change1d => (
                item.change_1d_pct
                    .map_or(TreemapColorValue::Neutral, |pct| {
                        TreemapColorValue::diverging(pct, EQUITY_CHANGE_CLAMP_PCT)
                    }),
                change_1d_label.clone(),
            ),
            EquityColorMetric::ExtendedHours => (
                item.extended_pct.map_or(TreemapColorValue::Neutral, |pct| {
                    TreemapColorValue::diverging(pct, EQUITY_CHANGE_CLAMP_PCT)
                }),
                extended_label.clone(),
            ),
            EquityColorMetric::RelativeVolume => (
                item.volume_ratio.map_or(TreemapColorValue::Neutral, |rv| {
                    TreemapColorValue::sequential(rv, EQUITY_RVOL_CLAMP)
                }),
                rvol_label.clone(),
            ),
        };
        let detail = match options.size_metric {
            EquitySizeMetric::Turnover => turnover_label.clone(),
            EquitySizeMetric::MarketCap => {
                if item.market_cap.is_some() {
                    market_cap_label.clone()
                } else {
                    turnover_label.clone()
                }
            }
        };

        let sym = SmolStr::new_static(item.symbol);
        let search_text = SmolStr::new(format!(
            "{} {}",
            item.symbol.to_ascii_lowercase(),
            item.name.to_ascii_lowercase()
        ));

        let tile = HeatmapTile {
            id: sym.clone(),
            symbol: sym.clone(),
            title: sym.clone(),
            subtitle,
            detail,
            search_text,
            weight,
            color,
            primary_listing: item.listing,
            group: Some(item.group),
            payload: TilePayload::Equity(EquityTileData {
                symbol: sym,
                company_name: SmolStr::new_static(item.name),
                group: item.group,
                last_price: item.last_price,
                change_1d_pct: item.change_1d_pct,
                extended_pct: item.extended_pct,
                turnover: item.turnover,
                market_cap: item.market_cap,
                volume_ratio: item.volume_ratio,
                share_volume: item.share_volume,
                session: options.session,
                last_price_label,
                change_1d_label,
                extended_label,
                turnover_label,
                market_cap_label,
                rvol_label,
            }),
        };
        prepared.push((tile, item.color_metric_val));
    }

    let (min_l, mid_l, max_l) = match options.color_metric {
        EquityColorMetric::Change1d | EquityColorMetric::ExtendedHours => ("-3%", "0%", "+3%"),
        EquityColorMetric::RelativeVolume => ("0x", "1.5x", "3x+"),
    };

    if options.layout_mode == EquityLayoutMode::Sector && options.active_sector.is_none() {
        let mut by_group: AHashMap<UsGroupId, Vec<(HeatmapTile, Option<f64>)>> =
            AHashMap::with_capacity(17);
        for pair in prepared {
            if let Some(gid) = pair.0.group {
                by_group.entry(gid).or_default().push(pair);
            }
        }

        let mut group_entries: Vec<(UsGroupId, f64, Option<f64>, Vec<HeatmapTile>)> =
            Vec::with_capacity(by_group.len());
        for (gid, mut items) in by_group {
            items.sort_unstable_by(|a, b| {
                b.0.weight
                    .total_cmp(&a.0.weight)
                    .then_with(|| a.0.symbol.cmp(&b.0.symbol))
            });
            let mut sum_w = 0.0;
            let mut metric_num = 0.0;
            let mut metric_den = 0.0;
            let mut group_tiles = Vec::with_capacity(items.len());
            for (tile, m_val) in items {
                sum_w += tile.weight;
                if let Some(v) = m_val
                    && v.is_finite()
                {
                    metric_num += tile.weight * v;
                    metric_den += tile.weight;
                }
                group_tiles.push(tile);
            }
            let avg_metric = (metric_den > 0.0).then_some(metric_num / metric_den);
            group_entries.push((gid, sum_w, avg_metric, group_tiles));
        }

        group_entries.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut flat_tiles = Vec::with_capacity(
            group_entries
                .iter()
                .map(|(_, _, _, t)| t.len())
                .sum::<usize>(),
        );
        let mut groups = Vec::with_capacity(group_entries.len());

        for (gid, sum_w, avg_metric, group_tiles) in group_entries {
            let start = flat_tiles.len();
            flat_tiles.extend(group_tiles);
            let end = flat_tiles.len();
            let (g_color, meta_label) = match options.color_metric {
                EquityColorMetric::Change1d | EquityColorMetric::ExtendedHours => (
                    avg_metric.map_or(TreemapColorValue::Neutral, |pct| {
                        TreemapColorValue::diverging(pct, EQUITY_CHANGE_CLAMP_PCT)
                    }),
                    format_signed_pct(avg_metric),
                ),
                EquityColorMetric::RelativeVolume => (
                    avg_metric.map_or(TreemapColorValue::Neutral, |rv| {
                        TreemapColorValue::sequential(rv, EQUITY_RVOL_CLAMP)
                    }),
                    format_rvol(avg_metric),
                ),
            };
            groups.push(HeatmapGroupMeta {
                group_id: gid,
                title_key: gid.i18n_key(),
                meta_label,
                color: g_color,
                weight: sum_w,
                items_range: start..end,
            });
        }

        return HeatmapSceneData {
            tiles: flat_tiles.into(),
            groups: groups.into(),
            breadth,
            color_scale,
            legend_min_label: SmolStr::new_static(min_l),
            legend_mid_label: SmolStr::new_static(mid_l),
            legend_max_label: SmolStr::new_static(max_l),
        };
    }

    let tiles: Vec<HeatmapTile> = prepared.into_iter().map(|(t, _)| t).collect();
    HeatmapSceneData {
        tiles: tiles.into(),
        groups: Arc::from([]),
        breadth,
        color_scale,
        legend_min_label: SmolStr::new_static(min_l),
        legend_mid_label: SmolStr::new_static(mid_l),
        legend_max_label: SmolStr::new_static(max_l),
    }
}

pub fn matches_search_query(tile: &HeatmapTile, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return false;
    }
    tile.search_text.contains(query_lower)
}

fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

pub fn format_integer_grouped(value: Decimal) -> SmolStr {
    let rounded = value.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    let divisor = 10_i128.checked_pow(rounded.scale()).unwrap_or(1);
    let integer = rounded.mantissa() / divisor;
    if integer == 0 {
        return SmolStr::new_static("0");
    }
    let neg = integer < 0;
    let mut n = integer.unsigned_abs();
    let mut buf = [0u8; 48];
    let mut pos = buf.len();
    let mut digits = 0usize;
    while n > 0 {
        if digits > 0 && digits.is_multiple_of(3) {
            pos -= 1;
            buf[pos] = b',';
        }
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        digits += 1;
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    let slice = std::str::from_utf8(&buf[pos..]).unwrap_or("0");
    SmolStr::new(slice)
}

pub fn format_compact_notional(value: Decimal) -> SmolStr {
    let abs = value.abs();
    let mut unit_index = DISPLAY_UNITS
        .iter()
        .position(|&(multiplier, _)| abs >= Decimal::from(multiplier))
        .unwrap_or(DISPLAY_UNITS.len() - 1);

    let thousand = Decimal::from(1_000u32);
    let hundred = Decimal::from(100u32);
    let ten = Decimal::from(10u32);

    loop {
        let (multiplier, suffix) = DISPLAY_UNITS[unit_index];
        let scaled = abs / Decimal::from(multiplier);
        let whole = scaled.trunc();
        let decimals = if whole >= hundred {
            0
        } else if whole >= ten {
            1
        } else {
            2
        };
        let rounded_text = format_decimal_places(scaled, decimals);
        if unit_index > 0
            && parse_decimal(rounded_text.as_str()).is_some_and(|rounded| rounded >= thousand)
        {
            unit_index -= 1;
            continue;
        }
        let cleaned = match rounded_text.split_once('.') {
            Some((int_part, frac_part)) => {
                let trimmed = frac_part.trim_end_matches('0');
                if trimmed.is_empty() {
                    int_part
                } else {
                    let keep = int_part.len() + 1 + trimmed.len();
                    &rounded_text[..keep]
                }
            }
            None => rounded_text.as_str(),
        };
        return format_smolstr!("{cleaned}{suffix}");
    }
}

pub fn format_usd_compact(value: Decimal) -> SmolStr {
    let compact = format_compact_notional(value);
    format_smolstr!("${compact}")
}

pub fn format_price_usd(value: Decimal) -> SmolStr {
    let abs = value.abs();
    let decimals = if abs >= Decimal::from(1u32) {
        2
    } else if abs >= Decimal::new(1, 2) {
        4
    } else {
        6
    };
    let formatted = format_decimal_places(value, decimals);
    format_smolstr!("${formatted}")
}

pub fn format_signed_pct(pct: Option<f64>) -> SmolStr {
    let Some(v) = pct.filter(|x| x.is_finite()) else {
        return SmolStr::new_static("--");
    };
    if v.abs() < 0.005 {
        return SmolStr::new_static("0.00%");
    }
    if v > 0.0 {
        format_smolstr!("+{v:.2}%")
    } else {
        format_smolstr!("{v:.2}%")
    }
}

pub fn format_funding_apr(apr: Option<f64>) -> SmolStr {
    let Some(v) = apr.filter(|x| x.is_finite()) else {
        return SmolStr::new_static("--");
    };
    if v.abs() < 0.05 {
        return SmolStr::new_static("0.0% APR");
    }
    if v > 0.0 {
        format_smolstr!("+{v:.1}% APR")
    } else {
        format_smolstr!("{v:.1}% APR")
    }
}

pub fn format_funding_detail(
    rate: Option<Decimal>,
    interval_hours: Option<u8>,
    apr_pct: Option<f64>,
) -> SmolStr {
    let hours = interval_hours.filter(|&h| h > 0).unwrap_or(8);
    match rate {
        Some(r) => {
            let pct = decimal_to_f64(r) * 100.0;
            if !pct.is_finite() {
                return SmolStr::new_static("--");
            }
            let rate_part = if pct > 0.0 {
                format_smolstr!("+{pct:.4}%/{hours}h")
            } else {
                format_smolstr!("{pct:.4}%/{hours}h")
            };
            match apr_pct.filter(|a| a.is_finite()) {
                Some(a) if a > 0.0 => format_smolstr!("{rate_part} (+{a:.1}%)"),
                Some(a) => format_smolstr!("{rate_part} ({a:.1}%)"),
                None => rate_part,
            }
        }
        None => apr_pct.filter(|a| a.is_finite()).map_or_else(
            || SmolStr::new_static("--"),
            |a| format_funding_apr(Some(a)),
        ),
    }
}

pub fn format_rvol(rvol: Option<f64>) -> SmolStr {
    let Some(v) = rvol.filter(|x| x.is_finite() && *x >= 0.0) else {
        return SmolStr::new_static("--");
    };
    format_smolstr!("{v:.2}x")
}

pub fn format_countdown(remaining_ms: i64) -> SmolStr {
    let total_secs = (remaining_ms.max(0) as u64).div_ceil(1_000);
    if total_secs >= 3600 {
        let total_mins = total_secs.div_ceil(60);
        let hours = total_mins / 60;
        let minutes = total_mins % 60;
        format_smolstr!("{hours}h{minutes:02}m")
    } else if total_secs > 60 {
        let minutes = total_secs.div_ceil(60);
        format_smolstr!("{minutes}m")
    } else {
        format_smolstr!("{total_secs}s")
    }
}

pub fn unix_millis_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}
