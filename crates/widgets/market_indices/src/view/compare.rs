use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use kytrix_model::{calendar::MarketSessionKind, domains::MarketIndexAssetClass};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::{Badge, BadgeHandle, BadgeTone},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::{KeyCode, PointerButton},
    finance::plot_frame::PlotRect,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{CompareAxis, MAX_COMPARE_TOPICS, SortColumn, SortDirection, TableSort},
    engine::MarketIndicesEngine,
    format::{
        format_change_pct, format_compare_value, format_price, format_session_state,
        format_signed_change,
    },
    model::{MoveDirection, TopicIdx, session_badge_tone},
    scene::{
        ComparePlotData, CompareSeriesInput, CompareYAxisMode, build_compare_base_into,
        build_compare_hover,
    },
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::effective_height,
    },
};

const CHART_CARD_H_PX: f32 = 200.0;
const Y_AXIS_W_PX: f32 = 56.0;
const X_AXIS_H_PX: f32 = 18.0;
const Y_TICK_POOL: usize = 9;
const X_TICK_POOL: usize = 3;
const HEADER_H_PX: f32 = 28.0;
pub const MOVER_ROW_H_PX: f32 = 36.0;
const CELL_EDGE_INSET_PX: f32 = 2.0;
const ROW_PAD_X_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const SWATCH_COL_W_PX: f32 = 14.0;
const PCT_COL_W_PX: f32 = 72.0;
const STATUS_COL_W_PX: f32 = 90.0;
const INSPECT_COL_W_PX: f32 = 28.0;
const CHANGE_COL_MIN_W_PX: f32 = 500.0;
const STATUS_COL_MIN_W_PX: f32 = 620.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompareWidthTier {
    Compact,
    Medium,
    Wide,
}

impl CompareWidthTier {
    fn from_width(w: f32) -> Self {
        if w >= STATUS_COL_MIN_W_PX {
            Self::Wide
        } else if w >= CHANGE_COL_MIN_W_PX {
            Self::Medium
        } else {
            Self::Compact
        }
    }

