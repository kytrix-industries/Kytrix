use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use kytrix_model::calendar::MarketSessionKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTintColors},
        card_grid::{
            CardGridCardSlot, CardGridConfig, CardGridDragConfig, CardGridDragEvent,
            CardGridDragIndicator, CardGridHandle, CardGridHeaderSlot, CardGridInputRow,
            CardGridSyncCallbacks, CardGridSyncMeta, CardGridSyncParams,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        sparkline::{Sparkline, SparklineData, SparklineHandle, SparklineStyle},
        surface::EmptyState,
        text::{RetainedText, RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{
        ControlSize, IconSize, MarketColorScheme, SurfaceRole, TerminalPalette, TextRole, Theme,
    },
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    engine::{MarketIndicesEngine, ProjectedRow},
    flash::{SlotFlashAction, TickFlashDirection, TickFlashTracker},
    format::{format_change_pct, format_price, format_session_state, format_signed_change},
    model::{CategoryIdx, QuotaStatus, TopicIdx, session_badge_tone},
    scene::resolve_topic_sparkline,
    view::actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
};

pub const CARD_HEIGHT_PX: f32 = 124.0;
pub const CAT_HEADER_HEIGHT_PX: f32 = 26.0;

const PAD_PX: f32 = 8.0;
const CARD_GAP_PX: f32 = 8.0;
const CAT_HEADER_GAP_PX: f32 = 6.0;
const DRAG_THRESHOLD_PX: f32 = 5.0;
const CARD_POOL_OVERSCAN_ROWS: usize = 1;
const MIN_CARD_WIDTH_PX: f32 = 188.0;
const MAX_CARD_WIDTH_PX: f32 = 260.0;
const IDEAL_CARD_WIDTH_PX: f32 = 216.0;
const COMPARE_DOT_PX: f32 = 6.0;
const DRAG_INDICATOR_W_PX: f32 = 2.0;
const CHART_REL_H: f32 = 28.0;

pub fn solve_grid_columns(inner_w: f32, prev_cols: usize) -> (usize, f32) {
    let w = if inner_w.is_finite() {
        inner_w.max(120.0)
    } else {
        320.0
    };
    let max_fit = ((w + CARD_GAP_PX) / (MIN_CARD_WIDTH_PX + CARD_GAP_PX))
        .floor()
        .max(1.0) as usize;
    let min_fit = ((w + CARD_GAP_PX) / (MAX_CARD_WIDTH_PX + CARD_GAP_PX))
        .ceil()
        .max(1.0) as usize;
    let cols = if min_fit <= max_fit {
        if prev_cols >= min_fit && prev_cols <= max_fit {
            prev_cols
        } else if prev_cols == 0 {
            let ideal = ((w + CARD_GAP_PX) / (IDEAL_CARD_WIDTH_PX + CARD_GAP_PX))
                .round()
                .max(1.0) as usize;
            ideal.clamp(min_fit, max_fit)
        } else {
            prev_cols.clamp(min_fit, max_fit)
        }
    } else {
        max_fit
    };
    let card_w =
        ((w - CARD_GAP_PX * (cols.saturating_sub(1) as f32)) / cols as f32).min(MAX_CARD_WIDTH_PX);
    (cols, card_w)
}

#[derive(Clone, Copy, Debug)]
pub struct GridSyncOptions {
    pub scroll_px: f32,
    pub now_s: f64,
    pub reduce_motion: bool,
    pub dragging: Option<(TopicIdx, usize, usize, usize)>,
    pub stage_size: LogicalSize,
}

#[derive(Clone, Debug)]
struct LiveSparkSnapshot {
    prices: Vec<f64>,
    reference: Option<f64>,
    style: SparklineStyle,
}

struct GridActionCtx {
    dragging_flag: Rc<Cell<bool>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

struct CategoryHeaderSlot {
    root: NodeId,
    chevron_icon: NodeId,
    title_lbl: RetainedTextHandle,
    count_lbl: RetainedTextHandle,
    bound_cat: Rc<Cell<Option<CategoryIdx>>>,
    last_collapsed: Option<bool>,
    last_title: SmolStr,
    last_count: usize,
}

impl CardGridHeaderSlot for CategoryHeaderSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        let _ = window.set_layout_style(self.root, cat_header_layout(width_px));
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.bound_cat.set(None);
    }
}

struct GridCardSlot {
    root: NodeId,
    flash_overlay: NodeId,
    drag_handle: NodeId,
    drag_icon: NodeId,
    name_lbl: NodeId,
    compare_dot: NodeId,
    session_badge: BadgeHandle,
    pin_btn: ButtonHandle,
    code_lbl: RetainedTextHandle,
    overflow_badge_slot: NodeId,
    overflow_badge: BadgeHandle,
    price_lbl: NodeId,
    pct_lbl: RetainedTextHandle,
    delta_lbl: RetainedTextHandle,
    sparkline: SparklineHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    drag_handle_visible: bool,
    last_name: SmolStr,
    last_price: SmolStr,
    last_price_color: Option<Color>,
    last_pct_color: Option<Color>,
    last_delta_color: Option<Color>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_pinned: Option<(bool, Locale)>,
    last_compare: Option<bool>,
    last_overflow: Option<(bool, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_spark_key: Option<(u64, u64, MarketColorScheme, u64)>,
    last_spark: Option<LiveSparkSnapshot>,
    fallback_spark_color: Color,
    last_spark_w: f32,
    spark_has_content: bool,
    last_is_zh: bool,
    flash_active: bool,
}

impl CardGridCardSlot for GridCardSlot {
    fn root(&self) -> NodeId {
        self.root
    }

