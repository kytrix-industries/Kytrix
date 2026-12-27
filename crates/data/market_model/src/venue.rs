use std::{
    fmt,
    iter::FusedIterator,
    ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Sub},
};

use serde::{Deserialize, Deserializer, Serialize, de};
use smol_str::SmolStr;

const _: () = assert!(std::mem::size_of::<VenueId>() == 1);
const _: () = assert!(std::mem::size_of::<VenueMask>() == 1);
const _: () = assert!(std::mem::size_of::<CapabilityId>() == 1);
const _: () = assert!(std::mem::size_of::<CapabilitySet>() == 4);
const _: () = assert!(VenueId::ALL.len() <= 8);
const _: () = assert!(CapabilityId::ALL.len() <= 32);

pub const BINANCE_SPOT: &str = "spot";
pub const BINANCE_USD_M_PERP: &str = "usd-m-perp";
pub const OKX_SPOT: &str = "spot";
pub const OKX_SWAP: &str = "swap";
pub const HYPERLIQUID_CORE_SPOT: &str = "core-spot";
pub const HYPERLIQUID_CORE_PERP: &str = "core-perp";
pub const LONGBRIDGE_US: &str = "us";
pub const POLYMARKET_PREDICT: &str = "predict";
pub const KALSHI_PREDICT: &str = "predict";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
pub enum VenueId {
    #[serde(rename = "binance")]
    Binance = 0,
    #[serde(rename = "okx")]
    Okx = 1,
    #[serde(rename = "hyperliquid")]
    Hyperliquid = 2,
    #[serde(rename = "longbridge")]
    Longbridge = 3,
    #[serde(rename = "polymarket")]
    Polymarket = 4,
    #[serde(rename = "kalshi")]
    Kalshi = 5,
}

impl VenueId {
    pub const ALL: [Self; 6] = [
        Self::Binance,
        Self::Okx,
        Self::Hyperliquid,
        Self::Longbridge,
        Self::Polymarket,
        Self::Kalshi,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
            Self::Okx => "okx",
            Self::Hyperliquid => "hyperliquid",
            Self::Longbridge => "longbridge",
            Self::Polymarket => "polymarket",
            Self::Kalshi => "kalshi",
        }
    }

    pub const fn display_name_key(self) -> &'static str {
        match self {
            Self::Binance => "venue.binance",
            Self::Okx => "venue.okx",
            Self::Hyperliquid => "venue.hyperliquid",
            Self::Longbridge => "venue.longbridge",
            Self::Polymarket => "venue.polymarket",
            Self::Kalshi => "venue.kalshi",
        }
    }
}

#[derive(Clone, Debug)]
pub struct VenueMaskIter(u8);

impl Iterator for VenueMaskIter {
    type Item = VenueId;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.0 == 0 {
            return None;
        }
        let idx = self.0.trailing_zeros() as usize;
        self.0 &= self.0 - 1;
        Some(VenueId::ALL[idx])
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.0.count_ones() as usize;
        (len, Some(len))
    }
}

impl ExactSizeIterator for VenueMaskIter {}
impl FusedIterator for VenueMaskIter {}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VenueMask(u8);

impl VenueMask {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self((1u8 << VenueId::ALL.len()) - 1);

    pub const fn empty() -> Self {
        Self::EMPTY
    }

    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn single(venue: VenueId) -> Self {
        Self(1u8 << (venue as u8))
    }

    pub const fn from_slice(venues: &[VenueId]) -> Self {
        let mut bits = 0u8;
        let mut idx = 0;
        while idx < venues.len() {
            bits |= 1u8 << (venues[idx] as u8);
            idx += 1;
        }
        Self(bits)
    }

