use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, EtfAsset as ModelEtfAsset, EtfAssetTable, EtfFlowRow,
        FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog, NewsEvent, OptFiniteF64,
        WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection,
        XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use time::{Date, Duration as TimeDuration, Month, UtcOffset};
use tokio::sync::{Notify, watch};
use ui::{
    controls::feedback::ToastTone,
    event::{InputKind, KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
            assert_region_changed, assert_region_non_uniform, find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_crypto_etf::{
    analytics::{LedgerSummaryStats, compute_ledger_summary},
    config::{CryptoEtfConfig, EtfBarMode, EtfGranularity, EtfMaPeriod, EtfView, EtfWindow},
    model::{
        EtfAsset, MAX_ETF_DAYS_PER_ASSET, MAX_ETF_TICKERS, format_signed_money, format_win_rate,
    },
    scene::{HUD_TOP_CLEARANCE_PX, make_plot_rect},
    viewport::EtfViewport,
    widget::CryptoEtfWidget,
};

fn calendar_date(date: Date) -> CalendarDate {
    CalendarDate {
        year: date.year() as i16,
        month: u8::from(date.month()),
        day: date.day(),
    }
}

fn cal(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

fn opt_f(v: f64) -> OptFiniteF64 {
    OptFiniteF64::some(v).expect("finite f64")
}

fn build_rich_model_etf() -> CryptoEtfSnapshot {
    let btc_tickers: Vec<SmolStr> = [
        "IBIT", "FBTC", "BITB", "ARKB", "BTCO", "EZBC", "BRRR", "HODL", "BTCW", "GBTC", "BTC",
        "DEFI",
    ]
    .into_iter()
    .map(SmolStr::new_static)
    .collect();

    let mut btc_rows = Vec::with_capacity(120);
    let start_date = Date::from_calendar_date(2025, Month::November, 16).expect("start");
    for offset in 0..120_i64 {
        let date = calendar_date(start_date + TimeDuration::days(offset));
        let row = if offset == 119 {
            let mut vals = vec![
                opt_f(120.5),
                opt_f(-45.2),
                opt_f(30.0),
                opt_f(20.0),
                opt_f(-10.0),
                opt_f(15.0),
                opt_f(5.0),
                opt_f(3.0),
                opt_f(0.0),
                opt_f(-20.0),
                opt_f(2.0),
                OptFiniteF64::NONE,
            ];
            vals.truncate(btc_tickers.len());
            EtfFlowRow {
                date,
                values: vals,
                total: opt_f(120.3),
            }
        } else if offset == 118 {
            EtfFlowRow {
                date,
                values: vec![
                    opt_f(80.0),
                    opt_f(20.0),
                    opt_f(10.0),
                    opt_f(5.0),
                    opt_f(-5.0),
                    opt_f(4.0),
                    opt_f(2.0),
                    opt_f(1.0),
                    opt_f(0.0),
                    opt_f(-10.0),
                    opt_f(3.0),
                    opt_f(1.0),
                ],
                total: opt_f(111.0),
            }
        } else if offset == 60 {
            EtfFlowRow {
                date,
                values: vec![
                    opt_f(0.0),
                    OptFiniteF64::NONE,
                    opt_f(12.0),
                    opt_f(-4.0),
                    opt_f(2.0),
                    opt_f(1.0),
                    opt_f(0.0),
                    opt_f(0.5),
                    opt_f(0.0),
                    opt_f(-3.5),
                    opt_f(1.0),
                    OptFiniteF64::NONE,
                ],
                total: opt_f(9.0),
            }
        } else if offset % 4 == 0 {
            EtfFlowRow {
                date,
                values: vec![
                    opt_f(60.0),
                    opt_f(-90.0),
                    opt_f(15.0),
                    opt_f(-10.0),
                    opt_f(4.0),
                    opt_f(-2.0),
                    opt_f(1.5),
                    opt_f(-0.5),
                    opt_f(0.0),
                    opt_f(-18.0),
                    opt_f(2.0),
                    opt_f(0.5),
                ],
                total: opt_f(-37.5),
            }
        } else {
            EtfFlowRow {
                date,
                values: vec![
                    opt_f(45.0),
                    opt_f(15.0),
                    opt_f(12.0),
                    opt_f(8.0),
                    opt_f(3.0),
                    opt_f(2.0),
                    opt_f(1.0),
                    opt_f(0.5),
                    opt_f(0.0),
                    opt_f(-5.0),
                    opt_f(1.5),
                    opt_f(0.5),
                ],
                total: opt_f(83.5),
            }
        };
        btc_rows.push(row);
    }

    let eth_rows = vec![
        EtfFlowRow {
            date: cal(2026, 3, 11),
            values: vec![opt_f(210.0), opt_f(40.0)],
            total: opt_f(250.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 12),
            values: vec![opt_f(-30.0), opt_f(15.0)],
            total: opt_f(-15.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 13),
            values: vec![opt_f(95.0), opt_f(5.0)],
            total: opt_f(100.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 14),
            values: vec![opt_f(45.0), opt_f(-15.0)],
            total: opt_f(30.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 15),
            values: vec![opt_f(-80.5), OptFiniteF64::NONE],
            total: opt_f(-80.5),
        },
    ];

    let hype_rows = vec![EtfFlowRow {
        date: cal(2026, 3, 15),
        values: vec![opt_f(12.5)],
        total: opt_f(12.5),
    }];

    CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers: btc_tickers,
                rows: btc_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Eth,
                tickers: vec![SmolStr::new_static("ETHA"), SmolStr::new_static("FETH")],
                rows: eth_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Hype,
                tickers: vec![SmolStr::new_static("BHYP")],
                rows: hype_rows,
            },
        ],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("valid ts"),
    }
}

fn build_updated_model_etf() -> CryptoEtfSnapshot {
    let mut data = build_rich_model_etf();
    let len = data.assets[0].tickers.len();
    let mut vals = vec![opt_f(310.0), opt_f(-10.0)];
    vals.resize(len, opt_f(0.0));
    data.assets[0].rows.push(EtfFlowRow {
        date: cal(2026, 3, 16),
        values: vals,
        total: opt_f(300.0),
    });
    data
}

fn build_wide_ledger_snapshot() -> CryptoEtfSnapshot {
    let tickers: Vec<SmolStr> = (0..22)
        .map(|i| SmolStr::new(format!("FND{i:02}")))
        .collect();
    let start = Date::from_calendar_date(2025, Month::November, 1).expect("start");
    let mut rows = Vec::with_capacity(90);
    for d in 0..90_i64 {
        let mut vals = Vec::with_capacity(22);
        let mut total = 0.0f64;
        for f in 0..22 {
            let v = if d == 89 && f == 0 {
                OptFiniteF64::NONE
            } else if d == 88 && f == 0 {
                opt_f(0.0)
            } else {
                let raw = ((d + f as i64) % 7 - 3) as f64 * 12.5;
                total += raw;
                opt_f(raw)
            };
            vals.push(v);
        }
        rows.push(EtfFlowRow {
            date: calendar_date(start + TimeDuration::days(d)),
            values: vals,
            total: opt_f(total),
        });
    }
    CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    }
}

fn entitlements(crypto_etf: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: if crypto_etf {
            PlanCode::Pro
        } else {
            PlanCode::Free
        },
        features: PlanFeatures {
            crypto_etf,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

struct GatedHub {
    hub: InMemoryKytrixHub,
    subscribe_gate: Mutex<Option<Arc<Notify>>>,
}

impl GatedHub {
    fn new(initial: Result<Option<CryptoEtfSnapshot>, KytrixError>) -> Self {
        let hub = InMemoryKytrixHub::new();
        hub.state.write().etf = initial;
        hub.set_entitlements(Some(entitlements(true)));
        Self {
            hub,
            subscribe_gate: Mutex::new(None),
        }
    }

    fn hold_next_subscribe(&self) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self
            .subscribe_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&notify));
        notify
    }
}

impl KytrixDataSource for GatedHub {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        let gate = self
            .subscribe_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            self.hub.subscribe_crypto_etf().await
        })
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.hub.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.hub.subscribe_economic_calendar()
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.hub.fetch_economic_calendar_range(from, to)
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.hub
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.hub.subscribe_fear_and_greed()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.hub.subscribe_market_indices(codes)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.hub.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.hub.resolve_x_handle(handle_or_url)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.hub.subscribe_x()
    }
}

struct TestRig {
    source: Arc<GatedHub>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_etf(&self, result: Result<Option<CryptoEtfSnapshot>, KytrixError>) {
        self.source.hub.state.write().etf = result;
    }

    fn push_snapshot(&self, snapshot: CryptoEtfSnapshot) {
        let mut st = self.source.hub.state.write();
        st.etf = Ok(Some(snapshot.clone()));
        for prod in &st.etf_producers {
            if !prod.is_closed() {
                let _ = prod.try_push(snapshot.clone());
            }
        }
    }

    fn set_entitled(&self, allowed: bool) {
        self.source
            .hub
            .set_entitlements(Some(entitlements(allowed)));
    }

    fn hold_next_subscribe(&self) -> Arc<Notify> {
        self.source.hold_next_subscribe()
    }
}

fn spawn_widget_harness(
    config: CryptoEtfConfig,
    initial: Result<Option<CryptoEtfSnapshot>, KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<CryptoEtfWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let source = Arc::new(GatedHub::new(initial));
            let user_id = SmolStr::new_static("test-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { source, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn etf_widget(harness: &WidgetHarness) -> &CryptoEtfWidget {
    harness
        .manager
        .stage()
        .pane_widget_ref::<CryptoEtfWidget>(&harness.primary_pane)
        .expect("crypto_etf widget")
}

fn is_node_visible(harness: &WidgetHarness, node: NodeId) -> bool {
    harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.id == node)
        .is_some_and(|n| n.visible)
}

fn is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(p) = window.parent(node) else {
            return false;
        };
        node = p;
    }
}

