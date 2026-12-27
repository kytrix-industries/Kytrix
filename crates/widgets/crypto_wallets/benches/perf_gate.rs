use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::{
    address::WalletAddress,
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{WalletAssetKind, WalletChain, WalletSelection, WalletTransfer, WalletTxKind},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::NullAudioBackend;
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
};
use widget::{
    contract::Widget as _,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_crypto_wallets::{
    address::detect_and_canonicalize,
    alerts::WalletAlertEngine,
    config::{CryptoWalletsConfig, DirectionFilter, MinUsdFilter, SummaryWindow},
    engine::{MAX_TRANSFERS, TransferDirection, TransferMeta, TransferTier, WalletEngine},
    format::{format_amount_display, format_compact_usd, format_time_hms},
    sound::CRYPTO_WALLETS_SOUND_CUES,
    widget::CryptoWalletsWidget,
};

const ETH_WATCHED: &str = "0x1111111111111111111111111111111111111111";
const ETH_OTHER: &str = "0x2222222222222222222222222222222222222222";
const SOL_WATCHED: &str = "So11111111111111111111111111111111111111112";
const SOL_OTHER: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const NOW_MS: i64 = 1_760_000_000_000;

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("ts")
}

fn eth_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_evm_case_insensitive(raw).expect("eth addr")
}

fn sol_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_solana(raw).expect("sol addr")
}

fn chain_addr(chain: WalletChain, raw: &str) -> WalletAddress {
    match chain {
        WalletChain::Ethereum => eth_addr(raw),
        WalletChain::Solana => sol_addr(raw),
    }
}

fn make_transfer(
    chain: WalletChain,
    event_id: &str,
    from: Option<&str>,
    to: Option<&str>,
    amount: &str,
    symbol: &str,
    usd_value: Option<f64>,
    timestamp_ms: i64,
) -> WalletTransfer {
    WalletTransfer {
        chain,
        event_id: SmolStr::new(event_id),
        tx_hash: SmolStr::new(format!("tx_{event_id}")),
        from_address: from.map(|a| chain_addr(chain, a)),
        to_address: to.map(|a| chain_addr(chain, a)),
        token_symbol: SmolStr::new(symbol),
        token_address: Some(match chain {
            WalletChain::Ethereum => eth_addr("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"),
            WalletChain::Solana => sol_addr(SOL_OTHER),
        }),
        token_decimals: Some(6),
        amount: parse_decimal(amount).expect("amount"),
        usd_value: usd_value.map(|v| Decimal::try_from(v).expect("usd")),
        asset_kind: match chain {
            WalletChain::Ethereum => WalletAssetKind::Erc20,
            WalletChain::Solana => WalletAssetKind::Spl,
        },
        tx_kind: WalletTxKind::Transfer,
        timestamp_ms: ts(timestamp_ms),
    }
}

fn make_harness(hub: Arc<InMemoryKytrixHub>, size: (f32, f32)) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoWalletsWidget>()
        .expect("register crypto_wallets");
    let config = CryptoWalletsConfig::default();
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(CryptoWalletsWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CryptoWalletsPerfGate"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let routes = CRYPTO_WALLETS_SOUND_CUES
        .iter()
        .map(|c| {
            (
                c.cue_id,
                CueRoute {
                    preset_idx: preset_index(c.default_preset).expect("valid preset"),
                    priority: c.priority,
                },
            )
        })
        .collect();
    let audio = Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            routes,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub"),
    );
    let hub_clone = Arc::clone(&hub);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_perf")));
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_clone) as Arc<dyn KytrixDataSource>);
            services.insert(audio);
        },
    )
}

fn widget_ref(h: &WidgetHarness) -> &CryptoWalletsWidget {
    h.manager
        .stage()
        .pane_widget_ref::<CryptoWalletsWidget>(&h.primary_pane)
        .expect("crypto_wallets")
}

