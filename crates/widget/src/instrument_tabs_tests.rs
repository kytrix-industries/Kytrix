use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers, PointerButton},
    kit::icon::IconName,
    math::{LogicalPoint, px},
};

use crate::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    headless::harness::WidgetHarness,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot, InstrumentTabs,
        InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::{TabId, WidgetConfig, WidgetConfigSchemaVersion},
    status::ACTION_SELECT_INSTRUMENT,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PickTestTabCfg {
    in_scanner: bool,
}

impl WidgetConfig for PickTestTabCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct PickInterceptBody {
    intercept: bool,
    calls: Vec<(TabId, bool)>,
    activated_tabs: Vec<TabId>,
}

impl InstrumentTabBehavior for PickInterceptBody {
    type TabConfig = PickTestTabCfg;
    type TabWarm = ();

    fn tab_label(
        &self,
        tab: &InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _host: &crate::services::WidgetHost,
    ) -> SmolStr {
        if tab.config.in_scanner {
            return SmolStr::new_static("Scanner");
        }
        match &tab.selection {
            Some(sel) => sel.listing.symbol.clone(),
            None => SmolStr::new_static("New"),
        }
    }

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
        self.activated_tabs.push(tab.id.clone());
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn on_pick_requested(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        is_active: bool,
        _ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.calls.push((tab.id.clone(), is_active));
        if !self.intercept {
            return false;
        }
        tab.config.in_scanner = true;
        true
    }
}

struct InterceptMode(AtomicUsize);

struct PickInterceptWidget {
    tabs: InstrumentTabs<PickTestTabCfg, ()>,
    body: PickInterceptBody,
}

impl PickInterceptWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents);
}

impl Widget for PickInterceptWidget {
    type Config = InstrumentTabsConfig<PickTestTabCfg>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.pick_intercept"),
        "widget.tab.new",
        WidgetCategory::Macro,
        IconName::Compass,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let intercept = ctx
            .host
            .service::<InterceptMode>()
            .is_none_or(|m| m.0.load(Ordering::SeqCst) != 0);
        let mut body = PickInterceptBody {
            intercept,
            calls: Vec::new(),
            activated_tabs: Vec::new(),
        };
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: false,
            },
            &mut body,
            ctx,
        );
        Self { tabs, body }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn on_surface_action(&mut self, action_id: u16, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_surface_action(action_id, &mut self.body, ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}

fn pred_sel(id: &str) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Polymarket, "predict"),
        id,
    ))
}

fn right_click(h: &mut WidgetHarness, x: f32, y: f32) {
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

#[test]
fn on_pick_requested_intercepts_surface_action_inline_and_inactive_context_menu() {
    let tab_a = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_A")),
        pinned: true,
        config: PickTestTabCfg::default(),
    };
    let tab_b = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_B")),
        pinned: true,
        config: PickTestTabCfg::default(),
    };
    let tab_a_id = tab_a.id.clone();
    let tab_b_id = tab_b.id.clone();
    let cfg = InstrumentTabsConfig::from_tabs(vec![tab_a, tab_b], 0);
    let mut harness = WidgetHarness::for_widget::<PickInterceptWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        |_rt, services, _host| {
            services.insert(Arc::new(InterceptMode(AtomicUsize::new(1))));
        },
    );
    harness.pump_until_idle(20);

    let pane = harness.primary_pane.clone();
    harness.trigger_surface_action(&pane, ACTION_SELECT_INSTRUMENT);
    harness.pump_frames(2, 16.6);
    assert!(harness.spy.picker_requests().is_empty());
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PickInterceptWidget>(&pane)
            .expect("widget");
        assert_eq!(w.body.calls, vec![(tab_a_id.clone(), true)]);
        assert!(w.tabs.tabs()[0].config.in_scanner);
        assert_eq!(w.tabs.tab_labels(&w.body, &harness.host)[0], "Scanner");
    }

    let tab_b_node = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.text.as_deref() == Some("EVT_B"))
        .expect("tab B label");
    right_click(
        &mut harness,
        tab_b_node.x + tab_b_node.width * 0.5,
        tab_b_node.y + tab_b_node.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let pick_item = harness
        .dom_nodes()
        .into_iter()
        .find(|n| n.visible && n.a11y_role == Some(accesskit::Role::MenuItem))
        .expect("pick menu item");
    harness.click(
        pick_item.x + pick_item.width * 0.5,
        pick_item.y + pick_item.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert!(harness.spy.picker_requests().is_empty());
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<PickInterceptWidget>(&pane)
            .expect("widget");
        assert_eq!(w.tabs.active_tab_index(), 1);
        assert_eq!(w.tabs.active_tab_id(), Some(tab_b_id.clone()));
        assert!(w.tabs.tabs()[1].config.in_scanner);
        assert_eq!(
            w.body.calls,
            vec![(tab_a_id, true), (tab_b_id.clone(), false)]
        );
        assert_eq!(w.body.activated_tabs.last(), Some(&tab_b_id));
    }
}

#[test]
fn on_pick_requested_returning_false_falls_through_to_host_picker() {
    let tab_a = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_A")),
        pinned: true,
        config: PickTestTabCfg::default(),
    };
    let tab_a_id = tab_a.id.clone();
    let cfg = InstrumentTabsConfig::from_tabs(vec![tab_a], 0);
    let mut harness = WidgetHarness::for_widget::<PickInterceptWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        |_rt, services, _host| {
            services.insert(Arc::new(InterceptMode(AtomicUsize::new(0))));
        },
    );
    harness.pump_until_idle(20);

    let pane = harness.primary_pane.clone();
    harness.spy.queue_picker_selection(pred_sel("EVT_C"));
    harness.trigger_surface_action(&pane, ACTION_SELECT_INSTRUMENT);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.spy.picker_requests().len(), 1);
    let w = harness
        .manager
        .stage()
        .pane_widget_ref::<PickInterceptWidget>(&pane)
        .expect("widget");
    assert_eq!(w.body.calls, vec![(tab_a_id, true)]);
    assert_eq!(w.tabs.active_selection(), Some(pred_sel("EVT_C")));
}
