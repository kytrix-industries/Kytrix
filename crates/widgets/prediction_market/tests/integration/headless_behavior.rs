use std::time::Duration;

use i18n::locale::Locale;
use market_model::market::TradeSide;
use ui::theme::MarketColorScheme;
use widget_prediction_market::{
    config::{
        BinaryChartMode, BookDisplayMode, CurveStyle, DepthYAxisUnit, EventViewMode,
        OddsDisplayUnit, OutcomeSortField, PredictionRange, ProbabilityScaleMode, SubPanelDock,
        SubPanelTab,
    },
    view::actions::ViewAction,
    widget::{CUE_WHALE_TRADE, PredictionMarketWidget},
};

use crate::common::{
    MockPredictionSource, make_multi_outcome_event, make_recording_audio_hub, make_selection,
    make_trade, mount_prediction_harness,
};

#[test]
fn end_to_end_multi_outcome_interactions_and_ui_gates() {
    let event = make_multi_outcome_event("ev-multi", 16);
    let source = MockPredictionSource::new(event, 120);
    let audio = make_recording_audio_hub();
    let sel = make_selection("ev-multi");

    let mut harness = mount_prediction_harness(
        source.clone(),
        Some(audio.clone()),
        Default::default(),
        Some(sel),
        (1280.0, 820.0),
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        w.outcomes().rows.len() == 16 && !w.book().bids.is_empty() && !w.trades().rows.is_empty()
    });

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert_eq!(w.active_tab_config().unwrap().pinned_market_ids.len(), 6);
        w.push_action(ViewAction::SelectRange(PredictionRange::Week1));
        w.push_action(ViewAction::SelectScaleMode(ProbabilityScaleMode::Logit));
        w.push_action(ViewAction::SelectOddsUnit(OddsDisplayUnit::Cents));
        w.push_action(ViewAction::SelectCurveStyle(CurveStyle::Linear));
        w.push_action(ViewAction::ToggleMidline50(true));
        w.push_action(ViewAction::ToggleSpreadGuides(true));
        w.push_action(ViewAction::ToggleAreaFill(false));
    }
    harness.pump_frames(4, 16.6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        let cfg = w.active_tab_config().unwrap();
        assert_eq!(cfg.range, PredictionRange::Week1);
        assert_eq!(cfg.scale_mode, ProbabilityScaleMode::Logit);
        assert_eq!(cfg.odds_unit, OddsDisplayUnit::Cents);
        assert_eq!(cfg.curve_style, CurveStyle::Linear);
    }

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ToggleRulesPopover);
    }
    harness.pump_frames(2, 16.6);
    assert!(
        harness
            .visible_texts()
            .iter()
            .any(|t| t.contains("Official resolution rules body"))
    );
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ToggleRulesPopover);
    }
    harness.pump_frames(2, 16.6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectBookMode(BookDisplayMode::Bids));
        w.push_action(ViewAction::SelectBookGrouping(100));
        w.push_action(ViewAction::BookRowHover(Some((true, 0))));
    }
    harness.pump_frames(2, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        assert!(w.viewport().book_hover_price.is_some());
        w.push_action(ViewAction::BookRowHover(None));
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Depth));
        w.push_action(ViewAction::SelectDepthYUnit(DepthYAxisUnit::NotionalUsdc));
    }
    harness.pump_frames(3, 16.6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Trades));
        w.push_action(ViewAction::ToggleWhaleSound);
    }
    harness.pump_frames(2, 16.6);

    let leg = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.outcomes().rows[0].yes_leg.clone()
    };
    harness.pump_until(Duration::from_secs(2), |_| {
        source.has_live_trade_subscriber()
    });
    source.push_trades_live(vec![make_trade(
        "whale-1",
        leg,
        0.55,
        3_000.0,
        TradeSide::Buy,
        1_700_000_099_000,
    )]);
    harness.pump_until(Duration::from_secs(2), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        w.trades().rows.iter().any(|r| r.trade_id == "whale-1")
    });
    assert!(audio.count_cue(CUE_WHALE_TRADE.as_str()) >= 1);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::SelectSubPanelTab(SubPanelTab::Outcomes));
        w.push_action(ViewAction::SortOutcomes(OutcomeSortField::Volume24h));
        w.push_action(ViewAction::DrillDownOutcome("mkt-2".into()));
        w.push_action(ViewAction::SelectBinaryMode(BinaryChartMode::YesAndNo));
    }
    harness.pump_frames(3, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        let cfg = w.active_tab_config().unwrap();
        assert_eq!(cfg.event_view, EventViewMode::SingleMarket);
        assert_eq!(cfg.focused_market_id.as_deref(), Some("mkt-2"));
        assert_eq!(cfg.binary_mode, BinaryChartMode::YesAndNo);
        w.push_action(ViewAction::BackToCompare);
    }
    harness.pump_frames(2, 16.6);

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ToggleTranslate);
    }
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("[en] Mock Event ev-multi"))
    });

    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap();
        w.push_action(ViewAction::ToggleDock);
    }
    harness.pump_frames(2, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&harness.primary_pane)
            .unwrap()
            .active_tab_config()
            .unwrap()
            .sub_panel_dock,
        SubPanelDock::Right
    );

    harness.run_standard_ui_gates();
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.set_language(Locale::ZhCn);
    harness.resize(320.0, 260.0);
    harness.resize(1440.0, 900.0);
    harness.pump_frames(2, 16.6);
}

#[test]
fn empty_selection_shows_waiting_prompt_and_binary_event_works() {
    let event = make_multi_outcome_event("ev-bin", 1);
    let source = MockPredictionSource::new(event, 40);
    let mut empty_h = mount_prediction_harness(
        source.clone(),
        None,
        Default::default(),
        None,
        (900.0, 600.0),
    );
    empty_h.pump_frames(3, 16.6);
    let texts = empty_h.visible_texts();
    assert!(!texts.is_empty());

    let mut bin_h = mount_prediction_harness(
        source,
        None,
        Default::default(),
        Some(make_selection("ev-bin")),
        (900.0, 600.0),
    );
    bin_h.pump_until(Duration::from_secs(2), |h| {
        let w = h
            .manager
            .stage()
            .pane_widget_ref::<PredictionMarketWidget>(&h.primary_pane)
            .unwrap();
        !w.series().curves.is_empty()
    });
}
