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
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, clamp_f32, px},
    style::VisualStyle,
    text::shaper::TextAlign,
    theme::{ControlSize, MarketColorScheme, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};

use crate::{
    config::{MAX_COMPARE_SERIES, MarketIndicesConfig},
    engine::{MarketIndicesEngine, QuotaStatus, UniverseId},
    format::{
        asset_class_key, format_amplitude, format_clock_hhmmss, format_open_gap, format_percent,
        format_price, format_range_position, format_session_badge, format_signed_change,
        session_next_countdown_text, session_override_key,
    },
    model::{MarketIndexDirection, MarketIndexTopic},
    scene::{InspectorChartGeom, direction_color},
    view::common::{
        ActionQueue, ViewAction, bg_vis, bump_inspector_base_rebuild, col_g, col_w,
        direction_text_color, ls, mount_box_plain, mount_ellipsis, mount_tabular_text,
        mount_text_role, row_w, session_badge_tone, set_text_if_changed,
    },
};

const INSPECTOR_DOCK_W: f32 = 340.0;
const INSPECTOR_MODAL_W: f32 = 560.0;
const INTRA_CHART_H: f32 = 156.0;
const Y_AXIS_W: f32 = 54.0;
const X_AXIS_H: f32 = 18.0;
const Y_TICK_POOL: usize = 6;
const X_TICK_POOL: usize = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectorPresentation {
    Closed,
    Docked,
    Modal,
}

struct MetricCell {
    label: NodeId,
    value: NodeId,
    last_label: SmolStr,
    last_value: SmolStr,
}

