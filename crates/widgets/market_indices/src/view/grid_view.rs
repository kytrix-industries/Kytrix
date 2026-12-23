use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::{locale::Locale, translate::Translate};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::Window,
    chart::ChartContent,
    color::Color,
    controls::scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    style::{Cursor, NodeStateStyle},
    text::shaper::TextAlign,
    theme::{IconSize, MarketColorScheme, TextRole, Theme, blend_over},
    tree::NodeId,
};

use crate::{
    config::MarketIndicesConfig,
    engine::{MarketIndicesEngine, ProjectedRow, QuotaStatus, UniverseId},
    flash::{IndexFlashTracker, IndexSlotFlashAction},
    format::{
        format_countdown_hms, format_percent, format_price, format_session_badge,
        format_signed_change,
    },
    model::{MarketIndexDirection, MarketIndexQuote, MarketIndexTopic},
    scene::{SceneScratch, build_range_bar, build_sparkline},
    view::common::{
        ActionQueue, ViewAction, bg_vis, bump_slot_pool_rebuild, bump_slot_update, col_g,
        configure_interactive_node, direction_text_color, ls, mount_box_plain, mount_ellipsis,
        mount_tabular_text, row_c, row_w, set_text_if_changed,
    },
};

const GRID_HEADER_POOL: usize = 24;
const GRID_CARD_POOL: usize = 48;
const GRID_HEADER_H: f32 = 28.0;
const GRID_CARD_H: f32 = 132.0;
const GRID_GAP_X: f32 = 8.0;
const GRID_GAP_Y: f32 = 8.0;
const GRID_PAD_X: f32 = 8.0;
const GRID_PAD_Y: f32 = 8.0;
const GRID_SPARK_H: f32 = 34.0;
const GRID_RANGE_H: f32 = 12.0;

#[derive(Clone, Debug, PartialEq)]
enum GridLayoutItem {
    Header {
        code: SmolStr,
        label: SmolStr,
        collapsed: bool,
        y: f32,
    },
    Card {
        id: UniverseId,
        x: f32,
        y: f32,
    },
}

struct GridHeaderSlot {
    root: NodeId,
    chevron: NodeId,
    label: NodeId,
    bound_code: Rc<RefCell<Option<SmolStr>>>,
    taffy_y: f32,
    visible: bool,
    last_ty: f32,
    last_collapsed: bool,
    last_label: SmolStr,
}

struct GridCardSlot {
    root: NodeId,
    flash_overlay: NodeId,
    pin_icon: NodeId,
    name_label: NodeId,
    code_label: NodeId,
    compare_dot: NodeId,
    session_label: NodeId,
    price_label: NodeId,
    change_label: NodeId,
    sparkline_node: NodeId,
    range_node: NodeId,
    countdown_label: NodeId,
    bound_topic: Rc<RefCell<Option<MarketIndexTopic>>>,
    taffy_x: f32,
    taffy_y: f32,
    visible: bool,
    last_tx: f32,
    last_ty: f32,
    last_w: f32,
    last_topic: Option<MarketIndexTopic>,
    last_version: u64,
    last_selected: bool,
    last_pinned: bool,
    last_compared: bool,
    last_overflow: bool,
    last_dir: MarketIndexDirection,
    last_scheme: Option<MarketColorScheme>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_session: SmolStr,
    last_price: SmolStr,
    last_change: SmolStr,
    last_countdown: SmolStr,
    last_spark_key: Option<(
        UniverseId,
        u64,
        MarketIndexDirection,
        i32,
        MarketColorScheme,
    )>,
    last_range_key: Option<(
        Option<u16>,
        Option<u16>,
        MarketIndexDirection,
        i32,
        MarketColorScheme,
    )>,
}

pub struct GridViewDom {
    stage: NodeId,
    rows_layer: NodeId,
    scrollbar: OverlayScrollbarHandle,
    header_slots: Vec<GridHeaderSlot>,
    card_slots: Vec<GridCardSlot>,
    layout_items: Vec<GridLayoutItem>,
    slot_topics_prev: Vec<Option<SmolStr>>,
    slot_topics_curr: Vec<Option<SmolStr>>,
    flash_actions: Vec<IndexSlotFlashAction>,
    scroll_y: Rc<RefCell<f32>>,
    scroll_dirty: Rc<Cell<bool>>,
    total_height: f32,
    card_width: f32,
    last_stage_w: f32,
    last_stage_h: f32,
    last_rows_ty: f32,
    last_projection_ver: u64,
    last_sb_state: (f32, f32, f32),
    visible: bool,
}

