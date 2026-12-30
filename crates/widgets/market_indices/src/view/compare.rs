use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::locale::Locale;
use kytrix_model::{calendar::MarketSessionKind, domains::MarketIndexAssetClass};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    canvas::CanvasContent,
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::BadgeTone,
        icon::IconName,
        plot::{
            frame::{PlotAxisTick, PlotFrame, PlotFrameConfig, PlotFrameHandle, PlotFrameSync},
            scale::PlotRect,
        },
        table::{
            action_cells::{IconActionCell, IconActionCellHandle},
            grid::{Table, TableConfig, TableHandle},
            spec::{
                ColumnAlign, ColumnSpec, SortCycle, SortDirection as TableSortDirection,
                TableSortState, apply_column_layout,
            },
            text_cells::{
                BadgeCell, BadgeCellHandle, CompoundLabelCell, CompoundLabelCellHandle,
                NumericCell, NumericCellHandle,
            },
        },
        virtual_list::{
            HoverOverlay, ListOverlayState, RowBindMeta, RowClickKind, RowSlot, RowSlotHost,
        },
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::NodeId,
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
    scene::{ComparePlotData, CompareSeriesInput, build_compare_base_into, build_compare_hover},
    view::actions::{ActionSink, ViewAction, push_action},
};

const CHART_CARD_H_PX: f32 = 200.0;
const Y_AXIS_W_PX: f32 = 56.0;
const X_AXIS_H_PX: f32 = 18.0;
const Y_TICK_POOL: usize = 9;
const X_TICK_POOL: usize = 3;
const HEADER_H_PX: f32 = 28.0;
pub const MOVER_ROW_H_PX: f32 = 36.0;
const ROW_PAD_X_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const SWATCH_COL_W_PX: f32 = 16.0;
const PCT_COL_W_PX: f32 = 72.0;
const STATUS_COL_W_PX: f32 = 90.0;
const INSPECT_COL_W_PX: f32 = 28.0;
const CHANGE_COL_MIN_W_PX: f32 = 500.0;
const STATUS_COL_MIN_W_PX: f32 = 620.0;
const MOVERS_OVERSCAN: usize = 4;

const COL_ID_SWATCH: &str = "swatch";
const COL_ID_INDEX: &str = "index";
const COL_ID_LATEST: &str = "latest";
const COL_ID_CHANGE_PCT: &str = "change_pct";
const COL_ID_CHANGE: &str = "change";
const COL_ID_STATUS: &str = "status";
const COL_ID_INSPECT: &str = "inspect";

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

    fn sort_column_from_id(id: &str) -> Option<SortColumn> {
        match id {
            COL_ID_INDEX => Some(SortColumn::Name),
            COL_ID_LATEST => Some(SortColumn::Latest),
            COL_ID_CHANGE_PCT => Some(SortColumn::ChangePct),
            COL_ID_CHANGE => Some(SortColumn::Change),
            COL_ID_STATUS => Some(SortColumn::Status),
            _ => None,
        }
    }

    const fn id_for_sort_column(col: SortColumn) -> Option<&'static str> {
        match col {
            SortColumn::Name => Some(COL_ID_INDEX),
            SortColumn::Latest => Some(COL_ID_LATEST),
            SortColumn::ChangePct => Some(COL_ID_CHANGE_PCT),
            SortColumn::Change => Some(COL_ID_CHANGE),
            SortColumn::Status => Some(COL_ID_STATUS),
            SortColumn::UpdatedAt => None,
        }
    }
}

fn build_compare_columns(lang: &LanguageState) -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::fixed(COL_ID_SWATCH, "", SWATCH_COL_W_PX).align(ColumnAlign::Center),
        ColumnSpec::flex(COL_ID_INDEX, lang.text("widget.market_indices.index"), 2.0)
            .align(ColumnAlign::Start)
            .sortable(true),
        ColumnSpec::flex(
            COL_ID_LATEST,
            lang.text("widget.market_indices.latest"),
            1.1,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            COL_ID_CHANGE_PCT,
            lang.text("widget.market_indices.change_percent"),
            PCT_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::flex(
            COL_ID_CHANGE,
            lang.text("widget.market_indices.change"),
            1.0,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(CHANGE_COL_MIN_W_PX),
        ColumnSpec::fixed(
            COL_ID_STATUS,
            lang.text("widget.market_indices.sort.status"),
            STATUS_COL_W_PX,
        )
        .align(ColumnAlign::Center)
        .sortable(true)
        .min_table_width(STATUS_COL_MIN_W_PX),
        ColumnSpec::fixed(COL_ID_INSPECT, "", INSPECT_COL_W_PX).align(ColumnAlign::Center),
    ]
}