#[test]
fn auth_entitlement_unavailable_live_push_timezone_and_rehydration() {
    let (mut harness, rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        false,
    );

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "+$120.30M");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let gate = rig.hold_next_subscribe();
    let connecting_label = harness.host.language.text("common.connecting");
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), connecting_label.as_str());
    assert_no_visible_text_overlap(harness.window());
    gate.notify_one();

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    assert!(harness.pump_until_idle(120).idle);

    let kpi1_node = etf_widget(&harness).kpi_card_nodes()[0];
    harness.hover_node(kpi1_node);
    harness.pump_frames(30, 20.0);
    assert_contains_text(harness.window(), "Updated 2026-03-15 00:00");
    assert_contains_text(harness.window(), "11 of 12 active funds reported");
    harness.hover(4.0, 4.0);
    harness.pump_frames(5, 20.0);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    harness.pump_until_idle(30);
    harness.hover_node(kpi1_node);
    harness.pump_frames(30, 20.0);
    assert_contains_text(harness.window(), "Updated 2026-03-15 08:00");
    harness.hover(4.0, 4.0);
    harness.pump_frames(5, 20.0);
    harness.set_time_zone(UtcOffset::UTC);

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.drag(
        (
            canvas.x + canvas.width * 0.25,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.70,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_until_idle(30);
    let panned_offset = etf_widget(&harness).viewport().right_offset;
    assert!(panned_offset > 1.0);
    let prev_anchor_idx = {
        let w = etf_widget(&harness);
        let len = w.projection().expect("proj").bars.len();
        ((len - 1) as f64 - panned_offset).round() as usize
    };
    let expected_anchor_date =
        etf_widget(&harness).projection().expect("proj").bars[prev_anchor_idx].end_date;

    rig.push_snapshot(build_updated_model_etf());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$300.00M"))
    });
    harness.pump_until_idle(30);
    let new_offset = etf_widget(&harness).viewport().right_offset;
    let new_anchor_idx = {
        let w = etf_widget(&harness);
        let len = w.projection().expect("proj").bars.len();
        ((len - 1) as f64 - new_offset).round() as usize
    };
    assert_eq!(
        etf_widget(&harness).projection().expect("proj").bars[new_anchor_idx].end_date,
        expected_anchor_date
    );

    rig.set_entitled(false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan does not include this feature"))
    });
    assert_not_contains_text(harness.window(), "+$300.00M");

    rig.set_entitled(true);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$300.00M"))
    });

    rig.set_etf(Err(KytrixError::UpstreamUnavailable));
    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is temporarily unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_etf(Ok(Some(build_rich_model_etf())));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });

    let mut offline_harness = WidgetHarness::for_widget::<CryptoEtfWidget>(
        i18n_locales::catalog::embedded(),
        CryptoEtfConfig::default(),
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );
    assert_contains_text(
        offline_harness.window(),
        "The ETF data stream is unavailable",
    );
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().etf = Ok(Some(build_rich_model_etf()));
    offline_harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
    offline_harness.click_a11y(accesskit::Role::Button, "Retry");
    offline_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoEtfWidget>()
        .expect("register");
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let cfg = CryptoEtfConfig {
        asset: EtfAsset::Eth,
        view: EtfView::Issuers,
        flow_funds: vec![SmolStr::new_static("ETHA")],
        flow_granularity: EtfGranularity::Daily,
        flow_window: EtfWindow::All,
        issuers_window: EtfWindow::All,
        issuers_compare_funds: vec![SmolStr::new_static("ETHA")],
        bar_mode: EtfBarMode::Stacked,
        show_cumulative: false,
        ma_period: EtfMaPeriod::Days7,
        ..CryptoEtfConfig::default()
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("ETF"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Blank"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };
    let rig_ws: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_ws_init = Arc::clone(&rig_ws);
    let mut ws_harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            let source = Arc::new(GatedHub::new(Ok(Some(build_rich_model_etf()))));
            let user_id = SmolStr::new_static("ws-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(user_id.clone()));
            *rig_ws_init.lock().expect("rig") = Some(TestRig { source, user_id });
        },
    );
    let ws_rig = rig_ws.lock().expect("rig").take().expect("rig");
    ws_harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("-$80.50M"))
    });
    {
        let (window, reactive) = ws_harness
            .headless
            .window_and_reactive_mut(ws_harness.win)
            .expect("win");
        assert!(ws_harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &ws_harness.registry,
            &ws_harness.host,
        ));
    }
    ws_harness.pump_frame(16.6);
    assert_not_contains_text(ws_harness.window(), "-$80.50M");

    ws_rig.set_etf(Err(KytrixError::UpstreamUnavailable));
    {
        let (window, reactive) = ws_harness
            .headless
            .window_and_reactive_mut(ws_harness.win)
            .expect("win");
        assert!(ws_harness.manager.switch_workspace(
            &ws_a,
            window,
            reactive,
            &ws_harness.registry,
            &ws_harness.host,
        ));
    }
    ws_harness.pump_frame(16.6);
    assert_contains_text(ws_harness.window(), "-$80.50M");
    let rehydrated = ws_harness
        .manager
        .stage()
        .pane_widget_ref::<CryptoEtfWidget>(&pane_a)
        .expect("rehydrated widget");
    assert_eq!(rehydrated.config().asset, EtfAsset::Eth);
    assert_eq!(rehydrated.config().view, EtfView::Issuers);
    assert_eq!(
        rehydrated.config().flow_funds,
        vec![SmolStr::new_static("ETHA")]
    );
    assert_eq!(
        rehydrated.config().issuers_compare_funds,
        vec![SmolStr::new_static("ETHA")]
    );
    assert!(!is_node_visible(&ws_harness, rehydrated.kpi_strip_node()));
}

#[test]
fn decisions_1_2_3_6_10_11_terminology_navigation_multiselect_kpi_and_responsive() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    assert_contains_text(harness.window(), "Cumulative net flow");
    assert_not_contains_text(harness.window(), "Total net assets");
    assert_not_contains_text(harness.window(), "Updated 2026-03-15");

    let chrome = harness
        .manager
        .stage()
        .pane_chrome_nodes(&harness.primary_pane)
        .expect("pane chrome");
    let header_texts: Vec<String> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant_of(harness.window(), n.id, chrome.header_slot))
        .filter_map(|n| n.text)
        .collect();
    assert!(header_texts.iter().any(|t| t == "Flow"));
    assert!(header_texts.iter().any(|t| t == "Issuers"));
    assert!(header_texts.iter().any(|t| t == "Ledger"));

    let toolbar_rect = harness.rect_of(etf_widget(&harness).toolbar_node());
    assert!((toolbar_rect.size.height.value() - 32.0).abs() < 0.5);

    assert_contains_text(harness.window(), "Partial 11/12");
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).flow_right_axis_col_node()
    ));
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "All");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "1D");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Chart layers");

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "All").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "1D").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "1W").is_none());
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::RadioButton, "1M").is_none());
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ComboBox, "Granularity").is_none()
    );
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Button, "Chart layers").is_none());
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "BTC");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window",
    );

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));
    assert!(find_node_by_a11y(harness.window(), accesskit::Role::Button, "Chart layers").is_none());
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "BTC");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "All");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "1D");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window",
    );

    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));

    let kpi_texts_before: Vec<String> = {
        let cards = etf_widget(&harness).kpi_card_nodes();
        harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && cards
                        .iter()
                        .any(|&c| is_descendant_of(harness.window(), n.id, c))
            })
            .filter_map(|n| n.text)
            .collect()
    };

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        canvas.x + canvas.width * 0.25,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_frame(16.6);
    let kpi_texts_hover: Vec<String> = {
        let cards = etf_widget(&harness).kpi_card_nodes();
        harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && cards
                        .iter()
                        .any(|&c| is_descendant_of(harness.window(), n.id, c))
            })
            .filter_map(|n| n.text)
            .collect()
    };
    assert_eq!(kpi_texts_before, kpi_texts_hover);
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    assert_eq!(
        etf_widget(&harness).config().flow_funds,
        vec![SmolStr::new_static("IBIT")]
    );
    assert_not_contains_text(harness.window(), "Partial");
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).flow_right_axis_col_node()
    ));

    harness.click_a11y(accesskit::Role::ListBoxOption, "FBTC");
    harness.pump_frame(16.6);
    assert_eq!(
        etf_widget(&harness).config().flow_funds,
        vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")]
    );
    assert_not_contains_text(harness.window(), "Partial");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frame(16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "IBIT +1");

    harness.click_a11y(accesskit::Role::Button, "Clear selection");
    harness.pump_frame(16.6);
    assert!(etf_widget(&harness).config().flow_funds.is_empty());
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "All");
    assert_contains_text(harness.window(), "Partial 11/12");

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    let lb = find_node_by_a11y(harness.window(), accesskit::Role::ListBox, "options")
        .expect("fund listbox");
    harness.wheel_px(
        lb.x + lb.width * 0.5,
        lb.y + lb.height * 0.5,
        0.0,
        400.0,
        Modifiers::empty(),
    );
    harness.pump_frame(16.6);
    let defi = find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "DEFI")
        .expect("DEFI option");
    let defi_rect = harness.window().node_screen_rect(defi.id);
    harness.click(
        defi_rect.origin.x.value() + defi_rect.size.width.value() * 0.5,
        defi_rect.origin.y.value() + defi_rect.size.height.value() * 0.5,
    );
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);
    assert_eq!(
        etf_widget(&harness).config().flow_funds,
        vec![SmolStr::new_static("DEFI")]
    );
    assert_contains_text(harness.window(), "Partial 0/1");
    harness.click_a11y(accesskit::Role::Button, "Clear selection");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Partial 11/12");

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "ETHA").is_none(),
        "inactive asset tickers should be omitted from BTC filter"
    );
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::RadioButton, "ETH");
    harness.pump_frame(16.6);
    assert!(etf_widget(&harness).config().flow_funds.is_empty());
    assert_contains_text(harness.window(), "-$80.50M");

    harness.click_a11y(accesskit::Role::RadioButton, "SOL");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "The ETF answer contained no trading days");

    harness.click_a11y(accesskit::Role::RadioButton, "BTC");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$120.30M");

    for (w, h) in [(320.0f32, 220.0f32), (420.0, 600.0), (640.0, 300.0)] {
        harness.resize(w, h);
        harness.pump_frames(2, 16.6);
        assert_no_visible_text_overlap(harness.window());
        let pane_c = harness
            .manager
            .stage()
            .pane_container(&harness.primary_pane)
            .expect("pane container");
        assert_contained_within(
            harness.window(),
            etf_widget(&harness).toolbar_node(),
            pane_c,
            1.5,
        );
        let img = harness.readback();
        assert_not_blank(&img);
    }

    harness.resize(320.0, 220.0);
    harness.pump_frames(2, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "BTC");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Granularity");

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_frames(2, 16.6);
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_frames(2, 16.6);

    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(30);
    harness.run_standard_ui_gates();
}

