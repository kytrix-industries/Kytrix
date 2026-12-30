use std::{
    hint::black_box,
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use bytes::Bytes;
use data_core::{decimal::Decimal, stream::PushOutcome, time::UnixMillis};
use i18n::locale::Locale;
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{
    domains::{
        XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch, XSelection,
        XSelectionStatus, XTextSegment, XUserProfile,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::VenueLoadState,
    instrument::{CatalogSnapshot, Instrument, ListingInfo, ListingKey, QuantityKind},
    market::{Candle, EquitySnapshot, EquityTradeStatus, Ticker},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT,
        ScopeDescriptor, VenueId, VenueMask, VenueRoute,
    },
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    canvas::CanvasContent,
    controls::sparkline::{SparklineData, SparklineStyle, build_sparkline_canvas_into},
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, clamp_f32, px},
    perf::PerfSuite,
    resources::decode_image_bytes,
    theme::Theme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_x_feed::{
    clock::{MILLIS_PER_DAY, ManualXFeedClock, XFeedClock},
    config::{XFeedConfig, XFeedMarketConfig},
    engine::{MAX_SESSION_POSTS, XFeedEngine},
    entities::{SpotCatalogIndex, extract_post_entities},
    market::{CANDLE_BAR_DURATION_MS, SparklinePoint, SparklineSeries, SpotQuote},
    media::{AVATAR_MAX_DIM_PX, downscale_center_crop_square},
    sound::X_FEED_SOUND_CUES,
    text::{SPARKLINE_CHART_H_PX, SPARKLINE_CHART_W_PX},
    translation::XFeedTranslationController,
    ui_types::{InspectorPresentation, ToolbarPopoverKind},
    widget::XFeedWidget,
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn entitled_session() -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn make_png_bytes(width: u32, height: u32, seed: u8) -> Bytes {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            img.put_pixel(
                x,
                y,
                Rgba([
                    ((x + u32::from(seed) * 17) % 256) as u8,
                    ((y + u32::from(seed) * 31) % 256) as u8,
                    ((x + y + u32::from(seed) * 43) % 256) as u8,
                    255,
                ]),
            );
        }
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("png");
    Bytes::from(buf.into_inner())
}

fn spot_listing(venue: VenueId, scope: &'static str, base: &str, quote: &str) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let inst = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    ListingInfo::new(
        inst.listing_key(route),
        inst,
        SmolStr::new(format!("{base}{quote}")),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::EMPTY
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers)
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::BatchEquitySnapshots),
    )
}

fn make_24h_candles(now_ms: i64, start_cents: i64, delta_cents: i64) -> Vec<Candle> {
    let base_ts = now_ms - 48 * CANDLE_BAR_DURATION_MS;
    (0..48)
        .map(|i| {
            let idx = i as i64;
            let open_c = (start_cents + idx * delta_cents).max(10);
            let close_c = (open_c + delta_cents).max(10);
            Candle {
                open_time: ts(base_ts + idx * CANDLE_BAR_DURATION_MS),
                open: Decimal::new(open_c, 2),
                high: Decimal::new(open_c.max(close_c) + 20, 2),
                low: Decimal::new((open_c.min(close_c) - 20).max(5), 2),
                close: Decimal::new(close_c, 2),
                volume: Decimal::new(500, 0),
                quote_volume: Decimal::new(50_000, 0),
                is_closed: true,
            }
        })
        .collect()
}

