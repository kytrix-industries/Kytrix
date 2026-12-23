use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{SegmentedControl, SegmentedControlHandle, SegmentedOption},
        tabs::{TabBar, TabBarHandle, TabItem, underline_tab_item_layout},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{SubPanelDock, SubPanelTab},
    view::{
        actions::ViewAction, book_view::BookView, chart_view::ChartView, depth_view::DepthView,
        info_bar::InfoBarView, legend::LegendView, outcomes_view::OutcomesView,
        toolbar::ToolbarView, trades_view::TradesView,
    },
};

pub const RIGHT_DOCK_MIN_WIDTH_PX: f32 = 880.0;
const SPLITTER_THICKNESS_PX: f32 = 6.0;

#[derive(Clone, Copy)]
pub struct ShellSyncParams<'a> {
    pub theme: &'a Theme,
    pub preferred_dock: SubPanelDock,
    pub sub_open: bool,
    pub sub_tab: SubPanelTab,
    pub ratio: f32,
    pub hide_outcomes_tab: bool,
    pub bound_market_label: &'a str,
    pub has_no_leg: bool,
    pub focused_is_yes: bool,
}

pub struct PredictionShell {
    pub root: NodeId,
    pub toolbar: ToolbarView,
    pub info_bar: InfoBarView,
    pub legend: LegendView,
    workspace_box: NodeId,
    chart_slot: NodeId,
    pub chart: ChartView,
    splitter_node: NodeId,
    sub_panel_box: NodeId,
    sub_tabs: TabBarHandle,
    bound_market_node: NodeId,
    leg_switcher: SegmentedControlHandle,
    leg_labels: Vec<NodeId>,
    sub_content_box: NodeId,
    pub book: BookView,
    pub depth: DepthView,
    pub trades: TradesView,
    pub outcomes: OutcomesView,
    last_effective_dock: SubPanelDock,
    last_sub_open: bool,
    last_sub_tab: SubPanelTab,
    last_ratio: f32,
    last_hide_outcomes: bool,
    last_bound_market_label: SmolStr,
    last_hide_bm: Option<bool>,
    last_has_no_leg: bool,
    last_focused_yes: bool,
}

impl PredictionShell {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        body_slot: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let toolbar = ToolbarView::mount(ctx, root, lang, Rc::clone(&actions));
        let info_bar = InfoBarView::mount(ctx, root, lang, Rc::clone(&actions));
        let legend = LegendView::mount(ctx, root, Rc::clone(&actions));

