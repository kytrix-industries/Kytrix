use ahash::AHashSet;
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
    CryptoFearAndGreedSeries, EconomicCalendarSnapshot, FearAndGreedHistoryPoint,
    FearAndGreedSnapshot, MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote,
    MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, NewsSource, UsStocksFearAndGreedSeries,
};
use smol_str::SmolStr;

use crate::ws::{
    codec::DecodedPushEvent,
    protocol::SubscriptionTopic,
    replay_cache::{NEWS_REPLAY_LIMIT, ReplayCache},
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn news_item(id: &str, ms: i64) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind: NewsKind::General,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("chan")),
        title: None,
        content: SmolStr::new(format!("content-{id}")),
        url: None,
        published_at_ms: ts(ms),
    }
}

#[test]
fn replay_cache_caches_all_domains_caps_news_and_retains_active_topics() {
    let mut cache = ReplayCache::new();
    assert!(cache.replay_news().is_none());
    assert!(cache.crypto_etf().is_none());
    assert!(cache.market_indices_catalog().is_none());
    assert!(cache.economic_calendar().is_none());
    assert!(cache.fear_and_greed().is_none());
    assert!(cache.market_index_quote("SPX").is_none());
    assert!(cache.market_index_intraday("SPX").is_none());

    let initial_items: Vec<NewsItem> = (0..25)
        .map(|i| news_item(&format!("id-{i}"), 1_700_000_000_000 + i))
        .collect();
    cache.apply_push(&DecodedPushEvent::News(NewsEvent::Snapshot(initial_items)));
    let Some(NewsEvent::Snapshot(replayed)) = cache.replay_news() else {
        panic!("expected news replay");
    };
    assert_eq!(replayed.len(), NEWS_REPLAY_LIMIT);
    assert_eq!(replayed[0].id.as_str(), "id-5");
    assert_eq!(replayed[19].id.as_str(), "id-24");

    cache.apply_push(&DecodedPushEvent::News(NewsEvent::Item(news_item(
        "id-10",
        1_700_000_000_100,
    ))));
    cache.apply_push(&DecodedPushEvent::News(NewsEvent::Item(news_item(
        "id-25",
        1_700_000_000_101,
    ))));
    let Some(NewsEvent::Snapshot(replayed2)) = cache.replay_news() else {
        panic!("expected news replay");
    };
    assert_eq!(replayed2.len(), NEWS_REPLAY_LIMIT);
    assert_eq!(replayed2.last().unwrap().id.as_str(), "id-25");

    cache.apply_push(&DecodedPushEvent::CryptoEtf(CryptoEtfSnapshot {
        assets: vec![],
        updated_at_ms: ts(1000),
    }));
    cache.apply_push(&DecodedPushEvent::MarketIndicesCatalog(
        MarketIndicesCatalog {
            revision: 4,
            categories: vec![],
            indices: vec![],
        },
    ));
    cache.apply_push(&DecodedPushEvent::EconomicCalendar(
        EconomicCalendarSnapshot {
            window_start: CalendarDate::default(),
            window_end: CalendarDate::default(),
            events: vec![],
            updated_at_ms: ts(1000),
        },
    ));
    cache.apply_push(&DecodedPushEvent::FearAndGreed(FearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 5000,
            history: vec![FearAndGreedHistoryPoint {
                date: CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 19,
                },
                score_bps: 5000,
            }],
            updated_at_ms: ts(1000),
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 4800,
            history: vec![],
            indicators: vec![CnnIndicatorSeries {
                kind: CnnIndicatorKind::MarketMomentumSp500,
                current_score_bps: 5100,
                latest_value: Some(5900.0),
                history: vec![CnnIndicatorPoint {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    value: 5900.0,
                    reference: Some(5800.0),
                }],
                updated_at_ms: ts(1000),
            }],
            updated_at_ms: ts(1000),
        }),
        updated_at_ms: ts(1000),
    }));
    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
        MarketIndexIntradaySeries {
            code: SmolStr::new_static("SPX"),
            prev_close_price: 4995.0,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: 5000.0,
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
        MarketIndexIntradaySeries {
            code: SmolStr::new_static("NDX"),
            prev_close_price: 17995.0,
            is_previous_session: true,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: 18000.0,
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: 5000.0,
        open_price: 4990.0,
        high_price: 5010.0,
        low_price: 4980.0,
        prev_close_price: 4995.0,
        change_pct: 0.1,
        is_trading: true,
        timestamp_ms: ts(1000),
    }));
    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
        MarketIndexIntradaySeries {
            code: SmolStr::new_static("SPX"),
            prev_close_price: 4995.0,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: 5000.0,
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
        MarketIndexIntradaySeries {
            code: SmolStr::new_static("NDX"),
            prev_close_price: 17995.0,
            is_previous_session: true,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: 18000.0,
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
        code: SmolStr::new_static("NDX"),
        last_price: 18000.0,
        open_price: 17990.0,
        high_price: 18010.0,
        low_price: 17980.0,
        prev_close_price: 17995.0,
        change_pct: 0.03,
        is_trading: true,
        timestamp_ms: ts(1000),
    }));

    assert!(cache.crypto_etf().is_some());
    assert_eq!(cache.market_indices_catalog().unwrap().revision, 4);
    assert!(cache.economic_calendar().is_some());
    assert_eq!(
        cache
            .fear_and_greed()
            .unwrap()
            .crypto
            .as_ref()
            .unwrap()
            .current_score_bps,
        5000
    );
    assert_eq!(
        cache
            .fear_and_greed()
            .unwrap()
            .us_stocks
            .as_ref()
            .unwrap()
            .current_score_bps,
        4800
    );
    assert!(cache.market_index_quote("SPX").is_some());
    assert!(cache.market_index_intraday("SPX").is_some());

    let mut active = AHashSet::new();
    active.insert(SubscriptionTopic::CryptoEtf);
    active.insert(SubscriptionTopic::MarketIndex(SmolStr::new_static("SPX")));
    cache.retain_topics(&active);

    assert!(cache.crypto_etf().is_some());
    assert!(cache.market_index_quote("SPX").is_some());
    assert!(cache.market_index_intraday("SPX").is_some());
    assert!(cache.market_index_quote("NDX").is_none());
    assert!(cache.market_index_intraday("NDX").is_none());
    assert!(cache.replay_news().is_none());
    assert!(cache.market_indices_catalog().is_none());
    assert!(cache.economic_calendar().is_none());
    assert!(cache.fear_and_greed().is_none());

    cache.clear();
    assert!(cache.crypto_etf().is_none());
    assert!(cache.market_index_quote("SPX").is_none());
    assert!(cache.market_index_intraday("SPX").is_none());
}