fn setup_market_hub(now_ms: UnixMillis) -> (Arc<InMemoryMarketHub>, CatalogSnapshot) {
    let hub = Arc::new(InMemoryMarketHub::new());
    let bn_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let listings = vec![
        spot_listing(VenueId::Binance, BINANCE_SPOT, "BTC", "USDT"),
        spot_listing(VenueId::Binance, BINANCE_SPOT, "ETH", "USDT"),
        spot_listing(VenueId::Binance, BINANCE_SPOT, "TAO", "USDT"),
        spot_listing(VenueId::Binance, BINANCE_SPOT, "DOGE", "USDT"),
        spot_listing(VenueId::Binance, BINANCE_SPOT, "COIN", "USDT"),
        spot_listing(VenueId::Okx, OKX_SPOT, "BTC", "USDT"),
        spot_listing(VenueId::Okx, OKX_SPOT, "TAO", "USDT"),
        spot_listing(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT, "BTC", "USDC"),
        spot_listing(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT, "HYPE", "USDC"),
        spot_listing(VenueId::Longbridge, LONGBRIDGE_US, "NVDA", "USD"),
        spot_listing(VenueId::Longbridge, LONGBRIDGE_US, "COIN", "USD"),
    ];

    let caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers)
        .with(CapabilityId::Candlesticks)
        .with(CapabilityId::BatchEquitySnapshots);
    let scopes = vec![
        ScopeDescriptor {
            route: bn_spot.clone(),
            capabilities: caps,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_spot.clone(),
            capabilities: caps,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_spot.clone(),
            capabilities: caps,
            has_catalog: true,
        },
        ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: caps,
            has_catalog: true,
        },
    ];
    let snap = CatalogSnapshot::new(2, scopes.clone(), listings.clone());
    hub.set_catalog(scopes, listings.clone());

    let now = now_ms.as_i64();
    {
        let mut st = hub.state.write();
        let make_t = |key: &ListingKey, open: i64, last: i64| Ticker {
            listing: key.clone(),
            timestamp: ts(now),
            monotonic_id: Some(1),
            open: Decimal::new(open, 2),
            high: None,
            low: None,
            last: Decimal::new(last, 2),
            volume: Decimal::new(2_000, 0),
            quote_volume: None,
            mark_price: None,
            index_price: None,
        };
        st.all_tickers.insert(
            bn_spot,
            Ok(vec![
                make_t(&listings[0].key, 9_500_000, 9_800_000),
                make_t(&listings[1].key, 340_000, 333_000),
                make_t(&listings[2].key, 52_000, 56_000),
                make_t(&listings[3].key, 3_400, 3_300),
                make_t(&listings[4].key, 28_000, 29_000),
            ]),
        );
        st.all_tickers.insert(
            okx_spot,
            Ok(vec![
                make_t(&listings[5].key, 9_510_000, 9_820_000),
                make_t(&listings[6].key, 51_900, 56_200),
            ]),
        );
        st.all_tickers.insert(
            hl_spot,
            Ok(vec![
                make_t(&listings[7].key, 9_505_000, 9_790_000),
                make_t(&listings[8].key, 2_400, 2_650),
            ]),
        );
        st.equity_snapshots.insert(
            lb_us,
            Ok(vec![
                EquitySnapshot {
                    listing: listings[9].key.clone(),
                    timestamp: ts(now),
                    last: Decimal::new(14_100, 2),
                    prev_close: Some(Decimal::new(13_500, 2)),
                    open: Some(Decimal::new(13_500, 2)),
                    high: None,
                    low: None,
                    volume: Decimal::new(40_000, 0),
                    turnover: None,
                    change_pct: None,
                    market_cap: None,
                    volume_ratio: None,
                    turnover_rate: None,
                    trade_status: EquityTradeStatus::Normal,
                    pre_market: None,
                    post_market: None,
                    overnight: None,
                },
                EquitySnapshot {
                    listing: listings[10].key.clone(),
                    timestamp: ts(now),
                    last: Decimal::new(26_800, 2),
                    prev_close: Some(Decimal::new(27_500, 2)),
                    open: Some(Decimal::new(27_500, 2)),
                    high: None,
                    low: None,
                    volume: Decimal::new(30_000, 0),
                    turnover: None,
                    change_pct: None,
                    market_cap: None,
                    volume_ratio: None,
                    turnover_rate: None,
                    trade_status: EquityTradeStatus::Normal,
                    pre_market: None,
                    post_market: None,
                    overnight: None,
                },
            ]),
        );
        for (idx, info) in listings.iter().enumerate() {
            let delta = if idx % 2 == 0 { 120 } else { -80 };
            st.candles
                .insert(info.key.clone(), Ok(make_24h_candles(now, 50_000, delta)));
        }
    }

    for venue in [
        VenueId::Binance,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Longbridge,
    ] {
        hub.set_venue_state(venue, VenueLoadState::Loaded);
    }

    (hub, snap)
}

