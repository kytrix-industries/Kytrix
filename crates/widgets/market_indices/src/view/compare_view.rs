use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::MarketIndexAssetClass;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::{BarInstance, ChartContent},
    color::Color,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::context::UiContext,
    math::{LogicalEdges, clamp_f32, px},
    style::Cursor,
    text::shaper::TextAlign,
    theme::{MarketColorScheme, SurfaceRole, TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::{
    config::{MAX_COMPARE_SERIES, MarketIndicesConfig},
    engine::{MarketIndicesEngine, QuotaStatus},
    format::{format_percent, format_signed_bps},
    model::{MarketIndexDirection, MarketIndexTopic},
    scene::{CompareChartGeom, direction_color},
    view::common::{
        ActionQueue, ViewAction, bg_vis, bump_compare_base_rebuild, bump_slot_update, col_g, col_w,
        configure_interactive_node, direction_text_color, ls, mount_box_plain, mount_ellipsis,
        mount_tabular_text, mount_text_role, row_c, row_w, set_text_if_changed,
    },
};

const COMPARE_CHART_H: f32 = 200.0;
const Y_AXIS_W: f32 = 52.0;
const X_AXIS_H: f32 = 18.0;
const Y_TICK_POOL: usize = 6;
const X_TICK_POOL: usize = 5;
const LEGEND_POOL: usize = MAX_COMPARE_SERIES;
const MOVERS_POOL: usize = 32;
const MOVER_ROW_H: f32 = 28.0;
const MOVER_BAR_W: f32 = 140.0;
const MOVER_BAR_H: f32 = 14.0;

struct LegendChipSlot {
    root: NodeId,
    dot: NodeId,
    label: NodeId,
    bound_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    visible: bool,
    last_label: SmolStr,
    last_color_idx: usize,
}

struct MoverRowSlot {
    root: NodeId,
    code_label: NodeId,
    name_label: NodeId,
    bar_chart: NodeId,
    val_label: NodeId,
    bound_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    visible: bool,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_compared: bool,
    last_dir: MarketIndexDirection,
    last_scheme: Option<MarketColorScheme>,
    last_code: SmolStr,
    last_name: SmolStr,
    last_val: SmolStr,
    last_bar_key: Option<(i16, MarketIndexDirection, MarketColorScheme)>,
}

struct CompareTooltipRow {
    root: NodeId,
    label: NodeId,
    value: NodeId,
    visible: bool,
    last_label: SmolStr,
    last_value: SmolStr,
    last_color: Color,
}

pub struct CompareViewDom {
    root: NodeId,
    legend_row: NodeId,
    legend_slots: Vec<LegendChipSlot>,
    bond_badge: NodeId,
    bond_badge_lbl: NodeId,
    bond_badge_visible: bool,
    bond_badge_text: SmolStr,
    chart_area: NodeId,
    y_tick_nodes: Vec<NodeId>,
    y_tick_labels: Vec<SmolStr>,
    y_tick_pos: Vec<f32>,
    x_tick_nodes: Vec<NodeId>,
    x_tick_labels: Vec<SmolStr>,
    x_tick_pos: Vec<f32>,
    plot_box: NodeId,
    base_chart_node: NodeId,
    overlay_chart_node: NodeId,
    tooltip_card: NodeId,
    tooltip_title: NodeId,
    tooltip_rows: Vec<CompareTooltipRow>,
    tooltip_visible: bool,
    last_tooltip_title: SmolStr,
    last_tooltip_pos: (f32, f32),
    last_snapped_indices: Option<([usize; MAX_COMPARE_SERIES], usize)>,
    empty_label: NodeId,
    empty_visible: bool,
    movers_header: NodeId,
    movers_header_text: SmolStr,
    movers_stage: NodeId,
    movers_rows_layer: NodeId,
    movers_scrollbar: OverlayScrollbarHandle,
    mover_slots: Vec<MoverRowSlot>,
    chart_geom: CompareChartGeom,
    hovered_frac: Rc<RefCell<Option<f32>>>,
    last_rendered_frac: Option<f32>,
    scroll_y: Rc<RefCell<f32>>,
    dirty: Rc<Cell<bool>>,
    last_plot_w: f32,
    last_plot_h: f32,
    last_movers_h: f32,
    last_movers_ty: f32,
    last_sb_state: (f32, f32, f32),
    visible: bool,
}

impl CompareViewDom {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, actions: ActionQueue) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let r = ctx.theme.radius.base;

        let root = mount_box_plain(ctx, parent, ls().display_none());

        let legend_row = mount_box_plain(
            ctx,
            root,
            row_w(sp.xs.0).align_center().wrap().flex_shrink(0.0),
        );

        let mut legend_slots = Vec::with_capacity(LEGEND_POOL);
        for idx in 0..LEGEND_POOL {
            let chip = ctx.mount_box(
                legend_row,
                row_c(sp.xs.0)
                    .padding(LogicalEdges::xy(sp.xs, px(2.0)))
                    .flex_shrink(0.0),
                bg_vis(p.section_card, ctx.theme.radius.base).with_border(px(1.0), p.divider),
            );
            configure_interactive_node(
                ctx,
                chip,
                accesskit::Role::Button,
                SmolStr::new_static(""),
                Cursor::Pointer,
            );
            let dot = ctx.mount_box(
                chip,
                ls().size(px(8.0), px(8.0)).flex_shrink(0.0),
                bg_vis(
                    p.chart_series[idx % p.chart_series.len()],
                    ctx.theme.radius.pill,
                ),
            );
            ctx.window.set_pointer_transparent(dot, true);
            let label = mount_tabular_text(
                ctx,
                chip,
                "",
                TextRole::Meta,
                p.text_primary,
                TextAlign::Start,
                ls().flex_shrink(0.0),
            );
            let bound_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
            let bound_ref = Rc::clone(&bound_topic);
            let q = Rc::clone(&actions);
            ctx.window.on_event(chip, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                ) && let Some(topic) = bound_ref.borrow().clone()
                {
                    q.borrow_mut().push(ViewAction::InspectTopic(topic));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
            let _ = ctx.window.set_layout_style(chip, ls().display_none());
            legend_slots.push(LegendChipSlot {
                root: chip,
                dot,
                label,
                bound_topic,
                visible: false,
                last_label: SmolStr::new_static(""),
                last_color_idx: idx,
            });
        }

        let bond_badge = ctx.mount_box(
            legend_row,
            row_c(sp.xxs.0)
                .padding(LogicalEdges::xy(sp.xs, px(2.0)))
                .flex_shrink(0.0),
            bg_vis(p.accent_soft, ctx.theme.radius.base),
        );
        let bond_lbl = mount_text_role(ctx, bond_badge, "", TextRole::Meta, p.accent);
        let _ = ctx.window.set_layout_style(bond_badge, ls().display_none());

        let chart_area = mount_box_plain(
            ctx,
            root,
            col_w(2.0)
                .height(px(COMPARE_CHART_H + X_AXIS_H))
                .flex_shrink(0.0),
        );

        let chart_row = mount_box_plain(
            ctx,
            chart_area,
            row_w(sp.xs.0).height(px(COMPARE_CHART_H)).flex_shrink(0.0),
        );

        let y_axis_col = mount_box_plain(
            ctx,
            chart_row,
            ls().relative()
                .width(px(Y_AXIS_W))
                .height_percent(1.0)
                .flex_shrink(0.0),
        );
        let mut y_tick_nodes = Vec::with_capacity(Y_TICK_POOL);
        for _ in 0..Y_TICK_POOL {
            let lbl = mount_tabular_text(
                ctx,
                y_axis_col,
                "",
                TextRole::Meta,
                p.text_muted,
                TextAlign::End,
                ls().display_none(),
            );
            y_tick_nodes.push(lbl);
        }

        let plot_box = ctx.mount_box(
            chart_row,
            ls().relative()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(80.0))
                .overflow_hidden(),
            bg_vis(Color::TRANSPARENT, r).with_border(px(1.0), p.divider),
        );

        let base_chart_node = ctx.mount_chart(
            plot_box,
            ChartContent::default(),
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
        );
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let overlay_chart_node = ctx.mount_chart(
            plot_box,
            ChartContent::default(),
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
        );
        ctx.window.set_pointer_transparent(overlay_chart_node, true);

        let tooltip_card = ctx.mount_surface(
            plot_box,
            SurfaceRole::GlassPanel,
            col_g(3.0)
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(186.0))
                .padding(LogicalEdges::all(sp.sm)),
        );
        ctx.set_local_layer(tooltip_card, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(tooltip_card, true);
        ctx.set_a11y_hidden(tooltip_card, true);
        ctx.window
            .set_motion_scalar(tooltip_card, PropertyKind::Opacity, 0.0);

        let tooltip_title = mount_tabular_text(
            ctx,
            tooltip_card,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Start,
            ls().width_percent(1.0).height(px(16.0)),
        );

        let mut tooltip_rows = Vec::with_capacity(MAX_COMPARE_SERIES);
        for _ in 0..MAX_COMPARE_SERIES {
            let row = mount_box_plain(ctx, tooltip_card, ls().display_none());
            ctx.window.set_pointer_transparent(row, true);
            let label = mount_tabular_text(
                ctx,
                row,
                "",
                TextRole::Meta,
                p.text_secondary,
                TextAlign::Start,
                ls().width(px(72.0)).height(px(16.0)).flex_shrink(0.0),
            );
            let value = mount_tabular_text(
                ctx,
                row,
                "",
                TextRole::Numeric,
                p.text_primary,
                TextAlign::End,
                ls().flex_grow(1.0).min_width(px(0.0)).height(px(16.0)),
            );
            tooltip_rows.push(CompareTooltipRow {
                root: row,
                label,
                value,
                visible: false,
                last_label: SmolStr::new_static(""),
                last_value: SmolStr::new_static(""),
                last_color: p.text_primary,
            });
        }

        let empty_label = mount_text_role(ctx, plot_box, "", TextRole::Meta, p.text_muted);
        let _ = ctx
            .window
            .set_layout_style(empty_label, ls().display_none());

        let x_axis_row = mount_box_plain(
            ctx,
            chart_area,
            row_w(0.0)
                .height(px(X_AXIS_H))
                .padding(LogicalEdges::new(
                    px(0.0),
                    px(0.0),
                    px(0.0),
                    px(Y_AXIS_W + sp.xs.0),
                ))
                .flex_shrink(0.0),
        );
        let x_tick_stage = mount_box_plain(
            ctx,
            x_axis_row,
            ls().relative()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(80.0)),
        );
        let mut x_tick_nodes = Vec::with_capacity(X_TICK_POOL);
        for _ in 0..X_TICK_POOL {
            let lbl = mount_tabular_text(
                ctx,
                x_tick_stage,
                "",
                TextRole::Meta,
                p.text_muted,
                TextAlign::Start,
                ls().display_none(),
            );
            x_tick_nodes.push(lbl);
        }

        let hovered_frac: Rc<RefCell<Option<f32>>> = Rc::new(RefCell::new(None));
        let dirty = Rc::new(Cell::new(false));
        let hover_move = Rc::clone(&hovered_frac);
        let dirty_hover = Rc::clone(&dirty);
        ctx.window
            .on_event(plot_box, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerEnter { position } => {
                        if let Some(geom) = win.node_geometry(plot_box) {
                            let wr = geom.world_rect;
                            let lx = position.x.0 - wr.origin.x.0;
                            let ly = position.y.0 - wr.origin.y.0;
                            if ly >= 0.0 && ly <= wr.size.height.0 && wr.size.width.0 > 8.0 {
                                let frac = (lx / wr.size.width.0).clamp(0.0, 1.0);
                                let mut cur = hover_move.borrow_mut();
                                if *cur != Some(frac) {
                                    *cur = Some(frac);
                                    dirty_hover.set(true);
                                }
                            }
                        }
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        let mut cur = hover_move.borrow_mut();
                        if cur.is_some() {
                            *cur = None;
                            dirty_hover.set(true);
                        }
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                }
            });

        let movers_header =
            mount_text_role(ctx, root, "", TextRole::SectionTitle, p.text_secondary);

        let movers_stage = mount_box_plain(
            ctx,
            root,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(60.0))
                .overflow_hidden(),
        );
        let movers_rows_layer = mount_box_plain(
            ctx,
            movers_stage,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1_600.0)),
        );
        ctx.window.set_pointer_transparent(movers_rows_layer, true);

        let scroll_y = Rc::new(RefCell::new(0.0_f32));
        let scroll_sb = Rc::clone(&scroll_y);
        let dirty_sb = Rc::clone(&dirty);
        let movers_scrollbar =
            OverlayScrollbar::vertical().mount(ctx, movers_stage, move |next_y| {
                *scroll_sb.borrow_mut() = next_y.max(0.0);
                dirty_sb.set(true);
            });
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let scroll_wh = Rc::clone(&scroll_y);
            let dirty_wh = Rc::clone(&dirty);
            ctx.window.on_event(movers_stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let mut sy = scroll_wh.borrow_mut();
                    *sy = (*sy - delta_y * 36.0).max(0.0);
                    dirty_wh.set(true);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let mut mover_slots = Vec::with_capacity(MOVERS_POOL);
        for slot_idx in 0..MOVERS_POOL {
            mover_slots.push(Self::mount_mover_slot(
                ctx,
                movers_rows_layer,
                slot_idx,
                Rc::clone(&actions),
            ));
        }

        Self {
            root,
            legend_row,
            legend_slots,
            bond_badge,
            bond_badge_lbl: bond_lbl,
            bond_badge_visible: false,
            bond_badge_text: SmolStr::new_static(""),
            chart_area,
            y_tick_nodes,
            y_tick_labels: vec![SmolStr::new_static(""); Y_TICK_POOL],
            y_tick_pos: vec![f32::NAN; Y_TICK_POOL],
            x_tick_nodes,
            x_tick_labels: vec![SmolStr::new_static(""); X_TICK_POOL],
            x_tick_pos: vec![f32::NAN; X_TICK_POOL],
            plot_box,
            base_chart_node,
            overlay_chart_node,
            tooltip_card,
            tooltip_title,
            tooltip_rows,
            tooltip_visible: false,
            last_tooltip_title: SmolStr::new_static(""),
            last_tooltip_pos: (f32::NAN, f32::NAN),
            last_snapped_indices: None,
            empty_label,
            empty_visible: false,
            movers_header,
            movers_header_text: SmolStr::new_static(""),
            movers_stage,
            movers_rows_layer,
            movers_scrollbar,
            mover_slots,
            chart_geom: CompareChartGeom::new(),
            hovered_frac,
            last_rendered_frac: None,
            scroll_y,
            dirty,
            last_plot_w: 0.0,
            last_plot_h: 0.0,
            last_movers_h: 0.0,
            last_movers_ty: 0.0,
            last_sb_state: (-1.0, -1.0, -1.0),
            visible: false,
        }
    }

    pub fn take_dirty(&self, window: &Window) -> bool {
        let geom_changed = self.visible
            && window.node_geometry(self.plot_box).is_some_and(|g| {
                let sz = g.world_rect.size;
                sz.width.0 > 1.0
                    && sz.height.0 > 1.0
                    && ((sz.width.0 - self.last_plot_w).abs() > 0.5
                        || (sz.height.0 - self.last_plot_h).abs() > 0.5)
            });
        self.dirty.replace(false) || geom_changed
    }

    fn mount_mover_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        actions: ActionQueue,
    ) -> MoverRowSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let r = ctx.theme.radius.base;
        let slot_y = (slot_idx as f32) * MOVER_ROW_H;
        let root = ctx.mount_box(
            parent,
            row_c(sp.sm.0)
                .absolute()
                .inset_xy(px(0.0), px(slot_y))
                .width_percent(1.0)
                .height(px(MOVER_ROW_H))
                .padding(LogicalEdges::xy(sp.xs, px(0.0))),
            bg_vis(Color::TRANSPARENT, r).with_opacity(0.0),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let code_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::ControlLabel,
            p.text_primary,
            TextAlign::Start,
            ls().width(px(64.0)).flex_shrink(0.0),
        );
        let name_label = mount_ellipsis(ctx, root, "", TextRole::Meta, p.text_secondary);
        let bar_chart = ctx.mount_chart(
            root,
            ChartContent::default(),
            ls().width(px(MOVER_BAR_W))
                .height(px(MOVER_BAR_H))
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(bar_chart, true);
        let val_label = mount_tabular_text(
            ctx,
            root,
            "",
            TextRole::Numeric,
            p.text_primary,
            TextAlign::End,
            ls().width(px(72.0)).flex_shrink(0.0),
        );

        let bound_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_topic);
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(topic) = bound_ref.borrow().clone() {
                        actions.borrow_mut().push(ViewAction::InspectTopic(topic));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    position,
                    ..
                } => {
                    if let Some(topic) = bound_ref.borrow().clone() {
                        actions.borrow_mut().push(ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });

        MoverRowSlot {
            root,
            code_label,
            name_label,
            bar_chart,
            val_label,
            bound_topic,
            visible: false,
            last_topic: None,
            last_version: 0,
            last_compared: false,
            last_dir: MarketIndexDirection::Flat,
            last_scheme: None,
            last_code: SmolStr::new_static(""),
            last_name: SmolStr::new_static(""),
            last_val: SmolStr::new_static(""),
            last_bar_key: None,
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            *self.hovered_frac.borrow_mut() = None;
            self.clear_crosshair(window);
        }
        let _ = window.set_layout_style(
            self.root,
            if visible {
                col_w(4.0)
                    .height_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden()
            } else {
                ls().display_none()
            },
        );
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        offset: UtcOffset,
        force_styles: bool,
    ) {
        if !self.visible {
            return;
        }
        let p = theme.palette;
        let plot_geom = window.node_geometry(self.plot_box).map(|g| g.world_rect);
        let plot_w = plot_geom.map_or(520.0, |r| r.size.width.0).max(80.0);
        let plot_h = plot_geom
            .map_or(COMPARE_CHART_H, |r| r.size.height.0)
            .max(60.0);
        self.last_plot_w = plot_w;
        self.last_plot_h = plot_h;

        let res = engine.compare();
        let rebuilt = self.chart_geom.rebuild_if_needed(
            res,
            config.compare_axis,
            offset,
            plot_w,
            plot_h,
            theme,
        );
        if rebuilt {
            bump_compare_base_rebuild();
            if let Some(content) = self.chart_geom.take_base_content() {
                window.set_chart(self.base_chart_node, content);
            }
            self.sync_axes(window, theme);
        }
        if rebuilt || force_styles {
            self.last_rendered_frac = None;
            self.last_snapped_indices = None;
            let active_rows = self.chart_geom.series.len().min(MAX_COMPARE_SERIES);
            let sp = theme.spacing;
            for (idx, row) in self.tooltip_rows.iter_mut().enumerate() {
                let show = idx < active_rows;
                if row.visible != show {
                    row.visible = show;
                    let _ = window.set_layout_style(
                        row.root,
                        if show {
                            row_c(sp.xs.0).width_percent(1.0).height(px(16.0))
                        } else {
                            ls().display_none()
                        },
                    );
                }
            }
        }
        if force_styles {
            let _ = window.set_visual_style(
                self.plot_box,
                bg_vis(Color::TRANSPARENT, theme.radius.base).with_border(px(1.0), p.divider),
            );
            let _ = window.set_visual_style(
                self.tooltip_card,
                theme.surface_visual(SurfaceRole::GlassPanel),
            );
            window.set_text_color(self.tooltip_title, p.text_muted);
            for row in &self.tooltip_rows {
                window.set_text_color(row.label, p.text_secondary);
            }
            window.set_text_color(self.movers_header, p.text_secondary);
        }

        let show_empty = res.series.is_empty();
        if self.empty_visible != show_empty || force_styles {
            let empty_toggled = self.empty_visible != show_empty;
            self.empty_visible = show_empty;
            if empty_toggled {
                let _ = window.set_layout_style(
                    self.empty_label,
                    if show_empty {
                        ls().absolute()
                            .inset_xy(px(16.0), px(COMPARE_CHART_H * 0.45))
                    } else {
                        ls().display_none()
                    },
                );
            }
            let txt = if show_empty {
                tr.text("widget.market_indices.compare_empty")
            } else {
                SmolStr::new_static("")
            };
            window.set_text_paint_only(self.empty_label, txt);
            window.set_text_color(self.empty_label, p.text_muted);
        }

        for (idx, slot) in self.legend_slots.iter_mut().enumerate() {
            let Some(s) = res.series.get(idx) else {
                if slot.visible {
                    slot.visible = false;
                    *slot.bound_topic.borrow_mut() = None;
                    let _ = window.set_layout_style(slot.root, ls().display_none());
                }
                continue;
            };
            let topic = engine.topic(s.id);
            *slot.bound_topic.borrow_mut() = Some(topic.clone());
            if !slot.visible {
                slot.visible = true;
                let sp = theme.spacing;
                let _ = window.set_layout_style(
                    slot.root,
                    row_c(sp.xs.0)
                        .padding(LogicalEdges::xy(sp.xs, px(2.0)))
                        .flex_shrink(0.0),
                );
            }
            if force_styles || slot.last_color_idx != s.color_index {
                slot.last_color_idx = s.color_index;
                let col = p.chart_series[s.color_index % p.chart_series.len()];
                let _ = window.set_visual_style(slot.dot, bg_vis(col, theme.radius.pill));
            }
            let val_str = if s.is_bond_yield {
                format_signed_bps(s.last_norm_value)
            } else {
                format_percent(Some(s.last_norm_value))
            };
            let lbl = format_smolstr!("{} {val_str}", topic.code());
            if set_text_if_changed(window, slot.label, &mut slot.last_label, lbl.clone()) {
                window.set_a11y_label(slot.root, lbl);
            }
        }

        if self.bond_badge_visible != res.has_bond_yield || force_styles {
            self.bond_badge_visible = res.has_bond_yield;
            let _ = window.set_layout_style(
                self.bond_badge,
                if res.has_bond_yield {
                    row_c(theme.spacing.xxs.0)
                        .padding(LogicalEdges::xy(theme.spacing.xs, px(2.0)))
                        .flex_shrink(0.0)
                } else {
                    ls().display_none()
                },
            );
            let txt = tr.text("widget.market_indices.compare_bond_unit_badge");
            set_text_if_changed(window, self.bond_badge_lbl, &mut self.bond_badge_text, txt);
        }
        let _ = self.legend_row;
        let _ = self.chart_area;

        let hdr_txt = tr.text("widget.market_indices.compare_movers_title");
        set_text_if_changed(
            window,
            self.movers_header,
            &mut self.movers_header_text,
            hdr_txt,
        );

        self.sync_movers(window, theme, locale, engine, config, force_styles);
        self.sync_crosshair(window, theme, engine, config, offset);
    }

    fn sync_axes(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        for (i, &node) in self.y_tick_nodes.iter().enumerate() {
            if let Some((y, txt)) = self.chart_geom.y_ticks.get(i) {
                let pos_y = (*y - 7.0).max(0.0);
                if self.y_tick_pos[i].is_nan() || (self.y_tick_pos[i] - pos_y).abs() > 0.2 {
                    self.y_tick_pos[i] = pos_y;
                    let _ = window.set_layout_style(
                        node,
                        ls().absolute()
                            .inset_xy(px(0.0), px(pos_y))
                            .width(px(Y_AXIS_W - 4.0)),
                    );
                }
                window.set_text_color(node, p.text_muted);
                set_text_if_changed(window, node, &mut self.y_tick_labels[i], txt.clone());
            } else if !self.y_tick_pos[i].is_nan() {
                self.y_tick_pos[i] = f32::NAN;
                let _ = window.set_layout_style(node, ls().display_none());
            }
        }
        let max_x = (self.last_plot_w - 40.0).max(0.0);
        let mut last_placed_x = f32::NEG_INFINITY;
        for (i, &node) in self.x_tick_nodes.iter().enumerate() {
            if let Some((x, txt)) = self.chart_geom.x_ticks.get(i) {
                let pos_x = clamp_f32(*x - 16.0, 0.0, max_x);
                if (pos_x - last_placed_x).abs() < 42.0 {
                    if !self.x_tick_pos[i].is_nan() {
                        self.x_tick_pos[i] = f32::NAN;
                        let _ = window.set_layout_style(node, ls().display_none());
                    }
                    continue;
                }
                last_placed_x = pos_x;
                if self.x_tick_pos[i].is_nan() || (self.x_tick_pos[i] - pos_x).abs() > 0.2 {
                    self.x_tick_pos[i] = pos_x;
                    let _ =
                        window.set_layout_style(node, ls().absolute().inset_xy(px(pos_x), px(0.0)));
                }
                window.set_text_color(node, p.text_muted);
                set_text_if_changed(window, node, &mut self.x_tick_labels[i], txt.clone());
            } else if !self.x_tick_pos[i].is_nan() {
                self.x_tick_pos[i] = f32::NAN;
                let _ = window.set_layout_style(node, ls().display_none());
            }
        }
    }

    fn sync_movers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        force_styles: bool,
    ) {
        let stage_h = window
            .node_geometry(self.movers_stage)
            .map_or(180.0, |g| g.world_rect.size.height.0)
            .max(40.0);
        let movers = engine.movers_order();
        let total_h = (movers.len() as f32) * MOVER_ROW_H;
        let max_scroll = (total_h - stage_h).max(0.0);
        let scroll_y = {
            let mut sy = self.scroll_y.borrow_mut();
            *sy = clamp_f32(*sy, 0.0, max_scroll);
            *sy
        };

        let height_changed = (stage_h - self.last_movers_h).abs() > 0.5;
        self.last_movers_h = stage_h;
        let sb_state = (stage_h, total_h, scroll_y);
        if force_styles
            || height_changed
            || (sb_state.0 - self.last_sb_state.0).abs() > 0.25
            || (sb_state.1 - self.last_sb_state.1).abs() > 0.25
            || (sb_state.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = sb_state;
            self.movers_scrollbar
                .sync(window, stage_h, total_h, scroll_y);
        }
        if force_styles {
            self.movers_scrollbar.sync_theme(window, theme);
        }

        let mut max_abs = 0.5_f64;
        for &id in movers {
            if let Some(q) = engine.quote(id)
                && let Some(pct) = q.change_percent()
            {
                max_abs = max_abs.max(pct.abs());
            }
        }

        let p = theme.palette;
        let scheme = theme.config.market_scheme;
        let vis_start = ((scroll_y / MOVER_ROW_H).floor() as usize).min(movers.len());
        let frac = scroll_y - (vis_start as f32) * MOVER_ROW_H;
        let next_ty = -frac;
        if force_styles || (self.last_movers_ty - next_ty).abs() > 0.05 {
            self.last_movers_ty = next_ty;
            window.set_motion_scalar(self.movers_rows_layer, PropertyKind::TranslateY, next_ty);
        }

        let mut s_idx = 0usize;
        for &id in movers.iter().skip(vis_start) {
            if (s_idx as f32) * MOVER_ROW_H - frac > stage_h + MOVER_ROW_H
                || s_idx >= self.mover_slots.len()
            {
                break;
            }
            let slot = &mut self.mover_slots[s_idx];
            s_idx += 1;
            let became_visible = !slot.visible;
            if became_visible {
                slot.visible = true;
                window.set_pointer_transparent(slot.root, false);
                window.set_a11y_hidden(slot.root, false);
            }

            let topic = engine.topic(id);
            let ver = engine.item_version(id);
            let topic_changed = slot.last_topic.as_ref() != Some(topic);
            let version_changed = slot.last_version != ver;
            let scheme_changed = slot.last_scheme != Some(scheme);
            let is_compared = config.compare_topics.contains(topic);
            let is_overflow = engine.quota_status(id) == QuotaStatus::QuotaOverflow;
            let ac = engine.asset_class(id);
            let quote = engine.quote(id);
            let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

            if topic_changed {
                slot.last_topic = Some(topic.clone());
                *slot.bound_topic.borrow_mut() = Some(topic.clone());
            }

            if force_styles || became_visible || topic_changed || slot.last_compared != is_compared
            {
                slot.last_compared = is_compared;
                let vis = if is_compared {
                    bg_vis(blend_over(p.accent_soft, p.canvas), theme.radius.base)
                } else {
                    bg_vis(Color::TRANSPARENT, theme.radius.base)
                };
                let _ = window.set_visual_style(slot.root, vis);
            }

            if force_styles || topic_changed || version_changed || scheme_changed {
                slot.last_version = ver;
                slot.last_scheme = Some(scheme);
                let code_txt = SmolStr::new(topic.code());
                let name_txt = SmolStr::new(engine.name(id).get(locale));
                let val_txt = if is_overflow {
                    SmolStr::new_static("--")
                } else if let Some(q) = quote {
                    if ac == MarketIndexAssetClass::BondYield {
                        format_signed_bps(q.bond_yield_bps().unwrap_or(0.0))
                    } else {
                        format_percent(q.change_percent())
                    }
                } else {
                    SmolStr::new_static("--")
                };

                set_text_if_changed(window, slot.code_label, &mut slot.last_code, code_txt);
                if set_text_if_changed(
                    window,
                    slot.name_label,
                    &mut slot.last_name,
                    name_txt.clone(),
                ) {
                    window.set_a11y_label(slot.root, name_txt);
                }
                if set_text_if_changed(window, slot.val_label, &mut slot.last_val, val_txt) {
                    bump_slot_update();
                }

                if force_styles || topic_changed || slot.last_dir != dir || scheme_changed {
                    slot.last_dir = dir;
                    window.set_text_color(slot.val_label, direction_text_color(dir, theme));
                }

                let pct = quote.and_then(|q| q.change_percent()).unwrap_or(0.0);
                let ratio = (pct / max_abs).clamp(-1.0, 1.0) as f32;
                let bar_key = ((ratio * 500.0).round() as i16, dir, scheme);
                if force_styles || slot.last_bar_key != Some(bar_key) {
                    slot.last_bar_key = Some(bar_key);
                    let bar = build_diverging_bar(ratio, dir, theme);
                    window.set_chart(slot.bar_chart, bar);
                }
            }
        }

        for slot in self.mover_slots.iter_mut().skip(s_idx) {
            if slot.visible {
                slot.visible = false;
                slot.last_topic = None;
                *slot.bound_topic.borrow_mut() = None;
                let _ = window.set_visual_style(
                    slot.root,
                    bg_vis(Color::TRANSPARENT, theme.radius.base).with_opacity(0.0),
                );
                window.set_pointer_transparent(slot.root, true);
                window.set_a11y_hidden(slot.root, true);
            }
        }
    }

    pub fn set_crosshair_frac_for_test(&mut self, frac: Option<f32>) {
        *self.hovered_frac.borrow_mut() = frac;
        self.dirty.set(true);
    }

    pub fn sync_crosshair(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        offset: UtcOffset,
    ) {
        let next_frac = *self.hovered_frac.borrow();
        if next_frac == self.last_rendered_frac {
            return;
        }
        self.last_rendered_frac = next_frac;
        let Some(frac) = next_frac else {
            self.clear_crosshair(window);
            return;
        };
        if self.chart_geom.series.is_empty() {
            self.clear_crosshair(window);
            return;
        }
        let mut snapped = [0usize; MAX_COMPARE_SERIES];
        let snapped_count = self.chart_geom.snapped_indices(frac, &mut snapped);
        if self.tooltip_visible && self.last_snapped_indices == Some((snapped, snapped_count)) {
            return;
        }
        self.last_snapped_indices = Some((snapped, snapped_count));

        let (overlay, readout) =
            self.chart_geom
                .build_crosshair_overlay(frac, config.compare_axis, offset, theme);
        window.set_chart(self.overlay_chart_node, overlay);

        set_text_if_changed(
            window,
            self.tooltip_title,
            &mut self.last_tooltip_title,
            readout.title,
        );
        for (idx, row) in self.tooltip_rows.iter_mut().enumerate() {
            if let Some(line) = readout.lines.get(idx) {
                let lbl = SmolStr::new(engine.topic(line.id).code());
                let val = if line.is_bond_yield {
                    format_signed_bps(line.value)
                } else {
                    format_percent(Some(line.value))
                };
                set_text_if_changed(window, row.label, &mut row.last_label, lbl);
                set_text_if_changed(window, row.value, &mut row.last_value, val);
                if row.last_color != line.color {
                    row.last_color = line.color;
                    window.set_text_color(row.value, line.color);
                }
            }
        }

        let tip_w = 186.0_f32;
        let tip_h = 26.0 + (readout.lines.len() as f32) * 18.0;
        let container_w = self.chart_geom.width;
        let container_h = self.chart_geom.height;
        let x = if readout.anchor_x + 12.0 + tip_w <= container_w - 6.0 {
            readout.anchor_x + 12.0
        } else {
            (readout.anchor_x - 12.0 - tip_w).max(6.0)
        };
        let max_y = (container_h - tip_h - 6.0).max(6.0);
        let y = clamp_f32(container_h * 0.25, 6.0, max_y);

        if !self.tooltip_visible
            || (self.last_tooltip_pos.0 - x).abs() > 0.1
            || (self.last_tooltip_pos.1 - y).abs() > 0.1
        {
            self.last_tooltip_pos = (x, y);
            window.set_motion_scalar(self.tooltip_card, PropertyKind::TranslateX, x);
            window.set_motion_scalar(self.tooltip_card, PropertyKind::TranslateY, y);
        }
        if !self.tooltip_visible {
            self.tooltip_visible = true;
            window.set_motion_scalar(self.tooltip_card, PropertyKind::Opacity, 1.0);
        }
    }

    fn clear_crosshair(&mut self, window: &mut Window) {
        self.last_snapped_indices = None;
        if self.tooltip_visible {
            self.tooltip_visible = false;
            window.set_chart(self.overlay_chart_node, ChartContent::default());
            window.set_motion_scalar(self.tooltip_card, PropertyKind::Opacity, 0.0);
        }
    }

    pub fn compare_base_build_count(&self) -> u64 {
        self.chart_geom.build_count
    }

    pub fn plot_box_node(&self) -> NodeId {
        self.plot_box
    }

    pub fn mover_slot_count(&self) -> usize {
        self.mover_slots.len()
    }
}

