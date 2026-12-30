use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use ui::{
    controls::icon::IconName,
    event::{InputKind, Modifiers, PointerButton},
    math::{LogicalPoint, px},
};

use crate::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    headless::harness::WidgetHarness,
    identity::WidgetId,
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    persistence::{TabId, WidgetConfigSchemaVersion},
    status::ACTION_SELECT_INSTRUMENT,
};

struct NoPickTabBody;

impl InstrumentTabBehavior for NoPickTabBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn supports_tab_pick_action(&self) -> bool {
        false
    }
}

struct NoPickWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: NoPickTabBody,
}

impl NoPickWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents);
}

impl Widget for NoPickWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.no_pick_tabs"),
        "widget.tab.new",
        WidgetCategory::Macro,
        IconName::Compass,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = NoPickTabBody;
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

struct DefaultPickTabBody;

impl InstrumentTabBehavior for DefaultPickTabBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct DefaultPickWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: DefaultPickTabBody,
}

impl DefaultPickWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::PredictionEvents);
}

impl Widget for DefaultPickWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.default_pick_tabs"),
        "widget.tab.new",
        WidgetCategory::Macro,
        IconName::Compass,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut body = DefaultPickTabBody;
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

fn visible_menu_item_labels(h: &WidgetHarness) -> Vec<String> {
    h.dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.a11y_role == Some(accesskit::Role::MenuItem))
        .filter_map(|n| n.a11y_label)
        .collect()
}

#[test]
fn supports_tab_pick_action_false_hides_inline_coins_and_context_menu_pick() {
    let tab_a = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_A")),
        pinned: false,
        config: DefaultTabConfig,
    };
    let tab_b = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_B")),
        pinned: true,
        config: DefaultTabConfig,
    };
    let tab_a_id = tab_a.id.clone();
    let tab_b_id = tab_b.id.clone();
    let cfg = InstrumentTabsConfig::from_tabs(vec![tab_a, tab_b], 0);
    let mut harness = WidgetHarness::for_widget::<NoPickWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        |_rt, _services, _host| {},
    );
    harness.pump_until_idle(20);

    let pane = harness.primary_pane.clone();
    let tab_a_pill = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<NoPickWidget>(&pane)
            .expect("widget");
        assert!(w.tabs.strip().tab_inline_action_button(&tab_a_id).is_none());
        assert!(w.tabs.strip().tab_inline_action_button(&tab_b_id).is_none());
        w.tabs.strip().tab_node(&tab_a_id).expect("tab A pill")
    };

    let pick_label = harness.host.language.text("window.pane.select_instrument");
    let pin_label = harness.host.language.text("window.pane.pin_tab");
    let close_label = harness.host.language.text("window.pane.close_tab");
    let close_other_label = harness.host.language.text("window.pane.close_other_tabs");
    assert!(
        harness
            .dom_nodes()
            .into_iter()
            .all(|n| n.a11y_label.as_deref() != Some(pick_label.as_str()))
    );

    harness.spy.queue_picker_selection(pred_sel("EVT_C"));
    harness.trigger_surface_action(&pane, ACTION_SELECT_INSTRUMENT);
    harness.pump_frames(2, 16.6);
    assert!(harness.spy.picker_requests().is_empty());
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<NoPickWidget>(&pane)
            .expect("widget");
        assert_eq!(w.tabs.active_selection(), Some(pred_sel("EVT_A")));
    }

    let rect_a = harness.rect_of(tab_a_pill);
    right_click(
        &mut harness,
        rect_a.origin.x.value() + rect_a.size.width.value() * 0.35,
        rect_a.origin.y.value() + rect_a.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<NoPickWidget>(&pane)
            .expect("widget");
        assert!(w.tabs.context_menu_root().is_some());
    }
    let labels = visible_menu_item_labels(&harness);
    assert!(!labels.iter().any(|l| l == pick_label.as_str()));
    assert_eq!(
        labels,
        vec![
            pin_label.to_string(),
            close_label.to_string(),
            close_other_label.to_string(),
        ]
    );

    let mut single_empty_harness = WidgetHarness::for_widget::<NoPickWidget>(
        i18n_locales::catalog::embedded(),
        InstrumentTabsConfig::empty(),
        |_rt, _services, _host| {},
    );
    single_empty_harness.pump_until_idle(20);

    let empty_pane = single_empty_harness.primary_pane.clone();
    let (empty_id, empty_pill) = {
        let w = single_empty_harness
            .manager
            .stage()
            .pane_widget_ref::<NoPickWidget>(&empty_pane)
            .expect("empty widget");
        let id = w.tabs.active_tab_id().expect("empty tab id");
        assert!(w.tabs.strip().tab_inline_action_button(&id).is_none());
        let pill = w.tabs.strip().tab_node(&id).expect("empty pill");
        (id, pill)
    };
    let empty_rect = single_empty_harness.rect_of(empty_pill);
    right_click(
        &mut single_empty_harness,
        empty_rect.origin.x.value() + empty_rect.size.width.value() * 0.5,
        empty_rect.origin.y.value() + empty_rect.size.height.value() * 0.5,
    );
    single_empty_harness.pump_frames(2, 16.6);
    {
        let w = single_empty_harness
            .manager
            .stage()
            .pane_widget_ref::<NoPickWidget>(&empty_pane)
            .expect("empty widget");
        assert!(w.tabs.context_menu_root().is_none());
        assert_eq!(w.tabs.active_tab_id(), Some(empty_id));
    }
    assert!(!single_empty_harness.window().has_open_popups());
    assert!(visible_menu_item_labels(&single_empty_harness).is_empty());

    single_empty_harness
        .spy
        .queue_picker_selection(pred_sel("EVT_D"));
    single_empty_harness.trigger_surface_action(&empty_pane, ACTION_SELECT_INSTRUMENT);
    single_empty_harness.pump_frames(2, 16.6);
    assert!(single_empty_harness.spy.picker_requests().is_empty());
}

