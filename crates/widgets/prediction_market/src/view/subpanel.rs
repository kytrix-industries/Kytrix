use std::{cell::Cell, rc::Rc};

use market_model::prediction::PredictionMarket;
use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{SegmentedControl, SegmentedControlHandle, SegmentedOption},
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        MAX_SUBPANEL_SPLIT_RATIO, MIN_SUBPANEL_SPLIT_RATIO, PredictionMarketTabConfig,
        SubPanelDock, SubPanelTab,
    },
    view::{
        actions::{ActionSink, NarrowViewTab, ViewAction, push_action, record_subpanel_mount},
        book::BookView,
        depth::DepthView,
        outcomes::OutcomesView,
        rules::RulesView,
        text_sync::FixedBoxText,
        trades::TradesView,
    },
    viewport::BreakpointTier,
};

const SPLITTER_HIT_PX: f32 = 6.0;
const TAB_BAR_ROW_H_PX: f32 = 25.0;
const CONTEXT_BAR_H_PX: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct LayoutStateSig {
    tier: BreakpointTier,
    dock: SubPanelDock,
    open: bool,
    narrow_tab: NarrowViewTab,
    split_ratio_bp: u16,
}

enum LegControl {
    None,
    Segmented(SegmentedControlHandle),
    Select(SelectHandle),
}

pub struct SubPanelContainer {
    root: NodeId,
    narrow_bar_slot: NodeId,
    narrow_bar: TabBarHandle,
    narrow_bar_visible: bool,
    split_container: NodeId,
    chart_slot: NodeId,
    splitter: NodeId,
    splitter_hairline: NodeId,
    splitter_is_row: Rc<Cell<bool>>,
    inspector_slot: NodeId,
    inspector_tab_slot: NodeId,
    inspector_tab_bar: TabBarHandle,
    inspector_tab_visible: bool,
    context_bar: NodeId,
    context_visible: bool,
    bound_market_text: FixedBoxText,
    leg_control_slot: NodeId,
    leg_control: LegControl,
    leg_ids_sig: Vec<(SmolStr, SmolStr)>,
    body_slots: [NodeId; 5],
    active_tab: SubPanelTab,
    outcomes: Option<OutcomesView>,
    book: Option<BookView>,
    depth: Option<DepthView>,
    trades: Option<TradesView>,
    rules: Option<RulesView>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_layout_sig: Option<LayoutStateSig>,
}

impl SubPanelContainer {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let narrow_bar_slot = ui.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let narrow_bar = mount_narrow_tab_bar(
            ui,
            narrow_bar_slot,
            lang,
            NarrowViewTab::Chart,
            &actions,
            &dispatcher,
        );

