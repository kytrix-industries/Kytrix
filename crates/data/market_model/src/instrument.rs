use std::ops::Range;

use ahash::AHashMap;
use data_core::{decimal::Decimal, time::is_valid_ymd};
use serde::{Deserialize, Deserializer, Serialize, de};
use smol_str::{SmolStr, format_smolstr};

use crate::venue::{CapabilityId, CapabilitySet, ScopeDescriptor, VenueId, VenueRoute};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentKind {
    Spot,
    Perpetual,
    Future,
    Option,
    Outcome,
}

impl InstrumentKind {
    pub const fn is_derivative(self) -> bool {
        matches!(self, Self::Perpetual | Self::Future | Self::Option)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContractDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl ContractDate {
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if year >= 1 && is_valid_ymd(year as i32, month, day) {
            Some(Self { year, month, day })
        } else {
            None
        }
    }

    pub fn format_yymmdd(self) -> SmolStr {
        let yy = (self.year % 100) as u8;
        let buf = [
            b'0' + (yy / 10),
            b'0' + (yy % 10),
            b'0' + (self.month / 10),
            b'0' + (self.month % 10),
            b'0' + (self.day / 10),
            b'0' + (self.day % 10),
        ];
        SmolStr::new_inline(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OptionKind {
    Call,
    Put,
}

impl OptionKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Call => "C",
            Self::Put => "P",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Instrument {
    Spot {
        base: SmolStr,
        quote: SmolStr,
        disambiguator: Option<SmolStr>,
    },
    Perpetual {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
    },
    Future {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
        expiry: ContractDate,
    },
    Option {
        base: SmolStr,
        quote: SmolStr,
        settle: SmolStr,
        expiry: ContractDate,
        strike: Decimal,
        option_kind: OptionKind,
    },
    Outcome {
        title: SmolStr,
        side: SmolStr,
        quote: SmolStr,
        disambiguator: Option<SmolStr>,
    },
}

impl Instrument {
    pub const fn kind(&self) -> InstrumentKind {
        match self {
            Self::Spot { .. } => InstrumentKind::Spot,
            Self::Perpetual { .. } => InstrumentKind::Perpetual,
            Self::Future { .. } => InstrumentKind::Future,
            Self::Option { .. } => InstrumentKind::Option,
            Self::Outcome { .. } => InstrumentKind::Outcome,
        }
    }

    pub fn base(&self) -> &str {
        match self {
            Self::Spot { base, .. }
            | Self::Perpetual { base, .. }
            | Self::Future { base, .. }
            | Self::Option { base, .. } => base.as_str(),
            Self::Outcome { side, .. } => side.as_str(),
        }
    }

    pub fn quote(&self) -> &str {
        match self {
            Self::Spot { quote, .. }
            | Self::Perpetual { quote, .. }
            | Self::Future { quote, .. }
            | Self::Option { quote, .. }
            | Self::Outcome { quote, .. } => quote.as_str(),
        }
    }

    pub fn settle(&self) -> Option<&str> {
        match self {
            Self::Perpetual { settle, .. }
            | Self::Future { settle, .. }
            | Self::Option { settle, .. } => Some(settle.as_str()),
            Self::Spot { .. } | Self::Outcome { .. } => None,
        }
    }

    pub const fn expiry(&self) -> Option<ContractDate> {
        match self {
            Self::Future { expiry, .. } | Self::Option { expiry, .. } => Some(*expiry),
            Self::Spot { .. } | Self::Perpetual { .. } | Self::Outcome { .. } => None,
        }
    }

    pub const fn option_kind(&self) -> Option<OptionKind> {
        match self {
            Self::Option { option_kind, .. } => Some(*option_kind),
            Self::Spot { .. }
            | Self::Perpetual { .. }
            | Self::Future { .. }
            | Self::Outcome { .. } => None,
        }
    }

    pub const fn strike(&self) -> Option<Decimal> {
        match self {
            Self::Option { strike, .. } => Some(*strike),
            Self::Spot { .. }
            | Self::Perpetual { .. }
            | Self::Future { .. }
            | Self::Outcome { .. } => None,
        }
    }

    pub fn unified_symbol(&self) -> SmolStr {
        match self {
            Self::Spot {
                base,
                quote,
                disambiguator: None,
            } => format_smolstr!("{base}/{quote}"),
            Self::Spot {
                base,
                quote,
                disambiguator: Some(tag),
            } => format_smolstr!("{base}/{quote}#{tag}"),
            Self::Perpetual {
                base,
                quote,
                settle,
            } => format_smolstr!("{base}/{quote}:{settle}"),
            Self::Future {
                base,
                quote,
                settle,
                expiry,
            } => format_smolstr!(
                "{base}/{quote}:{settle}-{:02}{:02}{:02}",
                expiry.year % 100,
                expiry.month,
                expiry.day
            ),
            Self::Option {
                base,
                quote,
                settle,
                expiry,
                strike,
                option_kind,
            } => format_smolstr!(
                "{base}/{quote}:{settle}-{:02}{:02}{:02}-{}-{}",
                expiry.year % 100,
                expiry.month,
                expiry.day,
                strike.normalize(),
                option_kind.code()
            ),
            Self::Outcome {
                title,
                side,
                disambiguator: None,
                ..
            } => format_smolstr!("{title} ({side})"),
            Self::Outcome {
                title,
                side,
                disambiguator: Some(tag),
                ..
            } => format_smolstr!("{title} ({side})#{tag}"),
        }
    }

    pub fn listing_key(&self, route: VenueRoute) -> ListingKey {
        ListingKey::new(route, self.unified_symbol())
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum ListingStatus {
    #[serde(rename = "trading")]
    Trading,
    #[serde(rename = "scheduled")]
    Scheduled,
    #[serde(rename = "halted")]
    Halted,
    #[serde(rename = "expired")]
    Expired,
    #[serde(rename = "settled")]
    Settled,
}

impl ListingStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Expired | Self::Settled)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum QuantityKind {
    #[serde(rename = "base_units")]
    BaseUnits,
    #[serde(rename = "quote_notional")]
    QuoteNotional,
    #[serde(rename = "contracts")]
    Contracts,
    #[serde(rename = "outcome_shares")]
    OutcomeShares,
}

fn is_valid_listing_symbol(raw: &str) -> bool {
    !raw.is_empty() && !raw.chars().any(char::is_control)
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ListingKey {
    pub route: VenueRoute,
    pub symbol: SmolStr,
}

impl ListingKey {
    pub fn try_new(route: VenueRoute, symbol: impl Into<SmolStr>) -> Option<Self> {
        let symbol = symbol.into();
        if is_valid_listing_symbol(symbol.as_str()) {
            Some(Self { route, symbol })
        } else {
            None
        }
    }

    pub fn new(route: VenueRoute, symbol: impl Into<SmolStr>) -> Self {
        Self {
            route,
            symbol: symbol.into(),
        }
    }
}

#[derive(Deserialize)]
struct RawListingKey {
    route: VenueRoute,
    symbol: SmolStr,
}

impl<'de> Deserialize<'de> for ListingKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawListingKey::deserialize(deserializer)?;
        Self::try_new(raw.route, raw.symbol).ok_or_else(|| {
            de::Error::custom("listing symbol must be non-empty without control characters")
        })
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct InstrumentSelection {
    pub listing: ListingKey,
}

impl InstrumentSelection {
    pub fn new(listing: ListingKey) -> Self {
        Self { listing }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListingInfo {
    pub key: ListingKey,
    pub instrument: Instrument,
    pub status: ListingStatus,
    pub description: Option<SmolStr>,
    pub native_symbol: SmolStr,
    price_tick: Decimal,
    qty_step: Decimal,
    pub contract_size: Option<Decimal>,
    pub quantity_kind: QuantityKind,
    pub capabilities: CapabilitySet,
    price_decimals: u8,
    qty_decimals: u8,
}

impl ListingInfo {
    pub fn new(
        key: ListingKey,
        instrument: Instrument,
        native_symbol: SmolStr,
        price_tick: Decimal,
        qty_step: Decimal,
        quantity_kind: QuantityKind,
        capabilities: CapabilitySet,
    ) -> Self {
        let price_decimals = price_tick.normalize().scale() as u8;
        let qty_decimals = qty_step.normalize().scale() as u8;
        Self {
            key,
            instrument,
            status: ListingStatus::Trading,
            description: None,
            native_symbol,
            price_tick,
            qty_step,
            contract_size: None,
            quantity_kind,
            capabilities,
            price_decimals,
            qty_decimals,
        }
    }

    pub const fn with_status(mut self, status: ListingStatus) -> Self {
        self.status = status;
        self
    }

    pub fn with_description(mut self, description: Option<SmolStr>) -> Self {
        self.description = description;
        self
    }

    pub const fn with_contract_size(mut self, contract_size: Option<Decimal>) -> Self {
        self.contract_size = contract_size;
        self
    }

    pub const fn price_tick(&self) -> Decimal {
        self.price_tick
    }

    pub const fn qty_step(&self) -> Decimal {
        self.qty_step
    }

    pub fn set_price_tick(&mut self, price_tick: Decimal) {
        self.price_tick = price_tick;
        self.price_decimals = price_tick.normalize().scale() as u8;
    }

    pub fn set_qty_step(&mut self, qty_step: Decimal) {
        self.qty_step = qty_step;
        self.qty_decimals = qty_step.normalize().scale() as u8;
    }

    pub const fn price_decimals(&self) -> u32 {
        self.price_decimals as u32
    }

    pub const fn qty_decimals(&self) -> u32 {
        self.qty_decimals as u32
    }

    pub const fn kind(&self) -> InstrumentKind {
        self.instrument.kind()
    }

    pub fn symbol(&self) -> &str {
        self.key.symbol.as_str()
    }

    pub fn base(&self) -> &str {
        self.instrument.base()
    }

    pub fn quote(&self) -> &str {
        self.instrument.quote()
    }

    pub fn settle(&self) -> Option<&str> {
        self.instrument.settle()
    }

    pub fn unified_symbol(&self) -> SmolStr {
        self.instrument.unified_symbol()
    }
}

#[derive(Debug, Default)]
pub struct CatalogSnapshot {
    generation: u64,
    scopes: Box<[ScopeDescriptor]>,
    listings: Box<[ListingInfo]>,
    index: AHashMap<ListingKey, usize>,
    route_ranges: AHashMap<VenueRoute, Range<usize>>,
    venue_ranges: [Range<usize>; VenueId::ALL.len()],
}

impl CatalogSnapshot {
    pub fn new(generation: u64, scopes: Vec<ScopeDescriptor>, listings: Vec<ListingInfo>) -> Self {
        let mut last_pos = AHashMap::with_capacity(listings.len());
        for (i, item) in listings.iter().enumerate() {
            last_pos.insert(&item.key, i);
        }
        let mut deduped = if last_pos.len() == listings.len() {
            drop(last_pos);
            listings
        } else {
            let keep: Vec<bool> = listings
                .iter()
                .enumerate()
                .map(|(i, item)| last_pos.get(&item.key) == Some(&i))
                .collect();
            drop(last_pos);
            listings
                .into_iter()
                .zip(keep)
                .filter_map(|(item, k)| k.then_some(item))
                .collect()
        };

        deduped.sort_by(|a, b| a.key.route.cmp(&b.key.route));

        let mut index = AHashMap::with_capacity(deduped.len());
        let mut route_ranges: AHashMap<VenueRoute, Range<usize>> = AHashMap::new();
        let mut venue_ranges: [Range<usize>; VenueId::ALL.len()] = Default::default();

        let mut i = 0;
        while i < deduped.len() {
            let venue = deduped[i].key.route.venue;
            let v_start = i;
            while i < deduped.len() && deduped[i].key.route.venue == venue {
                let r_start = i;
                while i < deduped.len() && deduped[i].key.route == deduped[r_start].key.route {
                    index.insert(deduped[i].key.clone(), i);
                    i += 1;
                }
                route_ranges.insert(deduped[r_start].key.route.clone(), r_start..i);
            }
            venue_ranges[venue as usize] = v_start..i;
        }

        Self {
            generation,
            scopes: scopes.into_boxed_slice(),
            listings: deduped.into_boxed_slice(),
            index,
            route_ranges,
            venue_ranges,
        }
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn scopes(&self) -> &[ScopeDescriptor] {
        &self.scopes
    }

    pub fn scope(&self, route: &VenueRoute) -> Option<&ScopeDescriptor> {
        self.scopes.iter().find(|s| &s.route == route)
    }

    pub fn listings(&self) -> &[ListingInfo] {
        &self.listings
    }

    pub fn get(&self, key: &ListingKey) -> Option<&ListingInfo> {
        self.index.get(key).map(|&idx| &self.listings[idx])
    }

    pub fn listings_for_route(&self, route: &VenueRoute) -> &[ListingInfo] {
        self.route_ranges
            .get(route)
            .map_or(&[], |range| &self.listings[range.clone()])
    }

    pub fn listings_for_venue(&self, venue: VenueId) -> &[ListingInfo] {
        &self.listings[self.venue_ranges[venue as usize].clone()]
    }

    pub fn is_route_loaded(&self, route: &VenueRoute) -> bool {
        self.scope(route).is_some()
    }

    pub fn filter_iter(
        &self,
        capability: Option<CapabilityId>,
        kind: Option<InstrumentKind>,
        venue: Option<VenueId>,
    ) -> impl Iterator<Item = &ListingInfo> {
        let base = match venue {
            Some(v) => self.listings_for_venue(v),
            None => &self.listings,
        };
        base.iter().filter(move |l| {
            capability.is_none_or(|c| l.capabilities.contains(c))
                && kind.is_none_or(|k| l.kind() == k)
        })
    }

    pub fn filter(
        &self,
        capability: Option<CapabilityId>,
        kind: Option<InstrumentKind>,
        venue: Option<VenueId>,
    ) -> Vec<&ListingInfo> {
        self.filter_iter(capability, kind, venue).collect()
    }
}