    fn drag_handle(&self) -> Option<NodeId> {
        Some(self.drag_handle)
    }

    fn apply_width(&mut self, window: &mut Window, width_px: f32) {
        let _ = window.set_layout_style(self.root, card_layout(width_px));
        let chart_w = (width_px - 20.0).max(4.0);
        if (self.last_spark_w - chart_w).abs() > 0.1 {
            if let Some(snap) = &self.last_spark {
                let data = SparklineData::new(&snap.prices).reference(snap.reference);
                self.sparkline
                    .set_width_paint_only(window, px(chart_w), data, snap.style);
            } else {
                self.sparkline.set_width_paint_only(
                    window,
                    px(chart_w),
                    SparklineData::new(&[]),
                    SparklineStyle::line(self.fallback_spark_color),
                );
            }
            self.last_spark_w = chart_w;
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.bound_topic.set(None);
        if self.flash_active {
            self.flash_active = false;
            window.cancel_node_animations(self.flash_overlay);
            window.animate_color(
                Some(self.flash_overlay),
                PropertyKind::Fill,
                Color::TRANSPARENT,
                Color::TRANSPARENT,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
        }
    }
}

pub struct GridViewDom {
    grid: CardGridHandle<CategoryIdx, TopicIdx, CategoryHeaderSlot, GridCardSlot>,
    action_ctx: Rc<RefCell<Option<GridActionCtx>>>,
    empty_wrap: NodeId,
    empty_title_node: NodeId,
    empty_visible: bool,
    last_empty_text: SmolStr,
    input_rows_scratch: Vec<CardGridInputRow<CategoryIdx, TopicIdx>>,
    header_meta_scratch: Vec<(CategoryIdx, usize, bool)>,
    visible_topics_scratch: Vec<Option<TopicIdx>>,
    prev_topics_scratch: Vec<Option<TopicIdx>>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    sparkline_updates_total: u64,
    last_proj_ver: u64,
    last_data_ver: u64,
    last_sync_locale: Option<Locale>,
    last_sync_scheme: Option<MarketColorScheme>,
    drag_indicator_visible: bool,
    visible: bool,
}

impl GridViewDom {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let dragging_flag = Rc::new(Cell::new(false));
        let action_ctx = Rc::new(RefCell::new(Some(GridActionCtx {
            dragging_flag: Rc::clone(&dragging_flag),
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
        })));

        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();
        let a_rs = Rc::clone(actions);
        let d_rs = dispatcher.clone();
        let a_dg = Rc::clone(actions);
        let d_dg = dispatcher.clone();
        let df_dg = Rc::clone(&dragging_flag);
        let a_ck = Rc::clone(actions);
        let d_ck = dispatcher.clone();

        let cfg = CardGridConfig {
            a11y_label: SmolStr::new_static("Market indices grid"),
            padding_px: PAD_PX,
            card_gap_px: CARD_GAP_PX,
            header_gap_px: CAT_HEADER_GAP_PX,
            card_height_px: CARD_HEIGHT_PX,
            header_height_px: CAT_HEADER_HEIGHT_PX,
            overscan_rows: CARD_POOL_OVERSCAN_ROWS,
            column_solver: solve_grid_columns,
            drag: Some(CardGridDragConfig {
                body_threshold_px: DRAG_THRESHOLD_PX,
                handle_threshold_px: 0.0,
                indicator_width_px: DRAG_INDICATOR_W_PX,
                on_event: Rc::new(move |ev| match ev {
                    CardGridDragEvent::Started {
                        source,
                        pointer_pos,
                    } => {
                        df_dg.set(true);
                        push_action(
                            &a_dg,
                            &d_dg,
                            ViewAction::BeginDrag {
                                source,
                                target_kind: DragSurfaceKind::Grid,
                                pointer_pos,
                            },
                        );
                    }
                    CardGridDragEvent::Moved { pointer_pos, .. } => {
                        push_action(&a_dg, &d_dg, ViewAction::MoveDrag(pointer_pos));
                    }
                    CardGridDragEvent::Committed { pointer_pos, .. } => {
                        df_dg.set(false);
                        push_action(&a_dg, &d_dg, ViewAction::EndDrag(pointer_pos));
                    }
                    CardGridDragEvent::Cancelled { .. } => {
                        df_dg.set(false);
                        push_action(&a_dg, &d_dg, ViewAction::CancelDrag);
                    }
                }),
                on_click: Some(Rc::new(move |topic| {
                    push_action(&a_ck, &d_ck, ViewAction::InspectTopic(topic));
                })),
            }),
            on_scroll: Some(Rc::new(move |next_px| {
                push_action(&a_sc, &d_sc, ViewAction::ScrollGridPx(next_px));
            })),
            on_viewport_resized: Some(Rc::new(move || {
                push_action(&a_rs, &d_rs, ViewAction::GridViewportResized);
            })),
        };

        let grid = CardGridHandle::mount(ctx, parent, cfg);
        let empty_wrap = ctx.mount_box(
            grid.viewport(),
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_title = lang.text("widget.market_indices.empty_no_matches");
        let empty_root = EmptyState::new(empty_title.clone())
            .icon(Some(IconName::Search))
            .mount(ctx, empty_wrap);
        let empty_title_node = ctx
            .window
            .children(empty_root)
            .into_iter()
            .last()
            .expect("empty state title node");

        Self {
            grid,
            action_ctx,
            empty_wrap,
            empty_title_node,
            empty_visible: false,
            last_empty_text: empty_title,
            input_rows_scratch: Vec::with_capacity(64),
            header_meta_scratch: Vec::with_capacity(16),
            visible_topics_scratch: Vec::with_capacity(64),
            prev_topics_scratch: Vec::with_capacity(64),
            flash_actions_scratch: Vec::with_capacity(64),
            sparkline_updates_total: 0,
            last_proj_ver: 0,
            last_data_ver: u64::MAX,
            last_sync_locale: None,
            last_sync_scheme: None,
            drag_indicator_visible: false,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.grid.root()
    }

    pub const fn viewport(&self) -> NodeId {
        self.grid.viewport()
    }

    pub fn visible_sparkline_nodes(&self) -> Vec<(NodeId, NodeId)> {
        let mut out = Vec::new();
        self.grid.for_each_active_card_slot(|_, slot, _| {
            out.push((slot.root, slot.sparkline.node()));
        });
        out
    }

    pub const fn sparkline_updates_total(&self) -> u64 {
        self.sparkline_updates_total
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.grid.drag_indicator_node()
    }

    pub fn mounted_card_slots(&self) -> usize {
        self.grid.mounted_card_slots()
    }

    pub fn total_content_height(&self) -> f32 {
        self.grid.total_content_height()
    }

    pub fn viewport_height(&self) -> f32 {
        self.grid.viewport_height()
    }

    pub fn max_scroll_px(&self) -> f32 {
        self.grid.max_scroll_px()
    }

    pub fn item_rect(&self, visible_pos: usize) -> Option<LogicalRect> {
        self.grid.item_rect(visible_pos)
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        self.visible = visible;
        self.grid.set_visible(window, visible);
        if !visible {
            self.drag_indicator_visible = false;
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        self.grid.attach_escape_handler(window, body_root);
    }

    pub fn cancel_drag(&mut self, window: &mut Window) {
        if let Some(ctx) = self.action_ctx.borrow().as_ref() {
            ctx.dragging_flag.set(false);
        }
        self.drag_indicator_visible = false;
        self.grid.cancel_drag(window);
    }

    pub fn target_vis_pos_from_point(
        &self,
        window: &Window,
        engine: &MarketIndicesEngine,
        band_idx: usize,
        scroll_px: f32,
        point: LogicalPoint,
    ) -> Option<usize> {
        let band = engine.projection().bands.get(band_idx)?;
        self.grid
            .target_vis_pos_from_point(window, band.start..band.end, scroll_px, point)
    }

    pub fn sync_drag_indicator(
        &mut self,
        window: &mut Window,
        engine: Option<&MarketIndicesEngine>,
        drag: Option<(TopicIdx, usize, usize, usize, f32)>,
    ) {
        let mapped = drag.map(
            |(source, band_idx, source_vis_pos, target_vis_pos, scroll_px)| {
                let band_range = engine
                    .and_then(|e| e.projection().bands.get(band_idx))
                    .map_or(0..0, |b| b.start..b.end);
                CardGridDragIndicator {
                    source,
                    band_range,
                    source_vis_pos,
                    target_vis_pos,
                    scroll_px,
                }
            },
        );
        self.drag_indicator_visible = mapped.is_some();
        self.grid.sync_drag_indicator(window, mapped);
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        flash: &mut TickFlashTracker,
        opts: GridSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let cur_win_vp = ctx.window.viewport();
        let scheme = ctx.theme.config.market_scheme;
        if self.grid.is_stale_window_resize(cur_win_vp)
            && self.last_proj_ver == engine.projection_version()
            && self.last_proj_ver != 0
            && self.last_data_ver == engine.data_version()
            && self.last_sync_locale == Some(lang.current())
            && self.last_sync_scheme == Some(scheme)
            && !flash.has_active(opts.now_s, opts.reduce_motion)
            && opts.dragging.is_none()
            && !self.drag_indicator_visible
        {
            return;
        }

        let proj_ver = engine.projection_version();
        let proj_changed = self.last_proj_ver != proj_ver || proj_ver == 0;
        let visible_item_count = engine.projection().visible_items.len();
        if proj_changed {
            self.last_proj_ver = proj_ver;
            self.input_rows_scratch.clear();
            self.header_meta_scratch.clear();
            for &prow in &engine.projection().rows {
                match prow {
                    ProjectedRow::CategoryHeader {
                        category,
                        count,
                        collapsed,
                    } => {
                        self.input_rows_scratch
                            .push(CardGridInputRow::Header { key: category });
                        self.header_meta_scratch.push((category, count, collapsed));
                    }
                    ProjectedRow::Item {
                        topic,
                        band_idx,
                        visible_pos,
                    } => {
                        self.input_rows_scratch.push(CardGridInputRow::Item {
                            key: topic,
                            band_id: band_idx,
                            visible_pos,
                        });
                    }
                }
            }
        }

        let is_empty = self.input_rows_scratch.is_empty();
        if is_empty {
            let msg = lang.text("widget.market_indices.empty_no_matches");
            if !self.empty_visible || self.last_empty_text != msg {
                self.empty_visible = true;
                self.last_empty_text = msg.clone();
                ctx.set_text(self.empty_title_node, msg);
                ctx.set_layout_style(
                    self.empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .absolute()
                        .inset_all(px(0.0))
                        .align_center()
                        .justify_center(),
                );
            }
        } else if self.empty_visible {
            self.empty_visible = false;
            ctx.set_layout_style(self.empty_wrap, LayoutStyle::default().display_none());
        }

        let palette_hash = palette_spark_hash(&ctx.theme.palette, scheme);
        let can_reorder_global = engine.config.sort.is_none() && !engine.has_active_filter();
        let is_zh = lang.current() == Locale::ZhCn;
        let action_ctx = Rc::clone(&self.action_ctx);
        let header_meta = &self.header_meta_scratch;
        let mut spark_updates_delta = 0u64;

        let outcome = self.grid.sync(
            ctx,
            CardGridSyncParams {
                input_rows: &self.input_rows_scratch,
                visible_item_count,
                scroll_px: opts.scroll_px,
                fallback_stage_size: opts.stage_size,
                force_layout_rebuild: proj_changed,
            },
            CardGridSyncCallbacks {
                mount_header: |c: &mut UiContext<'_>, parent: NodeId, width: f32| {
                    mount_category_header_slot(c, parent, width, &action_ctx)
                },
                mount_card: |c: &mut UiContext<'_>, parent: NodeId, card_w: f32, _card_h: f32| {
                    mount_card_slot(c, parent, card_w, &action_ctx)
                },
                bind_header: |win: &mut Window,
                              theme: &Theme,
                              &cat: &CategoryIdx,
                              slot: &mut CategoryHeaderSlot,
                              _reused: bool| {
                    if let Some(&(_, count, collapsed)) =
                        header_meta.iter().find(|&&(c, _, _)| c == cat)
                    {
                        sync_header_slot(
                            win,
                            theme,
                            slot,
                            HeaderSyncArgs {
                                lang,
                                engine,
                                category: cat,
                                count,
                                collapsed,
                            },
                        );
                    }
                },
                bind_card: |win: &mut Window,
                            theme: &Theme,
                            meta: CardGridSyncMeta<TopicIdx>,
                            slot: &mut GridCardSlot| {
                    let can_drag = can_reorder_global
                        && engine
                            .projection()
                            .bands
                            .get(meta.band_id)
                            .is_some_and(|b| b.end.saturating_sub(b.start) >= 2);
                    if sync_card_slot(
                        win,
                        theme,
                        slot,
                        CardSyncArgs {
                            lang,
                            is_zh,
                            engine,
                            meta,
                            can_drag,
                            palette_hash,
                        },
                    ) {
                        spark_updates_delta = spark_updates_delta.wrapping_add(1);
                    }
                    can_drag
                },
            },
        );
        self.sparkline_updates_total = self
            .sparkline_updates_total
            .wrapping_add(spark_updates_delta);

        let total_slots = self.grid.mounted_card_slots();
        self.visible_topics_scratch.clear();
        self.visible_topics_scratch.resize(total_slots, None);
        if self.prev_topics_scratch.len() < total_slots {
            self.prev_topics_scratch.resize(total_slots, None);
        }
        self.grid.for_each_active_card_slot(|slot_idx, _, topic| {
            if let Some(cell) = self.visible_topics_scratch.get_mut(slot_idx) {
                *cell = Some(topic);
            }
        });

        flash.reconcile_slots(
            &self.visible_topics_scratch,
            &self.prev_topics_scratch,
            opts.now_s,
            opts.reduce_motion,
            &mut self.flash_actions_scratch,
        );

        let flash_actions = &self.flash_actions_scratch;
        let theme_ref = &ctx.theme;
        let win_ref = &mut *ctx.window;
        self.grid
            .for_each_card_slot_mut(|slot_idx, card, active, _| {
                if active {
                    let action = flash_actions
                        .get(slot_idx)
                        .copied()
                        .unwrap_or(SlotFlashAction::EnsureOff);
                    apply_card_flash(win_ref, theme_ref, card, action);
                }
            });

        self.prev_topics_scratch.clear();
        self.prev_topics_scratch
            .extend_from_slice(&self.visible_topics_scratch);

        self.last_data_ver = engine.data_version();
        self.last_sync_locale = Some(lang.current());
        self.last_sync_scheme = Some(scheme);

        if opts.dragging.is_some() || self.drag_indicator_visible {
            let drag_tuple = opts.dragging.map(|(topic, band_idx, src_pos, tgt_pos)| {
                (topic, band_idx, src_pos, tgt_pos, outcome.scroll_y)
            });
            self.sync_drag_indicator(ctx.window, Some(engine), drag_tuple);
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        self.grid.sync_theme(ctx.window, &ctx.theme);
        let p = ctx.theme.palette;
        let theme = &ctx.theme;
        let win = &mut *ctx.window;
        self.grid.for_each_header_slot_mut(|hdr, _| {
            win.set_state_style(hdr.root, cat_header_state_style(theme));
            hdr.title_lbl.sync_theme(win, theme, p.text_secondary);
            hdr.count_lbl.sync_theme(win, theme, p.text_muted);
            hdr.last_collapsed = None;
            hdr.last_title = SmolStr::new_static("");
            hdr.last_count = usize::MAX;
        });
        self.grid.for_each_card_slot_mut(|_, card, _, _| {
            win.set_state_style(card.root, card_state_style(theme));
            card.pin_btn.sync_theme(win, theme);
            Icon::new(IconName::DotsSixVertical)
                .icon_size(IconSize::Xs)
                .color(p.text_muted)
                .update_node(win, card.drag_icon, p.text_muted);
            let _ = win.set_visual_style(
                card.compare_dot,
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(theme.radius.pill),
            );
            card.code_lbl.sync_theme(win, theme, p.text_primary);
            card.pct_lbl.sync_theme(win, theme, p.text_muted);
            card.delta_lbl.sync_theme(win, theme, p.text_muted);
            card.fallback_spark_color = p.text_muted;
            card.last_name = SmolStr::new_static("");
            card.last_price = SmolStr::new_static("");
            card.last_price_color = None;
            card.last_pct_color = None;
            card.last_delta_color = None;
            card.last_session = None;
            card.last_pinned = None;
            card.last_compare = None;
            card.last_overflow = None;
            card.last_quote_ver = u64::MAX;
            card.last_scheme = None;
            card.last_spark_key = None;
            card.last_spark = None;
        });
        let empty_msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_empty_text = empty_msg.clone();
        ctx.set_text(self.empty_title_node, empty_msg);
        let _ = engine;
    }
}

fn mount_category_header_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    width_px: f32,
    action_ctx: &Rc<RefCell<Option<GridActionCtx>>>,
) -> CategoryHeaderSlot {
    let p = ctx.theme.palette;
    let root = ctx.mount_box(
        parent,
        cat_header_layout(width_px),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.window
        .set_state_style(root, cat_header_state_style(&ctx.theme));

    let chevron_icon = Icon::new(IconName::ChevronDown)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, root);
    ctx.window.set_pointer_transparent(chevron_icon, true);

    let title_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::SectionTitle,
        p.text_secondary,
    )
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Ellipsis)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    )
    .mount(ctx, root, "");