        let split_container = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_slot = ui.mount_box(
            split_container,
            LayoutStyle::default()
                .column()
                .flex_grow(config.split_ratio)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let splitter = ui.mount_box(
            split_container,
            splitter_layout(true, true),
            VisualStyle::default(),
        );
        ui.set_cursor(splitter, Cursor::ResizeEw);
        let splitter_hairline = ui.mount_box(
            splitter,
            hairline_layout(true),
            VisualStyle::default().with_background(p.divider),
        );
        ui.window.set_pointer_transparent(splitter_hairline, true);

        let splitter_is_row = Rc::new(Cell::new(true));
        wire_splitter_events(
            ui,
            splitter,
            split_container,
            Rc::clone(&splitter_is_row),
            &actions,
            &dispatcher,
        );

        let inspector_slot = ui.mount_box(
            split_container,
            LayoutStyle::default()
                .column()
                .flex_grow((1.0 - config.split_ratio).max(0.15))
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let inspector_tab_slot = ui.mount_box(
            inspector_slot,
            tab_bar_slot_layout(true),
            VisualStyle::default(),
        );
        let inspector_tab_bar = mount_inspector_tab_bar(
            ui,
            inspector_tab_slot,
            lang,
            config.subpanel_tab,
            &actions,
            &dispatcher,
        );

        let context_bar = ui.mount_box(
            inspector_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let mkt_ts = bound_market_ts(&theme);
        let mkt_node = ui.mount_text_styled(
            context_bar,
            SmolStr::new_static(""),
            mkt_ts.clone(),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        let leg_control_slot = ui.mount_box(
            context_bar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let bodies_host = ui.mount_box(
            inspector_slot,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let body_slots = std::array::from_fn(|idx| {
            let is_active = idx == tab_index(config.subpanel_tab);
            ui.mount_box(
                bodies_host,
                tab_body_layout(is_active),
                VisualStyle::default(),
            )
        });

        Self {
            root,
            narrow_bar_slot,
            narrow_bar,
            narrow_bar_visible: false,
            split_container,
            chart_slot,
            splitter,
            splitter_hairline,
            splitter_is_row,
            inspector_slot,
            inspector_tab_slot,
            inspector_tab_bar,
            inspector_tab_visible: true,
            context_bar,
            context_visible: false,
            bound_market_text: FixedBoxText::new(mkt_node, SmolStr::new_static(""), &mkt_ts),
            leg_control_slot,
            leg_control: LegControl::None,
            leg_ids_sig: Vec::new(),
            body_slots,
            active_tab: config.subpanel_tab,
            outcomes: None,
            book: None,
            depth: None,
            trades: None,
            rules: None,
            actions,
            dispatcher,
            last_layout_sig: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn chart_slot(&self) -> NodeId {
        self.chart_slot
    }

    pub const fn splitter(&self) -> NodeId {
        self.splitter
    }

    pub const fn inspector_slot(&self) -> NodeId {
        self.inspector_slot
    }

    pub fn outcomes(&self) -> Option<&OutcomesView> {
        self.outcomes.as_ref()
    }

    pub fn outcomes_mut(&mut self) -> Option<&mut OutcomesView> {
        self.outcomes.as_mut()
    }

    pub fn book(&self) -> Option<&BookView> {
        self.book.as_ref()
    }

    pub fn book_mut(&mut self) -> Option<&mut BookView> {
        self.book.as_mut()
    }

    pub fn depth(&self) -> Option<&DepthView> {
        self.depth.as_ref()
    }

    pub fn depth_mut(&mut self) -> Option<&mut DepthView> {
        self.depth.as_mut()
    }

    pub fn trades(&self) -> Option<&TradesView> {
        self.trades.as_ref()
    }

    pub fn trades_mut(&mut self) -> Option<&mut TradesView> {
        self.trades.as_mut()
    }

    pub fn rules(&self) -> Option<&RulesView> {
        self.rules.as_ref()
    }

    pub fn rules_mut(&mut self) -> Option<&mut RulesView> {
        self.rules.as_mut()
    }

    pub fn ensure_active_tab_mounted(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        tier: BreakpointTier,
        narrow_tab: NarrowViewTab,
    ) {
        let needs_inspector = match tier {
            BreakpointTier::Narrow => narrow_tab != NarrowViewTab::Chart,
            BreakpointTier::Medium | BreakpointTier::Wide => config.subpanel_open,
        };
        if !needs_inspector {
            return;
        }
        let target = match tier {
            BreakpointTier::Narrow => narrow_tab.to_subpanel().unwrap_or(config.subpanel_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => config.subpanel_tab,
        };
        self.ensure_tab_mounted(ui, lang, config, target);
    }

    pub fn ensure_tab_mounted(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        tab: SubPanelTab,
    ) {
        let slot = self.body_slots[tab_index(tab)];
        match tab {
            SubPanelTab::Outcomes if self.outcomes.is_none() => {
                record_subpanel_mount();
                self.outcomes = Some(OutcomesView::mount(
                    slot,
                    ui,
                    lang,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            SubPanelTab::Book if self.book.is_none() => {
                record_subpanel_mount();
                self.book = Some(BookView::mount(
                    slot,
                    ui,
                    lang,
                    config,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            SubPanelTab::Depth if self.depth.is_none() => {
                record_subpanel_mount();
                self.depth = Some(DepthView::mount(
                    slot,
                    ui,
                    lang,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            SubPanelTab::Trades if self.trades.is_none() => {
                record_subpanel_mount();
                self.trades = Some(TradesView::mount(
                    slot,
                    ui,
                    lang,
                    config,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            SubPanelTab::Rules if self.rules.is_none() => {
                record_subpanel_mount();
                self.rules = Some(RulesView::mount(
                    slot,
                    ui,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            _ => {}
        }
    }

    pub fn sync_layout(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tier: BreakpointTier,
        config: &PredictionMarketTabConfig,
        narrow_tab: NarrowViewTab,
    ) {
        let ratio = PredictionMarketTabConfig::clamp_split_ratio(config.split_ratio);
        let sig = LayoutStateSig {
            tier,
            dock: config.subpanel_dock,
            open: config.subpanel_open,
            narrow_tab,
            split_ratio_bp: (ratio * 1000.0).round() as u16,
        };

        let target_tab = match tier {
            BreakpointTier::Narrow => narrow_tab.to_subpanel().unwrap_or(config.subpanel_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => config.subpanel_tab,
        };
        if self.active_tab != target_tab {
            let prev_idx = tab_index(self.active_tab);
            let next_idx = tab_index(target_tab);
            self.active_tab = target_tab;
            let _ = window.set_layout_style(self.body_slots[prev_idx], tab_body_layout(false));
            let _ = window.set_layout_style(self.body_slots[next_idx], tab_body_layout(true));
        }
        self.inspector_tab_bar
            .set_active(window, tab_index(target_tab), theme);
        self.narrow_bar
            .set_active(window, narrow_tab.index(), theme);

        let show_context = matches!(
            target_tab,
            SubPanelTab::Book | SubPanelTab::Depth | SubPanelTab::Trades
        );
        if self.context_visible != show_context {
            self.context_visible = show_context;
            let _ = window.set_layout_style(self.context_bar, context_bar_layout(show_context));
        }

        if self.last_layout_sig == Some(sig) {
            return;
        }
        self.last_layout_sig = Some(sig);

        match tier {
            BreakpointTier::Narrow => {
                if !self.narrow_bar_visible {
                    self.narrow_bar_visible = true;
                    let _ =
                        window.set_layout_style(self.narrow_bar_slot, tab_bar_slot_layout(true));
                }
                if self.inspector_tab_visible {
                    self.inspector_tab_visible = false;
                    let _ = window
                        .set_layout_style(self.inspector_tab_slot, tab_bar_slot_layout(false));
                }
                let _ = window.set_layout_style(
                    self.split_container,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
                let _ = window.set_layout_style(self.splitter, splitter_layout(false, false));
                let show_chart = narrow_tab == NarrowViewTab::Chart;
                let _ = window.set_layout_style(
                    self.chart_slot,
                    if show_chart {
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
                let _ = window.set_layout_style(
                    self.inspector_slot,
                    if !show_chart {
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            BreakpointTier::Medium | BreakpointTier::Wide => {
                if self.narrow_bar_visible {
                    self.narrow_bar_visible = false;
                    let _ =
                        window.set_layout_style(self.narrow_bar_slot, tab_bar_slot_layout(false));
                }
                if !self.inspector_tab_visible {
                    self.inspector_tab_visible = true;
                    let _ =
                        window.set_layout_style(self.inspector_tab_slot, tab_bar_slot_layout(true));
                }
                let is_row =
                    tier == BreakpointTier::Wide && config.subpanel_dock == SubPanelDock::Right;
                self.splitter_is_row.set(is_row);

                let container_lay = if is_row {
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                } else {
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden()
                };
                let _ = window.set_layout_style(self.split_container, container_lay);

                if !config.subpanel_open {
                    let _ = window.set_layout_style(
                        self.chart_slot,
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden(),
                    );
                    let _ = window.set_layout_style(self.splitter, splitter_layout(false, is_row));
                    let _ = window.set_layout_style(
                        self.inspector_slot,
                        LayoutStyle::default().display_none(),
                    );
                } else {
                    let chart_lay = if is_row {
                        LayoutStyle::default()
                            .column()
                            .flex_grow(ratio)
                            .flex_basis(px(0.0))
                            .min_size(px(0.0), px(0.0))
                            .height_percent(1.0)
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default()
                            .column()
                            .flex_grow(ratio)
                            .flex_basis(px(0.0))
                            .min_size(px(0.0), px(0.0))
                            .width_percent(1.0)
                            .overflow_hidden()
                    };
                    let insp_lay = if is_row {
                        LayoutStyle::default()
                            .column()
                            .flex_grow((1.0 - ratio).max(0.15))
                            .flex_basis(px(0.0))
                            .min_size(px(0.0), px(0.0))
                            .height_percent(1.0)
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default()
                            .column()
                            .flex_grow((1.0 - ratio).max(0.15))
                            .flex_basis(px(0.0))
                            .min_size(px(0.0), px(0.0))
                            .width_percent(1.0)
                            .overflow_hidden()
                    };
                    let _ = window.set_layout_style(self.chart_slot, chart_lay);
                    let _ = window.set_layout_style(self.splitter, splitter_layout(true, is_row));
                    let _ =
                        window.set_layout_style(self.splitter_hairline, hairline_layout(is_row));
                    let _ = window.merge_inherited_patch(
                        self.splitter,
                        ui::style::InheritedPatch {
                            cursor: ui::style::InheritValue::Value(if is_row {
                                Cursor::ResizeEw
                            } else {
                                Cursor::ResizeNs
                            }),
                            ..Default::default()
                        },
                    );
                    let _ = window.set_layout_style(self.inspector_slot, insp_lay);
                }
            }
        }
    }

    pub fn sync_bound_market_and_legs(
        &mut self,
        ui: &mut UiContext<'_>,
        market: Option<&PredictionMarket>,
        focused_leg_id: Option<&str>,
        translated_market_label: Option<&str>,
    ) {
        let theme = ui.theme.clone();
        let label = match (translated_market_label, market) {
            (Some(t), _) if !t.is_empty() => SmolStr::new(t),
            (_, Some(m)) => m.label.clone(),
            _ => SmolStr::new_static(""),
        };
        self.bound_market_text
            .sync_styled(ui.window, label, bound_market_ts(&theme));

        let legs: Vec<(SmolStr, SmolStr)> = market
            .map(|m| {
                m.legs
                    .iter()
                    .map(|l| (l.leg.leg_id.clone(), l.label.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let sel_idx = focused_leg_id
            .and_then(|fid| legs.iter().position(|(id, _)| id.as_str() == fid))
            .unwrap_or(0);

        if self.leg_ids_sig != legs {
            self.leg_ids_sig = legs.clone();
            ui.clear_children(self.leg_control_slot);
            if legs.len() <= 1 {
                self.leg_control = LegControl::None;
            } else if legs.len() <= 3 {
                let opts: Vec<SegmentedOption> = legs
                    .iter()
                    .map(|(id, lbl)| SegmentedOption::new(id.clone(), lbl.clone()))
                    .collect();
                let ids: Vec<SmolStr> = legs.iter().map(|(id, _)| id.clone()).collect();
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                let handle = SegmentedControl::new(opts, sel_idx.min(legs.len() - 1))
                    .size(ControlSize::Xs)
                    .mount_with(ui, self.leg_control_slot, move |idx| {
                        if let Some(leg_id) = ids.get(idx) {
                            push_action(&a, &d, ViewAction::SelectFocusedLeg(leg_id.clone()));
                        }
                    });
                self.leg_control = LegControl::Segmented(handle);
            } else {
                let opts: Vec<SelectOption> = legs
                    .iter()
                    .map(|(id, lbl)| SelectOption::new(id.clone(), lbl.clone()))
                    .collect();
                let ids: Vec<SmolStr> = legs.iter().map(|(id, _)| id.clone()).collect();
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                let handle = Select::new(opts, Some(sel_idx.min(legs.len() - 1)))
                    .size(ControlSize::Xs)
                    .fit_content(true)
                    .popup_min_width(px(120.0))
                    .popup_side(PopupSide::Bottom)
                    .popup_align(PopupAlign::End)
                    .mount_with(ui, self.leg_control_slot, move |idx| {
                        if let Some(leg_id) = ids.get(idx) {
                            push_action(&a, &d, ViewAction::SelectFocusedLeg(leg_id.clone()));
                        }
                    });
                self.leg_control = LegControl::Select(handle);
            }
        } else {
            match &mut self.leg_control {
                LegControl::None => {}
                LegControl::Segmented(seg) => {
                    seg.set_selected(ui.window, sel_idx, &theme);
                }
                LegControl::Select(sel) => {
                    sel.set_selected(ui.window, Some(sel_idx), &theme);
                }
            }
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        narrow_tab: NarrowViewTab,
    ) {
        let theme = ui.theme.clone();
        let _ = ui.window.set_visual_style(
            self.splitter_hairline,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        self.bound_market_text.invalidate_style();

        ui.clear_children(self.narrow_bar_slot);
        self.narrow_bar = mount_narrow_tab_bar(
            ui,
            self.narrow_bar_slot,
            lang,
            narrow_tab,
            &self.actions,
            &self.dispatcher,
        );
        ui.clear_children(self.inspector_tab_slot);
        self.inspector_tab_bar = mount_inspector_tab_bar(
            ui,
            self.inspector_tab_slot,
            lang,
            self.active_tab,
            &self.actions,
            &self.dispatcher,
        );
        match &self.leg_control {
            LegControl::Segmented(seg) => seg.sync_theme(ui.window, &theme),
            LegControl::Select(_) | LegControl::None => {}
        }

        if let Some(o) = &mut self.outcomes {
            o.apply_theme_or_locale(ui, lang);
        }
        if let Some(b) = &mut self.book {
            b.apply_theme_or_locale(ui, lang, config);
        }
        if let Some(d) = &mut self.depth {
            d.apply_theme_or_locale(ui, lang);
        }
        if let Some(t) = &mut self.trades {
            t.apply_theme_or_locale(ui, lang, config);
        }
        if let Some(r) = &mut self.rules {
            r.apply_theme(ui.window, &theme);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        if let Some(book) = &mut self.book {
            book.unmount(window);
        }
    }
}

fn wire_splitter_events(
    ui: &mut UiContext<'_>,
    splitter: NodeId,
    container: NodeId,
    is_row: Rc<Cell<bool>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let dragging = Rc::new(Cell::new(false));
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ui.window
        .on_event(splitter, EventPhase::Target, move |ev, win| {
            match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } => {
                    dragging.set(true);
                    win.capture_pointer(splitter);
                    Propagation::Stop
                }
                RoutedEvent::PointerMove { position, .. } if dragging.get() => {
                    let rect = win.node_screen_rect(container);
                    let ratio = if is_row.get() {
                        let w = rect.size.width.0;
                        if w.is_finite() && w > 1.0 {
                            (position.x.0 - rect.origin.x.0) / w
                        } else {
                            0.65
                        }
                    } else {
                        let h = rect.size.height.0;
                        if h.is_finite() && h > 1.0 {
                            (position.y.0 - rect.origin.y.0) / h
                        } else {
                            0.65
                        }
                    };
                    let clamped =
                        clamp_f32(ratio, MIN_SUBPANEL_SPLIT_RATIO, MAX_SUBPANEL_SPLIT_RATIO);
                    push_action(&a, &d, ViewAction::SplitterDragRatio(clamped));
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } if dragging.get() => {
                    dragging.set(false);
                    win.release_pointer(splitter);
                    Propagation::Stop
                }
                RoutedEvent::PointerCancel if dragging.get() => {
                    dragging.set(false);
                    win.release_pointer(splitter);
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
}

fn mount_narrow_tab_bar(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: NarrowViewTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items = vec![
        TabItem::new(
            "chart",
            lang.text("widget.prediction_market.chart.mode_trend"),
        ),
        TabItem::new(
            "outcomes",
            lang.text("widget.prediction_market.tab_outcomes"),
        ),
        TabItem::new("book", lang.text("widget.prediction_market.tab_book")),
        TabItem::new("depth", lang.text("widget.prediction_market.tab_depth")),
        TabItem::new("trades", lang.text("widget.prediction_market.tab_trades")),
        TabItem::new("rules", lang.text("widget.prediction_market.tab_rules")),
    ];
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    TabBar::new(items, active.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ui, parent, move |idx| {
            push_action(
                &a,
                &d,
                ViewAction::SelectNarrowTab(NarrowViewTab::from_index(idx)),
            );
        })
}

fn mount_inspector_tab_bar(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: SubPanelTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items = vec![
        TabItem::new(
            "outcomes",
            lang.text("widget.prediction_market.tab_outcomes"),
        ),
        TabItem::new("book", lang.text("widget.prediction_market.tab_book")),
        TabItem::new("depth", lang.text("widget.prediction_market.tab_depth")),
        TabItem::new("trades", lang.text("widget.prediction_market.tab_trades")),
        TabItem::new("rules", lang.text("widget.prediction_market.tab_rules")),
    ];
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    TabBar::new(items, tab_index(active))
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ui, parent, move |idx| {
            push_action(&a, &d, ViewAction::SelectSubPanelTab(tab_from_index(idx)));
        })
}

const fn tab_index(tab: SubPanelTab) -> usize {
    match tab {
        SubPanelTab::Outcomes => 0,
        SubPanelTab::Book => 1,
        SubPanelTab::Depth => 2,
        SubPanelTab::Trades => 3,
        SubPanelTab::Rules => 4,
    }
}

const fn tab_from_index(idx: usize) -> SubPanelTab {
    match idx {
        1 => SubPanelTab::Book,
        2 => SubPanelTab::Depth,
        3 => SubPanelTab::Trades,
        4 => SubPanelTab::Rules,
        _ => SubPanelTab::Outcomes,
    }
}

fn tab_bar_slot_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(TAB_BAR_ROW_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn context_bar_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(CONTEXT_BAR_H_PX))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .justify_between()
        .gap(px(6.0), px(0.0))
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn tab_body_layout(active: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden();
    if active { base } else { base.display_none() }
}

fn splitter_layout(shown: bool, is_row: bool) -> LayoutStyle {
    if !shown {
        return LayoutStyle::default().display_none();
    }
    if is_row {
        LayoutStyle::default()
            .row()
            .width(px(SPLITTER_HIT_PX))
            .height_percent(1.0)
            .justify_center()
            .align_center()
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .height(px(SPLITTER_HIT_PX))
            .justify_center()
            .align_center()
            .flex_shrink(0.0)
    }
}

fn hairline_layout(is_row: bool) -> LayoutStyle {
    if is_row {
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0)
    }
}

fn bound_market_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, theme.palette.text_secondary);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
