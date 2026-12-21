use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        LocalizedLabel, MarketIndexAssetClass, MarketIndexCategory, MarketIndexDefinition,
        MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote,
        MarketIndicesCatalog,
    },
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MarketCalendarSource},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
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
use widget_market_indices::{
    clock::{ManualIndicesClock, MarketIndicesClock},
    config::MarketIndicesConfig,
    model::{LocalizedMarketIndexName, MarketIndexTopic, SelectedMarketIndex},
    widget::MarketIndicesWidget,
};

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

pub fn default_now_ms() -> UnixMillis {
    ts(1_735_689_600_000 + 15 * 3_600_000)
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
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: limit,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

pub fn make_catalog(total: usize) -> MarketIndicesCatalog {
    let cats = [
        (
            "us",
            "US Equities",
            "美股指数",
            "XNYS",
            MarketIndexAssetClass::EquityIndex,
            "USD",
            2,
        ),
        (
            "eu",
            "Europe",
            "欧洲指数",
            "XLON",
            MarketIndexAssetClass::EquityIndex,
            "EUR",
            2,
        ),
        (
            "rates",
            "Bond Yields",
            "国债收益率",
            "XNYS",
            MarketIndexAssetClass::BondYield,
            "USD",
            3,
        ),
        (
            "fx",
            "Forex",
            "外汇",
            "XFX",
            MarketIndexAssetClass::Forex,
            "USD",
            4,
        ),
        (
            "crypto",
            "Crypto",
            "加密货币",
            "XCRY",
            MarketIndexAssetClass::Crypto,
            "USD",
            2,
        ),
        (
            "vol",
            "Volatility",
            "波动率",
            "XCBO",
            MarketIndexAssetClass::Volatility,
            "USD",
            2,
        ),
    ];
    let categories: Vec<MarketIndexCategory> = cats
        .iter()
        .map(|(code, en, zh, ..)| MarketIndexCategory {
            code: SmolStr::new(code),
            name: LocalizedLabel {
                en: SmolStr::new(en),
                zh: SmolStr::new(zh),
            },
        })
        .collect();

    let mut indices = Vec::with_capacity(total);
    for i in 0..total {
        let (cat, _, _, mic, ac, ccy, dec) = cats[i % cats.len()];
        let code = format_smolstr!("IDX_{i:04}");
        indices.push(MarketIndexDefinition {
            code,
            name: LocalizedLabel {
                en: format_smolstr!("Index {i:04}"),
                zh: format_smolstr!("指数 {i:04}"),
            },
            category: SmolStr::new(cat),
            asset_class: ac,
            price_decimals: dec,
            market_id: Some(SmolStr::new(mic)),
            currency: Some(SmolStr::new(ccy)),
            featured: i < 8,
        });
    }

    MarketIndicesCatalog {
        revision: 1,
        categories,
        indices,
    }
}

pub fn make_selection_from_catalog(
    catalog: &MarketIndicesCatalog,
    count: usize,
) -> Vec<SelectedMarketIndex> {
    catalog
        .indices
        .iter()
        .take(count)
        .map(|d| SelectedMarketIndex {
            topic: MarketIndexTopic::from_code(d.code.as_str()).expect("valid topic"),
            name: LocalizedMarketIndexName::new(d.name.en.clone(), d.name.zh.clone())
                .expect("valid name"),
        })
        .collect()
}

pub fn make_quote(code: &str, idx: usize, tick: i64, now_ms: UnixMillis) -> MarketIndexQuote {
    let base = 4_000.0 + (idx as f64) * 12.5;
    let delta = ((idx as i64 + tick) % 7 - 3) as f64 * 4.5 + (tick as f64) * 0.25;
    let prev = base;
    let last = (base + delta).max(1.0);
    MarketIndexQuote {
        code: SmolStr::new(code),
        last_price: last,
        open_price: prev + 1.5,
        high_price: last.max(prev + 6.0),
        low_price: last.min(prev - 5.0),
        prev_close_price: prev,
        change_pct: ((last - prev) / prev) * 100.0,
        is_trading: idx % 5 != 0,
        timestamp_ms: ts(now_ms.as_i64() + tick * 1_000),
    }
}

pub fn make_intraday_series(
    code: &str,
    idx: usize,
    point_count: usize,
    now_ms: UnixMillis,
) -> MarketIndexIntradaySeries {
    let base = 4_000.0 + (idx as f64) * 12.5;
    let mut points = Vec::with_capacity(point_count);
    let start_ms = now_ms.as_i64() - (point_count as i64) * 120_000;
    for p in 0..point_count {
        let wave = ((p as f64) * 0.25 + (idx as f64) * 0.3).sin() * 15.0;
        points.push(MarketIndexIntradayPoint {
            timestamp_ms: ts(start_ms + (p as i64) * 120_000),
            price: base + wave,
        });
    }
    MarketIndexIntradaySeries {
        code: SmolStr::new(code),
        prev_close_price: base,
        is_previous_session: false,
        points,
    }
}

pub fn seed_hub(
    catalog: MarketIndicesCatalog,
    limit: u32,
    seed_quotes_count: usize,
    intraday_points: usize,
    now_ms: UnixMillis,
) -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(limit)));
    {
        let mut st = hub.state.write();
        for (i, d) in catalog.indices.iter().take(seed_quotes_count).enumerate() {
            let q = make_quote(d.code.as_str(), i, 0, now_ms);
            st.index_quotes.insert(d.code.clone(), q);
            if intraday_points > 0 {
                let s = make_intraday_series(d.code.as_str(), i, intraday_points, now_ms);
                st.index_intraday.insert(d.code.clone(), s);
            }
        }
        st.market_indices_catalog = Ok(Some(catalog));
    }
    hub
}

pub fn make_indices_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualIndicesClock>,
    config: MarketIndicesConfig,
    size: (f32, f32),
    account_id: Option<&str>,
    include_calendar_source: bool,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketIndicesWidget>()
        .expect("register market_indices");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(MarketIndicesWidget::DESCRIPTOR.id.as_str()),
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
            name: SmolStr::new_static("MarketIndicesTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let acct = account_id.map(SmolStr::new);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(acct);
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            if include_calendar_source {
                services.insert::<dyn MarketCalendarSource>(
                    Arc::clone(&hub) as Arc<dyn MarketCalendarSource>
                );
            }
            services.insert::<dyn MarketIndicesClock>(
                Arc::clone(&clock) as Arc<dyn MarketIndicesClock>
            );
        },
    )
}

pub fn widget_ref(h: &WidgetHarness) -> &MarketIndicesWidget {
    h.manager
        .stage()
        .pane_widget_ref::<MarketIndicesWidget>(&h.primary_pane)
        .expect("market_indices widget mounted")
}

pub fn widget_mut(h: &mut WidgetHarness) -> &mut MarketIndicesWidget {
    h.manager
        .stage_mut()
        .pane_widget_mut::<MarketIndicesWidget>(&h.primary_pane)
        .expect("market_indices widget mounted")
}

pub fn wait_until_loaded(h: &mut WidgetHarness, expected_quotes: usize) {
    h.pump_until(Duration::from_secs(3), |harness| {
        let w = widget_ref(harness);
        let active = w.engine().active_topics();
        w.catalog_ref().is_some()
            && active.iter().take(expected_quotes).all(|t| {
                w.engine()
                    .id_of(t)
                    .and_then(|id| w.engine().quote(id))
                    .is_some()
            })
    });
    h.pump_until_idle(60);
}