fn push_live(hub: &InMemoryKytrixHub, tx: WalletTransfer) {
    let state = hub.state.read();
    let producers = match tx.chain {
        WalletChain::Ethereum => &state.eth_producers,
        WalletChain::Solana => &state.sol_producers,
    };
    for prod in producers {
        let _ = prod.try_push(tx.clone());
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            ethereum_wallet: 50,
            solana_wallet: 50,
            ..Default::default()
        },
        next_change_at: None,
    }));
    {
        let mut st = hub.state.write();
        st.eth_selections
            .as_mut()
            .expect("eth_selections")
            .push(WalletSelection {
                address: eth_addr(ETH_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
        st.sol_selections
            .as_mut()
            .expect("sol_selections")
            .push(WalletSelection {
                address: sol_addr(SOL_WATCHED),
                created_at_ms: ts(NOW_MS - 10_000),
            });
    }

    let mut harness = make_harness(Arc::clone(&hub), (1280.0, 800.0));
    harness.pump_until_idle(80);
    for i in 0..MAX_TRANSFERS {
        let is_sol = i % 2 == 1;
        let chain = if is_sol {
            WalletChain::Solana
        } else {
            WalletChain::Ethereum
        };
        let is_out = (i / 2) % 2 == 1;
        let (from, to, sym) = match (is_sol, is_out) {
            (true, false) => (SOL_OTHER, SOL_WATCHED, "SOL"),
            (true, true) => (SOL_WATCHED, SOL_OTHER, "SOL"),
            (false, false) => (ETH_OTHER, ETH_WATCHED, "USDC"),
            (false, true) => (ETH_WATCHED, ETH_OTHER, "USDC"),
        };
        push_live(
            &hub,
            make_transfer(
                chain,
                &format!("seed_{i}"),
                Some(from),
                Some(to),
                "100",
                sym,
                Some(12_000.0 + (i % 50) as f64 * 500.0),
                NOW_MS - (MAX_TRANSFERS - i) as i64 * 1_000,
            ),
        );
        if (i + 1).is_multiple_of(64) {
            let target = (i + 1).min(MAX_TRANSFERS);
            harness.pump_until(Duration::from_secs(2), |h| {
                widget_ref(h).engine().total_len() >= target
            });
        }
    }
    harness.pump_until(Duration::from_secs(5), |h| {
        widget_ref(h).engine().total_len() == MAX_TRANSFERS
    });
    harness.pump_until_idle(80);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let cfg = CryptoWalletsConfig::default();
        let eth_sel = vec![WalletSelection {
            address: eth_addr(ETH_WATCHED),
            created_at_ms: ts(NOW_MS),
        }];
        let sol_sel = vec![WalletSelection {
            address: sol_addr(SOL_WATCHED),
            created_at_ms: ts(NOW_MS),
        }];
        let push_sample: Vec<WalletTransfer> = (0..MAX_TRANSFERS)
            .map(|i| {
                let is_sol = i % 2 == 1;
                make_transfer(
                    if is_sol {
                        WalletChain::Solana
                    } else {
                        WalletChain::Ethereum
                    },
                    &format!("push2k_{i}"),
                    Some(if is_sol { SOL_OTHER } else { ETH_OTHER }),
                    Some(if is_sol { SOL_WATCHED } else { ETH_WATCHED }),
                    "125.5",
                    if is_sol { "SOL" } else { "USDC" },
                    Some(15_000.0 + (i % 20) as f64 * 500.0),
                    NOW_MS + i as i64 * 100,
                )
            })
            .collect();

        let mut push_engine = WalletEngine::new();
        suite.measure_us("wallet_engine_push_2000_us", 2, 10, 4_000.0, || {
            push_engine.clear();
            push_engine.sync_monitored_and_config(&eth_sel, &sol_sel, &cfg, None, "", Some(NOW_MS));
            for tx in &push_sample {
                black_box(push_engine.push_transfer(tx.clone()));
            }
            black_box(push_engine.total_len());
        });

        let mut filter_cfg = cfg.clone();
        let mut flip_dir = false;
        suite.measure_us("wallet_engine_filter_2000_rows_us", 3, 21, 150.0, || {
            flip_dir = !flip_dir;
            filter_cfg.direction_filter = if flip_dir {
                DirectionFilter::Incoming
            } else {
                DirectionFilter::All
            };
            push_engine.apply_filter(&filter_cfg, None, "sol");
            black_box(push_engine.filtered_len());
        });

        push_engine.apply_filter(&cfg, None, "");
        assert_eq!(push_engine.filtered_len(), MAX_TRANSFERS);
        let mut clock_ms = NOW_MS + 200_000;
        suite.measure_us("wallet_engine_summary_rollup_2000_us", 3, 21, 150.0, || {
            clock_ms += 1_000;
            push_engine.rebuild_projection();
            push_engine.advance_clock(clock_ms, SummaryWindow::M15);
            let m15 = push_engine.window_summary(SummaryWindow::M15);
            let h1 = push_engine.window_summary(SummaryWindow::H1);
            assert_eq!(m15.tx_count, MAX_TRANSFERS as u32);
            assert!(m15.in_usd > 0.0);
            assert_eq!(h1.tx_count, MAX_TRANSFERS as u32);
            black_box((m15, h1));
        });

        let addr_batch: Vec<&str> = (0..100)
            .map(|i| if i % 2 == 0 { ETH_WATCHED } else { SOL_WATCHED })
            .collect();
        suite.measure_us("wallet_address_detect_batch_100_us", 3, 21, 150.0, || {
            let mut valid = 0usize;
            for &raw in &addr_batch {
                if detect_and_canonicalize(raw).is_ok() {
                    valid += 1;
                }
            }
            black_box(valid);
        });

        suite.measure_us("wallet_format_batch_200_us", 3, 21, 150.0, || {
            let mut acc = 0usize;
            for i in 0..200usize {
                let a = format_amount_display("12345.6789", 12_345.678_9);
                let u = format_compact_usd(50_000.0 + i as f64 * 123.0);
                let t = format_time_hms(NOW_MS + i as i64 * 1_000, UtcOffset::UTC);
                acc += a.len() + u.len() + t.len();
            }
            black_box(acc);
        });

        let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
        let mut alert_eng = WalletAlertEngine::new();
        let alert_cfg = CryptoWalletsConfig {
            sound_enabled: true,
            min_audio_usd: 10_000.0,
            toast_enabled: true,
            min_toast_usd: 100_000.0,
            ..CryptoWalletsConfig::default()
        };
        let meta = TransferMeta {
            id: 1,
            timestamp_ms: NOW_MS,
            usd_value: 260_000.0,
            amount_f64: 100.0,
            from_addr: 0,
            to_addr: 1,
            token_id: 0,
            packed: TransferMeta::pack(
                WalletChain::Ethereum,
                TransferDirection::Incoming,
                WalletAssetKind::Erc20,
                WalletTxKind::Transfer,
                4,
                TransferTier::Whale,
                false,
                0,
            ),
        };
        let mut alert_ms = NOW_MS;
        suite.measure_us("wallet_alerts_eval_batch_100_us", 3, 21, 150.0, || {
            let mut fired = 0usize;
            for i in 0..100i64 {
                alert_ms += 250;
                let res = alert_eng.evaluate_transfer(
                    &alert_cfg,
                    &meta,
                    "USDC",
                    "260000",
                    false,
                    alert_ms + i,
                    &tr,
                );
                if res.sound_cue.is_some() || res.toast.is_some() {
                    fired += 1;
                }
            }
            black_box(fired);
        });
    }

    let dir_all_rect = harness.rect_of(
        widget_ref(&harness)
            .view()
            .dir_button_node(DirectionFilter::All),
    );
    let dir_in_rect = harness.rect_of(
        widget_ref(&harness)
            .view()
            .dir_button_node(DirectionFilter::Incoming),
    );
    let mut toggle_dir = false;
    suite.measure_us("wallet_frame_stream_pool_sync_us", 3, 21, 2_000.0, || {
        toggle_dir = !toggle_dir;
        let (target_rect, expected_dir) = if toggle_dir {
            (dir_in_rect, DirectionFilter::Incoming)
        } else {
            (dir_all_rect, DirectionFilter::All)
        };
        harness.headless.click(
            harness.win,
            target_rect.origin.x.value() + target_rect.size.width.value() * 0.5,
            target_rect.origin.y.value() + target_rect.size.height.value() * 0.5,
        );
        let out = harness.pump_frame(16.6);
        assert!(
            out.did_paint,
            "wallet_frame_stream_pool_sync_us did not paint"
        );
        assert_eq!(
            widget_ref(&harness).config_ref().direction_filter,
            expected_dir
        );
        black_box(out.did_paint);
    });
    if widget_ref(&harness).config_ref().direction_filter != DirectionFilter::All {
        harness.click(
            dir_all_rect.origin.x.value() + dir_all_rect.size.width.value() * 0.5,
            dir_all_rect.origin.y.value() + dir_all_rect.size.height.value() * 0.5,
        );
    }
    harness.pump_until_idle(80);

    let slot_rect = harness.rect_of(widget_ref(&harness).view().stream_slot_node());
    let sx = slot_rect.origin.x.value() + slot_rect.size.width.value() * 0.5;
    let sy = slot_rect.origin.y.value() + slot_rect.size.height.value() * 0.5;
    let mut sc_step = 0usize;
    suite.measure_us("wallet_frame_scroll_step_us", 3, 21, 2_000.0, || {
        let dy = if (sc_step / 6).is_multiple_of(2) {
            -280.0
        } else {
            280.0
        };
        sc_step += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: LogicalPoint::new(px(sx), px(sy)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.pump_until_idle(80);

    let filter_btn = widget_ref(&harness).view().filter_btn_node();
    harness.click_node(filter_btn);
    harness.pump_until_idle(40);
    let dust_sw = widget_ref(&harness)
        .view()
        .filter_popover_dust_switch()
        .expect("dust switch");
    suite.measure_us(
        "wallet_frame_filter_popover_apply_us",
        2,
        11,
        4_000.0,
        || {
            harness.click_node(dust_sw);
            let out = harness.pump_frame(16.6);
            black_box(out.did_paint);
        },
    );
    let reset_btn = widget_ref(&harness)
        .view()
        .filter_popover_reset_btn()
        .expect("reset btn");
    if harness.window().is_alive(reset_btn) {
        harness.click_node(reset_btn);
    }
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    let search_node = widget_ref(&harness).view().search_input_node();
    harness.click_node(search_node);
    let mut toggle_key = false;
    suite.measure_us("wallet_frame_search_keystroke_us", 3, 15, 2_000.0, || {
        toggle_key = !toggle_key;
        if toggle_key {
            harness.headless.inject_input(
                harness.win,
                InputKind::Key {
                    code: KeyCode::KeyS,
                    state: KeyState::Down,
                    modifiers: Modifiers::empty(),
                    repeat: false,
                    text: Some(SmolStr::new_static("s")),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::Key {
                    code: KeyCode::KeyS,
                    state: KeyState::Up,
                    modifiers: Modifiers::empty(),
                    repeat: false,
                    text: None,
                },
            );
        } else {
            harness.key_tap(KeyCode::Backspace, Modifiers::empty());
        }
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    let _ = MinUsdFilter::All;
    harness.pump_until_idle(60);

    let mut batch_seq = 0u64;
    suite.measure_probe_us("wallet_frame_ingest_batch_64_us", 4_000.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            batch_seq += 1;
            for j in 0..64usize {
                let tx = make_transfer(
                    WalletChain::Solana,
                    &format!("burst64_{batch_seq}_{j}"),
                    Some(SOL_OTHER),
                    Some(SOL_WATCHED),
                    "25",
                    "SOL",
                    Some(5_000.0 + j as f64 * 100.0),
                    NOW_MS + 200_000 + batch_seq as i64 * 1_000 + j as i64,
                );
                push_live(&hub, tx);
            }
            std::thread::sleep(Duration::from_millis(2));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(60);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let mut wide = true;
    suite.measure_us("wallet_frame_resize_responsive_us", 3, 15, 2_500.0, || {
        wide = !wide;
        let w = if wide { 1280.0 } else { 420.0 };
        harness.resize(w, 800.0);
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(80);

    let reminder_btn = widget_ref(&harness).view().reminder_btn_node();
    harness.click_node(reminder_btn);
    harness.pump_until_idle(40);
    let sw_rect = harness.rect_of(
        widget_ref(&harness)
            .view()
            .reminder_popover_sound_switch()
            .expect("sound switch"),
    );
    let sw_pt = LogicalPoint::new(
        px(sw_rect.origin.x.value() + sw_rect.size.width.value() * 0.5),
        px(sw_rect.origin.y.value() + sw_rect.size.height.value() * 0.5),
    );
    suite.measure_us(
        "wallet_frame_reminder_popover_toggle_us",
        3,
        21,
        1_500.0,
        || {
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerDown {
                    position: sw_pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerUp {
                    position: sw_pt,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout && out.did_paint);
            black_box(out.did_paint);
        },
    );
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    harness.resize(440.0, 800.0);
    harness.pump_until_idle(60);
    let mut wide_toolbar = true;
    suite.measure_us(
        "wallet_frame_toolbar_overflow_sweep_us",
        3,
        15,
        2_500.0,
        || {
            wide_toolbar = !wide_toolbar;
            let w = if wide_toolbar { 440.0 } else { 320.0 };
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(w), px(800.0)),
                ScaleFactor::ONE,
            );
            let out = harness.pump_frame(16.6);
            assert!(out.did_layout && out.did_paint);
            black_box(out.did_layout);
        },
    );
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(80);

    suite.finish();
}