#[test]
fn supports_tab_pick_action_default_true_shows_inline_coins_and_opens_host_picker() {
    let tab_a = InstrumentTabEntry {
        id: TabId::generate(),
        selection: Some(pred_sel("EVT_A")),
        pinned: true,
        config: DefaultTabConfig,
    };
    let tab_a_id = tab_a.id.clone();
    let cfg = InstrumentTabsConfig::from_tabs(vec![tab_a], 0);
    let mut harness = WidgetHarness::for_widget::<DefaultPickWidget>(
        i18n_locales::catalog::embedded(),
        cfg,
        |_rt, _services, _host| {},
    );
    harness.pump_until_idle(20);

    let pane = harness.primary_pane.clone();
    let tab_a_pill = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<DefaultPickWidget>(&pane)
            .expect("widget");
        assert!(w.tabs.strip().tab_inline_action_button(&tab_a_id).is_some());
        w.tabs.strip().tab_node(&tab_a_id).expect("tab A pill")
    };

    let pick_label = harness.host.language.text("window.pane.select_instrument");
    let rect_a = harness.rect_of(tab_a_pill);
    right_click(
        &mut harness,
        rect_a.origin.x.value() + rect_a.size.width.value() * 0.35,
        rect_a.origin.y.value() + rect_a.size.height.value() * 0.5,
    );
    harness.pump_frames(2, 16.6);
    let labels = visible_menu_item_labels(&harness);
    assert!(labels.iter().any(|l| l == pick_label.as_str()));

    harness.spy.queue_picker_selection(pred_sel("EVT_C"));
    let pick_item = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::MenuItem)
                && n.a11y_label.as_deref() == Some(pick_label.as_str())
        })
        .expect("pick menu item");
    harness.click(
        pick_item.x + pick_item.width * 0.5,
        pick_item.y + pick_item.height * 0.5,
    );
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.spy.picker_requests().len(), 1);
    {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<DefaultPickWidget>(&pane)
            .expect("widget");
        assert_eq!(w.tabs.active_selection(), Some(pred_sel("EVT_C")));
    }

    harness.spy.queue_picker_selection(pred_sel("EVT_D"));
    harness.trigger_surface_action(&pane, ACTION_SELECT_INSTRUMENT);
    harness.pump_frames(2, 16.6);
    assert_eq!(harness.spy.picker_requests().len(), 2);
    let w = harness
        .manager
        .stage()
        .pane_widget_ref::<DefaultPickWidget>(&pane)
        .expect("widget");
    assert_eq!(w.tabs.active_selection(), Some(pred_sel("EVT_D")));
}
