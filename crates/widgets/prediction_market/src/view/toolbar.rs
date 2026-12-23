use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        select::{Select, SelectHandle, SelectOption},
        toggle::{Switch, SwitchHandle},
    },
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::{
        BinaryChartMode, CurveStyle, EventViewMode, OddsDisplayUnit, PredictionMarketTabConfig,
        PredictionRange, ProbabilityScaleMode, SubPanelDock,
    },
    view::actions::ViewAction,
};

#[derive(Clone, Copy)]
pub struct ToolbarSyncParams<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub cfg: &'a PredictionMarketTabConfig,
    pub groups: &'a [(SmolStr, SmolStr)],
    pub is_binary_market: bool,
    pub translating: bool,
    pub translator_supported: bool,
    pub ruler_active: bool,
    pub available_width: f32,
}

struct OptionsPopoverDom {
    handle: PopoverHandle,
    curve_ctrl: SegmentedControlHandle,
    area_switch: SwitchHandle,
    spread_switch: SwitchHandle,
    midline_switch: SwitchHandle,
    last_curve_style: CurveStyle,
    last_show_area: bool,
    last_show_spread: bool,
    last_show_midline: bool,
}

pub struct ToolbarView {
    pub root: NodeId,
    back_btn: ButtonHandle,
    group_select: SelectHandle,
    group_keys: Rc<RefCell<Vec<Option<SmolStr>>>>,
    range_ctrl: SegmentedControlHandle,
    range_select: SelectHandle,
    binary_ctrl: SegmentedControlHandle,
    binary_labels: Vec<NodeId>,
    scale_select: SelectHandle,
    unit_select: SelectHandle,
    options_btn: ButtonHandle,
    ruler_btn: ButtonHandle,
    reset_zoom_btn: ButtonHandle,
    translate_btn: ButtonHandle,
    dock_btn: ButtonHandle,
    panel_btn: ButtonHandle,
    options_popover: Option<OptionsPopoverDom>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    translator_supported: bool,
    last_event_view: EventViewMode,
    last_range: PredictionRange,
    last_narrow: bool,
    last_group_signature: Vec<(SmolStr, SmolStr)>,
    last_active_group: Option<SmolStr>,
    last_multi_group: Option<bool>,
    last_binary: BinaryChartMode,
    last_scale: ProbabilityScaleMode,
    last_unit: OddsDisplayUnit,
    last_translated: bool,
    last_translating: bool,
    last_ruler_active: bool,
    last_dock: SubPanelDock,
    last_panel_open: bool,
    last_is_binary: bool,
}

