use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use kytrix_model::{
    calendar::{
        CalendarCoverage, CompiledMarketCalendar, DayOverride, DayOverrideKind,
        MARKET_CALENDAR_SCHEMA_VERSION, MarketCalendarDocument, MarketCalendarEntry,
        MarketCalendarState, MarketGroup, MarketSessionKind, SessionWindow, WeeklySchedule,
    },
    domains::{
        AsciiCode8, AsciiCode16, FiniteF64, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MarketCalendarSource},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px, scale_logical_length},
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{assertions, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_market_indices::{
    clock::{ManualMarketIndicesClock, MarketIndicesClock},
    config::{MarketIndicesConfig, MarketIndicesView, SelectedIndexEntry},
    widget::MarketIndicesWidget,
};

pub const DEFAULT_NOW_MS: i64 = 1_778_682_600_000;

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

pub fn fin(v: f64) -> FiniteF64 {
    FiniteF64::new(v).expect("finite f64")
}

pub fn entitled_session(limit: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            market_indices: limit,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

pub fn cat(code: &str, en: &str, zh: &str) -> MarketIndexCategory {
    MarketIndexCategory {
        code: SmolStr::new(code),
        name: LocalizedLabel {
            en: SmolStr::new(en),
            zh: SmolStr::new(zh),
        },
    }
}

pub fn def(
    code: &str,
    category: &str,
    en: &str,
    zh: &str,
    asset_class: MarketIndexAssetClass,
    price_decimals: u8,
    market_id: Option<&str>,
    currency: Option<&str>,
    featured: bool,
) -> MarketIndexDefinition {
    MarketIndexDefinition {
        code: SmolStr::new(code),
        category: SmolStr::new(category),
        name: LocalizedLabel {
            en: SmolStr::new(en),
            zh: SmolStr::new(zh),
        },
        asset_class,
        price_decimals,
        market_id: market_id.map(|m| AsciiCode16::new(m).expect("market_id")),
        currency: currency.map(|c| AsciiCode8::new(c).expect("currency")),
        featured,
    }
}

pub fn sample_catalog() -> MarketIndicesCatalog {
    MarketIndicesCatalog {
        revision: 1,
        categories: vec![
            cat("americas", "Americas", "美洲"),
            cat("europe", "Europe", "欧洲"),
            cat("asia", "Asia-Pacific", "亚太"),
            cat("rates", "Rates & Macro", "利率与宏观"),
        ],
        indices: vec![
            def(
                "SPX",
                "americas",
                "S&P 500",
                "标普500",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                true,
            ),
            def(
                "NDX",
                "americas",
                "Nasdaq 100",
                "纳斯达克100",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNAS"),
                Some("USD"),
                true,
            ),
            def(
                "DJI",
                "americas",
                "Dow Jones",
                "道琼斯工业",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XNYS"),
                Some("USD"),
                false,
            ),
            def(
                "SX5E",
                "europe",
                "Euro Stoxx 50",
                "欧洲斯托克50",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XETR"),
                Some("EUR"),
                true,
            ),
            def(
                "N225",
                "asia",
                "Nikkei 225",
                "日经225",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XTKS"),
                Some("JPY"),
                true,
            ),
            def(
                "HSI",
                "asia",
                "Hang Seng",
                "恒生指数",
                MarketIndexAssetClass::EquityIndex,
                2,
                Some("XHKG"),
                Some("HKD"),
                false,
            ),
            def(
                "US10Y",
                "rates",
                "US 10Y Yield",
                "美债10Y收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XCME"),
                Some("USD"),
                true,
            ),
            def(
                "DE10Y",
                "rates",
                "Germany 10Y Yield",
                "德债10Y收益率",
                MarketIndexAssetClass::BondYield,
                3,
                Some("XETR"),
                Some("EUR"),
                false,
            ),
            def(
                "DXY",
                "rates",
                "US Dollar Index",
                "美元指数",
                MarketIndexAssetClass::Forex,
                2,
                Some("FX"),
                Some("USD"),
                false,
            ),
            def(
                "VIX",
                "americas",
                "CBOE Volatility",
                "恐慌指数",
                MarketIndexAssetClass::Volatility,
                2,
                Some("XCME"),
                Some("USD"),
                false,
            ),
        ],
    }
}

pub fn large_catalog(count: usize) -> MarketIndicesCatalog {
    let cats = [
        ("americas", "Americas", "美洲"),
        ("europe", "Europe", "欧洲"),
        ("asia", "Asia-Pacific", "亚太"),
        ("rates", "Rates & Macro", "利率与宏观"),
    ];
    let classes = [
        MarketIndexAssetClass::EquityIndex,
        MarketIndexAssetClass::BondYield,
        MarketIndexAssetClass::Forex,
        MarketIndexAssetClass::Commodity,
        MarketIndexAssetClass::Volatility,
        MarketIndexAssetClass::Crypto,
        MarketIndexAssetClass::Other,
    ];
    let mics = ["XNYS", "XNAS", "XETR", "XTKS", "XHKG", "XCME", "FX"];
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        let c = cats[i % cats.len()];
        let ac = classes[i % classes.len()];
        let mic = mics[i % mics.len()];
        indices.push(MarketIndexDefinition {
            code: format_smolstr!("IDX{i:04}"),
            category: SmolStr::new_static(c.0),
            name: LocalizedLabel {
                en: format_smolstr!("Index {i:04}"),
                zh: format_smolstr!("指数{i:04}"),
            },
            asset_class: ac,
            price_decimals: if ac == MarketIndexAssetClass::BondYield {
                3
            } else {
                2
            },
            market_id: Some(AsciiCode16::new_static(mic)),
            currency: Some(AsciiCode8::new_static("USD")),
            featured: i < 6 || i % 16 == 0,
        });
    }
    MarketIndicesCatalog {
        revision: 1,
        categories: cats.into_iter().map(|(c, en, zh)| cat(c, en, zh)).collect(),
        indices,
    }
}

