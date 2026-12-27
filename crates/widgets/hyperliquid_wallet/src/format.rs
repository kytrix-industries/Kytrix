use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use data_core::{
    address::EvmAddress,
    decimal::{Decimal, format_decimal_places},
    error::LocalizedError as _,
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{CatalogSnapshot, InstrumentKind, ListingKey, QuantityKind},
    market::PositionSide,
    ports::CatalogReader,
    venue::{CapabilityId, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::{color::Color, theme::TerminalPalette};
use widget::services::LanguageState;

use crate::config::ExplorerProvider;

pub const PRIVACY_MASK: &str = "••••";
pub const LIQ_DANGER_THRESHOLD_PCT: f64 = 5.0;
pub const LIQ_WARNING_THRESHOLD_PCT: f64 = 15.0;
pub const DEFAULT_STABLE_ASSETS: [&str; 4] = ["USDC", "USDT", "USDH", "USDE"];

pub fn is_default_stable_asset(asset: &str) -> bool {
    DEFAULT_STABLE_ASSETS.contains(&asset)
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WalletError {
    #[error("route catalog mismatch for {route:?}")]
    RouteMismatch { route: VenueRoute },
    #[error("listing missing from catalog for {route:?}")]
    ListingMissing {
        route: VenueRoute,
        listing: Box<ListingKey>,
    },
    #[error("wallet data codec error during {operation}")]
    Codec { operation: &'static str },
    #[error("dex read failed for {route:?}: {source}")]
    DexRead {
        route: VenueRoute,
        source: MarketError,
    },
    #[error("subscription buffer full during {operation} (capacity {capacity})")]
    SubscriptionBufferFull {
        operation: &'static str,
        capacity: usize,
    },
    #[error("wallet subscription closed")]
    SubscriptionClosed,
    #[error("wallet stream closed")]
    StreamClosed,
    #[error("{0}")]
    Market(MarketError),
}

impl WalletError {
    pub fn localize(&self, lang: &LanguageState) -> SmolStr {
        let translate = lang.translate();
        let market = lang.text("venue.hyperliquid");
        match self {
            Self::RouteMismatch { route } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_route_mismatch",
                market = market,
                route = route_label(route, lang)
            ),
            Self::ListingMissing { route, .. } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_listing_missing",
                market = market,
                route = route_label(route, lang)
            ),
            Self::Codec { operation } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_codec",
                market = market,
                operation = operation
            ),
            Self::DexRead { route, source } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_dex_read",
                market = market,
                dex = route_label(route, lang),
                cause = localize_market_error(source, lang)
            ),
            Self::SubscriptionBufferFull {
                operation,
                capacity,
            } => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_buffer_full",
                market = market,
                operation = operation,
                capacity = capacity
            ),
            Self::SubscriptionClosed => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_subscription_closed",
                market = market
            ),
            Self::StreamClosed => i18n::t!(
                translate,
                "widget.hyperliquid_wallet.error_stream_closed",
                market = market
            ),
            Self::Market(err) => localize_market_error(err, lang),
        }
    }
}

pub fn localize_market_error(error: &MarketError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    match error {
        MarketError::Network { reason, .. } => lang.translate().format(key, &[("cause", reason)]),
        MarketError::Protocol { reason } | MarketError::InvalidRequest { reason } => {
            lang.translate().format(key, &[("operation", reason)])
        }
        _ => lang.text(key),
    }
}

pub fn route_label(route: &VenueRoute, lang: &LanguageState) -> SmolStr {
    let venue = lang.text(route.venue.display_name_key());
    format_smolstr!("{venue} · {}", route.scope.as_str())
}

pub fn hyperliquid_wallet_routes(catalog: &dyn CatalogReader) -> Vec<VenueRoute> {
    let snapshot = catalog.snapshot();
    let mut routes: Vec<VenueRoute> = snapshot
        .scopes()
        .iter()
        .filter(|scope| {
            scope.route.venue == VenueId::Hyperliquid
                && scope.has_catalog
                && scope.capabilities.contains(CapabilityId::Wallet)
        })
        .map(|scope| scope.route.clone())
        .collect();
    routes.sort_unstable();
    routes
}