impl ToolbarView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let (root, row) = PaneToolbar::new().justify_between(true).mount(ctx, parent);
        let sp = ctx.theme.spacing;

        let left_group = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let act_back = Rc::clone(&actions);
        let mut back_btn = Button::new(lang.text("widget.prediction_market.back_to_compare"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .leading_icon(IconName::ArrowLeft)
            .mount_with(ctx, left_group, move || {
                act_back.borrow_mut().push(ViewAction::BackToCompare);
            });
        let _ = ctx
            .window
            .set_layout_style(back_btn.root(), LayoutStyle::default().display_none());
        let _ = back_btn.set_disabled(ctx.window, false, &ctx.theme);

        let group_keys: Rc<RefCell<Vec<Option<SmolStr>>>> = Rc::new(RefCell::new(vec![None]));
        let gk_cb = Rc::clone(&group_keys);
        let act_grp = Rc::clone(&actions);
        let group_select = Select::new(
            vec![SelectOption::new(
                "all",
                lang.text("widget.prediction_market.all_groups"),
            )],
            Some(0),
        )
        .size(ControlSize::Xs)
        .fit_content(true)
        .mount_with(ctx, left_group, move |idx| {
            let key = gk_cb.borrow().get(idx).cloned().flatten();
            act_grp.borrow_mut().push(ViewAction::SelectGroup(key));
        });
        let _ = ctx
            .window
            .set_layout_style(group_select.root(), LayoutStyle::default().display_none());

        let range_opts: Vec<SegmentedOption> = PredictionRange::ALL
            .iter()
            .map(|r| SegmentedOption::new(r.short_label(), r.short_label()))
            .collect();
        let act_range = Rc::clone(&actions);
        let range_ctrl = SegmentedControl::new(range_opts, 2)
            .size(ControlSize::Xs)
            .tabular(true)
            .a11y_label(lang.text("widget.prediction_market.timeframe"))
            .mount_with(ctx, left_group, move |idx| {
                if let Some(&r) = PredictionRange::ALL.get(idx) {
                    act_range.borrow_mut().push(ViewAction::SelectRange(r));
                }
            });

        let range_sel_opts: Vec<SelectOption> = PredictionRange::ALL
            .iter()
            .map(|r| SelectOption::new(r.short_label(), r.short_label()))
            .collect();
        let act_range_sel = Rc::clone(&actions);
        let range_select = Select::new(range_sel_opts, Some(2))
            .size(ControlSize::Xs)
            .fit_content(true)
            .mount_with(ctx, left_group, move |idx| {
                if let Some(&r) = PredictionRange::ALL.get(idx) {
                    act_range_sel.borrow_mut().push(ViewAction::SelectRange(r));
                }
            });
        let _ = ctx
            .window
            .set_layout_style(range_select.root(), LayoutStyle::default().display_none());

        let bin_opts: Vec<SegmentedOption> = BinaryChartMode::ALL
            .iter()
            .map(|b| SegmentedOption::new(b.label_key(), lang.text(b.label_key())))
            .collect();
        let bin_lbl_nodes: Rc<RefCell<Vec<NodeId>>> = Rc::new(RefCell::new(Vec::with_capacity(3)));
        let bin_lbl_inner = Rc::clone(&bin_lbl_nodes);
        let act_bin = Rc::clone(&actions);
        let (binary_ctrl, _) = SegmentedControl::new(bin_opts, 0)
            .size(ControlSize::Xs)
            .mount_custom_with(
                ctx,
                left_group,
                move |c, seg_parent, idx, active| {
                    let fg = if active {
                        c.theme.palette.text_primary
                    } else {
                        c.theme.palette.text_secondary
                    };
                    let node = c.mount_text(
                        seg_parent,
                        lang.text(BinaryChartMode::ALL[idx].label_key()),
                        TextRole::CompactLabel,
                        fg,
                        LayoutStyle::default(),
                    );
                    c.window.set_pointer_transparent(node, true);
                    bin_lbl_inner.borrow_mut().push(node);
                },
                move |idx| {
                    if let Some(&b) = BinaryChartMode::ALL.get(idx) {
                        act_bin.borrow_mut().push(ViewAction::SelectBinaryMode(b));
                    }
                },
            );
        let binary_labels = std::mem::take(&mut *bin_lbl_nodes.borrow_mut());
        let _ = ctx
            .window
            .set_layout_style(binary_ctrl.root(), LayoutStyle::default().display_none());

        let right_group = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let scale_opts: Vec<SelectOption> = ProbabilityScaleMode::ALL
            .iter()
            .map(|m| SelectOption::new(m.label_key(), lang.text(m.label_key())))
            .collect();
        let act_scale = Rc::clone(&actions);
        let scale_select = Select::new(scale_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_align(PopupAlign::End)
            .mount_with(ctx, right_group, move |idx| {
                if let Some(&m) = ProbabilityScaleMode::ALL.get(idx) {
                    act_scale.borrow_mut().push(ViewAction::SelectScaleMode(m));
                }
            });

        let unit_opts: Vec<SelectOption> = OddsDisplayUnit::ALL
            .iter()
            .map(|u| {
                SelectOption::new(u.short_label_key(), lang.text(u.short_label_key()))
                    .meta(lang.text(u.full_label_key()))
            })
            .collect();
        let act_unit = Rc::clone(&actions);
        let unit_select = Select::new(unit_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .popup_align(PopupAlign::End)
            .mount_with(ctx, right_group, move |idx| {
                if let Some(&u) = OddsDisplayUnit::ALL.get(idx) {
                    act_unit.borrow_mut().push(ViewAction::SelectOddsUnit(u));
                }
            });

        let act_opts = Rc::clone(&actions);
        let options_btn = Button::new(lang.text("widget.prediction_market.chart_options"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .leading_icon(IconName::Sliders)
            .mount_with(ctx, right_group, move || {
                act_opts
                    .borrow_mut()
                    .push(ViewAction::ToggleChartOptionsPopover);
            });

        let act_ruler = Rc::clone(&actions);
        let ruler_btn = Button::icon(
            IconName::PencilSimpleLine,
            lang.text("widget.prediction_market.range_ruler"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.range_ruler"))
        .mount_with(ctx, right_group, move || {
            act_ruler.borrow_mut().push(ViewAction::ToggleRulerMode);
        });

        let act_reset = Rc::clone(&actions);
        let reset_zoom_btn = Button::icon(
            IconName::ArrowCounterClockwise,
            lang.text("widget.prediction_market.reset_zoom"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.reset_zoom"))
        .mount_with(ctx, right_group, move || {
            act_reset.borrow_mut().push(ViewAction::ResetZoom);
        });

        let act_tr = Rc::clone(&actions);
        let translate_btn = Button::icon(
            IconName::Globe,
            lang.text("widget.prediction_market.ai_translate"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.ai_translate"))
        .mount_with(ctx, right_group, move || {
            act_tr.borrow_mut().push(ViewAction::ToggleTranslate);
        });

        let act_dock = Rc::clone(&actions);
        let dock_btn = Button::icon(
            IconName::ColumnsPlusRight,
            lang.text("widget.prediction_market.dock_right"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.dock_right"))
        .mount_with(ctx, right_group, move || {
            act_dock.borrow_mut().push(ViewAction::ToggleDock);
        });

        let act_panel = Rc::clone(&actions);
        let panel_btn = Button::icon(
            IconName::RowsPlusBottom,
            lang.text("widget.prediction_market.sub_panel_collapse"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .tooltip(lang.text("widget.prediction_market.sub_panel_collapse"))
        .mount_with(ctx, right_group, move || {
            act_panel.borrow_mut().push(ViewAction::ToggleSubPanel);
        });

        Self {
            root,
            back_btn,
            group_select,
            group_keys,
            range_ctrl,
            range_select,
            binary_ctrl,
            binary_labels,
            scale_select,
            unit_select,
            options_btn,
            ruler_btn,
            reset_zoom_btn,
            translate_btn,
            dock_btn,
            panel_btn,
            options_popover: None,
            actions,
            translator_supported: true,
            last_event_view: EventViewMode::Compare,
            last_range: PredictionRange::Day1,
            last_narrow: false,
            last_group_signature: Vec::new(),
            last_active_group: None,
            last_multi_group: Some(false),
            last_binary: BinaryChartMode::YesOnly,
            last_scale: ProbabilityScaleMode::Auto,
            last_unit: OddsDisplayUnit::Percent,
            last_translated: false,
            last_translating: false,
            last_ruler_active: false,
            last_dock: SubPanelDock::Bottom,
            last_panel_open: true,
            last_is_binary: false,
        }
    }

    pub fn sync(&mut self, window: &mut Window, params: ToolbarSyncParams<'_>) {
        let ToolbarSyncParams {
            theme,
            lang,
            cfg,
            groups,
            is_binary_market,
            translating,
            translator_supported,
            ruler_active,
            available_width,
        } = params;

        if self.last_event_view != cfg.event_view {
            self.last_event_view = cfg.event_view;
            let lay = match cfg.event_view {
                EventViewMode::Compare => LayoutStyle::default().display_none(),
                EventViewMode::SingleMarket => LayoutStyle::default().flex_shrink(0.0),
            };
            let _ = window.set_layout_style(self.back_btn.root(), lay);
        }

        let multi_group = groups.len() > 1 && cfg.event_view == EventViewMode::Compare;
        if self.last_group_signature.as_slice() != groups
            || self.last_active_group != cfg.active_group
        {
            self.last_group_signature = groups.to_vec();
            self.last_active_group = cfg.active_group.clone();
            let mut opts = Vec::with_capacity(groups.len() + 1);
            let mut keys = Vec::with_capacity(groups.len() + 1);
            opts.push(SelectOption::new(
                "all",
                lang.text("widget.prediction_market.all_groups"),
            ));
            keys.push(None);
            for (k, lbl) in groups {
                opts.push(SelectOption::new(k.clone(), lbl.clone()));
                keys.push(Some(k.clone()));
            }
            let sel = cfg
                .active_group
                .as_ref()
                .and_then(|g| keys.iter().position(|k| k.as_ref() == Some(g)))
                .or(Some(0));
            *self.group_keys.borrow_mut() = keys;
            self.group_select.set_options(window, opts, sel, theme);
        }
        if self.last_multi_group != Some(multi_group) {
            self.last_multi_group = Some(multi_group);
            let _ = window.set_layout_style(
                self.group_select.root(),
                if multi_group {
                    LayoutStyle::default().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        let narrow = available_width < 680.0;
        if self.last_narrow != narrow {
            self.last_narrow = narrow;
            if narrow {
                let _ = window.set_layout_style(
                    self.range_ctrl.root(),
                    LayoutStyle::default().display_none(),
                );
                let _ = window.set_layout_style(
                    self.range_select.root(),
                    LayoutStyle::default().flex_shrink(0.0),
                );
            } else {
                let _ = window.set_layout_style(
                    self.range_ctrl.root(),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                let _ = window.set_layout_style(
                    self.range_select.root(),
                    LayoutStyle::default().display_none(),
                );
            }
        }

        if self.last_range != cfg.range {
            self.last_range = cfg.range;
            if let Some(idx) = PredictionRange::ALL.iter().position(|&r| r == cfg.range) {
                let _ = self.range_ctrl.set_selected(window, idx, theme);
                let _ = self.range_select.set_selected(window, Some(idx), theme);
            }
        }

        let show_binary = is_binary_market || cfg.event_view == EventViewMode::SingleMarket;
        if self.last_is_binary != show_binary {
            self.last_is_binary = show_binary;
            let lay = if show_binary {
                LayoutStyle::default().flex_shrink(0.0)
            } else {
                LayoutStyle::default().display_none()
            };
            let _ = window.set_layout_style(self.binary_ctrl.root(), lay);
        }
        if self.last_binary != cfg.binary_mode {
            self.last_binary = cfg.binary_mode;
            if let Some(idx) = BinaryChartMode::ALL
                .iter()
                .position(|&b| b == cfg.binary_mode)
            {
                let _ = self.binary_ctrl.set_selected(window, idx, theme);
            }
        }

        if self.last_scale != cfg.scale_mode {
            self.last_scale = cfg.scale_mode;
            let idx = ProbabilityScaleMode::ALL
                .iter()
                .position(|&m| m == cfg.scale_mode);
            let _ = self.scale_select.set_selected(window, idx, theme);
        }

        if self.last_unit != cfg.odds_unit {
            self.last_unit = cfg.odds_unit;
            let idx = OddsDisplayUnit::ALL
                .iter()
                .position(|&u| u == cfg.odds_unit);
            let _ = self.unit_select.set_selected(window, idx, theme);
        }

        if self.last_ruler_active != ruler_active {
            self.last_ruler_active = ruler_active;
            let _ = self.ruler_btn.set_active(window, ruler_active, theme);
        }

        if self.translator_supported != translator_supported {
            self.translator_supported = translator_supported;
            let _ = self
                .translate_btn
                .set_disabled(window, !translator_supported, theme);
        }
        if self.last_translated != cfg.ai_translated || self.last_translating != translating {
            self.last_translated = cfg.ai_translated;
            self.last_translating = translating;
            let _ = self
                .translate_btn
                .set_active(window, cfg.ai_translated, theme);
            let _ = self.translate_btn.set_loading(window, translating, theme);
            let tip_key = if cfg.ai_translated {
                "widget.prediction_market.ai_show_original"
            } else if translating {
                "widget.prediction_market.ai_translating"
            } else {
                "widget.prediction_market.ai_translate"
            };
            window.set_tooltip(self.translate_btn.root(), Some(lang.text(tip_key)));
        }

        if self.last_dock != cfg.sub_panel_dock {
            self.last_dock = cfg.sub_panel_dock;
            let (icon, tip) = match cfg.sub_panel_dock {
                SubPanelDock::Bottom => (
                    IconName::ColumnsPlusRight,
                    lang.text("widget.prediction_market.dock_right"),
                ),
                SubPanelDock::Right => (
                    IconName::RowsPlusBottom,
                    lang.text("widget.prediction_market.dock_bottom"),
                ),
            };
            let _ = self.dock_btn.set_icon(window, icon, theme);
            window.set_tooltip(self.dock_btn.root(), Some(tip));
        }

        if self.last_panel_open != cfg.sub_panel_open {
            self.last_panel_open = cfg.sub_panel_open;
            let _ = self.panel_btn.set_active(window, cfg.sub_panel_open, theme);
            let tip = if cfg.sub_panel_open {
                lang.text("widget.prediction_market.sub_panel_collapse")
            } else {
                lang.text("widget.prediction_market.sub_panel_expand")
            };
            window.set_tooltip(self.panel_btn.root(), Some(tip));
        }

        if let Some(pop) = &mut self.options_popover {
            if pop.last_curve_style != cfg.curve_style {
                pop.last_curve_style = cfg.curve_style;
                let curve_idx = CurveStyle::ALL
                    .iter()
                    .position(|&s| s == cfg.curve_style)
                    .unwrap_or(0);
                let _ = pop.curve_ctrl.set_selected(window, curve_idx, theme);
            }
            if pop.last_show_area != cfg.show_area_fill {
                pop.last_show_area = cfg.show_area_fill;
                let _ = pop
                    .area_switch
                    .set_checked(window, cfg.show_area_fill, theme);
            }
            if pop.last_show_spread != cfg.show_spread_guides {
                pop.last_show_spread = cfg.show_spread_guides;
                let _ = pop
                    .spread_switch
                    .set_checked(window, cfg.show_spread_guides, theme);
            }
            if pop.last_show_midline != cfg.show_midline_50 {
                pop.last_show_midline = cfg.show_midline_50;
                let _ = pop
                    .midline_switch
                    .set_checked(window, cfg.show_midline_50, theme);
            }
        }
    }

    pub fn refresh_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let _ = self.back_btn.set_label(
            window,
            lang.text("widget.prediction_market.back_to_compare"),
        );
        let _ = self
            .options_btn
            .set_label(window, lang.text("widget.prediction_market.chart_options"));

        for (idx, &lbl_node) in self.binary_labels.iter().enumerate() {
            if let Some(&mode) = BinaryChartMode::ALL.get(idx) {
                window.set_text_paint_only(lbl_node, lang.text(mode.label_key()));
            }
        }

        let mut group_opts = Vec::with_capacity(self.last_group_signature.len() + 1);
        group_opts.push(SelectOption::new(
            "all",
            lang.text("widget.prediction_market.all_groups"),
        ));
        for (k, lbl) in &self.last_group_signature {
            group_opts.push(SelectOption::new(k.clone(), lbl.clone()));
        }
        let grp_sel = self
            .last_active_group
            .as_ref()
            .and_then(|g| {
                self.last_group_signature
                    .iter()
                    .position(|(k, _)| k == g)
                    .map(|i| i + 1)
            })
            .or(Some(0));
        self.group_select
            .set_options(window, group_opts, grp_sel, theme);

        let scale_opts: Vec<SelectOption> = ProbabilityScaleMode::ALL
            .iter()
            .map(|m| SelectOption::new(m.label_key(), lang.text(m.label_key())))
            .collect();
        let scale_sel = ProbabilityScaleMode::ALL
            .iter()
            .position(|&m| m == self.last_scale);
        self.scale_select
            .set_options(window, scale_opts, scale_sel, theme);

        let unit_opts: Vec<SelectOption> = OddsDisplayUnit::ALL
            .iter()
            .map(|u| {
                SelectOption::new(u.short_label_key(), lang.text(u.short_label_key()))
                    .meta(lang.text(u.full_label_key()))
            })
            .collect();
        let unit_sel = OddsDisplayUnit::ALL
            .iter()
            .position(|&u| u == self.last_unit);
        self.unit_select
            .set_options(window, unit_opts, unit_sel, theme);

        window.set_tooltip(
            self.ruler_btn.root(),
            Some(lang.text("widget.prediction_market.range_ruler")),
        );
        window.set_tooltip(
            self.reset_zoom_btn.root(),
            Some(lang.text("widget.prediction_market.reset_zoom")),
        );
        let tr_key = if self.last_translated {
            "widget.prediction_market.ai_show_original"
        } else {
            "widget.prediction_market.ai_translate"
        };
        window.set_tooltip(self.translate_btn.root(), Some(lang.text(tr_key)));
        let dock_key = match self.last_dock {
            SubPanelDock::Bottom => "widget.prediction_market.dock_right",
            SubPanelDock::Right => "widget.prediction_market.dock_bottom",
        };
        window.set_tooltip(self.dock_btn.root(), Some(lang.text(dock_key)));
        let panel_key = if self.last_panel_open {
            "widget.prediction_market.sub_panel_collapse"
        } else {
            "widget.prediction_market.sub_panel_expand"
        };
        window.set_tooltip(self.panel_btn.root(), Some(lang.text(panel_key)));
    }

    pub fn toggle_options_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        cfg: &PredictionMarketTabConfig,
    ) {
        if let Some(pop) = self.options_popover.take() {
            pop.handle.dismiss(ctx.window);
            return;
        }
        let anchor = self.options_btn.root();
        if !ctx.window.is_alive(anchor) {
            return;
        }

        let captured: Rc<
            RefCell<
                Option<(
                    SegmentedControlHandle,
                    SwitchHandle,
                    SwitchHandle,
                    SwitchHandle,
                )>,
            >,
        > = Rc::new(RefCell::new(None));
        let cap_inner = Rc::clone(&captured);
        let act = Rc::clone(&self.actions);
        let act_dismiss = Rc::clone(&self.actions);

        let curve_opts: Vec<SegmentedOption> = CurveStyle::ALL
            .iter()
            .map(|s| SegmentedOption::new(s.label_key(), lang.text(s.label_key())))
            .collect();
        let curve_idx = CurveStyle::ALL
            .iter()
            .position(|&s| s == cfg.curve_style)
            .unwrap_or(0);
        let area_checked = cfg.show_area_fill;
        let spread_checked = cfg.show_spread_guides;
        let midline_checked = cfg.show_midline_50;
        let curve_title = lang.text("widget.prediction_market.curve_style");
        let area_label = lang.text("widget.prediction_market.area_fill");
        let spread_label = lang.text("widget.prediction_market.spread_guides");
        let midline_label = lang.text("widget.prediction_market.midline_50");

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(8.0)
            .width(px(236.0))
            .padding(LogicalEdges::all(px(10.0)))
            .a11y_label(lang.text("widget.prediction_market.chart_options"))
            .open_anchored(
                ctx,
                anchor,
                move |c, overlay| {
                    let col = c.mount_box(
                        overlay,
                        LayoutStyle::default()
                            .column()
                            .width_percent(1.0)
                            .gap(px(0.0), px(8.0)),
                        VisualStyle::default(),
                    );
                    let _ = c.mount_text(
                        col,
                        curve_title,
                        TextRole::CompactLabel,
                        c.theme.palette.text_secondary,
                        LayoutStyle::default(),
                    );
                    let act_curve = Rc::clone(&act);
                    let curve_ctrl = SegmentedControl::new(curve_opts, curve_idx)
                        .size(ControlSize::Xs)
                        .mount_with(c, col, move |idx| {
                            if let Some(&s) = CurveStyle::ALL.get(idx) {
                                act_curve.borrow_mut().push(ViewAction::SelectCurveStyle(s));
                            }
                        });

                    let area_state = Rc::new(Cell::new(area_checked));
                    let act_area = Rc::clone(&act);
                    let area_sw = Switch::new(area_checked)
                        .label(area_label)
                        .size(ControlSize::Xs)
                        .mount_with(c, col, move || {
                            let next = !area_state.get();
                            area_state.set(next);
                            act_area.borrow_mut().push(ViewAction::ToggleAreaFill(next));
                        });

                    let spread_state = Rc::new(Cell::new(spread_checked));
                    let act_spread = Rc::clone(&act);
                    let spread_sw = Switch::new(spread_checked)
                        .label(spread_label)
                        .size(ControlSize::Xs)
                        .mount_with(c, col, move || {
                            let next = !spread_state.get();
                            spread_state.set(next);
                            act_spread
                                .borrow_mut()
                                .push(ViewAction::ToggleSpreadGuides(next));
                        });

                    let mid_state = Rc::new(Cell::new(midline_checked));
                    let act_mid = Rc::clone(&act);
                    let mid_sw = Switch::new(midline_checked)
                        .label(midline_label)
                        .size(ControlSize::Xs)
                        .mount_with(c, col, move || {
                            let next = !mid_state.get();
                            mid_state.set(next);
                            act_mid.borrow_mut().push(ViewAction::ToggleMidline50(next));
                        });

                    *cap_inner.borrow_mut() = Some((curve_ctrl, area_sw, spread_sw, mid_sw));
                },
                Some(Box::new(move |_, _| {
                    act_dismiss
                        .borrow_mut()
                        .push(ViewAction::CloseChartOptionsPopover);
                })),
            );

        let taken = captured.borrow_mut().take();
        if let Some((curve_ctrl, area_switch, spread_switch, midline_switch)) = taken {
            self.options_popover = Some(OptionsPopoverDom {
                handle,
                curve_ctrl,
                area_switch,
                spread_switch,
                midline_switch,
                last_curve_style: cfg.curve_style,
                last_show_area: cfg.show_area_fill,
                last_show_spread: cfg.show_spread_guides,
                last_show_midline: cfg.show_midline_50,
            });
        } else {
            handle.dismiss(ctx.window);
        }
    }

    pub fn close_options_popover(&mut self, window: &mut Window, dismiss_overlay: bool) {
        if let Some(pop) = self.options_popover.take()
            && dismiss_overlay
        {
            pop.handle.dismiss(window);
        }
    }
}
