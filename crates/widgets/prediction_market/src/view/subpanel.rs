use std::{cell::Cell, rc::Rc};

use i18n::locale::Locale;
use market_model::prediction::PredictionMarket;
use smol_str::SmolStr;
use ui::{
    app::{LocalLayer, Window},
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        tabs::{TabBar, TabBarHandle, TabItem},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    theme::{ControlSize, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        DetailTab, MAX_SUBPANEL_SPLIT_RATIO, MIN_SUBPANEL_SPLIT_RATIO, NarrowTab,
        PredictionMarketTabConfig, PrimarySubpanelTab, SubPanelDock,
    },
    view::{
        actions::{ActionSink, ViewAction, push_action, record_subpanel_mount},
        book::BookView,
        chart_surface::ChartSurface,
        depth::DepthView,
        detail_panel::{DetailPanelDom, ModalDetailDom},
        outcomes::OutcomesView,
        rules::RulesView,
        trades::TradesView,
    },
    viewport::{
        BreakpointTier, DETAIL_SPLITTER_FLOW_PX, DETAIL_SPLITTER_HIT_PX, DetailHostLayout,
        DetailHostMode, DetailInlineDock, clamp_detail_bottom_height, clamp_detail_right_width,
        effective_subpanel_dock,
    },
};

const SPLITTER_HIT_PX: f32 = 6.0;

