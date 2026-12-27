use std::collections::VecDeque;

use ahash::AHashSet;
use data_core::time::UnixMillis;
use kytrix_model::domains::{
    CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
    CryptoFearAndGreedSeries, EconomicCalendarSnapshot, FearAndGreedHistoryPoint,
    FearAndGreedSnapshot, FiniteF64, MarketIndexIntradayPoint, MarketIndexIntradaySeries,
    MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, OptFiniteF64,
    UsStocksFearAndGreedSeries,
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    wire::schema::MAX_SUBSCRIPTION_TOPICS,
    ws::{
        codec::DecodedPushEvent,
        protocol::SubscriptionTopic,
        replay_cache::{NEWS_REPLAY_LIMIT, ReplayCache},
    },
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid ts")
}

fn f64_fin(v: f64) -> FiniteF64 {
    FiniteF64::new(v).expect("finite")
}

fn opt_fin(v: f64) -> OptFiniteF64 {
    OptFiniteF64::some(v).expect("finite")
}

fn news_item(id: &str, ms: i64) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind: NewsKind::General,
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
                latest_value: opt_fin(5900.0),
                history: vec![CnnIndicatorPoint {
                    date: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    value: f64_fin(5900.0),
                    reference: opt_fin(5800.0),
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
            prev_close_price: f64_fin(4995.0),
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: f64_fin(5000.0),
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
        MarketIndexIntradaySeries {
            code: SmolStr::new_static("NDX"),
            prev_close_price: f64_fin(17995.0),
            is_previous_session: true,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: ts(900),
                price: f64_fin(18000.0),
            }],
        },
    ));
    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: f64_fin(5000.0),
        open_price: f64_fin(4990.0),
        high_price: f64_fin(5010.0),
        low_price: f64_fin(4980.0),
        prev_close_price: f64_fin(4995.0),
        change_pct: f64_fin(0.1),
        is_trading: true,
        timestamp_ms: ts(1000),
    }));
    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: f64_fin(5005.0),
        open_price: f64_fin(4990.0),
        high_price: f64_fin(5010.0),
        low_price: f64_fin(4980.0),
        prev_close_price: f64_fin(4995.0),
        change_pct: f64_fin(0.2),
        is_trading: true,
        timestamp_ms: ts(1001),
    }));
    assert_eq!(
        cache.market_index_quote("SPX").unwrap().last_price,
        f64_fin(5005.0)
    );

    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
        code: SmolStr::new_static("NDX"),
        last_price: f64_fin(18000.0),
        open_price: f64_fin(17990.0),
        high_price: f64_fin(18010.0),
        low_price: f64_fin(17980.0),
        prev_close_price: f64_fin(17995.0),
        change_pct: f64_fin(0.03),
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

#[test]
fn replay_cache_caps_market_index_maps_at_max_subscription_topics() {
    let mut cache = ReplayCache::new();
    for i in 0..(MAX_SUBSCRIPTION_TOPICS + 40) {
        let code = SmolStr::new(format!("SYM{i:04}"));
        cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
            code: code.clone(),
            last_price: f64_fin(100.0 + i as f64),
            open_price: f64_fin(100.0),
            high_price: f64_fin(101.0),
            low_price: f64_fin(99.0),
            prev_close_price: f64_fin(100.0),
            change_pct: f64_fin(0.0),
            is_trading: true,
            timestamp_ms: ts(1000 + i as i64),
        }));
        cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code,
                prev_close_price: f64_fin(100.0),
                is_previous_session: false,
                points: Vec::new(),
            },
        ));
    }
    assert_eq!(cache.market_index_quotes_len(), MAX_SUBSCRIPTION_TOPICS);
    assert_eq!(cache.market_index_intraday_len(), MAX_SUBSCRIPTION_TOPICS);
}

#[derive(Clone, Debug)]
enum CacheOp {
    NewsSnapshot(Vec<u8>),
    NewsItem(u8),
    Quote(u16),
    Intraday(u16),
    Retain {
        keep_news: bool,
        keep_codes: Vec<u16>,
    },
    Clear,
}