    let count_lbl = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width(px(40.0)).flex_shrink(0.0))
        .mount(ctx, root, "");

    let bound_cat: Rc<Cell<Option<CategoryIdx>>> = Rc::new(Cell::new(None));
    let bc = Rc::clone(&bound_cat);
    let act = Rc::clone(action_ctx);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        if matches!(
            ev.event,
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            } | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            }
        ) && let Some(cat) = bc.get()
            && let Some(g) = act.borrow().as_ref()
        {
            push_action(
                &g.actions,
                &g.dispatcher,
                ViewAction::ToggleCategoryCollapse(cat),
            );
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    CategoryHeaderSlot {
        root,
        chevron_icon,
        title_lbl,
        count_lbl,
        bound_cat,
        last_collapsed: None,
        last_title: SmolStr::new_static(""),
        last_count: usize::MAX,
    }
}

struct HeaderSyncArgs<'a> {
    lang: &'a LanguageState,
    engine: &'a MarketIndicesEngine,
    category: CategoryIdx,
    count: usize,
    collapsed: bool,
}

fn sync_header_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut CategoryHeaderSlot,
    args: HeaderSyncArgs<'_>,
) {
    let HeaderSyncArgs {
        lang,
        engine,
        category,
        count,
        collapsed,
    } = args;
    let p = theme.palette;
    slot.bound_cat.set(Some(category));

    if slot.last_collapsed != Some(collapsed) {
        slot.last_collapsed = Some(collapsed);
        let icon = if collapsed {
            IconName::ChevronRight
        } else {
            IconName::ChevronDown
        };
        Icon::new(icon)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .update_node(window, slot.chevron_icon, p.text_muted);
        window.set_a11y_expanded(slot.root, Some(!collapsed));
    }

    let title = engine.category(category).map_or("", |c| {
        if lang.current() == Locale::ZhCn && !c.name.zh.is_empty() {
            c.name.zh.as_str()
        } else {
            c.name.en.as_str()
        }
    });

    if slot.last_title.as_str() != title || slot.last_count != count {
        slot.last_title = SmolStr::new(title);
        slot.last_count = count;
        let _ = slot.title_lbl.set_text(window, title);
        let cnt_txt = format_smolstr!("({count})");
        let _ = slot.count_lbl.set_text(window, cnt_txt.as_str());
        window.set_a11y_label(slot.root, format_smolstr!("{title} ({count})"));
    }
}