pub fn selection_from_catalog(
    catalog: &MarketIndicesCatalog,
    count: usize,
) -> Vec<SelectedIndexEntry> {
    catalog
        .indices
        .iter()
        .take(count)
        .map(|d| SelectedIndexEntry {
            code: d.code.clone(),
            name: d.name.clone(),
        })
        .collect()
}

pub fn make_quote(
    code: &str,
    last_price: f64,
    prev_close_price: f64,
    is_trading: bool,
    timestamp_ms: i64,
) -> MarketIndexQuote {
    let delta = last_price - prev_close_price;
    let change_pct = if prev_close_price.abs() > 1e-9 {
        (delta / prev_close_price) * 100.0
    } else {
        0.0
    };
    let hi = last_price.max(prev_close_price) + delta.abs().max(0.5) * 0.4;
    let lo = last_price.min(prev_close_price) - delta.abs().max(0.5) * 0.3;
    MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: fin(last_price),
        open_price: fin(prev_close_price),
        high_price: fin(hi),
        low_price: fin(lo),
        prev_close_price: fin(prev_close_price),
        change_pct: fin(change_pct),
        is_trading,
        timestamp_ms: ts(timestamp_ms),
    }
}

pub fn make_intraday(
    code: &str,
    prev_close_price: f64,
    start_ms: i64,
    count: usize,
    total_pct: f64,
    is_previous_session: bool,
) -> MarketIndexIntradaySeries {
    let mut points = Vec::with_capacity(count);
    for i in 0..count {
        let frac = if count <= 1 {
            1.0
        } else {
            i as f64 / (count - 1) as f64
        };
        let wave = ((i as f64) * 0.35).sin() * (total_pct.abs() * 0.15 + 0.002);
        let price = prev_close_price * (1.0 + (total_pct * 0.01) * frac + wave);
        points.push(MarketIndexIntradayPoint {
            timestamp_ms: ts(start_ms + i as i64 * 120_000),
            price: fin(price),
        });
    }
    MarketIndexIntradaySeries {
        code: SmolStr::new(code),
        prev_close_price: fin(prev_close_price),
        is_previous_session,
        points,
    }
}

pub fn make_intraday_bond_bps(
    code: &str,
    prev_close_price: f64,
    start_ms: i64,
    count: usize,
    delta_bps: f64,
) -> MarketIndexIntradaySeries {
    let mut points = Vec::with_capacity(count);
    for i in 0..count {
        let frac = if count <= 1 {
            1.0
        } else {
            i as f64 / (count - 1) as f64
        };
        let delta_yield = (delta_bps / 100.0) * frac;
        points.push(MarketIndexIntradayPoint {
            timestamp_ms: ts(start_ms + i as i64 * 300_000),
            price: fin(prev_close_price + delta_yield),
        });
    }
    MarketIndexIntradaySeries {
        code: SmolStr::new(code),
        prev_close_price: fin(prev_close_price),
        is_previous_session: false,
        points,
    }
}

