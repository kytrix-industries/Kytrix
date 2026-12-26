use ahash::{AHashMap, AHashSet};
use kytrix_model::domains::{XPost, XPostReference};
use market_model::{
    instrument::{CatalogSnapshot, Instrument, ListingKey, ListingStatus},
    venue::{CapabilityId, VenueId, VenueMask, VenueRoute},
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::config::{AssetClassPreference, CryptoSpotVenue, XFeedMarketConfig};

pub const MAX_ROW_CHIPS: usize = 6;
pub const MIN_BARE_SYMBOL_LEN: usize = 2;
pub const MAX_SYMBOL_LEN: usize = 10;
pub const MAX_HASHTAG_LEN: usize = 48;

pub const STOPWORDS: &[&str] = &[
    "ABOUT", "ABOVE", "ADD", "AFTER", "AGAIN", "AI", "ALERT", "ALL", "ALSO", "AM", "AMA", "AML",
    "AND", "ANY", "API", "APR", "APY", "ARE", "ASAP", "AT", "ATH", "ATL", "AU", "AUD", "AUG",
    "AVG", "BACK", "BANK", "BE", "BEAR", "BEARS", "BEEN", "BEING", "BEST", "BIG", "BLOCK", "BOJ",
    "BOND", "BREAKING", "BTW", "BULL", "BULLS", "BUT", "BUY", "BY", "CA", "CAD", "CALL", "CALLS",
    "CAME", "CAN", "CASH", "CEO", "CET", "CEX", "CFO", "CFTC", "CHAIN", "CHECK", "CHF", "CIA",
    "CITY", "CLOSE", "CN", "CNY", "CO", "CORP", "COULD", "CPI", "CST", "CTO", "DAILY", "DAO",
    "DATA", "DAY", "DD", "DE", "DEBT", "DEC", "DEFI", "DEX", "DID", "DIY", "DM", "DO", "DOJ",
    "DONE", "DOWN", "DUMP", "DXY", "EARLY", "EBITDA", "ECB", "EDIT", "END", "EPS", "EST", "ET",
    "ETA", "ETC", "ETF", "ETFS", "EU", "EUR", "EVEN", "EVERY", "FALSE", "FAQ", "FAST", "FBI",
    "FCC", "FDA", "FDIC", "FEAR", "FEB", "FED", "FINAL", "FINRA", "FIRST", "FLASH", "FOMC", "FOMO",
    "FOR", "FR", "FREE", "FRI", "FROM", "FTC", "FUD", "FULL", "FUND", "FX", "FYI", "GAAP", "GAME",
    "GAS", "GBP", "GDP", "GET", "GIF", "GM", "GMT", "GN", "GO", "GOING", "GOLD", "GOOD", "GOT",
    "GREED", "HAD", "HAS", "HATE", "HAVE", "HE", "HER", "HERE", "HIGH", "HIM", "HIS", "HK", "HKD",
    "HKT", "HODL", "HOLD", "HOME", "HOPE", "HOT", "HOW", "HR", "HTTP", "HTTPS", "HUGE", "ID", "IF",
    "IMF", "IMO", "IN", "INC", "INFO", "INR", "INTO", "IP", "IPO", "IRS", "IS", "IT", "ITS", "JAN",
    "JP", "JPY", "JST", "JUL", "JUN", "JUST", "KEY", "KR", "KRW", "KYC", "LAST", "LATE", "LAW",
    "LET", "LFG", "LIKE", "LIVE", "LLC", "LOL", "LONG", "LOOK", "LOVE", "LOW", "LTD", "MA", "MADE",
    "MAJOR", "MAKE", "MAN", "MAR", "MAX", "MAY", "ME", "MEN", "MIN", "MM", "MO", "MOM", "MON",
    "MOON", "MORE", "MOST", "MUCH", "MUST", "MVP", "MY", "NA", "NATO", "NET", "NEVER", "NEW",
    "NEWS", "NEXT", "NFT", "NFTS", "NO", "NONE", "NOT", "NOV", "NOW", "NULL", "NYC", "OCC", "OCT",
    "OF", "OFF", "OIL", "OK", "OKAY", "OLD", "OMG", "ON", "ONE", "ONLY", "OPEC", "OPEN", "OR",
    "ORDER", "OTC", "OTHER", "OUR", "OUT", "OVER", "OWN", "PAY", "PBOC", "PCE", "PDF", "PE", "PER",
    "PHOTO", "PLAY", "PLC", "PM", "PNL", "POST", "PPI", "PR", "PRICE", "PRO", "PSA", "PST", "PT",
    "PUMP", "PUT", "PUTS", "Q1", "Q2", "Q3", "Q4", "QE", "QOQ", "QT", "QUOTE", "RATE", "READ",
    "REAL", "RED", "REPLY", "RISK", "RMB", "ROE", "ROI", "RT", "RUN", "RWA", "SA", "SAFE", "SAID",
    "SALE", "SAME", "SAT", "SAY", "SAYS", "SEC", "SEE", "SEEN", "SELL", "SEP", "SET", "SG", "SGD",
    "SGT", "SHARE", "SHE", "SHORT", "SHOW", "SINCE", "SO", "SOME", "SOON", "SPAC", "SPOT", "START",
    "STILL", "STOCK", "STOP", "SUCH", "SUM", "SUN", "TAKE", "TAX", "TBA", "TBD", "TBH", "TECH",
    "THAN", "THAT", "THE", "THEIR", "THEM", "THEN", "THERE", "THESE", "THEY", "THIS", "THOSE",
    "THU", "TIME", "TLDR", "TO", "TODAY", "TOKEN", "TOLD", "TOO", "TOP", "TOTAL", "TRADE", "TRUE",
    "TUE", "TV", "TVL", "TWO", "UAE", "UK", "UN", "UNDER", "UNTIL", "UP", "URL", "US", "USA",
    "USD", "USE", "UTC", "VC", "VERY", "VIA", "VIDEO", "VIP", "VIX", "VOID", "VOL", "VS", "WAR",
    "WAS", "WATCH", "WAY", "WE", "WED", "WEEK", "WELL", "WENT", "WERE", "WHAT", "WHEN", "WHERE",
    "WHICH", "WHILE", "WHO", "WHY", "WILL", "WIN", "WITH", "WON", "WORK", "WORLD", "WOULD", "WTF",
    "WWW", "YEA", "YEAR", "YES", "YET", "YOU", "YOUR", "YOY", "YTD", "ZERO",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpotAssetClass {
    CryptoSpot,
    UsEquitySpot,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedSpotTicker {
    pub symbol: SmolStr,
    pub listing_key: ListingKey,
    pub venue: VenueId,
    pub asset_class: SpotAssetClass,
    pub quote_currency: SmolStr,
    pub price_decimals: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PostEntity {
    SpotTicker(ResolvedSpotTicker),
    Cashtag(SmolStr),
    Hashtag(SmolStr),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostEntities {
    pub chips: SmallVec<[PostEntity; MAX_ROW_CHIPS]>,
    pub overflow_count: u16,
    pub primary_ticker: Option<ResolvedSpotTicker>,
}

impl PostEntities {
    pub fn is_empty(&self) -> bool {
        self.chips.is_empty() && self.primary_ticker.is_none()
    }
}

#[derive(Clone, Debug)]
struct CryptoCandidate {
    venue_rank: usize,
    quote_rank: u8,
    has_disambiguator: bool,
    ticker: ResolvedSpotTicker,
}

fn quote_currency_rank(quote: &str) -> u8 {
    if quote.eq_ignore_ascii_case("USDT") {
        0
    } else if quote.eq_ignore_ascii_case("USDC") {
        1
    } else if quote.eq_ignore_ascii_case("USD") {
        2
    } else {
        3
    }
}

fn normalize_catalog_symbol(base: &str, allow_dot: bool) -> Option<SmolStr> {
    let trimmed = base.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SYMBOL_LEN {
        return None;
    }
    let mut buf = [0u8; MAX_SYMBOL_LEN];
    let mut has_alpha = false;
    for (idx, &b) in trimmed.as_bytes().iter().enumerate() {
        if b.is_ascii_alphabetic() {
            has_alpha = true;
            buf[idx] = b.to_ascii_uppercase();
        } else if b.is_ascii_digit() {
            buf[idx] = b;
        } else if allow_dot && b == b'.' && idx > 0 && idx + 1 < trimmed.len() {
            buf[idx] = b'.';
        } else {
            return None;
        }
    }
    if !has_alpha {
        return None;
    }
    std::str::from_utf8(&buf[..trimmed.len()])
        .ok()
        .map(SmolStr::new)
}

#[derive(Clone, Debug, Default)]
pub struct SpotCatalogIndex {
    resolution_gen: u64,
    by_symbol: AHashMap<SmolStr, ResolvedSpotTicker>,
    crypto_routes: Vec<VenueRoute>,
    equity_routes: Vec<VenueRoute>,
}

impl SpotCatalogIndex {
    pub fn empty(resolution_gen: u64) -> Self {
        Self {
            resolution_gen,
            by_symbol: AHashMap::new(),
            crypto_routes: Vec::new(),
            equity_routes: Vec::new(),
        }
    }

    pub fn build(
        snapshot: &CatalogSnapshot,
        connected_venues: VenueMask,
        market_cfg: &XFeedMarketConfig,
        resolution_gen: u64,
    ) -> Self {
        let mut crypto_best: AHashMap<SmolStr, CryptoCandidate> = AHashMap::new();
        let mut equities: AHashMap<SmolStr, ResolvedSpotTicker> = AHashMap::new();
        let mut crypto_route_set: AHashSet<VenueRoute> = AHashSet::new();
        let mut equity_route_set: AHashSet<VenueRoute> = AHashSet::new();

        for listing in snapshot.listings() {
            if listing.status != ListingStatus::Trading {
                continue;
            }
            if !listing.capabilities.contains(CapabilityId::Tickers) {
                continue;
            }
            let venue = listing.key.route.venue;
            if !connected_venues.contains(venue) {
                continue;
            }
            let Instrument::Spot {
                base,
                quote,
                disambiguator,
            } = &listing.instrument
            else {
                continue;
            };

            if let Some(crypto_venue) = CryptoSpotVenue::from_venue_id(venue) {
                let Some(symbol) = normalize_catalog_symbol(base.as_str(), false) else {
                    continue;
                };
                crypto_route_set.insert(listing.key.route.clone());
                let candidate = CryptoCandidate {
                    venue_rank: market_cfg.rank_of(crypto_venue),
                    quote_rank: quote_currency_rank(quote.as_str()),
                    has_disambiguator: disambiguator.is_some(),
                    ticker: ResolvedSpotTicker {
                        symbol: symbol.clone(),
                        listing_key: listing.key.clone(),
                        venue,
                        asset_class: SpotAssetClass::CryptoSpot,
                        quote_currency: quote.clone(),
                        price_decimals: listing.price_decimals(),
                    },
                };
                let replace = match crypto_best.get(&symbol) {
                    None => true,
                    Some(prev) => {
                        (
                            candidate.venue_rank,
                            candidate.quote_rank,
                            candidate.has_disambiguator,
                            candidate.ticker.listing_key.symbol.as_str(),
                        ) < (
                            prev.venue_rank,
                            prev.quote_rank,
                            prev.has_disambiguator,
                            prev.ticker.listing_key.symbol.as_str(),
                        )
                    }
                };
                if replace {
                    crypto_best.insert(symbol, candidate);
                }
            } else if venue == VenueId::Longbridge && market_cfg.us_equities_enabled {
                let Some(symbol) = normalize_catalog_symbol(base.as_str(), true) else {
                    continue;
                };
                equity_route_set.insert(listing.key.route.clone());
                let candidate = ResolvedSpotTicker {
                    symbol: symbol.clone(),
                    listing_key: listing.key.clone(),
                    venue,
                    asset_class: SpotAssetClass::UsEquitySpot,
                    quote_currency: quote.clone(),
                    price_decimals: listing.price_decimals(),
                };
                let replace = match equities.get(&symbol) {
                    None => true,
                    Some(prev) => {
                        candidate.listing_key.symbol.as_str() < prev.listing_key.symbol.as_str()
                    }
                };
                if replace {
                    equities.insert(symbol, candidate);
                }
            }
        }

        let mut by_symbol = AHashMap::with_capacity(crypto_best.len() + equities.len());
        match market_cfg.asset_class_preference {
            AssetClassPreference::CryptoFirst => {
                for (sym, eq) in equities {
                    by_symbol.insert(sym, eq);
                }
                for (sym, cand) in crypto_best {
                    by_symbol.insert(sym, cand.ticker);
                }
            }
            AssetClassPreference::EquitiesFirst => {
                for (sym, cand) in crypto_best {
                    by_symbol.insert(sym, cand.ticker);
                }
                for (sym, eq) in equities {
                    by_symbol.insert(sym, eq);
                }
            }
        }

        let mut crypto_routes: Vec<VenueRoute> = crypto_route_set.into_iter().collect();
        crypto_routes.sort_by(|a, b| {
            let ra = CryptoSpotVenue::from_venue_id(a.venue).map_or(3, |v| market_cfg.rank_of(v));
            let rb = CryptoSpotVenue::from_venue_id(b.venue).map_or(3, |v| market_cfg.rank_of(v));
            ra.cmp(&rb).then_with(|| a.cmp(b))
        });

        let mut equity_routes: Vec<VenueRoute> = equity_route_set.into_iter().collect();
        equity_routes.sort();

        Self {
            resolution_gen,
            by_symbol,
            crypto_routes,
            equity_routes,
        }
    }

    pub const fn resolution_gen(&self) -> u64 {
        self.resolution_gen
    }

    pub fn resolve(&self, uppercase_symbol: &str) -> Option<&ResolvedSpotTicker> {
        self.by_symbol.get(uppercase_symbol)
    }

    pub fn is_empty(&self) -> bool {
        self.by_symbol.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_symbol.len()
    }

    pub fn crypto_routes(&self) -> &[VenueRoute] {
        &self.crypto_routes
    }

    pub fn equity_routes(&self) -> &[VenueRoute] {
        &self.equity_routes
    }

    pub fn all_listings(&self) -> impl Iterator<Item = &ResolvedSpotTicker> {
        self.by_symbol.values()
    }
}

pub fn is_stopword(uppercase_token: &str) -> bool {
    STOPWORDS.binary_search(&uppercase_token).is_ok()
}

fn is_url_prefix(bytes: &[u8], idx: usize) -> bool {
    let tail = &bytes[idx..];
    (tail.len() >= 7 && tail[..7].eq_ignore_ascii_case(b"http://"))
        || (tail.len() >= 8 && tail[..8].eq_ignore_ascii_case(b"https://"))
        || (tail.len() >= 4 && tail[..4].eq_ignore_ascii_case(b"www."))
}

fn skip_url(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn is_token_left_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'/' || prev == b'.')
}

fn is_token_right_boundary(bytes: &[u8], end: usize) -> bool {
    if end >= bytes.len() {
        return true;
    }
    let next = bytes[end];
    !(next.is_ascii_alphanumeric() || next == b'_' || next == b'/')
}

struct EntityCollector<'a> {
    index: &'a SpotCatalogIndex,
    out: PostEntities,
    seen_tickers: SmallVec<[SmolStr; 12]>,
    seen_cashtags: SmallVec<[SmolStr; 8]>,
    seen_hashtags_lower: SmallVec<[SmolStr; 8]>,
}

impl<'a> EntityCollector<'a> {
    fn new(index: &'a SpotCatalogIndex) -> Self {
        Self {
            index,
            out: PostEntities::default(),
            seen_tickers: SmallVec::new(),
            seen_cashtags: SmallVec::new(),
            seen_hashtags_lower: SmallVec::new(),
        }
    }

    fn push_entity(&mut self, entity: PostEntity) {
        if let PostEntity::SpotTicker(ref ticker) = entity
            && self.out.primary_ticker.is_none()
        {
            self.out.primary_ticker = Some(ticker.clone());
        }
        if self.out.chips.len() < MAX_ROW_CHIPS {
            self.out.chips.push(entity);
        } else {
            self.out.overflow_count = self.out.overflow_count.saturating_add(1);
        }
    }

    fn emit_spot_or_cashtag(&mut self, uppercase_sym: &str, allow_passive_cashtag: bool) {
        if let Some(resolved) = self.index.resolve(uppercase_sym) {
            if !self
                .seen_tickers
                .iter()
                .any(|s| s.as_str() == resolved.symbol.as_str())
            {
                self.seen_tickers.push(resolved.symbol.clone());
                self.push_entity(PostEntity::SpotTicker(resolved.clone()));
            }
        } else if allow_passive_cashtag
            && !self
                .seen_cashtags
                .iter()
                .any(|s| s.as_str() == uppercase_sym)
            && !self
                .seen_tickers
                .iter()
                .any(|s| s.as_str() == uppercase_sym)
        {
            let sym = SmolStr::new(uppercase_sym);
            self.seen_cashtags.push(sym.clone());
            self.push_entity(PostEntity::Cashtag(sym));
        }
    }

    fn emit_hashtag(&mut self, tag: &str) {
        let lower = tag.to_lowercase();
        if self
            .seen_hashtags_lower
            .iter()
            .any(|s| s.as_str() == lower.as_str())
        {
            return;
        }
        self.seen_hashtags_lower.push(SmolStr::new(lower));
        self.push_entity(PostEntity::Hashtag(SmolStr::new(tag)));
    }

    fn scan_text(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;

        while i < len {
            let b = bytes[i];

            if (b == b'h' || b == b'H' || b == b'w' || b == b'W')
                && is_token_left_boundary(bytes, i)
                && is_url_prefix(bytes, i)
            {
                i = skip_url(bytes, i);
                continue;
            }

            if b == b'@' && is_token_left_boundary(bytes, i) {
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                continue;
            }

            if b == b'$'
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'$'))
            {
                let start = i + 1;
                let mut end = start;
                let mut has_alpha = false;
                let mut dot_count = 0u8;
                while end < len && end - start < MAX_SYMBOL_LEN {
                    let nb = bytes[end];
                    if nb.is_ascii_alphabetic() {
                        has_alpha = true;
                        end += 1;
                    } else if nb.is_ascii_digit() {
                        end += 1;
                    } else if nb == b'.'
                        && dot_count == 0
                        && end > start
                        && end + 1 < len
                        && bytes[end + 1].is_ascii_alphabetic()
                    {
                        dot_count += 1;
                        end += 1;
                    } else {
                        break;
                    }
                }
                let tok_len = end - start;
                if tok_len >= 1 && has_alpha && is_token_right_boundary(bytes, end) {
                    let starts_with_alpha = bytes[start].is_ascii_alphabetic();
                    let mut up = [0u8; MAX_SYMBOL_LEN];
                    for (k, &ch) in bytes[start..end].iter().enumerate() {
                        up[k] = ch.to_ascii_uppercase();
                    }
                    if let Ok(sym) = std::str::from_utf8(&up[..tok_len]) {
                        self.emit_spot_or_cashtag(sym, starts_with_alpha);
                    }
                    i = end;
                    continue;
                }
                i += 1;
                continue;
            }

            if b == b'#'
                && (i == 0
                    || !(bytes[i - 1].is_ascii_alphanumeric()
                        || bytes[i - 1] == b'#'
                        || bytes[i - 1] == b'_'))
            {
                let start = i + 1;
                if start < len {
                    let mut end = start;
                    let mut chars_seen = 0usize;
                    let mut has_letter = false;
                    for ch in text[start..].chars() {
                        if chars_seen >= MAX_HASHTAG_LEN {
                            break;
                        }
                        if ch.is_alphanumeric() || ch == '_' {
                            if ch.is_alphabetic() {
                                has_letter = true;
                            }
                            end += ch.len_utf8();
                            chars_seen += 1;
                        } else {
                            break;
                        }
                    }
                    if end > start && has_letter {
                        self.emit_hashtag(&text[start..end]);
                        i = end;
                        continue;
                    }
                }
                i += 1;
                continue;
            }

            if b.is_ascii_uppercase() && is_token_left_boundary(bytes, i) {
                let start = i;
                let mut end = i;
                let mut all_caps_valid = true;
                let mut dot_count = 0u8;
                while end < len {
                    let nb = bytes[end];
                    if nb.is_ascii_uppercase() || nb.is_ascii_digit() {
                        end += 1;
                    } else if nb == b'.'
                        && dot_count == 0
                        && end > start
                        && end + 1 < len
                        && bytes[end + 1].is_ascii_uppercase()
                    {
                        dot_count += 1;
                        end += 1;
                    } else if nb.is_ascii_lowercase() {
                        all_caps_valid = false;
                        while end < len
                            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                        {
                            end += 1;
                        }
                        break;
                    } else {
                        break;
                    }
                }
                let tok_len = end - start;
                if all_caps_valid
                    && (MIN_BARE_SYMBOL_LEN..=MAX_SYMBOL_LEN).contains(&tok_len)
                    && is_token_right_boundary(bytes, end)
                {
                    let tok = &text[start..end];
                    if !is_stopword(tok) && self.index.resolve(tok).is_some() {
                        self.emit_spot_or_cashtag(tok, false);
                    }
                }
                i = end.max(i + 1);
                continue;
            }

            if b.is_ascii() {
                i += 1;
            } else {
                let step = text[i..].chars().next().map_or(1, char::len_utf8);
                i += step;
            }
        }
    }
}

pub fn extract_post_entities(text: &str, index: &SpotCatalogIndex) -> PostEntities {
    let mut collector = EntityCollector::new(index);
    collector.scan_text(text);
    collector.out
}

pub fn extract_xpost_entities(post: &XPost, index: &SpotCatalogIndex) -> PostEntities {
    let mut collector = EntityCollector::new(index);
    for seg in &post.content.text_segments {
        if seg.url.is_none() || !seg.text.starts_with("http") {
            collector.scan_text(seg.text.as_str());
        }
    }
    match &post.reference {
        Some(XPostReference::Repost(rep)) => {
            for seg in &rep.content.text_segments {
                if seg.url.is_none() || !seg.text.starts_with("http") {
                    collector.scan_text(seg.text.as_str());
                }
            }
            if let Some(quote) = &rep.quote {
                for seg in &quote.text_segments {
                    if seg.url.is_none() || !seg.text.starts_with("http") {
                        collector.scan_text(seg.text.as_str());
                    }
                }
            }
        }
        Some(XPostReference::Quote(quote)) => {
            for seg in &quote.text_segments {
                if seg.url.is_none() || !seg.text.starts_with("http") {
                    collector.scan_text(seg.text.as_str());
                }
            }
        }
        None => {}
    }
    collector.out
}
