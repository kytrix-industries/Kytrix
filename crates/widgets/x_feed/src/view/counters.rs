use std::cell::Cell;

use smol_str::SmolStr;
use ui::{
    color::Color,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalPx, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::TextRole,
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XFeedRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub slot_content_updates: u64,
    pub relative_time_paint_updates: u64,
    pub media_swaps: u64,
    pub hover_card_updates: u64,
    pub lightbox_rebuilds: u64,
    pub dialog_input_rebuilds: u64,
}

thread_local! {
    static RENDER_COUNTERS: Cell<XFeedRenderCounters> = const { Cell::new(XFeedRenderCounters {
        toolbar_rebuilds: 0,
        slot_pool_rebuilds: 0,
        slot_content_updates: 0,
        relative_time_paint_updates: 0,
        media_swaps: 0,
        hover_card_updates: 0,
        lightbox_rebuilds: 0,
        dialog_input_rebuilds: 0,
    }) };
}

pub fn x_feed_render_counters() -> XFeedRenderCounters {
    RENDER_COUNTERS.with(Cell::get)
}

pub fn reset_x_feed_render_counters() {
    RENDER_COUNTERS.with(|c| c.set(XFeedRenderCounters::default()));
}

fn update_counters(f: impl FnOnce(&mut XFeedRenderCounters)) {
    RENDER_COUNTERS.with(|c| {
        let mut cur = c.get();
        f(&mut cur);
        c.set(cur);
    });
}

pub fn bump_toolbar_rebuild() {
    update_counters(|c| c.toolbar_rebuilds += 1);
}

pub fn bump_slot_pool_rebuild() {
    update_counters(|c| c.slot_pool_rebuilds += 1);
}

pub fn bump_slot_content_update() {
    update_counters(|c| c.slot_content_updates += 1);
}

pub fn bump_relative_time_paint_update() {
    update_counters(|c| c.relative_time_paint_updates += 1);
}

pub fn bump_media_swap() {
    update_counters(|c| c.media_swaps += 1);
}

pub fn bump_hover_card_update() {
    update_counters(|c| c.hover_card_updates += 1);
}

pub fn bump_lightbox_rebuild() {
    update_counters(|c| c.lightbox_rebuilds += 1);
}

pub fn bump_dialog_input_rebuild() {
    update_counters(|c| c.dialog_input_rebuilds += 1);
}

pub(crate) fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

pub(crate) fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
}

pub(crate) fn row_w(gap: f32) -> LayoutStyle {
    ls().row().width_percent(1.0).gap(px(gap), px(0.0))
}

pub(crate) fn col_g(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap))
}

pub(crate) fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

pub(crate) fn mount_box_plain(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
) -> NodeId {
    ctx.mount_box(parent, layout, VisualStyle::default())
}

pub(crate) fn box_bg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    layout: LayoutStyle,
    bg: Color,
    r: LogicalPx,
) -> NodeId {
    ctx.mount_box(parent, layout, bg_vis(bg, r))
}

pub(crate) fn mount_text_plain(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: impl Into<SmolStr>,
    role: TextRole,
    color: Color,
) -> NodeId {
    ctx.mount_text(parent, text, role, color, ls())
}

pub(crate) fn mount_ellipsis(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    role: TextRole,
    color: Color,
) -> NodeId {
    let mut st = ctx.theme.text_style(role, color);
    st.wrap = TextWrap::NoWrap;
    st.overflow = TextOverflow::Ellipsis;
    st.max_lines = Some(1);
    let n = ctx.mount_text_styled(
        parent,
        text,
        st,
        ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(n, true);
    n
}

pub(crate) fn mount_icon(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    name: IconName,
    sz: f32,
    color: Color,
) -> NodeId {
    Icon::new(name).size(px(sz)).color(color).mount(ctx, parent)
}

pub(crate) fn set_pointer_transparent(ctx: &mut UiContext<'_>, node: NodeId) {
    ctx.window.set_pointer_transparent(node, true);
}