    pub const fn contains(self, venue: VenueId) -> bool {
        (self.0 & (1u8 << (venue as u8))) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    pub const fn insert(&mut self, venue: VenueId) {
        self.0 |= 1u8 << (venue as u8);
    }

    pub const fn remove(&mut self, venue: VenueId) {
        self.0 &= !(1u8 << (venue as u8));
    }

    pub const fn with(self, venue: VenueId) -> Self {
        Self(self.0 | (1u8 << (venue as u8)))
    }

    pub const fn without(self, venue: VenueId) -> Self {
        Self(self.0 & !(1u8 << (venue as u8)))
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn iter(self) -> VenueMaskIter {
        VenueMaskIter(self.0)
    }
}

impl From<VenueId> for VenueMask {
    fn from(venue: VenueId) -> Self {
        Self::single(venue)
    }
}

impl BitOr for VenueMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for VenueMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for VenueMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        self.intersection(rhs)
    }
}

impl BitAndAssign for VenueMask {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Sub for VenueMask {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        self.difference(rhs)
    }
}

impl FromIterator<VenueId> for VenueMask {
    fn from_iter<T: IntoIterator<Item = VenueId>>(iter: T) -> Self {
        let mut mask = Self::EMPTY;
        for venue in iter {
            mask.insert(venue);
        }
        mask
    }
}

impl<'a> FromIterator<&'a VenueId> for VenueMask {
    fn from_iter<T: IntoIterator<Item = &'a VenueId>>(iter: T) -> Self {
        let mut mask = Self::EMPTY;
        for &venue in iter {
            mask.insert(venue);
        }
        mask
    }
}

