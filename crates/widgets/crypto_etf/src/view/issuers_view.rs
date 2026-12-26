use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::KeyCode,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::attach_row_motion,
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    analytics::{IssuerLeaderboardRow, IssuersCompareSet},
    config::{EtfWindow, IssuerSortColumn, IssuerSortSpec, MAX_COMPARE_FUNDS},
    model::{EtfAssetMatrix, MAX_ETF_TICKERS, format_signed_money, format_win_rate},
    scene::{IssuersBaseScene, IssuersHoverFrame, XTick, YAxisGeometry, flow_value_color},
    view::shell::ViewAction,
};

pub const INITIAL_ISSUER_ROW_POOL: usize = 20;
pub const MAX_ISSUER_ROW_POOL: usize = MAX_ETF_TICKERS;
pub const ISSUER_ROW_HEIGHT_PX: f32 = 28.0;
pub const ISSUERS_SUBTAB_BREAKPOINT_H_PX: f32 = 380.0;
const COMPACT_HDR_BREAKPOINT_W_PX: f32 = 400.0;
const CUM_COL_BREAKPOINT_W_PX: f32 = 440.0;
const BAR_COL_BREAKPOINT_W_PX: f32 = 560.0;
const FUND_COL_WIDTH_PX: f32 = 54.0;
const LATEST_COL_WIDE_W_PX: f32 = 66.0;
const LATEST_COL_NARROW_W_PX: f32 = 64.0;
const PERIOD_COL_WIDE_W_PX: f32 = 88.0;
const WIN_RATE_COL_WIDE_W_PX: f32 = 88.0;
const WIN_RATE_COL_COMPACT_W_PX: f32 = 78.0;
const RIGHT_AXIS_WIDTH_PX: f32 = 56.0;
const X_AXIS_HEIGHT_PX: f32 = 24.0;
const RIGHT_Y_TICK_POOL: usize = 8;
const X_TICK_POOL: usize = 12;
const X_TICK_WIDTH_PX: f32 = 76.0;
const HOVER_X_PILL_WIDTH_PX: f32 = 96.0;
const PILL_HEIGHT_PX: f32 = 20.0;
const BADGE_HEIGHT_PX: f32 = 20.0;
const Y_TICK_HEIGHT_PX: f32 = 15.0;
const HEADER_HEIGHT_PX: f32 = 24.0;
const ISSUERS_HOVER_CARD_WIDTH_PX: f32 = 256.0;
const ISSUERS_CARD_DAILY_COL_W_PX: f32 = 72.0;
const ISSUERS_CARD_CUM_COL_W_PX: f32 = 76.0;

pub struct IssuersTableSyncArgs<'a> {
    pub matrix: &'a EtfAssetMatrix,
    pub rows_data: &'a [IssuerLeaderboardRow],
    pub sort_spec: IssuerSortSpec,
    pub window: EtfWindow,
    pub pane_w: f32,
    pub pane_h: f32,
    pub rows_epoch: u64,
}

struct CompareChipSlot {
    root: NodeId,
    dot: NodeId,
    ticker_lbl: NodeId,
    remove_btn: ButtonHandle,
    bound_ticker: Rc<Cell<Option<usize>>>,
    active: bool,
    last_ticker: SmolStr,
    last_color: Option<Color>,
}

struct IssuersHoverCardRowDom {
    row: NodeId,
    swatch: NodeId,
    ticker: NodeId,
    daily_val: NodeId,
    cum_val: NodeId,
    active: bool,
    swatch_color: Option<Color>,
    daily_color: Option<Color>,
    cum_color: Option<Color>,
    last_ticker: SmolStr,
    last_daily: SmolStr,
    last_cum: SmolStr,
}

struct SortHeaderDom {
    button: NodeId,
    label: NodeId,
    icon: NodeId,
    column: IssuerSortColumn,
    last_active: Option<bool>,
    last_descending: Option<bool>,
}

struct IssuerRowDom {
    root: NodeId,
    swatch: NodeId,
    ticker: NodeId,
    latest: NodeId,
    window: NodeId,
    cum_cell: NodeId,
    bar_wrap: NodeId,
    neg_bar: NodeId,
    zero_line: NodeId,
    pos_bar: NodeId,
    cumulative: NodeId,
    win_rate: NodeId,
    bound_ticker: Rc<Cell<Option<usize>>>,
    active: bool,
    rendered_ticker: Option<usize>,
    last_row_data: Option<IssuerLeaderboardRow>,
    last_translate_y: f32,
    last_ticker: SmolStr,
    last_latest: SmolStr,
    last_window: SmolStr,
    last_cum: SmolStr,
    last_win_rate: SmolStr,
    last_swatch: Option<Color>,
    last_latest_col: Option<Color>,
    last_window_col: Option<Color>,
    last_cum_col: Option<Color>,
    last_neg_ratio: f32,
    last_pos_ratio: f32,
    last_show_cum: bool,
    last_show_bar: bool,
    last_compact_hdr: bool,
}

pub struct IssuersView {
    root: NodeId,
    subtab_slot: NodeId,
    subtab_seg: SegmentedControlHandle,
    subtab_visible: bool,
    active_subtab: usize,

    chart_section: NodeId,
    plot_canvas_box: NodeId,
    base_chart_node: NodeId,
    hover_chart_node: NodeId,
    hover_chart_non_empty: bool,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    crosshair_shown: bool,

    right_axis_divider: NodeId,
    right_y_ticks: [NodeId; RIGHT_Y_TICK_POOL],
    right_y_tick_y: [f32; RIGHT_Y_TICK_POOL],
    right_y_tick_labels: [SmolStr; RIGHT_Y_TICK_POOL],
    right_y_tick_occluded: [bool; RIGHT_Y_TICK_POOL],
    latest_right_badge: NodeId,
    latest_right_text: NodeId,
    latest_right_shown: bool,
    latest_right_bg: Option<Color>,
    last_latest_right: SmolStr,
    hover_right_pill: NodeId,
    hover_right_text: NodeId,
    hover_right_shown: bool,
    last_hover_right: SmolStr,

    x_axis_divider: NodeId,
    x_ticks: [NodeId; X_TICK_POOL],
    x_tick_x: [f32; X_TICK_POOL],
    x_tick_labels: [SmolStr; X_TICK_POOL],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
    hover_x_shown: bool,
    last_hover_x: SmolStr,

    hover_card: PersistentHoverCardHandle,
    hover_card_date: NodeId,
    hover_card_col_daily: NodeId,
    hover_card_col_cum: NodeId,
    hover_card_divider: NodeId,
    hover_card_rows: [IssuersHoverCardRowDom; MAX_COMPARE_FUNDS],
    last_card_date: SmolStr,
    last_hover_card_est_h: f32,
    last_hover_card_rebased: Option<bool>,

    section_divider: NodeId,
    chips_row: NodeId,
    chips_visible: bool,
    chip_slots: [CompareChipSlot; MAX_COMPARE_FUNDS],
    reset_btn: ButtonHandle,
    reset_btn_layout: LayoutStyle,
    reset_visible: bool,
    hovered_ticker_guard: Rc<Cell<Option<usize>>>,

    table_section: NodeId,
    header_divider: NodeId,
    headers: [SortHeaderDom; 5],
    rows_viewport: NodeId,
    rows_inner: NodeId,
    rows: Vec<IssuerRowDom>,
    scrollbar: OverlayScrollbarHandle,

    scroll_y: f32,
    total_rows: usize,
    last_row_start: Option<usize>,
    last_vis_row_count: usize,
    last_rows_epoch: u64,
    last_show_cum: bool,
    last_show_bar: bool,
    last_rows_compact_hdr: bool,
    last_compact_hdr: Option<bool>,
    last_hdr_window: Option<EtfWindow>,
    last_compact_state: Option<(bool, usize)>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl IssuersView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let subtab_slot = ctx.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let subtab_seg = mount_subtab_seg(ctx, subtab_slot, lang, 0, actions);

        let chart_section = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(0.45)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_row = ctx.mount_box(
            chart_section,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_canvas_box = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_cursor(plot_canvas_box, Cursor::Crosshair);
        ctx.set_a11y(
            plot_canvas_box,
            accesskit::Role::Canvas,
            lang.text("widget.crypto_etf.issuers_chart"),
            None,
        );

        let base_chart_node = ctx.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().fill(),
        );
        ctx.set_local_layer(base_chart_node, LocalLayer::Base);
        ctx.window.set_pointer_transparent(base_chart_node, true);