pub struct InspectorDom {
    dock_host: NodeId,
    modal_handle: Option<ModalHandle>,
    body: Option<InspectorBodyDom>,
    presentation: InspectorPresentation,
    active_topic: Option<MarketIndexTopic>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum InspectorHoverTarget {
    Index(usize),
    Frac(f32),
}

struct InspectorBodyDom {
    title_label: NodeId,
    code_badge: BadgeHandle,
    asset_badge: BadgeHandle,
    prev_btn: ButtonHandle,
    next_btn: ButtonHandle,
    pin_btn: ButtonHandle,
    compare_btn: ButtonHandle,
    copy_btn: ButtonHandle,
    close_btn: ButtonHandle,
    session_badge: BadgeHandle,
    countdown_label: NodeId,
    calendar_note_label: NodeId,
    price_label: NodeId,
    change_label: NodeId,
    updated_label: NodeId,
    chart_title: NodeId,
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
    tooltip_value: NodeId,
    tooltip_visible: bool,
    last_tooltip_title: SmolStr,
    last_tooltip_value: SmolStr,
    last_tooltip_color: Color,
    last_tooltip_pos: (f32, f32),
    no_intraday_label: NodeId,
    no_intraday_visible: bool,
    cells: Vec<MetricCell>,
    chart_geom: InspectorChartGeom,
    hovered_target: Rc<RefCell<Option<InspectorHoverTarget>>>,
    hover_dirty: Rc<Cell<bool>>,
    last_plot_w: f32,
    topic_slot: Rc<RefCell<Option<MarketIndexTopic>>>,
    last_rendered_idx: Option<usize>,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_scheme: Option<MarketColorScheme>,
    last_pinned: Option<bool>,
    last_compared: Option<bool>,
    last_title: SmolStr,
    last_code: SmolStr,
    last_asset: SmolStr,
    last_sess: SmolStr,
    last_sess_tone: Option<BadgeTone>,
    last_countdown: SmolStr,
    last_cal_note: SmolStr,
    last_price: SmolStr,
    last_change: SmolStr,
    last_updated: SmolStr,
    last_chart_title: SmolStr,
    last_no_intraday: SmolStr,
    last_compare_lbl: SmolStr,
}

impl InspectorDom {
    pub fn mount(ctx: &mut UiContext<'_>, dock_host: NodeId) -> Self {
        let _ = ctx.window.set_layout_style(dock_host, ls().display_none());
        Self {
            dock_host,
            modal_handle: None,
            body: None,
            presentation: InspectorPresentation::Closed,
            active_topic: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.presentation != InspectorPresentation::Closed
    }

    pub fn presentation(&self) -> InspectorPresentation {
        self.presentation
    }

    pub fn active_topic(&self) -> Option<&MarketIndexTopic> {
        self.active_topic.as_ref()
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        selected_topic: Option<&MarketIndexTopic>,
        use_modal: bool,
        offset: UtcOffset,
        actions: &ActionQueue,
        force_styles: bool,
    ) {
        let Some(topic) = selected_topic else {
            self.close(window);
            return;
        };
        let Some(id) = engine.id_of(topic) else {
            self.close(window);
            return;
        };
        self.active_topic = Some(topic.clone());

        let desired = if use_modal {
            InspectorPresentation::Modal
        } else {
            InspectorPresentation::Docked
        };

        if self.presentation != desired || self.body.is_none() {
            self.teardown_containers(window);
            self.presentation = desired;
            let p = theme.palette;
            let sp = theme.spacing;
            let mut ctx = UiContext::new(window, std::sync::Arc::new(theme.clone()));
            match desired {
                InspectorPresentation::Docked => {
                    let _ = ctx.window.set_layout_style(
                        self.dock_host,
                        col_g(sp.xs.0)
                            .width(px(INSPECTOR_DOCK_W))
                            .height_percent(1.0)
                            .flex_shrink(0.0)
                            .padding(LogicalEdges::all(sp.sm))
                            .overflow_hidden(),
                    );
                    let _ = ctx.window.set_visual_style(
                        self.dock_host,
                        VisualStyle::default()
                            .with_background(p.glass_panel)
                            .with_border(px(1.0), p.divider),
                    );
                    let body =
                        InspectorBodyDom::mount(&mut ctx, self.dock_host, Rc::clone(actions));
                    self.body = Some(body);
                }
                InspectorPresentation::Modal => {
                    let _ = ctx
                        .window
                        .set_layout_style(self.dock_host, ls().display_none());
                    let q_dis = Rc::clone(actions);
                    let mh = ModalShell::new(tr.text("widget.market_indices.inspector.title"))
                        .preset(ModalPreset::Form)
                        .width(px(INSPECTOR_MODAL_W))
                        .show_footer(false)
                        .dismissible(true)
                        .animate_enter(false)
                        .mount(
                            &mut ctx,
                            Some(Box::new(move |pid, _| {
                                q_dis.borrow_mut().push(ViewAction::PopupDismissed(pid));
                            })),
                        );
                    let body = InspectorBodyDom::mount(&mut ctx, mh.body(), Rc::clone(actions));
                    self.modal_handle = Some(mh);
                    self.body = Some(body);
                }
                InspectorPresentation::Closed => {}
            }
        } else if force_styles && desired == InspectorPresentation::Docked {
            let p = theme.palette;
            let _ = window.set_visual_style(
                self.dock_host,
                VisualStyle::default()
                    .with_background(p.glass_panel)
                    .with_border(px(1.0), p.divider),
            );
        }

        if let Some(ref mut body) = self.body {
            body.sync(
                window,
                theme,
                tr,
                locale,
                engine,
                config,
                id,
                offset,
                force_styles,
            );
        }
    }

    pub fn sync_countdown_paint_only(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        engine: &MarketIndicesEngine,
    ) {
        let Some(ref topic) = self.active_topic else {
            return;
        };
        let Some(id) = engine.id_of(topic) else {
            return;
        };
        if let Some(ref mut body) = self.body {
            body.sync_countdown_paint_only(window, tr, engine.session(id));
        }
    }

    pub fn set_crosshair_index_for_test(&mut self, idx: Option<usize>) {
        if let Some(ref mut body) = self.body {
            *body.hovered_target.borrow_mut() = idx.map(InspectorHoverTarget::Index);
            body.hover_dirty.set(true);
        }
    }

    pub fn take_dirty(&self, window: &Window) -> bool {
        let Some(ref body) = self.body else {
            return false;
        };
        let geom_changed = window
            .node_geometry(body.plot_box)
            .is_some_and(|g| (g.world_rect.size.width.0 - body.last_plot_w).abs() > 0.5);
        body.hover_dirty.replace(false) || geom_changed
    }

    pub fn base_chart_build_count(&self) -> u64 {
        self.body.as_ref().map_or(0, |b| b.chart_geom.build_count)
    }

    pub fn chart_point_count(&self) -> usize {
        self.body.as_ref().map_or(0, |b| b.chart_geom.points.len())
    }

    pub fn modal_id(&self) -> Option<ui::interaction::PopupId> {
        self.modal_handle.as_ref().map(|m| m.id())
    }

    pub fn close(&mut self, window: &mut Window) {
        if self.presentation == InspectorPresentation::Closed {
            return;
        }
        self.active_topic = None;
        self.presentation = InspectorPresentation::Closed;
        self.teardown_containers(window);
    }

    fn teardown_containers(&mut self, window: &mut Window) {
        self.body = None;
        if let Some(mh) = self.modal_handle.take() {
            window.close_overlay_immediately(mh.id());
        }
        window.clear_children(self.dock_host);
        let _ = window.set_layout_style(self.dock_host, ls().display_none());
    }
}

impl InspectorBodyDom {
    fn mount(ctx: &mut UiContext<'_>, parent: NodeId, actions: ActionQueue) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let r = ctx.theme.radius.base;

        let root = mount_box_plain(
            ctx,
            parent,
            col_w(sp.xs.0).flex_grow(1.0).min_height(px(0.0)),
        );

        let action_bar = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        let q_prev = Rc::clone(&actions);
        let prev_btn = Button::icon(IconName::ArrowUp, "Previous")
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                q_prev.borrow_mut().push(ViewAction::StepInspector(-1));
            });
        let q_next = Rc::clone(&actions);
        let next_btn = Button::icon(IconName::ArrowDown, "Next")
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                q_next.borrow_mut().push(ViewAction::StepInspector(1));
            });

        let spacer = mount_box_plain(ctx, action_bar, ls().flex_grow(1.0));
        ctx.window.set_pointer_transparent(spacer, true);

        let topic_slot: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let t_pin = Rc::clone(&topic_slot);
        let q_pin = Rc::clone(&actions);
        let pin_btn = Button::icon(IconName::Pin, "Pin")
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                if let Some(t) = t_pin.borrow().clone() {
                    q_pin.borrow_mut().push(ViewAction::TogglePin(t));
                }
            });

        let t_cmp = Rc::clone(&topic_slot);
        let q_cmp = Rc::clone(&actions);
        let compare_btn = Button::new("Compare")
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                if let Some(t) = t_cmp.borrow().clone() {
                    q_cmp.borrow_mut().push(ViewAction::ToggleCompare(t));
                }
            });

        let t_cpy = Rc::clone(&topic_slot);
        let q_cpy = Rc::clone(&actions);
        let copy_btn = Button::icon(IconName::Copy, "Copy")
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                if let Some(t) = t_cpy.borrow().clone() {
                    q_cpy.borrow_mut().push(ViewAction::CopySummary(t));
                }
            });

        let q_cls = Rc::clone(&actions);
        let close_btn = Button::icon(IconName::Close, "Close")
            .tone(ButtonTone::Ghost)
            .style(ButtonStyle::Surface)
            .size(ControlSize::Xs)
            .mount_with(ctx, action_bar, move || {
                q_cls.borrow_mut().push(ViewAction::CloseInspector);
            });

        let title_row = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        let title_label =
            mount_ellipsis(ctx, title_row, "", TextRole::SectionTitle, p.text_primary);
        let code_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .mount(ctx, title_row);
        let asset_badge = Badge::new("").tone(BadgeTone::Accent).mount(ctx, title_row);

        let sess_row = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        let session_badge = Badge::new("").tone(BadgeTone::Neutral).mount(ctx, sess_row);
        let countdown_label = mount_tabular_text(
            ctx,
            sess_row,
            "",
            TextRole::Meta,
            p.text_secondary,
            TextAlign::End,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let calendar_note_label = mount_text_role(ctx, root, "", TextRole::Meta, p.text_muted);

        let hero_row = mount_box_plain(ctx, root, row_w(sp.sm.0).align_center().flex_shrink(0.0));
        let price_label = mount_tabular_text(
            ctx,
            hero_row,
            "",
            TextRole::DisplayKpi,
            p.text_primary,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let change_label = mount_tabular_text(
            ctx,
            hero_row,
            "",
            TextRole::Numeric,
            p.text_secondary,
            TextAlign::Start,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let updated_label = mount_tabular_text(
            ctx,
            hero_row,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );

        let _ = Separator::horizontal().mount(ctx, root);

        let chart_title = mount_text_role(ctx, root, "", TextRole::SectionTitle, p.text_secondary);

        let chart_area = mount_box_plain(
            ctx,
            root,
            col_w(2.0)
                .height(px(INTRA_CHART_H + X_AXIS_H))
                .flex_shrink(0.0),
        );
        let chart_row = mount_box_plain(
            ctx,
            chart_area,
            row_w(sp.xs.0).height(px(INTRA_CHART_H)).flex_shrink(0.0),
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
                .min_width(px(60.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_radius(r)
                .with_border(px(1.0), p.divider),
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
        let tooltip_value = mount_tabular_text(
            ctx,
            tooltip_card,
            "",
            TextRole::Numeric,
            p.text_primary,
            TextAlign::End,
            ls().width_percent(1.0).height(px(16.0)),
        );

        let no_intraday_label = mount_text_role(ctx, plot_box, "", TextRole::Meta, p.text_muted);
        let _ = ctx
            .window
            .set_layout_style(no_intraday_label, ls().display_none());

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
        let x_stage = mount_box_plain(
            ctx,
            x_axis_row,
            ls().relative().flex_grow(1.0).height_percent(1.0),
        );
        let mut x_tick_nodes = Vec::with_capacity(X_TICK_POOL);
        for _ in 0..X_TICK_POOL {
            let lbl = mount_tabular_text(
                ctx,
                x_stage,
                "",
                TextRole::Meta,
                p.text_muted,
                TextAlign::Start,
                ls().display_none(),
            );
            x_tick_nodes.push(lbl);
        }

        let hovered_target: Rc<RefCell<Option<InspectorHoverTarget>>> = Rc::new(RefCell::new(None));
        let hover_dirty = Rc::new(Cell::new(false));
        let hover_rc = Rc::clone(&hovered_target);
        let dirty_rc = Rc::clone(&hover_dirty);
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
                                let next = Some(InspectorHoverTarget::Frac(frac));
                                let mut cur = hover_rc.borrow_mut();
                                if *cur != next {
                                    *cur = next;
                                    dirty_rc.set(true);
                                }
                            }
                        }
                        Propagation::Continue
                    }
                    RoutedEvent::PointerLeave => {
                        let mut cur = hover_rc.borrow_mut();
                        if cur.is_some() {
                            *cur = None;
                            dirty_rc.set(true);
                        }
                        Propagation::Continue
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    } => Propagation::Continue,
                    _ => Propagation::Continue,
                }
            });

        let metrics_grid = mount_box_plain(ctx, root, col_w(sp.xs.0).flex_shrink(0.0));
        let mut cells = Vec::with_capacity(10);
        for _ in 0..5 {
            let pair_row = mount_box_plain(ctx, metrics_grid, row_w(sp.xs.0));
            for _ in 0..2 {
                let cell_box = ctx.mount_box(
                    pair_row,
                    col_g(2.0)
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_width(px(0.0))
                        .padding(LogicalEdges::xy(sp.xs, px(4.0))),
                    bg_vis(p.section_card, theme_radius(ctx)).with_border(px(1.0), p.divider),
                );
                let label = mount_text_role(ctx, cell_box, "", TextRole::Meta, p.text_muted);
                let value = mount_tabular_text(
                    ctx,
                    cell_box,
                    "--",
                    TextRole::Numeric,
                    p.text_primary,
                    TextAlign::Start,
                    ls().width_percent(1.0),
                );
                cells.push(MetricCell {
                    label,
                    value,
                    last_label: SmolStr::new_static(""),
                    last_value: SmolStr::new_static("--"),
                });
            }
        }

        Self {
            title_label,
            code_badge,
            asset_badge,
            prev_btn,
            next_btn,
            pin_btn,
            compare_btn,
            copy_btn,
            close_btn,
            session_badge,
            countdown_label,
            calendar_note_label,
            price_label,
            change_label,
            updated_label,
            chart_title,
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
            tooltip_value,
            tooltip_visible: false,
            last_tooltip_title: SmolStr::new_static(""),
            last_tooltip_value: SmolStr::new_static(""),
            last_tooltip_color: p.text_primary,
            last_tooltip_pos: (f32::NAN, f32::NAN),
            no_intraday_label,
            no_intraday_visible: false,
            cells,
            chart_geom: InspectorChartGeom::new(),
            hovered_target,
            hover_dirty,
            last_plot_w: 0.0,
            topic_slot,
            last_rendered_idx: None,
            last_topic: None,
            last_version: 0,
            last_scheme: None,
            last_pinned: None,
            last_compared: None,
            last_title: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_asset: SmolStr::new_static(""),
            last_sess: SmolStr::new_static(""),
            last_sess_tone: None,
            last_countdown: SmolStr::new_static(""),
            last_cal_note: SmolStr::new_static(""),
            last_price: SmolStr::new_static(""),
            last_change: SmolStr::new_static(""),
            last_updated: SmolStr::new_static(""),
            last_chart_title: SmolStr::new_static(""),
            last_no_intraday: SmolStr::new_static(""),
            last_compare_lbl: SmolStr::new_static(""),
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        locale: Locale,
        engine: &MarketIndicesEngine,
        config: &MarketIndicesConfig,
        id: UniverseId,
        offset: UtcOffset,
        force_styles: bool,
    ) {
        let topic = engine.topic(id);
        let ver = engine.item_version(id);
        let scheme = theme.config.market_scheme;
        let topic_changed = self.last_topic.as_ref() != Some(topic);
        let version_changed = self.last_version != ver;
        let scheme_changed = self.last_scheme != Some(scheme);

        if topic_changed {
            self.last_topic = Some(topic.clone());
            *self.topic_slot.borrow_mut() = Some(topic.clone());
            self.chart_geom.invalidate();
            self.last_rendered_idx = None;
            *self.hovered_target.borrow_mut() = None;
            self.clear_crosshair(window);
        }

        let p = theme.palette;
        let ac = engine.asset_class(id);
        let dec = engine.price_decimals(id);
        let quote = engine.quote(id);
        let sess = engine.session(id);
        let is_overflow = engine.quota_status(id) == QuotaStatus::QuotaOverflow;
        let is_pinned = engine.is_pinned(id);
        let is_compared = config.compare_topics.contains(topic);
        let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

        if force_styles || self.last_pinned != Some(is_pinned) {
            self.last_pinned = Some(is_pinned);
            let _ = self.pin_btn.set_active(window, is_pinned, theme);
        }
        let cmp_lbl = if is_compared {
            tr.text("widget.market_indices.context.remove_compare")
        } else if config.compare_topics.len() >= MAX_COMPARE_SERIES {
            let max_s = MAX_COMPARE_SERIES;
            SmolStr::from(format!(
                "{} ({max_s}/{max_s})",
                tr.text("widget.market_indices.compare")
            ))
        } else {
            tr.text("widget.market_indices.context.add_compare")
        };
        if force_styles
            || self.last_compared != Some(is_compared)
            || self.last_compare_lbl != cmp_lbl
        {
            self.last_compared = Some(is_compared);
            self.last_compare_lbl = cmp_lbl.clone();
            let _ = self.compare_btn.set_label(window, cmp_lbl);
            let _ = self.compare_btn.set_active(window, is_compared, theme);
        }
        if force_styles {
            window.set_tooltip(
                self.prev_btn.root(),
                Some(tr.text("widget.market_indices.inspector.prev_index")),
            );
            window.set_tooltip(
                self.next_btn.root(),
                Some(tr.text("widget.market_indices.inspector.next_index")),
            );
            window.set_tooltip(
                self.copy_btn.root(),
                Some(tr.text("widget.market_indices.context.copy_summary")),
            );
            window.set_tooltip(
                self.close_btn.root(),
                Some(tr.text("widget.market_indices.inspector.close")),
            );
        }

        let title_txt = SmolStr::new(engine.name(id).get(locale));
        set_text_if_changed(window, self.title_label, &mut self.last_title, title_txt);
        let code_txt = SmolStr::new(topic.code());
        if force_styles || self.last_code != code_txt {
            self.last_code = code_txt.clone();
            self.code_badge
                .set_content(window, code_txt, BadgeTone::Neutral, theme);
        }
        let asset_txt = tr.text(asset_class_key(ac));
        if force_styles || self.last_asset != asset_txt {
            self.last_asset = asset_txt.clone();
            self.asset_badge
                .set_content(window, asset_txt, BadgeTone::Accent, theme);
        }

        let sess_txt = format_session_badge(sess, tr);
        let sess_tone = session_badge_tone(sess);
        if force_styles || self.last_sess != sess_txt || self.last_sess_tone != Some(sess_tone) {
            self.last_sess = sess_txt.clone();
            self.last_sess_tone = Some(sess_tone);
            self.session_badge
                .set_content(window, sess_txt, sess_tone, theme);
        }

        self.sync_countdown_paint_only(window, tr, sess);

        let cal_note = if !sess.has_calendar {
            tr.text("widget.market_indices.calendar_offline")
        } else if let Some(ov) = sess.override_kind {
            tr.text(session_override_key(ov))
        } else {
            SmolStr::new_static("")
        };
        set_text_if_changed(
            window,
            self.calendar_note_label,
            &mut self.last_cal_note,
            cal_note,
        );

        if force_styles || topic_changed || version_changed || scheme_changed {
            self.last_version = ver;
            self.last_scheme = Some(scheme);

            let (price_txt, change_txt, upd_txt) = if is_overflow {
                (
                    tr.text("widget.market_indices.quota_overflow_badge"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                )
            } else if let Some(q) = quote {
                let p_str = format_price(q.last_price, ac, dec);
                let d_str = format_signed_change(q, ac, dec);
                let pct_str = format_percent(q.change_percent());
                (
                    p_str,
                    format_smolstr!("{d_str} ({pct_str})"),
                    format_clock_hhmmss(q.timestamp, offset),
                )
            } else {
                (
                    tr.text("widget.market_indices.loading_quote"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                )
            };

            set_text_if_changed(window, self.price_label, &mut self.last_price, price_txt);
            set_text_if_changed(window, self.change_label, &mut self.last_change, change_txt);
            set_text_if_changed(window, self.updated_label, &mut self.last_updated, upd_txt);
            window.set_text_color(self.change_label, direction_text_color(dir, theme));

            let cell_specs: [(&str, SmolStr); 10] = if let Some(q) = quote {
                [
                    (
                        "widget.market_indices.inspector.cell_last",
                        format_price(q.last_price, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_change",
                        format_signed_change(q, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_change_pct",
                        format_percent(q.change_percent()),
                    ),
                    (
                        "widget.market_indices.inspector.cell_open",
                        format_price(q.open_price, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_prev_close",
                        format_price(q.prev_close_price, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_open_gap",
                        format_open_gap(q, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_high",
                        format_price(q.high_price, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_low",
                        format_price(q.low_price, ac, dec),
                    ),
                    (
                        "widget.market_indices.inspector.cell_amplitude",
                        format_amplitude(q, ac),
                    ),
                    (
                        "widget.market_indices.inspector.cell_range_pos",
                        format_range_position(q),
                    ),
                ]
            } else {
                [
                    (
                        "widget.market_indices.inspector.cell_last",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_change",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_change_pct",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_open",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_prev_close",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_open_gap",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_high",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_low",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_amplitude",
                        SmolStr::new_static("--"),
                    ),
                    (
                        "widget.market_indices.inspector.cell_range_pos",
                        SmolStr::new_static("--"),
                    ),
                ]
            };

            for (cell, (key, val)) in self.cells.iter_mut().zip(cell_specs) {
                let lbl = tr.text(key);
                set_text_if_changed(window, cell.label, &mut cell.last_label, lbl);
                set_text_if_changed(window, cell.value, &mut cell.last_value, val);
                if force_styles {
                    window.set_text_color(cell.label, p.text_muted);
                    window.set_text_color(cell.value, p.text_primary);
                }
            }
        }

        let ct = tr.text("widget.market_indices.inspector.intraday_chart");
        set_text_if_changed(window, self.chart_title, &mut self.last_chart_title, ct);

        let plot_geom = window.node_geometry(self.plot_box).map(|g| g.world_rect);
        let plot_w = plot_geom.map_or(260.0, |r| r.size.width.0).max(60.0);
        let plot_h = plot_geom
            .map_or(INTRA_CHART_H, |r| r.size.height.0)
            .max(60.0);
        if let Some(wr) = plot_geom {
            self.last_plot_w = wr.size.width.0;
        }

        let intraday = engine.intraday(id);
        let rebuilt = self
            .chart_geom
            .rebuild_if_needed(intraday, quote, ac, dec, offset, plot_w, plot_h, theme);
        if rebuilt {
            bump_inspector_base_rebuild();
            if let Some(content) = self.chart_geom.take_base_content() {
                window.set_chart(self.base_chart_node, content);
            }
            self.sync_axes(window, theme);
            self.last_rendered_idx = None;
        }

        let show_no_intra = intraday.is_empty();
        if self.no_intraday_visible != show_no_intra {
            self.no_intraday_visible = show_no_intra;
            let _ = window.set_layout_style(
                self.no_intraday_label,
                if show_no_intra {
                    ls().absolute().inset_xy(px(12.0), px(INTRA_CHART_H * 0.44))
                } else {
                    ls().display_none()
                },
            );
        }
        let no_intra = if show_no_intra {
            tr.text("widget.market_indices.inspector.no_intraday")
        } else {
            SmolStr::new_static("")
        };
        set_text_if_changed(
            window,
            self.no_intraday_label,
            &mut self.last_no_intraday,
            no_intra,
        );

        if force_styles {
            let _ = window.set_visual_style(
                self.plot_box,
                VisualStyle::default()
                    .with_radius(theme.radius.base)
                    .with_border(px(1.0), p.divider),
            );
            let _ = window.set_visual_style(
                self.tooltip_card,
                theme.surface_visual(SurfaceRole::GlassPanel),
            );
            window.set_text_color(self.tooltip_title, p.text_muted);
            self.last_rendered_idx = None;
            window.set_text_color(self.title_label, p.text_primary);
            window.set_text_color(self.price_label, p.text_primary);
            window.set_text_color(self.updated_label, p.text_muted);
            window.set_text_color(self.countdown_label, p.text_secondary);
            window.set_text_color(self.calendar_note_label, p.text_muted);
            window.set_text_color(self.chart_title, p.text_secondary);
            window.set_text_color(self.no_intraday_label, p.text_muted);
        }

        self.sync_crosshair(window, theme, dir, ac, dec, offset);
    }

    fn sync_countdown_paint_only(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        sess: &crate::model::ResolvedSessionState,
    ) {
        let cd_txt = match (sess.next_status, sess.seconds_until_next) {
            (Some(next), Some(secs)) => session_next_countdown_text(next, secs, tr),
            _ => SmolStr::new_static(""),
        };
        set_text_if_changed(
            window,
            self.countdown_label,
            &mut self.last_countdown,
            cd_txt,
        );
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
        for (i, &node) in self.x_tick_nodes.iter().enumerate() {
            if let Some((x, txt)) = self.chart_geom.x_ticks.get(i) {
                let pos_x = (*x - 16.0).max(0.0);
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

    fn clear_crosshair(&mut self, window: &mut Window) {
        if self.tooltip_visible {
            self.tooltip_visible = false;
            window.set_chart(self.overlay_chart_node, ChartContent::default());
            window.set_motion_scalar(self.tooltip_card, PropertyKind::Opacity, 0.0);
        }
    }

    fn sync_crosshair(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        direction: MarketIndexDirection,
        asset_class: MarketIndexAssetClass,
        price_decimals: u8,
        offset: UtcOffset,
    ) {
        let target = *self.hovered_target.borrow();
        let resolved_idx = target.and_then(|t| {
            if self.chart_geom.points.is_empty() {
                return None;
            }
            match t {
                InspectorHoverTarget::Index(idx) => {
                    (idx < self.chart_geom.points.len()).then_some(idx)
                }
                InspectorHoverTarget::Frac(frac) => {
                    let local_x =
                        self.chart_geom.plot.x + frac.clamp(0.0, 1.0) * self.chart_geom.plot.width;
                    self.chart_geom
                        .hit_test(local_x, self.chart_geom.height * 0.5)
                }
            }
        });
        if resolved_idx == self.last_rendered_idx {
            return;
        }
        self.last_rendered_idx = resolved_idx;
        let Some(idx) = resolved_idx else {
            self.clear_crosshair(window);
            return;
        };
        let Some(pt) = self.chart_geom.points.get(idx).copied() else {
            self.clear_crosshair(window);
            return;
        };
        let overlay = self
            .chart_geom
            .build_crosshair_overlay(idx, direction, theme);
        window.set_chart(self.overlay_chart_node, overlay);

        let col = direction_color(direction, theme.palette.chart_series[0], theme);
        let time_label = format_clock_hhmmss(pt.timestamp, offset);
        let price_label = format_price(pt.price, asset_class, price_decimals);
        set_text_if_changed(
            window,
            self.tooltip_title,
            &mut self.last_tooltip_title,
            time_label,
        );
        set_text_if_changed(
            window,
            self.tooltip_value,
            &mut self.last_tooltip_value,
            price_label,
        );
        if self.last_tooltip_color != col {
            self.last_tooltip_color = col;
            window.set_text_color(self.tooltip_value, col);
        }

        let tip_w = 186.0_f32;
        let tip_h = 44.0_f32;
        let container_w = self.chart_geom.width;
        let container_h = self.chart_geom.height;
        let x = if pt.x + 12.0 + tip_w <= container_w - 6.0 {
            pt.x + 12.0
        } else {
            (pt.x - 12.0 - tip_w).max(6.0)
        };
        let max_y = (container_h - tip_h - 6.0).max(6.0);
        let y = clamp_f32(pt.y, 6.0, max_y);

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
}

fn theme_radius(ctx: &UiContext<'_>) -> ui::math::LogicalPx {
    ctx.theme.radius.base
}