fn make_1k_posts(now_ms: UnixMillis) -> (Vec<XPost>, Vec<XUserProfile>, Vec<XSelection>) {
    let base = now_ms.as_i64();
    let profiles: Vec<XUserProfile> = (1u64..=4)
        .map(|id| XUserProfile {
            x_user_id: id,
            username: format_smolstr!("desk_{id}"),
            display_name: format_smolstr!("Desk {id}"),
            avatar_url: format_smolstr!("https://pbs.twimg.com/profile_images/{id}/avatar.png"),
            verified: id % 2 == 1,
            revision: 1,
            description: SmolStr::new_static("Market intelligence desk"),
            followers_count: 50_000,
            following_count: 100,
            protected: false,
        })
        .collect();
    let selections: Vec<XSelection> = profiles
        .iter()
        .cloned()
        .map(|p| XSelection {
            x_user_id: p.x_user_id,
            status: XSelectionStatus::Active,
            swaps_used_30d: 1,
            swaps_limit_30d: 30,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            profile: Some(p),
        })
        .collect();

    let templates = [
        "BREAKING: $BTC spot ETF inflows accelerate while TAO and #Crypto lead volume",
        "Desk flow: $ETH spot orderbooks hold bids across venues as COIN firms #DeFi",
        "AI equities note: NVDA supply chain checks strengthen while $DOGE cools #Markets",
        "Liquidity brief: watching $BTC and $ETH spot depth ahead of US close",
    ];
    let mut posts = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let ts_ms = if i < 600 {
            base - ((i as i64) * 35_000 + 20_000)
        } else {
            base - MILLIS_PER_DAY - (((i - 600) as i64) * 60_000)
        };
        let uid = profiles[i % profiles.len()].x_user_id;
        let media = if i % 10 == 0 {
            vec![XMedia::Image {
                image_url: SmolStr::new_static("https://pbs.twimg.com/media/photo_1.png"),
                width: 640,
                height: 360,
            }]
        } else {
            Vec::new()
        };
        let reference = (i % 12 == 0).then(|| {
            Box::new(XPostReference::Quote(XPostContent {
                post_id: 90_000 + i as u64,
                timestamp_ms: ts(ts_ms - 60_000),
                x_user_id: profiles[(i + 1) % profiles.len()].x_user_id,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new_static("Quoted desk commentary on spot flows."),
                    url: None,
                }],
                media: Vec::new(),
            }))
        });
        posts.push(XPost {
            content: XPostContent {
                post_id: 20_000 + (1_000 - i) as u64,
                timestamp_ms: ts(ts_ms),
                x_user_id: uid,
                text_segments: vec![XTextSegment {
                    text: format_smolstr!("{} #{i:04}", templates[i % templates.len()]),
                    url: None,
                }],
                media,
            },
            edit_root_id: 0,
            is_self_thread: false,
            is_backfill: true,
            stage: 0,
            reference,
        });
    }
    (posts, profiles, selections)
}