#[test]
fn decisions_4_5_7_12_flow_layers_granularity_viewport_and_hover_card() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let chart_rect = harness.rect_of(canvas.id);
    assert_region_non_uniform(&harness.readback(), chart_rect);

    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Button, "Stacked").is_none(),
        "standalone stacked toolbar button should be removed"
    );

    let img_net = harness.readback();
    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(60);
    assert_contains_text(harness.window(), "Bar mode");
    assert_contains_text(harness.window(), "Moving average");

    harness.click_a11y(accesskit::Role::RadioButton, "Stacked");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().bar_mode, EtfBarMode::Stacked);
    let img_stacked = harness.readback();
    assert_region_changed(&img_net, &img_stacked, chart_rect, 0.002);

    harness.click_a11y(accesskit::Role::RadioButton, "7D MA");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().ma_period, EtfMaPeriod::Days7);
    let img_ma7 = harness.readback();
    assert_region_changed(&img_stacked, &img_ma7, chart_rect, 0.001);

    harness.click_a11y(accesskit::Role::Switch, "switch");
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).config().show_cumulative);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).flow_right_axis_col_node()
    ));

    harness.click_a11y(accesskit::Role::Switch, "switch");
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).config().show_cumulative);
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).flow_right_axis_col_node()
    ));
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    let daily_bars = etf_widget(&harness).projection().expect("proj").bars.len();
    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.pump_until_idle(60);
    let weekly_bars = etf_widget(&harness).projection().expect("proj").bars.len();
    assert!(weekly_bars < daily_bars);

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(60);
    assert_contains_text(harness.window(), "Daily granularity only");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    harness.click_a11y(accesskit::Role::RadioButton, "1M");
    harness.pump_until_idle(60);
    let monthly_bars = etf_widget(&harness).projection().expect("proj").bars.len();
    assert!(monthly_bars <= weekly_bars);

    harness.click_a11y(accesskit::Role::RadioButton, "1D");
    harness.pump_until_idle(60);
    assert_eq!(
        etf_widget(&harness).projection().expect("proj").bars.len(),
        daily_bars
    );

    for (label, expected_win) in [
        ("7D", EtfWindow::Days7),
        ("30D", EtfWindow::Days30),
        ("180D", EtfWindow::Days180),
        ("1Y", EtfWindow::Year1),
        ("YTD", EtfWindow::Ytd),
        ("ALL", EtfWindow::All),
        ("90D", EtfWindow::Days90),
    ] {
        harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
        harness.pump_frame(16.6);
        harness.click_a11y(accesskit::Role::ListBoxOption, label);
        harness.pump_until_idle(60);
        assert_eq!(etf_widget(&harness).config().flow_window, expected_win);
        assert_eq!(etf_widget(&harness).viewport().right_offset, 0.0);
        assert!(!etf_widget(&harness).viewport().is_custom());
    }

    harness.click_a11y(accesskit::Role::RadioButton, "1M");
    harness.pump_until_idle(30);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Monthly
    );
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "30D");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().flow_window, EtfWindow::Days30);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Weekly
    );

    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "7D");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().flow_window, EtfWindow::Days7);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Daily
    );

    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).config().flow_window, EtfWindow::Days30);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Weekly
    );

    harness.click_a11y(accesskit::Role::RadioButton, "1M");
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).config().flow_window, EtfWindow::Days90);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Monthly
    );

    harness.click_a11y(accesskit::Role::RadioButton, "1D");
    harness.pump_until_idle(60);
    assert_eq!(
        etf_widget(&harness).config().flow_granularity,
        EtfGranularity::Daily
    );

    let jump_node = etf_widget(&harness).flow_jump_latest_node();
    assert!(!is_node_visible(&harness, jump_node));

    let before_zoom = etf_widget(&harness).viewport().visible_bars;
    harness.wheel_px(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
        0.0,
        -120.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);
    let after_zoom = etf_widget(&harness).viewport();
    assert!(after_zoom.custom_zoom);
    assert!(after_zoom.is_custom());
    assert!(after_zoom.visible_bars < before_zoom);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: Custom",
    );
    assert_contains_text(harness.window(), "Custom range");

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    let (iss_s, iss_e) = etf_widget(&harness).issuers_day_range();
    assert_eq!(
        (iss_s, iss_e),
        etf_widget(&harness)
            .current_matrix()
            .expect("matrix")
            .window_day_range(EtfWindow::Days90)
    );
    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    let led_r = etf_widget(&harness).ledger_visible_range();
    assert_eq!(led_r.end - led_r.start, iss_e - iss_s);
    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).viewport().custom_zoom);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: Custom",
    );

    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window: Custom");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "90D");
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).viewport().custom_zoom);
    assert!(!etf_widget(&harness).viewport().is_custom());
    assert_eq!(etf_widget(&harness).viewport().right_offset, 0.0);
    assert_eq!(etf_widget(&harness).config().flow_window, EtfWindow::Days90);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 90D",
    );

    harness.wheel_px(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
        0.0,
        -120.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).viewport().custom_zoom);

    harness.drag(
        (
            canvas.x + canvas.width * 0.25,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.75,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).viewport().right_offset > 1.0);
    assert!(is_node_visible(&harness, jump_node));
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: Custom",
    );

    harness.click_node(jump_node);
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).viewport().right_offset, 0.0);
    assert!(!is_node_visible(&harness, jump_node));

    let x_axis_rect = harness.rect_of(etf_widget(&harness).flow_x_axis_row());
    let x_mid = x_axis_rect.origin.x.value() + x_axis_rect.size.width.value() * 0.5;
    let y_mid = x_axis_rect.origin.y.value() + x_axis_rect.size.height.value() * 0.5;
    let before_xdrag = etf_widget(&harness).viewport().visible_bars;
    harness.drag((x_mid, y_mid), (x_mid - 120.0, y_mid), 4);
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).viewport().visible_bars < before_xdrag);

    harness.double_click(x_mid, y_mid);
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).viewport().custom_zoom);
    assert_eq!(etf_widget(&harness).viewport().right_offset, 0.0);

    harness.hover(
        canvas.x + canvas.width * 0.90,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    assert_contains_text(harness.window(), "Others");
    assert_no_visible_text_overlap(harness.window());

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frame(16.6);

    harness.hover(
        canvas.x + canvas.width * 0.65,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    assert_not_contains_text(harness.window(), "Others");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn decisions_8_9_issuers_ledger_and_locale_scheme() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_wide_ledger_snapshot())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("FND00"))
            || h.visible_texts().iter().any(|t| t.contains("Partial"))
    });
    harness.pump_until_idle(60);

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Issuers);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Table, "Leaderboard");
    assert!(
        harness
            .dom_nodes()
            .into_iter()
            .all(|n| n.a11y_role != Some(accesskit::Role::CheckBox))
    );
    assert!(etf_widget(&harness).issuers_compare_set().is_default);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 5);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).issuers_reset_btn_node()
    ));
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::ColumnHeader, "Fund");
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).config().issuer_sort.descending);

    harness.click_a11y(accesskit::Role::ColumnHeader, "Fund");
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).config().issuer_sort.descending);
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::ColumnHeader, "Fund");
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).config().issuer_sort.descending);

    harness.resize(640.0, 300.0);
    harness.pump_until_idle(60);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::RadioButton,
        "Cumulative comparison",
    );
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).issuers_chips_row()
    ));
    harness.click_a11y(accesskit::Role::RadioButton, "Cumulative comparison");
    harness.pump_until_idle(60);
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).issuers_chips_row()
    ));
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::RadioButton, "Leaderboard");
    harness.pump_until_idle(60);

    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(60);

    let issuers_vp = etf_widget(&harness).issuers_rows_viewport();
    let visible_issuer_rows: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
        })
        .collect();
    assert!(visible_issuer_rows.len() >= 10);

    let default_tickers: Vec<SmolStr> = {
        let w = etf_widget(&harness);
        let mat = w.current_matrix().expect("matrix");
        w.issuers_compare_set()
            .active_tickers()
            .map(|(_, ti)| mat.tickers[ti].clone())
            .collect()
    };
    assert_eq!(default_tickers.len(), 5);

    let plotted_row = visible_issuer_rows
        .iter()
        .find(|r| {
            let texts = descendant_texts(&harness, r.id);
            texts.iter().any(|t| t == default_tickers[0].as_str())
        })
        .expect("default plotted row");
    harness.click(
        plotted_row.x + plotted_row.width * 0.5,
        plotted_row.y + plotted_row.height * 0.5,
    );
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Issuers);
    assert!(!etf_widget(&harness).issuers_compare_set().is_default);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 4);
    assert!(is_node_visible(
        &harness,
        etf_widget(&harness).issuers_reset_btn_node()
    ));

    let unplotted_rows: Vec<_> = visible_issuer_rows
        .iter()
        .filter(|r| {
            let texts = descendant_texts(&harness, r.id);
            !default_tickers
                .iter()
                .any(|dt| texts.iter().any(|t| t == dt.as_str()))
        })
        .collect();
    assert!(unplotted_rows.len() >= 3);

    harness.click(
        unplotted_rows[0].x + unplotted_rows[0].width * 0.5,
        unplotted_rows[0].y + unplotted_rows[0].height * 0.5,
    );
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 5);

    harness.click(
        unplotted_rows[1].x + unplotted_rows[1].width * 0.5,
        unplotted_rows[1].y + unplotted_rows[1].height * 0.5,
    );
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 6);

    harness.spy.clear_toasts();
    harness.click(
        unplotted_rows[2].x + unplotted_rows[2].width * 0.5,
        unplotted_rows[2].y + unplotted_rows[2].height * 0.5,
    );
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 6);
    let toasts = harness.spy.toasts();
    assert!(
        toasts
            .iter()
            .any(|t| t.tone == ToastTone::Warning && t.title.contains("6")),
        "expected Warning toast on 7th compared fund, got {toasts:?}"
    );

    harness.click_a11y(accesskit::Role::Button, "Remove from comparison");
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 5);
    assert!(!etf_widget(&harness).issuers_compare_set().is_default);

    harness.click_a11y(accesskit::Role::Button, "Reset");
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).issuers_compare_set().is_default);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 5);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).issuers_reset_btn_node()
    ));

    for _ in 0..5 {
        harness.click_a11y(accesskit::Role::Button, "Remove from comparison");
        harness.pump_until_idle(30);
    }
    assert!(etf_widget(&harness).issuers_compare_set().is_default);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 5);
    assert!(
        etf_widget(&harness)
            .config()
            .issuers_compare_funds
            .is_empty()
    );

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Ledger);
    assert!(!is_node_visible(
        &harness,
        etf_widget(&harness).kpi_strip_node()
    ));
    assert_contains_text(harness.window(), "Total (90D)");
    assert_contains_text(harness.window(), "Avg");
    assert_contains_text(harness.window(), "Max");
    assert_contains_text(harness.window(), "Min");
    assert_contains_text(harness.window(), "--");
    assert_contains_text(harness.window(), "$0.00M");
    assert_no_visible_text_overlap(harness.window());

    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let vp_rect = harness.rect_of(ledger_vp);
    harness.wheel_px(
        vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5,
        vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5,
        0.0,
        1500.0,
        Modifiers::empty(),
    );
    harness.wheel_px(
        vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5,
        vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5,
        0.0,
        800.0,
        Modifiers::SHIFT,
    );
    harness.pump_until_idle(180);
    let (sx, sy) = etf_widget(&harness).ledger_scroll();
    assert!(sx > 0.0);
    assert!(sy > 0.0);
    assert_contains_text(harness.window(), "FND21");

    let ledger_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .expect("ledger row");
    harness.click(ledger_row.x + 40.0, ledger_row.y + ledger_row.height * 0.5);
    harness.pump_until_idle(60);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Flow);
    assert!(etf_widget(&harness).viewport().right_offset > 0.0);

    harness.set_language(Locale::ZhCn);
    harness.pump_until_idle(60);
    assert_contains_text(harness.window(), "累计净流入");
    assert_contains_text(harness.window(), "自定义区间");
    assert_not_contains_text(harness.window(), "总净资产");
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Button, "堆叠").is_none(),
        "standalone stacked toolbar button should be absent in zh-CN"
    );
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Tab, "发行商");
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "区间 (90天)");
    assert_contains_text(harness.window(), "胜率 (90天)");
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Tab, "台账");
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "合计 (90天)");
    assert_no_visible_text_overlap(harness.window());
    harness.click_a11y(accesskit::Role::Tab, "走势");
    harness.pump_until_idle(30);
    harness.set_language(Locale::En);
    harness.pump_until_idle(60);

    let flow_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let chart_rect = harness.rect_of(flow_canvas.id);
    let img_intl = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.pump_until_idle(60);
    let img_asia = harness.readback();
    assert_region_changed(&img_intl, &img_asia, chart_rect, 0.002);
    harness.set_market_scheme(MarketColorScheme::International);
}