fn to_table_sort_state(sort: Option<TableSort>) -> Option<TableSortState> {
    let s = sort?;
    let column_id = CompareMoversColumn::id_for_sort_column(s.column)?;
    let direction = match s.direction {
        SortDirection::Asc => TableSortDirection::Asc,
        SortDirection::Desc => TableSortDirection::Desc,
    };
    Some(TableSortState {
        column_id,
        direction,
    })
}

fn mover_col_spec(col: CompareMoversColumn) -> ColumnSpec {
    match col {
        CompareMoversColumn::Swatch => {
            ColumnSpec::fixed(COL_ID_SWATCH, "", SWATCH_COL_W_PX).align(ColumnAlign::Center)
        }
        CompareMoversColumn::Index => ColumnSpec::flex(COL_ID_INDEX, "", 2.0),
        CompareMoversColumn::Latest => {
            ColumnSpec::flex(COL_ID_LATEST, "", 1.1).align(ColumnAlign::End)
        }
        CompareMoversColumn::ChangePct => {
            ColumnSpec::fixed(COL_ID_CHANGE_PCT, "", PCT_COL_W_PX).align(ColumnAlign::End)
        }
        CompareMoversColumn::Change => {
            ColumnSpec::flex(COL_ID_CHANGE, "", 1.0).align(ColumnAlign::End)
        }
        CompareMoversColumn::Status => {
            ColumnSpec::fixed(COL_ID_STATUS, "", STATUS_COL_W_PX).align(ColumnAlign::Center)
        }
        CompareMoversColumn::Inspect => {
            ColumnSpec::fixed(COL_ID_INSPECT, "", INSPECT_COL_W_PX).align(ColumnAlign::Center)
        }
    }
}

fn mover_cell_layout(col: CompareMoversColumn, tier: CompareWidthTier) -> LayoutStyle {
    if !tier.shows_column(col) {
        return LayoutStyle::default().display_none();
    }
    let mut base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center();
    if col == CompareMoversColumn::Index {
        base = base.overflow_hidden();
    }
    apply_column_layout(&mover_col_spec(col), base)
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

struct MoverRowItem {
    topic: TopicIdx,
    series_color: Option<Color>,
}

struct MoverBindCtx<'a> {
    lang: &'a LanguageState,
    is_zh: bool,
    engine: &'a MarketIndicesEngine,
    tier: CompareWidthTier,
    inspect_tip: SmolStr,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
}

struct MoverRowSlot {
    row_node: NodeId,
    cells: [NodeId; 7],
    dot: NodeId,
    index_cell: CompoundLabelCellHandle,
    latest_cell: NumericCellHandle,
    pct_cell: NumericCellHandle,
    change_cell: NumericCellHandle,
    status_cell: BadgeCellHandle,
    inspect_action: IconActionCellHandle,
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    last_tier: Option<CompareWidthTier>,
    last_tier_quote: Option<CompareWidthTier>,
    last_dot_col: Option<Color>,
    last_session: Option<(MarketSessionKind, Locale)>,
    last_quote_ver: u64,
    last_scheme: Option<MarketColorScheme>,
    last_is_zh: bool,
    last_inspect_tip: SmolStr,
    last_a11y_topic: Option<(TopicIdx, bool)>,
}

impl MoverRowSlot {
    fn invalidate_cache(&mut self) {
        self.last_tier_quote = None;
        self.last_dot_col = None;
        self.last_session = None;
        self.last_quote_ver = u64::MAX;
        self.last_scheme = None;
        self.last_inspect_tip = SmolStr::new_static("");
        self.last_a11y_topic = None;
    }
}

