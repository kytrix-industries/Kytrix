use std::sync::Arc;

use market_model::{
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
};
use smol_str::SmolStr;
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
use widget_prediction_market::{
    config::PredictionMarketTabConfig,
    widget::{CUE_WHALE_TRADE, PredictionMarketWidget, WIDGET_ID},
};

#[test]
fn prediction_market_widget_mounts_and_exposes_descriptor() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<PredictionMarketWidget>()
        .expect("register prediction market widget");
    assert_eq!(PredictionMarketWidget::DESCRIPTOR.id, WIDGET_ID);
    assert_eq!(
        CUE_WHALE_TRADE.as_str(),
        "widget.prediction_market.cue.whale_trade"
    );

    let encoded = VersionedWidgetConfig::encode(&PredictionMarketTabConfig::default())
        .expect("encode default config");
    let pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(WIDGET_ID.as_str()),
            config: Some(encoded),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PM"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let hub = Arc::new(InMemoryMarketHub::new());
    let hub_clone = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1024.0), px(720.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.venue_states.sync_from_directory(hub_clone.as_ref());
            services
                .insert::<dyn MarketDataSource>(Arc::clone(&hub_clone) as Arc<dyn MarketDataSource>);
            services.insert::<dyn CatalogReader>(Arc::clone(&hub_clone) as Arc<dyn CatalogReader>);
            services.insert::<dyn VenueDirectory>(hub_clone as Arc<dyn VenueDirectory>);
        },
    );
    harness.pump_until_idle(10);
    let w = harness
        .manager
        .stage()
        .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
        .expect("mounted prediction market widget");
    assert_eq!(w.tab_config(), &PredictionMarketTabConfig::default());
}