fn kpi_card_texts(harness: &WidgetHarness, card_idx: usize) -> Vec<String> {
    let card = etf_widget(harness).kpi_card_nodes()[card_idx];
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant_of(harness.window(), n.id, card))
        .filter_map(|n| n.text)
        .collect()
}

#[test]
fn kpi_card_3_immediate_sync_and_tab_state_independence() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    let init_summary = {
        let w = etf_widget(&harness);
        w.flow_projection()
            .expect("proj")
            .window_summary(w.visible_range())
    };
    let init_kpi3 = kpi_card_texts(&harness, 2);
    assert!(init_kpi3.iter().any(|t| t == "90D flow"));
    assert!(init_kpi3.contains(&format_signed_money(init_summary.total_flow).to_string()));
    assert!(init_kpi3.contains(&format!(
        "Avg {}/D",
        format_signed_money(init_summary.avg_flow)
    )));

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.wheel_px(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
        0.0,
        -240.0,
        Modifiers::empty(),
    );
    let zoom_summary = {
        let w = etf_widget(&harness);
        assert!(w.viewport().custom_zoom);
        w.flow_projection()
            .expect("proj")
            .window_summary(w.visible_range())
    };
    assert_ne!(zoom_summary.bar_count, init_summary.bar_count);
    let zoom_kpi3 = kpi_card_texts(&harness, 2);
    assert!(zoom_kpi3.iter().any(|t| t == "Custom range"));
    assert!(zoom_kpi3.contains(&format_signed_money(zoom_summary.total_flow).to_string()));
    assert!(zoom_kpi3.contains(&format!(
        "Avg {}/D",
        format_signed_money(zoom_summary.avg_flow)
    )));

    harness.drag(
        (
            canvas.x + canvas.width * 0.25,
            canvas.y + canvas.height * 0.5,
        ),
        (
            canvas.x + canvas.width * 0.70,
            canvas.y + canvas.height * 0.5,
        ),
        4,
    );
    harness.pump_frame(16.6);
    let pan_summary = {
        let w = etf_widget(&harness);
        assert!(w.viewport().right_offset > 1.0);
        w.flow_projection()
            .expect("proj")
            .window_summary(w.visible_range())
    };
    let pan_kpi3 = kpi_card_texts(&harness, 2);
    assert!(pan_kpi3.contains(&format_signed_money(pan_summary.total_flow).to_string()));
    assert!(pan_kpi3.contains(&format!(
        "Avg {}/D",
        format_signed_money(pan_summary.avg_flow)
    )));

    harness.click_a11y(accesskit::Role::RadioButton, "ETH");
    harness.pump_frame(16.6);
    let eth_kpi3 = kpi_card_texts(&harness, 2);
    assert!(eth_kpi3.iter().any(|t| t == "+$284.50M"));
    assert!(eth_kpi3.iter().any(|t| t == "Avg +$56.90M/D"));
    assert!(!eth_kpi3.iter().any(|t| t == "$0.00M"));

    harness.click_a11y(accesskit::Role::RadioButton, "BTC");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.pump_frame(16.6);
    let weekly_summary = {
        let w = etf_widget(&harness);
        let proj = w.flow_projection().expect("proj");
        assert!(proj.bars.len() < 120);
        proj.window_summary(w.visible_range())
    };
    assert!(weekly_summary.total_flow.abs() > 1.0);
    let weekly_kpi3 = kpi_card_texts(&harness, 2);
    assert!(weekly_kpi3.contains(&format_signed_money(weekly_summary.total_flow).to_string()));
    assert!(weekly_kpi3.contains(&format!(
        "Avg {}/W",
        format_signed_money(weekly_summary.avg_flow)
    )));

    harness.click_a11y(accesskit::Role::RadioButton, "1M");
    harness.pump_frame(16.6);
    let monthly_kpi3 = kpi_card_texts(&harness, 2);
    assert!(monthly_kpi3.iter().any(|t| t.ends_with("/M")));

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "180D");
    harness.pump_until_idle(30);

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "30D");
    harness.pump_until_idle(30);
    let issuers_vp = etf_widget(&harness).issuers_rows_viewport();
    let row0 = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
        })
        .expect("issuer row");
    harness.click(row0.x + row0.width * 0.5, row0.y + row0.height * 0.5);
    harness.pump_until_idle(30);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "FBTC");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "7D");
    harness.pump_until_idle(30);

    {
        let cfg = etf_widget(&harness).config();
        assert_eq!(cfg.flow_window, EtfWindow::Days180);
        assert_eq!(cfg.flow_granularity, EtfGranularity::Monthly);
        assert_eq!(cfg.flow_funds, vec![SmolStr::new_static("IBIT")]);
        assert_eq!(cfg.issuers_window, EtfWindow::Days30);
        assert!(!cfg.issuers_compare_funds.is_empty());
        assert_eq!(cfg.ledger_window, EtfWindow::Days7);
        assert_eq!(cfg.ledger_granularity, EtfGranularity::Daily);
        assert_eq!(cfg.ledger_funds, vec![SmolStr::new_static("FBTC")]);
    }

    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "IBIT");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 180D",
    );

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 30D",
    );
    assert!(!etf_widget(&harness).issuers_compare_set().is_default);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "FBTC");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 7D",
    );

    harness.click_a11y(accesskit::Role::RadioButton, "ETH");
    harness.pump_until_idle(30);
    let eth_cfg = etf_widget(&harness).config();
    assert!(eth_cfg.flow_funds.is_empty());
    assert!(eth_cfg.issuers_compare_funds.is_empty());
    assert!(eth_cfg.ledger_funds.is_empty());
}

#[test]
fn issuers_rebased_curves_window_win_rate_hover_highlight_and_narrow_columns() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            view: EtfView::Issuers,
            issuers_window: EtfWindow::Days30,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("IBIT"))
    });
    harness.pump_until_idle(60);

    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Period (30D)",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Win % (30D)",
    );

    let (day_start, day_end) = etf_widget(&harness).issuers_day_range();
    let (expected_period_30d, expected_win_rate_30d) = {
        let matrix = etf_widget(&harness).current_matrix().expect("matrix");
        let ibit = matrix.ticker_index("IBIT").expect("IBIT");
        let (pos, pres) = matrix.ticker_window_counts(ibit, day_start, day_end);
        (
            format_signed_money(matrix.ticker_window_flow(ibit, day_start, day_end)),
            format_win_rate(pos, pres),
        )
    };
    let issuers_vp = etf_widget(&harness).issuers_rows_viewport();
    let ibit_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
                && descendant_texts(&harness, n.id).iter().any(|t| t == "IBIT")
        })
        .expect("IBIT row");
    let ibit_texts = descendant_texts(&harness, ibit_row.id);
    assert!(
        ibit_texts.contains(&expected_period_30d.to_string()),
        "expected 30D period {expected_period_30d} in {ibit_texts:?}"
    );
    assert!(
        ibit_texts.contains(&expected_win_rate_30d.to_string()),
        "expected 30D win rate {expected_win_rate_30d} in {ibit_texts:?}"
    );

    let issuers_chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");
    let chart_rect = harness.rect_of(issuers_chart.id);
    let card_root = etf_widget(&harness).issuers_hover_card_root();

    let last_day_x = {
        let cnt = day_end.saturating_sub(day_start);
        let plot = make_plot_rect(issuers_chart.width, issuers_chart.height);
        let x_proj = EtfViewport {
            visible_bars: cnt.max(1) as f64,
            right_offset: 0.0,
            custom_zoom: false,
        }
        .x_projection(cnt, plot.x, plot.width);
        issuers_chart.x + x_proj.index_to_x(cnt - 1)
    };
    harness.hover(last_day_x, issuers_chart.y + issuers_chart.height * 0.5);
    harness.pump_until_idle(30);
    let card_30d = descendant_texts(&harness, card_root);
    assert!(card_30d.iter().any(|t| t == "Period"));
    assert!(
        card_30d.contains(&expected_period_30d.to_string()),
        "rebased curve endpoint on 30D must match Period (30D) {expected_period_30d}: {card_30d:?}"
    );
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(30);

    let img_base = harness.readback();
    let hi_before = etf_widget(&harness).issuers_highlight_updates();
    let base_before = etf_widget(&harness).issuers_base_builds();

    harness.hover(
        ibit_row.x + ibit_row.width * 0.5,
        ibit_row.y + ibit_row.height * 0.5,
    );
    harness.pump_until_idle(20);
    assert!(etf_widget(&harness).issuers_highlight_updates() > hi_before);
    assert_eq!(etf_widget(&harness).issuers_base_builds(), base_before);
    let img_plotted_hover = harness.readback();
    assert_region_changed(&img_base, &img_plotted_hover, chart_rect, 0.001);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(20);

    let chips_row = etf_widget(&harness).issuers_chips_row();
    let first_chip = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.parent == Some(chips_row) && n.width > 1.0 && n.height > 1.0)
        .expect("first chip");
    let hi_before_chip = etf_widget(&harness).issuers_highlight_updates();
    harness.hover(first_chip.x + 12.0, first_chip.y + first_chip.height * 0.5);
    harness.pump_until_idle(20);
    assert_eq!(etf_widget(&harness).issuers_base_builds(), base_before);
    assert!(etf_widget(&harness).issuers_highlight_updates() > hi_before_chip);
    let img_chip_hover = harness.readback();
    assert_region_changed(&img_base, &img_chip_hover, chart_rect, 0.001);

    let btcw_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
                && descendant_texts(&harness, n.id).iter().any(|t| t == "BTCW")
        })
        .expect("unplotted BTCW row");
    harness.hover(
        btcw_row.x + btcw_row.width * 0.5,
        btcw_row.y + btcw_row.height * 0.5,
    );
    harness.pump_until_idle(20);
    let img_unplotted_hover = harness.readback();
    let x0 = chart_rect.origin.x.value().max(0.0) as u32;
    let y0 = chart_rect.origin.y.value().max(0.0) as u32;
    let x1 =
        ((chart_rect.origin.x.value() + chart_rect.size.width.value()) as u32).min(img_base.width);
    let y1 = ((chart_rect.origin.y.value() + chart_rect.size.height.value()) as u32)
        .min(img_base.height);
    let mut diff_px = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y * img_base.width + x) * 4) as usize;
            if img_base.pixels[idx..idx + 4] != img_unplotted_hover.pixels[idx..idx + 4] {
                diff_px += 1;
            }
        }
    }
    assert_eq!(
        diff_px, 0,
        "hovering unplotted BTCW row must not dim plotted chart curves"
    );

    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "ALL");
    harness.pump_until_idle(60);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Period (ALL)",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Win % (ALL)",
    );
    let last_day_all_x = {
        let (s, e) = etf_widget(&harness).issuers_day_range();
        let cnt = e.saturating_sub(s);
        let plot = make_plot_rect(issuers_chart.width, issuers_chart.height);
        let x_proj = EtfViewport {
            visible_bars: cnt.max(1) as f64,
            right_offset: 0.0,
            custom_zoom: false,
        }
        .x_projection(cnt, plot.x, plot.width);
        issuers_chart.x + x_proj.index_to_x(cnt - 1)
    };
    harness.hover(last_day_all_x, issuers_chart.y + issuers_chart.height * 0.5);
    harness.pump_until_idle(30);
    let card_all = descendant_texts(&harness, card_root);
    assert!(card_all.iter().any(|t| t == "Cumulative"));
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(30);

    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "30D");
    harness.pump_until_idle(60);
    harness.resize(320.0, 220.0);
    harness.pump_until_idle(30);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Period (30D)",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Win % (30D)",
    );
    assert_contains_text(harness.window(), "Win 30D");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::ZhCn);
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "胜率·30天");
    assert_no_visible_text_overlap(harness.window());
}

