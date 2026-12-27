use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use ahash::AHashSet;
use data_core::time::UnixMillis;
use jiff::Timestamp;
use kytrix_client::{
    auth::{dpop::DpopKey, loopback::parse_callback_request},
    publish::{
        envelope::{CALENDAR_ARTIFACT_PATH, open_signed_envelope},
        keyring::PublishKeyring,
    },
    wire::{
        codec::{decode_server_frame_with, encode_client_frame_into, encode_server_frame_into},
        schema as wire,
    },
    ws::{
        codec::{DecodedPushEvent, decode_server_frame_model},
        protocol::SubscriptionTopic,
        replay_cache::ReplayCache,
    },
};
use kytrix_model::{
    calendar::{CompiledMarketCalendar, MarketCalendarDocument, PinnedMarketEvalVec},
    domains::{FiniteF64, MarketIndexQuote, NewsEvent, NewsItem, NewsKind},
};
use smol_str::SmolStr;

struct PerfMetric {
    name: &'static str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
    max_us_redline: f64,
}

struct PerfSuite {
    os: &'static str,
    arch: &'static str,
    backend: &'static str,
    profile: String,
    rounds: usize,
    metrics: Vec<PerfMetric>,
}

impl PerfSuite {
    fn new() -> Self {
        let profile = match std::env::var("KYTRIX_PERF_PROFILE") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if cfg!(debug_assertions) => String::from("dev"),
            _ => String::from("perf-gate"),
        };
        let rounds = std::env::var("KYTRIX_PERF_ROUNDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            backend: "none",
            profile,
            rounds,
            metrics: Vec::new(),
        }
    }

    fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            let start = Instant::now();
            let mut acc = 0x9E37_79B9_7F4A_7C15u64;
            while start.elapsed() < Duration::from_millis(40) {
                for _ in 0..1024 {
                    acc = black_box(
                        acc.wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407),
                    );
                }
            }
            black_box(acc);
        }
    }

    fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        if self.rounds <= 1 {
            let median_us = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_batched_once_us(
                warmup,
                iters,
                cfg!(debug_assertions),
                &mut f,
            ));
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    fn finish(self) {
        let xtask_mode = std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some();
        let enforce_redlines = !cfg!(debug_assertions);
        for m in &self.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn measure_batched_once_us(warmup: usize, iters: usize, debug: bool, f: &mut impl FnMut()) -> f64 {
    if debug {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    let median_us = if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    };
    if vals.len() >= 4 {
        (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
    } else {
        (median_us, vals.first().copied(), vals.last().copied())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

fn make_wire_x_posts_batch_50() -> wire::XPostsBatch {
    let profiles: Vec<wire::XUserProfile> = (1u64..=15)
        .map(|id| wire::XUserProfile {
            x_user_id: id,
            username: format!("trader_{id}"),
            display_name: format!("Trader {id}"),
            avatar_url: format!("https://pbs.twimg.com/profile_images/{id}/avatar.jpg"),
            verified: id % 2 == 0,
            revision: 3,
            description: "Macro & crypto commentary".to_owned(),
            followers_count: 10_000 * id,
            following_count: 250,
            protected: false,
        })
        .collect();

    let posts: Vec<wire::XPost> = (1u64..=50)
        .map(|i| {
            let content = wire::XPostContent {
                post_id: 1_900_000_000_000 + i,
                timestamp_ms: 1_700_000_000_000 + (i as i64) * 1000,
                x_user_id: ((i - 1) % 15) + 1,
                text_segments: vec![
                    wire::XTextSegment {
                        text: format!("Market note #{i} watching liquidity and rates "),
                        url: None,
                    },
                    wire::XTextSegment {
                        text: "https://example.com/chart".to_owned(),
                        url: Some("https://example.com/chart".to_owned()),
                    },
                ],
                media: if i % 3 == 0 {
                    vec![wire::XMedia::Image {
                        image_url: format!("https://pbs.twimg.com/media/{i}.jpg"),
                        width: 1200,
                        height: 675,
                    }]
                } else {
                    Vec::new()
                },
            };
            let reference = if i % 5 == 0 {
                Some(wire::XPostReference::Quote(wire::XPostContent {
                    post_id: 1_800_000_000_000 + i,
                    timestamp_ms: 1_700_000_000_000,
                    x_user_id: ((i + 1) % 15) + 1,
                    text_segments: vec![wire::XTextSegment {
                        text: "Prior context post".to_owned(),
                        url: None,
                    }],
                    media: Vec::new(),
                }))
            } else {
                None
            };
            wire::XPost {
                content,
                edit_root_id: 1_900_000_000_000 + i,
                is_self_thread: i % 4 == 0,
                is_backfill: i % 7 == 0,
                stage: if i % 2 == 0 { 2 } else { 1 },
                reference,
            }
        })
        .collect();

    wire::XPostsBatch { posts, profiles }
}

fn make_wire_crypto_etf_full() -> wire::CryptoEtfSnapshot {
    let build_table = |asset: wire::EtfAsset, ticker_count: usize, row_count: usize| {
        let tickers: Vec<String> = (0..ticker_count).map(|t| format!("ETF{t:02}")).collect();
        let rows: Vec<wire::EtfFlowRow> = (0..row_count)
            .map(|r| wire::EtfFlowRow {
                date: wire::CalendarDate {
                    year: 2026,
                    month: ((r % 12) + 1) as u8,
                    day: ((r % 28) + 1) as u8,
                },
                values: (0..ticker_count)
                    .map(|c| {
                        if (r + c) % 7 == 0 {
                            None
                        } else {
                            Some(((r as f64) * 1.5) - (c as f64) * 3.25)
                        }
                    })
                    .collect(),
                total: Some(125.75),
            })
            .collect();
        wire::EtfAssetTable {
            asset,
            tickers,
            rows,
        }
    };

    wire::CryptoEtfSnapshot {
        assets: vec![
            build_table(wire::EtfAsset::Btc, 11, 120),
            build_table(wire::EtfAsset::Eth, 9, 120),
            build_table(wire::EtfAsset::Sol, 6, 60),
            build_table(wire::EtfAsset::Hype, 3, 30),
        ],
        updated_at_ms: 1_700_000_000_000,
    }
}

fn make_wire_calendar_4k() -> wire::EconomicCalendarSnapshot {
    let countries = ["US", "EU", "UK", "JP", "CN", "CA", "AU", "DE"];
    let currencies = ["USD", "EUR", "GBP", "JPY", "CNY", "CAD", "AUD", "EUR"];
    let categories = [
        wire::CalendarCategory::Inflation,
        wire::CalendarCategory::Employment,
        wire::CalendarCategory::CentralBank,
        wire::CalendarCategory::Growth,
        wire::CalendarCategory::Manufacturing,
        wire::CalendarCategory::Consumer,
        wire::CalendarCategory::Trade,
        wire::CalendarCategory::Housing,
    ];
    let importances = [
        wire::CalendarImportance::High,
        wire::CalendarImportance::Medium,
        wire::CalendarImportance::Low,
        wire::CalendarImportance::Unspecified,
    ];
    let polarities = [
        wire::CalendarPolarity::HigherIsStronger,
        wire::CalendarPolarity::LowerIsStronger,
        wire::CalendarPolarity::Neutral,
    ];
    let events = (0..4_096usize)
        .map(|i| {
            let idx = i % countries.len();
            let val = 2.0 + ((i % 50) as f64) * 0.1;
            wire::CalendarEvent {
                event_id: format!("ev-{i:04}"),
                series_id: Some(format!("ser-{:03}", i % 256)),
                date: wire::CalendarDate {
                    year: 2026,
                    month: ((i % 12) + 1) as u8,
                    day: ((i % 28) + 1) as u8,
                },
                seconds_of_day: if i % 19 == 0 {
                    None
                } else {
                    Some(((i * 300) % 86_400) as u32)
                },
                country_code: countries[idx].to_owned(),
                currency: Some(currencies[idx].to_owned()),
                category: categories[i % categories.len()],
                name: format!("Macro Indicator Release #{i:04}"),
                importance: importances[i % importances.len()],
                reference: Some("Mar".to_owned()),
                actual: Some(wire::CalendarMetricValue {
                    display: format!("{val:.1}%"),
                    numeric: Some(val),
                    unit: Some("%".to_owned()),
                }),
                forecast: Some(wire::CalendarMetricValue {
                    display: format!("{:.1}%", val - 0.1),
                    numeric: Some(val - 0.1),
                    unit: Some("%".to_owned()),
                }),
                previous: Some(wire::CalendarMetricValue {
                    display: format!("{:.1}%", val - 0.2),
                    numeric: Some(val - 0.2),
                    unit: Some("%".to_owned()),
                }),
                revised_previous: Some(wire::CalendarMetricValue {
                    display: format!("{:.1}%", val - 0.3),
                    numeric: Some(val - 0.3),
                    unit: Some("%".to_owned()),
                }),
                polarity: polarities[i % polarities.len()],
            }
        })
        .collect();

    wire::EconomicCalendarSnapshot {
        window_start: wire::CalendarDate {
            year: 2026,
            month: 1,
            day: 1,
        },
        window_end: wire::CalendarDate {
            year: 2026,
            month: 12,
            day: 31,
        },
        events,
        updated_at_ms: 1_750_000_000_000,
    }
}

fn make_wire_calendar_detail_60() -> wire::EconomicCalendarDetail {
    let history = (0..60usize)
        .map(|i| {
            let val = 2.0 + ((i % 20) as f64) * 0.1;
            wire::CalendarHistoryPoint {
                date: wire::CalendarDate {
                    year: 2022 + (i / 12) as i16,
                    month: ((i % 12) + 1) as u8,
                    day: 15,
                },
                reference: Some(format!("M{i:02}")),
                actual: Some(wire::CalendarMetricValue {
                    display: format!("{val:.1}%"),
                    numeric: Some(val),
                    unit: Some("%".to_owned()),
                }),
                forecast: Some(wire::CalendarMetricValue {
                    display: format!("{:.1}%", val - 0.1),
                    numeric: Some(val - 0.1),
                    unit: Some("%".to_owned()),
                }),
                previous: Some(wire::CalendarMetricValue {
                    display: format!("{:.1}%", val - 0.2),
                    numeric: Some(val - 0.2),
                    unit: Some("%".to_owned()),
                }),
            }
        })
        .collect();
    wire::EconomicCalendarDetail {
        event_id: "ev-us-cpi-0001".to_owned(),
        series_id: Some("us-cpi-yoy".to_owned()),
        description: Some(
            "Consumer Price Index year-over-year change across urban consumers.".to_owned(),
        ),
        source: Some("U.S. Bureau of Labor Statistics".to_owned()),
        source_url: Some("https://www.bls.gov/cpi/".to_owned()),
        history,
    }
}

fn make_wire_fear_and_greed_dual_market() -> wire::FearAndGreedSnapshot {
    let base_day = 18_000i64;
    let date_at = |offset: usize| -> wire::CalendarDate {
        let total = base_day + offset as i64;
        let year = 1970 + (total / 365) as i16;
        let rem = (total % 365) as u32;
        let month = ((rem / 28) % 12 + 1) as u8;
        let day = ((rem % 28) + 1) as u8;
        wire::CalendarDate { year, month, day }
    };
    let crypto_history = (0..1_500usize)
        .map(|i| wire::FearAndGreedHistoryPoint {
            date: date_at(i),
            score_bps: ((i * 37) % 10_001) as u16,
        })
        .collect();
    let us_history = (0..3_000usize)
        .map(|i| wire::FearAndGreedHistoryPoint {
            date: date_at(i),
            score_bps: ((i * 53) % 10_001) as u16,
        })
        .collect();
    let all_kinds = [
        wire::CnnIndicatorKind::MarketMomentumSp500,
        wire::CnnIndicatorKind::StockPriceStrength,
        wire::CnnIndicatorKind::StockPriceBreadth,
        wire::CnnIndicatorKind::PutCallOptions,
        wire::CnnIndicatorKind::MarketVolatilityVix,
        wire::CnnIndicatorKind::SafeHavenDemand,
        wire::CnnIndicatorKind::JunkBondDemand,
    ];
    let indicators = all_kinds
        .into_iter()
        .enumerate()
        .map(|(k_idx, kind)| {
            let has_ref = matches!(
                kind,
                wire::CnnIndicatorKind::MarketMomentumSp500
                    | wire::CnnIndicatorKind::MarketVolatilityVix
            );
            let history = (0..260usize)
                .map(|i| wire::CnnIndicatorPoint {
                    date: date_at(i),
                    value: 10.0 + (k_idx as f64) + (i as f64) * 0.25,
                    reference: has_ref.then_some(9.5 + (k_idx as f64) + (i as f64) * 0.22),
                })
                .collect();
            wire::CnnIndicatorSeries {
                kind,
                current_score_bps: 4_500 + (k_idx as u16) * 200,
                latest_value: Some(42.5 + k_idx as f64),
                history,
                updated_at_ms: 1_750_000_000_000,
            }
        })
        .collect();
    wire::FearAndGreedSnapshot {
        crypto: Some(wire::CryptoFearAndGreedSeries {
            current_score_bps: 6_425,
            history: crypto_history,
            updated_at_ms: 1_750_000_000_000,
        }),
        us_stocks: Some(wire::UsStocksFearAndGreedSeries {
            current_score_bps: 4_850,
            history: us_history,
            indicators,
            updated_at_ms: 1_750_000_000_000,
        }),
        updated_at_ms: 1_750_000_000_000,
    }
}

fn make_wire_market_indices_catalog_256() -> wire::MarketIndicesCatalog {
    let classes = wire::MarketIndexAssetClass::ALL;
    let categories = (0..12usize)
        .map(|i| wire::MarketIndexCategory {
            code: format!("cat_{i:02}"),
            name: wire::LocalizedLabel {
                en: format!("Category {i}"),
                zh: format!("分类 {i}"),
            },
        })
        .collect();
    let indices = (0..256usize)
        .map(|i| wire::MarketIndexDefinition {
            code: format!("IDX{i:03}"),
            category: format!("cat_{:02}", i % 12),
            name: wire::LocalizedLabel {
                en: format!("Global Market Index {i}"),
                zh: format!("全球市场指数 {i}"),
            },
            asset_class: classes[i % classes.len()],
            price_decimals: (i % 5) as u8,
            market_id: if i % 4 == 0 {
                None
            } else {
                Some("XNYS".to_owned())
            },
            currency: Some("USD".to_owned()),
            featured: i < 12,
        })
        .collect();
    wire::MarketIndicesCatalog {
        revision: 42,
        categories,
        indices,
    }
}

fn make_wire_market_index_intraday_240() -> wire::MarketIndexIntradaySeries {
    let points = (0..wire::MAX_INDEX_INTRADAY_POINTS)
        .map(|i| wire::MarketIndexIntradayPoint {
            timestamp_ms: 1_750_000_000_000 + (i as i64) * 120_000,
            price: 5800.0 + ((i % 40) as f64) * 0.75,
        })
        .collect();
    wire::MarketIndexIntradaySeries {
        code: "SPX".to_owned(),
        prev_close_price: 5810.0,
        is_previous_session: false,
        points,
    }
}

fn make_wire_session_state_6_identities() -> wire::SessionState {
    wire::SessionState {
        identity: wire::AccountIdentity {
            user_id: "11111111-2222-3333-4444-555555555555".to_owned(),
            display_name: "Alice Trader".to_owned(),
            plan: wire::PlanCode::Pro,
            identities: vec![
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Google,
                    display_handle: Some("alice@gmail.com".to_owned()),
                    avatar_url: Some("https://lh3.googleusercontent.com/a/ACg8ocK123".to_owned()),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::GitHub,
                    display_handle: Some("alice-dev".to_owned()),
                    avatar_url: Some(
                        "https://avatars.githubusercontent.com/u/12345?v=4".to_owned(),
                    ),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Discord,
                    display_handle: Some("alice#0001".to_owned()),
                    avatar_url: Some(
                        "https://cdn.discordapp.com/avatars/12345/abcdef.png?size=256".to_owned(),
                    ),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Telegram,
                    display_handle: Some("@alice_tg".to_owned()),
                    avatar_url: Some("https://t.me/i/userpic/320/alice.jpg".to_owned()),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::X,
                    display_handle: Some("@alice_x".to_owned()),
                    avatar_url: Some(
                        "https://pbs.twimg.com/profile_images/12345/avatar_200x200.jpg".to_owned(),
                    ),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Microsoft,
                    display_handle: Some("alice@outlook.com".to_owned()),
                    avatar_url: None,
                },
            ],
        },
        features: wire::PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            market_indices: 50,
            ethereum_wallet: 100,
            solana_wallet: 100,
            x_feed: 200,
        },
        next_change_at_ms: Some(1_800_000_000_000),
        revision: 7,
    }
}

fn make_wire_news_snapshot_50() -> wire::NewsEvent {
    let kinds = [
        wire::NewsKind::General,
        wire::NewsKind::Crypto,
        wire::NewsKind::Political,
    ];
    let items = (0..50usize)
        .map(|i| wire::NewsItem {
            id: format!("tg-news-{i:04}"),
            kind: kinds[i % kinds.len()],
            channel: Some("macro_wire".to_owned()),
            title: Some(format!("Breaking Macro Update #{i}")),
            content: format!(
                "Central bank liquidity update #{i}: treasury yields adjusted following release."
            ),
            url: Some(format!("https://t.me/macro_wire/{}", 10_000 + i)),
            published_at_ms: 1_750_000_000_000 + (i as i64) * 1_000,
        })
        .collect();
    wire::NewsEvent::Snapshot(items)
}

fn make_wire_x_feed_repost_quote() -> wire::XFeedEvent {
    let make_content = |post_id: u64, user_id: u64| wire::XPostContent {
        post_id,
        timestamp_ms: 1_750_000_000_000,
        x_user_id: user_id,
        text_segments: vec![
            wire::XTextSegment {
                text: "Liquidity flow commentary with chart ".to_owned(),
                url: None,
            },
            wire::XTextSegment {
                text: "example.com/chart".to_owned(),
                url: Some("https://example.com/chart".to_owned()),
            },
        ],
        media: vec![wire::XMedia::Image {
            image_url: format!("https://pbs.twimg.com/media/{post_id}.jpg"),
            width: 1920,
            height: 1080,
        }],
    };
    let make_profile = |id: u64, handle: &str| wire::XUserProfile {
        x_user_id: id,
        username: handle.to_owned(),
        display_name: format!("{handle} display"),
        avatar_url: format!("https://pbs.twimg.com/profile_images/{id}/avatar.jpg"),
        verified: true,
        revision: 4,
        description: "Macro & crypto commentary".to_owned(),
        followers_count: 250_000,
        following_count: 300,
        protected: false,
    };
    wire::XFeedEvent::Post {
        post: wire::XPost {
            content: make_content(300, 1001),
            edit_root_id: 300,
            is_self_thread: true,
            is_backfill: false,
            stage: 2,
            reference: Some(wire::XPostReference::Repost(wire::XRepostedPost {
                content: make_content(200, 1002),
                quote: Some(make_content(100, 1003)),
            })),
        },
        profiles: vec![
            make_profile(1001, "macro_desk"),
            make_profile(1002, "rates_watch"),
            make_profile(1003, "fx_flows"),
        ],
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();
    let now_secs = 1_750_000_000i64;

    let client_frame = wire::ClientFrame {
        id: 42,
        request: wire::ClientRequest::SetSubscriptions {
            topics: vec![
                wire::Topic::News,
                wire::Topic::MarketIndicesCatalog,
                wire::Topic::MarketIndex("SPX".to_owned()),
                wire::Topic::CryptoEtf,
                wire::Topic::EconomicCalendar,
                wire::Topic::FearAndGreed,
                wire::Topic::EthereumWallet,
                wire::Topic::SolanaWallet,
                wire::Topic::XFeed,
            ],
        },
    };
    let mut enc_buf = bitcode::Buffer::new();
    suite.measure_batched_us("kytrix_wire_encode_client_frame_us", 128, 64, 10.0, || {
        let bytes = encode_client_frame_into(black_box(&client_frame), &mut enc_buf).unwrap();
        black_box(bytes);
    });

    let mut prep_buf = bitcode::Buffer::new();
    let mut dec_buf = bitcode::Buffer::new();

    let x_posts_frame = wire::ServerFrame::Response {
        id: 7,
        result: Ok(wire::ResponsePayload::XPosts(make_wire_x_posts_batch_50())),
    };
    let x_posts_bytes = encode_server_frame_into(&x_posts_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_x_posts_batch_50_us",
        32,
        32,
        200.0,
        || {
            let decoded =
                decode_server_frame_with(black_box(&x_posts_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );
    suite.measure_batched_us(
        "kytrix_wire_decode_x_posts_batch_50_model_us",
        32,
        32,
        200.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&x_posts_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let etf_frame =
        wire::ServerFrame::Push(wire::PushEvent::CryptoEtf(make_wire_crypto_etf_full()));
    let etf_bytes = encode_server_frame_into(&etf_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_crypto_etf_full_us",
        32,
        32,
        500.0,
        || {
            let decoded = decode_server_frame_with(black_box(&etf_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );
    suite.measure_batched_us(
        "kytrix_wire_decode_crypto_etf_full_model_us",
        32,
        32,
        500.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&etf_bytes), &mut dec_buf, now_secs).unwrap();
            black_box(decoded);
        },
    );

    let cal_4k_frame =
        wire::ServerFrame::Push(wire::PushEvent::EconomicCalendar(make_wire_calendar_4k()));
    let cal_4k_bytes = encode_server_frame_into(&cal_4k_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_economic_calendar_4k_us",
        16,
        24,
        7_000.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&cal_4k_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let cal_detail_frame = wire::ServerFrame::Response {
        id: 8,
        result: Ok(wire::ResponsePayload::EconomicCalendarDetail(
            make_wire_calendar_detail_60(),
        )),
    };
    let cal_detail_bytes = encode_server_frame_into(&cal_detail_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_economic_calendar_detail_60_us",
        64,
        48,
        50.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&cal_detail_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let fng_dual_frame = wire::ServerFrame::Push(wire::PushEvent::FearAndGreed(
        make_wire_fear_and_greed_dual_market(),
    ));
    let fng_dual_bytes = encode_server_frame_into(&fng_dual_frame, &mut prep_buf);
    assert!(
        fng_dual_bytes.len() <= 131_072,
        "fear and greed wire size {} exceeds 131072",
        fng_dual_bytes.len()
    );
    suite.measure_batched_us(
        "kytrix_wire_decode_fear_and_greed_dual_market_us",
        16,
        32,
        2_000.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&fng_dual_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let catalog_256_frame = wire::ServerFrame::Push(wire::PushEvent::MarketIndicesCatalog(
        make_wire_market_indices_catalog_256(),
    ));
    let catalog_256_bytes = encode_server_frame_into(&catalog_256_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_market_indices_catalog_256_us",
        32,
        32,
        350.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&catalog_256_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let intraday_240_frame = wire::ServerFrame::Push(wire::PushEvent::MarketIndexIntraday(
        make_wire_market_index_intraday_240(),
    ));
    let intraday_240_bytes = encode_server_frame_into(&intraday_240_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_market_index_intraday_240_us",
        64,
        48,
        60.0,
        || {
            let decoded =
                decode_server_frame_with(black_box(&intraday_240_bytes), &mut dec_buf).unwrap();
            black_box(decoded);
        },
    );
    suite.measure_batched_us(
        "kytrix_wire_decode_market_index_intraday_240_model_us",
        64,
        48,
        60.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&intraday_240_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let baseline_bytes = include_bytes!("../assets/market_calendar_baseline.json");
    let keyring = PublishKeyring::production_default();
    suite.measure_batched_us(
        "kytrix_publish_p256_open_calendar_envelope_us",
        16,
        32,
        600.0,
        || {
            let opened = open_signed_envelope::<MarketCalendarDocument>(
                black_box(baseline_bytes),
                CALENDAR_ARTIFACT_PATH,
                0,
                black_box(&keyring),
            )
            .unwrap();
            black_box(opened);
        },
    );

    let opened_cal = open_signed_envelope::<MarketCalendarDocument>(
        baseline_bytes,
        CALENDAR_ARTIFACT_PATH,
        0,
        &keyring,
    )
    .unwrap();
    let baseline_doc = opened_cal.payload.clone();
    let baseline_rev = opened_cal.revision;
    let compiled_cal = CompiledMarketCalendar::compile(opened_cal.revision, opened_cal.payload)
        .expect("baseline calendar compiles");
    let eval_now = Timestamp::from_second(1_797_782_400).unwrap();
    let mut eval_all_out = Vec::with_capacity(compiled_cal.market_count());
    suite.measure_batched_us("kytrix_calendar_eval_12_markets_us", 64, 48, 15.0, || {
        compiled_cal.evaluate_all_into(black_box(eval_now), &mut eval_all_out);
        black_box(&eval_all_out);
    });

    let pinned_mics = [
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("FX"),
    ];
    let mut pinned_out = Default::default();
    let _ = compiled_cal.evaluate_pinned_into(&pinned_mics, eval_now, &mut pinned_out);
    suite.measure_batched_us(
        "kytrix_calendar_eval_4_pinned_fast_path_us",
        64,
        48,
        5.0,
        || {
            let next_ts = compiled_cal.evaluate_pinned_into(
                black_box(&pinned_mics),
                black_box(eval_now),
                &mut pinned_out,
            );
            black_box((next_ts, &pinned_out));
        },
    );

    let pinned_5_mics = [
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("XHKG"),
        SmolStr::new_static("FX"),
    ];
    let mut pinned_5_out = PinnedMarketEvalVec::new();
    let _ = compiled_cal.evaluate_pinned_into(&pinned_5_mics, eval_now, &mut pinned_5_out);
    suite.measure_batched_us(
        "kytrix_calendar_eval_5_pinned_fast_path_us",
        64,
        48,
        5.0,
        || {
            let next_ts = compiled_cal.evaluate_pinned_into(
                black_box(&pinned_5_mics),
                black_box(eval_now),
                &mut pinned_5_out,
            );
            black_box((next_ts, &pinned_5_out));
        },
    );

    let wallet_eth_frame =
        wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "evt-eth-bench-1".to_owned(),
            tx_hash: "0xabcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
                .to_owned(),
            from_address: Some("0x1111111111111111111111111111111111111111".to_owned()),
            to_address: Some("0x2222222222222222222222222222222222222222".to_owned()),
            amount: "1250.75".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: Some("0xA0B86991C6218B36C1D19D4A2E9EB0CE3606EB48".to_owned()),
            token_decimals: Some(6),
            asset_kind: wire::WalletAssetKind::Erc20,
            tx_kind: wire::WalletTxKind::Swap,
            usd_value: Some(1_250.75),
            timestamp_ms: 1_750_000_011_000,
        }));
    let wallet_eth_bytes = encode_server_frame_into(&wallet_eth_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_wallet_transfer_eth_us",
        64,
        48,
        8.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&wallet_eth_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let wallet_sol_frame =
        wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(wire::WalletTransfer {
            chain: wire::WalletChain::Solana,
            event_id: "evt-sol-bench-1".to_owned(),
            tx_hash: "4mint789abcdefghijk1234567890".to_owned(),
            from_address: Some("So11111111111111111111111111111111111111112".to_owned()),
            to_address: Some("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned()),
            amount: "500.0".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: Some("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned()),
            token_decimals: Some(6),
            asset_kind: wire::WalletAssetKind::Spl,
            tx_kind: wire::WalletTxKind::Mint,
            usd_value: Some(500.0),
            timestamp_ms: 1_750_000_012_000,
        }));
    let wallet_sol_bytes = encode_server_frame_into(&wallet_sol_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_wallet_transfer_sol_us",
        64,
        48,
        8.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&wallet_sol_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let session_6_frame = wire::ServerFrame::SessionState(make_wire_session_state_6_identities());
    let session_6_bytes = encode_server_frame_into(&session_6_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_session_state_6_identities_us",
        64,
        48,
        15.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&session_6_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let resolve_frame = wire::ClientFrame {
        id: 77,
        request: wire::ClientRequest::ResolveXHandle {
            handle_or_url: "vitalikbuterin".to_owned(),
        },
    };
    suite.measure_batched_us(
        "kytrix_wire_encode_resolve_x_handle_us",
        128,
        64,
        20.0,
        || {
            let bytes = encode_client_frame_into(black_box(&resolve_frame), &mut enc_buf).unwrap();
            black_box(bytes);
        },
    );

    let resolved_profile_frame = wire::ServerFrame::Response {
        id: 78,
        result: Ok(wire::ResponsePayload::XResolvedProfile(
            wire::XUserProfile {
                x_user_id: 295_218_901,
                username: "vitalikbuterin".to_owned(),
                display_name: "vitalik.eth".to_owned(),
                avatar_url: "https://pbs.twimg.com/profile_images/295218901/avatar.jpg".to_owned(),
                verified: true,
                revision: 5,
                description: "Ethereum & cryptography".to_owned(),
                followers_count: 5_400_000,
                following_count: 350,
                protected: false,
            },
        )),
    };
    let resolved_profile_bytes = encode_server_frame_into(&resolved_profile_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_x_resolved_profile_us",
        64,
        48,
        25.0,
        || {
            let decoded = decode_server_frame_model(
                black_box(&resolved_profile_bytes),
                &mut dec_buf,
                now_secs,
            )
            .unwrap();
            black_box(decoded);
        },
    );

    let x_selections_200: Vec<wire::XSelection> = (1u64..=200)
        .map(|i| wire::XSelection {
            x_user_id: 1_000_000 + i,
            status: if i % 5 == 0 {
                wire::XSelectionStatus::PausedByQuota
            } else {
                wire::XSelectionStatus::Active
            },
            swaps_used_30d: (i % 4) as u32,
            swaps_limit_30d: 9,
            created_at_ms: 1_750_000_000_000 + (i as i64) * 1_000,
            updated_at_ms: 1_750_000_100_000 + (i as i64) * 1_000,
            profile: Some(wire::XUserProfile {
                x_user_id: 1_000_000 + i,
                username: format!("account_{i}"),
                display_name: format!("Account {i}"),
                avatar_url: format!("https://pbs.twimg.com/profile_images/{i}/avatar.jpg"),
                verified: i % 2 == 0,
                revision: 2,
                description: "Macro & crypto commentary".to_owned(),
                followers_count: 1_000 * i,
                following_count: 100,
                protected: false,
            }),
        })
        .collect();
    let x_selections_200_frame = wire::ServerFrame::Response {
        id: 79,
        result: Ok(wire::ResponsePayload::XSelections(x_selections_200)),
    };
    let x_selections_200_bytes = encode_server_frame_into(&x_selections_200_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_x_selections_200_us",
        32,
        32,
        250.0,
        || {
            let decoded = decode_server_frame_model(
                black_box(&x_selections_200_bytes),
                &mut dec_buf,
                now_secs,
            )
            .unwrap();
            black_box(decoded);
        },
    );

    let quote_frame =
        wire::ServerFrame::Push(wire::PushEvent::MarketIndexQuote(wire::MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: 5_980.25,
            open_price: 5_960.0,
            high_price: 5_992.5,
            low_price: 5_951.75,
            prev_close_price: 5_958.5,
            change_pct: 0.365,
            is_trading: true,
            timestamp_ms: 1_750_000_002_000,
        }));
    let quote_bytes = encode_server_frame_into(&quote_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_market_index_quote_us",
        128,
        64,
        5.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&quote_bytes), &mut dec_buf, now_secs).unwrap();
            black_box(decoded);
        },
    );

    let news_50_frame =
        wire::ServerFrame::Push(wire::PushEvent::News(make_wire_news_snapshot_50()));
    let news_50_bytes = encode_server_frame_into(&news_50_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_news_snapshot_50_us",
        32,
        32,
        120.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&news_50_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let x_feed_repost_frame =
        wire::ServerFrame::Push(wire::PushEvent::XFeed(make_wire_x_feed_repost_quote()));
    let x_feed_repost_bytes = encode_server_frame_into(&x_feed_repost_frame, &mut prep_buf);
    suite.measure_batched_us(
        "kytrix_wire_decode_x_feed_post_repost_quote_us",
        64,
        48,
        40.0,
        || {
            let decoded =
                decode_server_frame_model(black_box(&x_feed_repost_bytes), &mut dec_buf, now_secs)
                    .unwrap();
            black_box(decoded);
        },
    );

    let model_news_50 = NewsEvent::Snapshot(
        (0..50usize)
            .map(|i| NewsItem {
                id: SmolStr::new(format!("news-{i:04}")),
                kind: NewsKind::Crypto,
                channel: Some(SmolStr::new_static("macro_wire")),
                title: Some(SmolStr::new(format!("Headline #{i}"))),
                content: SmolStr::new(format!("Detailed news payload body for entry #{i}")),
                url: Some(SmolStr::new(format!("https://t.me/macro_wire/{i}"))),
                published_at_ms: UnixMillis::new(1_750_000_000_000 + (i as i64) * 1_000).unwrap(),
            })
            .collect(),
    );
    let mut news_cache = ReplayCache::new();
    suite.measure_batched_us(
        "kytrix_replay_cache_news_snapshot_50_us",
        64,
        48,
        15.0,
        || {
            news_cache.apply_news(black_box(&model_news_50));
            black_box(news_cache.replay_news());
        },
    );

    let quote_burst_256: Vec<DecodedPushEvent> = (0..256usize)
        .map(|i| {
            DecodedPushEvent::MarketIndexQuote(MarketIndexQuote {
                code: SmolStr::new(format!("IDX{i:03}")),
                last_price: FiniteF64::new(1000.0 + i as f64).unwrap(),
                open_price: FiniteF64::new(995.0 + i as f64).unwrap(),
                high_price: FiniteF64::new(1010.0 + i as f64).unwrap(),
                low_price: FiniteF64::new(990.0 + i as f64).unwrap(),
                prev_close_price: FiniteF64::new(998.0 + i as f64).unwrap(),
                change_pct: FiniteF64::new(0.2).unwrap(),
                is_trading: true,
                timestamp_ms: UnixMillis::new(1_750_000_000_000 + i as i64).unwrap(),
            })
        })
        .collect();
    let active_128: AHashSet<SubscriptionTopic> = (0..128usize)
        .map(|i| SubscriptionTopic::MarketIndex(SmolStr::new(format!("IDX{i:03}"))))
        .collect();
    let mut quote_cache = ReplayCache::new();
    suite.measure_batched_us(
        "kytrix_replay_cache_quote_burst_256_us",
        32,
        32,
        80.0,
        || {
            for ev in &quote_burst_256 {
                quote_cache.apply_push(black_box(ev));
            }
            quote_cache.retain_topics(black_box(&active_128));
            black_box(quote_cache.market_index_quotes_len());
        },
    );

    let dpop_key = DpopKey::generate();
    suite.measure_batched_us("kytrix_auth_dpop_sign_proof_us", 32, 32, 200.0, || {
        let proof = dpop_key.sign_proof(
            black_box("POST"),
            black_box("https://api.kytrix.xyz/v1/account/dashboard-handoff?foo=1#bar"),
            black_box(Some("access_token_sample_for_dpop_ath_benchmark")),
            black_box(Some("server_nonce_0123456789abcdef")),
            black_box(now_secs),
        );
        black_box(proof);
    });

    let cb_code = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijk01234A";
    let cb_state = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFQ";
    let cb_host = "127.0.0.1:45678";
    let cb_request = format!(
        "GET /oauth/callback?code={cb_code}&state={cb_state} HTTP/1.1\r\nHost: {cb_host}\r\nUser-Agent: Mozilla/5.0\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
    );
    suite.measure_batched_us(
        "kytrix_auth_parse_loopback_callback_us",
        128,
        64,
        5.0,
        || {
            let parsed = parse_callback_request(
                black_box(cb_request.as_bytes()),
                black_box(cb_host),
                black_box(cb_state),
            )
            .unwrap();
            black_box(parsed);
        },
    );

    suite.measure_batched_us(
        "kytrix_publish_compile_calendar_baseline_us",
        16,
        32,
        500.0,
        || {
            let compiled = CompiledMarketCalendar::compile(
                black_box(baseline_rev),
                black_box(baseline_doc.clone()),
            )
            .unwrap();
            black_box(compiled);
        },
    );

    suite.finish();
}
