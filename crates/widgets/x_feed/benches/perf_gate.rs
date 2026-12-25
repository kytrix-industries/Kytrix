use std::{
    hint::black_box,
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use bytes::Bytes;
use data_core::{
    download::{BoxFuture, LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{
    domains::{
        XFeedEvent, XMedia, XPost, XPostContent, XPostsBatch, XSelection, XSelectionStatus,
        XTextSegment, XUserProfile,
    },
    error::KytrixError,
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use ui::{
    event::{InputKind, Modifiers, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    text::shaper::TextShaper,
    theme::Theme,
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
    alerts::{AlertCandidate, AlertEngine},
    clock::{ManualXFeedClock, XFeedClock},
    config::{AlertConfig, AlertScope, FeedLayoutMode, MediaDisplayMode, XFeedConfig},
    engine::{
        CompiledFilter, TweetTextLink, XFeedEngine, find_highlight_ranges,
        merge_links_and_highlights,
    },
    sound::X_FEED_SOUND_CUES,
    translate::TranslationCache,
    view::counters::{reset_x_feed_render_counters, x_feed_render_counters},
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
            x_feed: 20,
        },
        next_change_at: None,
    }
}

fn encode_png(w: u32, h: u32) -> Bytes {
    let img = RgbaImage::from_pixel(w, h, Rgba([60, 140, 220, 255]));
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .expect("png");
    Bytes::from(buf)
}

fn make_500_posts(now_ms: i64) -> (Vec<XPost>, Vec<XUserProfile>, Vec<XSelection>) {
    let mut profiles = Vec::with_capacity(12);
    let mut selections = Vec::with_capacity(12);
    let now = ts(now_ms);
    for uid in 1..=12_u64 {
        let p = XUserProfile {
            x_user_id: uid,
            username: format_smolstr!("trader_{uid}"),
            display_name: format_smolstr!("Trader {uid}"),
            avatar_url: format_smolstr!("https://pbs.twimg.com/profile/{uid}.png"),
            verified: true,
            revision: 1,
            description: format_smolstr!("Macro desk #{uid}"),
            followers_count: 10_000 + uid * 100,
            following_count: 200,
            protected: false,
        };
        selections.push(XSelection {
            x_user_id: uid,
            status: XSelectionStatus::Active,
            swaps_used_30d: 0,
            swaps_limit_30d: 30,
            created_at_ms: now,
            updated_at_ms: now,
            profile: Some(p.clone()),
        });
        profiles.push(p);
    }

    let mut posts = Vec::with_capacity(500);
    for i in 0..500_u64 {
        let post_id = 1_000 + i;
        let uid = (i % 12) + 1;
        let ts_ms = now_ms - (500 - i as i64) * 1_000;
        let body = if i.is_multiple_of(3) {
            format!(
                "Macro CPI print #{i} BTC ETF liquidity shift https://x.com/i/web/status/{post_id}"
            )
        } else {
            format!("Desk note #{i}: steady volume and ETF flows across venues")
        };
        let mut p = XPost {
            content: XPostContent {
                post_id,
                timestamp_ms: ts(ts_ms),
                x_user_id: uid,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new(body),
                    url: None,
                }],
                media: Vec::new(),
            },
            edit_root_id: post_id,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        };
        if i % 10 == 0 {
            p.content.media.push(XMedia::Image {
                image_url: format_smolstr!("https://pbs.twimg.com/media/{post_id}.png"),
                width: 800,
                height: 600,
            });
        }
        posts.push(p);
    }
    (posts, profiles, selections)
}

struct BenchTranslator {
    avail_tx: watch::Sender<LocalTranslationStatus>,
}

impl BenchTranslator {
    fn new() -> Self {
        let (avail_tx, _) = watch::channel(LocalTranslationStatus::Ready);
        Self { avail_tx }
    }
}

impl LocalTranslator for BenchTranslator {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[{target_language}] {v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for BenchTranslator {
    fn status(&self) -> LocalTranslationStatus {
        *self.avail_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.avail_tx.subscribe()
    }
}

struct GatedMediaStore {
    inner: Arc<InMemoryKytrixHub>,
    gate_tx: watch::Sender<bool>,
    armed: AtomicBool,
    fetch_started: AtomicBool,
    fetch_finished: AtomicBool,
}

impl GatedMediaStore {
    fn new(inner: Arc<InMemoryKytrixHub>) -> Self {
        let (gate_tx, _) = watch::channel(true);
        Self {
            inner,
            gate_tx,
            armed: AtomicBool::new(false),
            fetch_started: AtomicBool::new(false),
            fetch_finished: AtomicBool::new(false),
        }
    }

    fn arm(&self) {
        self.fetch_started.store(false, Ordering::Release);
        self.fetch_finished.store(false, Ordering::Release);
        self.armed.store(true, Ordering::Release);
        let _ = self.gate_tx.send(false);
    }

    fn release(&self) {
        self.armed.store(false, Ordering::Release);
        let _ = self.gate_tx.send(true);
    }
}

impl MediaStore for GatedMediaStore {
    fn fetch<'a>(
        &'a self,
        url: &'a str,
        bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        let mut rx = self.gate_tx.subscribe();
        let is_bench_target = self.armed.load(Ordering::Acquire) && url.contains("/bench_");
        Box::pin(async move {
            let res = self.inner.fetch(url, bypass_cache, cancel).await;
            if is_bench_target {
                self.fetch_started.store(true, Ordering::Release);
                let _ = rx.wait_for(|open| *open).await;
                self.fetch_finished.store(true, Ordering::Release);
            }
            res
        })
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        self.inner.evict(url)
    }
}

fn make_perf_harness(
    hub: Arc<InMemoryKytrixHub>,
    media_store: Arc<GatedMediaStore>,
    clock: Arc<ManualXFeedClock>,
    translator: Arc<dyn LocalTranslationService>,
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
            config: Some(VersionedWidgetConfig::encode(&XFeedConfig::default()).expect("enc")),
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
                    preset_idx: preset_index(desc.default_preset).expect("preset"),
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
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(media_store as Arc<dyn MediaStore>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert::<dyn LocalTranslationService>(translator);
            services.insert(audio);
        },
    );
    (harness, pane_id)
}

fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a XFeedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<XFeedWidget>(pane_id)
        .expect("x_feed")
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let now_ms = 1_750_000_000_000_i64;
    let (posts_500, profiles, selections) = make_500_posts(now_ms);
    let png_bytes = encode_png(16, 16);

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session()));
    {
        let mut st = hub.state.write();
        st.x_selections = Ok(selections);
        st.x_posts = Ok(XPostsBatch {
            posts: posts_500.clone(),
            profiles: profiles.clone(),
        });
        for p in &profiles {
            st.media.insert(p.avatar_url.clone(), png_bytes.clone());
        }
    }

    let media_store = Arc::new(GatedMediaStore::new(Arc::clone(&hub)));
    let clock = Arc::new(ManualXFeedClock::new(ts(now_ms)));
    let translator: Arc<dyn LocalTranslationService> = Arc::new(BenchTranslator::new());
    let (mut harness, pane_id) = make_perf_harness(
        Arc::clone(&hub),
        Arc::clone(&media_store),
        Arc::clone(&clock),
        Arc::clone(&translator),
        (1080.0, 720.0),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        !widget_ref(h, &pane_id).engine().is_empty()
    });
    harness.pump_until_idle(180);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let batch_500 = XPostsBatch {
            posts: posts_500.clone(),
            profiles,
        };
        let default_filter = CompiledFilter::from_config(&XFeedConfig::default(), "");
        suite.measure_batched_us("x_feed_engine_ingest_500_posts_us", 2, 15, 800.0, || {
            let mut eng = XFeedEngine::new();
            eng.accept_batch(black_box(batch_500.clone()), &default_filter, false, false);
            black_box(eng.visible_len());
        });

        let mut filter_engine = XFeedEngine::new();
        filter_engine.accept_batch(batch_500.clone(), &default_filter, false, false);

        let mut edit_round = 0_u64;
        let mut edit_eng = XFeedEngine::new();
        edit_eng.accept_batch(batch_500, &default_filter, false, false);
        let mut edit_template = XPostsBatch {
            posts: posts_500
                .iter()
                .map(|p| {
                    let mut c = p.clone();
                    c.edit_root_id = p.content.post_id;
                    c
                })
                .collect(),
            profiles: Vec::new(),
        };
        suite.measure_batched_us("x_feed_engine_edit_upsert_500_us", 2, 15, 400.0, || {
            edit_round += 1;
            let offset = edit_round * 1_000;
            for (idx, p) in edit_template.posts.iter_mut().enumerate() {
                p.content.post_id = 10_000 + offset + idx as u64;
            }
            edit_eng.accept_batch(
                black_box(edit_template.clone()),
                &default_filter,
                false,
                true,
            );
            black_box(edit_eng.visible_len());
        });
        let vip_kw_cfg = XFeedConfig {
            vip_accounts: vec![1, 2, 3],
            highlight_keywords: vec![
                SmolStr::new_static("cpi"),
                SmolStr::new_static("btc"),
                SmolStr::new_static("etf"),
            ],
            discard_keywords: vec![SmolStr::new_static("spam")],
            ..XFeedConfig::default()
        };
        let vip_filter = CompiledFilter::from_config(&vip_kw_cfg, "liquidity");
        let mut f_toggle = false;
        suite.measure_batched_us(
            "x_feed_engine_filter_500_keywords_vip_us",
            5,
            25,
            100.0,
            || {
                f_toggle = !f_toggle;
                let f = if f_toggle {
                    &vip_filter
                } else {
                    &default_filter
                };
                filter_engine.rebuild_visible(black_box(f));
                black_box(filter_engine.visible_len());
            },
        );
        filter_engine.rebuild_visible(&default_filter);

        let sample_texts: Vec<(&str, Vec<TweetTextLink>)> = posts_500
            .iter()
            .take(50)
            .map(|p| {
                let txt = p.content.text_segments[0].text.as_str();
                let links = txt
                    .find("https://")
                    .map(|idx| {
                        vec![TweetTextLink {
                            range: idx..txt.len(),
                            url: SmolStr::new(&txt[idx..]),
                        }]
                    })
                    .unwrap_or_default();
                (txt, links)
            })
            .collect();
        let needles = vec![
            SmolStr::new_static("cpi"),
            SmolStr::new_static("btc"),
            SmolStr::new_static("etf"),
        ];
        suite.measure_batched_us("x_feed_engine_span_merge_50_posts_us", 5, 25, 120.0, || {
            let mut total_spans = 0usize;
            for (txt, links) in &sample_texts {
                let hl = find_highlight_ranges(black_box(txt), &needles);
                let merged = merge_links_and_highlights(txt, links, &hl);
                total_spans += merged.len();
            }
            black_box(total_spans);
        });

        let mut shaper = TextShaper::new();
        let theme = Theme::dark();
        let translations = TranslationCache::default();
        filter_engine.height_table.rebuild_heights(
            &filter_engine.visible_rows,
            &filter_engine.posts_by_id,
            420.0,
            FeedLayoutMode::Card,
            MediaDisplayMode::Show,
            &translations,
            &mut shaper,
            &theme,
        );
        suite.measure_batched_us(
            "x_feed_engine_height_table_500_warm_us",
            5,
            25,
            50.0,
            || {
                filter_engine.height_table.rebuild_heights(
                    black_box(&filter_engine.visible_rows),
                    &filter_engine.posts_by_id,
                    420.0,
                    FeedLayoutMode::Card,
                    MediaDisplayMode::Show,
                    &translations,
                    &mut shaper,
                    &theme,
                );
                black_box(filter_engine.height_table.total_height);
            },
        );
    }

    let stage_center = |h: &WidgetHarness| -> LogicalPoint {
        let r = h.rect_of(widget_ref(h, &pane_id).view().list_stage());
        LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() * 0.5),
            px(r.origin.y.value() + r.size.height.value() * 0.5),
        )
    };

    let mut scroll_down = true;
    suite.measure_us("x_feed_scroll_500_frame_us", 3, 21, 750.0, || {
        let pos = stage_center(&harness);
        let before_y = widget_ref(&harness, &pane_id).view().scroll_y();
        if before_y <= 300.0 {
            scroll_down = true;
        } else if before_y >= 2_400.0 {
            scroll_down = false;
        }
        let dy = if scroll_down { 240.0 } else { -240.0 };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        let after_y = widget_ref(&harness, &pane_id).view().scroll_y();
        assert!(out.did_paint, "x_feed_scroll_500_frame_us did not paint");
        assert!(
            (after_y - before_y).abs() > 1.0,
            "x_feed_scroll_500_frame_us did not scroll: before={before_y} after={after_y} dy={dy}"
        );
        black_box(out.did_layout);
    });

    if widget_ref(&harness, &pane_id).view().scroll_y() > 0.0 {
        let pill = widget_ref(&harness, &pane_id).view().jump_pill_node();
        if widget_ref(&harness, &pane_id).view().jump_pill_visible() {
            harness.click_node(pill);
        } else {
            let pos = stage_center(&harness);
            harness.wheel_px(
                pos.x.value(),
                pos.y.value(),
                0.0,
                -5_000.0,
                Modifiers::empty(),
            );
        }
        harness.pump_until_idle(180);
    }

    let mut live_id = 50_000_u64;
    let live_iters = if cfg!(debug_assertions) { 3 } else { 15 };
    suite.measure_probe_us("x_feed_live_post_vip_keyword_frame_us", 1_500.0, || {
        let mut samples = Vec::with_capacity(live_iters);
        for round in 0..(2 + live_iters) {
            live_id += 1;
            let t = clock.advance_ms(1_000);
            let post = XPost {
                content: XPostContent {
                    post_id: live_id,
                    timestamp_ms: t,
                    x_user_id: 1,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("VIP CPI live #{live_id}"),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                edit_root_id: live_id,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            };
            {
                let st = hub.state.read();
                for prod in &st.x_producers {
                    let _ = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: Vec::new(),
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(2));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(us);
            }
            harness.pump_until_idle(180);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let pause_btn = widget_ref(&harness, &pane_id)
        .view()
        .toolbar()
        .pause_button_node();
    harness.click_node(pause_btn);
    harness.pump_until_idle(180);
    suite.measure_probe_us("x_feed_frozen_live_post_hud_only_us", 1_200.0, || {
        let mut samples = Vec::with_capacity(live_iters);
        for round in 0..(2 + live_iters) {
            live_id += 1;
            let t = clock.advance_ms(1_000);
            let post = XPost {
                content: XPostContent {
                    post_id: live_id,
                    timestamp_ms: t,
                    x_user_id: 2,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("Frozen live #{live_id}"),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                edit_root_id: live_id,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            };
            {
                let st = hub.state.read();
                for prod in &st.x_producers {
                    let _ = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: Vec::new(),
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(2));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    harness.click_node(pause_btn);
    harness.pump_until_idle(180);

    let mut rel_tick_seq = 70_000_u64;
    suite.measure_probe_us("x_feed_1hz_relative_time_tick_us", 600.0, || {
        assert!(!widget_ref(&harness, &pane_id).is_frozen());
        rel_tick_seq += 1;
        let anchor_ts = clock.now_ms().as_i64() + 1_000;
        let post = XPost {
            content: XPostContent {
                post_id: rel_tick_seq,
                timestamp_ms: ts(anchor_ts),
                x_user_id: 1,
                text_segments: vec![XTextSegment {
                    text: format_smolstr!("RelTick #{rel_tick_seq}: fresh macro pulse"),
                    url: None,
                }],
                media: Vec::new(),
            },
            edit_root_id: rel_tick_seq,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        };
        {
            let st = hub.state.read();
            for prod in &st.x_producers {
                let _ = prod.try_push(XFeedEvent::Post {
                    post: post.clone(),
                    profiles: Vec::new(),
                });
            }
        }
        harness.pump_until(Duration::from_secs(2), |h| {
            widget_ref(h, &pane_id)
                .engine()
                .post(rel_tick_seq)
                .is_some()
        });
        clock.set_i64(anchor_ts + 12_000);
        harness.pump_until_idle(180);

        let (warmup, iters) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (3usize, 21usize)
        };
        let mut samples = Vec::with_capacity(iters);
        for step in 1..=(warmup + iters) {
            let offset_sec = 12 + step as i64;
            clock.set_i64(anchor_ts + offset_sec * 1_000);
            let updates_before = x_feed_render_counters().relative_time_paint_updates;
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            let updates_after = x_feed_render_counters().relative_time_paint_updates;
            assert!(
                !out.did_layout,
                "x_feed_1hz_relative_time_tick_us triggered layout"
            );
            assert!(
                out.did_paint,
                "x_feed_1hz_relative_time_tick_us did not paint"
            );
            assert!(
                updates_after > updates_before,
                "x_feed_1hz_relative_time_tick_us did not update relative timestamps"
            );
            black_box(out.did_paint);
            if step > warmup {
                samples.push(elapsed_us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    harness.pump_until_idle(180);

    let mut media_seq = 80_000_u64;
    suite.measure_probe_us("x_feed_media_ready_swap_frame_us", 1_200.0, || {
        let mut samples = Vec::with_capacity(live_iters);
        for round in 0..(2 + live_iters) {
            media_seq += 1;
            let url = format_smolstr!("https://pbs.twimg.com/media/bench_{media_seq}.png");
            media_store.arm();
            hub.state
                .write()
                .media
                .insert(url.clone(), png_bytes.clone());
            let t = clock.advance_ms(1_000);
            let post = XPost {
                content: XPostContent {
                    post_id: media_seq,
                    timestamp_ms: t,
                    x_user_id: 1,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("Media swap #{media_seq}"),
                        url: None,
                    }],
                    media: vec![XMedia::Image {
                        image_url: url,
                        width: 800,
                        height: 600,
                    }],
                },
                edit_root_id: media_seq,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            };
            {
                let st = hub.state.read();
                for prod in &st.x_producers {
                    let _ = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: Vec::new(),
                    });
                }
            }
            let wait_start = Instant::now();
            while !media_store.fetch_started.load(Ordering::Acquire) {
                harness.pump_frame(16.6);
                if wait_start.elapsed() > Duration::from_secs(3) {
                    panic!("timed out waiting for active media fetch to start");
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let swaps_before = x_feed_render_counters().media_swaps;
            media_store.release();
            let finish_wait = Instant::now();
            while !media_store.fetch_finished.load(Ordering::Acquire) {
                if finish_wait.elapsed() > Duration::from_secs(2) {
                    panic!("timed out waiting for gated media fetch release");
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            std::thread::sleep(Duration::from_millis(5));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(out.did_paint);
            let swaps_after = x_feed_render_counters().media_swaps;
            assert!(
                swaps_after > swaps_before,
                "timed frame did not drain MediaUpdate::Ready (before={swaps_before}, after={swaps_after})"
            );
            if round >= 2 {
                samples.push(us);
            }
            harness.pump_until_idle(180);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let view_btn = widget_ref(&harness, &pane_id)
        .view()
        .toolbar()
        .view_button_node();
    harness.click_node(view_btn);
    harness.pump_until_idle(180);
    let vpop = widget_ref(&harness, &pane_id)
        .view()
        .active_popup_root()
        .expect("vpop");
    let wire_node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && n.text.as_deref().is_some_and(|t| t == "Wire") && {
                let mut cur = Some(n.id);
                let mut inside = false;
                while let Some(c) = cur {
                    if c == vpop {
                        inside = true;
                        break;
                    }
                    cur = harness.window().parent(c);
                }
                inside
            }
        })
        .expect("wire option");
    let cards_node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible && n.text.as_deref().is_some_and(|t| t == "Cards") && {
                let mut cur = Some(n.id);
                let mut inside = false;
                while let Some(c) = cur {
                    if c == vpop {
                        inside = true;
                        break;
                    }
                    cur = harness.window().parent(c);
                }
                inside
            }
        })
        .expect("cards option");
    let wire_rect = harness.rect_of(wire_node.id);
    let cards_rect = harness.rect_of(cards_node.id);
    let mut mode_step = 0usize;
    suite.measure_us(
        "x_feed_layout_mode_toggle_card_wire_us",
        2,
        13,
        2_200.0,
        || {
            mode_step += 1;
            let r = if mode_step.is_multiple_of(2) {
                cards_rect
            } else {
                wire_rect
            };
            harness.click(
                r.origin.x.value() + r.size.width.value() * 0.5,
                r.origin.y.value() + r.size.height.value() * 0.5,
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_layout);
        },
    );
    harness.click(
        cards_rect.origin.x.value() + cards_rect.size.width.value() * 0.5,
        cards_rect.origin.y.value() + cards_rect.size.height.value() * 0.5,
    );
    harness.key_tap(ui::event::KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(180);

    let mut tr_seq = 90_000_u64;
    suite.measure_probe_us("x_feed_translation_ready_frame_us", 1_500.0, || {
        let mut samples = Vec::with_capacity(live_iters);
        for round in 0..(2 + live_iters) {
            tr_seq += 1;
            let t = clock.advance_ms(1_000);
            let post = XPost {
                content: XPostContent {
                    post_id: tr_seq,
                    timestamp_ms: t,
                    x_user_id: 1,
                    text_segments: vec![XTextSegment {
                        text: format_smolstr!("比特币行情快讯 #{tr_seq}"),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                edit_root_id: tr_seq,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            };
            {
                let st = hub.state.read();
                for prod in &st.x_producers {
                    let _ = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: Vec::new(),
                    });
                }
            }
            harness.pump_until(Duration::from_secs(2), |h| {
                widget_ref(h, &pane_id).engine().post(tr_seq).is_some()
            });
            let slot0_root = widget_ref(&harness, &pane_id).view().slot_pool().slots()[0].root();
            if let Some(tr_btn) = harness.dom_nodes().into_iter().find(|n| {
                n.visible && n.a11y_label.as_deref() == Some("Translate") && {
                    let mut cur = Some(n.id);
                    let mut inside = false;
                    while let Some(c) = cur {
                        if c == slot0_root {
                            inside = true;
                            break;
                        }
                        cur = harness.window().parent(c);
                    }
                    inside
                }
            }) {
                harness.click(
                    tr_btn.x + tr_btn.width * 0.5,
                    tr_btn.y + tr_btn.height * 0.5,
                );
            }
            std::thread::sleep(Duration::from_millis(4));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(us);
            }
            harness.pump_until_idle(180);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    {
        let tr_i18n = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
        let cfg = AlertConfig {
            sound_enabled: true,
            toast_enabled: true,
            scope: AlertScope::AllMatched,
        };
        let mut alert_engine = AlertEngine::new();
        alert_engine.seed_baseline(std::iter::empty());
        let mut burst_id = 1_000_000_u64;
        suite.measure_batched_us("x_feed_alert_evaluate_burst_us", 5, 31, 25.0, || {
            let mut batch = Vec::with_capacity(8);
            for i in 0..8_u64 {
                burst_id += 1;
                batch.push(AlertCandidate {
                    post_id: burst_id,
                    edit_root_id: burst_id,
                    author_handle: SmolStr::new_static("trader_1"),
                    is_vip: i == 3,
                    has_keyword_hit: i == 5,
                });
            }
            let out = alert_engine.evaluate_live(
                black_box(&batch),
                &cfg,
                black_box((burst_id as i64) * 3_000),
                &tr_i18n,
            );
            black_box(out.triggered_count);
        });
    }

    {
        let (target_root, target_ts, target_uid) = {
            let w = widget_ref(&harness, &pane_id);
            let row0_id = w.engine().visible_rows[0].tweet_id;
            let row0 = &w.engine().posts_by_id[&row0_id];
            (
                row0.edit_root_id,
                ts(row0.raw.timestamp),
                row0.outer_user_id,
            )
        };
        let mut edit_seq = 200_000_u64;
        suite.measure_probe_us("x_feed_edit_in_place_frame_us", 1_500.0, || {
            let mut samples = Vec::with_capacity(live_iters);
            for round in 0..(2 + live_iters) {
                edit_seq += 1;
                let post = XPost {
                    content: XPostContent {
                        post_id: edit_seq,
                        timestamp_ms: target_ts,
                        x_user_id: target_uid,
                        text_segments: vec![XTextSegment {
                            text: format_smolstr!("Edited live pulse #{edit_seq}"),
                            url: None,
                        }],
                        media: Vec::new(),
                    },
                    edit_root_id: target_root,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                };
                {
                    let st = hub.state.read();
                    for prod in &st.x_producers {
                        let _ = prod.try_push(XFeedEvent::Post {
                            post: post.clone(),
                            profiles: Vec::new(),
                        });
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
                reset_x_feed_render_counters();
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
                assert!(out.did_paint);
                assert_eq!(x_feed_render_counters().slot_pool_rebuilds, 0);
                if round >= 2 {
                    samples.push(us);
                }
                harness.pump_until_idle(180);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });
    }

    {
        let mut bf_seq = 300_000_u64;
        suite.measure_probe_us("x_feed_backfill_20_silent_frame_us", 2_000.0, || {
            let mut samples = Vec::with_capacity(live_iters);
            for round in 0..(2 + live_iters) {
                let flash_before = widget_ref(&harness, &pane_id).flash().triggers_total();
                let base_ts = clock.advance_ms(1_000).as_i64() - 500;
                for i in 0..20_u64 {
                    bf_seq += 1;
                    let post = XPost {
                        content: XPostContent {
                            post_id: bf_seq,
                            timestamp_ms: ts(base_ts + i as i64),
                            x_user_id: 1,
                            text_segments: vec![XTextSegment {
                                text: format_smolstr!("VIP CPI backfill #{bf_seq}"),
                                url: None,
                            }],
                            media: Vec::new(),
                        },
                        edit_root_id: bf_seq,
                        is_self_thread: false,
                        is_backfill: true,
                        stage: 1,
                        reference: None,
                    };
                    let st = hub.state.read();
                    for prod in &st.x_producers {
                        let _ = prod.try_push(XFeedEvent::Post {
                            post: post.clone(),
                            profiles: Vec::new(),
                        });
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
                let t0 = Instant::now();
                let out = harness.pump_frame(16.6);
                let us = t0.elapsed().as_secs_f64() * 1_000_000.0;
                assert!(out.did_paint);
                assert!(
                    widget_ref(&harness, &pane_id)
                        .engine()
                        .pending_unread
                        .is_empty()
                );
                assert_eq!(
                    widget_ref(&harness, &pane_id).flash().triggers_total(),
                    flash_before
                );
                if round >= 2 {
                    samples.push(us);
                }
                harness.pump_until_idle(180);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });
    }

    suite.finish();
}