#[derive(Clone, Debug, Default)]
pub struct WalletRouteKinds {
    spot: Vec<VenueRoute>,
    perpetual: Vec<VenueRoute>,
}

impl WalletRouteKinds {
    pub fn of(snapshot: &CatalogSnapshot, routes: &[VenueRoute]) -> Self {
        let mut kinds = Self::default();
        for route in routes {
            let is_spot = snapshot
                .listings_for_route(route)
                .iter()
                .any(|listing| listing.kind() == InstrumentKind::Spot);
            if is_spot {
                kinds.spot.push(route.clone());
            } else {
                kinds.perpetual.push(route.clone());
            }
        }
        kinds
    }

    pub fn spot(&self) -> &[VenueRoute] {
        &self.spot
    }

    pub fn perpetual(&self) -> &[VenueRoute] {
        &self.perpetual
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListingTerms {
    price_tick: Decimal,
    qty_step: Decimal,
    base: SmolStr,
    quote: SmolStr,
    kind: InstrumentKind,
    quantity_kind: QuantityKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayPrecision {
    listings: Arc<AHashMap<ListingKey, ListingTerms>>,
    assets: Arc<AHashMap<SmolStr, Decimal>>,
    quote_assets: Arc<[SmolStr]>,
    pairs: Arc<AHashMap<(SmolStr, SmolStr), ListingKey>>,
    stable_assets: Arc<AHashSet<SmolStr>>,
    amount_tick: Decimal,
}

impl Default for DisplayPrecision {
    fn default() -> Self {
        Self::money_only()
    }
}

impl DisplayPrecision {
    pub fn from_snapshot(
        snapshot: &CatalogSnapshot,
        routes: &[VenueRoute],
    ) -> Result<Self, WalletError> {
        let cap = snapshot.listings().len();
        let mut listings: AHashMap<ListingKey, ListingTerms> = AHashMap::with_capacity(cap);
        let mut assets: AHashMap<SmolStr, Decimal> = AHashMap::with_capacity(cap);
        let mut quote_assets: Vec<SmolStr> = Vec::with_capacity(cap);
        let mut pairs: AHashMap<(SmolStr, SmolStr), ListingKey> = AHashMap::with_capacity(cap);
        let mut stable_assets: AHashSet<SmolStr> =
            AHashSet::with_capacity(cap + DEFAULT_STABLE_ASSETS.len());
        for stable in DEFAULT_STABLE_ASSETS {
            stable_assets.insert(SmolStr::new_static(stable));
        }

        for route in routes {
            for info in snapshot.listings_for_route(route) {
                if &info.key.route != route {
                    return Err(WalletError::RouteMismatch {
                        route: route.clone(),
                    });
                }
                let qty_tick = info.qty_step();
                let base = SmolStr::new(info.base());
                let quote = SmolStr::new(info.quote());
                let kind = info.kind();
                listings.insert(
                    info.key.clone(),
                    ListingTerms {
                        price_tick: info.price_tick(),
                        qty_step: qty_tick,
                        base: base.clone(),
                        quote: quote.clone(),
                        kind,
                        quantity_kind: info.quantity_kind,
                    },
                );
                match kind {
                    InstrumentKind::Spot => {
                        assets
                            .entry(base.clone())
                            .and_modify(|existing| *existing = (*existing).min(qty_tick))
                            .or_insert(qty_tick);
                        stable_assets.insert(quote.clone());
                        pairs.insert((base, quote.clone()), info.key.clone());
                        if !quote_assets.contains(&quote) {
                            quote_assets.push(quote);
                        }
                    }
                    InstrumentKind::Perpetual | InstrumentKind::Future | InstrumentKind::Option => {
                        stable_assets.insert(quote);
                    }
                    InstrumentKind::Outcome => {}
                }
            }
        }

        Ok(Self {
            listings: Arc::new(listings),
            assets: Arc::new(assets),
            quote_assets: quote_assets.into(),
            pairs: Arc::new(pairs),
            stable_assets: Arc::new(stable_assets),
            amount_tick: money_tick(),
        })
    }

    pub fn money_only() -> Self {
        let mut stable_assets = AHashSet::with_capacity(DEFAULT_STABLE_ASSETS.len());
        for stable in DEFAULT_STABLE_ASSETS {
            stable_assets.insert(SmolStr::new_static(stable));
        }
        Self {
            listings: Arc::new(AHashMap::new()),
            assets: Arc::new(AHashMap::new()),
            quote_assets: Arc::from(Vec::new()),
            pairs: Arc::new(AHashMap::new()),
            stable_assets: Arc::new(stable_assets),
            amount_tick: money_tick(),
        }
    }

    pub fn asset_label(&self, asset: &str, lang: &LanguageState) -> SmolStr {
        if asset.is_empty() {
            lang.text("error.display.unknown_asset")
        } else {
            SmolStr::new(asset)
        }
    }

    pub fn listing_label(&self, listing: &ListingKey) -> SmolStr {
        listing.symbol.clone()
    }

    pub fn listing_base_asset(&self, listing: &ListingKey) -> Option<&str> {
        self.listings.get(listing).map(|t| t.base.as_str())
    }

    pub fn listing_quote_label(&self, listing: &ListingKey, lang: &LanguageState) -> SmolStr {
        self.listings
            .get(listing)
            .map(|t| t.quote.clone())
            .unwrap_or_else(|| lang.text("error.display.unknown_asset"))
    }

    pub fn listing_collateral_label(&self, listing: &ListingKey) -> SmolStr {
        match self.listings.get(listing) {
            Some(terms) => terms.quote.clone(),
            None => SmolStr::new_static("-"),
        }
    }

    pub fn listing_kind(&self, listing: &ListingKey) -> InstrumentKind {
        self.listings
            .get(listing)
            .map(|t| t.kind)
            .unwrap_or(InstrumentKind::Spot)
    }

    pub fn listing_quantity_unit_label(&self, listing: &ListingKey) -> Option<SmolStr> {
        let terms = self.listings.get(listing)?;
        match terms.quantity_kind {
            QuantityKind::BaseUnits => Some(terms.base.clone()),
            QuantityKind::QuoteNotional | QuantityKind::OutcomeShares => None,
            QuantityKind::Contracts => Some(SmolStr::new_static("contracts")),
        }
    }

    pub fn listing_price_tick(&self, listing: &ListingKey) -> Option<Decimal> {
        self.listings.get(listing).map(|t| t.price_tick)
    }

    pub fn listing_qty_step(&self, listing: &ListingKey) -> Option<Decimal> {
        self.listings.get(listing).map(|t| t.qty_step)
    }

    pub fn is_stable_asset(&self, asset: &str) -> bool {
        self.stable_assets.contains(asset)
    }

    pub fn has_spot_asset(&self, asset: &str) -> bool {
        self.assets.contains_key(asset) || self.stable_assets.contains(asset)
    }

    pub fn quote_assets(&self) -> &[SmolStr] {
        &self.quote_assets
    }

    pub fn pair_listing(&self, base: &str, quote: &str) -> Option<&ListingKey> {
        self.pairs.get(&(SmolStr::new(base), SmolStr::new(quote)))
    }

    pub fn quote_priority(&self, asset: &str) -> Option<usize> {
        self.quote_assets
            .iter()
            .position(|quote| quote.as_str() == asset)
    }

    pub fn format_asset_quantity(&self, asset: &str, value: Decimal) -> SmolStr {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.assets.get(asset).copied().unwrap_or(Decimal::ZERO)
        };
        format_decimal_with_tick(value, tick)
    }

    pub fn format_asset_price(&self, asset: &str, value: Decimal) -> SmolStr {
        let tick = if self.stable_assets.contains(asset) {
            self.amount_tick
        } else {
            self.assets.get(asset).copied().unwrap_or(Decimal::ZERO)
        };
        format_decimal_with_tick(value, tick)
    }

    pub fn format_money(&self, value: Decimal) -> SmolStr {
        format_decimal_with_tick(value, self.amount_tick)
    }

    pub fn format_money_profit(&self, value: Decimal) -> SmolStr {
        if value.is_zero() {
            return SmolStr::new_static("$0.00");
        }
        let abs_formatted = format_decimal_with_tick(value.abs(), self.amount_tick);
        if value > Decimal::ZERO {
            format_smolstr!("+${abs_formatted}")
        } else {
            format_smolstr!("-${abs_formatted}")
        }
    }

    pub fn format_listing_price(&self, listing: &ListingKey, value: Decimal) -> SmolStr {
        let tick = self
            .listings
            .get(listing)
            .map_or(Decimal::ZERO, |t| t.price_tick);
        format_decimal_with_tick(value, tick)
    }

    pub fn format_listing_quantity(&self, listing: &ListingKey, value: Decimal) -> SmolStr {
        let tick = self
            .listings
            .get(listing)
            .map_or(Decimal::ZERO, |t| t.qty_step);
        format_decimal_with_tick(value, tick)
    }
}

const fn money_tick() -> Decimal {
    Decimal::from_parts(1, 0, 0, false, 2)
}

pub fn decimal_to_f64(value: Decimal) -> f64 {
    f64::try_from(value).unwrap_or(0.0)
}

fn format_decimal_with_tick(value: Decimal, tick: Decimal) -> SmolStr {
    if tick <= Decimal::ZERO {
        return format_grouped_decimal(format_smolstr!("{}", value.normalize()).as_str());
    }
    let norm = tick.normalize();
    let places = norm.scale();
    let snapped = if norm.mantissa() == 1 {
        value
    } else {
        value
            .checked_div(tick)
            .and_then(|q| q.round().checked_mul(tick))
            .unwrap_or(value)
    };
    format_grouped_decimal(format_decimal_places(snapped, places).as_str())
}

pub fn format_grouped_decimal(value: &str) -> SmolStr {
    let (sign, unsigned) = value
        .strip_prefix('-')
        .map_or(("", value), |rest| ("-", rest));
    let (integer, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(int_part, frac)| (int_part, Some(frac)));
    let mut formatted = String::with_capacity(value.len() + integer.len() / 3);
    formatted.push_str(sign);
    for (idx, ch) in integer.chars().enumerate() {
        if idx > 0 && (integer.len() - idx).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(ch);
    }
    if let Some(frac) = fraction {
        formatted.push('.');
        formatted.push_str(frac);
    }
    SmolStr::new(formatted)
}

pub fn format_truncated_address(address: EvmAddress) -> SmolStr {
    let hex = address.to_hex();
    let s = hex.as_str();
    if s.len() <= 12 {
        return hex;
    }
    format_smolstr!("{}…{}", &s[..6], &s[s.len() - 4..])
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PrivacyMask;

impl PrivacyMask {
    pub fn mask_text(privacy_mode: bool, value: SmolStr) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            value
        }
    }

    pub fn mask_address(privacy_mode: bool, address: EvmAddress) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_truncated_address(address)
        }
    }

    pub fn wallet_label(alias: &str, address: EvmAddress, privacy_mode: bool) -> SmolStr {
        let trimmed = alias.trim();
        if !trimmed.is_empty() {
            SmolStr::new(trimmed)
        } else {
            Self::mask_address(privacy_mode, address)
        }
    }

    pub fn usd(value: Decimal, privacy_mode: bool) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_usd(value)
        }
    }

    pub fn signed_usd(value: Decimal, privacy_mode: bool) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_usd(value)
        }
    }

    pub fn compact_usd(value: Decimal, privacy_mode: bool) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_compact_usd(decimal_to_f64(value))
        }
    }

    pub fn signed_compact_usd(value: Decimal, privacy_mode: bool) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_signed_compact_usd(decimal_to_f64(value))
        }
    }

    pub fn asset_quantity(
        precision: &DisplayPrecision,
        asset: &str,
        value: Decimal,
        privacy_mode: bool,
    ) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            precision.format_asset_quantity(asset, value)
        }
    }

    pub fn listing_quantity(
        precision: &DisplayPrecision,
        listing: &ListingKey,
        value: Decimal,
        privacy_mode: bool,
    ) -> SmolStr {
        if privacy_mode {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            precision.format_listing_quantity(listing, value)
        }
    }
}