impl RowSlot for MoverRowSlot {
    type Item<'a> = MoverRowItem;
    type Context<'a> = MoverBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let inner = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
                .align_center()
                .gap(px(COL_GAP_PX), px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let initial_tier = CompareWidthTier::Wide;
        let cells = std::array::from_fn(|i| {
            let col = CompareMoversColumn::ALL[i];
            let cell = ctx.mount_box(
                inner,
                mover_cell_layout(col, initial_tier),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(cell, true);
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

        let index_cell = CompoundLabelCell::new()
            .primary_role(TextRole::ControlLabel)
            .secondary_role(TextRole::Meta)
            .mount(ctx, cells[CompareMoversColumn::Index.index()], "", "");

        let latest_cell = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[CompareMoversColumn::Latest.index()], "--");

        let pct_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[CompareMoversColumn::ChangePct.index()], "--");

        let change_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[CompareMoversColumn::Change.index()], "--");

        let status_cell = BadgeCell::new(BadgeTone::Neutral)
            .align(TextAlign::Center)
            .tabular(true)
            .layout(LayoutStyle::default().width_percent(1.0).min_width(px(0.0)))
            .mount(ctx, cells[CompareMoversColumn::Status.index()], "");

        let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
        let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));

        let bt_insp = Rc::clone(&bound_topic);
        let act_insp = Rc::clone(&action_ctx);
        let inspect_action = IconActionCell::new(IconName::Info, "Inspect")
            .icon_size(IconSize::Xs)
            .size(px(24.0))
            .mount_with(
                ctx,
                cells[CompareMoversColumn::Inspect.index()],
                move || {
                    if let Some(topic) = bt_insp.get()
                        && let Some((actions, dispatcher)) = act_insp.borrow().as_ref()
                    {
                        push_action(actions, dispatcher, ViewAction::InspectTopic(topic));
                    }
                },
            );

        Self {
            row_node: host.row_node,
            cells,
            dot,
            index_cell,
            latest_cell,
            pct_cell,
            change_cell,
            status_cell,
            inspect_action,
            bound_topic,
            action_ctx,
            last_tier: Some(initial_tier),
            last_tier_quote: None,
            last_dot_col: None,
            last_session: None,
            last_quote_ver: u64::MAX,
            last_scheme: None,
            last_is_zh: false,
            last_inspect_tip: SmolStr::new_static(""),
            last_a11y_topic: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
        }

        let Some(rec) = user.engine.topic(item.topic) else {
            self.bound_topic.set(None);
            return;
        };

        let p = ctx.theme.palette;
        let rebind = self.bound_topic.get() != Some(item.topic);
        self.bound_topic.set(Some(item.topic));

        if self.last_tier != Some(user.tier) {
            self.last_tier = Some(user.tier);
            for col in CompareMoversColumn::ALL {
                let _ = ctx
                    .window
                    .set_layout_style(self.cells[col.index()], mover_cell_layout(col, user.tier));
            }
        }

        if self.last_inspect_tip != user.inspect_tip {
            self.last_inspect_tip = user.inspect_tip.clone();
            ctx.window
                .set_a11y_label(self.inspect_action.root(), user.inspect_tip.clone());
            self.inspect_action
                .set_tooltip(ctx.window, Some(user.inspect_tip.clone()));
        }

        if rebind || self.last_dot_col != item.series_color {
            self.last_dot_col = item.series_color;
            let vis = if let Some(col) = item.series_color {
                VisualStyle::default()
                    .with_background(col)
                    .with_radius(ctx.theme.radius.pill)
                    .with_opacity(1.0)
            } else {
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(ctx.theme.radius.pill)
                    .with_opacity(0.0)
            };
            let _ = ctx.window.set_visual_style(self.dot, vis);
        }

        if rebind || self.last_is_zh != user.is_zh {
            self.last_is_zh = user.is_zh;
            let name = rec.localized_name(user.is_zh);
            let _ = self
                .index_cell
                .set_texts(ctx.window, name, rec.code.as_str());
            if self.last_a11y_topic != Some((item.topic, user.is_zh)) {
                self.last_a11y_topic = Some((item.topic, user.is_zh));
                ctx.window
                    .set_a11y_label(self.row_node, format_smolstr!("{name} ({})", rec.code));
            }
        }

        if user.tier.shows_column(CompareMoversColumn::Status) {
            let session_key = (rec.session.status, user.lang.current());
            if rebind || self.last_session != Some(session_key) {
                self.last_session = Some(session_key);
                let label = format_session_state(user.lang, rec.session.status);
                self.status_cell.set_content(
                    ctx.window,
                    label.as_str(),
                    session_badge_tone(rec.session.status),
                    &ctx.theme,
                );
            }
        }

        let quote_ver = rec.quote.map_or(0, |q| q.version);
        let scheme = ctx.theme.config.market_scheme;
        let quote_tier_changed = self.last_tier_quote != Some(user.tier);
        if rebind
            || quote_tier_changed
            || self.last_quote_ver != quote_ver
            || self.last_scheme != Some(scheme)
        {
            self.last_quote_ver = quote_ver;
            self.last_scheme = Some(scheme);
            self.last_tier_quote = Some(user.tier);

            let dec = rec.clamped_decimals();
            let (latest_txt, pct_txt, change_txt, price_col, delta_col) = if let Some(q) = rec.quote
            {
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

            let _ = self
                .latest_cell
                .set_text_and_color(ctx.window, latest_txt.as_str(), price_col);
            let _ = self
                .pct_cell
                .set_text_and_color(ctx.window, pct_txt.as_str(), delta_col);
            if user.tier.shows_column(CompareMoversColumn::Change) {
                let _ =
                    self.change_cell
                        .set_text_and_color(ctx.window, change_txt.as_str(), delta_col);
            }
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {
        self.bound_topic.set(None);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.index_cell.sync_theme(window, theme);
        self.latest_cell.sync_theme(window, theme, p.text_primary);
        self.pct_cell.sync_theme(window, theme, p.text_secondary);
        self.change_cell.sync_theme(window, theme, p.text_secondary);
        self.status_cell.sync_theme(window, theme);
        self.inspect_action.sync_theme(window, theme);
        self.invalidate_cache();
    }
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
    plot_frame: PlotFrameHandle,
    empty_chart_lbl: NodeId,
    section_divider: NodeId,
    movers_section: NodeId,
    movers_table: TableHandle<TopicIdx, MoverRowSlot>,
    hovered_mover_topic: Rc<Cell<Option<TopicIdx>>>,
    last_header_locale: Option<Locale>,
    plot_data: ComparePlotData,
    has_plot_data: bool,
    base_chart_content: CanvasContent,
    base_chart_version: u64,
    hover_chart_version: u64,
    last_base_sig: Option<CompareBaseSig>,
    last_plotted_topics: Vec<TopicIdx>,
    base_build_count: u64,
    last_hover_x: Option<f32>,
    last_readout_txt: SmolStr,
    empty_chart_visible: bool,
    last_chips_vis: Option<bool>,
    last_plot_sz: Rc<Cell<(f32, f32)>>,
    last_mv_geom: Rc<Cell<(f32, f32, f32, f32)>>,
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

        let plot_wrap = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(40.0 + X_AXIS_H_PX))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let a_hov_mv = Rc::clone(actions);
        let d_hov_mv = dispatcher.clone();
        let a_hov_lv = Rc::clone(actions);
        let d_hov_lv = dispatcher.clone();
        let plot_frame = PlotFrame::mount(
            ctx,
            plot_wrap,
            PlotFrameConfig::new("Compare chart")
                .left_axis_width(Some(Y_AXIS_W_PX))
                .right_axis_width(Some(Y_AXIS_W_PX))
                .x_axis_height(X_AXIS_H_PX)
                .max_y_ticks(Y_TICK_POOL)
                .max_x_ticks(X_TICK_POOL)
                .enable_zoom_pan(false)
                .show_back_to_latest(false)
                .on_pointer_move(move |local, _rect, _mods| {
                    push_action(&a_hov_mv, &d_hov_mv, ViewAction::CompareHover(local));
                })
                .on_pointer_leave(move || {
                    push_action(&a_hov_lv, &d_hov_lv, ViewAction::CompareHoverLeave);
                }),
        );

        let plot_host = plot_frame.plot_host();
        let empty_chart_lbl = ctx.mount_text_styled(
            plot_host,
            lang.text("widget.market_indices.compare_empty"),
            single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
        );
        ctx.window.set_pointer_transparent(empty_chart_lbl, true);

        let last_plot_sz = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
        let lp_sz = Rc::clone(&last_plot_sz);
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(plot_host, move |geom, _| {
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

        let hovered_mover_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));
        let a_sort = Rc::clone(actions);
        let d_sort = dispatcher.clone();
        let a_click = Rc::clone(actions);
        let d_click = dispatcher.clone();
        let a_act = Rc::clone(actions);
        let d_act = dispatcher.clone();
        let a_ctx = Rc::clone(actions);
        let d_ctx = dispatcher.clone();
        let a_mhov = Rc::clone(actions);
        let d_mhov = dispatcher.clone();
        let hv_cell = Rc::clone(&hovered_mover_topic);
        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();

        let table_cfg = TableConfig::<TopicIdx>::new(
            lang.text("widget.market_indices.compare"),
            build_compare_columns(lang),
        )
        .header_height(HEADER_H_PX)
        .row_height(MOVER_ROW_H_PX)
        .padding_x(ROW_PAD_X_PX)
        .col_gap(COL_GAP_PX)
        .overscan(MOVERS_OVERSCAN)
        .sort_cycle(SortCycle::TriStateWithReset)
        .hover_overlay(HoverOverlay::SingleRow)
        .on_sort(move |col_id, _| {
            if let Some(sc) = CompareMoversColumn::sort_column_from_id(col_id) {
                push_action(&a_sort, &d_sort, ViewAction::ClickCompareSort(sc));
            }
        })
        .on_click(move |&topic, _, kind| {
            if matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                push_action(&a_click, &d_click, ViewAction::ToggleCompare(topic));
            }
        })
        .on_activate(move |&topic, _| {
            push_action(&a_act, &d_act, ViewAction::ToggleCompare(topic));
        })
        .on_context_menu(move |&topic, _, pos| {
            push_action(&a_ctx, &d_ctx, ViewAction::OpenContextMenu { topic, pos });
        })
        .on_hover(move |hit| {
            let topic = hit.map(|(t, _, _)| *t);
            if hv_cell.get() != topic {
                hv_cell.set(topic);
                push_action(
                    &a_mhov,
                    &d_mhov,
                    ViewAction::HoverTopic {
                        topic,
                        anchor: None,
                        point: None,
                        enable_preview: false,
                    },
                );
            }
        })
        .on_scroll(move |next_px| {
            push_action(&a_sc, &d_sc, ViewAction::ScrollMoversPx(next_px));
        });

        let movers_table = Table::<TopicIdx, MoverRowSlot>::mount(ctx, movers_section, table_cfg);

        let last_mv_geom = Rc::new(Cell::new((0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32)));
        let lm_geom = Rc::clone(&last_mv_geom);
        let a_mv = Rc::clone(actions);
        let d_mv = dispatcher.clone();
        ctx.window
            .on_layout_change(movers_table.list_root(), move |geom, _| {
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
            plot_frame,
            empty_chart_lbl,
            section_divider,
            movers_section,
            movers_table,
            hovered_mover_topic,
            last_header_locale: Some(lang.current()),
            plot_data: ComparePlotData::default(),
            has_plot_data: false,
            base_chart_content: CanvasContent::new(),
            base_chart_version: 0,
            hover_chart_version: 0,
            last_base_sig: None,
            last_plotted_topics: Vec::with_capacity(MAX_COMPARE_TOPICS),
            base_build_count: 0,
            last_hover_x: None,
            last_readout_txt: SmolStr::new_static(""),
            empty_chart_visible: true,
            last_chips_vis: Some(true),
            last_plot_sz,
            last_mv_geom,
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

    pub fn movers_header_row_node(&self) -> NodeId {
        self.movers_table
            .header_node()
            .expect("movers table header")
    }

    pub const fn plot_box_node(&self) -> NodeId {
        self.plot_frame.plot_host()
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.plot_frame.base_canvas_node()
    }

    pub const fn overlay_chart_node(&self) -> NodeId {
        self.plot_frame.hover_canvas_node()
    }

    pub const fn base_build_count(&self) -> u64 {
        self.base_build_count
    }

    pub const fn movers_viewport_node(&self) -> NodeId {
        self.movers_table.list_root()
    }

    pub fn max_scroll_px(&self) -> f32 {
        self.movers_table.max_scroll_y()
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
            self.plot_frame.clear_hover_canvas(window);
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
        local_pos: LogicalPoint,
    ) {
        if !self.visible || !self.has_plot_data {
            self.clear_hover(window);
            return;
        }
        if !(local_pos.x.0.is_finite() && local_pos.y.0.is_finite()) {
            self.clear_hover(window);
            return;
        }
        let rect = window.node_screen_rect(self.plot_frame.plot_host());
        if !(rect.size.width.0.is_finite()
            && rect.size.height.0.is_finite()
            && rect.size.width.0 > 4.0
            && rect.size.height.0 > 4.0)
        {
            return;
        }
        let lx = local_pos.x.0;
        let ly = local_pos.y.0;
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

        let mut snap_out = None;
        let next_ver = self.hover_chart_version.wrapping_add(1).max(1);
        self.plot_frame.update_hover_canvas_in_place(window, |out| {
            let snap = build_compare_hover(&self.plot_data, lx, offset, &theme.palette, out);
            if snap.is_some() {
                out.version = next_ver;
            } else {
                out.layers.clear();
                out.version = next_ver;
            }
            snap_out = snap;
        });
        if let Some(snap) = snap_out {
            self.hover_chart_version = next_ver;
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

        let plot_rect_screen = ctx.window.node_screen_rect(self.plot_frame.plot_host());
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
                let mut left_ticks = Vec::with_capacity(Y_TICK_POOL);
                let mut right_ticks = Vec::with_capacity(Y_TICK_POOL);
                let mut x_ticks = Vec::with_capacity(X_TICK_POOL);
                collect_filtered_y_ticks(
                    &self.plot_data.left_y_labels,
                    plot_h,
                    Y_TICK_POOL,
                    &mut left_ticks,
                );
                collect_filtered_y_ticks(
                    &self.plot_data.right_y_labels,
                    plot_h,
                    Y_TICK_POOL,
                    &mut right_ticks,
                );
                collect_filtered_x_ticks(
                    &self.plot_data.x_labels,
                    plot_w,
                    X_TICK_POOL,
                    &mut x_ticks,
                );
                self.plot_frame.sync_data(
                    ctx.window,
                    PlotFrameSync {
                        base_canvas: Some(content),
                        hover_canvas: None,
                        left_ticks: &left_ticks,
                        right_ticks: &right_ticks,
                        x_ticks: &x_ticks,
                        show_back_to_latest: false,
                    },
                );
            } else {
                self.has_plot_data = false;
                self.plot_frame.clear_base_canvas(ctx.window);
                self.plot_frame
                    .sync_data(ctx.window, PlotFrameSync::default());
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
    ) {
        if self.last_header_locale != Some(lang.current()) {
            self.last_header_locale = Some(lang.current());
            self.movers_table
                .set_columns(ctx, build_compare_columns(lang), 0);
        }

        let target_sort = to_table_sort_state(engine.compare_sort());
        self.movers_table.set_sort(ctx, target_sort);

        let rect = ctx.window.node_screen_rect(self.movers_table.root());
        let table_w = if rect.size.width.0.is_finite() && rect.size.width.0 > 0.5 {
            rect.size.width.0
        } else if stage_size.width.0.is_finite() && stage_size.width.0 > 0.5 {
            stage_size.width.0
        } else {
            ctx.window.viewport().width.0
        };
        let tier = CompareWidthTier::from_width(table_w);

        let movers = engine.movers_order();
        if movers.is_empty() {
            self.movers_table.set_overlay_state(
                ctx.window,
                ListOverlayState::Empty {
                    title: lang.text("widget.market_indices.empty_no_matches"),
                    detail: SmolStr::new_static(""),
                },
            );
        } else {
            self.movers_table
                .set_overlay_state(ctx.window, ListOverlayState::Ready);
        }

        if (self.movers_table.scroll_y() - raw_scroll_px).abs() > 0.01 {
            self.movers_table.set_scroll_y(ctx.window, raw_scroll_px);
        }

        let mut bind_ctx = MoverBindCtx {
            lang,
            is_zh: lang.current() == Locale::ZhCn,
            engine,
            tier,
            inspect_tip: lang.text("widget.market_indices.compare_inspect_row"),
            actions: &self.actions,
            dispatcher: &self.dispatcher,
        };
        self.movers_table.sync_rows(
            ctx,
            movers,
            |idx| {
                let topic = movers[idx];
                let series_color = compare_entries
                    .iter()
                    .find(|&&(t, _)| t == topic)
                    .map(|&(_, c)| c);
                MoverRowItem {
                    topic,
                    series_color,
                }
            },
            &mut bind_ctx,
        );
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        let p = ctx.theme.palette;
        self.movers_table
            .set_columns(ctx, build_compare_columns(lang), 0);
        self.movers_table.sync_theme(ctx.window, &ctx.theme);
        self.movers_table
            .set_sort(ctx, to_table_sort_state(engine.compare_sort()));
        self.last_header_locale = Some(lang.current());

        self.plot_frame.sync_theme(ctx.window, &ctx.theme);
        let _ = ctx.window.set_visual_style(
            self.section_divider,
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

        let remove_tip = lang.text("widget.market_indices.context.remove_compare");
        for chip in &mut self.chips {
            chip.remove_btn.sync_theme(ctx.window, &ctx.theme);
            ctx.window
                .set_tooltip(chip.remove_btn.root(), Some(remove_tip.clone()));
            chip.last_code = SmolStr::new_static("");
            chip.last_unit = SmolStr::new_static("");
            chip.last_color = None;
        }
        self.movers_table
            .for_each_slot_mut(MoverRowSlot::invalidate_cache);
        self.last_base_sig = None;
    }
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

fn collect_filtered_y_ticks<'a>(
    labels: &'a [(f32, SmolStr)],
    plot_h: f32,
    max_ticks: usize,
    out: &mut Vec<PlotAxisTick<'a>>,
) {
    out.clear();
    let hi = (plot_h - 15.0).max(0.0);
    let mut prev_top: Option<f32> = None;
    for &(y, ref lbl) in labels {
        if out.len() >= max_ticks || !y.is_finite() {
            break;
        }
        let top = clamp_f32(y - 7.5, 0.0, hi);
        if prev_top.is_some_and(|pt| (top - pt).abs() < 16.0) {
            continue;
        }
        prev_top = Some(top);
        out.push(PlotAxisTick {
            pos_px: y,
            label: lbl.as_str(),
        });
    }
}

fn collect_filtered_x_ticks<'a>(
    labels: &'a [(f32, SmolStr)],
    plot_w: f32,
    max_ticks: usize,
    out: &mut Vec<PlotAxisTick<'a>>,
) {
    out.clear();
    if !(plot_w.is_finite() && plot_w >= 76.0) || labels.is_empty() || max_ticks == 0 {
        return;
    }
    if labels.len() == 3 {
        let (first, mid, last) = (&labels[0], &labels[1], &labels[2]);
        if plot_w >= 234.0 && max_ticks >= 3 {
            out.push(PlotAxisTick {
                pos_px: 0.0,
                label: first.1.as_str(),
            });
            out.push(PlotAxisTick {
                pos_px: plot_w * 0.5,
                label: mid.1.as_str(),
            });
            out.push(PlotAxisTick {
                pos_px: plot_w,
                label: last.1.as_str(),
            });
        } else if plot_w >= 156.0 && max_ticks >= 2 {
            out.push(PlotAxisTick {
                pos_px: 0.0,
                label: first.1.as_str(),
            });
            out.push(PlotAxisTick {
                pos_px: plot_w,
                label: last.1.as_str(),
            });
        } else {
            out.push(PlotAxisTick {
                pos_px: 0.0,
                label: first.1.as_str(),
            });
        }
        return;
    }
    let hi = (plot_w - 76.0).max(0.0);
    let mut prev_left: Option<f32> = None;
    for &(x, ref lbl) in labels {
        if out.len() >= max_ticks || !x.is_finite() {
            break;
        }
        let left = clamp_f32(x - 38.0, 0.0, hi);
        if prev_left.is_some_and(|pl| (left - pl).abs() < 78.0) {
            continue;
        }
        prev_left = Some(left);
        out.push(PlotAxisTick {
            pos_px: x,
            label: lbl.as_str(),
        });
    }
}

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