impl GridViewDom {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, actions: ActionQueue) -> Self {
        bump_slot_pool_rebuild();
        let stage = mount_box_plain(
            ctx,
            parent,
            ls().relative()
                .width_percent(1.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let rows_layer = mount_box_plain(
            ctx,
            stage,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(2_400.0)),
        );
        ctx.window.set_pointer_transparent(rows_layer, true);

        let scroll_y = Rc::new(RefCell::new(0.0_f32));
        let scroll_dirty = Rc::new(Cell::new(false));
        let scroll_ref = Rc::clone(&scroll_y);
        let dirty_sb = Rc::clone(&scroll_dirty);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, stage, move |next_y| {
            *scroll_ref.borrow_mut() = next_y.max(0.0);
            dirty_sb.set(true);
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let scroll_wheel = Rc::clone(&scroll_y);
            let dirty_wh = Rc::clone(&scroll_dirty);
            ctx.window.on_event(stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let mut sy = scroll_wheel.borrow_mut();
                    *sy = (*sy - delta_y * 36.0).max(0.0);
                    dirty_wh.set(true);
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
        }

        let mut header_slots = Vec::with_capacity(GRID_HEADER_POOL);
        for slot_idx in 0..GRID_HEADER_POOL {
            header_slots.push(Self::mount_header_slot(
                ctx,
                rows_layer,
                slot_idx,
                Rc::clone(&actions),
            ));
        }

        let mut card_slots = Vec::with_capacity(GRID_CARD_POOL);
        for slot_idx in 0..GRID_CARD_POOL {
            card_slots.push(Self::mount_card_slot(
                ctx,
                rows_layer,
                slot_idx,
                Rc::clone(&actions),
            ));
        }

        Self {
            stage,
            rows_layer,
            scrollbar,
            header_slots,
            card_slots,
            layout_items: Vec::with_capacity(280),
            slot_topics_prev: Vec::with_capacity(GRID_CARD_POOL),
            slot_topics_curr: Vec::with_capacity(GRID_CARD_POOL),
            flash_actions: Vec::with_capacity(GRID_CARD_POOL),
            scroll_y,
            scroll_dirty,
            total_height: 0.0,
            card_width: 210.0,
            last_stage_w: 0.0,
            last_stage_h: 0.0,
            last_rows_ty: 0.0,
            last_projection_ver: u64::MAX,
            last_sb_state: (-1.0, -1.0, -1.0),
            visible: true,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.scroll_dirty.replace(false)
    }

    fn mount_header_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        actions: ActionQueue,
    ) -> GridHeaderSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let r = ctx.theme.radius.base;
        let taffy_y = GRID_PAD_Y + (slot_idx as f32) * (GRID_HEADER_H + GRID_GAP_Y);
        let root = ctx.mount_box(
            parent,
            row_c(sp.xs.0)
                .absolute()
                .inset_xy(px(GRID_PAD_X), px(taffy_y))
                .width(px(640.0))
                .height(px(GRID_HEADER_H))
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

        let chevron = Icon::new(IconName::ChevronDown)
            .size(IconSize::Xs.px())
            .color(p.text_muted)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(chevron, true);
        let label = mount_ellipsis(ctx, root, "", TextRole::SectionTitle, p.text_secondary);

        let bound_code: Rc<RefCell<Option<SmolStr>>> = Rc::new(RefCell::new(None));
        let bound_ref = Rc::clone(&bound_code);
        ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
            let clicked = matches!(
                ev.event,
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                }
            );
            if clicked && let Some(code) = bound_ref.borrow().clone() {
                actions
                    .borrow_mut()
                    .push(ViewAction::ToggleCategoryCollapse(code));
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });

