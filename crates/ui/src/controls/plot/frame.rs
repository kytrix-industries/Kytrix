use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;

use crate::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    canvas::CanvasContent,
    context::UiContext,
    controls::{
        floating_notice::{FloatingNotice, FloatingNoticeAnchor, FloatingNoticeHandle},
        plot::{scale::PlotRect, viewport::PlotViewport},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    },
    event::{Modifiers, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    internal::layout_helpers::{bg_vis, fill_col, ls},
    math::{LogicalPoint, clamp_f32, clamp_f64, px},
    style::{Cursor, VisualStyle},
    text::shaper::{TextAlign, TextWrap},
    theme::{TextRole, Theme},
    tree::NodeId,
};

const Y_TICK_HEIGHT_PX: f32 = 15.0;
const X_TICK_WIDTH_PX: f32 = 76.0;
const X_TICK_HEIGHT_PX: f32 = 16.0;

pub type ViewportCallback = Rc<RefCell<dyn FnMut(PlotViewport)>>;
pub type PointerMoveCallback = Rc<RefCell<dyn FnMut(LogicalPoint, PlotRect, Modifiers)>>;
pub type PointerLeaveCallback = Rc<RefCell<dyn FnMut()>>;
pub type BackToLatestCallback = Rc<RefCell<dyn FnMut()>>;

pub struct PlotFrameConfig {
    pub left_axis_width: Option<f32>,
    pub right_axis_width: Option<f32>,
    pub x_axis_height: f32,
    pub show_grid: bool,
    pub dashed_grid: bool,
    pub max_y_ticks: usize,
    pub max_x_ticks: usize,
    pub enable_zoom_pan: bool,
    pub show_back_to_latest: bool,
    pub back_to_latest_label: SmolStr,
    pub a11y_label: SmolStr,
    pub on_viewport_change: Option<ViewportCallback>,
    pub on_pointer_move: Option<PointerMoveCallback>,
    pub on_pointer_leave: Option<PointerLeaveCallback>,
    pub on_back_to_latest: Option<BackToLatestCallback>,
}

impl PlotFrameConfig {
    pub fn new(a11y_label: impl Into<SmolStr>) -> Self {
        Self {
            left_axis_width: None,
            right_axis_width: Some(54.0),
            x_axis_height: 22.0,
            show_grid: true,
            dashed_grid: true,
            max_y_ticks: 8,
            max_x_ticks: 10,
            enable_zoom_pan: true,
            show_back_to_latest: true,
            back_to_latest_label: SmolStr::new_static("Latest"),
            a11y_label: a11y_label.into(),
            on_viewport_change: None,
            on_pointer_move: None,
            on_pointer_leave: None,
            on_back_to_latest: None,
        }
    }

    pub const fn left_axis_width(mut self, width: Option<f32>) -> Self {
        self.left_axis_width = width;
        self
    }

    pub const fn right_axis_width(mut self, width: Option<f32>) -> Self {
        self.right_axis_width = width;
        self
    }

    pub const fn x_axis_height(mut self, height: f32) -> Self {
        self.x_axis_height = height;
        self
    }

    pub const fn show_grid(mut self, show: bool) -> Self {
        self.show_grid = show;
        self
    }

    pub const fn dashed_grid(mut self, dashed: bool) -> Self {
        self.dashed_grid = dashed;
        self
    }

    pub const fn max_y_ticks(mut self, count: usize) -> Self {
        self.max_y_ticks = count;
        self
    }

    pub const fn max_x_ticks(mut self, count: usize) -> Self {
        self.max_x_ticks = count;
        self
    }

    pub const fn enable_zoom_pan(mut self, enabled: bool) -> Self {
        self.enable_zoom_pan = enabled;
        self
    }

    pub const fn show_back_to_latest(mut self, show: bool) -> Self {
        self.show_back_to_latest = show;
        self
    }

    pub fn back_to_latest_label(mut self, label: impl Into<SmolStr>) -> Self {
        self.back_to_latest_label = label.into();
        self
    }