pub fn seed_sample_quotes(hub: &InMemoryKytrixHub, now_ms: i64) {
    let quotes = [
        make_quote("SPX", 5540.0, 5500.0, true, now_ms),
        make_quote("NDX", 19200.0, 19000.0, true, now_ms),
        make_quote("DJI", 40100.0, 40000.0, true, now_ms),
        make_quote("SX5E", 4950.0, 5000.0, true, now_ms),
        make_quote("N225", 38500.0, 38800.0, false, now_ms),
        make_quote("HSI", 18000.0, 18000.0, false, now_ms),
        make_quote("US10Y", 4.250, 4.100, true, now_ms),
        make_quote("DE10Y", -0.150, -0.200, true, now_ms),
        make_quote("DXY", 104.20, 104.50, true, now_ms),
        make_quote("VIX", 15.80, 16.50, true, now_ms),
    ];
    for q in quotes {
        let code = q.code.clone();
        let prev = q.prev_close_price.get();
        let pct = q.change_pct.get();
        hub.publish_market_index_quote(q);
        if code == "US10Y" || code == "DE10Y" {
            hub.publish_market_index_intraday(make_intraday_bond_bps(
                &code,
                prev,
                now_ms - 60 * 300_000,
                30,
                (pct / 100.0) * prev * 100.0,
            ));
        } else {
            hub.publish_market_index_intraday(make_intraday(
                &code,
                prev,
                now_ms - 60 * 120_000,
                40,
                pct,
                false,
            ));
        }
    }
}

pub fn build_custom_calendar_state(
    generation: u64,
    override_xnys_holiday: bool,
) -> MarketCalendarState {
    let open_all_day = vec![SessionWindow {
        kind: MarketSessionKind::Open,
        start_min: 0,
        end_min: 24 * 60,
    }];
    let lunch_all_day = vec![SessionWindow {
        kind: MarketSessionKind::Lunch,
        start_min: 0,
        end_min: 24 * 60,
    }];
    let closed_all_day: Vec<SessionWindow> = Vec::new();
    let xnys_windows = vec![
        SessionWindow {
            kind: MarketSessionKind::Pre,
            start_min: 4 * 60,
            end_min: 9 * 60 + 30,
        },
        SessionWindow {
            kind: MarketSessionKind::Open,
            start_min: 9 * 60 + 30,
            end_min: 16 * 60,
        },
        SessionWindow {
            kind: MarketSessionKind::Post,
            start_min: 16 * 60,
            end_min: 20 * 60,
        },
    ];
    let make_week = |w: Vec<SessionWindow>| WeeklySchedule {
        mon: w.clone(),
        tue: w.clone(),
        wed: w.clone(),
        thu: w.clone(),
        fri: w,
        sat: Vec::new(),
        sun: Vec::new(),
    };
    let xnys_overrides = if override_xnys_holiday {
        vec![DayOverride {
            date: SmolStr::new_static("2026-05-13"),
            kind: DayOverrideKind::Holiday,
            reason: LocalizedLabel {
                en: SmolStr::new_static("Market Holiday"),
                zh: SmolStr::new_static("假日休市"),
            },
            sessions: Vec::new(),
        }]
    } else {
        Vec::new()
    };

    let doc = MarketCalendarDocument {
        schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
        generated_at_ms: DEFAULT_NOW_MS,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2025-01-01"),
            to: SmolStr::new_static("2028-12-31"),
        },
        markets: vec![
            MarketCalendarEntry {
                mic: SmolStr::new_static("XNYS"),
                group: MarketGroup::Americas,
                timezone: SmolStr::new_static("America/New_York"),
                schedule: make_week(xnys_windows.clone()),
                overrides: xnys_overrides,
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XNAS"),
                group: MarketGroup::Americas,
                timezone: SmolStr::new_static("America/New_York"),
                schedule: make_week(xnys_windows),
                overrides: Vec::new(),
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XETR"),
                group: MarketGroup::Europe,
                timezone: SmolStr::new_static("Europe/Berlin"),
                schedule: make_week(open_all_day.clone()),
                overrides: Vec::new(),
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XTKS"),
                group: MarketGroup::AsiaPacific,
                timezone: SmolStr::new_static("Asia/Tokyo"),
                schedule: make_week(lunch_all_day),
                overrides: Vec::new(),
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XHKG"),
                group: MarketGroup::AsiaPacific,
                timezone: SmolStr::new_static("Asia/Hong_Kong"),
                schedule: make_week(closed_all_day),
                overrides: Vec::new(),
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XCME"),
                group: MarketGroup::DerivativesFx,
                timezone: SmolStr::new_static("America/Chicago"),
                schedule: make_week(open_all_day.clone()),
                overrides: Vec::new(),
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("FX"),
                group: MarketGroup::DerivativesFx,
                timezone: SmolStr::new_static("Etc/UTC"),
                schedule: make_week(open_all_day),
                overrides: Vec::new(),
            },
        ],
    };

    let compiled = CompiledMarketCalendar::compile(generation, doc).expect("compile calendar");
    MarketCalendarState {
        calendar: Arc::new(compiled),
        generation,
        source_tier: kytrix_model::calendar::CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: Some(ts(DEFAULT_NOW_MS)),
        last_error: None,
    }
}