        GridHeaderSlot {
            root,
            chevron,
            label,
            bound_code,
            taffy_y,
            visible: false,
            last_ty: f32::NAN,
            last_collapsed: false,
            last_label: SmolStr::new_static(""),
        }
    }

    fn mount_card_slot(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        actions: ActionQueue,
    ) -> GridCardSlot {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let m = ctx.theme.motion;
        let r = ctx.theme.radius.base;
        let col = slot_idx % 3;
        let row = slot_idx / 3;
        let taffy_x = GRID_PAD_X + (col as f32) * (210.0 + GRID_GAP_X);
        let taffy_y = GRID_PAD_Y
            + (GRID_HEADER_POOL as f32) * (GRID_HEADER_H + GRID_GAP_Y)
            + 16.0
            + (row as f32) * (GRID_CARD_H + GRID_GAP_Y);
        let root = ctx.mount_box(
            parent,
            col_g(sp.xxs.0)
                .absolute()
                .inset_xy(px(taffy_x), px(taffy_y))
                .width(px(210.0))
                .height(px(GRID_CARD_H))
                .padding(LogicalEdges::all(sp.sm))
                .overflow_hidden(),
            bg_vis(p.section_card, r)
                .with_border(px(1.0), p.divider)
                .with_opacity(0.0),
        );
        configure_interactive_node(
            ctx,
            root,
            accesskit::Role::Button,
            SmolStr::new_static(""),
            Cursor::Pointer,
        );
        ctx.window.set_state_style(
            root,
            NodeStateStyle::default()
                .with_focus_ring(ctx.theme.focus_ring())
                .with_durations(m.hover_duration_s, m.press_duration_s),
        );
        ctx.window.set_pointer_transparent(root, true);
        ctx.set_a11y_hidden(root, true);

        let flash_overlay = ctx.mount_box(
            root,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
            bg_vis(Color::TRANSPARENT, r),
        );
        ctx.window.set_pointer_transparent(flash_overlay, true);
        ctx.window
            .set_motion_scalar(flash_overlay, PropertyKind::Opacity, 0.0);

        let top_row = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        ctx.window.set_pointer_transparent(top_row, true);
        let pin_icon = Icon::new(IconName::Pin)
            .size(IconSize::Xs.px())
            .color(p.accent)
            .mount(ctx, top_row);
        ctx.window.set_pointer_transparent(pin_icon, true);
        ctx.window
            .set_motion_scalar(pin_icon, PropertyKind::Opacity, 0.0);
        let name_label = mount_ellipsis(ctx, top_row, "", TextRole::ControlLabel, p.text_primary);
        let code_label = mount_tabular_text(
            ctx,
            top_row,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_shrink(0.0),
        );
        let compare_dot = ctx.mount_box(
            top_row,
            ls().size(px(6.0), px(6.0)).flex_shrink(0.0),
            bg_vis(p.accent, ctx.theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(compare_dot, true);
        ctx.window
            .set_motion_scalar(compare_dot, PropertyKind::Opacity, 0.0);

        let val_row = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        ctx.window.set_pointer_transparent(val_row, true);
        let price_label = mount_tabular_text(
            ctx,
            val_row,
            "",
            TextRole::DisplayKpi,
            p.text_primary,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let change_label = mount_tabular_text(
            ctx,
            val_row,
            "",
            TextRole::Numeric,
            p.text_secondary,
            TextAlign::End,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let sparkline_node = ctx.mount_chart(
            root,
            ChartContent::default(),
            ls().width_percent(1.0)
                .height(px(GRID_SPARK_H))
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(sparkline_node, true);

        let range_node = ctx.mount_chart(
            root,
            ChartContent::default(),
            ls().width_percent(1.0)
                .height(px(GRID_RANGE_H))
                .flex_shrink(0.0),
        );
        ctx.window.set_pointer_transparent(range_node, true);

        let foot_row = mount_box_plain(ctx, root, row_w(sp.xs.0).align_center().flex_shrink(0.0));
        ctx.window.set_pointer_transparent(foot_row, true);
        let session_label = mount_tabular_text(
            ctx,
            foot_row,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::Start,
            ls().flex_shrink(0.0),
        );
        let countdown_label = mount_tabular_text(
            ctx,
            foot_row,
            "",
            TextRole::Meta,
            p.text_muted,
            TextAlign::End,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let bound_topic: Rc<RefCell<Option<MarketIndexTopic>>> = Rc::new(RefCell::new(None));
        let bound_click = Rc::clone(&bound_topic);
        let actions_click = Rc::clone(&actions);
        ctx.window
            .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    if let Some(topic) = bound_click.borrow().clone() {
                        actions_click
                            .borrow_mut()
                            .push(ViewAction::InspectTopic(topic));
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Secondary,
                    position,
                    ..
                } => {
                    if let Some(topic) = bound_click.borrow().clone() {
                        actions_click
                            .borrow_mut()
                            .push(ViewAction::OpenContextMenu {
                                topic,
                                pos: position,
                            });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerEnter { position }
                | RoutedEvent::PointerMove { position, .. } => {
                    if let Some(topic) = bound_click.borrow().clone() {
                        actions_click
                            .borrow_mut()
                            .push(ViewAction::HoverTargetChanged {
                                topic: Some(topic),
                                pos: position,
                            });
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    actions_click
                        .borrow_mut()
                        .push(ViewAction::HoverTargetChanged {
                            topic: None,
                            pos: LogicalPoint::ZERO,
                        });
                    Propagation::Continue
                }
                _ => Propagation::Continue,
            });

        GridCardSlot {
            root,
            flash_overlay,
            pin_icon,
            name_label,
            code_label,
            compare_dot,
            session_label,
            price_label,
            change_label,
            sparkline_node,
            range_node,
            countdown_label,
            bound_topic,
            taffy_x,
            taffy_y,
            visible: false,
            last_tx: f32::NAN,
            last_ty: f32::NAN,
            last_w: 210.0,
            last_topic: None,
            last_version: 0,
            last_selected: false,
            last_pinned: false,
            last_compared: false,
            last_overflow: false,
            last_dir: MarketIndexDirection::Flat,
            last_scheme: None,
            last_name: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_session: SmolStr::new_static(""),
            last_price: SmolStr::new_static(""),
            last_change: SmolStr::new_static(""),
            last_countdown: SmolStr::new_static(""),
            last_spark_key: None,
            last_range_key: None,
        }
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let _ = window.set_layout_style(
            self.stage,
            if visible {
                ls().relative()
                    .width_percent(1.0)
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
        flash: &mut IndexFlashTracker,
        scratch: &mut SceneScratch,
        selected_topic: Option<&MarketIndexTopic>,
        _offset: UtcOffset,
        force_styles: bool,
    ) {
        if !self.visible {
            return;
        }
        let geom = window.node_geometry(self.stage).map(|g| g.world_rect);
        let stage_w = geom.map_or(680.0, |r| r.size.width.0).max(160.0);
        let stage_h = geom.map_or(420.0, |r| r.size.height.0).max(80.0);

        let cols = (((stage_w - GRID_PAD_X * 2.0 + GRID_GAP_X) / (196.0 + GRID_GAP_X))
            .floor()
            .clamp(1.0, 6.0)) as usize;
        let usable_w =
            (stage_w - GRID_PAD_X * 2.0 - GRID_GAP_X * (cols.saturating_sub(1) as f32)).max(120.0);
        let next_card_w = (usable_w / cols as f32).floor();
        let header_w = (stage_w - GRID_PAD_X * 2.0).max(120.0);

        let width_changed = (stage_w - self.last_stage_w).abs() > 0.5;
        let height_changed = (stage_h - self.last_stage_h).abs() > 0.5;
        let card_w_changed = (next_card_w - self.card_width).abs() > 0.5;
        let proj_changed = self.last_projection_ver != engine.projection_version();
        self.card_width = next_card_w;

        if width_changed
            || proj_changed
            || self.layout_items.is_empty() && !engine.projected().is_empty()
        {
            self.last_projection_ver = engine.projection_version();
            self.rebuild_grid_layout(engine, locale, cols, next_card_w);
        }
        if width_changed || card_w_changed || force_styles {
            for slot in &mut self.header_slots {
                let _ = window.set_layout_style(
                    slot.root,
                    row_c(theme.spacing.xs.0)
                        .absolute()
                        .inset_xy(px(GRID_PAD_X), px(slot.taffy_y))
                        .width(px(header_w))
                        .height(px(GRID_HEADER_H))
                        .padding(LogicalEdges::xy(theme.spacing.xs, px(0.0))),
                );
            }
            let base_y =
                GRID_PAD_Y + (GRID_HEADER_POOL as f32) * (GRID_HEADER_H + GRID_GAP_Y) + 16.0;
            for (slot_idx, slot) in self.card_slots.iter_mut().enumerate() {
                let col = slot_idx % cols;
                let row = slot_idx / cols;
                let tx = GRID_PAD_X + (col as f32) * (next_card_w + GRID_GAP_X);
                let ty = base_y + (row as f32) * (GRID_CARD_H + GRID_GAP_Y);
                if (slot.taffy_x - tx).abs() > 0.1
                    || (slot.taffy_y - ty).abs() > 0.1
                    || (slot.last_w - next_card_w).abs() > 0.5
                {
                    slot.taffy_x = tx;
                    slot.taffy_y = ty;
                    slot.last_w = next_card_w;
                    slot.last_tx = f32::NAN;
                    slot.last_ty = f32::NAN;
                    let _ = window.set_layout_style(
                        slot.root,
                        col_g(theme.spacing.xxs.0)
                            .absolute()
                            .inset_xy(px(tx), px(ty))
                            .width(px(next_card_w))
                            .height(px(GRID_CARD_H))
                            .padding(LogicalEdges::all(theme.spacing.sm))
                            .overflow_hidden(),
                    );
                }
            }
        }
        self.last_stage_w = stage_w;
        self.last_stage_h = stage_h;

        let max_scroll = (self.total_height - stage_h).max(0.0);
        let scroll_y = {
            let mut sy = self.scroll_y.borrow_mut();
            *sy = clamp_f32(*sy, 0.0, max_scroll);
            *sy
        };

        let sb_state = (stage_h, self.total_height, scroll_y);
        if force_styles
            || height_changed
            || (sb_state.0 - self.last_sb_state.0).abs() > 0.25
            || (sb_state.1 - self.last_sb_state.1).abs() > 0.25
            || (sb_state.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = sb_state;
            self.scrollbar
                .sync(window, stage_h, self.total_height, scroll_y);
        }
        if force_styles {
            self.scrollbar.sync_theme(window, theme);
        }

        let vis_top = (scroll_y - GRID_CARD_H).max(0.0);
        let vis_bottom = scroll_y + stage_h + GRID_CARD_H;
        let vis_origin_y = self
            .layout_items
            .iter()
            .filter_map(|item| match item {
                GridLayoutItem::Header { y, .. }
                    if *y + GRID_HEADER_H >= vis_top && *y <= vis_bottom =>
                {
                    Some(*y)
                }
                GridLayoutItem::Card { y, .. }
                    if *y + GRID_CARD_H >= vis_top && *y <= vis_bottom =>
                {
                    Some(*y)
                }
                _ => None,
            })
            .fold(f32::INFINITY, f32::min);
        let vis_origin_y = if vis_origin_y.is_finite() {
            vis_origin_y
        } else {
            0.0
        };
        let next_rows_ty = -(scroll_y - vis_origin_y);
        if force_styles || (self.last_rows_ty - next_rows_ty).abs() > 0.05 {
            self.last_rows_ty = next_rows_ty;
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_rows_ty);
        }

        let mut h_cursor = 0usize;
        let mut c_cursor = 0usize;
        self.slot_topics_prev.clear();
        for slot in &self.card_slots {
            self.slot_topics_prev
                .push(slot.last_topic.as_ref().map(|t| t.as_smol_str().clone()));
        }
        self.slot_topics_curr.clear();

        let p = theme.palette;
        let r = theme.radius.base;
        let scheme = theme.config.market_scheme;

        let mut visible_card_indices: [Option<usize>; GRID_CARD_POOL] = [None; GRID_CARD_POOL];
        for (item_idx, item) in self.layout_items.iter().enumerate() {
            match item {
                GridLayoutItem::Header {
                    code,
                    label,
                    collapsed,
                    y,
                } => {
                    if *y + GRID_HEADER_H < vis_top || *y > vis_bottom {
                        continue;
                    }
                    if h_cursor >= self.header_slots.len() {
                        continue;
                    }
                    let slot = &mut self.header_slots[h_cursor];
                    h_cursor += 1;
                    let local_y = *y - vis_origin_y;
                    let next_ty = local_y - slot.taffy_y;
                    let became_visible = !slot.visible;
                    if became_visible {
                        slot.visible = true;
                        window.set_pointer_transparent(slot.root, false);
                        window.set_a11y_hidden(slot.root, false);
                    }
                    if became_visible || force_styles {
                        let _ = window.set_visual_style(
                            slot.root,
                            bg_vis(Color::TRANSPARENT, r).with_opacity(1.0),
                        );
                    }
                    if became_visible || (slot.last_ty - next_ty).abs() > 0.05 {
                        slot.last_ty = next_ty;
                        window.set_motion_scalar(slot.root, PropertyKind::TranslateY, next_ty);
                    }
                    *slot.bound_code.borrow_mut() = Some(code.clone());
                    if force_styles || slot.last_collapsed != *collapsed {
                        slot.last_collapsed = *collapsed;
                        let icon = if *collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        };
                        Icon::new(icon)
                            .size(IconSize::Xs.px())
                            .color(p.text_muted)
                            .update_node(window, slot.chevron, p.text_muted);
                    }
                    if set_text_if_changed(window, slot.label, &mut slot.last_label, label.clone())
                    {
                        window.set_a11y_label(slot.root, label.clone());
                    }
                    if force_styles {
                        window.set_text_color(slot.label, p.text_secondary);
                    }
                }
                GridLayoutItem::Card { y, .. } => {
                    if *y + GRID_CARD_H < vis_top || *y > vis_bottom {
                        continue;
                    }
                    if c_cursor < GRID_CARD_POOL {
                        visible_card_indices[c_cursor] = Some(item_idx);
                        self.slot_topics_curr
                            .push(match self.layout_items[item_idx] {
                                GridLayoutItem::Card { id, .. } => {
                                    Some(engine.topic(id).as_smol_str().clone())
                                }
                                _ => None,
                            });
                        c_cursor += 1;
                    }
                }
            }
        }

        for hslot in self.header_slots.iter_mut().skip(h_cursor) {
            if hslot.visible {
                hslot.visible = false;
                hslot.last_ty = f32::NAN;
                *hslot.bound_code.borrow_mut() = None;
                let _ = window
                    .set_visual_style(hslot.root, bg_vis(Color::TRANSPARENT, r).with_opacity(0.0));
                window.set_pointer_transparent(hslot.root, true);
                window.set_a11y_hidden(hslot.root, true);
            }
        }

        let topic_refs: Vec<Option<&str>> =
            self.slot_topics_curr.iter().map(|o| o.as_deref()).collect();
        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        flash.reconcile_slots(
            &topic_refs,
            &self.slot_topics_prev,
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );

        let spark_w = (self.card_width - theme.spacing.sm.0 * 2.0).max(40.0);
        for (slot_idx, slot) in self.card_slots.iter_mut().enumerate() {
            let Some(item_idx) = visible_card_indices[slot_idx] else {
                if slot.visible {
                    slot.visible = false;
                    slot.last_tx = f32::NAN;
                    slot.last_ty = f32::NAN;
                    slot.last_topic = None;
                    *slot.bound_topic.borrow_mut() = None;
                    let _ = window.set_visual_style(
                        slot.root,
                        bg_vis(p.section_card, r)
                            .with_border(px(1.0), p.divider)
                            .with_opacity(0.0),
                    );
                    window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
                    window.set_pointer_transparent(slot.root, true);
                    window.set_a11y_hidden(slot.root, true);
                }
                continue;
            };
            let GridLayoutItem::Card { id, x, y } = self.layout_items[item_idx] else {
                continue;
            };
            let local_y = y - vis_origin_y;
            let next_tx = x - slot.taffy_x;
            let next_ty = local_y - slot.taffy_y;
            let became_visible = !slot.visible;
            if became_visible {
                slot.visible = true;
                window.set_pointer_transparent(slot.root, false);
                window.set_a11y_hidden(slot.root, false);
            }
            if became_visible || (slot.last_tx - next_tx).abs() > 0.05 {
                slot.last_tx = next_tx;
                window.set_motion_scalar(slot.root, PropertyKind::TranslateX, next_tx);
            }
            if became_visible || (slot.last_ty - next_ty).abs() > 0.05 {
                slot.last_ty = next_ty;
                window.set_motion_scalar(slot.root, PropertyKind::TranslateY, next_ty);
            }

            let topic = engine.topic(id);
            let ver = engine.item_version(id);
            let topic_changed = slot.last_topic.as_ref() != Some(topic);
            let version_changed = slot.last_version != ver;
            let scheme_changed = slot.last_scheme != Some(scheme);

            let is_selected = selected_topic == Some(topic);
            let is_pinned = engine.is_pinned(id);
            let is_compared = config.compare_topics.contains(topic);
            let is_overflow = engine.quota_status(id) == QuotaStatus::QuotaOverflow;
            let ac = engine.asset_class(id);
            let dec = engine.price_decimals(id);
            let quote = engine.quote(id);
            let dir = quote.map_or(MarketIndexDirection::Flat, |q| q.direction(ac));

            if topic_changed {
                slot.last_topic = Some(topic.clone());
                *slot.bound_topic.borrow_mut() = Some(topic.clone());
            }

            if force_styles
                || became_visible
                || topic_changed
                || slot.last_selected != is_selected
                || slot.last_overflow != is_overflow
            {
                slot.last_selected = is_selected;
                slot.last_overflow = is_overflow;
                let vis = if is_selected {
                    bg_vis(blend_over(p.accent_soft, p.section_card), r)
                        .with_border(px(1.0), p.accent)
                        .with_opacity(1.0)
                } else if is_overflow {
                    bg_vis(p.section_card, r)
                        .with_border(px(1.0), p.warning)
                        .with_opacity(0.68)
                } else {
                    bg_vis(p.section_card, r)
                        .with_border(px(1.0), p.divider)
                        .with_opacity(1.0)
                };
                let _ = window.set_visual_style(slot.root, vis);
            }

            if force_styles || topic_changed || slot.last_pinned != is_pinned {
                slot.last_pinned = is_pinned;
                window.set_motion_scalar(
                    slot.pin_icon,
                    PropertyKind::Opacity,
                    if is_pinned { 1.0 } else { 0.0 },
                );
                if force_styles {
                    Icon::new(IconName::Pin)
                        .size(IconSize::Xs.px())
                        .color(p.accent)
                        .update_node(window, slot.pin_icon, p.accent);
                }
            }

            if force_styles || topic_changed || slot.last_compared != is_compared {
                slot.last_compared = is_compared;
                window.set_motion_scalar(
                    slot.compare_dot,
                    PropertyKind::Opacity,
                    if is_compared { 1.0 } else { 0.0 },
                );
                if force_styles {
                    let _ = window
                        .set_visual_style(slot.compare_dot, bg_vis(p.accent, theme.radius.pill));
                }
            }

            let name_txt = SmolStr::new(engine.name(id).get(locale));
            let code_txt = SmolStr::new(topic.code());
            if set_text_if_changed(
                window,
                slot.name_label,
                &mut slot.last_name,
                name_txt.clone(),
            ) {
                window.set_a11y_label(slot.root, name_txt);
                bump_slot_update();
            }
            if set_text_if_changed(window, slot.code_label, &mut slot.last_code, code_txt) {
                bump_slot_update();
            }

            if force_styles || topic_changed || version_changed || scheme_changed {
                slot.last_version = ver;
                slot.last_scheme = Some(scheme);

                let (price_txt, change_txt) = if is_overflow {
                    (
                        tr.text("widget.market_indices.quota_overflow_badge"),
                        SmolStr::new_static("--"),
                    )
                } else if let Some(q) = quote {
                    let p_str = format_price(q.last_price, ac, dec);
                    let d_str = format_signed_change(q, ac, dec);
                    let pct_str = format_percent(q.change_percent());
                    (p_str, SmolStr::from(format!("{d_str} ({pct_str})")))
                } else {
                    (
                        tr.text("widget.market_indices.loading_quote"),
                        SmolStr::new_static("--"),
                    )
                };

                if set_text_if_changed(window, slot.price_label, &mut slot.last_price, price_txt) {
                    bump_slot_update();
                }
                if set_text_if_changed(window, slot.change_label, &mut slot.last_change, change_txt)
                {
                    bump_slot_update();
                }

                if force_styles || topic_changed || slot.last_dir != dir || scheme_changed {
                    slot.last_dir = dir;
                    window.set_text_color(slot.change_label, direction_text_color(dir, theme));
                }
                if force_styles {
                    window.set_text_color(slot.name_label, p.text_primary);
                    window.set_text_color(slot.code_label, p.text_muted);
                    window.set_text_color(slot.price_label, p.text_primary);
                    window.set_text_color(slot.session_label, p.text_muted);
                    window.set_text_color(slot.countdown_label, p.text_muted);
                }

                let sess = engine.session(id);
                let sess_txt = format_session_badge(sess, tr);
                set_text_if_changed(window, slot.session_label, &mut slot.last_session, sess_txt);

                let cd_txt = sess
                    .seconds_until_next
                    .map_or_else(|| SmolStr::new_static(""), format_countdown_hms);
                set_text_if_changed(
                    window,
                    slot.countdown_label,
                    &mut slot.last_countdown,
                    cd_txt,
                );

                let width_q = (spark_w * 2.0).round() as i32;
                let intraday = engine.intraday(id);
                let spark_key = (id, intraday.version(), dir, width_q, scheme);
                if force_styles || slot.last_spark_key != Some(spark_key) {
                    slot.last_spark_key = Some(spark_key);
                    let spark =
                        build_sparkline(scratch, intraday, quote, ac, spark_w, GRID_SPARK_H, theme);
                    window.set_chart(slot.sparkline_node, spark);
                }

                let range_key = (
                    quote
                        .and_then(MarketIndexQuote::range_position)
                        .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                    quote
                        .and_then(MarketIndexQuote::prev_close_range_position)
                        .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                    dir,
                    width_q,
                    scheme,
                );
                if force_styles || slot.last_range_key != Some(range_key) {
                    slot.last_range_key = Some(range_key);
                    let rbar = build_range_bar(quote, ac, spark_w, GRID_RANGE_H, theme);
                    window.set_chart(slot.range_node, rbar);
                }
            } else if card_w_changed {
                let width_q = (spark_w * 2.0).round() as i32;
                let intraday = engine.intraday(id);
                let spark_key = (id, intraday.version(), dir, width_q, scheme);
                if slot.last_spark_key != Some(spark_key) {
                    slot.last_spark_key = Some(spark_key);
                    let spark =
                        build_sparkline(scratch, intraday, quote, ac, spark_w, GRID_SPARK_H, theme);
                    window.set_chart(slot.sparkline_node, spark);
                }
                let range_key = (
                    quote
                        .and_then(MarketIndexQuote::range_position)
                        .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                    quote
                        .and_then(MarketIndexQuote::prev_close_range_position)
                        .map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16),
                    dir,
                    width_q,
                    scheme,
                );
                if slot.last_range_key != Some(range_key) {
                    slot.last_range_key = Some(range_key);
                    let rbar = build_range_bar(quote, ac, spark_w, GRID_RANGE_H, theme);
                    window.set_chart(slot.range_node, rbar);
                }
            }

            let flash_action = self
                .flash_actions
                .get(slot_idx)
                .copied()
                .unwrap_or(IndexSlotFlashAction::EnsureOff);
            apply_grid_flash_action(window, theme, slot, flash_action, force_styles);
        }
    }

    pub fn sync_countdowns_paint_only(
        &mut self,
        window: &mut Window,
        engine: &MarketIndicesEngine,
    ) {
        if !self.visible {
            return;
        }
        for slot in &mut self.card_slots {
            if !slot.visible {
                continue;
            }
            let Some(ref topic) = slot.last_topic else {
                continue;
            };
            let Some(id) = engine.id_of(topic) else {
                continue;
            };
            let cd_txt = engine
                .session(id)
                .seconds_until_next
                .map_or_else(|| SmolStr::new_static(""), format_countdown_hms);
            set_text_if_changed(
                window,
                slot.countdown_label,
                &mut slot.last_countdown,
                cd_txt,
            );
        }
    }

    fn rebuild_grid_layout(
        &mut self,
        engine: &MarketIndicesEngine,
        locale: Locale,
        cols: usize,
        card_w: f32,
    ) {
        self.layout_items.clear();
        let mut y = GRID_PAD_Y;
        let mut col = 0usize;
        let mut row_active = false;

        for row in engine.projected() {
            match row {
                ProjectedRow::CategoryHeader {
                    code,
                    name,
                    count,
                    collapsed,
                } => {
                    if row_active {
                        y += GRID_CARD_H + GRID_GAP_Y;
                        col = 0;
                        row_active = false;
                    }
                    let label = SmolStr::from(format!("{} ({count})", name.get(locale)));
                    self.layout_items.push(GridLayoutItem::Header {
                        code: code.clone(),
                        label,
                        collapsed: *collapsed,
                        y,
                    });
                    y += GRID_HEADER_H + GRID_GAP_Y;
                }
                ProjectedRow::Item(id) => {
                    let x = GRID_PAD_X + (col as f32) * (card_w + GRID_GAP_X);
                    self.layout_items
                        .push(GridLayoutItem::Card { id: *id, x, y });
                    row_active = true;
                    col += 1;
                    if col >= cols {
                        col = 0;
                        row_active = false;
                        y += GRID_CARD_H + GRID_GAP_Y;
                    }
                }
            }
        }
        if row_active {
            y += GRID_CARD_H + GRID_GAP_Y;
        }
        self.total_height = y.max(0.0);
    }

    pub fn card_slot_count(&self) -> usize {
        self.card_slots.len()
    }

    pub fn visible_card_slot_nodes(&self) -> Vec<NodeId> {
        self.card_slots
            .iter()
            .filter(|s| s.visible)
            .map(|s| s.root)
            .collect()
    }

    pub fn card_slot_topic(&self, idx: usize) -> Option<&MarketIndexTopic> {
        self.card_slots.get(idx).and_then(|s| s.last_topic.as_ref())
    }

    pub fn card_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.card_slots.get(idx).map(|s| s.root)
    }

    pub fn scroll_offset(&self) -> f32 {
        *self.scroll_y.borrow()
    }
}

fn apply_grid_flash_action(
    window: &mut Window,
    theme: &Theme,
    slot: &GridCardSlot,
    action: IndexSlotFlashAction,
    force_styles: bool,
) {
    let p = theme.palette;
    let r = theme.radius.base;
    match action {
        IndexSlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let col = if direction == MarketIndexDirection::Up {
                p.market_up
            } else {
                p.market_down
            };
            let _ = window.set_visual_style(slot.flash_overlay, bg_vis(col, r));
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_scalar(
                Some(slot.flash_overlay),
                PropertyKind::Opacity,
                peak_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        IndexSlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let col = if direction == MarketIndexDirection::Up {
                p.market_up
            } else {
                p.market_down
            };
            let _ = window.set_visual_style(slot.flash_overlay, bg_vis(col, r));
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_scalar(
                Some(slot.flash_overlay),
                PropertyKind::Opacity,
                from_opacity,
                0.0,
                TransitionCurve::Timed {
                    duration_s: remaining_s,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        IndexSlotFlashAction::KeepRunning => {}
        IndexSlotFlashAction::EnsureOff => {
            if force_styles
                || window
                    .node_motion(slot.flash_overlay)
                    .opacity
                    .unwrap_or(0.0)
                    > 0.001
            {
                window.cancel_node_animations(slot.flash_overlay);
                window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
            }
        }
    }
}