    pub fn on_viewport_change(mut self, cb: impl FnMut(PlotViewport) + 'static) -> Self {
        self.on_viewport_change = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_pointer_move(
        mut self,
        cb: impl FnMut(LogicalPoint, PlotRect, Modifiers) + 'static,
    ) -> Self {
        self.on_pointer_move = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_pointer_leave(mut self, cb: impl FnMut() + 'static) -> Self {
        self.on_pointer_leave = Some(Rc::new(RefCell::new(cb)));
        self
    }

    pub fn on_back_to_latest(mut self, cb: impl FnMut() + 'static) -> Self {
        self.on_back_to_latest = Some(Rc::new(RefCell::new(cb)));
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PlotAxisTick<'a> {
    pub pos_px: f32,
    pub label: &'a str,
}

#[derive(Clone, Debug, Default)]
pub struct PlotFrameSync<'a> {
    pub base_canvas: Option<CanvasContent>,
    pub hover_canvas: Option<CanvasContent>,
    pub left_ticks: &'a [PlotAxisTick<'a>],
    pub right_ticks: &'a [PlotAxisTick<'a>],
    pub x_ticks: &'a [PlotAxisTick<'a>],
    pub show_back_to_latest: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlotFrameStats {
    pub base_canvas_rebuilds: u64,
    pub hover_canvas_rebuilds: u64,
    pub tick_text_updates: u64,
}

struct AxisTickSlot {
    text: RetainedTextHandle,
    visible: bool,
    last_pos: f32,
}

impl AxisTickSlot {
    fn mount_y(ctx: &mut UiContext<'_>, parent: NodeId, axis_w: f32, align: TextAlign) -> Self {
        let p = ctx.theme.palette;
        let box_w = (axis_w - 6.0).max(16.0);
        let x_off = if align == TextAlign::End { 2.0 } else { 4.0 };
        let text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(align)
        .wrap(TextWrap::NoWrap)
        .tabular(true)
        .layout(
            ls().absolute()
                .inset_xy(px(x_off), px(0.0))
                .size(px(box_w), px(Y_TICK_HEIGHT_PX)),
        )
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, parent, "");
        let _ = ctx.window.set_node_opacity_paint_only(text.node(), 0.0);
        Self {
            text,
            visible: false,
            last_pos: f32::NAN,
        }
    }

    fn mount_x(ctx: &mut UiContext<'_>, parent: NodeId) -> Self {
        let p = ctx.theme.palette;
        let text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .align(TextAlign::Center)
        .wrap(TextWrap::NoWrap)
        .tabular(true)
        .layout(
            ls().absolute()
                .inset_xy(px(0.0), px(3.0))
                .size(px(X_TICK_WIDTH_PX), px(X_TICK_HEIGHT_PX)),
        )
        .pointer_transparent(true)
        .a11y_hidden(true)
        .mount(ctx, parent, "");
        let _ = ctx.window.set_node_opacity_paint_only(text.node(), 0.0);
        Self {
            text,
            visible: false,
            last_pos: f32::NAN,
        }
    }

    fn sync_y(&mut self, window: &mut Window, tick: Option<PlotAxisTick<'_>>, max_h: f32) -> bool {
        let Some(t) = tick.filter(|t| t.pos_px.is_finite()) else {
            if self.visible {
                self.visible = false;
                let _ = window.set_node_opacity_paint_only(self.text.node(), 0.0);
            }
            return false;
        };
        let hi = (max_h - Y_TICK_HEIGHT_PX).max(0.0);
        let y = clamp_f32(t.pos_px - Y_TICK_HEIGHT_PX * 0.5, 0.0, hi);
        if !self.visible || (self.last_pos - y).abs() > 0.05 {
            self.last_pos = y;
            window.set_motion_scalar(self.text.node(), PropertyKind::TranslateY, y);
        }
        if !self.visible {
            self.visible = true;
            let _ = window.set_node_opacity_paint_only(self.text.node(), 1.0);
        }
        self.text.set_text(window, t.label) != RetainedTextUpdate::Unchanged
    }

    fn sync_x(&mut self, window: &mut Window, tick: Option<PlotAxisTick<'_>>, max_w: f32) -> bool {
        let Some(t) = tick.filter(|t| t.pos_px.is_finite()) else {
            if self.visible {
                self.visible = false;
                let _ = window.set_node_opacity_paint_only(self.text.node(), 0.0);
            }
            return false;
        };
        let hi = (max_w - X_TICK_WIDTH_PX).max(0.0);
        let x = clamp_f32(t.pos_px - X_TICK_WIDTH_PX * 0.5, 0.0, hi);
        if !self.visible || (self.last_pos - x).abs() > 0.05 {
            self.last_pos = x;
            window.set_motion_scalar(self.text.node(), PropertyKind::TranslateX, x);
        }
        if !self.visible {
            self.visible = true;
            let _ = window.set_node_opacity_paint_only(self.text.node(), 1.0);
        }
        self.text.set_text(window, t.label) != RetainedTextUpdate::Unchanged
    }
}