#[test]
fn ledger_lockstep_window_granularity_funds_summary_and_jump_to_flow() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            view: EtfView::Ledger,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Total (90D)"))
    });
    harness.pump_until_idle(60);

    let r90 = etf_widget(&harness).ledger_visible_range();
    assert_eq!(r90.end - r90.start, 91);
    let expected_tot_90 = {
        let w = etf_widget(&harness);
        let mat = w.current_matrix().expect("matrix");
        let proj = w.ledger_projection().expect("ledger proj");
        let mut stats = LedgerSummaryStats::default();
        compute_ledger_summary(&mat, proj, r90.start, r90.end, &mut stats);
        format_signed_money(stats.total_col.total)
    };
    assert_contains_text(harness.window(), expected_tot_90.as_str());

    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let vp_rect = harness.rect_of(ledger_vp);
    harness.wheel_px(
        vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5,
        vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5,
        0.0,
        50_000.0,
        Modifiers::empty(),
    );
    harness.pump_until_idle(60);
    assert_contains_text(harness.window(), "2025-12-15");
    assert_not_contains_text(harness.window(), "2025-11-16");

    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "7D");
    harness.pump_until_idle(60);
    assert_eq!(
        etf_widget(&harness).config().ledger_window,
        EtfWindow::Days7
    );
    assert_eq!(
        etf_widget(&harness).config().ledger_granularity,
        EtfGranularity::Daily
    );
    assert_contains_text(harness.window(), "Total (7D)");
    let r7 = etf_widget(&harness).ledger_visible_range();
    assert_eq!(r7.end - r7.start, 8);
    let expected_tot_7 = {
        let w = etf_widget(&harness);
        let mat = w.current_matrix().expect("matrix");
        let proj = w.ledger_projection().expect("ledger proj");
        let mut stats = LedgerSummaryStats::default();
        compute_ledger_summary(&mat, proj, r7.start, r7.end, &mut stats);
        format_signed_money(stats.total_col.total)
    };
    assert_contains_text(harness.window(), expected_tot_7.as_str());

    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.pump_until_idle(30);
    assert_eq!(
        etf_widget(&harness).config().ledger_window,
        EtfWindow::Days30
    );
    assert_eq!(
        etf_widget(&harness).config().ledger_granularity,
        EtfGranularity::Weekly
    );
    assert_contains_text(harness.window(), "Total (30D)");

    harness.click_a11y(accesskit::Role::RadioButton, "1M");
    harness.pump_until_idle(30);
    assert_eq!(
        etf_widget(&harness).config().ledger_window,
        EtfWindow::Days90
    );
    assert_eq!(
        etf_widget(&harness).config().ledger_granularity,
        EtfGranularity::Monthly
    );
    assert_contains_text(harness.window(), "Total (90D)");

    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(30);
    assert_eq!(
        etf_widget(&harness).config().ledger_funds,
        vec![SmolStr::new_static("IBIT")]
    );
    assert_contains_text(harness.window(), "IBIT");
    assert_not_contains_text(harness.window(), "FBTC");

    let ledger_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .expect("ledger row");
    harness.click(ledger_row.x + 40.0, ledger_row.y + ledger_row.height * 0.5);
    harness.pump_until_idle(60);
    let cfg = etf_widget(&harness).config();
    assert_eq!(cfg.view, EtfView::Flow);
    assert_eq!(cfg.flow_granularity, EtfGranularity::Weekly);
    assert_eq!(cfg.flow_funds, vec![SmolStr::new_static("IBIT")]);
    assert_eq!(cfg.flow_window, EtfWindow::Days90);
}

#[test]
fn protocol_max_64x16384_ledger_far_corner_and_1mb_stack_safety() {
    assert!(std::mem::size_of::<CryptoEtfWidget>() < 4096);

    let tickers: Vec<SmolStr> = (0..MAX_ETF_TICKERS)
        .map(|i| SmolStr::new(format!("F{i:02}")))
        .collect();
    let start = Date::from_calendar_date(1980, Month::January, 1).expect("start");
    let mut rows = Vec::with_capacity(MAX_ETF_DAYS_PER_ASSET);
    for d in 0..MAX_ETF_DAYS_PER_ASSET {
        let cell = ((d % 11) as f64) - 5.0;
        let vals = vec![opt_f(cell); MAX_ETF_TICKERS];
        let total = cell * (MAX_ETF_TICKERS as f64);
        rows.push(EtfFlowRow {
            date: calendar_date(start + TimeDuration::days(d as i64)),
            values: vals,
            total: opt_f(total),
        });
    }
    let max_snap = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    };

    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            view: EtfView::Ledger,
            ledger_window: EtfWindow::All,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(max_snap)),
        true,
    );
    harness.pump_until(Duration::from_secs(10), |h| {
        etf_widget(h)
            .projection()
            .is_some_and(|p| p.bars.len() == MAX_ETF_DAYS_PER_ASSET)
    });
    harness.pump_until_idle(60);

    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let vp_rect = harness.rect_of(ledger_vp);
    let cx = vp_rect.origin.x.value() + vp_rect.size.width.value() * 0.5;
    let cy = vp_rect.origin.y.value() + vp_rect.size.height.value() * 0.5;

    harness.wheel_px(cx, cy, 0.0, 500_000.0, Modifiers::empty());
    harness.wheel_px(cx, cy, 0.0, 20_000.0, Modifiers::SHIFT);
    harness.pump_until_idle(60);

    assert_contains_text(harness.window(), "1980-01-01");
    assert_contains_text(harness.window(), "F63");
    assert_no_visible_text_overlap(harness.window());

    let handle = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let tickers: Vec<SmolStr> = (0..16).map(|i| SmolStr::new(format!("S{i:02}"))).collect();
            let base = Date::from_calendar_date(2023, Month::January, 1).expect("base");
            let mut rows = Vec::with_capacity(1_000);
            for d in 0..1_000_i64 {
                let mut vals = Vec::with_capacity(16);
                let mut total = 0.0f64;
                for f in 0..16 {
                    let v = ((d + f as i64) % 9 - 4) as f64 * 10.0;
                    total += v;
                    vals.push(opt_f(v));
                }
                rows.push(EtfFlowRow {
                    date: calendar_date(base + TimeDuration::days(d)),
                    values: vals,
                    total: opt_f(total),
                });
            }
            let snap = CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: ModelEtfAsset::Btc,
                    tickers,
                    rows,
                }],
                updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
            };
            let (mut h, _rig) = spawn_widget_harness(
                CryptoEtfConfig {
                    bar_mode: EtfBarMode::Stacked,
                    ..CryptoEtfConfig::default()
                },
                Ok(Some(snap)),
                true,
            );
            h.pump_until(Duration::from_secs(5), |h| {
                etf_widget(h)
                    .projection()
                    .is_some_and(|p| p.bars.len() == 1_000)
            });
            h.pump_until_idle(30);
            let canvas = find_node_by_a11y(h.window(), accesskit::Role::Canvas, "ETF chart")
                .expect("canvas");
            h.hover(
                canvas.x + canvas.width * 0.5,
                canvas.y + canvas.height * 0.5,
            );
            h.pump_frame(16.6);
            h.click_a11y(accesskit::Role::Tab, "Issuers");
            h.pump_frame(16.6);
            h.click_a11y(accesskit::Role::Tab, "Ledger");
            h.pump_frame(16.6);
            assert_not_blank(&h.readback());
        })
        .expect("spawn 1MB stack thread");
    handle.join().expect("1MB stack thread finished cleanly");
}

#[test]
fn single_day_single_fund_negative_zero_and_narrow_ui_gates() {
    let edge_snap = CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
                rows: vec![
                    EtfFlowRow {
                        date: cal(2026, 3, 14),
                        values: vec![opt_f(-0.0), opt_f(20.0)],
                        total: opt_f(20.0),
                    },
                    EtfFlowRow {
                        date: cal(2026, 3, 15),
                        values: vec![OptFiniteF64::NONE, OptFiniteF64::NONE],
                        total: opt_f(42.5),
                    },
                ],
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Hype,
                tickers: vec![SmolStr::new_static("BHYP")],
                rows: vec![EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![opt_f(12.5)],
                    total: opt_f(12.5),
                }],
            },
        ],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    };

    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            asset: EtfAsset::Hype,
            show_cumulative: true,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(edge_snap)),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$12.50M"))
    });
    harness.pump_until_idle(60);

    let flow_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    assert_region_non_uniform(&harness.readback(), harness.rect_of(flow_canvas.id));

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(60);
    let issuers_canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers canvas");
    assert_region_non_uniform(&harness.readback(), harness.rect_of(issuers_canvas.id));

    assert!(
        harness
            .dom_nodes()
            .into_iter()
            .all(|n| n.a11y_role != Some(accesskit::Role::CheckBox))
    );
    let single_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::Row))
        .expect("single issuer row");
    harness.click(
        single_row.x + single_row.width * 0.5,
        single_row.y + single_row.height * 0.5,
    );
    harness.pump_frame(16.6);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Issuers);
    assert!(
        etf_widget(&harness)
            .config()
            .issuers_compare_funds
            .is_empty()
    );
    assert!(etf_widget(&harness).issuers_compare_set().is_default);
    assert_eq!(etf_widget(&harness).issuers_compare_set().len(), 1);

    harness.click_a11y(accesskit::Role::RadioButton, "BTC");
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "$0.00M");
    assert_not_contains_text(harness.window(), "-$0.00M");

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    assert_contains_text(harness.window(), "$0.00M");
    assert_contains_text(harness.window(), "--");
    assert_not_contains_text(harness.window(), "-$0.00M");

    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    let btc_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        btc_canvas.x + btc_canvas.width * 0.75,
        btc_canvas.y + btc_canvas.height * 0.5,
    );
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);

    harness.resize(320.0, 220.0);
    harness.pump_until_idle(30);
    for locale in [Locale::En, Locale::ZhCn] {
        harness.set_language(locale);
        harness.pump_until_idle(30);
        for tab_idx in 0..3 {
            let view_label = match (locale, tab_idx) {
                (Locale::En, 0) => "Flow",
                (Locale::En, 1) => "Issuers",
                (Locale::En, 2) => "Ledger",
                (Locale::ZhCn, 0) => "走势",
                (Locale::ZhCn, 1) => "发行商",
                _ => "台账",
            };
            harness.click_a11y(accesskit::Role::Tab, view_label);
            harness.pump_frames(2, 16.6);
            assert_no_visible_text_overlap(harness.window());
            let pane_c = harness
                .manager
                .stage()
                .pane_container(&harness.primary_pane)
                .expect("pane container");
            assert_contained_within(
                harness.window(),
                etf_widget(&harness).toolbar_node(),
                pane_c,
                1.5,
            );
            assert_not_blank(&harness.readback());
        }
    }
    harness.set_language(Locale::En);
    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(30);
    harness.run_standard_ui_gates();
}