        let workspace_box = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_slot = ctx.mount_box(
            workspace_box,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(0.64)
                .min_size(px(0.0), px(80.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let chart = ChartView::mount(ctx, chart_slot, lang, Rc::clone(&actions));

        let splitter_node = ctx.mount_box(
            workspace_box,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(SPLITTER_THICKNESS_PX))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        ctx.set_cursor(splitter_node, Cursor::ResizeNs);

        let act_split = Rc::clone(&actions);
        let splitting = Rc::new(RefCell::new(false));
        let split_flag = Rc::clone(&splitting);
        ctx.window
            .on_event(splitter_node, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        *split_flag.borrow_mut() = true;
                        win.capture_pointer(splitter_node);
                        act_split
                            .borrow_mut()
                            .push(ViewAction::SplitterDown(position));
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } => {
                        if *split_flag.borrow() {
                            act_split
                                .borrow_mut()
                                .push(ViewAction::SplitterMove(position));
                        }
                        Propagation::Continue
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    } => {
                        *split_flag.borrow_mut() = false;
                        win.release_pointer(splitter_node);
                        act_split.borrow_mut().push(ViewAction::SplitterUp);
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        let sub_panel_box = ctx.mount_box(
            workspace_box,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(0.36)
                .min_size(px(0.0), px(80.0))
                .overflow_hidden(),
            VisualStyle::default().with_background(p.canvas),
        );

        let tab_bar_box = ctx.mount_box(
            sub_panel_box,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(28.0))
                .justify_between()
                .align_center()
                .gap(px(8.0), px(0.0))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .flex_shrink(0.0),
            VisualStyle::default().with_border(px(0.0), p.divider),
        );
        let tabs_slot = ctx.mount_box(
            tab_bar_box,
            LayoutStyle::default()
                .row()
                .height_percent(1.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let tab_items: Vec<TabItem> = SubPanelTab::ALL
            .iter()
            .map(|t| TabItem::new(t.label_key(), lang.text(t.label_key())))
            .collect();
        let act_tab = Rc::clone(&actions);
        let sub_tabs = TabBar::new(tab_items, 0)
            .size(ControlSize::Xs)
            .flush_bottom(true)
            .mount_with(ctx, tabs_slot, move |idx| {
                if let Some(&t) = SubPanelTab::ALL.get(idx) {
                    act_tab.borrow_mut().push(ViewAction::SelectSubPanelTab(t));
                }
            });

        let sub_header_right = ctx.mount_box(
            tab_bar_box,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );
        let mut bm_style = ctx
            .theme
            .text_style(TextRole::CompactLabel, p.text_secondary);
        bm_style.wrap = TextWrap::NoWrap;
        bm_style.overflow = TextOverflow::Ellipsis;
        bm_style.max_lines = Some(1);
        let bound_market_node = ctx.mount_text_styled(
            sub_header_right,
            SmolStr::new_static(""),
            bm_style,
            LayoutStyle::default()
                .max_size(px(160.0), px(24.0))
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        let yes_lbl = lang.text("widget.prediction_market.binary_yes");
        let no_lbl = lang.text("widget.prediction_market.binary_no");
        let leg_texts = [yes_lbl.clone(), no_lbl.clone()];
        let act_leg = Rc::clone(&actions);
        let (leg_switcher, leg_labels) = SegmentedControl::new(
            vec![
                SegmentedOption::new("yes", yes_lbl),
                SegmentedOption::new("no", no_lbl),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_custom_with(
            ctx,
            sub_header_right,
            move |c, parent_node, idx, selected| {
                let col = if selected {
                    c.theme.palette.text_primary
                } else {
                    c.theme.palette.text_secondary
                };
                c.mount_text(
                    parent_node,
                    leg_texts[idx].clone(),
                    TextRole::CompactLabel,
                    col,
                    LayoutStyle::default(),
                )
            },
            move |idx| {
                act_leg
                    .borrow_mut()
                    .push(ViewAction::SelectSubPanelLeg(idx == 0));
            },
        );

        let sub_content_box = ctx.mount_box(
            sub_panel_box,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let book_holder = ctx.mount_box(
            sub_content_box,
            LayoutStyle::default().fill(),
            VisualStyle::default(),
        );
        let depth_holder = ctx.mount_box(
            sub_content_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let trades_holder = ctx.mount_box(
            sub_content_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let outcomes_holder = ctx.mount_box(
            sub_content_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let book = BookView::mount(ctx, book_holder, lang, Rc::clone(&actions));
        let depth = DepthView::mount(ctx, depth_holder, lang, Rc::clone(&actions));
        let trades = TradesView::mount(ctx, trades_holder, lang, Rc::clone(&actions));
        let outcomes = OutcomesView::mount(ctx, outcomes_holder, lang, actions);

        Self {
            root,
            toolbar,
            info_bar,
            legend,
            workspace_box,
            chart_slot,
            chart,
            splitter_node,
            sub_panel_box,
            sub_tabs,
            bound_market_node,
            leg_switcher,
            leg_labels,
            sub_content_box,
            book,
            depth,
            trades,
            outcomes,
            last_effective_dock: SubPanelDock::Bottom,
            last_sub_open: true,
            last_sub_tab: SubPanelTab::Book,
            last_ratio: 0.36,
            last_hide_outcomes: false,
            last_bound_market_label: SmolStr::new_static(""),
            last_hide_bm: None,
            last_has_no_leg: true,
            last_focused_yes: true,
        }
    }

    pub fn effective_dock(preferred: SubPanelDock, workspace_width: f32) -> SubPanelDock {
        if workspace_width < RIGHT_DOCK_MIN_WIDTH_PX {
            SubPanelDock::Bottom
        } else {
            preferred
        }
    }

    pub fn workspace_size(&self, window: &Window) -> (f32, f32) {
        if let Some(geom) = window.node_geometry(self.workspace_box)
            && geom.local_rect.size.width.0 > 40.0
            && geom.local_rect.size.height.0 > 40.0
        {
            return (geom.local_rect.size.width.0, geom.local_rect.size.height.0);
        }
        (960.0, 540.0)
    }

    pub fn sync_layout(
        &mut self,
        window: &mut Window,
        params: ShellSyncParams<'_>,
    ) -> SubPanelDock {
        let ShellSyncParams {
            theme,
            preferred_dock,
            sub_open,
            sub_tab,
            ratio,
            hide_outcomes_tab,
            bound_market_label,
            has_no_leg,
            focused_is_yes,
        } = params;
        let (ws_w, _ws_h) = self.workspace_size(window);
        let eff_dock = Self::effective_dock(preferred_dock, ws_w);
        let ratio_clamped = ratio.clamp(0.2, 0.8);

        let layout_changed = eff_dock != self.last_effective_dock
            || sub_open != self.last_sub_open
            || (ratio_clamped - self.last_ratio).abs() > 1e-4;

        if layout_changed {
            self.last_effective_dock = eff_dock;
            self.last_sub_open = sub_open;
            self.last_ratio = ratio_clamped;

            let ws_lay = match eff_dock {
                SubPanelDock::Bottom => LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
                SubPanelDock::Right => LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            };
            let _ = window.set_layout_style(self.workspace_box, ws_lay);

            let chart_grow = if sub_open {
                (1.0 - ratio_clamped).max(0.2)
            } else {
                1.0
            };
            let chart_lay = match eff_dock {
                SubPanelDock::Bottom => LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(chart_grow)
                    .min_size(px(0.0), px(80.0))
                    .overflow_hidden(),
                SubPanelDock::Right => LayoutStyle::default()
                    .column()
                    .height_percent(1.0)
                    .flex_grow(chart_grow)
                    .min_size(px(120.0), px(0.0))
                    .overflow_hidden(),
            };
            let _ = window.set_layout_style(self.chart_slot, chart_lay);

            if sub_open {
                let (split_lay, split_cursor) = match eff_dock {
                    SubPanelDock::Bottom => (
                        LayoutStyle::default()
                            .width_percent(1.0)
                            .height(px(SPLITTER_THICKNESS_PX))
                            .flex_shrink(0.0),
                        Cursor::ResizeNs,
                    ),
                    SubPanelDock::Right => (
                        LayoutStyle::default()
                            .height_percent(1.0)
                            .width(px(SPLITTER_THICKNESS_PX))
                            .flex_shrink(0.0),
                        Cursor::ResizeEw,
                    ),
                };
                let _ = window.set_layout_style(self.splitter_node, split_lay);
                let _ = window.merge_inherited_patch(
                    self.splitter_node,
                    ui::style::InheritedPatch {
                        cursor: ui::style::InheritValue::Value(split_cursor),
                        ..Default::default()
                    },
                );

                let sub_lay = match eff_dock {
                    SubPanelDock::Bottom => LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .flex_grow(ratio_clamped)
                        .min_size(px(0.0), px(80.0))
                        .overflow_hidden(),
                    SubPanelDock::Right => LayoutStyle::default()
                        .column()
                        .height_percent(1.0)
                        .flex_grow(ratio_clamped)
                        .min_size(px(220.0), px(0.0))
                        .overflow_hidden(),
                };
                let _ = window.set_layout_style(self.sub_panel_box, sub_lay);
            } else {
                let _ = window
                    .set_layout_style(self.splitter_node, LayoutStyle::default().display_none());
                let _ = window
                    .set_layout_style(self.sub_panel_box, LayoutStyle::default().display_none());
            }
        }

        if hide_outcomes_tab != self.last_hide_outcomes {
            self.last_hide_outcomes = hide_outcomes_tab;
            if let Some(&outcomes_tab_node) = self.sub_tabs.tabs().get(3) {
                let lay = if hide_outcomes_tab {
                    LayoutStyle::default().display_none()
                } else {
                    underline_tab_item_layout(ControlSize::Xs, true)
                };
                let _ = window.set_layout_style(outcomes_tab_node, lay);
            }
        }

        if self.last_bound_market_label.as_str() != bound_market_label {
            self.last_bound_market_label = SmolStr::new(bound_market_label);
            window.set_text_paint_only(self.bound_market_node, bound_market_label);
        }
        let hide_bm = bound_market_label.is_empty() || ws_w < 460.0;
        if self.last_hide_bm != Some(hide_bm) {
            self.last_hide_bm = Some(hide_bm);
            let _ = window.set_layout_style(
                self.bound_market_node,
                if hide_bm {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .max_size(px(160.0), px(24.0))
                        .flex_shrink(1.0)
                        .min_width(px(0.0))
                },
            );
        }
        if has_no_leg != self.last_has_no_leg {
            self.last_has_no_leg = has_no_leg;
            let _ = window.set_layout_style(
                self.leg_switcher.root(),
                if has_no_leg {
                    LayoutStyle::default().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if focused_is_yes != self.last_focused_yes {
            self.last_focused_yes = focused_is_yes;
            let _ =
                self.leg_switcher
                    .set_selected(window, if focused_is_yes { 0 } else { 1 }, theme);
        }

        if sub_tab != self.last_sub_tab {
            self.last_sub_tab = sub_tab;
            if let Some(idx) = SubPanelTab::ALL.iter().position(|&t| t == sub_tab) {
                let _ = self.sub_tabs.set_active(window, idx, theme);
            }
            let holders = [
                (SubPanelTab::Book, window.parent(self.book.root)),
                (SubPanelTab::Depth, window.parent(self.depth.root)),
                (SubPanelTab::Trades, window.parent(self.trades.root)),
                (SubPanelTab::Outcomes, window.parent(self.outcomes.root)),
            ];
            for (kind, holder_opt) in holders {
                if let Some(holder) = holder_opt {
                    let lay = if kind == sub_tab {
                        LayoutStyle::default().fill()
                    } else {
                        LayoutStyle::default().display_none()
                    };
                    let _ = window.set_layout_style(holder, lay);
                }
            }
        }

        eff_dock
    }

    pub fn ratio_from_splitter_pos(
        &self,
        window: &Window,
        eff_dock: SubPanelDock,
        pos: LogicalPoint,
    ) -> f32 {
        let Some(geom) = window.node_geometry(self.workspace_box) else {
            return self.last_ratio;
        };
        let rect = geom.world_rect;
        match eff_dock {
            SubPanelDock::Bottom => {
                let h = rect.size.height.0.max(1.0);
                let chart_frac = ((pos.y.0 - rect.origin.y.0) / h).clamp(0.2, 0.8);
                (1.0 - chart_frac).clamp(0.2, 0.8)
            }
            SubPanelDock::Right => {
                let w = rect.size.width.0.max(1.0);
                let chart_frac = ((pos.x.0 - rect.origin.x.0) / w).clamp(0.2, 0.8);
                (1.0 - chart_frac).clamp(0.2, 0.8)
            }
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.toolbar.refresh_locale(window, theme, lang);
        self.info_bar.refresh_locale(window, lang);
        self.chart.refresh_locale(window, lang);
        self.book.refresh_locale(window, lang);
        self.trades.refresh_locale(window, lang);
        self.outcomes.refresh_locale(window, theme, lang);
        if let Some(&yes_node) = self.leg_labels.first() {
            window.set_text_paint_only(yes_node, lang.text("widget.prediction_market.binary_yes"));
        }
        if let Some(&no_node) = self.leg_labels.get(1) {
            window.set_text_paint_only(no_node, lang.text("widget.prediction_market.binary_no"));
        }
        let _ = self.sub_content_box;
    }
}