fn build_diverging_bar(ratio: f32, dir: MarketIndexDirection, theme: &Theme) -> ChartContent {
    let mut content = ChartContent::new();
    let p = theme.palette;
    let mid_x = MOVER_BAR_W * 0.5;
    let mut bars = Vec::with_capacity(3);
    bars.push(BarInstance::volume_bar(
        mid_x,
        MOVER_BAR_W - 2.0,
        MOVER_BAR_H * 0.5 - 1.0,
        MOVER_BAR_H * 0.5 + 1.0,
        p.divider,
    ));
    bars.push(BarInstance::volume_bar(
        mid_x,
        1.5,
        1.0,
        MOVER_BAR_H - 1.0,
        p.text_muted,
    ));
    let span = (ratio.abs() * (mid_x - 3.0)).max(if ratio.abs() > 0.001 { 2.0 } else { 0.0 });
    if span > 0.5 {
        let col = direction_color(dir, p.text_muted, theme);
        let center_x = if ratio >= 0.0 {
            mid_x + span * 0.5
        } else {
            mid_x - span * 0.5
        };
        bars.push(BarInstance::volume_bar(
            center_x,
            span,
            2.0,
            MOVER_BAR_H - 2.0,
            col,
        ));
    }
    content.push_bars(bars);
    content
}