pub fn format_usd(value: Decimal) -> SmolStr {
    let abs = format_decimal_with_tick(value.abs(), money_tick());
    if value.is_sign_negative() && !value.is_zero() {
        format_smolstr!("-${abs}")
    } else {
        format_smolstr!("${abs}")
    }
}

pub fn format_signed_usd(value: Decimal) -> SmolStr {
    if value.is_zero() {
        return SmolStr::new_static("$0.00");
    }
    let abs = format_decimal_with_tick(value.abs(), money_tick());
    if value > Decimal::ZERO {
        format_smolstr!("+${abs}")
    } else {
        format_smolstr!("-${abs}")
    }
}

pub fn format_compact_usd(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    if abs >= 1_000_000_000.0 {
        format_smolstr!("{sign}${:.2}B", abs / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format_smolstr!("{sign}${:.2}M", abs / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format_smolstr!("{sign}${:.2}K", abs / 1_000.0)
    } else {
        format_smolstr!("{sign}${:.2}", abs)
    }
}

pub fn format_signed_compact_usd(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    if value.abs() < 1e-9 {
        return SmolStr::new_static("$0.00");
    }
    let prefix = if value > 0.0 { "+" } else { "-" };
    let abs = value.abs();
    if abs >= 1_000_000_000.0 {
        format_smolstr!("{prefix}${:.2}B", abs / 1_000_000_000.0)
    } else if abs >= 1_000_000.0 {
        format_smolstr!("{prefix}${:.2}M", abs / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format_smolstr!("{prefix}${:.2}K", abs / 1_000.0)
    } else {
        format_smolstr!("{prefix}${:.2}", abs)
    }
}

pub fn format_compact_count(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let abs = value.abs();
    if abs >= 1_000_000.0 {
        format_smolstr!("{:.1}M", value / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format_smolstr!("{:.1}K", value / 1_000.0)
    } else {
        format_smolstr!("{:.0}", value.round())
    }
}

pub fn format_pct(pct: f64) -> SmolStr {
    if !pct.is_finite() {
        return SmolStr::new_static("--");
    }
    format_smolstr!("{pct:.2}%")
}

pub fn format_signed_pct(pct: f64) -> SmolStr {
    if !pct.is_finite() {
        return SmolStr::new_static("--");
    }
    if pct.abs() < 0.005 {
        return SmolStr::new_static("0.00%");
    }
    if pct > 0.0 {
        format_smolstr!("+{pct:.2}%")
    } else {
        format_smolstr!("{pct:.2}%")
    }
}

pub fn format_leverage(leverage: f64) -> SmolStr {
    if !leverage.is_finite() || leverage < 0.0 {
        return SmolStr::new_static("--");
    }
    format_smolstr!("{leverage:.2}x")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiqRiskTier {
    Safe,
    Warning,
    Danger,
}

pub fn liq_distance_pct(side: PositionSide, mark: Decimal, liq: Decimal) -> Option<f64> {
    if mark <= Decimal::ZERO || liq <= Decimal::ZERO {
        return None;
    }
    let m = decimal_to_f64(mark);
    let l = decimal_to_f64(liq);
    if !m.is_finite() || m <= 0.0 || !l.is_finite() {
        return None;
    }
    let raw = match side {
        PositionSide::Long => ((m - l) / m) * 100.0,
        PositionSide::Short => ((l - m) / m) * 100.0,
    };
    Some(raw.max(0.0))
}

pub fn liq_risk_tier(distance_pct: f64) -> LiqRiskTier {
    if !distance_pct.is_finite() || distance_pct < LIQ_DANGER_THRESHOLD_PCT {
        LiqRiskTier::Danger
    } else if distance_pct < LIQ_WARNING_THRESHOLD_PCT {
        LiqRiskTier::Warning
    } else {
        LiqRiskTier::Safe
    }
}

pub const fn liq_risk_color(tier: LiqRiskTier, palette: &TerminalPalette) -> Color {
    match tier {
        LiqRiskTier::Danger => palette.danger,
        LiqRiskTier::Warning => palette.warning,
        LiqRiskTier::Safe => palette.text_secondary,
    }
}

pub fn format_liq_distance(
    distance_pct: Option<f64>,
    palette: &TerminalPalette,
) -> (SmolStr, Color) {
    match distance_pct {
        Some(pct) if pct.is_finite() => {
            let clamped = pct.max(0.0);
            let tier = liq_risk_tier(clamped);
            (format_pct(clamped), liq_risk_color(tier, palette))
        }
        _ => (SmolStr::new_static("-"), palette.text_muted),
    }
}

pub fn format_vault_lockup(
    locked_until: Option<UnixMillis>,
    now_ms: i64,
    lang: &LanguageState,
) -> SmolStr {
    let Some(until) = locked_until else {
        return lang.text("widget.hyperliquid_wallet.vault_unlocked");
    };
    let rem_ms = until.as_i64().saturating_sub(now_ms);
    if rem_ms <= 0 {
        return lang.text("widget.hyperliquid_wallet.vault_unlocked");
    }
    let total_mins = (rem_ms + 59_999) / 60_000;
    let total_hours = total_mins / 60;
    let days = total_hours / 24;
    let hours = total_hours % 24;
    let minutes = total_mins % 60;
    let tr = lang.translate();
    if days > 0 {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.vault_lock_days",
            days = days,
            hours = hours
        )
    } else if total_hours > 0 {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.vault_lock_hours",
            hours = total_hours,
            minutes = minutes
        )
    } else {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.vault_lock_minutes",
            minutes = total_mins.max(1)
        )
    }
}

pub fn explorer_address_url(provider: ExplorerProvider, address: EvmAddress) -> SmolStr {
    let hex = address.to_hex();
    match provider {
        ExplorerProvider::Hyperliquid => {
            format_smolstr!("https://app.hyperliquid.xyz/explorer/address/{hex}")
        }
        ExplorerProvider::HypurrScan => format_smolstr!("https://hypurrscan.io/address/{hex}"),
    }
}

pub fn explorer_tx_url(provider: ExplorerProvider, tx_hash: &str) -> SmolStr {
    let clean = tx_hash.trim();
    match provider {
        ExplorerProvider::Hyperliquid => {
            format_smolstr!("https://app.hyperliquid.xyz/explorer/tx/{clean}")
        }
        ExplorerProvider::HypurrScan => format_smolstr!("https://hypurrscan.io/tx/{clean}"),
    }
}

pub fn format_absolute_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

pub fn format_clock_time(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| format_smolstr!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second()),
        )
}

pub fn format_axis_time(timestamp_ms: i64, zone: UtcOffset, span_ms: i64) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                if span_ms > 48 * 3_600_000 {
                    format_smolstr!("{:02}-{:02}", u8::from(dt.month()), dt.day())
                } else {
                    format_smolstr!("{:02}:{:02}", dt.hour(), dt.minute())
                }
            },
        )
}

pub fn format_day_label(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .map(|dt| dt.to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day()
                )
            },
        )
}

pub fn format_relative_age(timestamp_ms: i64, now_ms: i64, lang: &LanguageState) -> SmolStr {
    let diff_secs = (now_ms.saturating_sub(timestamp_ms).max(0)) / 1_000;
    let tr = lang.translate();
    if diff_secs < 60 {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.age_seconds",
            value = diff_secs
        )
    } else if diff_secs < 3_600 {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.age_minutes",
            value = diff_secs / 60
        )
    } else if diff_secs < 86_400 {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.age_hours",
            value = diff_secs / 3_600
        )
    } else {
        i18n::t!(
            tr,
            "widget.hyperliquid_wallet.age_days",
            value = diff_secs / 86_400
        )
    }
}