fn make_perf_harness(
    hub: Arc<InMemoryKytrixHub>,
    market_hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualXFeedClock>,
    size: (f32, f32),
) -> (WidgetHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&XFeedConfig::default()).expect("cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfXFeed"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let initial_cues = X_FEED_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    let audio = Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub"),
    );
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("perf_acct")));
            host.venue_states.sync_from_directory(market_hub.as_ref());
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub) as Arc<dyn MediaStore>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market_hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&market_hub) as Arc<dyn MarketDataSource>
            );
            services
                .insert::<dyn VenueDirectory>(Arc::clone(&market_hub) as Arc<dyn VenueDirectory>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert(audio);
        },
    );
    (harness, pane_id)
}

fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a XFeedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<XFeedWidget>(pane_id)
        .expect("x_feed widget")
}

fn node_center(h: &WidgetHarness, node: NodeId) -> LogicalPoint {
    let r = h.rect_of(node);
    LogicalPoint::new(
        px(r.origin.x.value() + r.size.width.value() * 0.5),
        px(r.origin.y.value() + r.size.height.value() * 0.5),
    )
}

fn inject_primary_click(h: &mut WidgetHarness, pos: LogicalPoint) {
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
}

fn viewport_center(h: &WidgetHarness, pane_id: &PaneId) -> LogicalPoint {
    let vp = widget_ref(h, pane_id).view().expect("view").rows_viewport();
    node_center(h, vp)
}

