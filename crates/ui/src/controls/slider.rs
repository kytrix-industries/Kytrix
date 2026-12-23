use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};

use crate::{
    app::Window,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::{UiContext, bg_vis, ls, row_c},
        interactive::st_bg,
    },
    math::{LogicalPx, clamp_f32, px},
    style::{Cursor, InheritValue, InheritedPatch, NodeStateStyle, VisualStyle},
    text::shaper::{TextAlign, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

const VALUE_EPSILON: f32 = 1e-5;
const VALUE_SLOT_WIDTH_PX: f32 = 48.0;
const TRACK_MIN_WIDTH_PX: f32 = 48.0;
const SLIDER_MIN_WIDTH_PX: f32 = 96.0;
const DISABLED_OPACITY: f32 = 0.45;

fn sanitize_bounds(min: f32, max: f32) -> (f32, f32) {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max } else { lo.max(100.0) };
    if lo <= hi { (lo, hi) } else { (hi, lo) }
}

fn sanitize_step(step: f32) -> Option<f32> {
    (step.is_finite() && step > 0.0).then_some(step)
}

fn sanitize_page_step(page_step: f32, step: Option<f32>, min: f32, max: f32) -> f32 {
    if page_step.is_finite() && page_step > 0.0 {
        page_step
    } else if let Some(s) = step {
        (s * 10.0).min((max - min).max(s))
    } else {
        ((max - min) * 0.1).max(1.0)
    }
}

fn sanitize_value(raw: f32, min: f32, max: f32, step: Option<f32>) -> f32 {
    let (min, max) = sanitize_bounds(min, max);
    let clamped = clamp_f32(raw, min, max);
    let snapped = match step {
        Some(s) => {
            let n = ((clamped - min) / s).round();
            clamp_f32(min + n * s, min, max)
        }
        None => clamped,
    };
    if snapped == 0.0 { 0.0 } else { snapped }
}

fn value_fraction(value: f32, min: f32, max: f32) -> f32 {
    let span = max - min;
    if span <= 0.0 || !span.is_finite() {
        0.0
    } else {
        ((value - min) / span).clamp(0.0, 1.0)
    }
}

fn thumb_size_for(theme: &Theme, size: ControlSize) -> f32 {
    match size {
        ControlSize::Xs => theme.control_geom.slider_thumb_size_xs.0,
        ControlSize::Sm | ControlSize::Md => theme.control_geom.slider_thumb_size.0,
    }
}