fn descendant_texts(harness: &WidgetHarness, root: NodeId) -> Vec<String> {
    harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant_of(harness.window(), n.id, root))
        .filter_map(|n| n.text)
        .filter(|t| !t.is_empty())
        .collect()
}

fn build_tall_wide_snapshot(days: usize, issuers: usize) -> CryptoEtfSnapshot {
    let tickers: Vec<SmolStr> = (0..issuers)
        .map(|i| SmolStr::new(format!("FND{i:02}")))
        .collect();
    let start = Date::from_calendar_date(2025, Month::January, 1).expect("start");
    let mut rows = Vec::with_capacity(days);
    for d in 0..days {
        let mut vals = Vec::with_capacity(issuers);
        let mut total = 0.0f64;
        for f in 0..issuers {
            let v = (((d + f) % 9) as f64 - 4.0) * 15.0 + ((issuers - f) as f64);
            total += v;
            vals.push(opt_f(v));
        }
        rows.push(EtfFlowRow {
            date: calendar_date(start + TimeDuration::days(d as i64)),
            values: vals,
            total: opt_f(total),
        });
    }
    CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    }
}

#[test]
fn flow_static_legend_and_unified_hover_card_single_and_multi_fund() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            ma_period: EtfMaPeriod::Days7,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    assert!(!etf_widget(&harness).is_flow_hover_card_visible());
    let plot_box = etf_widget(&harness).flow_plot_canvas_box();
    let legend_texts = descendant_texts(&harness, plot_box);
    assert!(legend_texts.len() <= 3 && !legend_texts.is_empty());
    assert!(legend_texts.iter().any(|t| t == "Net"));
    assert!(legend_texts.iter().any(|t| t == "Cumulative"));
    assert!(legend_texts.iter().any(|t| t == "7D MA"));
    for t in &legend_texts {
        assert!(!t.contains('$'));
        assert!(!t.contains("2026-"));
        assert!(!t.contains("2025-"));
    }

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        canvas.x + canvas.width - 10.0,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let card_root = etf_widget(&harness).flow_hover_card_root();
    let multi_card = descendant_texts(&harness, card_root);
    assert!(multi_card.iter().any(|t| t.contains("2026-03-15")));
    assert!(multi_card.iter().any(|t| t == "Net"));
    assert!(multi_card.iter().any(|t| t == "Cumulative"));
    assert!(multi_card.iter().any(|t| t == "7D MA"));
    assert!(multi_card.iter().any(|t| t == "IBIT"));
    assert!(multi_card.iter().any(|t| t == "Others"));
    assert!(multi_card.iter().any(|t| t.contains("1 unreported")));
    assert_no_visible_text_overlap(harness.window());

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(60);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_frame(16.6);
    harness.click_a11y(accesskit::Role::ListBoxOption, "IBIT");
    harness.pump_frame(16.6);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    harness.hover(
        canvas.x + canvas.width - 10.0,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let single_card = descendant_texts(&harness, card_root);
    assert!(single_card.iter().any(|t| t.contains("2026-03-15")));
    assert!(single_card.iter().any(|t| t == "Net"));
    assert!(single_card.iter().any(|t| t == "Cumulative"));
    assert!(single_card.iter().any(|t| t == "7D MA"));
    assert!(!single_card.iter().any(|t| t == "Others"));
    assert!(!single_card.iter().any(|t| t.contains("unreported")));
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(60);
    harness.click_a11y(accesskit::Role::Switch, "switch");
    harness.pump_until_idle(60);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    let legend_no_cum = descendant_texts(&harness, plot_box);
    assert!(!legend_no_cum.iter().any(|t| t == "Cumulative"));
    assert_eq!(legend_no_cum.len(), 2);

    harness.hover(
        canvas.x + canvas.width - 10.0,
        canvas.y + canvas.height * 0.45,
    );
    harness.pump_until_idle(60);
    let card_no_cum = descendant_texts(&harness, card_root);
    assert!(!card_no_cum.iter().any(|t| t == "Cumulative"));
    assert!(card_no_cum.iter().any(|t| t == "Net"));
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(60);
    harness.click_a11y(accesskit::Role::Switch, "switch");
    harness.pump_until_idle(60);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);

    for locale in [Locale::ZhCn, Locale::En] {
        harness.set_language(locale);
        harness.pump_until_idle(60);
        for (w, h) in [
            (320.0f32, 220.0f32),
            (420.0, 600.0),
            (640.0, 300.0),
            (1280.0, 800.0),
        ] {
            harness.resize(w, h);
            harness.pump_frames(2, 16.6);
            let c = find_node_by_a11y(
                harness.window(),
                accesskit::Role::Canvas,
                if locale == Locale::ZhCn {
                    "ETF 图表"
                } else {
                    "ETF chart"
                },
            )
            .expect("flow canvas");
            harness.hover(c.x + c.width * 0.75, c.y + c.height * 0.45);
            harness.pump_frames(2, 16.6);
            assert_no_visible_text_overlap(harness.window());
        }
    }
}

#[test]
fn issuers_static_legend_and_dual_column_hover_card() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            view: EtfView::Issuers,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("IBIT"))
    });
    harness.pump_until_idle(60);

    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());
    assert!(
        harness
            .dom_nodes()
            .into_iter()
            .all(|n| n.a11y_role != Some(accesskit::Role::CheckBox))
    );

    let issuers_plot_box = harness
        .window()
        .parent(etf_widget(&harness).issuers_base_chart_node())
        .expect("issuers plot box");
    assert!(descendant_texts(&harness, issuers_plot_box).is_empty());

    let chips_row = etf_widget(&harness).issuers_chips_row();
    let chip_texts = descendant_texts(&harness, chips_row);
    assert_eq!(chip_texts.len(), 5);
    for t in &chip_texts {
        assert!(!t.contains('$'));
        assert!(!t.contains("2026-"));
        assert!(!t.contains("2025-"));
    }

    let chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");
    let card_root = etf_widget(&harness).issuers_hover_card_root();

    let mut saw_unreported = false;
    for step in 0..90usize {
        let frac = 0.05 + (step as f32) * 0.01;
        if frac >= 0.96 {
            break;
        }
        harness.hover(chart.x + chart.width * frac, chart.y + chart.height * 0.5);
        harness.pump_frame(16.6);
        let texts = descendant_texts(&harness, card_root);
        if texts.iter().any(|t| t == "--") {
            saw_unreported = true;
            assert!(texts.iter().any(|t| t == "Daily"));
            assert!(texts.iter().any(|t| t == "Period"));
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("2026-") || t.contains("2025-"))
            );
            assert!(texts.iter().any(|t| t.contains('$')));
            break;
        }
    }
    assert!(
        saw_unreported,
        "expected dual-column card with -- for unreported daily cell"
    );
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::ZhCn);
    harness.pump_until_idle(30);
    let zh_chart = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "累计对比")
        .expect("zh issuers chart");
    harness.hover(
        zh_chart.x + zh_chart.width * 0.5,
        zh_chart.y + zh_chart.height * 0.5,
    );
    harness.pump_until_idle(30);
    let zh_texts = descendant_texts(&harness, card_root);
    assert!(zh_texts.iter().any(|t| t == "当日"));
    assert!(zh_texts.iter().any(|t| t == "区间累计"));
    assert_no_visible_text_overlap(harness.window());
    harness.set_language(Locale::En);
    harness.pump_until_idle(30);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());

    harness.hover(chart.x + chart.width * 0.5, chart.y + chart.height * 0.5);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    harness.resize(640.0, 300.0);
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::RadioButton, "Cumulative comparison");
    harness.pump_until_idle(30);
    let compact_chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("compact issuers chart");
    harness.hover(
        compact_chart.x + compact_chart.width * 0.5,
        compact_chart.y + compact_chart.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    harness.click_a11y(accesskit::Role::RadioButton, "Leaderboard");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());

    harness.resize(1280.0, 800.0);
    harness.pump_until_idle(30);
    let full_chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("full issuers chart");
    harness.hover(
        full_chart.x + full_chart.width * 0.5,
        full_chart.y + full_chart.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    harness.click_a11y(accesskit::Role::RadioButton, "SOL");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());
}