pub struct PlotFrame;

pub struct PlotFrameHandle {
    root: NodeId,
    plot_host: NodeId,
    base_canvas_node: NodeId,
    hover_canvas_node: NodeId,
    left_axis_node: Option<NodeId>,
    right_axis_node: Option<NodeId>,
    x_axis_node: Option<NodeId>,
    dividers: Vec<NodeId>,
    left_ticks: Vec<AxisTickSlot>,
    right_ticks: Vec<AxisTickSlot>,
    x_ticks: Vec<AxisTickSlot>,
    back_to_latest: Option<FloatingNoticeHandle>,
    viewport: Rc<Cell<PlotViewport>>,
    hover_non_empty: bool,
    stats: PlotFrameStats,
}

impl PlotFrame {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: PlotFrameConfig,
    ) -> PlotFrameHandle {
        let p = ctx.theme.palette;
        let root = ctx.mount_box_plain(parent, fill_col().relative());
        let main_row = ctx.mount_box_plain(
            root,
            ls().row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );

        let mut dividers = Vec::with_capacity(3);
        let max_y = config.max_y_ticks.clamp(1, 24);
        let max_x = config.max_x_ticks.clamp(1, 24);

        let left_w = config.left_axis_width.filter(|w| w.is_finite() && *w > 0.0);
        let (left_axis_node, left_ticks) = match left_w {
            Some(w) => {
                let col = ctx.mount_box_plain(
                    main_row,
                    ls().width(px(w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .relative()
                        .overflow_hidden(),
                );
                let ticks = (0..max_y)
                    .map(|_| AxisTickSlot::mount_y(ctx, col, w, TextAlign::End))
                    .collect();
                let div = ctx.mount_box(
                    main_row,
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
                    bg_vis(p.divider, px(0.0)),
                );
                dividers.push(div);
                (Some(col), ticks)
            }
            None => (None, Vec::new()),
        };

        let plot_host = ctx.mount_box(
            main_row,
            ls().column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_host, Cursor::Crosshair);
        ctx.set_a11y(plot_host, accesskit::Role::Canvas, config.a11y_label, None);

        let base_canvas_node =
            ctx.mount_canvas_internal(plot_host, CanvasContent::new(), ls().fill());
        ctx.set_local_layer(base_canvas_node, LocalLayer::Base);
        ctx.set_pointer_transparent(base_canvas_node);

        let hover_canvas_node = ctx.mount_canvas_internal(
            plot_host,
            CanvasContent::new(),
            ls().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(hover_canvas_node, LocalLayer::Overlay);
        ctx.set_pointer_transparent(hover_canvas_node);

        let viewport = Rc::new(Cell::new(PlotViewport::default()));
        let back_to_latest = if config.show_back_to_latest {
            let vp_cb = Rc::clone(&viewport);
            let on_vp = config.on_viewport_change.clone();
            let on_back = config.on_back_to_latest.clone();
            let notice = FloatingNotice::new(config.back_to_latest_label)
                .anchor(FloatingNoticeAnchor::BottomRight)
                .margin(px(8.0))
                .visible(false)
                .mount_with(ctx, plot_host, move || {
                    let mut vp = vp_cb.get();
                    if vp.reset() {
                        vp_cb.set(vp);
                        if let Some(cb) = &on_vp {
                            (cb.borrow_mut())(vp);
                        }
                    }
                    if let Some(cb) = &on_back {
                        (cb.borrow_mut())();
                    }
                });
            Some(notice)
        } else {
            None
        };

        let right_w = config
            .right_axis_width
            .filter(|w| w.is_finite() && *w > 0.0);
        let (right_axis_node, right_ticks) = match right_w {
            Some(w) => {
                let div = ctx.mount_box(
                    main_row,
                    ls().width(px(1.0)).height_percent(1.0).flex_shrink(0.0),
                    bg_vis(p.divider, px(0.0)),
                );
                dividers.push(div);
                let col = ctx.mount_box_plain(
                    main_row,
                    ls().width(px(w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .relative()
                        .overflow_hidden(),
                );
                let ticks = (0..max_y)
                    .map(|_| AxisTickSlot::mount_y(ctx, col, w, TextAlign::Start))
                    .collect();
                (Some(col), ticks)
            }
            None => (None, Vec::new()),
        };

        let x_h = if config.x_axis_height.is_finite() && config.x_axis_height > 0.0 {
            Some(config.x_axis_height)
        } else {
            None
        };
        let (x_axis_node, x_ticks) = match x_h {
            Some(h) => {
                let x_div = ctx.mount_box(
                    root,
                    ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
                    bg_vis(p.divider, px(0.0)),
                );
                dividers.push(x_div);
                let bottom_row = ctx.mount_box_plain(
                    root,
                    ls().row()
                        .width_percent(1.0)
                        .height(px(h))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                if let Some(lw) = left_w {
                    let _ = ctx.mount_box_plain(
                        bottom_row,
                        ls().width(px(lw + 1.0))
                            .height_percent(1.0)
                            .flex_shrink(0.0),
                    );
                }
                let x_node = ctx.mount_box_plain(
                    bottom_row,
                    ls().flex_grow(1.0)
                        .height_percent(1.0)
                        .min_width(px(0.0))
                        .relative()
                        .overflow_hidden(),
                );
                let ticks = (0..max_x)
                    .map(|_| AxisTickSlot::mount_x(ctx, x_node))
                    .collect();
                if let Some(rw) = right_w {
                    let _ = ctx.mount_box_plain(
                        bottom_row,
                        ls().width(px(rw + 1.0))
                            .height_percent(1.0)
                            .flex_shrink(0.0),
                    );
                }
                (Some(x_node), ticks)
            }
            None => (None, Vec::new()),
        };

        let dragging = Rc::new(Cell::new(false));
        let last_drag_x = Rc::new(Cell::new(0.0f32));
        let vp_ev = Rc::clone(&viewport);
        let enable_zp = config.enable_zoom_pan;
        let on_vp_ev = config.on_viewport_change;
        let on_move_ev = config.on_pointer_move;
        let on_leave_ev = config.on_pointer_leave;

        ctx.window
            .on_event(plot_host, EventPhase::Target, move |ev, win| {
                let rect = win.node_screen_rect(plot_host);
                let plot_rect = PlotRect::new(0.0, 0.0, rect.size.width.0, rect.size.height.0);
                match ev.event {
                    RoutedEvent::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        ..
                    } => {
                        if enable_zp {
                            dragging.set(true);
                            last_drag_x.set(position.x.0);
                            win.capture_pointer_with_cursor(plot_host, Cursor::Grabbing);
                            return Propagation::Stop;
                        }
                    }
                    RoutedEvent::PointerMove {
                        position,
                        modifiers,
                    } => {
                        if dragging.get() && enable_zp {
                            let dx = position.x.0 - last_drag_x.replace(position.x.0);
                            let mut vp = vp_ev.get();
                            if vp.pan_px(dx, plot_rect.width) {
                                vp_ev.set(vp);
                                if let Some(cb) = &on_vp_ev {
                                    (cb.borrow_mut())(vp);
                                }
                            }
                        }
                        if let Some(cb) = &on_move_ev {
                            let local = LogicalPoint::new(
                                px(position.x.0 - rect.origin.x.0),
                                px(position.y.0 - rect.origin.y.0),
                            );
                            (cb.borrow_mut())(local, plot_rect, modifiers);
                        }
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        ..
                    }
                    | RoutedEvent::PointerCancel => {
                        if dragging.replace(false) {
                            win.release_pointer(plot_host);
                            return Propagation::Stop;
                        }
                    }
                    RoutedEvent::PointerLeave => {
                        if let Some(cb) = &on_leave_ev {
                            (cb.borrow_mut())();
                        }
                    }
                    RoutedEvent::Scroll {
                        position,
                        delta_x,
                        delta_y,
                        ..
                    } if enable_zp && plot_rect.width.is_finite() && plot_rect.width > 0.0 => {
                        let mut vp = vp_ev.get();
                        let changed = if delta_y.abs() >= delta_x.abs() && delta_y.abs() > 1e-4 {
                            let anchor = clamp_f64(
                                f64::from(position.x.0 - rect.origin.x.0)
                                    / f64::from(plot_rect.width),
                                0.0,
                                1.0,
                            );
                            let factor = clamp_f64(1.0 + f64::from(delta_y) * 0.002, 0.5, 2.0);
                            vp.zoom_at(anchor, factor, 0.0)
                        } else if delta_x.abs() > 1e-4 {
                            vp.pan_px(-delta_x, plot_rect.width)
                        } else {
                            false
                        };
                        if changed {
                            vp_ev.set(vp);
                            if let Some(cb) = &on_vp_ev {
                                (cb.borrow_mut())(vp);
                            }
                            return Propagation::Stop;
                        }
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        PlotFrameHandle {
            root,
            plot_host,
            base_canvas_node,
            hover_canvas_node,
            left_axis_node,
            right_axis_node,
            x_axis_node,
            dividers,
            left_ticks,
            right_ticks,
            x_ticks,
            back_to_latest,
            viewport,
            hover_non_empty: false,
            stats: PlotFrameStats::default(),
        }
    }
}

impl PlotFrameHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn plot_host(&self) -> NodeId {
        self.plot_host
    }

    pub const fn base_canvas_node(&self) -> NodeId {
        self.base_canvas_node
    }

    pub const fn hover_canvas_node(&self) -> NodeId {
        self.hover_canvas_node
    }

    pub const fn left_axis_node(&self) -> Option<NodeId> {
        self.left_axis_node
    }

    pub const fn right_axis_node(&self) -> Option<NodeId> {
        self.right_axis_node
    }

    pub const fn x_axis_node(&self) -> Option<NodeId> {
        self.x_axis_node
    }

    pub fn plot_rect(&self, window: &Window) -> PlotRect {
        window.node_geometry(self.plot_host).map_or_else(
            || PlotRect::new(0.0, 0.0, 0.0, 0.0),
            |g| {
                PlotRect::new(
                    0.0,
                    0.0,
                    g.local_rect.size.width.0,
                    g.local_rect.size.height.0,
                )
            },
        )
    }

    pub fn viewport(&self) -> PlotViewport {
        self.viewport.get()
    }

    pub fn set_viewport(&mut self, window: &mut Window, vp: PlotViewport) {
        self.viewport.set(vp);
        if let Some(notice) = &mut self.back_to_latest {
            let _ = notice.set_visible(window, !vp.is_at_latest());
        }
    }

    pub fn sync_data(&mut self, window: &mut Window, sync: PlotFrameSync<'_>) {
        if !window.is_alive(self.root) {
            return;
        }
        if let Some(base) = sync.base_canvas {
            window.set_canvas_internal(self.base_canvas_node, base);
            self.stats.base_canvas_rebuilds += 1;
        }
        if let Some(hover) = sync.hover_canvas {
            window.set_canvas_internal(self.hover_canvas_node, hover);
            self.hover_non_empty = true;
            self.stats.hover_canvas_rebuilds += 1;
        }
        let rect = self.plot_rect(window);
        let max_h = if rect.height.is_finite() && rect.height > 0.0 {
            rect.height
        } else {
            200.0
        };
        let max_w = if rect.width.is_finite() && rect.width > 0.0 {
            rect.width
        } else {
            400.0
        };
        for (idx, slot) in self.left_ticks.iter_mut().enumerate() {
            if slot.sync_y(window, sync.left_ticks.get(idx).copied(), max_h) {
                self.stats.tick_text_updates += 1;
            }
        }
        for (idx, slot) in self.right_ticks.iter_mut().enumerate() {
            if slot.sync_y(window, sync.right_ticks.get(idx).copied(), max_h) {
                self.stats.tick_text_updates += 1;
            }
        }
        for (idx, slot) in self.x_ticks.iter_mut().enumerate() {
            if slot.sync_x(window, sync.x_ticks.get(idx).copied(), max_w) {
                self.stats.tick_text_updates += 1;
            }
        }
        if let Some(notice) = &mut self.back_to_latest {
            let _ = notice.set_visible(window, sync.show_back_to_latest);
        }
    }

    pub fn set_base_canvas(&mut self, window: &mut Window, content: CanvasContent) {
        if window.is_alive(self.base_canvas_node) {
            window.set_canvas_internal(self.base_canvas_node, content);
            self.stats.base_canvas_rebuilds += 1;
        }
    }

    pub fn update_base_canvas_in_place<R>(
        &mut self,
        window: &mut Window,
        f: impl FnOnce(&mut CanvasContent) -> R,
    ) -> Option<R> {
        if !window.is_alive(self.base_canvas_node) {
            return None;
        }
        let mut res = None;
        window.update_canvas_in_place(self.base_canvas_node, |c| {
            res = Some(f(c));
        });
        self.stats.base_canvas_rebuilds += 1;
        res
    }

    pub fn set_hover_canvas(&mut self, window: &mut Window, content: CanvasContent) {
        if window.is_alive(self.hover_canvas_node) {
            let empty = content.layers.is_empty();
            window.set_canvas_internal(self.hover_canvas_node, content);
            self.hover_non_empty = !empty;
            self.stats.hover_canvas_rebuilds += 1;
        }
    }

    pub fn update_hover_canvas_in_place<R>(
        &mut self,
        window: &mut Window,
        f: impl FnOnce(&mut CanvasContent) -> R,
    ) -> Option<R> {
        if !window.is_alive(self.hover_canvas_node) {
            return None;
        }
        let mut res = None;
        let mut non_empty = false;
        window.update_canvas_in_place(self.hover_canvas_node, |c| {
            res = Some(f(c));
            non_empty = !c.layers.is_empty();
        });
        self.hover_non_empty = non_empty;
        self.stats.hover_canvas_rebuilds += 1;
        res
    }

    pub fn clear_base_canvas(&mut self, window: &mut Window) {
        if window.is_alive(self.base_canvas_node) {
            window.set_canvas_internal(self.base_canvas_node, CanvasContent::new());
        }
    }

    pub fn clear_hover_canvas(&mut self, window: &mut Window) {
        if self.hover_non_empty && window.is_alive(self.hover_canvas_node) {
            window.set_canvas_internal(self.hover_canvas_node, CanvasContent::new());
            self.hover_non_empty = false;
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        if !window.is_alive(self.root) {
            return;
        }
        let p = theme.palette;
        for &div in &self.dividers {
            let _ = window.set_visual_style(div, bg_vis(p.divider, px(0.0)));
        }
        for slot in self
            .left_ticks
            .iter_mut()
            .chain(self.right_ticks.iter_mut())
            .chain(self.x_ticks.iter_mut())
        {
            slot.text.sync_theme(window, theme, p.text_muted);
        }
        if let Some(notice) = &mut self.back_to_latest {
            notice.sync_theme(window, theme);
        }
    }

    pub const fn stats(&self) -> PlotFrameStats {
        self.stats
    }
}