fn visible_row_points(h: &WidgetHarness, pane_id: &PaneId) -> Vec<LogicalPoint> {
    let view = widget_ref(h, pane_id).view().expect("view");
    let vp = h.rect_of(view.rows_viewport());
    let vp_top = vp.origin.y.value();
    let vp_bottom = vp_top + vp.size.height.value();
    let mut pts = Vec::new();
    for idx in 0..view.row_slot_count() {
        if view.row_slot_post_id(idx).is_none() {
            continue;
        }
        let Some(root) = view.row_slot_root(idx) else {
            continue;
        };
        let r = h.visual_rect_of(root);
        let top = r.origin.y.value();
        let cy = top + 16.0;
        if top > vp_top + 28.0 && cy < vp_bottom - 8.0 {
            pts.push(LogicalPoint::new(
                px(r.origin.x.value() + (r.size.width.value() * 0.35).min(160.0)),
                px(cy),
            ));
        }
    }
    pts
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let now_ms = ts(1_766_145_600_000);
    let (market_hub, snap) = setup_market_hub(now_ms);
    let (posts_1k, profiles, selections) = make_1k_posts(now_ms);

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session()));
    {
        let mut st = hub.state.write();
        for id in 1u8..=4 {
            st.media.insert(
                format_smolstr!("https://pbs.twimg.com/profile_images/{id}/avatar.png"),
                make_png_bytes(128, 128, id * 9),
            );
        }
        st.media.insert(
            SmolStr::new_static("https://pbs.twimg.com/media/photo_1.png"),
            make_png_bytes(640, 360, 11),
        );
        st.x_selections = Ok(selections);
        st.x_posts = Ok(XPostsBatch {
            posts: posts_1k[..100].to_vec(),
            profiles: profiles.clone(),
        });
    }

    let clock = Arc::new(ManualXFeedClock::new(now_ms));
    let (mut harness, pane_id) = make_perf_harness(
        Arc::clone(&hub),
        Arc::clone(&market_hub),
        Arc::clone(&clock),
        (960.0, 720.0),
    );
    harness.pump_until(Duration::from_secs(3), |_| {
        !hub.state.read().x_producers.is_empty()
    });
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id).engine().posts.len() >= 100
    });
    for chunk in posts_1k[100..].chunks(32) {
        {
            let st = hub.state.read();
            for prod in &st.x_producers {
                for post in chunk {
                    let outcome = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: Vec::new(),
                    });
                    assert_eq!(outcome, PushOutcome::Delivered);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
        harness.pump_frame(16.6);
    }
    harness.pump_until(Duration::from_secs(5), |h| {
        widget_ref(h, &pane_id).engine().posts.len() == MAX_SESSION_POSTS
    });
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id).market().sparklines_version() > 0
    });
    harness.pump_until_idle(80);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let connected = VenueMask::from_slice(&[
            VenueId::Binance,
            VenueId::Okx,
            VenueId::Hyperliquid,
            VenueId::Longbridge,
        ]);
        let index = SpotCatalogIndex::build(&snap, connected, &XFeedMarketConfig::default(), 1);
        let texts: Vec<&str> = posts_1k
            .iter()
            .map(|p| p.content.text_segments[0].text.as_str())
            .collect();

        suite.measure_batched_us("x_feed_entity_spot_extract_1k_us", 2, 15, 1_200.0, || {
            let mut count = 0usize;
            for &t in &texts {
                let res = extract_post_entities(black_box(t), &index);
                count += res.chips.len();
            }
            black_box(count);
        });

        let mut proj_engine = XFeedEngine::new();
        proj_engine.ingest_posts(posts_1k.clone(), profiles.clone(), UtcOffset::UTC, &index);
        let cfg_plain = XFeedConfig::default();
        let mut cfg_hl = XFeedConfig::default();
        for kw in ["breaking", "etf", "nvda", "tao", "volume", "macro"] {
            cfg_hl.filter.add_highlight_keyword(kw);
        }
        let translations = XFeedTranslationController::new();
        let theme = Theme::dark();
        let queries = ["", "btc", "nvda", ""];
        let mut q_idx = 0usize;
        suite.measure_batched_us("x_feed_projection_rebuild_1k_us", 2, 15, 900.0, || {
            let q = queries[q_idx % queries.len()];
            let active_cfg = if q_idx.is_multiple_of(2) {
                &cfg_plain
            } else {
                &cfg_hl
            };
            q_idx += 1;
            proj_engine.rebuild_projection(
                black_box(active_cfg),
                black_box(q),
                None,
                920.0,
                &translations,
                &theme,
                Locale::En,
            );
            black_box(proj_engine.rows.len());
        });

        let start_ms = now_ms.as_i64() - MILLIS_PER_DAY;
        let end_ms = now_ms.as_i64();
        let mut series_map: ahash::AHashMap<ListingKey, SparklineSeries> = ahash::AHashMap::new();
        let mut quote_map: ahash::AHashMap<ListingKey, SpotQuote> = ahash::AHashMap::new();
        let mut keys = Vec::with_capacity(16);
        let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
        for i in 0..16usize {
            let key = ListingKey::new(route.clone(), format_smolstr!("SYM{i}/USDT"));
            let pts: Vec<SparklinePoint> = (0..48)
                .map(|k| SparklinePoint {
                    timestamp_ms: start_ms + (k as i64) * CANDLE_BAR_DURATION_MS,
                    price: 100.0 + ((k + i) as f64) * 0.25,
                })
                .collect();
            series_map.insert(
                key.clone(),
                SparklineSeries {
                    points: pts,
                    open_ref: 100.0,
                    window_start_ms: start_ms,
                    window_end_ms: end_ms,
                    fetched_at_ms: end_ms,
                    version: 1,
                },
            );
            quote_map.insert(
                key.clone(),
                SpotQuote {
                    last: 105.0,
                    open_or_prev_close: 100.0,
                    change_pct: if i % 2 == 0 { 5.0 } else { -3.0 },
                    timestamp_ms: end_ms,
                    version: 1,
                },
            );
            keys.push((key, start_ms + 43_200_000));
        }
        let mut values_buf = Vec::with_capacity(48);
        let mut canvas_buf = CanvasContent::new();
        suite.measure_batched_us("x_feed_sparkline_batch_16_us", 3, 21, 150.0, || {
            let mut total_layers = 0usize;
            for (key, post_ts_ms) in black_box(&keys) {
                let Some(series) = series_map.get(key) else {
                    continue;
                };
                let quote = quote_map.get(key);
                values_buf.clear();
                values_buf.extend(series.points.iter().map(|pt| pt.price));
                let span = (series.window_end_ms - series.window_start_ms).max(1) as f64;
                let frac = clamp_f32(
                    ((*post_ts_ms - series.window_start_ms) as f64 / span) as f32,
                    0.0,
                    1.0,
                );
                let stroke_color = match quote.map(|q| q.change_pct) {
                    Some(v) if v.is_finite() && v > 0.005 => theme.palette.market_up,
                    Some(v) if v.is_finite() && v < -0.005 => theme.palette.market_down,
                    _ => theme.palette.text_muted,
                };
                build_sparkline_canvas_into(
                    SPARKLINE_CHART_W_PX,
                    SPARKLINE_CHART_H_PX,
                    SparklineData::new(&values_buf)
                        .reference(Some(series.open_ref))
                        .marker_fraction(Some(frac)),
                    SparklineStyle {
                        stroke_color,
                        stroke_width: 1.35,
                        area_top_alpha: 0.16,
                        baseline_color: Some(theme.palette.text_dim.with_opacity(0.45)),
                        show_end_dot: true,
                        marker_color: Some(theme.palette.accent),
                    },
                    &mut canvas_buf,
                );
                total_layers += canvas_buf.layers.len();
            }
            black_box(total_layers);
        });

        let raw_avatar_png = make_png_bytes(256, 256, 7);
        let decoded_256 = decode_image_bytes(&raw_avatar_png).expect("decode 256x256");
        suite.measure_batched_us("x_feed_media_avatar_downscale_us", 3, 21, 250.0, || {
            let out =
                downscale_center_crop_square(black_box(decoded_256.clone()), AVATAR_MAX_DIM_PX)
                    .expect("downscaled");
            black_box(out.width);
        });
    }

    let vp_pos = viewport_center(&harness, &pane_id);
    harness.wheel_px(
        vp_pos.x.value(),
        vp_pos.y.value(),
        0.0,
        24.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);

    let mut sub_dir = false;
    suite.measure_us(
        "x_feed_scroll_sub_row_motion_frame_us",
        3,
        21,
        300.0,
        || {
            sub_dir = !sub_dir;
            let dy = if sub_dir { 4.0 } else { -4.0 };
            harness.headless.inject_input(
                harness.win,
                InputKind::Scroll {
                    position: vp_pos,
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout && !out.did_paint);
            black_box(out.did_paint);
        },
    );

    let mut cross_step = 0usize;
    suite.measure_us("x_feed_scroll_cross_row_frame_us", 3, 21, 1_800.0, || {
        let before_y = widget_ref(&harness, &pane_id).scroll_y();
        let dy = if (cross_step / 6).is_multiple_of(2) {
            240.0
        } else {
            -240.0
        };
        cross_step += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: vp_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        let after_y = widget_ref(&harness, &pane_id).scroll_y();
        assert!((after_y - before_y).abs() > 1.0);
        black_box(out.did_layout);
    });
    harness.pump_until_idle(60);

    harness.wheel_px(
        vp_pos.x.value(),
        vp_pos.y.value(),
        0.0,
        400.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);
    let mut live_seq = 0u64;
    suite.measure_probe_us("x_feed_live_prepend_anchor_frame_us", 1_500.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            live_seq += 1;
            let live_post = XPost {
                content: XPostContent {
                    post_id: 900_000 + live_seq,
                    timestamp_ms: ts(clock.now_ms().as_i64() + (live_seq as i64) * 1_000),
                    x_user_id: profiles[0].x_user_id,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("Live anchor bench $BTC dispatch #{live_seq}"),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                edit_root_id: 0,
                is_self_thread: false,
                is_backfill: false,
                stage: 0,
                reference: None,
            };
            {
                let st = hub.state.read();
                for prod in &st.x_producers {
                    let _ = prod.try_push(XFeedEvent::Post {
                        post: live_post.clone(),
                        profiles: vec![profiles[0].clone()],
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(35));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            clock.advance_ms(2_000);
            harness.pump_until_idle(140);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let jump_visible = widget_ref(&harness, &pane_id)
        .view()
        .expect("view")
        .is_jump_pill_visible();
    if jump_visible {
        let jump_btn = widget_ref(&harness, &pane_id)
            .view()
            .expect("view")
            .jump_pill_node();
        harness.click_node(jump_btn);
        harness.pump_until_idle(60);
    }

    let hover_targets = visible_row_points(&harness, &pane_id);
    assert!(hover_targets.len() >= 2);
    let mut hover_idx = 0usize;
    suite.measure_us("x_feed_row_hover_frame_us", 3, 21, 300.0, || {
        let pos = hover_targets[hover_idx % hover_targets.len()];
        hover_idx += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout && !out.did_paint);
        black_box(out.did_paint);
    });

    let filter_btn = widget_ref(&harness, &pane_id)
        .toolbar()
        .expect("tb")
        .filter_trigger_node();
    let f_pos = node_center(&harness, filter_btn);
    suite.measure_probe_us("x_feed_toolbar_filter_popover_frame_us", 1_200.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            inject_primary_click(&mut harness, f_pos);
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            assert!(out.did_paint);
            assert_eq!(
                widget_ref(&harness, &pane_id)
                    .toolbar()
                    .expect("tb")
                    .active_popover_kind(),
                Some(ToolbarPopoverKind::Filter)
            );
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.key_tap(KeyCode::Escape, Modifiers::empty());
            harness.pump_until_idle(30);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let market_btn = widget_ref(&harness, &pane_id)
        .toolbar()
        .expect("tb")
        .market_trigger_node();
    harness.click_node(market_btn);
    harness.pump_until_idle(40);
    let market_pop = widget_ref(&harness, &pane_id)
        .toolbar()
        .expect("tb")
        .active_popover_panel()
        .expect("market popover");
    let move_up_pos = {
        let node = harness
            .dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label
                        .as_deref()
                        .is_some_and(|l| l.starts_with("Move up OKX"))
            })
            .expect("Move up OKX button")
            .id;
        let _ = market_pop;
        node_center(&harness, node)
    };
    suite.measure_probe_us(
        "x_feed_toolbar_market_popover_reorder_frame_us",
        1_500.0,
        || {
            let iters = if cfg!(debug_assertions) { 3 } else { 15 };
            let mut samples = Vec::with_capacity(iters);
            for round in 0..(2 + iters) {
                inject_primary_click(&mut harness, move_up_pos);
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let elapsed = t0.elapsed();
                black_box(out.did_paint);
                if round >= 2 {
                    samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                }
                harness.pump_until_idle(30);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        },
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(40);

    let first_row_pos = visible_row_points(&harness, &pane_id)[0];
    suite.measure_probe_us("x_feed_detail_inspector_open_frame_us", 1_500.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            inject_primary_click(&mut harness, first_row_pos);
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            assert!(out.did_paint);
            assert_eq!(
                widget_ref(&harness, &pane_id).presentation(),
                InspectorPresentation::Docked
            );
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.key_tap(KeyCode::Escape, Modifiers::empty());
            harness.pump_until_idle(40);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let acc_btn = widget_ref(&harness, &pane_id)
        .toolbar()
        .expect("tb")
        .accounts_btn_node();
    let acc_pos = node_center(&harness, acc_btn);
    suite.measure_probe_us("x_feed_accounts_modal_open_frame_us", 1_500.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            inject_primary_click(&mut harness, acc_pos);
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            assert!(out.did_paint);
            assert!(
                widget_ref(&harness, &pane_id)
                    .accounts_modal_panel()
                    .is_some()
            );
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.key_tap(KeyCode::Escape, Modifiers::empty());
            harness.pump_until_idle(40);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    suite.finish();
}