#[test]
fn ledger_tall_4k_first_switch_fills_viewport_and_scrollbar_aligned() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoEtfWidget>()
        .expect("register");
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Tall4K"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id,
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                        config: Some(
                            VersionedWidgetConfig::encode(&CryptoEtfConfig::default())
                                .expect("encode"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1600.0), px(1800.0)),
        HeadlessBackend::Auto,
        |_rt, services, host| {
            let hub = Arc::new(InMemoryKytrixHub::new());
            hub.state.write().etf = Ok(Some(build_tall_wide_snapshot(120, 26)));
            hub.set_entitlements(Some(entitlements(true)));
            services.insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("tall-user")));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        etf_widget(h)
            .projection()
            .is_some_and(|p| p.bars.len() == 120)
    });
    harness.pump_until_idle(60);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(60);

    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let vp_rect = harness.rect_of(ledger_vp);
    let expected_min_rows = (vp_rect.size.height.value() / 24.0).floor() as usize;
    let visible_rows: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .collect();
    assert!(
        visible_rows.len() >= expected_min_rows && visible_rows.len() > 44,
        "expected >= {expected_min_rows} (>44) visible ledger rows on first switch, got {}",
        visible_rows.len()
    );
    let max_row_bottom = visible_rows
        .iter()
        .map(|r| r.y + r.height)
        .fold(0.0f32, f32::max);
    let vp_bottom = vp_rect.origin.y.value() + vp_rect.size.height.value();
    assert!(
        max_row_bottom >= vp_bottom - 24.0,
        "ledger rows stop at {max_row_bottom}, leaving gap before viewport bottom {vp_bottom}"
    );

    let vp_right = vp_rect.origin.x.value() + vp_rect.size.width.value();
    let sb_thumb_rects: Vec<[f32; 4]> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.parent == Some(ledger_vp))
        .filter_map(|n| {
            let mot = harness.window().node_motion(n.id);
            let [x, y, w, h] = mot.rect_override()?;
            (mot.opacity.is_some_and(|op| op > 0.1)
                && (2.0..=8.0).contains(&w)
                && h >= 20.0
                && x >= vp_right - 12.0
                && x + w <= vp_right)
                .then_some([x, y, w, h])
        })
        .collect();
    assert!(
        !sb_thumb_rects.is_empty(),
        "expected aligned vertical scrollbar thumb inside ledger viewport"
    );

    harness.resize(2400.0, 1600.0);
    harness.pump_until_idle(60);
    let visible_ticker_headers: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible && n.kind == "Text" && n.text.as_deref().is_some_and(|t| t.starts_with("FND"))
        })
        .collect();
    assert!(
        visible_ticker_headers.len() > 20,
        "expected > 20 visible ledger columns at 2400px, got {}",
        visible_ticker_headers.len()
    );
    assert_no_visible_text_overlap(harness.window());

    let mut reg_issuers = WidgetRegistry::new();
    reg_issuers
        .register_widget::<CryptoEtfWidget>()
        .expect("register");
    let pane_i = PaneId::generate();
    let ws_i = WorkspaceId::generate();
    let doc_i = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_i.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_i,
            name: SmolStr::new_static("TallIssuers"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_i,
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                        config: Some(
                            VersionedWidgetConfig::encode(&CryptoEtfConfig::default())
                                .expect("encode"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut issuers_harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        reg_issuers,
        doc_i,
        LogicalSize::new(px(1280.0), px(1800.0)),
        HeadlessBackend::Auto,
        |_rt, services, host| {
            let hub = Arc::new(InMemoryKytrixHub::new());
            hub.state.write().etf = Ok(Some(build_tall_wide_snapshot(120, 30)));
            hub.set_entitlements(Some(entitlements(true)));
            services.insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("tall-issuers")));
        },
    );
    issuers_harness.pump_until(Duration::from_secs(5), |h| {
        etf_widget(h)
            .projection()
            .is_some_and(|p| p.bars.len() == 120)
    });
    issuers_harness.pump_until_idle(60);

    issuers_harness.click_a11y(accesskit::Role::Tab, "Issuers");
    issuers_harness.pump_until_idle(60);
    let issuers_vp = etf_widget(&issuers_harness).issuers_rows_viewport();
    let ivp_rect = issuers_harness.rect_of(issuers_vp);
    let expected_issuers = ((ivp_rect.size.height.value() / 28.0).floor() as usize).min(30);
    let visible_issuer_rows: Vec<_> = issuers_harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(issuers_harness.window(), n.id, issuers_vp)
        })
        .collect();
    assert!(
        visible_issuer_rows.len() >= expected_issuers && visible_issuer_rows.len() > 20,
        "expected >= {expected_issuers} (>20) visible issuer rows on first switch, got {}",
        visible_issuer_rows.len()
    );
}

#[test]
fn resize_wake_convergence_on_layout_change_and_monotonic_pools() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoEtfWidget>()
        .expect("register");
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("ResizeWake"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id,
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                        config: Some(
                            VersionedWidgetConfig::encode(&CryptoEtfConfig::default())
                                .expect("encode"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1600.0), px(1800.0)),
        HeadlessBackend::Auto,
        |_rt, services, host| {
            let hub = Arc::new(InMemoryKytrixHub::new());
            hub.state.write().etf = Ok(Some(build_tall_wide_snapshot(120, 35)));
            hub.set_entitlements(Some(entitlements(true)));
            services.insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("resize-user")));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        etf_widget(h)
            .projection()
            .is_some_and(|p| p.bars.len() == 120)
    });
    harness.pump_until_idle(60);

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    harness.host.dispatcher.attach_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::AcqRel);
    }));
    harness.set_reduce_motion(true);
    harness.pump_until_idle(30);

    let wakes_before_ledger_mount = wakes.load(Ordering::Acquire);
    let ledger_tab =
        find_node_by_a11y(harness.window(), accesskit::Role::Tab, "Ledger").expect("Ledger tab");
    harness.host.dispatcher.run_pending();
    harness.headless.click(
        harness.win,
        ledger_tab.x + ledger_tab.width * 0.5,
        ledger_tab.y + ledger_tab.height * 0.5,
    );
    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        harness
            .manager
            .tick_pending(window, reactive, &harness.registry, &harness.host);
    }
    harness
        .headless
        .step_window(harness.win, 16.6)
        .expect("step");
    assert!(
        wakes.load(Ordering::Acquire) > wakes_before_ledger_mount,
        "expected Ledger mount on_layout_change to invoke Dispatcher::wake()"
    );
    assert!(
        harness.host.dispatcher.has_pending(),
        "expected Ledger mount on_layout_change to enqueue Dispatcher task via post()"
    );
    harness.pump_until_idle(60);

    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    for (w, h) in [(800.0f32, 600.0f32), (2000.0, 2000.0), (1600.0, 1800.0)] {
        let wakes_before = wakes.load(Ordering::Acquire);
        harness.host.dispatcher.run_pending();
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(h)),
            ui::math::ScaleFactor::ONE,
        );
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("win");
            harness
                .manager
                .tick_pending(window, reactive, &harness.registry, &harness.host);
        }
        harness
            .headless
            .step_window(harness.win, 16.6)
            .expect("step");
        assert!(
            wakes.load(Ordering::Acquire) > wakes_before,
            "expected Ledger resize to {w}x{h} to invoke Dispatcher::wake()"
        );
        assert!(
            harness.host.dispatcher.has_pending(),
            "expected Ledger resize to {w}x{h} to enqueue Dispatcher task via post()"
        );
        harness.pump_until_idle(60);
        let vp_rect = harness.rect_of(ledger_vp);
        let vp_h = vp_rect.size.height.value();
        let vp_bottom = vp_rect.origin.y.value() + vp_h;
        let expected_min_rows = (vp_h / 24.0).floor() as usize;
        let vis_rows: Vec<_> = harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && is_descendant_of(harness.window(), n.id, ledger_vp)
            })
            .collect();
        assert!(
            vis_rows.len() >= expected_min_rows,
            "Ledger at {w}x{h}: expected >= {expected_min_rows} visible rows, got {}",
            vis_rows.len()
        );
        let max_row_bottom = vis_rows
            .iter()
            .map(|r| r.y + r.height)
            .fold(0.0f32, f32::max);
        assert!(
            max_row_bottom >= vp_bottom - 24.0,
            "Ledger at {w}x{h}: rows stop at {max_row_bottom}, leaving gap before {vp_bottom}"
        );
        assert_no_visible_text_overlap(harness.window());
    }

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(60);
    let issuers_vp = etf_widget(&harness).issuers_rows_viewport();
    for (w, h) in [(800.0f32, 600.0f32), (2000.0, 2000.0), (1600.0, 1800.0)] {
        let wakes_before = wakes.load(Ordering::Acquire);
        harness.host.dispatcher.run_pending();
        harness.headless.resize_window(
            harness.win,
            LogicalSize::new(px(w), px(h)),
            ui::math::ScaleFactor::ONE,
        );
        {
            let (window, reactive) = harness
                .headless
                .window_and_reactive_mut(harness.win)
                .expect("win");
            harness
                .manager
                .tick_pending(window, reactive, &harness.registry, &harness.host);
        }
        harness
            .headless
            .step_window(harness.win, 16.6)
            .expect("step");
        assert!(
            wakes.load(Ordering::Acquire) > wakes_before,
            "expected Issuers resize to {w}x{h} to invoke Dispatcher::wake()"
        );
        assert!(
            harness.host.dispatcher.has_pending(),
            "expected Issuers resize to {w}x{h} to enqueue Dispatcher task via post()"
        );
        harness.pump_until_idle(60);
        let vp_rect = harness.rect_of(issuers_vp);
        let vp_h = vp_rect.size.height.value();
        let vp_bottom = vp_rect.origin.y.value() + vp_h;
        let expected_min = ((vp_h / 28.0).floor() as usize).min(35);
        let vis_rows: Vec<_> = harness
            .dom_nodes()
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Row)
                    && is_descendant_of(harness.window(), n.id, issuers_vp)
            })
            .collect();
        assert!(
            vis_rows.len() >= expected_min,
            "Issuers at {w}x{h}: expected >= {expected_min} visible rows, got {}",
            vis_rows.len()
        );
        if vis_rows.len() < 35 {
            let max_row_bottom = vis_rows
                .iter()
                .map(|r| r.y + r.height)
                .fold(0.0f32, f32::max);
            assert!(
                max_row_bottom >= vp_bottom - 28.0,
                "Issuers at {w}x{h}: rows stop at {max_row_bottom}, leaving gap before {vp_bottom}"
            );
        }
        assert_no_visible_text_overlap(harness.window());
    }
    harness.host.dispatcher.detach_waker();
}

#[test]
fn hover_card_transitions_edge_clamping_empty_and_single_fund_assets() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig {
            ma_period: EtfMaPeriod::Days7,
            ..CryptoEtfConfig::default()
        },
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    let flow_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        flow_canvas.x + flow_canvas.width - 10.0,
        flow_canvas.y + flow_canvas.height - 10.0,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let flow_card_rect = harness.visual_rect_of(etf_widget(&harness).flow_hover_card_root());
    let vp = harness.window().viewport();
    assert!(
        flow_card_rect.origin.x.value() >= 0.0
            && flow_card_rect.origin.y.value() >= 0.0
            && flow_card_rect.origin.x.value() + flow_card_rect.size.width.value()
                <= vp.width.value() + 0.5
            && flow_card_rect.origin.y.value() + flow_card_rect.size.height.value()
                <= vp.height.value() + 0.5,
        "Flow HoverCard clipped at edge: card={flow_card_rect:?}, vp={vp:?}"
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());
    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(30);
    assert!(
        !etf_widget(&harness).is_flow_hover_card_visible(),
        "Flow HoverCard leaked as ghost after Ledger roundtrip"
    );

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    let issuers_canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers canvas");
    harness.hover(
        issuers_canvas.x + issuers_canvas.width - 10.0,
        issuers_canvas.y + issuers_canvas.height - 10.0,
    );
    harness.pump_until_idle(60);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    let issuers_card_rect = harness.visual_rect_of(etf_widget(&harness).issuers_hover_card_root());
    let vp2 = harness.window().viewport();
    assert!(
        issuers_card_rect.origin.x.value() >= 0.0
            && issuers_card_rect.origin.y.value() >= 0.0
            && issuers_card_rect.origin.x.value() + issuers_card_rect.size.width.value()
                <= vp2.width.value() + 0.5
            && issuers_card_rect.origin.y.value() + issuers_card_rect.size.height.value()
                <= vp2.height.value() + 0.5,
        "Issuers HoverCard clipped at edge: card={issuers_card_rect:?}, vp={vp2:?}"
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    assert!(
        !etf_widget(&harness).is_issuers_hover_card_visible(),
        "Issuers HoverCard leaked as ghost after Ledger roundtrip"
    );

    harness.hover(
        issuers_canvas.x + issuers_canvas.width * 0.5,
        issuers_canvas.y + issuers_canvas.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    let issuer_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(
                    harness.window(),
                    n.id,
                    etf_widget(&harness).issuers_rows_viewport(),
                )
        })
        .expect("issuer row");
    harness.click(
        issuer_row.x + issuer_row.width * 0.5,
        issuer_row.y + issuer_row.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Issuers);
    assert!(!etf_widget(&harness).is_issuers_hover_card_visible());
    assert!(!etf_widget(&harness).issuers_compare_set().is_default);
    harness.click_a11y(accesskit::Role::Button, "Reset");
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).issuers_compare_set().is_default);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let ledger_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .expect("ledger row");
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    let ledger_row_rect = harness.rect_of(ledger_row.id);
    let lr_x = ledger_row_rect.origin.x.value() + 40.0;
    let lr_y = ledger_row_rect.origin.y.value() + ledger_row_rect.size.height.value() * 0.5;
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerMove {
            position: ui::math::LogicalPoint::new(px(lr_x), px(lr_y)),
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: ui::math::LogicalPoint::new(px(lr_x), px(lr_y)),
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: ui::math::LogicalPoint::new(px(lr_x), px(lr_y)),
            button: ui::event::PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Flow);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(30);
    harness.click_a11y(accesskit::Role::Switch, "switch");
    harness.click_a11y(accesskit::Role::RadioButton, "30D MA");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(30);
    let c_btc =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(c_btc.x + c_btc.width * 0.6, c_btc.y + c_btc.height * 0.5);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let card_texts = descendant_texts(&harness, etf_widget(&harness).flow_hover_card_root());
    assert!(card_texts.iter().any(|t| t == "30D MA"));
    assert!(!card_texts.iter().any(|t| t == "Cumulative"));

    harness.click_a11y(accesskit::Role::RadioButton, "SOL");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());

    harness.click_a11y(accesskit::Role::RadioButton, "HYPE");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());
    let c_hype =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        c_hype.x + c_hype.width * 0.5,
        c_hype.y + c_hype.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let hype_flow_card = descendant_texts(&harness, etf_widget(&harness).flow_hover_card_root());
    assert!(hype_flow_card.iter().any(|t| t.contains("+$12.50M")));
    assert!(!hype_flow_card.iter().any(|t| t == "Others"));

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());
    let ic_hype = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers canvas");
    harness.hover(
        ic_hype.x + ic_hype.width * 0.5,
        ic_hype.y + ic_hype.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    let hype_issuers_card =
        descendant_texts(&harness, etf_widget(&harness).issuers_hover_card_root());
    assert!(hype_issuers_card.iter().any(|t| t == "BHYP"));
    assert!(hype_issuers_card.iter().any(|t| t == "+$12.50M"));
}