        let hover_chart_node = ctx.mount_chart(
            plot_canvas_box,
            ChartContent::default(),
            LayoutStyle::default().absolute().inset_all(px(0.0)),
        );
        ctx.set_local_layer(hover_chart_node, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_chart_node, true);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let crosshair_v = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            ch_vis.clone(),
        );
        ctx.set_local_layer(crosshair_v, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(crosshair_v, true);
        ctx.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);

        let crosshair_h = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            ch_vis,
        );
        ctx.set_local_layer(crosshair_h, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(crosshair_h, true);
        ctx.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);

        let right_axis_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let right_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .width(px(RIGHT_AXIS_WIDTH_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let right_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::Start);
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                right_axis_col,
                "",
                right_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let latest_right_badge = ctx.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_radius(theme.radius.base),
        );
        ctx.set_local_layer(latest_right_badge, LocalLayer::Raised);
        ctx.window.set_pointer_transparent(latest_right_badge, true);
        let mut badge_ts = compact_numeric_style(&theme, p.on_accent, TextAlign::Start);
        badge_ts.font_weight = 600;
        let latest_right_text = ctx.mount_text_styled(
            latest_right_badge,
            "",
            badge_ts,
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(latest_right_text, true);

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.base);
        let hover_right_pill = ctx.mount_box(
            right_axis_col,
            LayoutStyle::default().display_none(),
            pill_vis.clone(),
        );
        ctx.set_local_layer(hover_right_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_right_pill, true);
        ctx.window
            .set_motion_scalar(hover_right_pill, PropertyKind::Opacity, 0.0);
        let hover_right_text = ctx.mount_text_styled(
            hover_right_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Start),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_right_text, true);

        let x_axis_divider = ctx.mount_box(
            chart_section,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let xaxis_and_corner = ctx.mount_box(
            chart_section,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_axis_row = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let x_tick_style = compact_numeric_style(&theme, p.text_muted, TextAlign::Center);
        let x_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                x_axis_row,
                "",
                x_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });
        let hover_x_pill =
            ctx.mount_box(x_axis_row, LayoutStyle::default().display_none(), pill_vis);
        ctx.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(hover_x_pill, true);
        ctx.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hover_x_text = ctx.mount_text_styled(
            hover_x_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_x_text, true);

        let _right_corner = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default()
                .width(px(RIGHT_AXIS_WIDTH_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let section_divider = ctx.mount_box(
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let hovered_ticker_guard: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

        let chips_row = ctx.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let chip_slots = std::array::from_fn(|_| {
            mount_compare_chip_slot(ctx, chips_row, lang, actions, &hovered_ticker_guard)
        });
        let q_reset = Rc::clone(actions);
        let reset_btn = Button::new(lang.text("widget.crypto_etf.compare_reset"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .mount_with(ctx, chips_row, move || {
                q_reset.borrow_mut().push(ViewAction::IssuersResetCompare);
            });
        let reset_btn_layout = ctx
            .window
            .layout_style(reset_btn.root())
            .unwrap_or_default();
        let _ = ctx
            .window
            .set_layout_style(reset_btn.root(), LayoutStyle::default().display_none());

        let table_section = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(0.55)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header_row = ctx.mount_box(
            table_section,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(HEADER_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .gap(px(4.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let headers = mount_sort_headers(ctx, header_row, lang, actions);

        let header_divider = ctx.mount_box(
            table_section,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let rows_viewport = ctx.mount_box(
            table_section,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            rows_viewport,
            accesskit::Role::Table,
            lang.text("widget.crypto_etf.issuers_leaderboard"),
            None,
        );

        let q_vp = Rc::clone(actions);
        let d_vp = dispatcher;
        let mut prev_vp_h = 0.0f32;
        ctx.window.on_layout_change(rows_viewport, move |geom, _| {
            let h = geom.world_rect.size.height.value();
            if h > 1.0 && (h - prev_vp_h).abs() > 0.5 {
                prev_vp_h = h;
                q_vp.borrow_mut()
                    .push(ViewAction::IssuersTableViewportResized { height: h });
                d_vp.post(|| {});
            }
        });

        let rows_inner = ctx.mount_box(
            rows_viewport,
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
            VisualStyle::default(),
        );

        let rows: Vec<IssuerRowDom> = (0..INITIAL_ISSUER_ROW_POOL)
            .map(|_| mount_issuer_row(ctx, rows_inner, actions, &hovered_ticker_guard))
            .collect();

        let q_sb = Rc::clone(actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, rows_viewport, move |next_y| {
            q_sb.borrow_mut().push(ViewAction::IssuersScrollTo(next_y));
        });

        let mut hover_card_date: Option<NodeId> = None;
        let mut hover_card_col_daily: Option<NodeId> = None;
        let mut hover_card_col_cum: Option<NodeId> = None;
        let mut hover_card_divider: Option<NodeId> = None;
        let mut card_rows_opt: [Option<IssuersHoverCardRowDom>; MAX_COMPARE_FUNDS] =
            [const { None }; MAX_COMPARE_FUNDS];

        let hover_card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(ISSUERS_HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .animate_enter(false)
            .mount_persistent(ctx, |c, card_root| {
                let hdr = c.mount_box(
                    card_root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(4.0), px(0.0)),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(hdr, true);

                let mut date_ts = theme.text_style(TextRole::CompactLabel, p.text_secondary);
                date_ts.wrap = TextWrap::NoWrap;
                date_ts.overflow = TextOverflow::Ellipsis;
                date_ts.max_lines = Some(1);
                let date_node = c.mount_text_styled(
                    hdr,
                    "",
                    date_ts,
                    LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                );
                c.window.set_pointer_transparent(date_node, true);
                hover_card_date = Some(date_node);

                let mut col_hdr_ts = theme.text_style(TextRole::Meta, p.text_muted);
                col_hdr_ts.wrap = TextWrap::NoWrap;
                col_hdr_ts.align = TextAlign::End;
                let col_daily = c.mount_text_styled(
                    hdr,
                    lang.text("widget.crypto_etf.col_daily"),
                    col_hdr_ts.clone(),
                    LayoutStyle::default()
                        .width(px(ISSUERS_CARD_DAILY_COL_W_PX))
                        .flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(col_daily, true);
                hover_card_col_daily = Some(col_daily);

                let col_cum = c.mount_text_styled(
                    hdr,
                    lang.text("widget.crypto_etf.col_cumulative"),
                    col_hdr_ts,
                    LayoutStyle::default()
                        .width(px(ISSUERS_CARD_CUM_COL_W_PX))
                        .flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(col_cum, true);
                hover_card_col_cum = Some(col_cum);

                let div = c.mount_box(
                    card_root,
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.0))
                        .flex_shrink(0.0),
                    VisualStyle::default().with_background(p.divider),
                );
                c.window.set_pointer_transparent(div, true);
                hover_card_divider = Some(div);

                let mut ticker_ts = theme.text_style(TextRole::CompactLabel, p.text_primary);
                ticker_ts.wrap = TextWrap::NoWrap;
                ticker_ts.overflow = TextOverflow::Ellipsis;
                ticker_ts.max_lines = Some(1);
                let val_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::End);

                for slot in &mut card_rows_opt {
                    let row = c.mount_box(
                        card_root,
                        LayoutStyle::default().display_none(),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(row, true);
                    let left = c.mount_box(
                        row,
                        LayoutStyle::default()
                            .row()
                            .align_center()
                            .gap(px(5.0), px(0.0))
                            .flex_grow(1.0)
                            .min_width(px(0.0))
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(left, true);
                    let swatch = c.mount_box(
                        left,
                        LayoutStyle::default()
                            .size(px(6.0), px(6.0))
                            .flex_shrink(0.0),
                        VisualStyle::default()
                            .with_background(p.accent)
                            .with_radius(theme.radius.base),
                    );
                    c.window.set_pointer_transparent(swatch, true);
                    let ticker = c.mount_text_styled(
                        left,
                        "",
                        ticker_ts.clone(),
                        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
                    );
                    c.window.set_pointer_transparent(ticker, true);
                    let daily_val = c.mount_text_styled(
                        row,
                        "",
                        val_ts.clone(),
                        LayoutStyle::default()
                            .width(px(ISSUERS_CARD_DAILY_COL_W_PX))
                            .flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(daily_val, true);
                    let cum_val = c.mount_text_styled(
                        row,
                        "",
                        val_ts.clone(),
                        LayoutStyle::default()
                            .width(px(ISSUERS_CARD_CUM_COL_W_PX))
                            .flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(cum_val, true);
                    *slot = Some(IssuersHoverCardRowDom {
                        row,
                        swatch,
                        ticker,
                        daily_val,
                        cum_val,
                        active: false,
                        swatch_color: None,
                        daily_color: None,
                        cum_color: None,
                        last_ticker: SmolStr::new_static(""),
                        last_daily: SmolStr::new_static(""),
                        last_cum: SmolStr::new_static(""),
                    });
                }
            });

        let hover_card_date = hover_card_date.expect("issuers hover card date initialized");
        let hover_card_col_daily =
            hover_card_col_daily.expect("issuers hover card daily col initialized");
        let hover_card_col_cum =
            hover_card_col_cum.expect("issuers hover card cum col initialized");
        let hover_card_divider =
            hover_card_divider.expect("issuers hover card divider initialized");
        let hover_card_rows = card_rows_opt.map(|o| o.expect("issuers hover card row initialized"));

        wire_issuers_plot_events(ctx, plot_canvas_box, Rc::clone(actions));
        wire_table_scroll_events(ctx, rows_viewport, Rc::clone(actions));

        Self {
            root,
            subtab_slot,
            subtab_seg,
            subtab_visible: false,
            active_subtab: 0,
            chart_section,
            plot_canvas_box,
            base_chart_node,
            hover_chart_node,
            hover_chart_non_empty: false,
            crosshair_v,
            crosshair_h,
            crosshair_shown: false,
            right_axis_divider,
            right_y_ticks,
            right_y_tick_y: [f32::NAN; RIGHT_Y_TICK_POOL],
            right_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            right_y_tick_occluded: [false; RIGHT_Y_TICK_POOL],
            latest_right_badge,
            latest_right_text,
            latest_right_shown: false,
            latest_right_bg: None,
            last_latest_right: SmolStr::new_static(""),
            hover_right_pill,
            hover_right_text,
            hover_right_shown: false,
            last_hover_right: SmolStr::new_static(""),
            x_axis_divider,
            x_ticks,
            x_tick_x: [f32::NAN; X_TICK_POOL],
            x_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            hover_x_pill,
            hover_x_text,
            hover_x_shown: false,
            last_hover_x: SmolStr::new_static(""),
            hover_card,
            hover_card_date,
            hover_card_col_daily,
            hover_card_col_cum,
            hover_card_divider,
            hover_card_rows,
            last_card_date: SmolStr::new_static(""),
            last_hover_card_est_h: 120.0,
            last_hover_card_rebased: None,
            section_divider,
            chips_row,
            chips_visible: false,
            chip_slots,
            reset_btn,
            reset_btn_layout,
            reset_visible: false,
            hovered_ticker_guard,
            table_section,
            header_divider,
            headers,
            rows_viewport,
            rows_inner,
            rows,
            scrollbar,
            scroll_y: 0.0,
            total_rows: 0,
            last_row_start: None,
            last_vis_row_count: 0,
            last_rows_epoch: 0,
            last_show_cum: true,
            last_show_bar: true,
            last_rows_compact_hdr: false,
            last_compact_hdr: None,
            last_hdr_window: None,
            last_compact_state: None,
            actions: Rc::clone(actions),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn subtab_slot(&self) -> NodeId {
        self.subtab_slot
    }

    pub const fn chips_row(&self) -> NodeId {
        self.chips_row
    }

    pub fn reset_btn_node(&self) -> NodeId {
        self.reset_btn.root()
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.hover_chart_node
    }

    pub const fn active_subtab(&self) -> usize {
        self.active_subtab
    }

    pub const fn hover_card_root(&self) -> NodeId {
        self.hover_card.root()
    }

    pub fn is_hover_card_visible(&self) -> bool {
        self.hover_card.is_visible()
    }

    pub const fn rows_viewport(&self) -> NodeId {
        self.rows_viewport
    }

    pub fn measure_table_viewport_height(&self, window: &Window) -> Option<f32> {
        let geom = window.node_geometry(self.rows_viewport)?;
        let h = geom.world_rect.size.height.value();
        (h > 1.0).then_some(h)
    }

    pub fn set_visible(&self, window: &mut Window, visible: bool) {
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, layout);
    }

    pub fn set_subtab(&mut self, window: &mut Window, idx: usize, theme: &Theme, pane_h: f32) {
        self.active_subtab = idx.min(1);
        self.subtab_seg
            .set_selected(window, self.active_subtab, theme);
        self.sync_responsive(window, theme, pane_h);
        if self.active_subtab == 0 {
            self.hide_hover_card(window, theme);
        }
    }

    pub fn sync_responsive(&mut self, window: &mut Window, theme: &Theme, pane_h: f32) {
        let compact = pane_h < ISSUERS_SUBTAB_BREAKPOINT_H_PX;
        let state = (compact, if compact { self.active_subtab } else { 0 });
        if self.last_compact_state == Some(state) {
            return;
        }
        self.last_compact_state = Some(state);
        if compact {
            if !self.subtab_visible {
                self.subtab_visible = true;
                let _ = window.set_layout_style(
                    self.subtab_slot,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(28.0))
                        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                        .align_center()
                        .flex_shrink(0.0),
                );
            }
            let _ = window
                .set_layout_style(self.section_divider, LayoutStyle::default().display_none());
            if self.active_subtab == 0 {
                self.hide_hover_card(window, theme);
                let _ = window
                    .set_layout_style(self.chart_section, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(
                    self.table_section,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
            } else {
                let _ = window.set_layout_style(
                    self.chart_section,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .width_percent(1.0)
                        .min_size(px(0.0), px(0.0))
                        .overflow_hidden(),
                );
                let _ = window
                    .set_layout_style(self.table_section, LayoutStyle::default().display_none());
            }
        } else {
            if self.subtab_visible {
                self.subtab_visible = false;
                let _ = window
                    .set_layout_style(self.subtab_slot, LayoutStyle::default().display_none());
            }
            let _ = window.set_layout_style(
                self.chart_section,
                LayoutStyle::default()
                    .column()
                    .flex_grow(0.45)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.section_divider,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1.0))
                    .flex_shrink(0.0),
            );
            let _ = window.set_layout_style(
                self.table_section,
                LayoutStyle::default()
                    .column()
                    .flex_grow(0.55)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            );
        }
    }

    pub fn measure_plot_size(&self, window: &Window) -> Option<LogicalSize> {
        let geom = window.node_geometry(self.plot_canvas_box)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 10.0 && h > 10.0).then_some(geom.world_rect.size)
    }

    pub fn estimate_plot_size(&self, window: &Window) -> LogicalSize {
        let vp = window.viewport();
        let w = (vp.width.value() - RIGHT_AXIS_WIDTH_PX - 1.0).max(120.0);
        let h = ((vp.height.value() - 120.0) * 0.45).max(88.0);
        LogicalSize::new(px(w), px(h))
    }

    pub fn to_canvas_local(&self, window: &Window, screen: LogicalPoint) -> Option<(f32, f32)> {
        let geom = window.node_geometry(self.plot_canvas_box)?;
        let rect = geom.world_rect;
        if rect.size.width.value() <= 10.0 || rect.size.height.value() <= 10.0 {
            return None;
        }
        Some((
            screen.x.value() - rect.origin.x.value(),
            screen.y.value() - rect.origin.y.value(),
        ))
    }

    pub fn scroll_by(&mut self, window: &mut Window, delta_y: f32, pane_h: f32) -> bool {
        let vp_h = self.viewport_height(window, pane_h);
        let content_h = (self.total_rows as f32) * ISSUER_ROW_HEIGHT_PX;
        let max_y = (content_h - vp_h).max(0.0);
        let next = clamp_f32(self.scroll_y + delta_y, 0.0, max_y);
        if (next - self.scroll_y).abs() > 0.25 {
            self.scroll_y = next;
            true
        } else {
            false
        }
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, next_y: f32, pane_h: f32) -> bool {
        let vp_h = self.viewport_height(window, pane_h);
        let content_h = (self.total_rows as f32) * ISSUER_ROW_HEIGHT_PX;
        let max_y = (content_h - vp_h).max(0.0);
        let next = if next_y.is_finite() {
            clamp_f32(next_y, 0.0, max_y)
        } else {
            0.0
        };
        if (next - self.scroll_y).abs() > 0.25 {
            self.scroll_y = next;
            true
        } else {
            false
        }
    }

    pub fn reset_scroll(&mut self) {
        self.scroll_y = 0.0;
        self.last_row_start = None;
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        locale_changed: bool,
    ) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let r = theme.radius.base;
        let div_vis = VisualStyle::default().with_background(p.divider);
        ctx.set_visual_style(self.right_axis_divider, div_vis.clone());
        ctx.set_visual_style(self.x_axis_divider, div_vis.clone());
        ctx.set_visual_style(self.section_divider, div_vis.clone());
        ctx.set_visual_style(self.header_divider, div_vis.clone());

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        ctx.set_visual_style(self.crosshair_v, ch_vis.clone());
        ctx.set_visual_style(self.crosshair_h, ch_vis);

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(r);
        ctx.set_visual_style(self.hover_right_pill, pill_vis.clone());
        ctx.set_visual_style(self.hover_x_pill, pill_vis);

        ctx.window
            .set_text_color(self.hover_right_text, p.text_primary);
        ctx.window.set_text_color(self.hover_x_text, p.text_primary);
        ctx.window
            .set_text_color(self.latest_right_text, p.on_accent);
        self.latest_right_bg = None;

        for &n in &self.right_y_ticks {
            ctx.window.set_text_color(n, p.text_secondary);
        }
        for &n in &self.x_ticks {
            ctx.window.set_text_color(n, p.text_muted);
        }

        let chip_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(r);
        for slot in &mut self.chip_slots {
            slot.last_color = None;
            ctx.set_visual_style(slot.root, chip_vis.clone());
            ctx.window.set_text_color(slot.ticker_lbl, p.text_primary);
        }

        self.hover_card.apply_theme(ctx.window, &theme);
        ctx.window
            .set_text_color(self.hover_card_date, p.text_secondary);
        ctx.window
            .set_text_color(self.hover_card_col_daily, p.text_muted);
        ctx.window
            .set_text_color(self.hover_card_col_cum, p.text_muted);
        ctx.set_visual_style(self.hover_card_divider, div_vis.clone());
        for row in &mut self.hover_card_rows {
            row.swatch_color = None;
            row.daily_color = None;
            row.cum_color = None;
            ctx.window.set_text_color(row.ticker, p.text_primary);
        }

        self.scrollbar.sync_theme(ctx.window, &theme);

        for hdr in &mut self.headers {
            hdr.last_active = None;
            hdr.last_descending = None;
        }
        self.last_hdr_window = None;
        self.last_compact_hdr = None;
        self.last_hover_card_rebased = None;
        self.last_rows_epoch = 0;

        for row in &mut self.rows {
            row.last_row_data = None;
            row.last_swatch = None;
            row.last_latest_col = None;
            row.last_window_col = None;
            row.last_cum_col = None;
            let _ = ctx.window.set_visual_style(row.zero_line, div_vis.clone());
            ctx.window.set_text_color(row.ticker, p.text_primary);
            ctx.window.set_text_color(row.win_rate, p.text_secondary);
            let _ = ctx.window.set_visual_style(
                row.neg_bar,
                VisualStyle::default()
                    .with_background(theme.market_color(false).with_opacity(0.75))
                    .with_radius(r),
            );
            let _ = ctx.window.set_visual_style(
                row.pos_bar,
                VisualStyle::default()
                    .with_background(theme.market_color(true).with_opacity(0.75))
                    .with_radius(r),
            );
        }

        if locale_changed {
            ctx.clear_children(self.subtab_slot);
            self.subtab_seg = mount_subtab_seg(
                ctx,
                self.subtab_slot,
                lang,
                self.active_subtab,
                &self.actions,
            );
            ctx.window.set_a11y_label(
                self.plot_canvas_box,
                lang.text("widget.crypto_etf.issuers_chart"),
            );
            ctx.window.set_a11y_label(
                self.rows_viewport,
                lang.text("widget.crypto_etf.issuers_leaderboard"),
            );
            ctx.window.set_text(
                self.hover_card_col_daily,
                lang.text("widget.crypto_etf.col_daily"),
            );
            let remove_lbl = lang.text("widget.crypto_etf.compare_remove");
            for slot in &self.chip_slots {
                ctx.window
                    .set_tooltip(slot.remove_btn.root(), Some(remove_lbl.clone()));
                ctx.window
                    .set_a11y_label(slot.remove_btn.root(), remove_lbl.clone());
            }
            let reset_lbl = lang.text("widget.crypto_etf.compare_reset");
            self.reset_btn.set_label(ctx.window, reset_lbl);
            for hdr in &self.headers {
                if matches!(
                    hdr.column,
                    IssuerSortColumn::Ticker
                        | IssuerSortColumn::Latest
                        | IssuerSortColumn::Cumulative
                ) {
                    let lbl = lang.text(hdr.column.label_key());
                    ctx.window.set_text(hdr.label, lbl.clone());
                    ctx.window.set_a11y_label(hdr.button, lbl);
                }
            }
        } else {
            self.reset_btn
                .set_tone(ctx.window, ButtonTone::Default, &theme);
            self.reset_btn
                .set_tone(ctx.window, ButtonTone::Ghost, &theme);
        }
    }

    pub fn hide_hover_card(&mut self, window: &mut Window, theme: &Theme) {
        self.hover_card.hide(window, theme);
    }

    pub fn clear_hovered_ticker_guard(&self) {
        self.hovered_ticker_guard.set(None);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.hover_card.unmount(window);
    }

    pub fn clear_chart_surface(&mut self, window: &mut Window, theme: &Theme) {
        window.set_chart(self.base_chart_node, ChartContent::default());
        if self.hover_chart_non_empty {
            self.hover_chart_non_empty = false;
            window.set_chart(self.hover_chart_node, ChartContent::default());
        }
        self.hide_crosshair_and_pills(window);
        self.hide_chips(window);
        self.hide_latest_right_badge(window);
        self.hide_all_ticks(window);
        self.hover_card.hide(window, theme);
    }

    pub fn sync_chips(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        matrix: &EtfAssetMatrix,
        compare_set: &IssuersCompareSet,
    ) {
        let count = compare_set.len().min(MAX_COMPARE_FUNDS);
        if count == 0 {
            self.hide_chips(window);
            return;
        }
        let sp = theme.spacing;
        if !self.chips_visible {
            self.chips_visible = true;
            let _ = window.set_layout_style(
                self.chips_row,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.sm, sp.xs))
                    .align_center()
                    .gap(sp.xs, sp.xs)
                    .flex_shrink(0.0),
            );
        }
        for (slot_idx, slot) in self.chip_slots.iter_mut().enumerate() {
            if slot_idx < count
                && let Some(ti_u8) = compare_set.tickers[slot_idx]
            {
                let ti = usize::from(ti_u8);
                let Some(ticker) = matrix.tickers.get(ti) else {
                    if slot.active {
                        hide_chip_slot(window, slot);
                    }
                    continue;
                };
                if !slot.active {
                    slot.active = true;
                    let _ = window.set_layout_style(slot.root, chip_slot_layout(theme));
                }
                slot.bound_ticker.set(Some(ti));
                let col = theme.series_color(slot_idx);
                if slot.last_color != Some(col) {
                    slot.last_color = Some(col);
                    let _ = window.set_visual_style(
                        slot.dot,
                        VisualStyle::default()
                            .with_background(col)
                            .with_radius(theme.radius.pill),
                    );
                }
                if slot.last_ticker != *ticker {
                    slot.last_ticker = ticker.clone();
                    window.set_text(slot.ticker_lbl, ticker.clone());
                }
            } else if slot.active {
                hide_chip_slot(window, slot);
            }
        }
        let show_reset = !compare_set.is_default;
        if self.reset_visible != show_reset {
            self.reset_visible = show_reset;
            let lay = if show_reset {
                self.reset_btn_layout.clone()
            } else {
                LayoutStyle::default().display_none()
            };
            let _ = window.set_layout_style(self.reset_btn.root(), lay);
        }
    }

    pub fn sync_base_scene(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        scene: &IssuersBaseScene,
        hovered_ticker: Option<usize>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        window.set_chart(self.base_chart_node, scene.compose_content(hovered_ticker));
        if self.last_hover_card_rebased != Some(scene.is_rebased) {
            self.last_hover_card_rebased = Some(scene.is_rebased);
            let col_lbl = if scene.is_rebased {
                lang.text("widget.crypto_etf.col_period_cum")
            } else {
                lang.text("widget.crypto_etf.col_cumulative")
            };
            window.set_text_paint_only(self.hover_card_col_cum, col_lbl);
        }
        let badge_span = self.sync_latest_right_badge(
            window,
            theme,
            scene.latest_right_badge.as_ref(),
            canvas_h,
        );
        self.sync_right_axis_ticks(window, &scene.right_axis, canvas_h, badge_span);
        self.sync_x_ticks(window, &scene.x_ticks, canvas_w);
    }

    pub fn sync_highlight(
        &mut self,
        window: &mut Window,
        scene: &IssuersBaseScene,
        hovered_ticker: Option<usize>,
    ) {
        window.set_chart(self.base_chart_node, scene.compose_content(hovered_ticker));
    }

    pub fn sync_hover_frame(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        matrix: Option<&EtfAssetMatrix>,
        hover: Option<IssuersHoverFrame>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        let Some(frame) = hover else {
            if self.hover_chart_non_empty {
                self.hover_chart_non_empty = false;
                window.set_chart(self.hover_chart_node, ChartContent::default());
            }
            self.hide_crosshair_and_pills(window);
            self.hover_card.hide(window, theme);
            return;
        };

        if let Some(mat) = matrix
            && frame.card.len > 0
        {
            self.sync_hover_card(window, theme, mat, &frame);
        } else {
            self.hover_card.hide(window, theme);
        }

        self.hover_chart_non_empty = true;
        window.set_chart(self.hover_chart_node, frame.hover_content);
        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(frame.snapped_x, dpr);
        let cy = snap_physical(frame.crosshair_y, dpr);

        window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        if !self.crosshair_shown {
            self.crosshair_shown = true;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
        }

        self.sync_hover_right_pill(window, &frame.right_pill, canvas_h, dpr);

        let (xx, xlabel) = &frame.x_pill;
        let hx = snap_clamped_physical(
            *xx - HOVER_X_PILL_WIDTH_PX * 0.5,
            (canvas_w - HOVER_X_PILL_WIDTH_PX).max(0.0),
            dpr,
        );
        if !self.hover_x_shown {
            self.hover_x_shown = true;
            let _ = window.set_layout_style(self.hover_x_pill, hover_x_pill_layout());
        }
        if self.last_hover_x != *xlabel {
            self.last_hover_x = xlabel.clone();
            window.set_text_paint_only(self.hover_x_text, xlabel.clone());
        }
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, hx);
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
    }

    pub fn move_hover_cursor(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        cursor_x: f32,
        crosshair_y: f32,
        y_changed: bool,
        right_pill: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) {
        let rect = window.node_screen_rect(self.plot_canvas_box);
        let screen_pt = LogicalPoint::new(
            px(rect.origin.x.value() + cursor_x),
            px(rect.origin.y.value() + crosshair_y),
        );
        self.hover_card.show_at_point(
            window,
            screen_pt,
            Some(LogicalSize::new(
                px(ISSUERS_HOVER_CARD_WIDTH_PX),
                px(self.last_hover_card_est_h),
            )),
            theme,
        );
        if y_changed {
            let dpr = window.scale().value().max(1.0);
            let cy = snap_physical(crosshair_y, dpr);
            if self.crosshair_shown {
                window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
            }
            if let Some(pill) = right_pill {
                self.sync_hover_right_pill(window, pill, canvas_h, dpr);
            }
        }
    }

    fn sync_hover_right_pill(
        &mut self,
        window: &mut Window,
        right_pill: &(f32, SmolStr, Color),
        canvas_h: f32,
        dpr: f32,
    ) {
        let (ry, rlabel, _) = right_pill;
        let hy = snap_clamped_physical(
            *ry - PILL_HEIGHT_PX * 0.5,
            (canvas_h - PILL_HEIGHT_PX).max(0.0),
            dpr,
        );
        if !self.hover_right_shown {
            self.hover_right_shown = true;
            let _ = window.set_layout_style(self.hover_right_pill, hover_y_pill_layout());
        }
        if self.last_hover_right != *rlabel {
            self.last_hover_right = rlabel.clone();
            window.set_text_paint_only(self.hover_right_text, rlabel.clone());
        }
        window.set_motion_scalar(self.hover_right_pill, PropertyKind::TranslateY, hy);
        window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 1.0);
    }

    pub fn sync_table(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        args: IssuersTableSyncArgs<'_>,
    ) {
        let show_cum = args.pane_w >= CUM_COL_BREAKPOINT_W_PX;
        let compact_hdr = args.pane_w < COMPACT_HDR_BREAKPOINT_W_PX;
        let p = ctx.theme.palette;

        let hdr_text_dirty =
            self.last_hdr_window != Some(args.window) || self.last_compact_hdr != Some(compact_hdr);
        let hdr_layout_dirty =
            show_cum != self.last_show_cum || self.last_compact_hdr != Some(compact_hdr);
        let win_lbl = hdr_text_dirty.then(|| args.window.localized_label(lang));
        let tr = lang.translate();

        for hdr in &mut self.headers {
            if hdr_layout_dirty {
                let lay = match hdr.column {
                    IssuerSortColumn::Ticker => header_col_layout(FUND_COL_WIDTH_PX, false),
                    IssuerSortColumn::Latest => header_col_layout(
                        if show_cum {
                            LATEST_COL_WIDE_W_PX
                        } else {
                            LATEST_COL_NARROW_W_PX
                        },
                        true,
                    ),
                    IssuerSortColumn::Window => {
                        if show_cum {
                            header_col_layout(PERIOD_COL_WIDE_W_PX, true)
                        } else {
                            header_flex_layout(64.0)
                        }
                    }
                    IssuerSortColumn::Cumulative => {
                        if show_cum {
                            header_flex_layout(72.0)
                        } else {
                            LayoutStyle::default().display_none()
                        }
                    }
                    IssuerSortColumn::WinRate => header_col_layout(
                        if compact_hdr {
                            WIN_RATE_COL_COMPACT_W_PX
                        } else {
                            WIN_RATE_COL_WIDE_W_PX
                        },
                        true,
                    ),
                };
                let _ = ctx.window.set_layout_style(hdr.button, lay);
            }
            if let Some(ref wl) = win_lbl {
                match hdr.column {
                    IssuerSortColumn::Window => {
                        let full = t!(
                            tr,
                            "widget.crypto_etf.col_period_window",
                            window = wl.as_str()
                        );
                        let lbl = if compact_hdr {
                            wl.clone()
                        } else {
                            full.clone()
                        };
                        ctx.window.set_text(hdr.label, lbl);
                        ctx.window.set_a11y_label(hdr.button, full);
                    }
                    IssuerSortColumn::WinRate => {
                        let full = t!(
                            tr,
                            "widget.crypto_etf.col_win_rate_window",
                            window = wl.as_str()
                        );
                        let lbl = if compact_hdr {
                            t!(
                                tr,
                                "widget.crypto_etf.col_win_rate_compact",
                                window = wl.as_str()
                            )
                        } else {
                            full.clone()
                        };
                        ctx.window.set_text(hdr.label, lbl);
                        ctx.window.set_a11y_label(hdr.button, full);
                    }
                    _ => {}
                }
            }
            let active = hdr.column == args.sort_spec.column;
            if hdr.last_active != Some(active) {
                hdr.last_active = Some(active);
                let label_col = if active { p.accent } else { p.text_muted };
                ctx.window.set_text_color(hdr.label, label_col);
                ctx.window.set_motion_scalar(
                    hdr.icon,
                    PropertyKind::Opacity,
                    if active { 1.0 } else { 0.0 },
                );
                if !active {
                    hdr.last_descending = None;
                }
            }
            if active && hdr.last_descending != Some(args.sort_spec.descending) {
                hdr.last_descending = Some(args.sort_spec.descending);
                let icon_name = if args.sort_spec.descending {
                    IconName::SortDesc
                } else {
                    IconName::SortAsc
                };
                Icon::new(icon_name)
                    .icon_size(IconSize::Xs)
                    .color(p.accent)
                    .update_node(ctx.window, hdr.icon, p.accent);
            }
        }
        self.last_hdr_window = Some(args.window);
        self.last_compact_hdr = Some(compact_hdr);
        self.sync_table_rows(
            ctx,
            args.matrix,
            args.rows_data,
            args.pane_w,
            args.pane_h,
            args.rows_epoch,
        );
    }

    pub fn sync_table_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        matrix: &EtfAssetMatrix,
        rows_data: &[IssuerLeaderboardRow],
        pane_w: f32,
        pane_h: f32,
        rows_epoch: u64,
    ) {
        self.total_rows = rows_data.len();
        let show_cum = pane_w >= CUM_COL_BREAKPOINT_W_PX;
        let show_bar = pane_w >= BAR_COL_BREAKPOINT_W_PX;
        let compact_hdr = pane_w < COMPACT_HDR_BREAKPOINT_W_PX;
        let theme = ctx.theme.clone();
        let p = theme.palette;

        let vp_h = self.viewport_height(ctx.window, pane_h);
        let content_h = (rows_data.len() as f32) * ISSUER_ROW_HEIGHT_PX;
        let max_y = (content_h - vp_h).max(0.0);
        if self.scroll_y > max_y {
            self.scroll_y = max_y;
        }
        self.scrollbar
            .sync(ctx.window, vp_h, content_h, self.scroll_y);

        let vis_row_count = ((vp_h / ISSUER_ROW_HEIGHT_PX).ceil().max(1.0) as usize + 2)
            .min(rows_data.len().max(1))
            .min(MAX_ISSUER_ROW_POOL);
        self.ensure_row_capacity(ctx, vis_row_count);

        let row_start = (self.scroll_y / ISSUER_ROW_HEIGHT_PX).floor().max(0.0) as usize;
        let sub_y = -(self.scroll_y % ISSUER_ROW_HEIGHT_PX);
        ctx.window
            .set_motion_scalar(self.rows_inner, PropertyKind::TranslateY, sub_y);

        let columns_changed = show_cum != self.last_show_cum
            || show_bar != self.last_show_bar
            || compact_hdr != self.last_rows_compact_hdr;
        self.last_show_cum = show_cum;
        self.last_show_bar = show_bar;
        self.last_rows_compact_hdr = compact_hdr;

        if !columns_changed
            && self.last_row_start == Some(row_start)
            && self.last_vis_row_count == vis_row_count
            && self.last_rows_epoch == rows_epoch
        {
            return;
        }
        self.last_row_start = Some(row_start);
        self.last_vis_row_count = vis_row_count;
        self.last_rows_epoch = rows_epoch;

        let vis_end = (row_start + vis_row_count).min(rows_data.len());
        let active_count = vis_end.saturating_sub(row_start);
        let pool_len = self.rows.len();

        let mut ticker_to_slot = [u8::MAX; MAX_ETF_TICKERS];
        for (slot_idx, row_dom) in self.rows.iter().enumerate() {
            if row_dom.active
                && let Some(ti) = row_dom.rendered_ticker
                && ti < MAX_ETF_TICKERS
            {
                ticker_to_slot[ti] = slot_idx as u8;
            }
        }
        let mut slot_used = [false; MAX_ISSUER_ROW_POOL];
        let mut assigned_slots = [0u8; MAX_ISSUER_ROW_POOL];
        let mut need_assign = [false; MAX_ISSUER_ROW_POOL];
        for vis_offset in 0..active_count {
            let ti = rows_data[row_start + vis_offset].ticker_idx;
            let existing = if ti < MAX_ETF_TICKERS {
                ticker_to_slot[ti]
            } else {
                u8::MAX
            };
            if existing != u8::MAX && !slot_used[usize::from(existing)] {
                slot_used[usize::from(existing)] = true;
                assigned_slots[vis_offset] = existing;
            } else {
                need_assign[vis_offset] = true;
            }
        }
        let mut next_free = 0usize;
        for vis_offset in 0..active_count {
            if need_assign[vis_offset] {
                while next_free < pool_len && slot_used[next_free] {
                    next_free += 1;
                }
                slot_used[next_free] = true;
                assigned_slots[vis_offset] = next_free as u8;
                next_free += 1;
            }
        }

        for vis_offset in 0..active_count {
            let data = &rows_data[row_start + vis_offset];
            let slot_idx = usize::from(assigned_slots[vis_offset]);
            let row_dom = &mut self.rows[slot_idx];
            let was_inactive = !row_dom.active;
            let target_y = (vis_offset as f32) * ISSUER_ROW_HEIGHT_PX;
            if was_inactive || row_dom.last_translate_y != target_y {
                row_dom.active = true;
                row_dom.last_translate_y = target_y;
                let _ = ctx
                    .window
                    .set_layout_style(row_dom.root, issuer_row_layout_at(target_y));
            }
            row_dom.bound_ticker.set(Some(data.ticker_idx));
            row_dom.rendered_ticker = Some(data.ticker_idx);

            let ticker_name = &matrix.tickers[data.ticker_idx];
            if !was_inactive
                && !columns_changed
                && row_dom.last_row_data == Some(*data)
                && row_dom.last_ticker == *ticker_name
                && row_dom.last_show_cum == show_cum
                && row_dom.last_show_bar == show_bar
                && row_dom.last_compact_hdr == compact_hdr
            {
                continue;
            }
            row_dom.last_row_data = Some(*data);

            if row_dom.last_ticker != *ticker_name {
                row_dom.last_ticker = ticker_name.clone();
                ctx.window
                    .set_text_paint_only(row_dom.ticker, ticker_name.clone());
            }

            let swatch_col = data
                .color_slot
                .map_or(Color::TRANSPARENT, |s| theme.series_color(usize::from(s)));
            if row_dom.last_swatch != Some(swatch_col) {
                row_dom.last_swatch = Some(swatch_col);
                let _ = ctx.window.set_visual_style(
                    row_dom.swatch,
                    VisualStyle::default()
                        .with_background(swatch_col)
                        .with_radius(theme.radius.pill),
                );
            }

            if row_dom.last_show_cum != show_cum {
                row_dom.last_show_cum = show_cum;
                let _ = ctx.window.set_layout_style(
                    row_dom.latest,
                    LayoutStyle::default()
                        .width(px(if show_cum {
                            LATEST_COL_WIDE_W_PX
                        } else {
                            LATEST_COL_NARROW_W_PX
                        }))
                        .flex_shrink(0.0),
                );
                let _ = ctx.window.set_layout_style(
                    row_dom.window,
                    if show_cum {
                        LayoutStyle::default()
                            .width(px(PERIOD_COL_WIDE_W_PX))
                            .flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().flex_grow(1.0).min_width(px(64.0))
                    },
                );
                let _ = ctx.window.set_layout_style(
                    row_dom.cum_cell,
                    if show_cum {
                        LayoutStyle::default()
                            .row()
                            .flex_grow(1.0)
                            .min_width(px(72.0))
                            .align_center()
                            .justify_end()
                            .gap(px(6.0), px(0.0))
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            if row_dom.last_compact_hdr != compact_hdr {
                row_dom.last_compact_hdr = compact_hdr;
                let _ = ctx.window.set_layout_style(
                    row_dom.win_rate,
                    LayoutStyle::default()
                        .width(px(if compact_hdr {
                            WIN_RATE_COL_COMPACT_W_PX
                        } else {
                            WIN_RATE_COL_WIDE_W_PX
                        }))
                        .flex_shrink(0.0),
                );
            }

            let (latest_str, latest_col) = match data.latest_flow {
                Some(v) => (format_signed_money(v), flow_value_color(v, &theme)),
                None => (SmolStr::new_static("--"), p.text_muted),
            };
            if row_dom.last_latest != latest_str {
                row_dom.last_latest = latest_str.clone();
                ctx.window.set_text_paint_only(row_dom.latest, latest_str);
            }
            if row_dom.last_latest_col != Some(latest_col) {
                row_dom.last_latest_col = Some(latest_col);
                ctx.window.set_text_color(row_dom.latest, latest_col);
            }

            let win_str = format_signed_money(data.period_flow);
            let win_col = flow_value_color(data.period_flow, &theme);
            if row_dom.last_window != win_str {
                row_dom.last_window = win_str.clone();
                ctx.window.set_text_paint_only(row_dom.window, win_str);
            }
            if row_dom.last_window_col != Some(win_col) {
                row_dom.last_window_col = Some(win_col);
                ctx.window.set_text_color(row_dom.window, win_col);
            }

            if show_cum {
                if row_dom.last_show_bar != show_bar {
                    row_dom.last_show_bar = show_bar;
                    let lay = if show_bar {
                        LayoutStyle::default()
                            .row()
                            .flex_grow(1.0)
                            .min_width(px(36.0))
                            .height(px(8.0))
                            .align_center()
                    } else {
                        LayoutStyle::default().display_none()
                    };
                    let _ = ctx.window.set_layout_style(row_dom.bar_wrap, lay);
                }
                if show_bar {
                    if (row_dom.last_neg_ratio - data.neg_ratio).abs() > 1e-4 {
                        row_dom.last_neg_ratio = data.neg_ratio;
                        let _ = ctx.window.set_layout_style(
                            row_dom.neg_bar,
                            if data.neg_ratio > 0.0 {
                                LayoutStyle::default()
                                    .width_percent(data.neg_ratio)
                                    .height_percent(1.0)
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                    }
                    if (row_dom.last_pos_ratio - data.pos_ratio).abs() > 1e-4 {
                        row_dom.last_pos_ratio = data.pos_ratio;
                        let _ = ctx.window.set_layout_style(
                            row_dom.pos_bar,
                            if data.pos_ratio > 0.0 {
                                LayoutStyle::default()
                                    .width_percent(data.pos_ratio)
                                    .height_percent(1.0)
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                    }
                }

                let cum_str = format_signed_money(data.inception_cum);
                let cum_col = flow_value_color(data.inception_cum, &theme);
                if row_dom.last_cum != cum_str {
                    row_dom.last_cum = cum_str.clone();
                    ctx.window.set_text_paint_only(row_dom.cumulative, cum_str);
                }
                if row_dom.last_cum_col != Some(cum_col) {
                    row_dom.last_cum_col = Some(cum_col);
                    ctx.window.set_text_color(row_dom.cumulative, cum_col);
                }
            }

            let win_rate_str = format_win_rate(data.positive_days, data.present_days);
            if row_dom.last_win_rate != win_rate_str {
                row_dom.last_win_rate = win_rate_str.clone();
                ctx.window
                    .set_text_paint_only(row_dom.win_rate, win_rate_str);
            }
        }

        if active_count < pool_len {
            for (slot_idx, row_dom) in self.rows.iter_mut().enumerate().take(pool_len) {
                if !slot_used[slot_idx] && row_dom.active {
                    row_dom.active = false;
                    row_dom.bound_ticker.set(None);
                    row_dom.rendered_ticker = None;
                    row_dom.last_row_data = None;
                    row_dom.last_translate_y = f32::NAN;
                    let _ = ctx
                        .window
                        .set_layout_style(row_dom.root, LayoutStyle::default().display_none());
                }
            }
        }
    }

    fn ensure_row_capacity(&mut self, ctx: &mut UiContext<'_>, needed: usize) {
        let target = needed.min(MAX_ISSUER_ROW_POOL);
        if target <= self.rows.len() {
            return;
        }
        self.rows.reserve(target - self.rows.len());
        while self.rows.len() < target {
            self.rows.push(mount_issuer_row(
                ctx,
                self.rows_inner,
                &self.actions,
                &self.hovered_ticker_guard,
            ));
        }
    }

    fn viewport_height(&self, window: &Window, pane_h: f32) -> f32 {
        if let Some(h) = self.measure_table_viewport_height(window) {
            return h;
        }
        let est_pane_h = if pane_h.is_finite() && pane_h > 1.0 {
            pane_h
        } else {
            window.viewport().height.value()
        };
        let compact = est_pane_h < ISSUERS_SUBTAB_BREAKPOINT_H_PX;
        let chips_est = 32.0;
        let body_rem = (est_pane_h - 33.0 - chips_est).max(0.0);
        let table_h = if compact {
            (body_rem - 28.0).max(0.0)
        } else {
            body_rem * 0.55
        };
        (table_h - HEADER_HEIGHT_PX - 1.0).max(ISSUER_ROW_HEIGHT_PX)
    }

    fn sync_right_axis_ticks(
        &mut self,
        window: &mut Window,
        axis: &YAxisGeometry,
        canvas_h: f32,
        badge_span: Option<(f32, f32)>,
    ) {
        let max_y = (canvas_h - Y_TICK_HEIGHT_PX).max(0.0);
        let mut used = 0usize;
        let mut last_bot = f32::NEG_INFINITY;
        for tick in &axis.ticks {
            if used >= RIGHT_Y_TICK_POOL {
                break;
            }
            let ty = clamp_f32(tick.y - Y_TICK_HEIGHT_PX * 0.5, 0.0, max_y).round();
            if ty < last_bot + 2.0 {
                continue;
            }
            last_bot = ty + Y_TICK_HEIGHT_PX;
            let occ = badge_span
                .is_some_and(|(b_top, b_bot)| ty < b_bot && (ty + Y_TICK_HEIGHT_PX) > b_top);
            let node = self.right_y_ticks[used];
            if occ {
                if self.right_y_tick_y[used].is_finite() || !self.right_y_tick_occluded[used] {
                    self.right_y_tick_y[used] = ty;
                    self.right_y_tick_occluded[used] = true;
                    self.right_y_tick_labels[used] = SmolStr::new_static("");
                    let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                    window.set_text_paint_only(node, "");
                }
            } else {
                if self.right_y_tick_labels[used] != tick.label {
                    self.right_y_tick_labels[used] = tick.label.clone();
                    window.set_text_paint_only(node, tick.label.clone());
                }
                if self.right_y_tick_y[used] != ty || self.right_y_tick_occluded[used] {
                    self.right_y_tick_y[used] = ty;
                    self.right_y_tick_occluded[used] = false;
                    let _ = window.set_layout_style(
                        node,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(6.0), px(ty))
                            .width(px(RIGHT_AXIS_WIDTH_PX - 8.0)),
                    );
                }
            }
            used += 1;
        }
        for i in used..RIGHT_Y_TICK_POOL {
            if self.right_y_tick_y[i].is_finite() || self.right_y_tick_occluded[i] {
                self.right_y_tick_y[i] = f32::NAN;
                self.right_y_tick_occluded[i] = false;
                self.right_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.right_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.right_y_ticks[i], "");
            }
        }
    }

    fn sync_latest_right_badge(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        badge: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) -> Option<(f32, f32)> {
        let Some((y, label, bg)) = badge else {
            self.hide_latest_right_badge(window);
            return None;
        };
        if self.latest_right_bg != Some(*bg) {
            self.latest_right_bg = Some(*bg);
            let _ = window.set_visual_style(
                self.latest_right_badge,
                VisualStyle::default()
                    .with_background(*bg)
                    .with_radius(theme.radius.base),
            );
        }
        if !self.latest_right_shown {
            self.latest_right_shown = true;
            let _ = window.set_layout_style(
                self.latest_right_badge,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(RIGHT_AXIS_WIDTH_PX - 4.0))
                    .height(px(BADGE_HEIGHT_PX))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center(),
            );
        }
        if self.last_latest_right != *label {
            self.last_latest_right = label.clone();
            window.set_text_paint_only(self.latest_right_text, label.clone());
        }
        let dpr = window.scale().value().max(1.0);
        let ty = snap_clamped_physical(
            *y - BADGE_HEIGHT_PX * 0.5,
            (canvas_h - BADGE_HEIGHT_PX).max(0.0),
            dpr,
        );
        window.set_motion_scalar(self.latest_right_badge, PropertyKind::TranslateY, ty);
        Some((ty - 1.0, ty + BADGE_HEIGHT_PX + 1.0))
    }

    fn hide_latest_right_badge(&mut self, window: &mut Window) {
        if self.latest_right_shown {
            self.latest_right_shown = false;
            self.last_latest_right = SmolStr::new_static("");
            let _ = window.set_layout_style(
                self.latest_right_badge,
                LayoutStyle::default().display_none(),
            );
            window.set_text_paint_only(self.latest_right_text, "");
            window.set_motion_scalar(self.latest_right_badge, PropertyKind::TranslateY, 0.0);
        }
    }

    fn sync_x_ticks(&mut self, window: &mut Window, x_ticks: &[XTick], canvas_w: f32) {
        let max_x = (canvas_w - X_TICK_WIDTH_PX).max(0.0);
        let mut used = 0usize;
        let mut last_right = f32::NEG_INFINITY;
        for tick in x_ticks {
            if used >= X_TICK_POOL {
                break;
            }
            let tx = clamp_f32(tick.x - X_TICK_WIDTH_PX * 0.5, 0.0, max_x).round();
            if tx < last_right + 4.0 {
                continue;
            }
            last_right = tx + X_TICK_WIDTH_PX;
            let node = self.x_ticks[used];
            if self.x_tick_labels[used] != tick.label {
                self.x_tick_labels[used] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
            if self.x_tick_x[used] != tx {
                self.x_tick_x[used] = tx;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(tx), px(4.0))
                        .width(px(X_TICK_WIDTH_PX)),
                );
            }
            used += 1;
        }
        for i in used..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                self.x_tick_labels[i] = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.x_ticks[i], "");
            }
        }
    }

    fn sync_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        matrix: &EtfAssetMatrix,
        frame: &IssuersHoverFrame,
    ) {
        let p = theme.palette;
        let date_str = &frame.x_pill.1;
        if self.last_card_date != *date_str {
            self.last_card_date = date_str.clone();
            window.set_text_paint_only(self.hover_card_date, date_str.clone());
        }

        let row_count = usize::from(frame.card.len).min(MAX_COMPARE_FUNDS);
        for (i, row_dom) in self.hover_card_rows.iter_mut().enumerate() {
            if i < row_count {
                let entry = frame.card.entries[i];
                if !row_dom.active {
                    row_dom.active = true;
                    let _ = window.set_layout_style(
                        row_dom.row,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .gap(px(4.0), px(0.0)),
                    );
                }
                let sw_col = theme.series_color(usize::from(entry.color_slot));
                if row_dom.swatch_color != Some(sw_col) {
                    row_dom.swatch_color = Some(sw_col);
                    let _ = window.set_visual_style(
                        row_dom.swatch,
                        VisualStyle::default()
                            .with_background(sw_col)
                            .with_radius(theme.radius.base),
                    );
                }
                let ticker_name = matrix
                    .tickers
                    .get(usize::from(entry.ticker_idx))
                    .cloned()
                    .unwrap_or_else(|| SmolStr::new_static("--"));
                if row_dom.last_ticker != ticker_name {
                    row_dom.last_ticker = ticker_name.clone();
                    window.set_text_paint_only(row_dom.ticker, ticker_name);
                }

                let (daily_str, daily_col) = match entry.daily_flow {
                    Some(0.0) => (SmolStr::new_static("$0.00M"), p.text_secondary),
                    Some(v) => (format_signed_money(v), flow_value_color(v, theme)),
                    None => (SmolStr::new_static("--"), p.text_muted),
                };
                if row_dom.last_daily != daily_str {
                    row_dom.last_daily = daily_str.clone();
                    window.set_text_paint_only(row_dom.daily_val, daily_str);
                }
                if row_dom.daily_color != Some(daily_col) {
                    row_dom.daily_color = Some(daily_col);
                    window.set_text_color(row_dom.daily_val, daily_col);
                }

                let (cum_str, cum_col) = if !entry.cum_flow.is_finite() {
                    (SmolStr::new_static("--"), p.text_muted)
                } else if entry.cum_flow == 0.0 {
                    (SmolStr::new_static("$0.00M"), p.text_secondary)
                } else {
                    (
                        format_signed_money(entry.cum_flow),
                        flow_value_color(entry.cum_flow, theme),
                    )
                };
                if row_dom.last_cum != cum_str {
                    row_dom.last_cum = cum_str.clone();
                    window.set_text_paint_only(row_dom.cum_val, cum_str);
                }
                if row_dom.cum_color != Some(cum_col) {
                    row_dom.cum_color = Some(cum_col);
                    window.set_text_color(row_dom.cum_val, cum_col);
                }
            } else if row_dom.active {
                row_dom.active = false;
                row_dom.swatch_color = None;
                row_dom.daily_color = None;
                row_dom.cum_color = None;
                row_dom.last_ticker = SmolStr::new_static("");
                row_dom.last_daily = SmolStr::new_static("");
                row_dom.last_cum = SmolStr::new_static("");
                let _ = window.set_layout_style(row_dom.row, LayoutStyle::default().display_none());
                window.set_text_paint_only(row_dom.ticker, "");
                window.set_text_paint_only(row_dom.daily_val, "");
                window.set_text_paint_only(row_dom.cum_val, "");
            }
        }

        let rect = window.node_screen_rect(self.plot_canvas_box);
        let screen_pt = LogicalPoint::new(
            px(rect.origin.x.value() + frame.cursor_x),
            px(rect.origin.y.value() + frame.cursor_y),
        );
        let sp = theme.spacing;
        let active_items = 2 + row_count;
        let gaps_h = (active_items.saturating_sub(1) as f32) * sp.xs.value();
        let rows_h = 16.0 + 1.0 + (row_count as f32) * 16.0;
        let est_h = 2.0 * sp.sm.value() + rows_h + gaps_h;
        self.last_hover_card_est_h = est_h;
        self.hover_card.show_at_point(
            window,
            screen_pt,
            Some(LogicalSize::new(px(ISSUERS_HOVER_CARD_WIDTH_PX), px(est_h))),
            theme,
        );
    }

    fn hide_chips(&mut self, window: &mut Window) {
        if self.chips_visible {
            self.chips_visible = false;
            let _ = window.set_layout_style(self.chips_row, LayoutStyle::default().display_none());
        }
        for slot in &mut self.chip_slots {
            if slot.active {
                hide_chip_slot(window, slot);
            }
        }
        if self.reset_visible {
            self.reset_visible = false;
            let _ = window
                .set_layout_style(self.reset_btn.root(), LayoutStyle::default().display_none());
        }
    }

    fn hide_crosshair_and_pills(&mut self, window: &mut Window) {
        if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        if self.hover_right_shown {
            self.hover_right_shown = false;
            self.last_hover_right = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
            let _ = window
                .set_layout_style(self.hover_right_pill, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hover_right_text, "");
        }
        if self.hover_x_shown {
            self.hover_x_shown = false;
            self.last_hover_x = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            let _ =
                window.set_layout_style(self.hover_x_pill, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hover_x_text, "");
        }
    }

    fn hide_all_ticks(&mut self, window: &mut Window) {
        for i in 0..RIGHT_Y_TICK_POOL {
            if self.right_y_tick_y[i].is_finite() || self.right_y_tick_occluded[i] {
                self.right_y_tick_y[i] = f32::NAN;
                self.right_y_tick_occluded[i] = false;
                self.right_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.right_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.right_y_ticks[i], "");
            }
        }
        for i in 0..X_TICK_POOL {
            if self.x_tick_x[i].is_finite() {
                self.x_tick_x[i] = f32::NAN;
                self.x_tick_labels[i] = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(self.x_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.x_ticks[i], "");
            }
        }
    }
}

fn mount_subtab_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    selected: usize,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let options = vec![
        SegmentedOption::new(
            "leaderboard",
            lang.text("widget.crypto_etf.issuers_leaderboard"),
        ),
        SegmentedOption::new("chart", lang.text("widget.crypto_etf.issuers_chart")),
    ];
    let q = Rc::clone(actions);
    SegmentedControl::new(options, selected)
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.crypto_etf.view_issuers"))
        .mount_with(ctx, parent, move |idx| {
            q.borrow_mut().push(ViewAction::IssuersSubtab(idx));
        })
}

fn mount_compare_chip_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
    hovered_guard: &Rc<Cell<Option<usize>>>,
) -> CompareChipSlot {
    let theme = ctx.theme.clone();
    let p = theme.palette;
    let bound_ticker: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    let root = ctx.mount_box(
        parent,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.base),
    );
    let dot = ctx.mount_box(
        root,
        LayoutStyle::default()
            .size(px(8.0), px(8.0))
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(theme.series_color(0))
            .with_radius(theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(dot, true);

    let mut lbl_ts = theme.text_style(TextRole::CompactLabel, p.text_primary);
    lbl_ts.wrap = TextWrap::NoWrap;
    lbl_ts.overflow = TextOverflow::Ellipsis;
    lbl_ts.max_lines = Some(1);
    let ticker_lbl =
        ctx.mount_text_styled(root, "", lbl_ts, LayoutStyle::default().flex_shrink(0.0));
    ctx.window.set_pointer_transparent(ticker_lbl, true);

    let remove_lbl = lang.text("widget.crypto_etf.compare_remove");
    let bt_rm = Rc::clone(&bound_ticker);
    let q_rm = Rc::clone(actions);
    let remove_btn = Button::icon(IconName::Close, remove_lbl.clone())
        .style(ButtonStyle::TintOnly)
        .size(ControlSize::Xs)
        .icon_size(IconSize::Xs.px())
        .tooltip(remove_lbl)
        .mount_with(ctx, root, move || {
            if let Some(ti) = bt_rm.get() {
                q_rm.borrow_mut().push(ViewAction::IssuersRemoveChip(ti));
            }
        });

    let bt_hov = Rc::clone(&bound_ticker);
    let guard_hov = Rc::clone(hovered_guard);
    let q_hov = Rc::clone(actions);
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                if let Some(ti) = bt_hov.get() {
                    guard_hov.set(Some(ti));
                    q_hov
                        .borrow_mut()
                        .push(ViewAction::IssuersHoverTicker(Some(ti)));
                }
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                if let Some(ti) = bt_hov.get()
                    && guard_hov.get() == Some(ti)
                {
                    guard_hov.set(None);
                    q_hov
                        .borrow_mut()
                        .push(ViewAction::IssuersHoverTicker(None));
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    CompareChipSlot {
        root,
        dot,
        ticker_lbl,
        remove_btn,
        bound_ticker,
        active: false,
        last_ticker: SmolStr::new_static(""),
        last_color: None,
    }
}

fn hide_chip_slot(window: &mut Window, slot: &mut CompareChipSlot) {
    slot.active = false;
    slot.bound_ticker.set(None);
    slot.last_ticker = SmolStr::new_static("");
    slot.last_color = None;
    let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
    window.set_text(slot.ticker_lbl, "");
}

fn chip_slot_layout(theme: &Theme) -> LayoutStyle {
    let sp = theme.spacing;
    LayoutStyle::default()
        .row()
        .height(px(24.0))
        .padding(LogicalEdges::new(sp.sm, px(0.0), sp.xxs, px(0.0)))
        .align_center()
        .gap(sp.xs, px(0.0))
        .flex_shrink(0.0)
}

fn header_flex_layout(min_w: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .min_width(px(min_w))
        .height_percent(1.0)
        .align_center()
        .justify_end()
        .gap(px(3.0), px(0.0))
        .overflow_hidden()
}

fn mount_sort_headers(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> [SortHeaderDom; 5] {
    let p = ctx.theme.palette;
    let specs: [(IssuerSortColumn, Option<f32>, bool); 5] = [
        (IssuerSortColumn::Ticker, Some(FUND_COL_WIDTH_PX), false),
        (IssuerSortColumn::Latest, Some(LATEST_COL_WIDE_W_PX), true),
        (IssuerSortColumn::Window, Some(PERIOD_COL_WIDE_W_PX), true),
        (IssuerSortColumn::Cumulative, None, true),
        (
            IssuerSortColumn::WinRate,
            Some(WIN_RATE_COL_WIDE_W_PX),
            true,
        ),
    ];
    specs.map(|(col, width, align_end)| {
        let lay = match width {
            Some(w) => header_col_layout(w, align_end),
            None => header_flex_layout(72.0),
        };
        let btn = ctx.mount_box(parent, lay, VisualStyle::default());
        let lbl_text = lang.text(col.label_key());
        ctx.set_a11y(btn, accesskit::Role::ColumnHeader, lbl_text.clone(), None);
        ctx.set_focusable(btn, FocusPolicy::TabStop);
        ctx.set_cursor(btn, Cursor::Pointer);
        let mut ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
        ts.wrap = TextWrap::NoWrap;
        ts.overflow = TextOverflow::Ellipsis;
        ts.max_lines = Some(1);
        if align_end {
            ts.align = TextAlign::End;
        }
        let (icon, label) = if align_end {
            let icon = Icon::new(IconName::SortDesc)
                .icon_size(IconSize::Xs)
                .color(p.accent)
                .mount(ctx, btn);
            ctx.window.set_pointer_transparent(icon, true);
            ctx.set_layout_style(
                icon,
                LayoutStyle::default()
                    .size(IconSize::Xs.px(), IconSize::Xs.px())
                    .flex_shrink(0.0),
            );
            ctx.window
                .set_motion_scalar(icon, PropertyKind::Opacity, 0.0);
            let label = ctx.mount_text_styled(
                btn,
                lbl_text,
                ts,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            ctx.window.set_pointer_transparent(label, true);
            (icon, label)
        } else {
            let label = ctx.mount_text_styled(
                btn,
                lbl_text,
                ts,
                LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
            );
            ctx.window.set_pointer_transparent(label, true);
            let icon = Icon::new(IconName::SortDesc)
                .icon_size(IconSize::Xs)
                .color(p.accent)
                .mount(ctx, btn);
            ctx.window.set_pointer_transparent(icon, true);
            ctx.set_layout_style(
                icon,
                LayoutStyle::default()
                    .size(IconSize::Xs.px(), IconSize::Xs.px())
                    .flex_shrink(0.0),
            );
            ctx.window
                .set_motion_scalar(icon, PropertyKind::Opacity, 0.0);
            (icon, label)
        };

        let q = Rc::clone(actions);
        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let q_cb = Rc::clone(&q);
            ctx.window.on_event(btn, phase, move |ev, _| {
                if is_activate(&ev.event) {
                    q_cb.borrow_mut().push(ViewAction::IssuersSort(col));
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });
        }

        SortHeaderDom {
            button: btn,
            label,
            icon,
            column: col,
            last_active: None,
            last_descending: None,
        }
    })
}

fn mount_issuer_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
    hovered_guard: &Rc<Cell<Option<usize>>>,
) -> IssuerRowDom {
    let theme = ctx.theme.clone();
    let p = theme.palette;
    let bound_ticker: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    let row = ctx.mount_surface(
        parent,
        SurfaceRole::FlatRow,
        LayoutStyle::default().display_none(),
    );
    ctx.set_a11y(row, accesskit::Role::Row, SmolStr::new_static(""), None);
    ctx.set_focusable(row, FocusPolicy::TabStop);
    ctx.set_cursor(row, Cursor::Pointer);
    attach_row_motion(ctx, row, Color::TRANSPARENT, false);

    let q_row = Rc::clone(actions);
    let b_row = Rc::clone(&bound_ticker);
    let guard_row = Rc::clone(hovered_guard);
    ctx.window
        .on_event(row, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerEnter { .. } => {
                if let Some(ti) = b_row.get() {
                    guard_row.set(Some(ti));
                    q_row
                        .borrow_mut()
                        .push(ViewAction::IssuersHoverTicker(Some(ti)));
                }
                Propagation::Continue
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                if let Some(ti) = b_row.get()
                    && guard_row.get() == Some(ti)
                {
                    guard_row.set(None);
                    q_row
                        .borrow_mut()
                        .push(ViewAction::IssuersHoverTicker(None));
                }
                Propagation::Continue
            }
            _ if is_activate(&ev.event) => {
                if let Some(ti) = b_row.get() {
                    q_row
                        .borrow_mut()
                        .push(ViewAction::IssuersToggleCompare(ti));
                }
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });

    let swatch = ctx.mount_box(
        row,
        LayoutStyle::default()
            .size(px(6.0), px(6.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_radius(theme.radius.pill),
    );
    ctx.window.set_pointer_transparent(swatch, true);

    let mut ticker_ts = theme.text_style(TextRole::CompactLabel, p.text_primary);
    ticker_ts.wrap = TextWrap::NoWrap;
    ticker_ts.overflow = TextOverflow::Ellipsis;
    ticker_ts.max_lines = Some(1);
    let ticker = ctx.mount_text_styled(
        row,
        "",
        ticker_ts,
        LayoutStyle::default().width(px(44.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(ticker, true);

    let num_end_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::End);
    let latest = ctx.mount_text_styled(
        row,
        "",
        num_end_ts.clone(),
        LayoutStyle::default()
            .width(px(LATEST_COL_WIDE_W_PX))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(latest, true);

    let window_node = ctx.mount_text_styled(
        row,
        "",
        num_end_ts.clone(),
        LayoutStyle::default()
            .width(px(PERIOD_COL_WIDE_W_PX))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(window_node, true);

    let cum_cell = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(72.0))
            .align_center()
            .justify_end()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(cum_cell, true);

    let bar_wrap = ctx.mount_box(
        cum_cell,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(36.0))
            .height(px(8.0))
            .align_center(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(bar_wrap, true);

    let neg_half = ctx.mount_box(
        bar_wrap,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .height_percent(1.0)
            .justify_end()
            .align_center(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(neg_half, true);
    let neg_bar = ctx.mount_box(
        neg_half,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(theme.market_color(false).with_opacity(0.75))
            .with_radius(theme.radius.base),
    );
    ctx.window.set_pointer_transparent(neg_bar, true);

    let zero_line = ctx.mount_box(
        bar_wrap,
        LayoutStyle::default()
            .width(px(1.0))
            .height_percent(1.0)
            .flex_shrink(0.0),
        VisualStyle::default().with_background(p.divider),
    );
    ctx.window.set_pointer_transparent(zero_line, true);

    let pos_half = ctx.mount_box(
        bar_wrap,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .height_percent(1.0)
            .align_center(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(pos_half, true);
    let pos_bar = ctx.mount_box(
        pos_half,
        LayoutStyle::default().display_none(),
        VisualStyle::default()
            .with_background(theme.market_color(true).with_opacity(0.75))
            .with_radius(theme.radius.base),
    );
    ctx.window.set_pointer_transparent(pos_bar, true);

    let cumulative = ctx.mount_text_styled(
        cum_cell,
        "",
        num_end_ts,
        LayoutStyle::default().width(px(72.0)).flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(cumulative, true);

    let win_rate_ts = compact_numeric_style(&theme, p.text_secondary, TextAlign::End);
    let win_rate = ctx.mount_text_styled(
        row,
        "",
        win_rate_ts,
        LayoutStyle::default()
            .width(px(WIN_RATE_COL_WIDE_W_PX))
            .flex_shrink(0.0),
    );
    ctx.window.set_pointer_transparent(win_rate, true);

    IssuerRowDom {
        root: row,
        swatch,
        ticker,
        latest,
        window: window_node,
        cum_cell,
        bar_wrap,
        neg_bar,
        zero_line,
        pos_bar,
        cumulative,
        win_rate,
        bound_ticker,
        active: false,
        rendered_ticker: None,
        last_row_data: None,
        last_translate_y: f32::NAN,
        last_ticker: SmolStr::new_static(""),
        last_latest: SmolStr::new_static(""),
        last_window: SmolStr::new_static(""),
        last_cum: SmolStr::new_static(""),
        last_win_rate: SmolStr::new_static(""),
        last_swatch: None,
        last_latest_col: None,
        last_window_col: None,
        last_cum_col: None,
        last_neg_ratio: -1.0,
        last_pos_ratio: -1.0,
        last_show_cum: true,
        last_show_bar: true,
        last_compact_hdr: false,
    }
}

fn wire_issuers_plot_events(
    ctx: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::IssuersPlotPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerLeave | RoutedEvent::PointerCancel => {
                actions
                    .borrow_mut()
                    .push(ViewAction::IssuersPlotPointerLeave);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ctx.window
            .on_event(plot_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
}

fn wire_table_scroll_events(
    ctx: &mut UiContext<'_>,
    viewport: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let q = Rc::clone(&actions);
        ctx.window.on_event(viewport, phase, move |ev, _| {
            if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                && delta_y.is_finite()
                && delta_y != 0.0
            {
                q.borrow_mut().push(ViewAction::IssuersScrollDelta(delta_y));
                return Propagation::Stop;
            }
            Propagation::Continue
        });
    }
}

fn header_col_layout(width: f32, align_end: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width(px(width))
        .height_percent(1.0)
        .align_center()
        .gap(px(3.0), px(0.0))
        .flex_shrink(0.0)
        .overflow_hidden();
    if align_end { base.justify_end() } else { base }
}

fn issuer_row_layout_at(top_y: f32) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(top_y))
        .width_percent(1.0)
        .height(px(ISSUER_ROW_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(8.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .overflow_hidden()
}

fn compact_numeric_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn hover_y_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px(RIGHT_AXIS_WIDTH_PX - 4.0))
        .height(px(PILL_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .align_center()
}

fn hover_x_pill_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(0.0), px(2.0))
        .width(px(HOVER_X_PILL_WIDTH_PX))
        .height(px(PILL_HEIGHT_PX))
        .align_center()
        .justify_center()
}

#[inline]
fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click { .. }
            | RoutedEvent::KeyDown {
                key: KeyCode::Enter | KeyCode::Space,
                repeat: false,
                ..
            }
    )
}

#[inline]
fn snap_physical(logical: f32, dpr: f32) -> f32 {
    (logical * dpr + 0.5).floor() / dpr
}

#[inline]
fn snap_clamped_physical(logical: f32, max_logical: f32, dpr: f32) -> f32 {
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let max_phys = (max_logical.max(0.0) * dpr).floor().max(0.0);
    clamp_f32((logical * dpr + 0.5).floor(), 0.0, max_phys) / dpr
}