fn cache_op_strategy() -> impl Strategy<Value = CacheOp> {
    prop_oneof![
        prop::collection::vec(0u8..35u8, 0..55).prop_map(CacheOp::NewsSnapshot),
        (0u8..35u8).prop_map(CacheOp::NewsItem),
        (0u16..300u16).prop_map(CacheOp::Quote),
        (0u16..300u16).prop_map(CacheOp::Intraday),
        (any::<bool>(), prop::collection::vec(0u16..300u16, 0..10)).prop_map(
            |(keep_news, keep_codes)| CacheOp::Retain {
                keep_news,
                keep_codes,
            }
        ),
        Just(CacheOp::Clear),
    ]
}

proptest! {
    #[test]
    fn proptest_replay_cache_state_machine_invariants(
        ops in prop::collection::vec(cache_op_strategy(), 1..40)
    ) {
        let mut cache = ReplayCache::new();
        let mut ref_news: Option<VecDeque<SmolStr>> = None;
        let mut seq = 1i64;

        for op in ops {
            match op {
                CacheOp::NewsSnapshot(ids) => {
                    let mut items = Vec::with_capacity(ids.len());
                    let mut next_ref = VecDeque::new();
                    for id in ids {
                        seq += 1;
                        let key = SmolStr::new(format!("n-{id}"));
                        if let Some(pos) = next_ref.iter().position(|e| e == &key) {
                            next_ref.remove(pos);
                        }
                        next_ref.push_back(key.clone());
                        while next_ref.len() > NEWS_REPLAY_LIMIT {
                            next_ref.pop_front();
                        }
                        items.push(news_item(key.as_str(), 1_700_000_000_000 + seq));
                    }
                    cache.apply_news(&NewsEvent::Snapshot(items));
                    ref_news = Some(next_ref);
                }
                CacheOp::NewsItem(id) => {
                    seq += 1;
                    let key = SmolStr::new(format!("n-{id}"));
                    let ring = ref_news.get_or_insert_with(VecDeque::new);
                    if let Some(pos) = ring.iter().position(|e| e == &key) {
                        ring.remove(pos);
                    }
                    ring.push_back(key.clone());
                    while ring.len() > NEWS_REPLAY_LIMIT {
                        ring.pop_front();
                    }
                    cache.apply_news(&NewsEvent::Item(news_item(
                        key.as_str(),
                        1_700_000_000_000 + seq,
                    )));
                }
                CacheOp::Quote(idx) => {
                    let code = SmolStr::new(format!("I{idx}"));
                    cache.apply_push(&DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
                        code,
                        last_price: f64_fin(100.0 + f64::from(idx)),
                        open_price: f64_fin(100.0),
                        high_price: f64_fin(110.0),
                        low_price: f64_fin(90.0),
                        prev_close_price: f64_fin(100.0),
                        change_pct: f64_fin(0.0),
                        is_trading: true,
                        timestamp_ms: ts(1_700_000_000_000 + seq),
                    }));
                }
                CacheOp::Intraday(idx) => {
                    let code = SmolStr::new(format!("I{idx}"));
                    cache.apply_push(&DecodedPushEvent::MarketIndexIntraday(
                        MarketIndexIntradaySeries {
                            code,
                            prev_close_price: f64_fin(100.0),
                            is_previous_session: false,
                            points: Vec::new(),
                        },
                    ));
                }
                CacheOp::Retain { keep_news, keep_codes } => {
                    let mut active = AHashSet::new();
                    if keep_news {
                        active.insert(SubscriptionTopic::News);
                    } else {
                        ref_news = None;
                    }
                    for idx in &keep_codes {
                        active.insert(SubscriptionTopic::MarketIndex(SmolStr::new(format!("I{idx}"))));
                    }
                    cache.retain_topics(&active);
                }
                CacheOp::Clear => {
                    cache.clear();
                    ref_news = None;
                }
            }

            prop_assert!(cache.market_index_quotes_len() <= MAX_SUBSCRIPTION_TOPICS);
            prop_assert!(cache.market_index_intraday_len() <= MAX_SUBSCRIPTION_TOPICS);
            match (cache.replay_news(), &ref_news) {
                (Some(NewsEvent::Snapshot(actual)), Some(expected)) => {
                    prop_assert!(actual.len() <= NEWS_REPLAY_LIMIT);
                    let actual_ids: Vec<SmolStr> = actual.into_iter().map(|i| i.id).collect();
                    let expected_ids: Vec<SmolStr> = expected.iter().cloned().collect();
                    prop_assert_eq!(actual_ids, expected_ids);
                }
                (None, None) => {}
                (a, b) => prop_assert!(false, "news mismatch: actual={a:?} expected={b:?}"),
            }
        }
    }
}