    const fn shows_column(self, col: CompareMoversColumn) -> bool {
        match col {
            CompareMoversColumn::Swatch
            | CompareMoversColumn::Index
            | CompareMoversColumn::Latest
            | CompareMoversColumn::ChangePct
            | CompareMoversColumn::Inspect => true,
            CompareMoversColumn::Change => !matches!(self, Self::Compact),
            CompareMoversColumn::Status => matches!(self, Self::Wide),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum CompareMoversColumn {
    Swatch = 0,
    Index = 1,
    Latest = 2,
    ChangePct = 3,
    Change = 4,
    Status = 5,
    Inspect = 6,
}

impl CompareMoversColumn {
    const ALL: [Self; 7] = [
        Self::Swatch,
        Self::Index,
        Self::Latest,
        Self::ChangePct,
        Self::Change,
        Self::Status,
        Self::Inspect,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    const fn sort_column(self) -> Option<SortColumn> {
        match self {
            Self::Index => Some(SortColumn::Name),
            Self::Latest => Some(SortColumn::Latest),
            Self::ChangePct => Some(SortColumn::ChangePct),
            Self::Change => Some(SortColumn::Change),
            Self::Status => Some(SortColumn::Status),
            Self::Swatch | Self::Inspect => None,
        }
    }

    const fn is_right_aligned(self) -> bool {
        matches!(self, Self::Latest | Self::ChangePct | Self::Change)
    }

    const fn header_key(self) -> Option<&'static str> {
        match self {
            Self::Swatch | Self::Inspect => None,
            Self::Index => Some("widget.market_indices.index"),
            Self::Latest => Some("widget.market_indices.latest"),
            Self::ChangePct => Some("widget.market_indices.change_percent"),
            Self::Change => Some("widget.market_indices.change"),
            Self::Status => Some("widget.market_indices.sort.status"),
        }
    }
}

#[derive(Clone, PartialEq)]
struct CompareBaseSig {
    topics: Vec<(TopicIdx, u64)>,
    axis: CompareAxis,
    offset: UtcOffset,
    plot_w_q: i32,
    plot_h_q: i32,
    theme: ThemeConfig,
}

struct CompareChipSlot {
    root: NodeId,
    dot: NodeId,
    code_lbl: NodeId,
    unit_lbl: NodeId,
    remove_btn: ButtonHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    visible: bool,
    last_code: SmolStr,
    last_unit: SmolStr,
    last_color: Option<Color>,
}

struct CompareHeaderColDom {
    col: CompareMoversColumn,
    root: NodeId,
    label: Option<NodeId>,
    sort_icon: Option<NodeId>,
    last_text: SmolStr,
    last_sort: Option<SortDirection>,
}

struct MoverRowSlot {
    root: NodeId,
    cells: [NodeId; 7],
    dot: NodeId,
    name_lbl: NodeId,
    code_lbl: NodeId,
    latest_lbl: NodeId,
    pct_lbl: NodeId,
    change_lbl: NodeId,
    status_badge: BadgeHandle,
    inspect_btn: ButtonHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    hidden: bool,
    last_eff_h: f32,
    last_tier: Option<CompareWidthTier>,
    last_tier_quote: Option<CompareWidthTier>,
    last_name: SmolStr,
    last_code: SmolStr,
    last_latest: SmolStr,
    last_pct: SmolStr,
    last_change: SmolStr,
    last_price_color: Option<Color>,
    last_pct_color: Option<Color>,
    last_change_color: Option<Color>,
    last_dot_col: Option<Color>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_is_zh: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct CompareSyncOptions {
    pub scroll_px: f32,
    pub offset: UtcOffset,
    pub stage_size: LogicalSize,
}

pub struct CompareViewDom {
    root: NodeId,
    chips_row: NodeId,
    chips: Vec<CompareChipSlot>,
    chart_card: NodeId,
    chart_title_lbl: NodeId,
    baseline_lbl: NodeId,
    hover_readout_lbl: NodeId,
    left_y_col: NodeId,
    left_y_div: NodeId,
    left_y_ticks: [NodeId; Y_TICK_POOL],
    plot_box: NodeId,
    base_chart_node: NodeId,
    overlay_chart_node: NodeId,
    empty_chart_lbl: NodeId,
    right_y_div: NodeId,
    right_y_col: NodeId,
    right_y_ticks: [NodeId; Y_TICK_POOL],
    x_axis_div: NodeId,
    x_ticks: [NodeId; X_TICK_POOL],
    section_divider: NodeId,
    movers_section: NodeId,
    movers_header_row: NodeId,
    movers_header_cols: Vec<CompareHeaderColDom>,
    movers_header_divider: NodeId,
    movers_viewport: NodeId,
    movers_rows_layer: NodeId,
    movers_empty_wrap: NodeId,
    movers_empty_title: NodeId,
    movers_scrollbar: OverlayScrollbarHandle,
    mover_slots: Vec<MoverRowSlot>,
    hovered_mover_topic: Rc<Cell<Option<TopicIdx>>>,
    width_tier: CompareWidthTier,
    last_header_sort: Option<TableSort>,
    last_header_locale: Option<Locale>,
    last_dpr: f32,
    last_sb_vp_h: f32,
    last_sb_content_h: f32,
    last_sb_scroll_px: f32,
    plot_data: ComparePlotData,
    has_plot_data: bool,
    base_chart_content: ChartContent,
    hover_chart_content: ChartContent,
    base_chart_version: u64,
    hover_chart_version: u64,
    last_base_sig: Option<CompareBaseSig>,
    last_plotted_topics: Vec<TopicIdx>,
    base_build_count: u64,
    last_hover_x: Option<f32>,
    last_readout_txt: SmolStr,
    empty_chart_visible: bool,
    movers_empty_visible: bool,
    last_movers_empty_txt: SmolStr,
    last_chips_vis: Option<bool>,
    last_movers_sub_y: f32,
    total_movers_h: f32,
    movers_vp_size: LogicalSize,
    last_plot_sz: Rc<Cell<(f32, f32)>>,
    last_mv_geom: Rc<Cell<(f32, f32, f32, f32)>>,
    scroll_px_cell: Rc<Cell<f32>>,
    max_scroll_cell: Rc<Cell<f32>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    is_fallback_mode: Rc<Cell<bool>>,
    fallback_topics: Rc<RefCell<Vec<TopicIdx>>>,
    visible: bool,
}

impl CompareViewDom {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let dpr = current_dpr(ctx.window);

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chips_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .align_center()
                .gap(sp.xs, sp.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let is_fallback_mode = Rc::new(Cell::new(false));
        let fallback_topics = Rc::new(RefCell::new(Vec::with_capacity(MAX_COMPARE_TOPICS)));
        let mut chips = Vec::with_capacity(MAX_COMPARE_TOPICS);
        for _ in 0..MAX_COMPARE_TOPICS {
            chips.push(mount_chip_slot(
                ctx,
                lang,
                chips_row,
                actions,
                dispatcher,
                &is_fallback_mode,
                &fallback_topics,
            ));
        }

        let chart_card = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(CHART_CARD_H_PX))
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .gap(px(0.0), sp.xs)
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_hdr = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let title_left = ctx.mount_box(
            chart_hdr,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.sm, px(0.0))
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let chart_title_lbl = ctx.mount_text_styled(
            title_left,
            lang.text("widget.market_indices.compare_title"),
            single_line_style(
                &ctx.theme,
                TextRole::SectionTitle,
                p.text_primary,
                TextAlign::Start,
            ),
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );

        let baseline_lbl = ctx.mount_text_styled(
            title_left,
            lang.text("widget.market_indices.compare_baseline_zero"),
            single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let hover_readout_lbl = ctx.mount_text_styled(
            chart_hdr,
            SmolStr::new_static(""),
            single_line_style(
                &ctx.theme,
                TextRole::NumericCompact,
                p.text_secondary,
                TextAlign::End,
            ),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );

        let plot_row = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(40.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_y_col = ctx.mount_box(plot_row, y_axis_layout(true), VisualStyle::default());
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                left_y_col,
                SmolStr::new_static(""),
                single_line_style(
                    &ctx.theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::End,
                ),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let left_y_div = ctx.mount_box(
            plot_row,
            v_div_layout(true),
            VisualStyle::default().with_background(p.divider),
        );

        let plot_box = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_box, Cursor::Crosshair);

        let base_chart_node =
            ctx.mount_chart(plot_box, ChartContent::new(), LayoutStyle::default().fill());
        ctx.set_local_layer(base_chart_node, LocalLayer::Base);
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let overlay_chart_node = ctx.mount_chart(
            plot_box,
            ChartContent::new(),
            LayoutStyle::default().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(overlay_chart_node, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(overlay_chart_node, true);

        let empty_chart_lbl = ctx.mount_text_styled(
            plot_box,
            lang.text("widget.market_indices.compare_empty"),
            single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
        );
        ctx.window.set_pointer_transparent(empty_chart_lbl, true);

        let right_y_div = ctx.mount_box(
            plot_row,
            v_div_layout(false),
            VisualStyle::default().with_background(p.divider),
        );

        let right_y_col = ctx.mount_box(plot_row, y_axis_layout(false), VisualStyle::default());
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                right_y_col,
                SmolStr::new_static(""),
                single_line_style(
                    &ctx.theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::Start,
                ),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let x_axis_div = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let x_axis_box = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_H_PX))
                .relative()
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                x_axis_box,
                SmolStr::new_static(""),
                single_line_style(
                    &ctx.theme,
                    TextRole::NumericCompact,
                    p.text_muted,
                    TextAlign::Start,
                ),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let a_hov = Rc::clone(actions);
        let d_hov = dispatcher.clone();
        ctx.window
            .on_event(plot_box, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerEnter { position } => {
                        push_action(&a_hov, &d_hov, ViewAction::CompareHover(position));
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(&a_hov, &d_hov, ViewAction::CompareHoverLeave);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let last_plot_sz = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
        let lp_sz = Rc::clone(&last_plot_sz);
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(plot_box, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 4.0 && h > 4.0 {
                let (pw, ph) = lp_sz.get();
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    lp_sz.set((w, h));
                    push_action(&a_sz, &d_sz, ViewAction::ComparePlotResized);
                }
            }
        });

        let section_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        ctx.window.set_pointer_transparent(section_divider, true);
        ctx.set_a11y_hidden(section_divider, true);

        let movers_section = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let initial_tier = CompareWidthTier::from_width(ctx.window.viewport().width.0);
        let movers_header_row = ctx.mount_box(
            movers_section,
            row_bar_layout(HEADER_H_PX),
            VisualStyle::default(),
        );
        ctx.set_a11y(movers_header_row, accesskit::Role::Row, "header", None);

        let mut movers_header_cols = Vec::with_capacity(CompareMoversColumn::ALL.len());
        for col in CompareMoversColumn::ALL {
            movers_header_cols.push(mount_header_col(
                ctx,
                movers_header_row,
                col,
                initial_tier,
                lang,
                actions,
                dispatcher,
            ));
        }

        let movers_header_divider = ctx.mount_box(
            movers_section,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        ctx.window
            .set_pointer_transparent(movers_header_divider, true);
        ctx.set_a11y_hidden(movers_header_divider, true);

        let movers_viewport = ctx.mount_box(
            movers_section,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let movers_rows_layer = ctx.mount_box(
            movers_viewport,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(movers_rows_layer, true);

        let movers_empty_wrap = ctx.mount_box(
            movers_viewport,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let movers_empty_txt = lang.text("widget.market_indices.empty_no_matches");
        let empty_root = EmptyState::new(movers_empty_txt.clone())
            .icon(Some(IconName::Search))
            .mount(ctx, movers_empty_wrap);
        let movers_empty_title = ctx
            .window
            .children(empty_root)
            .into_iter()
            .last()
            .expect("empty title node");

        let scroll_px_cell = Rc::new(Cell::new(0.0_f32));
        let max_scroll_cell = Rc::new(Cell::new(0.0_f32));
        let hovered_mover_topic = Rc::new(Cell::new(None));

        let a_sb = Rc::clone(actions);
        let d_sb = dispatcher.clone();
        let movers_scrollbar =
            OverlayScrollbar::vertical().mount(ctx, movers_viewport, move |next_px| {
                push_action(&a_sb, &d_sb, ViewAction::ScrollMoversPx(next_px));
            });

        let a_wh = Rc::clone(actions);
        let d_wh = dispatcher.clone();
        let sp_wh = Rc::clone(&scroll_px_cell);
        let ms_wh = Rc::clone(&max_scroll_cell);
        let hv_vp = Rc::clone(&hovered_mover_topic);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a = Rc::clone(&a_wh);
            let d = d_wh.clone();
            let sp = Rc::clone(&sp_wh);
            let ms = Rc::clone(&ms_wh);
            let hv = Rc::clone(&hv_vp);
            ctx.window.on_event(movers_viewport, phase, move |ev, _| {
                match ev.event {
                    RoutedEvent::Scroll { delta_y, .. }
                        if delta_y.is_finite() && delta_y.abs() > 0.01 =>
                    {
                        let next = clamp_f32(sp.get() + delta_y, 0.0, ms.get());
                        sp.set(next);
                        push_action(&a, &d, ViewAction::ScrollMoversPx(next));
                        return Propagation::Stop;
                    }
                    RoutedEvent::PointerLeave
                        if phase == EventPhase::Target && hv.take().is_some() =>
                    {
                        push_action(
                            &a,
                            &d,
                            ViewAction::HoverTopic {
                                topic: None,
                                anchor: None,
                                point: None,
                                enable_preview: false,
                            },
                        );
                    }
                    _ => {}
                }
                Propagation::Continue
            });
        }

        let last_mv_geom = Rc::new(Cell::new((0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32)));
        let lm_geom = Rc::clone(&last_mv_geom);
        let a_mv = Rc::clone(actions);
        let d_mv = dispatcher.clone();
        ctx.window
            .on_layout_change(movers_viewport, move |geom, _| {
                let w = geom.world_rect.size.width.0;
                let h = geom.world_rect.size.height.0;
                let pw = geom.physical_rect[2];
                let ph = geom.physical_rect[3];
                if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                    let (lw, lh, lpw, lph) = lm_geom.get();
                    if (w - lw).abs() > 0.25
                        || (h - lh).abs() > 0.25
                        || (pw - lpw).abs() > 0.5
                        || (ph - lph).abs() > 0.5
                    {
                        lm_geom.set((w, h, pw, ph));
                        push_action(&a_mv, &d_mv, ViewAction::ComparePlotResized);
                    }
                }
            });

        Self {
            root,
            chips_row,
            chips,
            chart_card,
            chart_title_lbl,
            baseline_lbl,
            hover_readout_lbl,
            left_y_col,
            left_y_div,
            left_y_ticks,
            plot_box,
            base_chart_node,
            overlay_chart_node,
            empty_chart_lbl,
            right_y_div,
            right_y_col,
            right_y_ticks,
            x_axis_div,
            x_ticks,
            section_divider,
            movers_section,
            movers_header_row,
            movers_header_cols,
            movers_header_divider,
            movers_viewport,
            movers_rows_layer,
            movers_empty_wrap,
            movers_empty_title,
            movers_scrollbar,
            mover_slots: Vec::with_capacity(16),
            hovered_mover_topic,
            width_tier: initial_tier,
            last_header_sort: None,
            last_header_locale: Some(lang.current()),
            last_dpr: dpr,
            last_sb_vp_h: -1.0,
            last_sb_content_h: -1.0,
            last_sb_scroll_px: -1.0,
            plot_data: ComparePlotData::default(),
            has_plot_data: false,
            base_chart_content: ChartContent::new(),
            hover_chart_content: ChartContent::new(),
            base_chart_version: 0,
            hover_chart_version: 0,
            last_base_sig: None,
            last_plotted_topics: Vec::with_capacity(MAX_COMPARE_TOPICS),
            base_build_count: 0,
            last_hover_x: None,
            last_readout_txt: SmolStr::new_static(""),
            empty_chart_visible: true,
            movers_empty_visible: false,
            last_movers_empty_txt: movers_empty_txt,
            last_chips_vis: Some(true),
            last_movers_sub_y: 0.0,
            total_movers_h: 0.0,
            movers_vp_size: LogicalSize::ZERO,
            last_plot_sz,
            last_mv_geom,
            scroll_px_cell,
            max_scroll_cell,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            is_fallback_mode,
            fallback_topics,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn chart_card_node(&self) -> NodeId {
        self.chart_card
    }

    pub const fn section_divider_node(&self) -> NodeId {
        self.section_divider
    }

    pub const fn movers_section_node(&self) -> NodeId {
        self.movers_section
    }

    pub const fn movers_header_row_node(&self) -> NodeId {
        self.movers_header_row
    }

    pub const fn movers_header_divider_node(&self) -> NodeId {
        self.movers_header_divider
    }

    pub const fn plot_box_node(&self) -> NodeId {
        self.plot_box
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub const fn overlay_chart_node(&self) -> NodeId {
        self.overlay_chart_node
    }

    pub const fn base_build_count(&self) -> u64 {
        self.base_build_count
    }

    pub const fn movers_viewport_node(&self) -> NodeId {
        self.movers_viewport
    }

    pub fn max_scroll_px(&self) -> f32 {
        (self.total_movers_h - self.movers_vp_size.height.0).max(0.0)
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        let lay = if visible {
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, lay);
        if !visible {
            self.last_plot_sz.set((0.0, 0.0));
            self.last_mv_geom.set((0.0, 0.0, 0.0, 0.0));
            self.hovered_mover_topic.set(None);
            self.clear_hover(window);
        }
    }

    pub fn clear_hover(&mut self, window: &mut Window) {
        if self.last_hover_x.take().is_some() {
            window.set_chart(self.overlay_chart_node, ChartContent::new());
        }
        if !self.last_readout_txt.is_empty() {
            self.last_readout_txt = SmolStr::new_static("");
            window.set_text_paint_only(self.hover_readout_lbl, "");
        }
    }

    pub fn handle_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        offset: UtcOffset,
        screen_pos: LogicalPoint,
    ) {
        if !self.visible || !self.has_plot_data {
            self.clear_hover(window);
            return;
        }
        if !(screen_pos.x.0.is_finite() && screen_pos.y.0.is_finite()) {
            self.clear_hover(window);
            return;
        }
        let rect = window.node_screen_rect(self.plot_box);
        if !(rect.size.width.0.is_finite()
            && rect.size.height.0.is_finite()
            && rect.size.width.0 > 4.0
            && rect.size.height.0 > 4.0)
        {
            return;
        }
        let lx = screen_pos.x.0 - rect.origin.x.0;
        let ly = screen_pos.y.0 - rect.origin.y.0;
        if lx < 0.0 || lx > rect.size.width.0 || ly < 0.0 || ly > rect.size.height.0 {
            self.clear_hover(window);
            return;
        }
        if self
            .last_hover_x
            .is_some_and(|prev| (prev - lx).abs() < 0.5)
        {
            return;
        }
        self.apply_hover_at_local_x(window, theme, offset, lx);
    }

    fn apply_hover_at_local_x(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        offset: UtcOffset,
        lx: f32,
    ) {
        if !self.has_plot_data || !lx.is_finite() {
            self.clear_hover(window);
            return;
        }
        self.last_hover_x = Some(lx);

        if let Some(snap) = build_compare_hover(
            &self.plot_data,
            lx,
            offset,
            &theme.palette,
            &mut self.hover_chart_content,
        ) {
            self.hover_chart_version = self.hover_chart_version.wrapping_add(1).max(1);
            let mut content = std::mem::take(&mut self.hover_chart_content);
            content.version = self.hover_chart_version;
            window.set_chart(self.overlay_chart_node, content);
            let mut readout = String::with_capacity(64);
            readout.push_str(snap.x_label.as_str());
            for item in &snap.items {
                readout.push_str("  ");
                readout.push_str(item.code.as_str());
                readout.push(' ');
                readout.push_str(format_compare_value(item.value, item.asset_class).as_str());
            }
            let next_txt = SmolStr::new(readout);
            if self.last_readout_txt != next_txt {
                self.last_readout_txt = next_txt.clone();
                window.set_text_paint_only(self.hover_readout_lbl, next_txt);
            }
        } else {
            self.clear_hover(window);
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        opts: CompareSyncOptions,
    ) {
        if !self.visible {
            return;
        }

        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let is_fallback = engine.config.compare_topics.is_empty();
        self.is_fallback_mode.set(is_fallback);

        let mut compare_entries: Vec<(TopicIdx, Color)> = Vec::with_capacity(MAX_COMPARE_TOPICS);
        {
            let mut fb = self.fallback_topics.borrow_mut();
            fb.clear();
            if !is_fallback {
                for (i, code) in engine.config.compare_topics.iter().enumerate() {
                    if let Some(topic) = engine.topic_idx_by_code(code.as_str()) {
                        compare_entries.push((topic, p.chart_series[i % p.chart_series.len()]));
                    }
                }
            } else {
                for (i, code) in engine
                    .active_codes()
                    .iter()
                    .take(MAX_COMPARE_TOPICS)
                    .enumerate()
                {
                    if let Some(topic) = engine.topic_idx_by_code(code.as_str()) {
                        fb.push(topic);
                        compare_entries.push((topic, p.chart_series[i % p.chart_series.len()]));
                    }
                }
            }
        }

        let has_chips = !compare_entries.is_empty();
        if self.last_chips_vis != Some(has_chips) {
            self.last_chips_vis = Some(has_chips);
            let _ = ctx.window.set_layout_style(
                self.chips_row,
                if has_chips {
                    LayoutStyle::default()
                        .row()
                        .wrap()
                        .width_percent(1.0)
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .align_center()
                        .gap(sp.xs, sp.xs)
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }

        for (slot_i, chip) in self.chips.iter_mut().enumerate() {
            if let Some(&(topic, col)) = compare_entries.get(slot_i)
                && let Some(rec) = engine.topic(topic)
            {
                let unit_key = if rec.asset_class == MarketIndexAssetClass::BondYield {
                    "widget.market_indices.compare_unit_bps"
                } else {
                    "widget.market_indices.compare_unit_percent"
                };
                let unit_txt = lang.text(unit_key);
                sync_chip_slot(
                    ctx.window, &ctx.theme, chip, topic, &rec.code, &unit_txt, col,
                );
            } else {
                hide_chip_slot(ctx.window, chip);
            }
        }

        let plot_rect_screen = ctx.window.node_screen_rect(self.plot_box);
        let plot_w =
            if plot_rect_screen.size.width.0.is_finite() && plot_rect_screen.size.width.0 > 4.0 {
                plot_rect_screen.size.width.0
            } else if opts.stage_size.width.0.is_finite() && opts.stage_size.width.0 > 4.0 {
                (opts.stage_size.width.0 - 140.0).max(160.0)
            } else {
                160.0
            };
        let plot_h =
            if plot_rect_screen.size.height.0.is_finite() && plot_rect_screen.size.height.0 > 4.0 {
                plot_rect_screen.size.height.0
            } else {
                (CHART_CARD_H_PX - 64.0).max(80.0)
            };

        let sig_topics: Vec<(TopicIdx, u64)> = compare_entries
            .iter()
            .map(|&(t, _)| {
                let ver = engine.topic(t).map_or(0, |r| r.intraday.version);
                (t, ver)
            })
            .collect();

        let next_sig = CompareBaseSig {
            topics: sig_topics,
            axis: engine.config.compare_axis,
            offset: opts.offset,
            plot_w_q: (plot_w * 2.0).round() as i32,
            plot_h_q: (plot_h * 2.0).round() as i32,
            theme: ctx.theme.config,
        };

        if self.last_base_sig.as_ref() != Some(&next_sig) {
            self.last_base_sig = Some(next_sig);
            let mut series_inputs = Vec::with_capacity(compare_entries.len());
            for &(topic, color) in &compare_entries {
                if let Some(rec) = engine.topic(topic)
                    && !rec.intraday.points.is_empty()
                {
                    let allow_non_pos = rec.asset_class == MarketIndexAssetClass::BondYield;
                    let valid_ref = |v: f64| v.is_finite() && (allow_non_pos || v > 0.0);
                    let prev_close = if valid_ref(rec.intraday.prev_close_price) {
                        Some(rec.intraday.prev_close_price)
                    } else if let Some(q) = rec.quote
                        && valid_ref(q.prev_close_price)
                    {
                        Some(q.prev_close_price)
                    } else {
                        None
                    };
                    if let Some(prev_close) = prev_close {
                        series_inputs.push(CompareSeriesInput {
                            topic,
                            code: rec.code.as_str(),
                            asset_class: rec.asset_class,
                            color,
                            points: &rec.intraday.points,
                            prev_close_price: prev_close,
                            session_window_ms: None,
                        });
                    }
                }
            }

            let has_plot_series = !series_inputs.is_empty();
            let same_plotted_topics = has_plot_series
                && self.last_plotted_topics.len() == series_inputs.len()
                && self
                    .last_plotted_topics
                    .iter()
                    .zip(series_inputs.iter())
                    .all(|(&a, s)| a == s.topic);
            self.last_plotted_topics.clear();
            for s in &series_inputs {
                self.last_plotted_topics.push(s.topic);
            }

            if self.empty_chart_visible == has_plot_series {
                self.empty_chart_visible = !has_plot_series;
                let _ = ctx.window.set_layout_style(
                    self.empty_chart_lbl,
                    if self.empty_chart_visible {
                        LayoutStyle::default()
                            .absolute()
                            .inset_all(px(0.0))
                            .align_center()
                            .justify_center()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }

            if has_plot_series {
                let plot = PlotRect::new(0.0, 0.0, plot_w, plot_h);
                build_compare_base_into(
                    &series_inputs,
                    engine.config.compare_axis,
                    opts.offset,
                    plot,
                    &p,
                    &mut self.plot_data,
                    &mut self.base_chart_content,
                );
                self.has_plot_data = true;
                self.base_build_count = self.base_build_count.wrapping_add(1);
                self.base_chart_version = self.base_chart_version.wrapping_add(1).max(1);
                let mut content = std::mem::take(&mut self.base_chart_content);
                content.version = self.base_chart_version;
                ctx.window.set_chart(self.base_chart_node, content);
                self.sync_axis_labels(ctx.window, &ctx.theme, plot_w, plot_h);
            } else {
                self.has_plot_data = false;
                ctx.window
                    .set_chart(self.base_chart_node, ChartContent::new());
                self.hide_axis_labels(ctx.window);
            }
            if has_plot_series
                && same_plotted_topics
                && let Some(lx) = self.last_hover_x
            {
                self.apply_hover_at_local_x(ctx.window, &ctx.theme, opts.offset, lx);
            } else {
                self.clear_hover(ctx.window);
            }
        }

        self.sync_movers(
            ctx,
            lang,
            engine,
            &compare_entries,
            opts.scroll_px,
            opts.stage_size,
            has_chips,
        );
    }

    fn sync_movers(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        compare_entries: &[(TopicIdx, Color)],
        raw_scroll_px: f32,
        stage_size: LogicalSize,
        has_chips: bool,
    ) {
        let vp_rect = ctx.window.node_screen_rect(self.movers_viewport);
        let vp_w = if vp_rect.size.width.0.is_finite() && vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else if stage_size.width.0.is_finite() && stage_size.width.0 > 1.0 {
            stage_size.width.0.max(200.0)
        } else {
            200.0
        };
        let vp_h = if vp_rect.size.height.0.is_finite() && vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else if stage_size.height.0.is_finite() && stage_size.height.0 > 1.0 {
            let chips_h = if has_chips { 32.0 } else { 0.0 };
            (stage_size.height.0 - chips_h - (CHART_CARD_H_PX + 1.0 + HEADER_H_PX + 1.0))
                .max(MOVER_ROW_H_PX * 2.0)
        } else {
            MOVER_ROW_H_PX * 2.0
        };
        self.movers_vp_size = LogicalSize::new(px(vp_w), px(vp_h));

        let next_tier = CompareWidthTier::from_width(vp_w);
        if self.width_tier != next_tier {
            self.width_tier = next_tier;
            for hcol in &self.movers_header_cols {
                let _ = ctx
                    .window
                    .set_layout_style(hcol.root, header_col_layout(hcol.col, next_tier));
                ctx.window.set_a11y_hidden(
                    hcol.root,
                    matches!(
                        hcol.col,
                        CompareMoversColumn::Swatch | CompareMoversColumn::Inspect
                    ) || !next_tier.shows_column(hcol.col),
                );
            }
            for slot in &mut self.mover_slots {
                slot.last_tier = Some(next_tier);
                for col in CompareMoversColumn::ALL {
                    let _ = ctx
                        .window
                        .set_layout_style(slot.cells[col.index()], row_col_layout(col, next_tier));
                }
            }
        }

        let compare_sort = engine.compare_sort();
        if self.last_header_sort != compare_sort || self.last_header_locale != Some(lang.current())
        {
            self.last_header_sort = compare_sort;
            self.last_header_locale = Some(lang.current());
            self.sync_headers(ctx.window, &ctx.theme, lang, compare_sort, false);
        }

        let dpr = current_dpr(ctx.window);
        let eff_row_h = effective_height(MOVER_ROW_H_PX, dpr);
        if (dpr - self.last_dpr).abs() > 1e-4 {
            self.last_dpr = dpr;
        }

        let movers = engine.movers_order();
        self.total_movers_h = movers.len() as f32 * eff_row_h;
        let max_scroll = (self.total_movers_h - vp_h).max(0.0);
        let scroll_px = clamp_f32(raw_scroll_px, 0.0, max_scroll);
        self.scroll_px_cell.set(scroll_px);
        self.max_scroll_cell.set(max_scroll);

        if movers.is_empty() {
            let msg = lang.text("widget.market_indices.empty_no_matches");
            if !self.movers_empty_visible || self.last_movers_empty_txt != msg {
                self.movers_empty_visible = true;
                self.last_movers_empty_txt = msg.clone();
                ctx.set_text(self.movers_empty_title, msg);
                ctx.set_layout_style(
                    self.movers_empty_wrap,
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .align_center()
                        .justify_center(),
                );
            }
            for slot in &mut self.mover_slots {
                hide_mover_slot(ctx.window, slot);
            }
            self.sync_scrollbar_if_needed(ctx.window, vp_h, scroll_px);
            return;
        } else if self.movers_empty_visible {
            self.movers_empty_visible = false;
            ctx.set_layout_style(
                self.movers_empty_wrap,
                LayoutStyle::default().display_none(),
            );
        }

        let first_idx = ((scroll_px / eff_row_h).floor() as usize).min(movers.len());
        let visible_rows = (vp_h / eff_row_h).ceil() as usize + 1;
        let last_idx = (first_idx + visible_rows).min(movers.len());
        let needed = last_idx.saturating_sub(first_idx);
        let sub_y = -(scroll_px - first_idx as f32 * eff_row_h);
        if (self.last_movers_sub_y - sub_y).abs() > 0.05 {
            self.last_movers_sub_y = sub_y;
            ctx.window
                .set_motion_scalar(self.movers_rows_layer, PropertyKind::TranslateY, sub_y);
        }

        while self.mover_slots.len() < needed {
            let slot = mount_mover_row_slot(
                ctx,
                lang,
                self.movers_rows_layer,
                self.width_tier,
                eff_row_h,
                &self.hovered_mover_topic,
                &self.actions,
                &self.dispatcher,
            );
            self.mover_slots.push(slot);
        }

        let is_zh = lang.current() == Locale::ZhCn;
        for (slot_i, &topic) in movers[first_idx..last_idx].iter().enumerate() {
            let series_color = compare_entries
                .iter()
                .find(|&&(t, _)| t == topic)
                .map(|&(_, c)| c);
            let slot = &mut self.mover_slots[slot_i];
            sync_mover_row_slot(
                ctx.window,
                &ctx.theme,
                lang,
                is_zh,
                engine,
                slot,
                topic,
                series_color,
                self.width_tier,
                eff_row_h,
            );
        }
        for slot in &mut self.mover_slots[needed..] {
            hide_mover_slot(ctx.window, slot);
        }

        self.sync_scrollbar_if_needed(ctx.window, vp_h, scroll_px);
    }

    fn sync_scrollbar_if_needed(&mut self, window: &mut Window, vp_h: f32, scroll_px: f32) {
        if (self.last_sb_vp_h - vp_h).abs() > 0.1
            || (self.last_sb_content_h - self.total_movers_h).abs() > 0.1
            || (self.last_sb_scroll_px - scroll_px).abs() > 0.1
        {
            self.last_sb_vp_h = vp_h;
            self.last_sb_content_h = self.total_movers_h;
            self.last_sb_scroll_px = scroll_px;
            self.movers_scrollbar
                .sync(window, vp_h, self.total_movers_h, scroll_px);
        }
    }

    fn sync_headers(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        sort: Option<TableSort>,
        force: bool,
    ) {
        for hcol in &mut self.movers_header_cols {
            let Some(key) = hcol.col.header_key() else {
                continue;
            };
            let text = lang.text(key);
            let active_dir = sort
                .filter(|s| hcol.col.sort_column() == Some(s.column))
                .map(|s| s.direction);
            let text_changed = force || hcol.last_text != text;
            let sort_changed = force || hcol.last_sort != active_dir;

            if text_changed || sort_changed {
                hcol.last_text = text.clone();
                hcol.last_sort = active_dir;
                let fg = if active_dir.is_some() {
                    theme.palette.text_primary
                } else {
                    theme.palette.text_muted
                };
                if let Some(lbl) = hcol.label {
                    if text_changed {
                        let align = header_text_align(hcol.col);
                        window.set_text_content(
                            lbl,
                            TextContent::styled(text.clone(), header_label_style(theme, fg, align)),
                        );
                    } else {
                        window.set_text_color(lbl, fg);
                    }
                }
                if text_changed {
                    window.set_a11y(hcol.root, accesskit::Role::ColumnHeader, text, None);
                }
                if sort_changed && let Some(icon_node) = hcol.sort_icon {
                    if let Some(dir) = active_dir {
                        let icon_name = match dir {
                            SortDirection::Asc => IconName::SortAsc,
                            SortDirection::Desc => IconName::SortDesc,
                        };
                        Icon::new(icon_name)
                            .size(px(10.0))
                            .color(theme.palette.accent)
                            .update_node(window, icon_node, theme.palette.accent);
                        let _ = window
                            .set_visual_style(icon_node, VisualStyle::default().with_opacity(1.0));
                    } else {
                        let _ = window
                            .set_visual_style(icon_node, VisualStyle::default().with_opacity(0.0));
                    }
                }
            }
        }
    }

    fn sync_axis_labels(&mut self, window: &mut Window, theme: &Theme, plot_w: f32, plot_h: f32) {
        let data = &self.plot_data;
        let p = theme.palette;
        let show_left = !matches!(data.axis_mode, CompareYAxisMode::BpsOnly { .. });
        let show_right = !matches!(data.axis_mode, CompareYAxisMode::PercentOnly { .. });

        let _ = window.set_layout_style(self.left_y_col, y_axis_layout(show_left));
        let _ = window.set_layout_style(self.left_y_div, v_div_layout(show_left));
        let _ = window.set_layout_style(self.right_y_col, y_axis_layout(show_right));
        let _ = window.set_layout_style(self.right_y_div, v_div_layout(show_right));

        let max_top = (plot_h - 14.0).max(0.0);
        let mut prev_left_y: Option<f32> = None;
        for (idx, &node) in self.left_y_ticks.iter().enumerate() {
            if let Some(&(y, ref lbl)) = data.left_y_labels.get(idx)
                && y.is_finite()
            {
                let top = clamp_f32(y - 7.0, 0.0, max_top);
                if prev_left_y.is_some_and(|p_top| (top - p_top).abs() < 14.0) {
                    let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                    window.set_text_paint_only(node, "");
                    continue;
                }
                prev_left_y = Some(top);
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(2.0), px(top))
                        .width(px(Y_AXIS_W_PX - 6.0)),
                );
                window.set_text_content_paint_only(
                    node,
                    TextContent::styled(
                        lbl.clone(),
                        single_line_style(
                            theme,
                            TextRole::NumericCompact,
                            p.text_muted,
                            TextAlign::End,
                        ),
                    ),
                );
            } else {
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }

        let mut prev_right_y: Option<f32> = None;
        for (idx, &node) in self.right_y_ticks.iter().enumerate() {
            if let Some(&(y, ref lbl)) = data.right_y_labels.get(idx)
                && y.is_finite()
            {
                let top = clamp_f32(y - 7.0, 0.0, max_top);
                if prev_right_y.is_some_and(|p_top| (top - p_top).abs() < 14.0) {
                    let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                    window.set_text_paint_only(node, "");
                    continue;
                }
                prev_right_y = Some(top);
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(4.0), px(top))
                        .width(px(Y_AXIS_W_PX - 6.0)),
                );
                window.set_text_content_paint_only(
                    node,
                    TextContent::styled(
                        lbl.clone(),
                        single_line_style(
                            theme,
                            TextRole::NumericCompact,
                            p.text_muted,
                            TextAlign::Start,
                        ),
                    ),
                );
            } else {
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }

        let offset_x = if show_left { Y_AXIS_W_PX + 1.0 } else { 0.0 };
        let max_left = offset_x + (plot_w - 44.0).max(0.0);
        let mut prev_x: Option<f32> = None;
        for (idx, &node) in self.x_ticks.iter().enumerate() {
            if let Some(&(x, ref lbl)) = data.x_labels.get(idx)
                && x.is_finite()
            {
                let left = clamp_f32(offset_x + x, offset_x, max_left);
                if prev_x.is_some_and(|p_left| (left - p_left).abs() < 46.0) {
                    let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                    window.set_text_paint_only(node, "");
                    continue;
                }
                prev_x = Some(left);
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(left), px(2.0))
                        .width(px(44.0)),
                );
                window.set_text_content_paint_only(
                    node,
                    TextContent::styled(
                        lbl.clone(),
                        single_line_style(
                            theme,
                            TextRole::NumericCompact,
                            p.text_muted,
                            TextAlign::Start,
                        ),
                    ),
                );
            } else {
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }
    }

    fn hide_axis_labels(&mut self, window: &mut Window) {
        for &node in self.left_y_ticks.iter().chain(self.right_y_ticks.iter()) {
            let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
        }
        for &node in &self.x_ticks {
            let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
        }
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        let p = ctx.theme.palette;
        self.movers_scrollbar.sync_theme(ctx.window, &ctx.theme);
        let _ = ctx.window.set_visual_style(
            self.left_y_div,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.right_y_div,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.x_axis_div,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.section_divider,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = ctx.window.set_visual_style(
            self.movers_header_divider,
            VisualStyle::default().with_background(p.divider),
        );

        let _ = ctx.window.set_text(
            self.chart_title_lbl,
            lang.text("widget.market_indices.compare_title"),
        );
        ctx.window
            .set_text_color(self.chart_title_lbl, p.text_primary);
        let _ = ctx.window.set_text(
            self.baseline_lbl,
            lang.text("widget.market_indices.compare_baseline_zero"),
        );
        ctx.window.set_text_color(self.baseline_lbl, p.text_muted);
        ctx.window
            .set_text_color(self.hover_readout_lbl, p.text_secondary);
        let _ = ctx.window.set_text(
            self.empty_chart_lbl,
            lang.text("widget.market_indices.compare_empty"),
        );
        ctx.window
            .set_text_color(self.empty_chart_lbl, p.text_muted);

        let hdr_state = header_hover_state_style(&ctx.theme);
        for hcol in &self.movers_header_cols {
            if hcol.col.sort_column().is_some() {
                ctx.window.set_state_style(hcol.root, hdr_state.clone());
            }
        }
        let compare_sort = engine.compare_sort();
        self.sync_headers(ctx.window, &ctx.theme, lang, compare_sort, true);
        self.last_header_sort = compare_sort;
        self.last_header_locale = Some(lang.current());

        let empty_msg = lang.text("widget.market_indices.empty_no_matches");
        self.last_movers_empty_txt = empty_msg.clone();
        ctx.set_text(self.movers_empty_title, empty_msg);

        let remove_tip = lang.text("widget.market_indices.context.remove_compare");
        for chip in &mut self.chips {
            chip.remove_btn.sync_theme(ctx.window, &ctx.theme);
            ctx.window
                .set_tooltip(chip.remove_btn.root(), Some(remove_tip.clone()));
            chip.last_code = SmolStr::new_static("");
            chip.last_unit = SmolStr::new_static("");
            chip.last_color = None;
        }
        for slot in &mut self.mover_slots {
            ctx.window
                .set_state_style(slot.root, mover_row_state_style(&ctx.theme));
            slot.inspect_btn.sync_theme(ctx.window, &ctx.theme);
            let tip = lang.text("widget.market_indices.compare_inspect_row");
            slot.inspect_btn.set_label(ctx.window, tip.clone());
            ctx.window.set_tooltip(slot.inspect_btn.root(), Some(tip));
            slot.last_name = SmolStr::new_static("");
            slot.last_code = SmolStr::new_static("");
            slot.last_latest = SmolStr::new_static("");
            slot.last_pct = SmolStr::new_static("");
            slot.last_change = SmolStr::new_static("");
            slot.last_price_color = None;
            slot.last_pct_color = None;
            slot.last_change_color = None;
            slot.last_dot_col = None;
            slot.last_session = None;
            slot.last_quote_ver = u64::MAX;
            slot.last_scheme = None;
            slot.last_tier_quote = None;
        }
        self.last_dpr = 0.0;
        self.last_sb_vp_h = -1.0;
        self.last_sb_content_h = -1.0;
        self.last_sb_scroll_px = -1.0;
        self.last_base_sig = None;
    }
}

fn current_dpr(window: &Window) -> f32 {
    let s = window.scale().value();
    if s.is_finite() { s.max(1.0) } else { 1.0 }
}

fn mount_chip_slot(
    ctx: &mut UiContext<'_>,
    lang: &LanguageState,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
    is_fallback_mode: &Rc<Cell<bool>>,
    fallback_topics: &Rc<RefCell<Vec<TopicIdx>>>,
) -> CompareChipSlot {
    let p = ctx.theme.palette;
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(p.control)
            .with_radius(ctx.theme.radius.base),
    );
    let dot = ctx.mount_box(
        root,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.chart_series[0])
            .with_radius(ctx.theme.radius.pill),
    );
    let code_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(
            &ctx.theme,
            TextRole::CompactLabel,
            p.text_primary,
            TextAlign::Start,
        ),
        LayoutStyle::default().flex_shrink(0.0),
    );
    let unit_lbl = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        LayoutStyle::default().flex_shrink(0.0),
    );

    let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
    let bt_rm = Rc::clone(&bound_topic);
    let fb_flag = Rc::clone(is_fallback_mode);
    let fb_list = Rc::clone(fallback_topics);
    let a_rm = Rc::clone(actions);
    let d_rm = dispatcher.clone();
    let remove_btn = Button::icon(IconName::Close, "Remove")
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .icon_size(IconSize::Xs.px())
        .tooltip(lang.text("widget.market_indices.context.remove_compare"))
        .mount_with(ctx, root, move || {
            if let Some(topic) = bt_rm.get() {
                if fb_flag.get() {
                    let guard = fb_list.borrow();
                    for &other in guard.iter() {
                        if other != topic {
                            push_action(&a_rm, &d_rm, ViewAction::ToggleCompare(other));
                        }
                    }
                } else {
                    push_action(&a_rm, &d_rm, ViewAction::ToggleCompare(topic));
                }
            }
        });

    CompareChipSlot {
        root,
        dot,
        code_lbl,
        unit_lbl,
        remove_btn,
        bound_topic,
        visible: false,
        last_code: SmolStr::new_static(""),
        last_unit: SmolStr::new_static(""),
        last_color: None,
    }
}

fn sync_chip_slot(
    window: &mut Window,
    theme: &Theme,
    chip: &mut CompareChipSlot,
    topic: TopicIdx,
    code: &SmolStr,
    unit: &SmolStr,
    color: Color,
) {
    let p = theme.palette;
    let sp = theme.spacing;
    chip.bound_topic.set(Some(topic));
    if !chip.visible {
        chip.visible = true;
        let _ = window.set_layout_style(
            chip.root,
            LayoutStyle::default()
                .row()
                .height(px(24.0))
                .padding(LogicalEdges::new(sp.sm, px(0.0), sp.xxs, px(0.0)))
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
        );
    }
    if chip.last_color != Some(color) {
        chip.last_color = Some(color);
        let _ = window.set_visual_style(
            chip.root,
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.base),
        );
        let _ = window.set_visual_style(
            chip.dot,
            VisualStyle::default()
                .with_background(color)
                .with_radius(theme.radius.pill),
        );
    }
    if &chip.last_code != code {
        chip.last_code = code.clone();
        window.set_text_content(
            chip.code_lbl,
            TextContent::styled(
                code.clone(),
                single_line_style(
                    theme,
                    TextRole::CompactLabel,
                    p.text_primary,
                    TextAlign::Start,
                ),
            ),
        );
    }
    if &chip.last_unit != unit {
        chip.last_unit = unit.clone();
        window.set_text_content(
            chip.unit_lbl,
            TextContent::styled(
                unit.clone(),
                single_line_style(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
            ),
        );
    }
}

fn hide_chip_slot(window: &mut Window, chip: &mut CompareChipSlot) {
    chip.bound_topic.set(None);
    if chip.visible {
        chip.visible = false;
        chip.last_code = SmolStr::new_static("");
        chip.last_unit = SmolStr::new_static("");
        let _ = window.set_layout_style(chip.root, LayoutStyle::default().display_none());
        let _ = window.set_text(chip.code_lbl, "");
        let _ = window.set_text(chip.unit_lbl, "");
    }
}

fn mount_header_col(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    col: CompareMoversColumn,
    tier: CompareWidthTier,
    lang: &LanguageState,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> CompareHeaderColDom {
    let sort_col = col.sort_column();
    let vis = if sort_col.is_some() {
        VisualStyle::default().with_radius(ctx.theme.radius.base)
    } else {
        VisualStyle::default()
    };
    let text = col.header_key().map(|k| lang.text(k)).unwrap_or_default();
    let root = ctx.mount_box(parent, header_col_layout(col, tier), vis);
    ctx.set_a11y(root, accesskit::Role::ColumnHeader, text.clone(), None);
    ctx.set_a11y_hidden(
        root,
        matches!(
            col,
            CompareMoversColumn::Swatch | CompareMoversColumn::Inspect
        ) || !tier.shows_column(col),
    );

    if matches!(
        col,
        CompareMoversColumn::Swatch | CompareMoversColumn::Inspect
    ) {
        return CompareHeaderColDom {
            col,
            root,
            label: None,
            sort_icon: None,
            last_text: SmolStr::new_static(""),
            last_sort: None,
        };
    }

    if let Some(sc) = sort_col {
        ctx.set_focusable(root, FocusPolicy::TabStop);
        ctx.set_cursor(root, Cursor::Pointer);
        ctx.window
            .set_state_style(root, header_hover_state_style(&ctx.theme));
        let a = Rc::clone(actions);
        let d = dispatcher.clone();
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
            ) {
                push_action(&a, &d, ViewAction::ClickCompareSort(sc));
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        });
    }

    let align = header_text_align(col);
    let style = header_label_style(&ctx.theme, ctx.theme.palette.text_muted, align);

    let (label, sort_icon) = if col.is_right_aligned() {
        let icon = Icon::new(IconName::SortDesc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        (Some(lbl), Some(icon))
    } else if col == CompareMoversColumn::Status {
        let spacer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(10.0), px(10.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(spacer, true);
        ctx.set_a11y_hidden(spacer, true);
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (Some(lbl), Some(icon))
    } else {
        let lbl = ctx.mount_text_styled(
            root,
            text.clone(),
            style,
            LayoutStyle::default()
                .min_width(px(0.0))
                .flex_shrink(1.0)
                .overflow_hidden(),
        );
        ctx.window.set_pointer_transparent(lbl, true);
        let icon = Icon::new(IconName::SortAsc)
            .size(px(10.0))
            .color(ctx.theme.palette.accent)
            .mount(ctx, root);
        ctx.window.set_pointer_transparent(icon, true);
        ctx.set_a11y_hidden(icon, true);
        let _ = ctx
            .window
            .set_visual_style(icon, VisualStyle::default().with_opacity(0.0));
        (Some(lbl), Some(icon))
    };

    CompareHeaderColDom {
        col,
        root,
        label,
        sort_icon,
        last_text: text,
        last_sort: None,
    }
}

fn mount_mover_row_slot(
    ctx: &mut UiContext<'_>,
    lang: &LanguageState,
    parent: NodeId,
    tier: CompareWidthTier,
    eff_row_h: f32,
    hovered_mover_topic: &Rc<Cell<Option<TopicIdx>>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> MoverRowSlot {
    let p = ctx.theme.palette;

    let root = ctx.mount_box(
        parent,
        mover_row_layout(eff_row_h),
        VisualStyle::default().with_radius(ctx.theme.radius.base),
    );
    ctx.set_cursor(root, Cursor::Pointer);
    ctx.set_focusable(root, FocusPolicy::TabStop);
    ctx.set_a11y(root, accesskit::Role::Button, "", None);
    ctx.window
        .set_state_style(root, mover_row_state_style(&ctx.theme));

    let cells = std::array::from_fn(|i| {
        let col = CompareMoversColumn::ALL[i];
        let cell = ctx.mount_box(root, row_col_layout(col, tier), VisualStyle::default());
        if col != CompareMoversColumn::Inspect {
            ctx.window.set_pointer_transparent(cell, true);
        }
        cell
    });

    let dot = ctx.mount_box(
        cells[CompareMoversColumn::Swatch.index()],
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(p.accent)
            .with_radius(ctx.theme.radius.pill)
            .with_opacity(0.0),
    );
    ctx.window.set_pointer_transparent(dot, true);
    ctx.set_a11y_hidden(dot, true);

    let index_col = ctx.mount_box(
        cells[CompareMoversColumn::Index.index()],
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height_percent(1.0)
            .justify_center()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(index_col, true);

    let name_lbl = ctx.mount_text_styled(
        index_col,
        SmolStr::new_static(""),
        row_name_style(&ctx.theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(name_lbl, true);

    let code_lbl = ctx.mount_text_styled(
        index_col,
        SmolStr::new_static(""),
        row_code_style(&ctx.theme, p.text_muted),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(code_lbl, true);

    let latest_lbl = ctx.mount_text_styled(
        cells[CompareMoversColumn::Latest.index()],
        SmolStr::new_static("--"),
        numeric_cell_style(&ctx.theme, p.text_primary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(latest_lbl, true);

    let pct_lbl = ctx.mount_text_styled(
        cells[CompareMoversColumn::ChangePct.index()],
        SmolStr::new_static("--"),
        numeric_cell_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(pct_lbl, true);

    let change_lbl = ctx.mount_text_styled(
        cells[CompareMoversColumn::Change.index()],
        SmolStr::new_static("--"),
        numeric_cell_style(&ctx.theme, p.text_secondary),
        LayoutStyle::default()
            .width_percent(1.0)
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(change_lbl, true);

    let status_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .tabular(true)
        .mount(ctx, cells[CompareMoversColumn::Status.index()]);
    ctx.window
        .set_pointer_transparent(status_badge.root(), true);

    let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
    let bt_insp = Rc::clone(&bound_topic);
    let a_insp = Rc::clone(actions);
    let d_insp = dispatcher.clone();
    let inspect_tip = lang.text("widget.market_indices.compare_inspect_row");
    let inspect_btn = Button::icon(IconName::Info, inspect_tip.clone())
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .tooltip(inspect_tip)
        .mount_with(
            ctx,
            cells[CompareMoversColumn::Inspect.index()],
            move || {
                if let Some(topic) = bt_insp.get() {
                    push_action(&a_insp, &d_insp, ViewAction::InspectTopic(topic));
                }
            },
        );
    ctx.window
        .on_event(inspect_btn.root(), EventPhase::Target, |ev, _| {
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

    let bt_row = Rc::clone(&bound_topic);
    let hov_row = Rc::clone(hovered_mover_topic);
    let a_row = Rc::clone(actions);
    let d_row = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                if let Some(topic) = bt_row.get() {
                    hov_row.set(Some(topic));
                    push_action(
                        &a_row,
                        &d_row,
                        ViewAction::HoverTopic {
                            topic: Some(topic),
                            anchor: None,
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
            }
            RoutedEvent::PointerLeave => {
                if let Some(topic) = bt_row.get()
                    && hov_row.get() == Some(topic)
                {
                    hov_row.set(None);
                    push_action(
                        &a_row,
                        &d_row,
                        ViewAction::HoverTopic {
                            topic: None,
                            anchor: None,
                            point: None,
                            enable_preview: false,
                        },
                    );
                }
            }
            RoutedEvent::Click {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                ..
            } => {
                if let Some(topic) = bt_row.get() {
                    push_action(&a_row, &d_row, ViewAction::ToggleCompare(topic));
                    return Propagation::Stop;
                }
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                if let Some(topic) = bt_row.get() {
                    push_action(
                        &a_row,
                        &d_row,
                        ViewAction::OpenContextMenu {
                            topic,
                            pos: position,
                        },
                    );
                    return Propagation::Stop;
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    MoverRowSlot {
        root,
        cells,
        dot,
        name_lbl,
        code_lbl,
        latest_lbl,
        pct_lbl,
        change_lbl,
        status_badge,
        inspect_btn,
        bound_topic,
        hidden: false,
        last_eff_h: eff_row_h,
        last_tier: Some(tier),
        last_tier_quote: None,
        last_name: SmolStr::new_static(""),
        last_code: SmolStr::new_static(""),
        last_latest: SmolStr::new_static("--"),
        last_pct: SmolStr::new_static("--"),
        last_change: SmolStr::new_static("--"),
        last_price_color: None,
        last_pct_color: None,
        last_change_color: None,
        last_dot_col: None,
        last_session: None,
        last_quote_ver: u64::MAX,
        last_scheme: None,
        last_is_zh: false,
    }
}

fn sync_mover_row_slot(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    is_zh: bool,
    engine: &MarketIndicesEngine,
    slot: &mut MoverRowSlot,
    topic: TopicIdx,
    series_color: Option<Color>,
    tier: CompareWidthTier,
    eff_row_h: f32,
) {
    let Some(rec) = engine.topic(topic) else {
        hide_mover_slot(window, slot);
        return;
    };
    let p = theme.palette;
    let rebind = slot.hidden || slot.bound_topic.get() != Some(topic);
    slot.bound_topic.set(Some(topic));

    let eff_h_changed = (slot.last_eff_h - eff_row_h).abs() > 1e-4;
    if slot.hidden || eff_h_changed {
        let was_hidden = slot.hidden;
        slot.hidden = false;
        slot.last_eff_h = eff_row_h;
        let _ = window.set_layout_style(slot.root, mover_row_layout(eff_row_h));
        if was_hidden {
            window.set_a11y_hidden(slot.root, false);
            let tip = lang.text("widget.market_indices.compare_inspect_row");
            slot.inspect_btn.set_label(window, tip.clone());
            window.set_tooltip(slot.inspect_btn.root(), Some(tip));
        }
    }

    if slot.last_tier != Some(tier) {
        slot.last_tier = Some(tier);
        for col in CompareMoversColumn::ALL {
            let _ = window.set_layout_style(slot.cells[col.index()], row_col_layout(col, tier));
        }
    }

    if rebind || slot.last_dot_col != series_color {
        slot.last_dot_col = series_color;
        let vis = if let Some(col) = series_color {
            VisualStyle::default()
                .with_background(col)
                .with_radius(theme.radius.pill)
                .with_opacity(1.0)
        } else {
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(theme.radius.pill)
                .with_opacity(0.0)
        };
        let _ = window.set_visual_style(slot.dot, vis);
    }

    let mut a11y_needs_update = false;
    if rebind || slot.last_is_zh != is_zh {
        slot.last_is_zh = is_zh;
        let name = SmolStr::new(rec.localized_name(is_zh));
        if slot.last_name != name {
            slot.last_name = name.clone();
            window.set_text_content_paint_only(
                slot.name_lbl,
                TextContent::styled(name, row_name_style(theme, p.text_primary)),
            );
            a11y_needs_update = true;
        }
    }

    if slot.last_code != rec.code {
        slot.last_code = rec.code.clone();
        window.set_text_content_paint_only(
            slot.code_lbl,
            TextContent::styled(rec.code.clone(), row_code_style(theme, p.text_muted)),
        );
        a11y_needs_update = true;
    }

    if a11y_needs_update {
        window.set_a11y_label(
            slot.root,
            format_smolstr!("{} ({})", slot.last_name, slot.last_code),
        );
    }

    if tier.shows_column(CompareMoversColumn::Status) {
        let session_key = (rec.session.status, lang.current());
        if rebind || slot.last_session != Some(session_key) {
            slot.last_session = Some(session_key);
            slot.status_badge.set_content(
                window,
                format_session_state(lang, rec.session.status),
                session_badge_tone(rec.session.status),
                theme,
            );
        }
    }

    let quote_ver = rec.quote.map_or(0, |q| q.version);
    let scheme = theme.config.market_scheme;
    let quote_tier_changed = slot.last_tier_quote != Some(tier);
    if rebind
        || quote_tier_changed
        || slot.last_quote_ver != quote_ver
        || slot.last_scheme != Some(scheme)
    {
        slot.last_quote_ver = quote_ver;
        slot.last_scheme = Some(scheme);
        slot.last_tier_quote = Some(tier);

        let dec = rec.clamped_decimals();
        let (latest_txt, pct_txt, change_txt, price_col, delta_col) = if let Some(q) = rec.quote {
            let p_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_primary,
            };
            let d_col = match q.direction {
                MoveDirection::Up => p.market_up,
                MoveDirection::Down => p.market_down,
                MoveDirection::Flat => p.text_secondary,
            };
            (
                format_price(q.last_price, dec, rec.asset_class),
                format_change_pct(q.change_pct),
                format_signed_change(q.delta, dec, rec.asset_class),
                p_col,
                d_col,
            )
        } else {
            (
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                SmolStr::new_static("--"),
                p.text_muted,
                p.text_muted,
            )
        };

        if slot.last_price_color != Some(price_col) {
            slot.last_latest = latest_txt.clone();
            slot.last_price_color = Some(price_col);
            window.set_text_content_paint_only(
                slot.latest_lbl,
                TextContent::styled(latest_txt, numeric_cell_style(theme, price_col)),
            );
        } else if slot.last_latest != latest_txt {
            slot.last_latest = latest_txt.clone();
            window.set_text_paint_only(slot.latest_lbl, latest_txt);
        }

        if slot.last_pct_color != Some(delta_col) {
            slot.last_pct = pct_txt.clone();
            slot.last_pct_color = Some(delta_col);
            window.set_text_content_paint_only(
                slot.pct_lbl,
                TextContent::styled(pct_txt, numeric_cell_style(theme, delta_col)),
            );
        } else if slot.last_pct != pct_txt {
            slot.last_pct = pct_txt.clone();
            window.set_text_paint_only(slot.pct_lbl, pct_txt);
        }

        if tier.shows_column(CompareMoversColumn::Change) {
            if slot.last_change_color != Some(delta_col) {
                slot.last_change = change_txt.clone();
                slot.last_change_color = Some(delta_col);
                window.set_text_content_paint_only(
                    slot.change_lbl,
                    TextContent::styled(change_txt, numeric_cell_style(theme, delta_col)),
                );
            } else if slot.last_change != change_txt {
                slot.last_change = change_txt.clone();
                window.set_text_paint_only(slot.change_lbl, change_txt);
            }
        }
    }
}

fn hide_mover_slot(window: &mut Window, slot: &mut MoverRowSlot) {
    slot.bound_topic.set(None);
    if !slot.hidden {
        slot.hidden = true;
        slot.last_name = SmolStr::new_static("");
        slot.last_code = SmolStr::new_static("");
        slot.last_latest = SmolStr::new_static("");
        slot.last_pct = SmolStr::new_static("");
        slot.last_change = SmolStr::new_static("");
        slot.last_price_color = None;
        slot.last_pct_color = None;
        slot.last_change_color = None;
        slot.last_dot_col = None;
        slot.last_session = None;
        slot.last_quote_ver = u64::MAX;
        slot.last_scheme = None;
        slot.last_tier_quote = None;
        let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
        window.set_a11y_hidden(slot.root, true);
        window.set_text_paint_only(slot.name_lbl, "");
        window.set_text_paint_only(slot.code_lbl, "");
        window.set_text_paint_only(slot.latest_lbl, "");
        window.set_text_paint_only(slot.pct_lbl, "");
        window.set_text_paint_only(slot.change_lbl, "");
    }
}

fn y_axis_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width(px(Y_AXIS_W_PX))
            .height_percent(1.0)
            .flex_shrink(0.0)
            .relative()
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn v_div_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn row_bar_layout(height_px: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .min_width(px(0.0))
        .height(px(height_px))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
        .align_center()
        .gap(px(COL_GAP_PX), px(0.0))
        .overflow_hidden()
}

fn mover_row_layout(height_px: f32) -> LayoutStyle {
    row_bar_layout(height_px)
}

fn col_track_base(col: CompareMoversColumn) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center()
        .overflow_hidden();
    match col {
        CompareMoversColumn::Swatch => base
            .width(px(SWATCH_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        CompareMoversColumn::Index => base
            .flex_grow(2.2)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(LogicalEdges {
                left: px(CELL_EDGE_INSET_PX),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
            }),
        CompareMoversColumn::Latest => base
            .flex_grow(1.1)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        CompareMoversColumn::ChangePct => base
            .width(px(PCT_COL_W_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        CompareMoversColumn::Change => base
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .padding(LogicalEdges {
                left: px(0.0),
                right: px(CELL_EDGE_INSET_PX),
                top: px(0.0),
                bottom: px(0.0),
            })
            .justify_end(),
        CompareMoversColumn::Status => base
            .width(px(STATUS_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
        CompareMoversColumn::Inspect => base
            .width(px(INSPECT_COL_W_PX))
            .flex_shrink(0.0)
            .justify_center(),
    }
}

fn header_col_layout(col: CompareMoversColumn, tier: CompareWidthTier) -> LayoutStyle {
    let mut base = col_track_base(col);
    if col.sort_column().is_some() {
        base = base.gap(px(2.0), px(0.0)).height(px(22.0));
    }
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn row_col_layout(col: CompareMoversColumn, tier: CompareWidthTier) -> LayoutStyle {
    let base = col_track_base(col);
    if tier.shows_column(col) {
        base
    } else {
        base.display_none()
    }
}

fn header_text_align(col: CompareMoversColumn) -> TextAlign {
    if col.is_right_aligned() {
        TextAlign::End
    } else if matches!(
        col,
        CompareMoversColumn::Swatch | CompareMoversColumn::Status | CompareMoversColumn::Inspect
    ) {
        TextAlign::Center
    } else {
        TextAlign::Start
    }
}

fn header_hover_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn header_label_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn mover_row_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_focus_ring(theme.focus_ring())
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn row_name_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::ControlLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn row_code_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color).tabular();
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn numeric_cell_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