pub fn make_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualMarketIndicesClock>,
    config: MarketIndicesConfig,
    size: (f32, f32),
    account: Option<&str>,
) -> (WidgetHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketIndicesWidget>()
        .expect("register market_indices");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(MarketIndicesWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("MarketIndicesTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let account_owned = account.map(SmolStr::new);
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(account_owned);
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MarketCalendarSource>(
                Arc::clone(&hub) as Arc<dyn MarketCalendarSource>
            );
            services.insert::<dyn MarketIndicesClock>(
                Arc::clone(&clock) as Arc<dyn MarketIndicesClock>,
            );
        },
    );
    (harness, pane_id)
}

pub fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a MarketIndicesWidget {
    h.manager
        .stage()
        .pane_widget_ref::<MarketIndicesWidget>(pane_id)
        .expect("market_indices widget")
}

pub fn wait_catalog_ready(h: &mut WidgetHarness, pane_id: &PaneId) {
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness, pane_id).engine().catalog().is_some()
    });
    h.pump_until_idle(60);
}

pub fn wait_quote_ready(h: &mut WidgetHarness, pane_id: &PaneId, code: &str) {
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness, pane_id)
            .engine()
            .topic_by_code(code)
            .is_some_and(|t| t.quote.is_some())
    });
    h.pump_until_idle(60);
}

pub fn switch_view(h: &mut WidgetHarness, pane_id: &PaneId, view: MarketIndicesView) {
    let tab_bar = widget_ref(h, pane_id).root_view().chrome().tab_bar();
    let idx = match view {
        MarketIndicesView::Grid => 0,
        MarketIndicesView::Table => 1,
        MarketIndicesView::Heatmap => 2,
        MarketIndicesView::Compare => 3,
    };
    let node = *tab_bar.tabs().get(idx).expect("tab node");
    h.click_node(node);
    h.pump_until(Duration::from_secs(2), |harness| {
        widget_ref(harness, pane_id).engine().config.view == view
    });
    h.pump_until_idle(60);
}

pub fn is_descendant(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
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

pub fn find_visible_node_by_a11y_in(
    h: &WidgetHarness,
    ancestor: NodeId,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<NodeId> {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.width > 0.5
                && n.height > 0.5
                && is_descendant(h.window(), n.id, ancestor)
                && n.a11y_role == Some(role)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains(label_needle))
        })
        .map(|n| n.id)
}

pub fn find_visible_text_in(h: &WidgetHarness, ancestor: NodeId, needle: &str) -> Option<NodeId> {
    h.dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.width > 0.5
                && n.height > 0.5
                && is_descendant(h.window(), n.id, ancestor)
                && n.text.as_deref().is_some_and(|t| t.contains(needle))
        })
        .map(|n| n.id)
}

pub fn visible_texts_in(h: &WidgetHarness, ancestor: NodeId) -> Vec<String> {
    h.dom_nodes()
        .into_iter()
        .filter(|n| n.visible && is_descendant(h.window(), n.id, ancestor))
        .filter_map(|n| n.text)
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn open_listbox_popup(h: &WidgetHarness) -> NodeId {
    let portal = h.window().portal_root();
    h.dom_nodes()
        .into_iter()
        .rev()
        .find(|n| {
            n.visible && n.parent == Some(portal) && n.a11y_role == Some(accesskit::Role::ListBox)
        })
        .expect("open listbox popup")
        .id
}

pub fn click_listbox_option(h: &mut WidgetHarness, exact_text: &str) {
    let lb = open_listbox_popup(h);
    let opt = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, lb)
                && n.text.as_deref() == Some(exact_text)
        })
        .unwrap_or_else(|| panic!("no option == {exact_text:?} in listbox"))
        .id;
    h.click_node(opt);
    h.pump_until_idle(60);
}

pub fn right_click(h: &mut WidgetHarness, x: f32, y: f32) {
    let pt = LogicalPoint::new(px(x), px(y));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pt,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_frame(16.6);
}

pub fn assert_no_overlap(h: &WidgetHarness) {
    assertions::assert_no_visible_text_overlap(h.window());
}

pub fn snapped_height(logical_h: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let h = if logical_h.is_finite() && logical_h > 0.0 {
        logical_h
    } else {
        1.0
    };
    scale_logical_length(h, scale).max(1.0) / scale
}