pub(crate) const fn split_toggle_target(is_side_by_side: bool) -> (IconName, &'static str) {
    if is_side_by_side {
        (
            IconName::SquareSplitVerticalFill,
            "widget.prediction_market.dock_bottom",
        )
    } else {
        (
            IconName::SquareSplitHorizontalFill,
            "widget.prediction_market.dock_right",
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LayoutStateSig {
    tier: BreakpointTier,
    dock: SubPanelDock,
    open: bool,
    narrow_tab: NarrowTab,
    split_ratio_bp: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutcomesDetailSig {
    outcomes_active: bool,
    mode: DetailHostMode,
    extent_px: i32,
}

pub struct SubPanelContainer {
    root: NodeId,
    narrow_bar_slot: NodeId,
    narrow_bar_wrap: NodeId,
    narrow_bar: TabBarHandle,
    narrow_bar_visible: bool,
    split_container: NodeId,
    chart_slot: NodeId,
    splitter: NodeId,
    splitter_hairline: NodeId,
    splitter_is_row: Rc<Cell<bool>>,
    splitter_dragging: Rc<Cell<bool>>,
    inspector_slot: NodeId,
    primary_tab_header: NodeId,
    primary_tab_wrap: NodeId,
    primary_tab_bar: TabBarHandle,
    primary_tab_visible: bool,
    dock_toggle_slot: NodeId,
    dock_toggle_btn: ButtonHandle,
    dock_toggle_visible: bool,
    last_dock_toggle_sig: Option<(SubPanelDock, Locale)>,
    bodies_host: NodeId,
    outcomes_body_slot: NodeId,
    outcomes_list_slot: NodeId,
    detail_divider: NodeId,
    detail_divider_hairline: NodeId,
    detail_divider_is_row: Rc<Cell<bool>>,
    detail_divider_dragging: Rc<Cell<bool>>,
    detail_inline_slot: NodeId,
    rules_body_slot: NodeId,
    active_primary: PrimarySubpanelTab,
    outcomes: Option<OutcomesView>,
    rules: Option<RulesView>,
    inline_detail: Option<DetailPanelDom>,
    modal_detail: Option<ModalDetailDom>,
    last_detail_layout: DetailHostLayout,
    last_outcomes_detail_sig: Option<OutcomesDetailSig>,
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
        record_subpanel_mount();
        let p = theme.palette;
        let sp = theme.spacing;
        let ch = theme.chrome;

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
        let narrow_bar_row = ui.mount_box(
            narrow_bar_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let narrow_bar_wrap = ui.mount_box(
            narrow_bar_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let narrow_bar = mount_narrow_tab_bar(
            ui,
            narrow_bar_wrap,
            lang,
            NarrowTab::Trend,
            &actions,
            &dispatcher,
        );
        Separator::horizontal().mount(ui, narrow_bar_slot);

        let split_container = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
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

        let splitter_hairline = ui.mount_box(
            split_container,
            hairline_layout(true, true),
            VisualStyle::default().with_background(p.divider),
        );
        ui.window.set_pointer_transparent(splitter_hairline, true);
        ui.set_a11y(
            splitter_hairline,
            accesskit::Role::Splitter,
            SmolStr::new_static(""),
            None,
        );
        let splitter = ui.mount_box(
            split_container,
            overlay_hit_layout(true),
            VisualStyle::default(),
        );
        ui.set_local_layer(splitter, LocalLayer::Overlay);
        ui.set_a11y_hidden(splitter, true);
        ui.set_cursor(splitter, Cursor::ResizeEw);
        ui.window.set_motion_rect(splitter, [0.0; 4]);
        ui.window.set_state_style(
            splitter_hairline,
            splitter_hairline_state_style(splitter, &theme),
        );

        let splitter_is_row = Rc::new(Cell::new(true));
        let splitter_dragging = Rc::new(Cell::new(false));
        let main_is_row_obs = Rc::clone(&splitter_is_row);
        ui.window
            .on_layout_change(splitter_hairline, move |_, win| {
                sync_splitter_hit_rect(
                    win,
                    splitter_hairline,
                    split_container,
                    splitter,
                    main_is_row_obs.get(),
                    SPLITTER_HIT_PX,
                );
            });
        wire_splitter_events(
            ui,
            splitter,
            split_container,
            Rc::clone(&splitter_is_row),
            Rc::clone(&splitter_dragging),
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

        let primary_tab_header = ui.mount_box(
            inspector_slot,
            header_bar_layout(true, ch.pane_toolbar.0),
            VisualStyle::default(),
        );
        let primary_tab_row = ui.mount_box(
            primary_tab_header,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let primary_tab_wrap = ui.mount_box(
            primary_tab_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let primary_tab_bar = mount_primary_tab_bar(
            ui,
            primary_tab_wrap,
            lang,
            config.primary_tab,
            &actions,
            &dispatcher,
        );
        let dock_toggle_slot = ui.mount_box(
            primary_tab_row,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let (init_dock_icon, init_dock_key) =
            split_toggle_target(config.subpanel_dock == SubPanelDock::Right);
        let init_dock_tip = lang.text(init_dock_key);
        let a_dk = Rc::clone(&actions);
        let d_dk = dispatcher.clone();
        let dock_toggle_btn = Button::icon(init_dock_icon, init_dock_tip.clone())
            .style(ButtonStyle::TintOnly)
            .size(ControlSize::Xs)
            .active(false)
            .tooltip(init_dock_tip)
            .mount_with(ui, dock_toggle_slot, move || {
                push_action(&a_dk, &d_dk, ViewAction::ToggleSubPanelDock);
            });
        Separator::horizontal().mount(ui, primary_tab_header);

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
        let a_bh = Rc::clone(&actions);
        let d_bh = dispatcher.clone();
        ui.window.on_layout_change(bodies_host, move |geom, _| {
            push_action(
                &a_bh,
                &d_bh,
                ViewAction::SubpanelBodyResized(
                    geom.world_rect.size.width.0,
                    geom.world_rect.size.height.0,
                ),
            );
        });

        let outcomes_active = config.primary_tab == PrimarySubpanelTab::Outcomes;
        let outcomes_body_slot = ui.mount_box(
            bodies_host,
            outcomes_body_layout(outcomes_active, DetailHostMode::Hidden),
            VisualStyle::default(),
        );
        let outcomes_list_slot = ui.mount_box(
            outcomes_body_slot,
            outcomes_list_layout(DetailHostMode::Hidden),
            VisualStyle::default(),
        );
        let detail_divider_hairline = ui.mount_box(
            outcomes_body_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        ui.window
            .set_pointer_transparent(detail_divider_hairline, true);
        ui.set_a11y(
            detail_divider_hairline,
            accesskit::Role::Splitter,
            SmolStr::new_static(""),
            None,
        );
        let detail_divider = ui.mount_box(
            outcomes_body_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(detail_divider, LocalLayer::Overlay);
        ui.set_a11y_hidden(detail_divider, true);
        ui.set_cursor(detail_divider, Cursor::ResizeEw);
        ui.window.set_motion_rect(detail_divider, [0.0; 4]);
        ui.window.set_state_style(
            detail_divider_hairline,
            splitter_hairline_state_style(detail_divider, &theme),
        );
        let detail_divider_is_row = Rc::new(Cell::new(true));
        let detail_divider_dragging = Rc::new(Cell::new(false));
        let det_is_row_obs = Rc::clone(&detail_divider_is_row);
        ui.window
            .on_layout_change(detail_divider_hairline, move |_, win| {
                sync_splitter_hit_rect(
                    win,
                    detail_divider_hairline,
                    outcomes_body_slot,
                    detail_divider,
                    det_is_row_obs.get(),
                    DETAIL_SPLITTER_HIT_PX,
                );
            });
        wire_detail_splitter_events(
            ui,
            detail_divider,
            outcomes_body_slot,
            Rc::clone(&detail_divider_is_row),
            Rc::clone(&detail_divider_dragging),
            &actions,
            &dispatcher,
        );
        let detail_inline_slot = ui.mount_box(
            outcomes_body_slot,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let rules_body_slot = ui.mount_box(
            bodies_host,
            rules_body_layout(!outcomes_active),
            VisualStyle::default(),
        );

        Self {
            root,
            narrow_bar_slot,
            narrow_bar_wrap,
            narrow_bar,
            narrow_bar_visible: false,
            split_container,
            chart_slot,
            splitter,
            splitter_hairline,
            splitter_is_row,
            splitter_dragging,
            inspector_slot,
            primary_tab_header,
            primary_tab_wrap,
            primary_tab_bar,
            primary_tab_visible: true,
            dock_toggle_slot,
            dock_toggle_btn,
            dock_toggle_visible: true,
            last_dock_toggle_sig: Some((config.subpanel_dock, lang.current())),
            bodies_host,
            outcomes_body_slot,
            outcomes_list_slot,
            detail_divider,
            detail_divider_hairline,
            detail_divider_is_row,
            detail_divider_dragging,
            detail_inline_slot,
            rules_body_slot,
            active_primary: config.primary_tab,
            outcomes: None,
            rules: None,
            inline_detail: None,
            modal_detail: None,
            last_detail_layout: DetailHostLayout::default(),
            last_outcomes_detail_sig: Some(OutcomesDetailSig {
                outcomes_active,
                mode: DetailHostMode::Hidden,
                extent_px: 0,
            }),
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

    pub const fn splitter_hairline(&self) -> NodeId {
        self.splitter_hairline
    }

    pub const fn main_splitter_hairline(&self) -> NodeId {
        self.splitter_hairline
    }

    pub const fn narrow_bar_slot(&self) -> NodeId {
        self.narrow_bar_slot
    }

    pub const fn inspector_slot(&self) -> NodeId {
        self.inspector_slot
    }

    pub const fn primary_tab_header(&self) -> NodeId {
        self.primary_tab_header
    }

    pub const fn dock_toggle_node(&self) -> NodeId {
        self.dock_toggle_btn.root()
    }

    pub const fn bodies_host(&self) -> NodeId {
        self.bodies_host
    }

    pub const fn outcomes_list_slot(&self) -> NodeId {
        self.outcomes_list_slot
    }

    pub const fn detail_splitter(&self) -> NodeId {
        self.detail_divider
    }

    pub const fn detail_divider_hairline(&self) -> NodeId {
        self.detail_divider_hairline
    }

    pub const fn detail_inline_slot(&self) -> NodeId {
        self.detail_inline_slot
    }

    pub fn detail_modal_id(&self) -> Option<PopupId> {
        self.modal_detail.as_ref().map(ModalDetailDom::modal_id)
    }

    pub fn detail_modal_panel(&self) -> Option<NodeId> {
        self.modal_detail.as_ref().map(ModalDetailDom::modal_panel)
    }

    pub fn outcomes(&self) -> Option<&OutcomesView> {
        self.outcomes.as_ref()
    }

    pub fn outcomes_mut(&mut self) -> Option<&mut OutcomesView> {
        self.outcomes.as_mut()
    }

    pub fn rules(&self) -> Option<&RulesView> {
        self.rules.as_ref()
    }

    pub fn rules_mut(&mut self) -> Option<&mut RulesView> {
        self.rules.as_mut()
    }

    pub fn inline_detail(&self) -> Option<&DetailPanelDom> {
        self.inline_detail.as_ref()
    }

    pub fn active_detail(&self) -> Option<&DetailPanelDom> {
        if let Some(m) = &self.modal_detail {
            return Some(m.detail());
        }
        match self.last_detail_layout.mode {
            DetailHostMode::DockRight | DetailHostMode::DockBottom => self.inline_detail.as_ref(),
            DetailHostMode::Hidden | DetailHostMode::Modal => None,
        }
    }

    pub fn active_detail_mut(&mut self) -> Option<&mut DetailPanelDom> {
        if let Some(m) = &mut self.modal_detail {
            return Some(m.detail_mut());
        }
        match self.last_detail_layout.mode {
            DetailHostMode::DockRight | DetailHostMode::DockBottom => self.inline_detail.as_mut(),
            DetailHostMode::Hidden | DetailHostMode::Modal => None,
        }
    }

    pub fn detail_chart(&self) -> Option<&ChartSurface> {
        self.active_detail().and_then(DetailPanelDom::chart)
    }

    pub fn detail_chart_mut(&mut self) -> Option<&mut ChartSurface> {
        self.active_detail_mut().and_then(DetailPanelDom::chart_mut)
    }

    pub fn book(&self) -> Option<&BookView> {
        self.active_detail().and_then(DetailPanelDom::book)
    }

    pub fn book_mut(&mut self) -> Option<&mut BookView> {
        self.active_detail_mut().and_then(DetailPanelDom::book_mut)
    }

    pub fn depth(&self) -> Option<&DepthView> {
        self.active_detail().and_then(DetailPanelDom::depth)
    }

    pub fn depth_mut(&mut self) -> Option<&mut DepthView> {
        self.active_detail_mut().and_then(DetailPanelDom::depth_mut)
    }

    pub fn trades(&self) -> Option<&TradesView> {
        self.active_detail().and_then(DetailPanelDom::trades)
    }

    pub fn trades_mut(&mut self) -> Option<&mut TradesView> {
        self.active_detail_mut()
            .and_then(DetailPanelDom::trades_mut)
    }

    pub fn ensure_primary_mounted(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        tab: PrimarySubpanelTab,
    ) {
        match tab {
            PrimarySubpanelTab::Outcomes if self.outcomes.is_none() => {
                self.outcomes = Some(OutcomesView::mount(
                    self.outcomes_list_slot,
                    ui,
                    lang,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            PrimarySubpanelTab::Rules if self.rules.is_none() => {
                self.rules = Some(RulesView::mount(
                    self.rules_body_slot,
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
        lang: &LanguageState,
        tier: BreakpointTier,
        config: &PredictionMarketTabConfig,
        narrow_tab: NarrowTab,
    ) -> bool {
        let ratio = PredictionMarketTabConfig::clamp_split_ratio(config.split_ratio);
        let eff_dock = effective_subpanel_dock(tier, config.subpanel_dock);
        let sig = LayoutStateSig {
            tier,
            dock: eff_dock,
            open: config.subpanel_open,
            narrow_tab,
            split_ratio_bp: (ratio * 1000.0).round() as u16,
        };

        let mut layout_changed = false;
        let target_primary = match tier {
            BreakpointTier::Narrow => narrow_tab.to_primary().unwrap_or(config.primary_tab),
            BreakpointTier::Medium | BreakpointTier::Wide => config.primary_tab,
        };
        if self.active_primary != target_primary {
            self.active_primary = target_primary;
            layout_changed = true;
            let outcomes_active = target_primary == PrimarySubpanelTab::Outcomes;
            let _ =
                window.set_layout_style(self.rules_body_slot, rules_body_layout(!outcomes_active));
            let _ =
                self.apply_outcomes_detail_layout(window, outcomes_active, self.last_detail_layout);
        }
        self.primary_tab_bar
            .set_active(window, target_primary.index(), theme);
        self.narrow_bar
            .set_active(window, narrow_tab.index(), theme);

        let show_dock_toggle = tier == BreakpointTier::Wide;
        if self.dock_toggle_visible != show_dock_toggle {
            self.dock_toggle_visible = show_dock_toggle;
            layout_changed = true;
            let _ = window.set_layout_style(
                self.dock_toggle_slot,
                if show_dock_toggle {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show_dock_toggle {
            let next_dock_sig = (eff_dock, lang.current());
            if self.last_dock_toggle_sig != Some(next_dock_sig) {
                self.last_dock_toggle_sig = Some(next_dock_sig);
                let (icon, tip_key) = split_toggle_target(eff_dock == SubPanelDock::Right);
                let tip = lang.text(tip_key);
                self.dock_toggle_btn.set_icon(window, icon, theme);
                self.dock_toggle_btn.set_label(window, tip.clone());
                window.set_tooltip(self.dock_toggle_btn.root(), Some(tip));
            }
        }

        if self.last_layout_sig == Some(sig) {
            return layout_changed;
        }
        self.last_layout_sig = Some(sig);
        layout_changed = true;

        let bar_h = theme.chrome.pane_toolbar.0;
        match tier {
            BreakpointTier::Narrow => {
                if self.splitter_dragging.replace(false) {
                    window.release_pointer(self.splitter);
                }
                if !self.narrow_bar_visible {
                    self.narrow_bar_visible = true;
                    let _ = window
                        .set_layout_style(self.narrow_bar_slot, header_bar_layout(true, bar_h));
                }
                if self.primary_tab_visible {
                    self.primary_tab_visible = false;
                    let _ = window
                        .set_layout_style(self.primary_tab_header, header_bar_layout(false, bar_h));
                }
                let _ = window.set_layout_style(
                    self.split_container,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .relative()
                        .overflow_hidden(),
                );
                let _ =
                    window.set_layout_style(self.splitter_hairline, hairline_layout(false, false));
                let _ = window.set_layout_style(self.splitter, overlay_hit_layout(false));
                window.set_motion_rect(self.splitter, [0.0; 4]);
                let show_chart = narrow_tab == NarrowTab::Trend;
                if show_chart {
                    if self.detail_divider_dragging.replace(false) {
                        window.release_pointer(self.detail_divider);
                    }
                    window.set_motion_rect(self.detail_divider, [0.0; 4]);
                } else if let Some(det_sig) = self.last_outcomes_detail_sig
                    && det_sig.outcomes_active
                    && matches!(
                        det_sig.mode,
                        DetailHostMode::DockRight | DetailHostMode::DockBottom
                    )
                {
                    sync_splitter_hit_rect(
                        window,
                        self.detail_divider_hairline,
                        self.outcomes_body_slot,
                        self.detail_divider,
                        self.detail_divider_is_row.get(),
                        DETAIL_SPLITTER_HIT_PX,
                    );
                }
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
                    let _ = window
                        .set_layout_style(self.narrow_bar_slot, header_bar_layout(false, bar_h));
                }
                if !self.primary_tab_visible {
                    self.primary_tab_visible = true;
                    let _ = window
                        .set_layout_style(self.primary_tab_header, header_bar_layout(true, bar_h));
                }
                let is_row = eff_dock == SubPanelDock::Right;
                let prev_row = self.splitter_is_row.replace(is_row);
                if (prev_row != is_row || !config.subpanel_open)
                    && self.splitter_dragging.replace(false)
                {
                    window.release_pointer(self.splitter);
                }

                let container_lay = if is_row {
                    LayoutStyle::default()
                        .row()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .relative()
                        .overflow_hidden()
                } else {
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .relative()
                        .overflow_hidden()
                };
                let _ = window.set_layout_style(self.split_container, container_lay);

                if !config.subpanel_open {
                    if self.detail_divider_dragging.replace(false) {
                        window.release_pointer(self.detail_divider);
                    }
                    let _ = window.set_layout_style(
                        self.chart_slot,
                        LayoutStyle::default()
                            .column()
                            .fill()
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden(),
                    );
                    let _ = window
                        .set_layout_style(self.splitter_hairline, hairline_layout(false, is_row));
                    let _ = window.set_layout_style(self.splitter, overlay_hit_layout(false));
                    window.set_motion_rect(self.splitter, [0.0; 4]);
                    window.set_motion_rect(self.detail_divider, [0.0; 4]);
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
                    let _ = window
                        .set_layout_style(self.splitter_hairline, hairline_layout(true, is_row));
                    let _ = window.set_layout_style(self.splitter, overlay_hit_layout(true));
                    sync_splitter_hit_rect(
                        window,
                        self.splitter_hairline,
                        self.split_container,
                        self.splitter,
                        is_row,
                        SPLITTER_HIT_PX,
                    );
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
                    if let Some(det_sig) = self.last_outcomes_detail_sig
                        && det_sig.outcomes_active
                        && matches!(
                            det_sig.mode,
                            DetailHostMode::DockRight | DetailHostMode::DockBottom
                        )
                    {
                        sync_splitter_hit_rect(
                            window,
                            self.detail_divider_hairline,
                            self.outcomes_body_slot,
                            self.detail_divider,
                            self.detail_divider_is_row.get(),
                            DETAIL_SPLITTER_HIT_PX,
                        );
                    }
                }
            }
        }
        layout_changed
    }

    pub fn sync_detail_host(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        layout: DetailHostLayout,
        can_toggle_detail_dock: bool,
        market: Option<&PredictionMarket>,
        translated_market_label: Option<&str>,
    ) -> bool {
        let theme = ui.theme.clone();
        self.last_detail_layout = layout;
        let outcomes_active = self.active_primary == PrimarySubpanelTab::Outcomes;
        let mut layout_changed = false;

        if layout.mode != DetailHostMode::Modal && self.modal_detail.is_some() {
            self.close_detail_modal(ui.window);
            layout_changed = true;
        }

        layout_changed |= self.apply_outcomes_detail_layout(ui.window, outcomes_active, layout);

        match layout.mode {
            DetailHostMode::Hidden => {
                if let Some(det) = &mut self.inline_detail {
                    det.sync_dock_toggle(ui.window, &theme, lang, DetailHostMode::Hidden, false);
                    det.clear_hover_and_popups(ui.window, &theme);
                    det.suspend_loading(ui.window);
                }
            }
            DetailHostMode::DockRight | DetailHostMode::DockBottom => {
                if self.inline_detail.is_none() {
                    self.inline_detail = Some(DetailPanelDom::mount(
                        self.detail_inline_slot,
                        ui,
                        lang,
                        config,
                        true,
                        Rc::clone(&self.actions),
                        self.dispatcher.clone(),
                    ));
                    layout_changed = true;
                }
                if let Some(det) = &mut self.inline_detail {
                    if det.active_tab() != config.detail_tab {
                        layout_changed = true;
                    }
                    det.ensure_tab_mounted(ui, lang, config, config.detail_tab);
                    det.sync_tab_and_market(
                        ui,
                        market,
                        config.detail_tab,
                        config.detail_leg_id.as_deref(),
                        translated_market_label,
                    );
                    det.sync_dock_toggle(
                        ui.window,
                        &theme,
                        lang,
                        layout.mode,
                        can_toggle_detail_dock,
                    );
                }
            }
            DetailHostMode::Modal => {
                if let Some(det) = &mut self.inline_detail {
                    det.clear_hover_and_popups(ui.window, &theme);
                    det.suspend_loading(ui.window);
                }
                let alive = self
                    .modal_detail
                    .as_ref()
                    .is_some_and(|m| ui.window.is_alive(m.modal_panel()));
                if !alive {
                    self.close_detail_modal(ui.window);
                    let title = match (translated_market_label, market) {
                        (Some(t), _) if !t.is_empty() => SmolStr::new(t),
                        (_, Some(m)) => m.label.clone(),
                        _ => SmolStr::new_static(""),
                    };
                    self.modal_detail = Some(ModalDetailDom::open(
                        ui,
                        lang,
                        config,
                        title,
                        Rc::clone(&self.actions),
                        self.dispatcher.clone(),
                    ));
                    layout_changed = true;
                }
                if let Some(modal) = &mut self.modal_detail {
                    modal.sync_viewport(ui.window);
                    let det = modal.detail_mut();
                    if det.active_tab() != config.detail_tab {
                        layout_changed = true;
                    }
                    det.ensure_tab_mounted(ui, lang, config, config.detail_tab);
                    det.sync_tab_and_market(
                        ui,
                        market,
                        config.detail_tab,
                        config.detail_leg_id.as_deref(),
                        translated_market_label,
                    );
                }
            }
        }
        layout_changed
    }

    pub fn sync_modal_viewport(&mut self, window: &mut Window) {
        if let Some(modal) = &mut self.modal_detail {
            modal.sync_viewport(window);
        }
    }

    pub fn close_detail_modal(&mut self, window: &mut Window) {
        if let Some(mut modal) = self.modal_detail.take() {
            modal.unmount(window);
        }
    }

    pub fn clear_inline_detail_hover(&mut self, window: &mut Window, theme: &Theme) {
        if let Some(det) = &mut self.inline_detail {
            det.clear_hover_and_popups(window, theme);
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        narrow_tab: NarrowTab,
    ) {
        let theme = ui.theme.clone();
        let _ = ui.window.set_visual_style(
            self.splitter_hairline,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        ui.window.set_state_style(
            self.splitter_hairline,
            splitter_hairline_state_style(self.splitter, &theme),
        );
        let _ = ui.window.set_visual_style(
            self.detail_divider_hairline,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        ui.window.set_state_style(
            self.detail_divider_hairline,
            splitter_hairline_state_style(self.detail_divider, &theme),
        );

        ui.clear_children(self.narrow_bar_wrap);
        self.narrow_bar = mount_narrow_tab_bar(
            ui,
            self.narrow_bar_wrap,
            lang,
            narrow_tab,
            &self.actions,
            &self.dispatcher,
        );
        ui.clear_children(self.primary_tab_wrap);
        self.primary_tab_bar = mount_primary_tab_bar(
            ui,
            self.primary_tab_wrap,
            lang,
            self.active_primary,
            &self.actions,
            &self.dispatcher,
        );

        self.dock_toggle_btn.sync_theme(ui.window, &theme);
        self.last_dock_toggle_sig = None;

        if let Some(o) = &mut self.outcomes {
            o.apply_theme_or_locale(ui, lang);
        }
        if let Some(r) = &mut self.rules {
            r.apply_theme(ui.window, &theme);
        }
        if let Some(det) = &mut self.inline_detail {
            det.apply_theme_or_locale(ui, lang, config);
        }
        if let Some(modal) = &mut self.modal_detail {
            modal.detail_mut().apply_theme_or_locale(ui, lang, config);
        }
    }

    pub fn cancel_active_drags(&self, window: &mut Window) {
        if self.splitter_dragging.replace(false) {
            window.release_pointer(self.splitter);
        }
        if self.detail_divider_dragging.replace(false) {
            window.release_pointer(self.detail_divider);
        }
    }

    pub fn suspend_detail_loading(&mut self, window: &mut Window) {
        if let Some(det) = &mut self.inline_detail {
            det.suspend_loading(window);
        }
        if let Some(modal) = &mut self.modal_detail {
            modal.detail_mut().suspend_loading(window);
        }
    }

    pub fn suspend_inactive_detail_tab_loading(&mut self, window: &mut Window, active: DetailTab) {
        if let Some(det) = self.active_detail_mut() {
            det.suspend_inactive_tab_loading(window, active);
        }
    }

    pub fn suspend_all_loading(&mut self, window: &mut Window) {
        if let Some(o) = &mut self.outcomes {
            o.suspend_loading(window);
        }
        if let Some(r) = &mut self.rules {
            r.suspend_loading(window);
        }
        self.suspend_detail_loading(window);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.cancel_active_drags(window);
        window.set_motion_rect(self.splitter, [0.0; 4]);
        window.set_motion_rect(self.detail_divider, [0.0; 4]);
        self.close_detail_modal(window);
        if let Some(det) = &mut self.inline_detail {
            det.unmount(window);
        }
        self.inline_detail = None;
    }

    fn apply_outcomes_detail_layout(
        &mut self,
        window: &mut Window,
        outcomes_active: bool,
        layout: DetailHostLayout,
    ) -> bool {
        let inline_mode = match layout.mode {
            DetailHostMode::DockRight | DetailHostMode::DockBottom => layout.mode,
            DetailHostMode::Hidden | DetailHostMode::Modal => DetailHostMode::Hidden,
        };
        let extent_px = if matches!(
            inline_mode,
            DetailHostMode::DockRight | DetailHostMode::DockBottom
        ) {
            layout.inline_extent_px.round() as i32
        } else {
            0
        };
        let next_sig = OutcomesDetailSig {
            outcomes_active,
            mode: inline_mode,
            extent_px,
        };
        if self.last_outcomes_detail_sig == Some(next_sig) {
            return false;
        }
        self.last_outcomes_detail_sig = Some(next_sig);

        let _ = window.set_layout_style(
            self.outcomes_body_slot,
            outcomes_body_layout(outcomes_active, inline_mode),
        );
        if !outcomes_active {
            if self.detail_divider_dragging.replace(false) {
                window.release_pointer(self.detail_divider);
            }
            let _ =
                window.set_layout_style(self.detail_divider_hairline, hairline_layout(false, true));
            let _ = window.set_layout_style(self.detail_divider, overlay_hit_layout(false));
            window.set_motion_rect(self.detail_divider, [0.0; 4]);
            return true;
        }
        let _ = window.set_layout_style(self.outcomes_list_slot, outcomes_list_layout(inline_mode));
        match inline_mode {
            DetailHostMode::DockRight => {
                let prev_row = self.detail_divider_is_row.replace(true);
                if !prev_row && self.detail_divider_dragging.replace(false) {
                    window.release_pointer(self.detail_divider);
                }
                let _ = window
                    .set_layout_style(self.detail_divider_hairline, hairline_layout(true, true));
                let _ = window.set_layout_style(self.detail_divider, overlay_hit_layout(true));
                sync_splitter_hit_rect(
                    window,
                    self.detail_divider_hairline,
                    self.outcomes_body_slot,
                    self.detail_divider,
                    true,
                    DETAIL_SPLITTER_HIT_PX,
                );
                let _ = window.merge_inherited_patch(
                    self.detail_divider,
                    ui::style::InheritedPatch {
                        cursor: ui::style::InheritValue::Value(Cursor::ResizeEw),
                        ..Default::default()
                    },
                );
                let _ = window.set_layout_style(
                    self.detail_inline_slot,
                    LayoutStyle::default()
                        .column()
                        .width(px(extent_px as f32))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
            }
            DetailHostMode::DockBottom => {
                let prev_row = self.detail_divider_is_row.replace(false);
                if prev_row && self.detail_divider_dragging.replace(false) {
                    window.release_pointer(self.detail_divider);
                }
                let _ = window
                    .set_layout_style(self.detail_divider_hairline, hairline_layout(true, false));
                let _ = window.set_layout_style(self.detail_divider, overlay_hit_layout(true));
                sync_splitter_hit_rect(
                    window,
                    self.detail_divider_hairline,
                    self.outcomes_body_slot,
                    self.detail_divider,
                    false,
                    DETAIL_SPLITTER_HIT_PX,
                );
                let _ = window.merge_inherited_patch(
                    self.detail_divider,
                    ui::style::InheritedPatch {
                        cursor: ui::style::InheritValue::Value(Cursor::ResizeNs),
                        ..Default::default()
                    },
                );
                let _ = window.set_layout_style(
                    self.detail_inline_slot,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .height(px(extent_px as f32))
                        .flex_shrink(0.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
            }
            DetailHostMode::Hidden | DetailHostMode::Modal => {
                if self.detail_divider_dragging.replace(false) {
                    window.release_pointer(self.detail_divider);
                }
                let _ = window
                    .set_layout_style(self.detail_divider_hairline, hairline_layout(false, true));
                let _ = window.set_layout_style(self.detail_divider, overlay_hit_layout(false));
                window.set_motion_rect(self.detail_divider, [0.0; 4]);
                let _ = window.set_layout_style(
                    self.detail_inline_slot,
                    LayoutStyle::default().display_none(),
                );
            }
        }
        true
    }
}

fn sync_splitter_hit_rect(
    win: &mut Window,
    hairline: NodeId,
    container: NodeId,
    hit_node: NodeId,
    is_row: bool,
    hit_px: f32,
) {
    let r = win.node_screen_rect(hairline);
    let c = win.node_screen_rect(container);
    let alive = r.origin.x.0.is_finite()
        && r.origin.y.0.is_finite()
        && r.size.width.0.is_finite()
        && r.size.height.0.is_finite()
        && c.origin.x.0.is_finite()
        && c.origin.y.0.is_finite()
        && c.size.width.0.is_finite()
        && c.size.height.0.is_finite()
        && r.size.width.0 > 0.1
        && r.size.height.0 > 0.1
        && c.size.width.0 > 1.0
        && c.size.height.0 > 1.0;
    if !alive {
        win.set_motion_rect(hit_node, [0.0; 4]);
        return;
    }
    let rect = if is_row {
        let cx = r.origin.x.0 + r.size.width.0 * 0.5;
        let hw = hit_px.min(c.size.width.0);
        let max_x = c.origin.x.0 + (c.size.width.0 - hw).max(0.0);
        let x = clamp_f32(cx - hw * 0.5, c.origin.x.0, max_x.max(c.origin.x.0));
        [x, r.origin.y.0, hw, r.size.height.0]
    } else {
        let cy = r.origin.y.0 + r.size.height.0 * 0.5;
        let hh = hit_px.min(c.size.height.0);
        let max_y = c.origin.y.0 + (c.size.height.0 - hh).max(0.0);
        let y = clamp_f32(cy - hh * 0.5, c.origin.y.0, max_y.max(c.origin.y.0));
        [r.origin.x.0, y, r.size.width.0, hh]
    };
    win.set_motion_rect(hit_node, rect);
}

fn splitter_hairline_state_style(hit_node: NodeId, theme: &Theme) -> NodeStateStyle {
    NodeStateStyle::default()
        .with_state_source(hit_node)
        .with_rest(StateStyleTarget::default().with_fill(theme.palette.divider))
        .with_hover(StateStyleTarget::default().with_fill(theme.palette.accent))
        .with_pressed(StateStyleTarget::default().with_fill(theme.palette.accent))
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s)
}

fn wire_splitter_events(
    ui: &mut UiContext<'_>,
    splitter: NodeId,
    container: NodeId,
    is_row: Rc<Cell<bool>>,
    dragging: Rc<Cell<bool>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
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

fn wire_detail_splitter_events(
    ui: &mut UiContext<'_>,
    splitter: NodeId,
    container: NodeId,
    is_row: Rc<Cell<bool>>,
    dragging: Rc<Cell<bool>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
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
                    let half_flow = DETAIL_SPLITTER_FLOW_PX * 0.5;
                    if is_row.get() {
                        let sub_w = rect.size.width.0;
                        let origin_x = rect.origin.x.0;
                        let px_x = position.x.0;
                        if sub_w.is_finite()
                            && sub_w > 1.0
                            && origin_x.is_finite()
                            && px_x.is_finite()
                        {
                            let desired = (origin_x + sub_w) - px_x - half_flow;
                            let clamped = clamp_detail_right_width(desired, sub_w);
                            push_action(
                                &a,
                                &d,
                                ViewAction::DetailSplitterDragExtent {
                                    dock: DetailInlineDock::Right,
                                    extent_px: clamped,
                                },
                            );
                        }
                    } else {
                        let sub_h = rect.size.height.0;
                        let origin_y = rect.origin.y.0;
                        let px_y = position.y.0;
                        if sub_h.is_finite()
                            && sub_h > 1.0
                            && origin_y.is_finite()
                            && px_y.is_finite()
                        {
                            let desired = (origin_y + sub_h) - px_y - half_flow;
                            let clamped = clamp_detail_bottom_height(desired, sub_h);
                            push_action(
                                &a,
                                &d,
                                ViewAction::DetailSplitterDragExtent {
                                    dock: DetailInlineDock::Bottom,
                                    extent_px: clamped,
                                },
                            );
                        }
                    }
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
    active: NarrowTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items = vec![
        TabItem::new(
            "trend",
            lang.text("widget.prediction_market.chart.mode_trend"),
        ),
        TabItem::new(
            "outcomes",
            lang.text("widget.prediction_market.tab_outcomes"),
        ),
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
                ViewAction::SelectNarrowTab(NarrowTab::from_index(idx)),
            );
        })
}

fn mount_primary_tab_bar(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: PrimarySubpanelTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items = vec![
        TabItem::new(
            "outcomes",
            lang.text("widget.prediction_market.tab_outcomes"),
        ),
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
                ViewAction::SelectPrimaryTab(PrimarySubpanelTab::from_index(idx)),
            );
        })
}

fn header_bar_layout(shown: bool, bar_h: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(bar_h + 1.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn outcomes_body_layout(active: bool, mode: DetailHostMode) -> LayoutStyle {
    if !active {
        return LayoutStyle::default().display_none();
    }
    match mode {
        DetailHostMode::DockRight => LayoutStyle::default()
            .row()
            .fill()
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden(),
        DetailHostMode::DockBottom | DetailHostMode::Hidden | DetailHostMode::Modal => {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden()
        }
    }
}

fn outcomes_list_layout(mode: DetailHostMode) -> LayoutStyle {
    match mode {
        DetailHostMode::DockRight => LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .height_percent(1.0)
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        DetailHostMode::DockBottom | DetailHostMode::Hidden | DetailHostMode::Modal => {
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        }
    }
}

fn rules_body_layout(active: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden();
    if active { base } else { base.display_none() }
}

fn overlay_hit_layout(shown: bool) -> LayoutStyle {
    if !shown {
        return LayoutStyle::default().display_none();
    }
    LayoutStyle::default()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(1.0), px(1.0))
}

fn hairline_layout(shown: bool, is_row: bool) -> LayoutStyle {
    if !shown {
        return LayoutStyle::default().display_none();
    }
    if is_row {
        LayoutStyle::default()
            .width(px(DETAIL_SPLITTER_FLOW_PX))
            .height_percent(1.0)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(DETAIL_SPLITTER_FLOW_PX))
            .flex_shrink(0.0)
    }
}