#[test]
fn narrow_and_4k_locale_parity_no_overlap_with_partial_badge() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    for locale in [Locale::En, Locale::ZhCn] {
        harness.set_language(locale);
        harness.pump_until_idle(30);
        for (w, h) in [
            (320.0f32, 220.0f32),
            (480.0, 360.0),
            (1280.0, 800.0),
            (3840.0, 2160.0),
        ] {
            harness.resize(w, h);
            harness.pump_until_idle(30);
            for tab_idx in 0..3 {
                let view_label = match (locale, tab_idx) {
                    (Locale::En, 0) => "Flow",
                    (Locale::En, 1) => "Issuers",
                    (Locale::En, 2) => "Ledger",
                    (Locale::ZhCn, 0) => "走势",
                    (Locale::ZhCn, 1) => "发行商",
                    _ => "台账",
                };
                harness.click_a11y(accesskit::Role::Tab, view_label);
                harness.pump_until_idle(30);
                let partial_needle = if locale == Locale::En {
                    "Partial 11/12"
                } else {
                    "部分披露 11/12"
                };
                if tab_idx == 0 {
                    assert!(is_node_visible(
                        &harness,
                        etf_widget(&harness).kpi_strip_node()
                    ));
                    assert_contains_text(harness.window(), partial_needle);
                    assert_contains_text(harness.window(), "2026-03-15");
                } else {
                    assert!(!is_node_visible(
                        &harness,
                        etf_widget(&harness).kpi_strip_node()
                    ));
                    assert_not_contains_text(harness.window(), partial_needle);
                }
                assert_no_visible_text_overlap(harness.window());
            }
        }
    }
}

#[test]
fn flow_and_issuers_hover_card_follows_cursor_xy_offset_flip_hud_clamp_deadzone_zoom_and_pin() {
    let (mut harness, _rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        true,
    );
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$120.30M"))
    });
    harness.pump_until_idle(60);

    let flow_canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let flow_card = etf_widget(&harness).flow_hover_card_root();

    let (bar_cx, bar_step) = {
        let w = etf_widget(&harness);
        let len = w.projection().expect("proj").bars.len();
        let plot = make_plot_rect(flow_canvas.width, flow_canvas.height);
        let x_proj = w.viewport().x_projection(len, plot.x, plot.width);
        let vis = x_proj.visible_range(len);
        let mid = (vis.start + vis.end) / 2;
        (
            flow_canvas.x + x_proj.index_to_x(mid),
            x_proj.step_px as f32,
        )
    };
    let dx_same_bar = (bar_step * 0.25).clamp(1.0, 4.0);
    let y0 = flow_canvas.y + HUD_TOP_CLEARANCE_PX + 80.0;
    let x0 = bar_cx - dx_same_bar;

    harness.hover(x0, y0);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let r0 = harness.visual_rect_of(flow_card);
    assert!((r0.origin.x.value() - (x0 + 12.0)).abs() <= 1.5);
    assert!((r0.origin.y.value() - y0).abs() <= 1.5);

    let updates_before_follow = etf_widget(&harness).flow_hover_updates();
    let x1 = bar_cx + dx_same_bar;
    harness.hover(x1, y0);
    harness.pump_until_idle(30);
    let r1 = harness.visual_rect_of(flow_card);
    assert!((r1.origin.x.value() - (x1 + 12.0)).abs() <= 1.5);
    assert!((r1.origin.y.value() - y0).abs() <= 1.5);
    assert!(r1.origin.x.value() > r0.origin.x.value() + 0.5);
    assert_eq!(
        etf_widget(&harness).flow_hover_updates(),
        updates_before_follow
    );

    let y1 = y0 + 42.0;
    harness.hover(x1, y1);
    harness.pump_until_idle(30);
    let r2 = harness.visual_rect_of(flow_card);
    assert!((r2.origin.x.value() - (x1 + 12.0)).abs() <= 1.5);
    assert!((r2.origin.y.value() - y1).abs() <= 1.5);
    assert_eq!(
        etf_widget(&harness).flow_hover_updates(),
        updates_before_follow
    );

    harness.hover(x1 + 0.3, y1 + 0.3);
    let deadzone_out = harness.pump_frame(16.6);
    assert!(deadzone_out.idle);
    let r_dead = harness.visual_rect_of(flow_card);
    assert_eq!(r_dead.origin, r2.origin);

    let hud_y = flow_canvas.y + 4.0;
    harness.hover(x1, hud_y);
    harness.pump_until_idle(30);
    let r_hud = harness.visual_rect_of(flow_card);
    assert!((r_hud.origin.y.value() - (flow_canvas.y + HUD_TOP_CLEARANCE_PX)).abs() <= 1.5);

    let x_right = flow_canvas.x + flow_canvas.width - 12.0;
    harness.hover(x_right, y0);
    harness.pump_until_idle(30);
    let r_flip = harness.visual_rect_of(flow_card);
    assert!(r_flip.origin.x.value() + r_flip.size.width.value() <= x_right - 12.0 + 1.5);

    let zoom_x = flow_canvas.x + flow_canvas.width * 0.5;
    let zoom_y = flow_canvas.y + flow_canvas.height * 0.5;
    harness.hover(zoom_x, zoom_y);
    harness.pump_until_idle(30);
    harness.wheel_px(zoom_x, zoom_y, 0.0, -240.0, Modifiers::empty());
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
    let r_zoom = harness.visual_rect_of(flow_card);
    assert!((r_zoom.origin.x.value() - (zoom_x + 12.0)).abs() <= 1.5);
    assert!((r_zoom.origin.y.value() - zoom_y).abs() <= 1.5);

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);
    let issuers_canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers canvas");
    let issuers_card = etf_widget(&harness).issuers_hover_card_root();

    let (day_cx, day_step) = {
        let w = etf_widget(&harness);
        let (day_start, day_end) = w.issuers_day_range();
        let day_count = day_end.saturating_sub(day_start);
        let plot = make_plot_rect(issuers_canvas.width, issuers_canvas.height);
        let x_proj = EtfViewport {
            visible_bars: day_count.max(1) as f64,
            right_offset: 0.0,
            custom_zoom: false,
        }
        .x_projection(day_count, plot.x, plot.width);
        let mid_rel = day_count / 2;
        (
            issuers_canvas.x + x_proj.index_to_x(mid_rel),
            x_proj.step_px as f32,
        )
    };
    let ix_step = (day_step * 0.25).clamp(1.0, 4.0);
    let ix0 = day_cx - ix_step;
    let iy0 = issuers_canvas.y + HUD_TOP_CLEARANCE_PX + 60.0;
    harness.hover(ix0, iy0);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_issuers_hover_card_visible());
    let ir0 = harness.visual_rect_of(issuers_card);
    assert!((ir0.origin.x.value() - (ix0 + 12.0)).abs() <= 1.5);
    assert!((ir0.origin.y.value() - iy0).abs() <= 1.5);

    let ix1 = day_cx + ix_step;
    let iy1 = iy0 + 28.0;
    harness.hover(ix1, iy1);
    harness.pump_until_idle(30);
    let ir1 = harness.visual_rect_of(issuers_card);
    assert!((ir1.origin.x.value() - (ix1 + 12.0)).abs() <= 1.5);
    assert!((ir1.origin.y.value() - iy1).abs() <= 1.5);

    harness.hover(ix1 + 0.3, iy1 + 0.3);
    let issuers_dz = harness.pump_frame(16.6);
    assert!(issuers_dz.idle);
    assert_eq!(harness.visual_rect_of(issuers_card).origin, ir1.origin);

    harness.hover(ix1, issuers_canvas.y + 4.0);
    harness.pump_until_idle(30);
    let ir_hud = harness.visual_rect_of(issuers_card);
    assert!((ir_hud.origin.y.value() - (issuers_canvas.y + HUD_TOP_CLEARANCE_PX)).abs() <= 1.5);

    let ix_right = issuers_canvas.x + issuers_canvas.width - 12.0;
    harness.hover(ix_right, iy0);
    harness.pump_until_idle(30);
    let ir_flip = harness.visual_rect_of(issuers_card);
    assert!(ir_flip.origin.x.value() + ir_flip.size.width.value() <= ix_right - 12.0 + 1.5);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);
    let ledger_vp = etf_widget(&harness).ledger_rows_viewport();
    let ledger_row = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .expect("ledger row");
    harness.click(ledger_row.x + 40.0, ledger_row.y + ledger_row.height * 0.5);
    harness.pump_until_idle(30);
    assert_eq!(etf_widget(&harness).config().view, EtfView::Flow);
    assert!(!etf_widget(&harness).is_flow_hover_card_visible());

    let flow_canvas_after_pin =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        flow_canvas_after_pin.x + flow_canvas_after_pin.width * 0.5,
        flow_canvas_after_pin.y + flow_canvas_after_pin.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness).is_flow_hover_card_visible());
}