fn mount_card_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    card_w: f32,
    action_ctx: &Rc<RefCell<Option<GridActionCtx>>>,
) -> GridCardSlot {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_surface(parent, SurfaceRole::SectionCard, card_layout(card_w));
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.window
        .set_state_style(root, card_state_style(&ctx.theme));

    let flash_overlay = ctx.mount_box(
        root,
        LayoutStyle::default().absolute().inset_all(px(0.0)),
        VisualStyle::default()
            .with_background(Color::TRANSPARENT)
            .with_radius(ctx.theme.radius.base),
    );
    ctx.window.set_pointer_transparent(flash_overlay, true);
    ctx.set_a11y_hidden(flash_overlay, true);

    let top_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(20.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_row, true);

    let top_left = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_left, true);

    let drag_handle = ctx.mount_box(top_left, drag_handle_layout(), VisualStyle::default());
    ctx.set_local_layer(drag_handle, LocalLayer::Overlay);
    ctx.set_cursor(drag_handle, Cursor::Grab);
    ctx.set_a11y_hidden(drag_handle, true);
    let drag_icon = Icon::new(IconName::DotsSixVertical)
        .icon_size(IconSize::Xs)
        .color(p.text_muted)
        .mount(ctx, drag_handle);
    ctx.window.set_pointer_transparent(drag_icon, true);

    let code_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::ControlLabel,
        p.text_primary,
    )
    .tabular(false)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Ellipsis)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
    )
    .mount(ctx, top_left, "");

    let compare_dot = ctx.mount_box(
        top_left,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(ctx.theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(compare_dot, true);
    ctx.set_a11y_hidden(compare_dot, true);

    let top_right = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(top_right, true);

    let session_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .fixed_width(px(60.0))
        .mount(ctx, top_right);
    ctx.window
        .set_pointer_transparent(session_badge.root(), true);

    let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));

    let bt_pin = Rc::clone(&bound_topic);
    let act_pin = Rc::clone(action_ctx);
    let pin_btn = Button::icon(IconName::Pin, "Pin")
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .icon_size(IconSize::Xs.px())
        .tint_colors(ButtonTintColors::muted(&ctx.theme))
        .mount_with(ctx, top_right, move || {
            if let Some(topic) = bt_pin.get()
                && let Some(g) = act_pin.borrow().as_ref()
            {
                push_action(&g.actions, &g.dispatcher, ViewAction::TogglePin(topic));
            }
        });
    ctx.window
        .on_event(pin_btn.root(), EventPhase::Target, |ev, _| {
            if matches!(
                ev.event,
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            ) {
                return Propagation::Stop;
            }
            Propagation::Continue
        });

    let sub_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(16.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(sub_row, true);

    let name_lbl = ctx.mount_text_styled(
        sub_row,
        SmolStr::new_static(""),
        card_name_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(name_lbl, true);

    let overflow_badge_slot = ctx.mount_box(
        sub_row,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    ctx.window
        .set_pointer_transparent(overflow_badge_slot, true);
    let overflow_badge = Badge::new("")
        .tone(BadgeTone::Warning)
        .mount(ctx, overflow_badge_slot);
    ctx.window
        .set_pointer_transparent(overflow_badge.root(), true);

    let mid_row = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(28.0))
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(mid_row, true);

    let price_lbl = ctx.mount_text_styled(
        mid_row,
        SmolStr::new_static("--"),
        card_price_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0)),
    );
    ctx.window.set_pointer_transparent(price_lbl, true);

    let change_col = ctx.mount_box(
        mid_row,
        LayoutStyle::default()
            .column()
            .width(px(64.0))
            .flex_shrink(0.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(change_col, true);

    let pct_lbl = RetainedText::new(
        RetainedTextMode::FixedBox,
        TextRole::NumericCompact,
        p.text_muted,
    )
    .tabular(true)
    .align(TextAlign::End)
    .wrap(TextWrap::NoWrap)
    .overflow(TextOverflow::Clip)
    .max_lines(Some(1))
    .pointer_transparent(true)
    .layout(LayoutStyle::default().width_percent(1.0).flex_shrink(0.0))
    .mount(ctx, change_col, "--");

    let delta_lbl = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
        .tabular(true)
        .align(TextAlign::End)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().width_percent(1.0).flex_shrink(0.0))
        .mount(ctx, change_col, "--");

    let init_spark_w = (card_w - 20.0).max(4.0);
    let sparkline = Sparkline::new(px(init_spark_w), px(CHART_REL_H), p.text_muted)
        .fill_width(true)
        .mount(ctx, root, SparklineData::new(&[]));

    let bt_card = Rc::clone(&bound_topic);
    let act_card = Rc::clone(action_ctx);
    ctx.window
        .on_event(root, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                if let Some(g) = act_card.borrow().as_ref()
                    && !g.dragging_flag.get()
                    && let Some(topic) = bt_card.get()
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::HoverTopic {
                            topic: Some(topic),
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                if let Some(g) = act_card.borrow().as_ref()
                    && !g.dragging_flag.get()
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::HoverTopic {
                            topic: None,
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                if let Some(topic) = bt_card.get()
                    && let Some(g) = act_card.borrow().as_ref()
                {
                    push_action(
                        &g.actions,
                        &g.dispatcher,
                        ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            } => {
                if let Some(topic) = bt_card.get()
                    && let Some(g) = act_card.borrow().as_ref()
                {
                    push_action(&g.actions, &g.dispatcher, ViewAction::InspectTopic(topic));
                    return Propagation::Stop;
                }
                Propagation::Continue
            }
            _ => Propagation::Continue,
        });

    GridCardSlot {
        root,
        flash_overlay,
        drag_handle,
        drag_icon,
        name_lbl,
        compare_dot,
        session_badge,
        pin_btn,
        code_lbl,
        overflow_badge_slot,
        overflow_badge,
        price_lbl,
        pct_lbl,
        delta_lbl,
        sparkline,
        bound_topic,
        drag_handle_visible: true,
        last_name: SmolStr::new_static(""),
        last_price: SmolStr::new_static("--"),
        last_price_color: None,
        last_pct_color: None,
        last_delta_color: None,
        last_session: None,
        last_pinned: None,
        last_compare: Some(false),
        last_overflow: None,
        last_quote_ver: u64::MAX,
        last_scheme: None,
        last_spark_key: None,
        last_spark: None,
        fallback_spark_color: p.text_muted,
        last_spark_w: init_spark_w,
        spark_has_content: false,
        last_is_zh: false,
        flash_active: false,
    }
}

struct CardSyncArgs<'a> {
    lang: &'a LanguageState,
    is_zh: bool,
    engine: &'a MarketIndicesEngine,
    meta: CardGridSyncMeta<TopicIdx>,
    can_drag: bool,
    palette_hash: u64,
}

fn sync_card_slot(
    window: &mut Window,
    theme: &Theme,
    slot: &mut GridCardSlot,
    args: CardSyncArgs<'_>,
) -> bool {
    let CardSyncArgs {
        lang,
        is_zh,
        engine,
        meta,
        can_drag,
        palette_hash,
    } = args;
    let Some(rec) = engine.topic(meta.key) else {
        return false;
    };

    let p = theme.palette;
    let rebind = !meta.reused || slot.bound_topic.get() != Some(meta.key);
    slot.bound_topic.set(Some(meta.key));

    if slot.drag_handle_visible != can_drag {
        slot.drag_handle_visible = can_drag;
        window.set_pointer_transparent(slot.drag_handle, !can_drag);
        let _ =
            window.set_node_opacity_paint_only(slot.drag_handle, if can_drag { 1.0 } else { 0.0 });
    }

    let mut a11y_needs_update = false;
    if slot.code_lbl.set_text(window, rec.code.as_str()) != RetainedTextUpdate::Unchanged {
        a11y_needs_update = true;
    }

    if rebind || slot.last_is_zh != is_zh || slot.last_name.is_empty() {
        slot.last_is_zh = is_zh;
        let name = SmolStr::new(rec.localized_name(is_zh));
        if slot.last_name != name {
            slot.last_name = name.clone();
            let _ = window.set_text_content_paint_only(
                slot.name_lbl,
                TextContent::styled(name, card_name_style(theme, p.text_muted)),
            );
            a11y_needs_update = true;
        }
    }

    if a11y_needs_update {
        window.set_a11y_label(
            slot.root,
            format_smolstr!("{} ({})", slot.last_name, slot.code_lbl.last_text()),
        );
    }

    if slot.last_compare != Some(rec.in_compare) {
        slot.last_compare = Some(rec.in_compare);
        let _ = window.set_layout_style(
            slot.compare_dot,
            if rec.in_compare {
                LayoutStyle::default()
                    .size(px(COMPARE_DOT_PX), px(COMPARE_DOT_PX))
                    .flex_shrink(0.0)
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }

    let locale = lang.current();
    let pin_key = (rec.pinned, locale);
    if slot.last_pinned != Some(pin_key) {
        slot.last_pinned = Some(pin_key);
        slot.pin_btn.set_active(window, rec.pinned, theme);
        let pin_icon = if rec.pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        let pin_tip = lang.text(if rec.pinned {
            "widget.market_indices.context.unpin"
        } else {
            "widget.market_indices.context.pin"
        });
        slot.pin_btn.set_icon(window, pin_icon, theme);
        slot.pin_btn.set_label(window, pin_tip.clone());
        window.set_tooltip(slot.pin_btn.root(), Some(pin_tip));
        slot.pin_btn.set_tint_colors(
            window,
            Some(if rec.pinned {
                ButtonTintColors::accent(theme)
            } else {
                ButtonTintColors::muted(theme)
            }),
            theme,
        );
    }

    let session_key = (rec.session.status, locale);
    if slot.last_session != Some(session_key) {
        slot.last_session = Some(session_key);
        slot.session_badge.set_content(
            window,
            format_session_state(lang, rec.session.status),
            session_badge_tone(rec.session.status),
            theme,
        );
    }

    let is_overflow = rec.quota == QuotaStatus::Overflow;
    let overflow_key = (is_overflow, locale);
    if slot.last_overflow != Some(overflow_key) {
        let prev_is_overflow = slot.last_overflow.map(|(ov, _)| ov);
        slot.last_overflow = Some(overflow_key);
        if is_overflow {
            if prev_is_overflow != Some(true) {
                let _ = window.set_layout_style(
                    slot.overflow_badge_slot,
                    LayoutStyle::default().row().align_center().flex_shrink(0.0),
                );
            }
            slot.overflow_badge.set_content(
                window,
                lang.text("widget.market_indices.quota_overflow_badge"),
                BadgeTone::Warning,
                theme,
            );
        } else if prev_is_overflow != Some(false) {
            let _ = window.set_layout_style(
                slot.overflow_badge_slot,
                LayoutStyle::default().display_none(),
            );
        }
    }

    let quote_ver = rec.quote.map_or(0, |q| q.version);
    let scheme = theme.config.market_scheme;
    if rebind || slot.last_quote_ver != quote_ver || slot.last_scheme != Some(scheme) {
        slot.last_quote_ver = quote_ver;
        slot.last_scheme = Some(scheme);

        let (price_txt, pct_txt, delta_txt, price_col, delta_col) = if let Some(q) = rec.quote {
            let dir_col = match q.direction {
                crate::model::MoveDirection::Up => p.market_up,
                crate::model::MoveDirection::Down => p.market_down,
                crate::model::MoveDirection::Flat => p.text_secondary,
            };
            let p_col = match q.direction {
                crate::model::MoveDirection::Up => p.market_up,
                crate::model::MoveDirection::Down => p.market_down,
                crate::model::MoveDirection::Flat => p.text_primary,
            };
            (
                format_price(q.last_price, rec.clamped_decimals(), rec.asset_class),
                format_change_pct(q.change_pct),
                format_signed_change(q.delta, rec.clamped_decimals(), rec.asset_class),
                p_col,
                dir_col,
            )
        } else {
            let muted = p.text_muted;
            (
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                muted,
                muted,
            )
        };

        if slot.last_price_color != Some(price_col) {
            slot.last_price_color = Some(price_col);
            slot.last_price = price_txt.clone();
            let _ = window.set_text_content_paint_only(
                slot.price_lbl,
                TextContent::styled(price_txt, card_price_style(theme, price_col)),
            );
        } else if slot.last_price != price_txt {
            slot.last_price = price_txt.clone();
            let _ = window.set_text_paint_only(slot.price_lbl, price_txt);
        }

        if slot.last_pct_color != Some(delta_col) {
            slot.last_pct_color = Some(delta_col);
            let _ = slot
                .pct_lbl
                .set_text_and_color(window, pct_txt.as_str(), delta_col);
        } else {
            let _ = slot.pct_lbl.set_text(window, pct_txt.as_str());
        }

        if slot.last_delta_color != Some(delta_col) {
            slot.last_delta_color = Some(delta_col);
            let _ = slot
                .delta_lbl
                .set_text_and_color(window, delta_txt.as_str(), delta_col);
        } else {
            let _ = slot.delta_lbl.set_text(window, delta_txt.as_str());
        }
    }

    let chart_w = (meta.card_w - 20.0).max(4.0);
    let spark_quote_sig = if rec.intraday.prices.len() >= 2 {
        let pos_bit = u64::from(rec.quote.is_none_or(|q| q.change_pct >= 0.0));
        let allow_non_pos =
            rec.asset_class == kytrix_model::domains::MarketIndexAssetClass::BondYield;
        let intra_ref_ok = rec.intraday.prev_close_price.is_finite()
            && (allow_non_pos || rec.intraday.prev_close_price > 0.0);
        let ref_bits = if intra_ref_ok {
            0u64
        } else {
            rec.quote.map_or(0, |q| q.prev_close_price.to_bits())
        };
        (ref_bits & !1u64) | pos_bit
    } else {
        quote_ver
    };
    let spark_key = (rec.intraday.version, spark_quote_sig, scheme, palette_hash);
    let width_changed = (slot.last_spark_w - chart_w).abs() > 0.1;
    let data_changed = rebind || slot.last_spark_key != Some(spark_key);
    if width_changed || data_changed {
        let sp = resolve_topic_sparkline(rec, &p);
        if sp.is_empty() {
            slot.last_spark = None;
            if width_changed {
                slot.sparkline.set_width_paint_only(
                    window,
                    px(chart_w),
                    SparklineData::new(&[]),
                    sp.style,
                );
            } else if slot.spark_has_content {
                slot.sparkline.clear(window);
            }
            slot.spark_has_content = false;
        } else {
            if let Some(existing) = slot.last_spark.as_mut() {
                existing.prices.clear();
                existing.prices.extend_from_slice(sp.values());
                existing.reference = sp.reference;
                existing.style = sp.style;
            } else {
                slot.last_spark = Some(LiveSparkSnapshot {
                    prices: sp.values().to_vec(),
                    reference: sp.reference,
                    style: sp.style,
                });
            }
            if width_changed {
                slot.sparkline
                    .set_width_paint_only(window, px(chart_w), sp.data(), sp.style);
            } else {
                slot.sparkline.update(window, sp.data(), sp.style);
            }
            slot.spark_has_content = true;
        }
        slot.last_spark_w = chart_w;
        slot.last_spark_key = Some(spark_key);
        return true;
    }
    false
}

fn apply_card_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut GridCardSlot,
    action: SlotFlashAction,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            direction,
            peak_opacity,
            duration_s,
        } => {
            let col = theme
                .market_color(direction == TickFlashDirection::Up)
                .with_opacity(peak_opacity);
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_color(
                Some(slot.flash_overlay),
                PropertyKind::Fill,
                col,
                Color::TRANSPARENT,
                duration_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::KeepRunning => {
            slot.flash_active = true;
        }
        SlotFlashAction::TransferRemaining {
            direction,
            from_opacity,
            remaining_s,
        } => {
            let col = theme
                .market_color(direction == TickFlashDirection::Up)
                .with_opacity(from_opacity);
            window.cancel_node_animations(slot.flash_overlay);
            window.animate_color(
                Some(slot.flash_overlay),
                PropertyKind::Fill,
                col,
                Color::TRANSPARENT,
                remaining_s,
                Easing::EaseOut,
                RepeatMode::Once,
                0.0,
            );
            slot.flash_active = true;
        }
        SlotFlashAction::EnsureOff => {
            if slot.flash_active {
                slot.flash_active = false;
                window.cancel_node_animations(slot.flash_overlay);
                window.animate_color(
                    Some(slot.flash_overlay),
                    PropertyKind::Fill,
                    Color::TRANSPARENT,
                    Color::TRANSPARENT,
                    0.0,
                    Easing::Linear,
                    RepeatMode::Once,
                    0.0,
                );
            }
        }
    }
}

fn cat_header_layout(width_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(width_px), px(CAT_HEADER_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(6.0), px(0.0))
        .overflow_hidden()
}

fn cat_header_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn drag_handle_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .size(px(14.0), px(18.0))
        .align_center()
        .justify_center()
        .flex_shrink(0.0)
}

fn card_layout(card_w: f32) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .size(px(card_w), px(CARD_HEIGHT_PX))
        .padding(LogicalEdges::all(px(10.0)))
        .gap(px(0.0), px(4.0))
        .overflow_hidden()
}

fn card_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(p.section_card))
        .with_hover(StateStyleTarget::default().with_fill(p.control_hover))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn card_name_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn card_price_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::DisplayKpi, color);
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

#[inline(always)]
fn fnv_mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x100000001b3)
}

#[inline(always)]
fn color_key_u64(color: Color) -> u64 {
    u32::from_le_bytes(color.to_srgb_u8()) as u64
}

#[inline(always)]
fn palette_spark_hash(p: &TerminalPalette, scheme: MarketColorScheme) -> u64 {
    let scheme_u8: u64 = match scheme {
        MarketColorScheme::International => 0,
        MarketColorScheme::Asia => 1,
    };
    let mut h = 0xcbf29ce484222325u64;
    h = fnv_mix(h, scheme_u8);
    h = fnv_mix(h, color_key_u64(p.market_up));
    h = fnv_mix(h, color_key_u64(p.market_down));
    h = fnv_mix(h, color_key_u64(p.text_muted));
    fnv_mix(h, color_key_u64(p.divider))
}