fn is_valid_venue_scope(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct VenueScope(SmolStr);

impl VenueScope {
    pub fn try_new(value: impl Into<SmolStr>) -> Option<Self> {
        let s = value.into();
        if is_valid_venue_scope(s.as_str()) {
            Some(Self(s))
        } else {
            None
        }
    }

    pub fn new(value: impl Into<SmolStr>) -> Self {
        Self(value.into())
    }

    pub const fn new_static(value: &'static str) -> Self {
        Self(SmolStr::new_static(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

struct VenueScopeVisitor;

impl de::Visitor<'_> for VenueScopeVisitor {
    type Value = VenueScope;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a non-empty printable ASCII venue scope")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        VenueScope::try_new(v).ok_or_else(|| E::custom("invalid venue scope"))
    }
}

impl<'de> Deserialize<'de> for VenueScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(VenueScopeVisitor)
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct VenueRoute {
    pub venue: VenueId,
    pub scope: VenueScope,
}

impl VenueRoute {
    pub fn new(venue: VenueId, scope: impl Into<SmolStr>) -> Self {
        Self {
            venue,
            scope: VenueScope::new(scope),
        }
    }

    pub const fn new_static(venue: VenueId, scope: &'static str) -> Self {
        Self {
            venue,
            scope: VenueScope::new_static(scope),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[repr(u8)]
pub enum CapabilityId {
    #[serde(rename = "candlesticks")]
    Candlesticks = 0,
    #[serde(rename = "order_book")]
    OrderBook = 1,
    #[serde(rename = "market_trade")]
    MarketTrade = 2,
    #[serde(rename = "force_order")]
    ForceOrder = 3,
    #[serde(rename = "tickers")]
    Tickers = 4,
    #[serde(rename = "all_tickers")]
    AllTickers = 5,
    #[serde(rename = "open_interest")]
    OpenInterest = 6,
    #[serde(rename = "top_trader_account_ratio")]
    TopTraderAccountRatio = 7,
    #[serde(rename = "top_trader_position_ratio")]
    TopTraderPositionRatio = 8,
    #[serde(rename = "long_short_account_ratio")]
    LongShortAccountRatio = 9,
    #[serde(rename = "taker_volume")]
    TakerVolume = 10,
    #[serde(rename = "prediction_events")]
    PredictionEvents = 11,
    #[serde(rename = "prediction_order_book")]
    PredictionOrderBook = 12,
    #[serde(rename = "wallet")]
    Wallet = 13,
    #[serde(rename = "prediction_trades")]
    PredictionTrades = 14,
    #[serde(rename = "perp_snapshots")]
    PerpSnapshots = 15,
    #[serde(rename = "batch_equity_snapshots")]
    BatchEquitySnapshots = 16,
}

impl CapabilityId {
    pub const ALL: [Self; 17] = [
        Self::Candlesticks,
        Self::OrderBook,
        Self::MarketTrade,
        Self::ForceOrder,
        Self::Tickers,
        Self::AllTickers,
        Self::OpenInterest,
        Self::TopTraderAccountRatio,
        Self::TopTraderPositionRatio,
        Self::LongShortAccountRatio,
        Self::TakerVolume,
        Self::PredictionEvents,
        Self::PredictionOrderBook,
        Self::Wallet,
        Self::PredictionTrades,
        Self::PerpSnapshots,
        Self::BatchEquitySnapshots,
    ];
}

#[derive(Clone, Debug)]
pub struct CapabilitySetIter(u32);

impl Iterator for CapabilitySetIter {
    type Item = CapabilityId;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.0 == 0 {
            return None;
        }
        let idx = self.0.trailing_zeros() as usize;
        self.0 &= self.0 - 1;
        Some(CapabilityId::ALL[idx])
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.0.count_ones() as usize;
        (len, Some(len))
    }
}

impl ExactSizeIterator for CapabilitySetIter {}
impl FusedIterator for CapabilitySetIter {}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CapabilitySet(u32);

impl CapabilitySet {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self((1u32 << CapabilityId::ALL.len()) - 1);

    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn bit(cap: CapabilityId) -> Self {
        Self(1u32 << (cap as u8))
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn with(self, cap: CapabilityId) -> Self {
        Self(self.0 | (1u32 << (cap as u8)))
    }

    pub const fn without(self, cap: CapabilityId) -> Self {
        Self(self.0 & !(1u32 << (cap as u8)))
    }

    pub const fn insert(&mut self, cap: CapabilityId) {
        self.0 |= 1u32 << (cap as u8);
    }

    pub const fn remove(&mut self, cap: CapabilityId) {
        self.0 &= !(1u32 << (cap as u8));
    }

    pub const fn contains(self, cap: CapabilityId) -> bool {
        (self.0 & (1u32 << (cap as u8))) != 0
    }

    pub const fn contains_all(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    pub const fn iter(self) -> CapabilitySetIter {
        CapabilitySetIter(self.0)
    }
}

impl From<CapabilityId> for CapabilitySet {
    fn from(cap: CapabilityId) -> Self {
        Self::bit(cap)
    }
}

impl BitOr for CapabilitySet {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for CapabilitySet {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for CapabilitySet {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        self.intersection(rhs)
    }
}

impl BitAndAssign for CapabilitySet {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Sub for CapabilitySet {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        self.difference(rhs)
    }
}

impl FromIterator<CapabilityId> for CapabilitySet {
    fn from_iter<T: IntoIterator<Item = CapabilityId>>(iter: T) -> Self {
        let mut set = Self::EMPTY;
        for cap in iter {
            set.insert(cap);
        }
        set
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopeDescriptor {
    pub route: VenueRoute,
    pub capabilities: CapabilitySet,
    pub has_catalog: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StaticScopeSpec {
    pub scope: &'static str,
    pub capabilities: CapabilitySet,
    pub has_catalog: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VenueDescriptor {
    pub id: VenueId,
    pub requires_credentials_to_load: bool,
    pub scopes: &'static [StaticScopeSpec],
}

const SPOT_CORE_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Candlesticks)
    .with(CapabilityId::OrderBook)
    .with(CapabilityId::MarketTrade)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::AllTickers);

const PERP_FULL_CAPS: CapabilitySet = SPOT_CORE_CAPS
    .with(CapabilityId::ForceOrder)
    .with(CapabilityId::OpenInterest)
    .with(CapabilityId::TopTraderAccountRatio)
    .with(CapabilityId::TopTraderPositionRatio)
    .with(CapabilityId::LongShortAccountRatio)
    .with(CapabilityId::TakerVolume)
    .with(CapabilityId::PerpSnapshots);

const HL_SPOT_CAPS: CapabilitySet = SPOT_CORE_CAPS.with(CapabilityId::Wallet);
const HL_PERP_CAPS: CapabilitySet = SPOT_CORE_CAPS
    .with(CapabilityId::Wallet)
    .with(CapabilityId::PerpSnapshots)
    .with(CapabilityId::PredictionEvents)
    .with(CapabilityId::PredictionOrderBook)
    .with(CapabilityId::PredictionTrades);

const LB_US_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::Candlesticks)
    .with(CapabilityId::Tickers)
    .with(CapabilityId::BatchEquitySnapshots);

const POLY_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::PredictionEvents)
    .with(CapabilityId::PredictionOrderBook)
    .with(CapabilityId::PredictionTrades);

const KALSHI_CAPS: CapabilitySet = CapabilitySet::EMPTY
    .with(CapabilityId::PredictionEvents)
    .with(CapabilityId::PredictionOrderBook)
    .with(CapabilityId::PredictionTrades);

const BINANCE_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: BINANCE_SPOT,
        capabilities: SPOT_CORE_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: BINANCE_USD_M_PERP,
        capabilities: PERP_FULL_CAPS,
        has_catalog: true,
    },
];

const OKX_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: OKX_SPOT,
        capabilities: SPOT_CORE_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: OKX_SWAP,
        capabilities: PERP_FULL_CAPS,
        has_catalog: true,
    },
];

const HYPERLIQUID_SCOPES: &[StaticScopeSpec] = &[
    StaticScopeSpec {
        scope: HYPERLIQUID_CORE_SPOT,
        capabilities: HL_SPOT_CAPS,
        has_catalog: true,
    },
    StaticScopeSpec {
        scope: HYPERLIQUID_CORE_PERP,
        capabilities: HL_PERP_CAPS,
        has_catalog: true,
    },
];

const LONGBRIDGE_SCOPES: &[StaticScopeSpec] = &[StaticScopeSpec {
    scope: LONGBRIDGE_US,
    capabilities: LB_US_CAPS,
    has_catalog: true,
}];

const POLYMARKET_SCOPES: &[StaticScopeSpec] = &[StaticScopeSpec {
    scope: POLYMARKET_PREDICT,
    capabilities: POLY_CAPS,
    has_catalog: false,
}];

const KALSHI_SCOPES: &[StaticScopeSpec] = &[StaticScopeSpec {
    scope: KALSHI_PREDICT,
    capabilities: KALSHI_CAPS,
    has_catalog: false,
}];

pub const fn supported_venues() -> &'static [VenueId] {
    &VenueId::ALL
}

pub const fn venue_descriptor(id: VenueId) -> VenueDescriptor {
    match id {
        VenueId::Binance => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: BINANCE_SCOPES,
        },
        VenueId::Okx => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: OKX_SCOPES,
        },
        VenueId::Hyperliquid => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: HYPERLIQUID_SCOPES,
        },
        VenueId::Longbridge => VenueDescriptor {
            id,
            requires_credentials_to_load: true,
            scopes: LONGBRIDGE_SCOPES,
        },
        VenueId::Polymarket => VenueDescriptor {
            id,
            requires_credentials_to_load: false,
            scopes: POLYMARKET_SCOPES,
        },
        VenueId::Kalshi => VenueDescriptor {
            id,
            requires_credentials_to_load: true,
            scopes: KALSHI_SCOPES,
        },
    }
}

pub const fn venue_requires_credentials(id: VenueId) -> bool {
    venue_descriptor(id).requires_credentials_to_load
}

pub const fn venues_supporting_mask(cap: CapabilityId) -> VenueMask {
    let mut mask = VenueMask::EMPTY;
    let mut i = 0;
    while i < VenueId::ALL.len() {
        let venue = VenueId::ALL[i];
        let scopes = venue_descriptor(venue).scopes;
        let mut j = 0;
        while j < scopes.len() {
            if scopes[j].capabilities.contains(cap) {
                mask = mask.with(venue);
                break;
            }
            j += 1;
        }
        i += 1;
    }
    mask
}
