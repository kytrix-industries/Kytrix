use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    app::Window,
    color::Color,
    context::UiContext,
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalPoint, px},
    style::{Cursor, InheritValue, InheritedPatch, NodeStateStyle, ShadowStyle, StateStyleTarget},
    theme::{Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};

pub(crate) fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            repeat: false,
            ..
        }
    )
}

pub(crate) fn wire_gated_activate(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: Rc<Cell<bool>>,
    on_activate: Box<dyn FnMut()>,
) {
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_activate));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb = Rc::clone(&cb);
        let disabled = Rc::clone(&disabled);
        ctx.window.on_event(node, phase, move |ev, _| {
            if is_activate(&ev.event) {
                if !disabled.get() {
                    (cb.borrow_mut())();
                }
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }
}

pub(crate) fn wire_roving_keys(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    count: usize,
    current: Rc<Cell<usize>>,
    cb: Rc<RefCell<dyn FnMut(usize)>>,
) {
    if count <= 1 {
        return;
    }
    ctx.window.on_event(node, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::KeyDown {
            key, repeat: false, ..
        } = ev.event
        {
            let cur = current.get().min(count - 1);
            let next = match key {
                KeyCode::ArrowRight => Some((cur + 1) % count),
                KeyCode::ArrowLeft => Some((cur + count - 1) % count),
                KeyCode::Home => Some(0),
                KeyCode::End => Some(count - 1),
                _ => None,
            };
            if let Some(n) = next {
                (cb.borrow_mut())(n);
                return Propagation::Stop;
            }
        }
        Propagation::Continue
    });
}

pub(crate) fn state_target(
    fill: Color,
    border: Option<Color>,
    scale: Option<f32>,
) -> StateStyleTarget {
    StateStyleTarget {
        fill: Some(fill),
        border_color: border,
        scale,
        ..Default::default()
    }
}

pub(crate) fn st_bg(fill: Color) -> StateStyleTarget {
    state_target(fill, None, None)
}

pub(crate) fn st_b(fill: Color, border: Color) -> StateStyleTarget {
    state_target(fill, Some(border), None)
}

pub(crate) fn resolve_glass_interaction_fills(theme: &Theme, rest_bg: Color) -> (Color, Color) {
    let p = theme.palette;
    if rest_bg == p.accent {
        (p.accent_hover, p.accent_press)
    } else if rest_bg == p.control {
        (p.control_hover, p.control_press)
    } else if rest_bg == p.accent_soft {
        (p.accent_soft_hover, p.accent_soft_press)
    } else if rest_bg == p.market_up_soft {
        (
            p.market_up.with_opacity(0.11),
            p.market_up.with_opacity(0.035),
        )
    } else if rest_bg == p.market_down_soft {
        (
            p.market_down.with_opacity(0.11),
            p.market_down.with_opacity(0.035),
        )
    } else if rest_bg == p.success_soft {
        (p.success.with_opacity(0.11), p.success.with_opacity(0.035))
    } else if rest_bg == p.danger_soft {
        (p.danger.with_opacity(0.11), p.danger.with_opacity(0.035))
    } else if rest_bg.is_transparent() {
        (p.hover_veil, p.active_veil)
    } else {
        (
            blend_over(p.hover_veil, rest_bg),
            blend_over(p.active_veil, rest_bg),
        )
    }
}

pub(crate) fn build_button_state_style(
    theme: &Theme,
    rest_bg: Color,
    rest_b: Option<Color>,
) -> NodeStateStyle {
    let m = theme.motion;
    let (hbg, pbg) = resolve_glass_interaction_fills(theme, rest_bg);
    NodeStateStyle::default()
        .with_rest(state_target(rest_bg, rest_b, None))
        .with_hover(state_target(hbg, rest_b, None))
        .with_pressed(state_target(pbg, rest_b, None))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

pub(crate) fn build_surface_card_state_style(theme: &Theme, selected: bool) -> NodeStateStyle {
    let (p, m) = (theme.palette, theme.motion);
    let (rest, hover, press) = if selected {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (p.section_card, p.control, p.section_card)
    };
    NodeStateStyle::default()
        .with_rest(st_bg(rest))
        .with_hover(st_bg(hover))
        .with_pressed(st_bg(press))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

pub(crate) fn build_row_state_style(theme: &Theme, rest_bg: Color) -> NodeStateStyle {
    let m = theme.motion;
    let (hbg, pbg) = resolve_glass_interaction_fills(theme, rest_bg);
    NodeStateStyle::default()
        .with_rest(st_bg(rest_bg))
        .with_hover(st_bg(hbg))
        .with_pressed(st_bg(pbg))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

pub(crate) fn apply_disabled_interactive_attrs(
    window: &mut Window,
    node: NodeId,
    disabled: bool,
    cursor: Cursor,
) {
    window.set_focus_policy(
        node,
        if disabled {
            FocusPolicy::None
        } else {
            FocusPolicy::TabStop
        },
    );
    let _ = window.merge_inherited_patch(
        node,
        InheritedPatch {
            cursor: InheritValue::Value(if disabled { Cursor::NotAllowed } else { cursor }),
            enabled: InheritValue::Value(!disabled),
            pointer_events: InheritValue::Value(!disabled),
            ..Default::default()
        },
    );
}

pub(crate) fn attach_row_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let st = build_row_state_style(&ctx.theme, rest_bg);
    ctx.window.set_state_style(node, st);
}

pub(crate) fn attach_button_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_b: Option<Color>,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let st = build_button_state_style(&ctx.theme, rest_bg, rest_b);
    ctx.window.set_state_style(node, st);
}

pub(crate) fn attach_input_motion(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    rest_bg: Color,
    rest_border: Color,
    invalid: bool,
    disabled: bool,
) {
    if disabled {
        return;
    }
    let p = ctx.theme.palette;
    let hover_bg = if rest_bg == p.chrome_well {
        p.chrome_well_hover
    } else {
        p.input_hover
    };
    let hb = if invalid { p.danger } else { rest_border };
    let fb = if invalid { p.danger } else { p.accent };
    let glow = ShadowStyle {
        offset: LogicalPoint::ZERO,
        blur: px(6.0),
        spread: px(1.0),
        color: fb.with_opacity(0.18),
    };
    let st = NodeStateStyle::default()
        .with_rest(st_b(rest_bg, rest_border))
        .with_hover(st_b(hover_bg, hb))
        .with_focused(st_b(rest_bg, fb).with_shadow(glow))
        .with_focus_within(true);
    ctx.set_state(node, st);
}