fn build_thumb_state_style(theme: &Theme, hit_node: NodeId) -> NodeStateStyle {
    let (p, m) = (theme.palette, theme.motion);
    NodeStateStyle::default()
        .with_state_source(hit_node)
        .with_rest(st_bg(p.accent))
        .with_hover(st_bg(p.accent_hover))
        .with_pressed(st_bg(p.accent_press))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn build_hit_state_style(theme: &Theme) -> NodeStateStyle {
    let m = theme.motion;
    NodeStateStyle::default()
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn root_visual(disabled: bool) -> VisualStyle {
    if disabled {
        VisualStyle::default().with_opacity(DISABLED_OPACITY)
    } else {
        VisualStyle::default()
    }
}

fn emit_callback(cb: &Option<Rc<RefCell<dyn FnMut(f32)>>>, value: f32) {
    if let Some(f) = cb {
        (f.borrow_mut())(value);
    }
}

struct SliderRuntime {
    root: NodeId,
    hit_node: NodeId,
    track_node: NodeId,
    fill_node: NodeId,
    thumb_node: NodeId,
    value_node: Option<NodeId>,
    value_formatter: Option<Rc<dyn Fn(f32) -> SmolStr>>,
    size: ControlSize,
    min: f32,
    max: f32,
    step: Option<f32>,
    page_step: f32,
    value: f32,
    thumb_sz: f32,
    disabled: bool,
    dragging: bool,
    on_change: Option<Rc<RefCell<dyn FnMut(f32)>>>,
    on_commit: Option<Rc<RefCell<dyn FnMut(f32)>>>,
}

impl SliderRuntime {
    fn formatted_value(&self, value: f32) -> Option<SmolStr> {
        self.value_formatter.as_ref().map(|fmt| fmt(value))
    }

    fn sync_motion_rects(&self, win: &mut Window) {
        if !win.is_alive(self.track_node)
            || !win.is_alive(self.fill_node)
            || !win.is_alive(self.thumb_node)
        {
            return;
        }
        if win.node_geometry(self.track_node).is_none() {
            return;
        }
        let tr = win.node_screen_rect(self.track_node);
        let (tx, ty, tw, th) = (
            tr.origin.x.0,
            tr.origin.y.0,
            tr.size.width.0.max(0.0),
            tr.size.height.0.max(0.0),
        );
        if tw <= 0.0 || th <= 0.0 {
            return;
        }
        let frac = value_fraction(self.value, self.min, self.max);
        let thumb = self.thumb_sz.min(tw).max(1.0);
        let travel = (tw - thumb).max(0.0);
        let thumb_x = tx + frac * travel;
        let thumb_y = ty + (th - thumb) * 0.5;
        let fill_w = if frac <= 0.0 {
            0.0
        } else if frac >= 1.0 {
            tw
        } else {
            (frac * travel + thumb * 0.5).clamp(0.0, tw)
        };
        let fill_rect = if fill_w > 0.0 {
            [tx, ty, fill_w, th]
        } else {
            [0.0; 4]
        };
        win.set_motion_rect(self.fill_node, fill_rect);
        win.set_motion_rect(self.thumb_node, [thumb_x, thumb_y, thumb, thumb]);
    }

    fn sync_outputs(&self, win: &mut Window) {
        self.sync_motion_rects(win);
        let formatted = self.formatted_value(self.value);
        if let Some(vn) = self.value_node
            && win.is_alive(vn)
            && let Some(text) = &formatted
        {
            let _ = win.set_text_paint_only(vn, text.clone());
        }
        win.set_a11y_numeric(
            self.hit_node,
            Some((
                f64::from(self.value),
                f64::from(self.min),
                f64::from(self.max),
            )),
        );
        let a11y_val = formatted.or_else(|| Some(format_smolstr!("{}", self.value)));
        win.set_a11y_value(self.hit_node, a11y_val);
    }

    fn apply_value(&mut self, win: &mut Window, raw: f32) -> bool {
        let next = sanitize_value(raw, self.min, self.max, self.step);
        if (self.value - next).abs() <= VALUE_EPSILON {
            return false;
        }
        self.value = next;
        self.sync_outputs(win);
        true
    }

    fn value_from_pointer_x(&self, win: &Window, pointer_x: f32) -> f32 {
        let tr = win.node_screen_rect(self.track_node);
        let (tx, tw) = (tr.origin.x.0, tr.size.width.0.max(0.0));
        if tw <= 0.0 {
            return self.value;
        }
        let thumb = self.thumb_sz.min(tw).max(1.0);
        let travel = tw - thumb;
        let frac = if travel > 1.0 {
            ((pointer_x - (tx + thumb * 0.5)) / travel).clamp(0.0, 1.0)
        } else {
            ((pointer_x - tx) / tw).clamp(0.0, 1.0)
        };
        let raw = self.min + frac * (self.max - self.min);
        sanitize_value(raw, self.min, self.max, self.step)
    }

    fn keyboard_step(&self) -> f32 {
        self.step
            .unwrap_or_else(|| ((self.max - self.min) * 0.01).max(0.01))
    }

    fn apply_disabled(&mut self, win: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if self.disabled == disabled || !win.is_alive(self.root) {
            return false;
        }
        self.disabled = disabled;
        if disabled && self.dragging {
            self.dragging = false;
            win.release_pointer(self.hit_node);
        }
        let _ = win.set_visual_style(self.root, root_visual(disabled));
        let p = theme.palette;
        let pill = theme.radius.pill;
        let _ = win.set_visual_style(self.track_node, bg_vis(p.control_hover, pill));
        let _ = win.set_visual_style(self.fill_node, bg_vis(p.accent, pill));
        let _ = win.set_visual_style(self.thumb_node, bg_vis(p.accent, pill));
        win.set_focus_policy(
            self.hit_node,
            if disabled {
                FocusPolicy::None
            } else {
                FocusPolicy::TabStop
            },
        );
        let _ = win.merge_inherited_patch(
            self.hit_node,
            InheritedPatch {
                cursor: InheritValue::Value(if disabled {
                    Cursor::NotAllowed
                } else {
                    Cursor::Pointer
                }),
                enabled: InheritValue::Value(!disabled),
                pointer_events: InheritValue::Value(!disabled),
                ..Default::default()
            },
        );
        if disabled {
            win.set_state_style(self.hit_node, NodeStateStyle::default());
            win.set_state_style(self.thumb_node, NodeStateStyle::default());
        } else {
            win.set_state_style(self.hit_node, build_hit_state_style(theme));
            win.set_state_style(
                self.thumb_node,
                build_thumb_state_style(theme, self.hit_node),
            );
        }
        true
    }
}

#[derive(Clone)]
pub struct SliderHandle {
    root: NodeId,
    rt: Rc<RefCell<SliderRuntime>>,
}

impl SliderHandle {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn hit_node(&self) -> NodeId {
        self.rt.borrow().hit_node
    }

    pub fn track(&self) -> NodeId {
        self.rt.borrow().track_node
    }

    pub fn fill(&self) -> NodeId {
        self.rt.borrow().fill_node
    }

    pub fn thumb(&self) -> NodeId {
        self.rt.borrow().thumb_node
    }

    pub fn value(&self) -> f32 {
        self.rt.borrow().value
    }

    pub fn disabled(&self) -> bool {
        self.rt.borrow().disabled
    }

    pub fn is_dragging(&self) -> bool {
        self.rt.borrow().dragging
    }

    pub fn set_value(&mut self, window: &mut Window, value: f32, theme: &Theme) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        let mut rt = self.rt.borrow_mut();
        rt.thumb_sz = thumb_size_for(theme, rt.size);
        rt.apply_value(window, value)
    }

    pub fn set_disabled(&mut self, window: &mut Window, disabled: bool, theme: &Theme) -> bool {
        if !window.is_alive(self.root) {
            return false;
        }
        self.rt.borrow_mut().apply_disabled(window, disabled, theme)
    }
}

#[derive(Clone)]
pub struct Slider {
    min: f32,
    max: f32,
    value: f32,
    step: f32,
    page_step: f32,
    size: ControlSize,
    width: Option<LogicalPx>,
    label: Option<SmolStr>,
    value_text: Option<Rc<dyn Fn(f32) -> SmolStr>>,
    disabled: bool,
}

impl Slider {
    pub fn new(min: f32, max: f32, value: f32) -> Self {
        Self {
            min,
            max,
            value,
            step: 1.0,
            page_step: 10.0,
            size: ControlSize::Sm,
            width: None,
            label: None,
            value_text: None,
            disabled: false,
        }
    }

    pub const fn step(mut self, step: f32) -> Self {
        self.step = step;
        self
    }

    pub const fn page_step(mut self, page_step: f32) -> Self {
        self.page_step = page_step;
        self
    }

    pub const fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub const fn width(mut self, width: LogicalPx) -> Self {
        self.width = Some(width);
        self
    }

    pub fn label(mut self, label: impl Into<SmolStr>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn value_text(mut self, formatter: impl Fn(f32) -> SmolStr + 'static) -> Self {
        self.value_text = Some(Rc::new(formatter));
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> SliderHandle {
        self.mount_inner(ctx, parent, None, None)
    }

    pub fn mount_with(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(f32) + 'static,
    ) -> SliderHandle {
        self.mount_inner(ctx, parent, Some(Rc::new(RefCell::new(on_change))), None)
    }

    pub fn mount_with_commit(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: impl FnMut(f32) + 'static,
        on_commit: impl FnMut(f32) + 'static,
    ) -> SliderHandle {
        self.mount_inner(
            ctx,
            parent,
            Some(Rc::new(RefCell::new(on_change))),
            Some(Rc::new(RefCell::new(on_commit))),
        )
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_change: Option<Rc<RefCell<dyn FnMut(f32)>>>,
        on_commit: Option<Rc<RefCell<dyn FnMut(f32)>>>,
    ) -> SliderHandle {
        let (min, max) = sanitize_bounds(self.min, self.max);
        let step = sanitize_step(self.step);
        let page_step = sanitize_page_step(self.page_step, step, min, max);
        let initial_value = sanitize_value(self.value, min, max, step);
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let g = ctx.theme.control_geom;
        let pill = ctx.theme.radius.pill;
        let thumb_sz = thumb_size_for(&ctx.theme, self.size);

        let mut root_lay = row_c(sp.sm.0).height(self.size.height()).flex_shrink(0.0);
        if let Some(w) = self.width {
            root_lay = root_lay.width(w);
        } else {
            root_lay = root_lay
                .width_percent(1.0)
                .min_width(px(SLIDER_MIN_WIDTH_PX));
        }
        let root = ctx.mount_box(parent, root_lay, root_visual(self.disabled));

        if let Some(lbl) = &self.label {
            let l_node = ctx.text(root, lbl.clone(), self.size.text_role(), p.text_primary);
            ctx.set_pointer_transparent(l_node);
        }

        let initial_text = self.value_text.as_ref().map(|fmt| fmt(initial_value));
        let a11y_label = self
            .label
            .clone()
            .unwrap_or_else(|| SmolStr::new_static("slider"));
        let a11y_val = initial_text
            .clone()
            .or_else(|| Some(format_smolstr!("{initial_value}")));

        let hit_node = ctx.mount_box_plain(
            root,
            ls().row()
                .align_center()
                .flex_grow(1.0)
                .min_width(px(TRACK_MIN_WIDTH_PX))
                .height(g.slider_hit_height)
                .relative(),
        );
        ctx.configure_interactive(
            hit_node,
            accesskit::Role::Slider,
            a11y_label,
            a11y_val,
            self.disabled,
            Cursor::Pointer,
        );
        ctx.set_a11y_numeric(
            hit_node,
            Some((f64::from(initial_value), f64::from(min), f64::from(max))),
        );
        if !self.disabled {
            ctx.window
                .set_state_style(hit_node, build_hit_state_style(&ctx.theme));
        }

        let track_node = ctx.box_bg(
            hit_node,
            ls().width_percent(1.0)
                .height(g.slider_track_height)
                .flex_shrink(0.0),
            p.control_hover,
            pill,
        );
        ctx.set_pointer_transparent(track_node);
        ctx.set_a11y_hidden(track_node, true);

        let fill_node = ctx.box_bg(
            hit_node,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), g.slider_track_height),
            p.accent,
            pill,
        );
        ctx.set_pointer_transparent(fill_node);
        ctx.set_a11y_hidden(fill_node, true);
        ctx.window.set_motion_rect(fill_node, [0.0; 4]);

        let thumb_node = ctx.box_bg(
            hit_node,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(thumb_sz), px(thumb_sz)),
            p.accent,
            pill,
        );
        ctx.set_pointer_transparent(thumb_node);
        ctx.set_a11y_hidden(thumb_node, true);
        ctx.window.set_motion_rect(thumb_node, [0.0; 4]);
        if !self.disabled {
            ctx.window
                .set_state_style(thumb_node, build_thumb_state_style(&ctx.theme, hit_node));
        }

        let value_node = initial_text.map(|txt| {
            let mut ts = ctx
                .theme
                .text_style(TextRole::ControlLabel, p.text_secondary)
                .tabular();
            ts.align = TextAlign::End;
            ts.wrap = TextWrap::NoWrap;
            let vn = ctx.mount_text_styled(
                root,
                txt,
                ts,
                ls().width(px(VALUE_SLOT_WIDTH_PX)).flex_shrink(0.0),
            );
            ctx.set_pointer_transparent(vn);
            vn
        });

        let rt = Rc::new(RefCell::new(SliderRuntime {
            root,
            hit_node,
            track_node,
            fill_node,
            thumb_node,
            value_node,
            value_formatter: self.value_text.clone(),
            size: self.size,
            min,
            max,
            step,
            page_step,
            value: initial_value,
            thumb_sz,
            disabled: self.disabled,
            dragging: false,
            on_change,
            on_commit,
        }));

        let rt_lay = Rc::clone(&rt);
        ctx.window.on_layout_change(track_node, move |_, win| {
            rt_lay.borrow().sync_motion_rects(win);
        });

        let scroll_ancs: Vec<NodeId> =
            std::iter::successors(ctx.window.parent(track_node), |&n| ctx.window.parent(n))
                .filter(|&n| ctx.window.scroll().get(n).is_some())
                .collect();
        for anc in scroll_ancs {
            let rt_sc = Rc::clone(&rt);
            ctx.window.on_scroll_change_owned(anc, root, move |_, win| {
                if !win.is_alive(root) || !win.is_alive(track_node) {
                    return;
                }
                rt_sc.borrow().sync_motion_rects(win);
            });
        }

        let rt_ev = Rc::clone(&rt);
        ctx.window
            .on_event(hit_node, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        position,
                        ..
                    } => {
                        let (changed_val, cb) = {
                            let mut rt = rt_ev.borrow_mut();
                            if rt.disabled {
                                return Propagation::Stop;
                            }
                            rt.dragging = true;
                            win.capture_pointer(rt.hit_node);
                            let next = rt.value_from_pointer_x(win, position.x.0);
                            let changed = rt.apply_value(win, next);
                            (changed.then_some(rt.value), rt.on_change.clone())
                        };
                        if let Some(val) = changed_val {
                            emit_callback(&cb, val);
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { position, .. } => {
                        let (changed_val, cb) = {
                            let mut rt = rt_ev.borrow_mut();
                            if rt.disabled || !rt.dragging {
                                return Propagation::Continue;
                            }
                            let next = rt.value_from_pointer_x(win, position.x.0);
                            let changed = rt.apply_value(win, next);
                            (changed.then_some(rt.value), rt.on_change.clone())
                        };
                        if let Some(val) = changed_val {
                            emit_callback(&cb, val);
                        }
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp {
                        button: PointerButton::Primary,
                        position,
                        ..
                    } => {
                        let (changed_val, commit_val, on_chg, on_cmt) = {
                            let mut rt = rt_ev.borrow_mut();
                            if !rt.dragging {
                                return Propagation::Continue;
                            }
                            let changed_val = if !rt.disabled {
                                let next = rt.value_from_pointer_x(win, position.x.0);
                                rt.apply_value(win, next).then_some(rt.value)
                            } else {
                                None
                            };
                            rt.dragging = false;
                            win.release_pointer(rt.hit_node);
                            (
                                changed_val,
                                rt.value,
                                rt.on_change.clone(),
                                rt.on_commit.clone(),
                            )
                        };
                        if let Some(val) = changed_val {
                            emit_callback(&on_chg, val);
                        }
                        emit_callback(&on_cmt, commit_val);
                        Propagation::Stop
                    }
                    RoutedEvent::PointerUp { .. } | RoutedEvent::PointerCancel => {
                        let (commit_val, on_cmt) = {
                            let mut rt = rt_ev.borrow_mut();
                            if !rt.dragging {
                                return Propagation::Continue;
                            }
                            rt.dragging = false;
                            win.release_pointer(rt.hit_node);
                            (rt.value, rt.on_commit.clone())
                        };
                        emit_callback(&on_cmt, commit_val);
                        Propagation::Stop
                    }
                    RoutedEvent::KeyDown { key, .. } => {
                        let (changed_val, on_chg, on_cmt, handled) = {
                            let mut rt = rt_ev.borrow_mut();
                            if rt.disabled {
                                return Propagation::Continue;
                            }
                            let step = rt.keyboard_step();
                            let target = match key {
                                KeyCode::ArrowLeft | KeyCode::ArrowDown => Some(rt.value - step),
                                KeyCode::ArrowRight | KeyCode::ArrowUp => Some(rt.value + step),
                                KeyCode::PageDown => Some(rt.value - rt.page_step),
                                KeyCode::PageUp => Some(rt.value + rt.page_step),
                                KeyCode::Home => Some(rt.min),
                                KeyCode::End => Some(rt.max),
                                _ => None,
                            };
                            match target {
                                Some(raw) => {
                                    let changed = rt.apply_value(win, raw);
                                    (
                                        changed.then_some(rt.value),
                                        rt.on_change.clone(),
                                        rt.on_commit.clone(),
                                        true,
                                    )
                                }
                                None => (None, None, None, false),
                            }
                        };
                        if !handled {
                            return Propagation::Continue;
                        }
                        if let Some(val) = changed_val {
                            emit_callback(&on_chg, val);
                            emit_callback(&on_cmt, val);
                        }
                        Propagation::Stop
                    }
                    _ => Propagation::Continue,
                }
            });

        SliderHandle { root, rt }
    }
}
