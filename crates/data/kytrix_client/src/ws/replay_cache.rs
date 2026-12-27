use std::collections::VecDeque;

use ahash::{AHashMap, AHashSet};
use kytrix_model::domains::{
    CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexIntradaySeries,
    MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem,
};
use smol_str::SmolStr;

use crate::{
    wire::schema::MAX_SUBSCRIPTION_TOPICS,
    ws::{codec::DecodedPushEvent, protocol::SubscriptionTopic},
};

pub const NEWS_REPLAY_LIMIT: usize = 20;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReplayCache {
    news: Option<VecDeque<NewsItem>>,
    market_indices_catalog: Option<MarketIndicesCatalog>,
    market_index_intraday: AHashMap<SmolStr, MarketIndexIntradaySeries>,
    market_index_quotes: AHashMap<SmolStr, MarketIndexQuote>,
    crypto_etf: Option<CryptoEtfSnapshot>,
    economic_calendar: Option<EconomicCalendarSnapshot>,
    fear_and_greed: Option<FearAndGreedSnapshot>,
}

impl ReplayCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_push(&mut self, event: &DecodedPushEvent) {
        match event {
            DecodedPushEvent::News(ev) => self.apply_news(ev),
            DecodedPushEvent::MarketIndicesCatalog(cat) => {
                self.market_indices_catalog = Some(cat.clone());
            }
            DecodedPushEvent::MarketIndexQuote(quote) => {
                if let Some(slot) = self.market_index_quotes.get_mut(&quote.code) {
                    *slot = quote.clone();
                } else if self.market_index_quotes.len() < MAX_SUBSCRIPTION_TOPICS {
                    self.market_index_quotes
                        .insert(quote.code.clone(), quote.clone());
                }
            }
            DecodedPushEvent::MarketIndexIntraday(series) => {
                if let Some(slot) = self.market_index_intraday.get_mut(&series.code) {
                    *slot = series.clone();
                } else if self.market_index_intraday.len() < MAX_SUBSCRIPTION_TOPICS {
                    self.market_index_intraday
                        .insert(series.code.clone(), series.clone());
                }
            }
            DecodedPushEvent::CryptoEtf(snapshot) => {
                self.crypto_etf = Some(snapshot.clone());
            }
            DecodedPushEvent::EconomicCalendar(snapshot) => {
                self.economic_calendar = Some(snapshot.clone());
            }
            DecodedPushEvent::FearAndGreed(snapshot) => {
                self.fear_and_greed = Some(snapshot.clone());
            }
            DecodedPushEvent::WalletTransfer(_) | DecodedPushEvent::XFeed(_) => {}
        }
    }

    pub fn apply_news(&mut self, event: &NewsEvent) {
        match event {
            NewsEvent::Snapshot(items) => {
                let cap = items.len().min(NEWS_REPLAY_LIMIT);
                let mut seen: AHashSet<&str> = AHashSet::with_capacity(cap);
                let mut kept: Vec<&NewsItem> = Vec::with_capacity(cap);
                for item in items.iter().rev() {
                    if seen.insert(item.id.as_str()) {
                        kept.push(item);
                        if kept.len() == NEWS_REPLAY_LIMIT {
                            break;
                        }
                    }
                }
                let mut ring = VecDeque::with_capacity(kept.len());
                for item in kept.into_iter().rev() {
                    ring.push_back(item.clone());
                }
                self.news = Some(ring);
            }
            NewsEvent::Item(item) => {
                let ring = self
                    .news
                    .get_or_insert_with(|| VecDeque::with_capacity(NEWS_REPLAY_LIMIT));
                if let Some(pos) = ring.iter().position(|existing| existing.id == item.id) {
                    ring.remove(pos);
                }
                ring.push_back(item.clone());
                while ring.len() > NEWS_REPLAY_LIMIT {
                    ring.pop_front();
                }
            }
        }
    }

    pub fn replay_news(&self) -> Option<NewsEvent> {
        self.news
            .as_ref()
            .map(|ring| NewsEvent::Snapshot(ring.iter().cloned().collect()))
    }

    pub fn market_indices_catalog(&self) -> Option<&MarketIndicesCatalog> {
        self.market_indices_catalog.as_ref()
    }

    pub fn market_index_quote(&self, code: &str) -> Option<&MarketIndexQuote> {
        self.market_index_quotes.get(code)
    }

    pub fn market_index_intraday(&self, code: &str) -> Option<&MarketIndexIntradaySeries> {
        self.market_index_intraday.get(code)
    }

    pub fn market_index_quotes_len(&self) -> usize {
        self.market_index_quotes.len()
    }

    pub fn market_index_intraday_len(&self) -> usize {
        self.market_index_intraday.len()
    }

    pub fn crypto_etf(&self) -> Option<&CryptoEtfSnapshot> {
        self.crypto_etf.as_ref()
    }

    pub fn economic_calendar(&self) -> Option<&EconomicCalendarSnapshot> {
        self.economic_calendar.as_ref()
    }

    pub fn fear_and_greed(&self) -> Option<&FearAndGreedSnapshot> {
        self.fear_and_greed.as_ref()
    }

    pub fn retain_topics(&mut self, active: &AHashSet<SubscriptionTopic>) {
        if !active.contains(&SubscriptionTopic::News) {
            self.news = None;
        }
        if !active.contains(&SubscriptionTopic::MarketIndicesCatalog) {
            self.market_indices_catalog = None;
        }
        if !active.contains(&SubscriptionTopic::CryptoEtf) {
            self.crypto_etf = None;
        }
        if !active.contains(&SubscriptionTopic::EconomicCalendar) {
            self.economic_calendar = None;
        }
        if !active.contains(&SubscriptionTopic::FearAndGreed) {
            self.fear_and_greed = None;
        }
        if self.market_index_intraday.is_empty() && self.market_index_quotes.is_empty() {
            return;
        }
        let active_codes: AHashSet<&str> = active
            .iter()
            .filter_map(|topic| match topic {
                SubscriptionTopic::MarketIndex(code) => Some(code.as_str()),
                _ => None,
            })
            .collect();
        self.market_index_intraday
            .retain(|code, _| active_codes.contains(code.as_str()));
        self.market_index_quotes
            .retain(|code, _| active_codes.contains(code.as_str()));
    }

    pub fn clear(&mut self) {
        self.news = None;
        self.market_indices_catalog = None;
        self.market_index_intraday.clear();
        self.market_index_quotes.clear();
        self.crypto_etf = None;
        self.economic_calendar = None;
        self.fear_and_greed = None;
    }
}
