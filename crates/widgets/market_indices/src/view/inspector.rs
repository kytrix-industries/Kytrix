use std::{cell::Cell, rc::Rc};

use i18n::locale::Locale;
use kytrix_model::domains::MarketIndexAssetClass;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle},
        feedback::{AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone},
        forms::SectionCard,
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::KeyCode,
    finance::plot_frame::PlotRect,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    clock::format_hhmmss,
    engine::MarketIndicesEngine,
    format::{
        format_asset_class, format_change_pct, format_compare_value, format_countdown_localized,
        format_override_kind, format_price, format_range_pos, format_session_state,
        format_signed_change,
    },
    model::{MoveDirection, QuotaStatus, TopicIdx, session_badge_tone},
    scene::{InspectorPlotData, build_inspector_base_into, build_inspector_hover},
    view::{
        actions::{ActionSink, ViewAction, push_action},
        text_sync::{set_text_content_shape_aware, set_text_shape_aware},
    },
};

pub const DOCK_BREAKPOINT_PX: f32 = 800.0;
const DOCK_WIDTH_PX: f32 = 340.0;
const CHART_HEIGHT_PX: f32 = 156.0;
const Y_AXIS_W_PX: f32 = 54.0;
const X_AXIS_H_PX: f32 = 18.0;
const Y_TICK_POOL: usize = 7;
const X_TICK_POOL: usize = 3;

#[derive(Clone, PartialEq)]
struct InspectorChartSig {
    topic: TopicIdx,
    intraday_ver: u64,
    prev_close_bits: u64,
    positive: bool,
    is_prev_session: bool,
    offset: UtcOffset,
    plot_w_q: i32,
    plot_h_q: i32,
    theme: ThemeConfig,
}

#[derive(Clone, Copy)]
struct MetricCellDom {
    lbl: NodeId,
    val: NodeId,
}

pub struct InspectorBodyDom {
    scroll_area: ScrollAreaHandle,
    title_lbl: NodeId,
    code_lbl: NodeId,
    asset_badge: BadgeHandle,
    pin_btn: ButtonHandle,
    compare_btn: ButtonHandle,
    copy_btn: ButtonHandle,
    close_btn: Option<ButtonHandle>,
    session_badge: BadgeHandle,
    countdown_lbl: NodeId,
    override_slot: NodeId,
    override_badge: BadgeHandle,
    override_reason_lbl: NodeId,
    unsub_slot: NodeId,
    unsub_banner: AlertBannerHandle,
    price_lbl: NodeId,
    delta_lbl: NodeId,
    pct_lbl: NodeId,
    updated_lbl: NodeId,
    prev_session_slot: NodeId,
    prev_session_badge: BadgeHandle,
    chart_title_lbl: NodeId,
    hover_readout_lbl: NodeId,
    plot_box: NodeId,
    base_chart_node: NodeId,
    overlay_chart_node: NodeId,
    no_intraday_lbl: NodeId,
    y_axis_div: NodeId,
    y_ticks: [NodeId; Y_TICK_POOL],
    x_axis_div: NodeId,
    x_ticks: [NodeId; X_TICK_POOL],
    metrics: [MetricCellDom; 10],
    bound_topic: Rc<Cell<Option<TopicIdx>>>,
    plot_data: InspectorPlotData,
    has_plot_data: bool,
    base_chart_content: ChartContent,
    hover_chart_content: ChartContent,
    base_chart_version: u64,
    hover_chart_version: u64,
    last_chart_sig: Option<InspectorChartSig>,
    base_build_count: u64,
    last_hover_x: Option<f32>,
    last_readout_txt: SmolStr,
    last_countdown_txt: SmolStr,
    last_countdown_visible: bool,
    no_intraday_visible: bool,
    positive_for_hover: bool,
    last_topic: Option<TopicIdx>,
    last_locale: Option<Locale>,
    last_theme: Option<ThemeConfig>,
    last_title: SmolStr,
    last_code: SmolStr,
    last_asset_txt: SmolStr,
    last_pinned: Option<bool>,
    last_in_compare: Option<bool>,
    last_session_txt: SmolStr,
    last_session_tone: Option<BadgeTone>,
    last_override_vis: Option<bool>,
    last_override_badge_txt: SmolStr,
    last_override_reason_txt: SmolStr,
    last_unsub_vis: Option<bool>,
    last_unsub_txt: SmolStr,
    last_prev_session_vis: Option<bool>,
    last_prev_session_txt: SmolStr,
    last_price_txt: SmolStr,
    last_price_col: Option<Color>,
    last_pct_txt: SmolStr,
    last_delta_txt: SmolStr,
    last_delta_col: Option<Color>,
    last_updated_txt: SmolStr,
    last_metric_vals: [SmolStr; 10],
    last_y_tick_pos: [Option<i32>; Y_TICK_POOL],
    last_y_tick_txt: [SmolStr; Y_TICK_POOL],
    last_x_tick_pos: [Option<i32>; X_TICK_POOL],
    last_x_tick_txt: [SmolStr; X_TICK_POOL],
    last_tick_theme: Option<ThemeConfig>,
}

impl InspectorBodyDom {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        show_close_btn: bool,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let bound_topic: Rc<Cell<Option<TopicIdx>>> = Rc::new(Cell::new(None));

        let scroll_area = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(
                LayoutStyle::default()
                    .column()
                    .fill()
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            )
            .mount(ctx, parent);

        let content = ctx.mount_box(
            scroll_area.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.sm)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let hdr_top = ctx.mount_box(
            content,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );

        let mut title_ts = ctx.theme.text_style(TextRole::SectionTitle, p.text_primary);
        title_ts.wrap = TextWrap::Word;
        let title_lbl = ctx.mount_text_styled(
            hdr_top,
            SmolStr::new_static(""),
            title_ts,
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );

        let hdr_btns = ctx.mount_box(
            hdr_top,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xxs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let bt_pin = Rc::clone(&bound_topic);
        let a_pin = Rc::clone(actions);
        let d_pin = dispatcher.clone();
        let pin_btn = Button::icon(
            IconName::Pin,
            lang.text("widget.market_indices.context.pin"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .mount_with(ctx, hdr_btns, move || {
            if let Some(topic) = bt_pin.get() {
                push_action(&a_pin, &d_pin, ViewAction::TogglePin(topic));
            }
        });

        let bt_cmp = Rc::clone(&bound_topic);
        let a_cmp = Rc::clone(actions);
        let d_cmp = dispatcher.clone();
        let compare_btn = Button::icon(
            IconName::LineChart,
            lang.text("widget.market_indices.context.add_compare"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .mount_with(ctx, hdr_btns, move || {
            if let Some(topic) = bt_cmp.get() {
                push_action(&a_cmp, &d_cmp, ViewAction::ToggleCompare(topic));
            }
        });

        let bt_cp = Rc::clone(&bound_topic);
        let a_cp = Rc::clone(actions);
        let d_cp = dispatcher.clone();
        let copy_btn = Button::icon(
            IconName::Copy,
            lang.text("widget.market_indices.context.copy_summary"),
        )
        .size(ControlSize::Xs)
        .style(ButtonStyle::TintOnly)
        .mount_with(ctx, hdr_btns, move || {
            if let Some(topic) = bt_cp.get() {
                push_action(&a_cp, &d_cp, ViewAction::CopySummary(topic));
            }
        });

        let close_btn = show_close_btn.then(|| {
            let a_cl = Rc::clone(actions);
            let d_cl = dispatcher.clone();
            Button::icon(
                IconName::Close,
                lang.text("widget.market_indices.inspector.close"),
            )
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .mount_with(ctx, hdr_btns, move || {
                push_action(&a_cl, &d_cl, ViewAction::CloseInspector);
            })
        });

        let meta_row = ctx.mount_box(
            content,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .gap(sp.xs, sp.xs)
                .wrap(),
            VisualStyle::default(),
        );
        let code_lbl = ctx.mount_text_styled(
            meta_row,
            SmolStr::new_static(""),
            single_line_style(
                &ctx.theme,
                TextRole::Code,
                p.text_secondary,
                TextAlign::Start,
            ),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let asset_badge = Badge::new("").tone(BadgeTone::Neutral).mount(ctx, meta_row);

        let session_row = ctx.mount_box(
            content,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, sp.xs)
                .wrap(),
            VisualStyle::default(),
        );
        let session_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, session_row);
        let countdown_lbl = ctx.mount_text_styled(
            session_row,
            SmolStr::new_static(""),
            single_line_style(
                &ctx.theme,
                TextRole::NumericCompact,
                p.text_secondary,
                TextAlign::End,
            ),
            LayoutStyle::default().display_none(),
        );

        let override_slot = ctx.mount_box(
            content,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let override_badge = Badge::new("")
            .tone(BadgeTone::Warning)
            .mount(ctx, override_slot);
        let mut reason_ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
        reason_ts.wrap = TextWrap::Word;
        let override_reason_lbl = ctx.mount_text_styled(
            override_slot,
            SmolStr::new_static(""),
            reason_ts,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );

        let unsub_slot = ctx.mount_box(
            content,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let unsub_banner = AlertBanner::new(
            lang.text("widget.market_indices.inspector.unsubscribed_notice"),
            AlertTone::Warning,
        )
        .mount(ctx, unsub_slot);

        let quote_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ctx, content);
        let price_row = ctx.mount_box(
            quote_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        let price_lbl = ctx.mount_text_styled(
            price_row,
            SmolStr::new_static("--"),
            single_line_style(
                &ctx.theme,
                TextRole::DisplayKpi,
                p.text_primary,
                TextAlign::Start,
            ),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0)),
        );
        let delta_col = ctx.mount_box(
            price_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let pct_lbl = ctx.mount_text_styled(
            delta_col,
            SmolStr::new_static("--"),
            single_line_style(&ctx.theme, TextRole::Numeric, p.text_muted, TextAlign::End),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let delta_lbl = ctx.mount_text_styled(
            delta_col,
            SmolStr::new_static("--"),
            single_line_style(
                &ctx.theme,
                TextRole::NumericCompact,
                p.text_muted,
                TextAlign::End,
            ),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let updated_row = ctx.mount_box(
            quote_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let updated_lbl = ctx.mount_text_styled(
            updated_row,
            SmolStr::new_static("--:--:--"),
            single_line_style(
                &ctx.theme,
                TextRole::NumericCompact,
                p.text_muted,
                TextAlign::Start,
            ),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let prev_session_slot = ctx.mount_box(
            updated_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let prev_session_badge =
            Badge::new(lang.text("widget.market_indices.previous_session_badge"))
                .tone(BadgeTone::Neutral)
                .mount(ctx, prev_session_slot);

        let chart_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ctx, content);
        let chart_hdr = ctx.mount_box(
            chart_card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let chart_title_lbl = ctx.mount_text_styled(
            chart_hdr,
            lang.text("widget.market_indices.inspector.intraday_chart"),
            single_line_style(
                &ctx.theme,
                TextRole::ControlLabel,
                p.text_secondary,
                TextAlign::Start,
            ),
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
                .height(px(CHART_HEIGHT_PX))
                .overflow_hidden(),
            VisualStyle::default(),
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

        let no_intraday_lbl = ctx.mount_text_styled(
            plot_box,
            lang.text("widget.market_indices.inspector.no_intraday"),
            single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
        );
        ctx.window.set_pointer_transparent(no_intraday_lbl, true);

        let y_axis_div = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let y_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default()
                .column()
                .width(px(Y_AXIS_W_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                y_axis_col,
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
                        push_action(&a_hov, &d_hov, ViewAction::InspectorHover(position));
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(&a_hov, &d_hov, ViewAction::InspectorHoverLeave);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let last_sz = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(plot_box, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 4.0 && h > 4.0 {
                let (pw, ph) = last_sz.get();
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    last_sz.set((w, h));
                    push_action(&a_sz, &d_sz, ViewAction::InspectorPlotResized);
                }
            }
        });

        let metrics_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ctx, content);

        let metric_keys = metric_label_keys();
        let mut metrics_vec = Vec::with_capacity(10);
        for row_idx in 0..5 {
            let row = ctx.mount_box(
                metrics_card,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .gap(sp.sm, px(0.0)),
                VisualStyle::default(),
            );
            for col_idx in 0..2 {
                let idx = row_idx * 2 + col_idx;
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .gap(px(0.0), px(2.0)),
                    VisualStyle::default(),
                );
                let lbl = ctx.mount_text_styled(
                    cell,
                    lang.text(metric_keys[idx]),
                    single_line_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                    LayoutStyle::default().width_percent(1.0),
                );
                let val = ctx.mount_text_styled(
                    cell,
                    SmolStr::new_static("--"),
                    single_line_style(
                        &ctx.theme,
                        TextRole::NumericCompact,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    LayoutStyle::default().width_percent(1.0),
                );
                metrics_vec.push(MetricCellDom { lbl, val });
            }
        }
        let metrics: [MetricCellDom; 10] = metrics_vec
            .try_into()
            .unwrap_or_else(|_| unreachable!("10 metric cells"));

        Self {
            scroll_area,
            title_lbl,
            code_lbl,
            asset_badge,
            pin_btn,
            compare_btn,
            copy_btn,
            close_btn,
            session_badge,
            countdown_lbl,
            override_slot,
            override_badge,
            override_reason_lbl,
            unsub_slot,
            unsub_banner,
            price_lbl,
            delta_lbl,
            pct_lbl,
            updated_lbl,
            prev_session_slot,
            prev_session_badge,
            chart_title_lbl,
            hover_readout_lbl,
            plot_box,
            base_chart_node,
            overlay_chart_node,
            no_intraday_lbl,
            y_axis_div,
            y_ticks,
            x_axis_div,
            x_ticks,
            metrics,
            bound_topic,
            plot_data: InspectorPlotData::default(),
            has_plot_data: false,
            base_chart_content: ChartContent::new(),
            hover_chart_content: ChartContent::new(),
            base_chart_version: 0,
            hover_chart_version: 0,
            last_chart_sig: None,
            base_build_count: 0,
            last_hover_x: None,
            last_readout_txt: SmolStr::new_static(""),
            last_countdown_txt: SmolStr::new_static(""),
            last_countdown_visible: false,
            no_intraday_visible: true,
            positive_for_hover: true,
            last_topic: None,
            last_locale: None,
            last_theme: None,
            last_title: SmolStr::new_static(""),
            last_code: SmolStr::new_static(""),
            last_asset_txt: SmolStr::new_static(""),
            last_pinned: None,
            last_in_compare: None,
            last_session_txt: SmolStr::new_static(""),
            last_session_tone: None,
            last_override_vis: None,
            last_override_badge_txt: SmolStr::new_static(""),
            last_override_reason_txt: SmolStr::new_static(""),
            last_unsub_vis: None,
            last_unsub_txt: SmolStr::new_static(""),
            last_prev_session_vis: None,
            last_prev_session_txt: SmolStr::new_static(""),
            last_price_txt: SmolStr::new_static(""),
            last_price_col: None,
            last_pct_txt: SmolStr::new_static(""),
            last_delta_txt: SmolStr::new_static(""),
            last_delta_col: None,
            last_updated_txt: SmolStr::new_static(""),
            last_metric_vals: std::array::from_fn(|_| SmolStr::new_static("")),
            last_y_tick_pos: [None; Y_TICK_POOL],
            last_y_tick_txt: std::array::from_fn(|_| SmolStr::new_static("")),
            last_x_tick_pos: [None; X_TICK_POOL],
            last_x_tick_txt: std::array::from_fn(|_| SmolStr::new_static("")),
            last_tick_theme: None,
        }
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

    pub fn sync_topic(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        let Some(rec) = engine.topic(topic) else {
            return;
        };
        let p = theme.palette;
        let locale = lang.current();
        let is_zh = locale == Locale::ZhCn;
        let locale_changed = self.last_locale != Some(locale);
        let theme_changed = self.last_theme != Some(theme.config);
        self.last_topic = Some(topic);
        self.last_locale = Some(locale);
        self.last_theme = Some(theme.config);
        self.bound_topic.set(Some(topic));

        let name = SmolStr::new(rec.localized_name(is_zh));
        if self.last_title != name {
            self.last_title = name.clone();
            let _ = window.set_text(self.title_lbl, name);
        }
        if self.last_code != rec.code {
            self.last_code = rec.code.clone();
            let _ = window.set_text(self.code_lbl, rec.code.clone());
        }
        let asset_txt = format_asset_class(lang, rec.asset_class);
        if theme_changed || self.last_asset_txt != asset_txt {
            self.last_asset_txt = asset_txt.clone();
            self.asset_badge
                .set_content(window, asset_txt, BadgeTone::Neutral, theme);
        }

        if theme_changed || locale_changed || self.last_pinned != Some(rec.pinned) {
            self.last_pinned = Some(rec.pinned);
            self.pin_btn.set_icon(
                window,
                if rec.pinned {
                    IconName::PinFill
                } else {
                    IconName::Pin
                },
                theme,
            );
            self.pin_btn.set_active(window, rec.pinned, theme);
            let pin_tip = lang.text(if rec.pinned {
                "widget.market_indices.context.unpin"
            } else {
                "widget.market_indices.context.pin"
            });
            window.set_tooltip(self.pin_btn.root(), Some(pin_tip.clone()));
            window.set_a11y_label(self.pin_btn.root(), pin_tip);
        }

        if theme_changed || locale_changed || self.last_in_compare != Some(rec.in_compare) {
            self.last_in_compare = Some(rec.in_compare);
            self.compare_btn.set_active(window, rec.in_compare, theme);
            let cmp_tip = lang.text(if rec.in_compare {
                "widget.market_indices.context.remove_compare"
            } else {
                "widget.market_indices.context.add_compare"
            });
            window.set_tooltip(self.compare_btn.root(), Some(cmp_tip.clone()));
            window.set_a11y_label(self.compare_btn.root(), cmp_tip);
        }

        if locale_changed {
            let copy_tip = lang.text("widget.market_indices.context.copy_summary");
            window.set_tooltip(self.copy_btn.root(), Some(copy_tip.clone()));
            window.set_a11y_label(self.copy_btn.root(), copy_tip);
        }

        let sess_txt = format_session_state(lang, rec.session.status);
        let sess_tone = session_badge_tone(rec.session.status);
        if theme_changed
            || self.last_session_txt != sess_txt
            || self.last_session_tone != Some(sess_tone)
        {
            self.last_session_txt = sess_txt.clone();
            self.last_session_tone = Some(sess_tone);
            self.session_badge
                .set_content(window, sess_txt, sess_tone, theme);
        }

        self.sync_countdown_only(window, lang, engine, topic, now_sec);

        let show_ov = rec.session.override_kind.is_some();
        if self.last_override_vis != Some(show_ov) {
            self.last_override_vis = Some(show_ov);
            let _ = window.set_layout_style(
                self.override_slot,
                if show_ov {
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(theme.spacing.xs, px(0.0))
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if let Some(ov_kind) = rec.session.override_kind {
            let ov_txt = format_override_kind(lang, ov_kind);
            if theme_changed || self.last_override_badge_txt != ov_txt {
                self.last_override_badge_txt = ov_txt.clone();
                self.override_badge
                    .set_content(window, ov_txt, BadgeTone::Warning, theme);
            }
            let reason_txt = rec
                .session
                .override_reason
                .as_ref()
                .map(|r| r.pick(is_zh))
                .filter(|s| !s.is_empty())
                .map(|s| {
                    lang.translate()
                        .format("widget.market_indices.calendar_reason", &[("reason", &s)])
                })
                .unwrap_or_default();
            if self.last_override_reason_txt != reason_txt {
                self.last_override_reason_txt = reason_txt.clone();
                let _ = window.set_text(self.override_reason_lbl, reason_txt);
            }
        } else if !self.last_override_reason_txt.is_empty() {
            self.last_override_reason_txt = SmolStr::new_static("");
            let _ = window.set_text(self.override_reason_lbl, "");
        }

        let show_unsub = rec.quota == QuotaStatus::Overflow;
        if self.last_unsub_vis != Some(show_unsub) {
            self.last_unsub_vis = Some(show_unsub);
            let _ = window.set_layout_style(
                self.unsub_slot,
                if show_unsub {
                    LayoutStyle::default().column().width_percent(1.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show_unsub {
            let unsub_txt = lang.text("widget.market_indices.inspector.unsubscribed_notice");
            if theme_changed || self.last_unsub_txt != unsub_txt {
                self.last_unsub_txt = unsub_txt.clone();
                self.unsub_banner
                    .set_content(window, AlertTone::Warning, unsub_txt, None, theme);
            }
        }

        let dec = rec.clamped_decimals();
        let (price_txt, delta_txt, pct_txt, updated_txt, price_col, delta_col, positive) =
            if let Some(q) = rec.quote {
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
                    format_signed_change(q.delta, dec, rec.asset_class),
                    format_change_pct(q.change_pct),
                    format_hhmmss(q.timestamp_ms, offset),
                    p_col,
                    d_col,
                    q.change_pct >= 0.0,
                )
            } else {
                (
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--"),
                    SmolStr::new_static("--:--:--"),
                    p.text_muted,
                    p.text_muted,
                    true,
                )
            };
        self.positive_for_hover = positive;

        let price_col_changed = theme_changed || self.last_price_col != Some(price_col);
        self.last_price_col = Some(price_col);
        set_text_content_shape_aware(
            window,
            self.price_lbl,
            &mut self.last_price_txt,
            price_txt.clone(),
            single_line_style(theme, TextRole::DisplayKpi, price_col, TextAlign::Start),
            price_col_changed,
        );
        let delta_col_changed = theme_changed || self.last_delta_col != Some(delta_col);
        set_text_content_shape_aware(
            window,
            self.pct_lbl,
            &mut self.last_pct_txt,
            pct_txt.clone(),
            single_line_style(theme, TextRole::Numeric, delta_col, TextAlign::End),
            delta_col_changed,
        );
        set_text_content_shape_aware(
            window,
            self.delta_lbl,
            &mut self.last_delta_txt,
            delta_txt.clone(),
            single_line_style(theme, TextRole::NumericCompact, delta_col, TextAlign::End),
            delta_col_changed,
        );
        set_text_shape_aware(
            window,
            self.updated_lbl,
            &mut self.last_updated_txt,
            updated_txt,
        );

        let show_prev = rec.intraday.is_previous_session;
        if self.last_prev_session_vis != Some(show_prev) {
            self.last_prev_session_vis = Some(show_prev);
            let _ = window.set_layout_style(
                self.prev_session_slot,
                if show_prev {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show_prev {
            let prev_txt = lang.text("widget.market_indices.previous_session_badge");
            if theme_changed || self.last_prev_session_txt != prev_txt {
                self.last_prev_session_txt = prev_txt.clone();
                self.prev_session_badge
                    .set_content(window, prev_txt, BadgeTone::Neutral, theme);
            }
        }

        let metric_values: [SmolStr; 10] = if let Some(q) = rec.quote {
            [
                price_txt,
                delta_txt,
                pct_txt,
                format_price(q.open_price, dec, rec.asset_class),
                format_price(q.high_price, dec, rec.asset_class),
                format_price(q.low_price, dec, rec.asset_class),
                format_price(q.prev_close_price, dec, rec.asset_class),
                format_compare_value(q.open_gap, rec.asset_class),
                format_compare_value(q.amplitude, rec.asset_class),
                format_range_pos(q.range_pos),
            ]
        } else {
            std::array::from_fn(|_| SmolStr::new_static("--"))
        };

        for (idx, (cell, val_txt)) in self.metrics.iter().zip(metric_values).enumerate() {
            set_text_shape_aware(window, cell.val, &mut self.last_metric_vals[idx], val_txt);
        }
        if delta_col_changed {
            self.last_delta_col = Some(delta_col);
            window.set_text_color(self.metrics[1].val, delta_col);
            window.set_text_color(self.metrics[2].val, delta_col);
        }

        let plot_rect_screen = window.node_screen_rect(self.plot_box);
        let plot_w =
            if plot_rect_screen.size.width.0.is_finite() && plot_rect_screen.size.width.0 > 4.0 {
                plot_rect_screen.size.width.0
            } else {
                240.0
            };
        let plot_h =
            if plot_rect_screen.size.height.0.is_finite() && plot_rect_screen.size.height.0 > 4.0 {
                plot_rect_screen.size.height.0
            } else {
                CHART_HEIGHT_PX
            };

        let allow_non_pos = rec.asset_class == MarketIndexAssetClass::BondYield;
        let valid_ref = |v: f64| v.is_finite() && (allow_non_pos || v > 0.0);
        let prev_close = if valid_ref(rec.intraday.prev_close_price) {
            rec.intraday.prev_close_price
        } else {
            rec.quote
                .map(|q| q.prev_close_price)
                .filter(|&v| valid_ref(v))
                .unwrap_or(f64::NAN)
        };
        let prev_close_bits = if prev_close.is_finite() {
            prev_close.to_bits()
        } else {
            u64::MAX
        };
        let is_prev_session = rec.intraday.is_previous_session;

        let next_sig = InspectorChartSig {
            topic,
            intraday_ver: rec.intraday.version,
            prev_close_bits,
            positive,
            is_prev_session,
            offset,
            plot_w_q: (plot_w * 2.0).round() as i32,
            plot_h_q: (plot_h * 2.0).round() as i32,
            theme: theme.config,
        };

        if self.last_chart_sig.as_ref() != Some(&next_sig) {
            let has_pts = !rec.intraday.points.is_empty();
            let same_topic_rebuild = self
                .last_chart_sig
                .as_ref()
                .is_some_and(|s| s.topic == topic)
                && has_pts;
            self.last_chart_sig = Some(next_sig);
            if self.no_intraday_visible == has_pts {
                self.no_intraday_visible = !has_pts;
                let _ = window.set_layout_style(
                    self.no_intraday_lbl,
                    if self.no_intraday_visible {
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

            if has_pts {
                let plot = PlotRect::new(0.0, 0.0, plot_w, plot_h);
                build_inspector_base_into(
                    &rec.intraday.points,
                    prev_close,
                    dec,
                    rec.asset_class,
                    positive,
                    is_prev_session,
                    offset,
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
                window.set_chart(self.base_chart_node, content);
                self.sync_chart_ticks(window, theme, plot_w, plot_h);
            } else {
                self.has_plot_data = false;
                window.set_chart(self.base_chart_node, ChartContent::new());
                self.hide_chart_ticks(window);
            }
            if same_topic_rebuild && let Some(lx) = self.last_hover_x {
                self.apply_hover_at_local_x(window, theme, engine, offset, lx);
            } else {
                self.clear_hover(window);
            }
        }
    }

    pub fn sync_countdown_only(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        now_sec: i64,
    ) {
        let next = engine.topic(topic).and_then(|rec| {
            rec.session
                .next_status
                .zip(rec.session.countdown_seconds(now_sec))
                .map(|(ns, secs)| format_countdown_localized(lang, ns, secs))
        });

        match next {
            Some(txt) => {
                if !self.last_countdown_visible {
                    self.last_countdown_visible = true;
                    let _ = window.set_layout_style(
                        self.countdown_lbl,
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                }
                set_text_shape_aware(
                    window,
                    self.countdown_lbl,
                    &mut self.last_countdown_txt,
                    txt,
                );
            }
            None => {
                if self.last_countdown_visible {
                    self.last_countdown_visible = false;
                    let _ = window.set_layout_style(
                        self.countdown_lbl,
                        LayoutStyle::default().display_none(),
                    );
                }
                set_text_shape_aware(
                    window,
                    self.countdown_lbl,
                    &mut self.last_countdown_txt,
                    SmolStr::new_static(""),
                );
            }
        }
    }

    pub fn handle_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        screen_pos: LogicalPoint,
    ) {
        if !self.has_plot_data {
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
        self.apply_hover_at_local_x(window, theme, engine, offset, lx);
    }

    fn apply_hover_at_local_x(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        engine: &MarketIndicesEngine,
        offset: UtcOffset,
        lx: f32,
    ) {
        if !self.has_plot_data || !lx.is_finite() {
            self.clear_hover(window);
            return;
        }
        self.last_hover_x = Some(lx);

        if let Some(pt) = build_inspector_hover(
            &self.plot_data,
            lx,
            self.positive_for_hover,
            &theme.palette,
            &mut self.hover_chart_content,
        ) {
            self.hover_chart_version = self.hover_chart_version.wrapping_add(1).max(1);
            let mut content = std::mem::take(&mut self.hover_chart_content);
            content.version = self.hover_chart_version;
            window.set_chart(self.overlay_chart_node, content);
            let (dec, ac) = self.bound_topic.get().and_then(|t| engine.topic(t)).map_or(
                (2, kytrix_model::domains::MarketIndexAssetClass::EquityIndex),
                |r| (r.clamped_decimals(), r.asset_class),
            );
            let txt = format_smolstr!(
                "{} · {}",
                format_hhmmss(pt.timestamp_ms, offset),
                format_price(pt.price, dec, ac)
            );
            if self.last_readout_txt != txt {
                self.last_readout_txt = txt.clone();
                window.set_text_paint_only(self.hover_readout_lbl, txt);
            }
        } else {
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

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let p = theme.palette;
        self.scroll_area.sync_theme(window, theme);
        self.pin_btn.sync_theme(window, theme);
        self.compare_btn.sync_theme(window, theme);
        self.copy_btn.sync_theme(window, theme);
        if let Some(close_btn) = &mut self.close_btn {
            close_btn.sync_theme(window, theme);
            let close_tip = lang.text("widget.market_indices.inspector.close");
            close_btn.set_label(window, close_tip.clone());
            window.set_tooltip(close_btn.root(), Some(close_tip));
        }
        let _ = window.set_visual_style(
            self.y_axis_div,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_visual_style(
            self.x_axis_div,
            VisualStyle::default().with_background(p.divider),
        );
        let _ = window.set_text(
            self.chart_title_lbl,
            lang.text("widget.market_indices.inspector.intraday_chart"),
        );
        let _ = window.set_text(
            self.no_intraday_lbl,
            lang.text("widget.market_indices.inspector.no_intraday"),
        );
        window.set_text_color(self.title_lbl, p.text_primary);
        window.set_text_color(self.code_lbl, p.text_secondary);
        window.set_text_color(self.countdown_lbl, p.text_secondary);
        window.set_text_color(self.override_reason_lbl, p.text_muted);
        window.set_text_color(self.updated_lbl, p.text_muted);
        window.set_text_color(self.chart_title_lbl, p.text_secondary);
        window.set_text_color(self.hover_readout_lbl, p.text_secondary);
        window.set_text_color(self.no_intraday_lbl, p.text_muted);

        for (cell, key) in self.metrics.iter().zip(metric_label_keys()) {
            let _ = window.set_text(cell.lbl, lang.text(key));
            window.set_text_color(cell.lbl, p.text_muted);
            window.set_text_color(cell.val, p.text_primary);
        }
        self.last_chart_sig = None;
        self.last_locale = None;
        self.last_theme = None;
        self.last_tick_theme = None;
        self.last_price_col = None;
        self.last_delta_col = None;
        self.last_asset_txt = SmolStr::new_static("");
        self.last_session_txt = SmolStr::new_static("");
        self.last_override_badge_txt = SmolStr::new_static("");
        self.last_override_reason_txt = SmolStr::new_static("");
        self.last_unsub_txt = SmolStr::new_static("");
        self.last_prev_session_txt = SmolStr::new_static("");
    }

    fn sync_chart_ticks(&mut self, window: &mut Window, theme: &Theme, plot_w: f32, plot_h: f32) {
        let p = theme.palette;
        let theme_changed = self.last_tick_theme != Some(theme.config);
        self.last_tick_theme = Some(theme.config);

        let max_top = (plot_h - 14.0).max(0.0);
        let mut prev_y: Option<f32> = None;
        for (idx, &node) in self.y_ticks.iter().enumerate() {
            if let Some(&(y, ref lbl)) = self.plot_data.y_labels.get(idx)
                && y.is_finite()
            {
                let top = clamp_f32(y - 7.0, 0.0, max_top);
                if prev_y.is_some_and(|p_top| (top - p_top).abs() < 14.0) {
                    if self.last_y_tick_pos[idx].is_some() {
                        self.last_y_tick_pos[idx] = None;
                        self.last_y_tick_txt[idx] = SmolStr::new_static("");
                        let _ =
                            window.set_layout_style(node, LayoutStyle::default().display_none());
                        window.set_text_paint_only(node, "");
                    }
                    continue;
                }
                prev_y = Some(top);
                let top_q = (top * 2.0).round() as i32;
                if self.last_y_tick_pos[idx] != Some(top_q) {
                    self.last_y_tick_pos[idx] = Some(top_q);
                    let _ = window.set_layout_style(
                        node,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(4.0), px(top))
                            .width(px(Y_AXIS_W_PX - 6.0)),
                    );
                }
                if theme_changed || self.last_y_tick_txt[idx] != *lbl {
                    self.last_y_tick_txt[idx] = lbl.clone();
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
                }
            } else if self.last_y_tick_pos[idx].is_some() {
                self.last_y_tick_pos[idx] = None;
                self.last_y_tick_txt[idx] = SmolStr::new_static("");
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }

        let max_left = (plot_w - 44.0).max(0.0);
        let mut prev_x: Option<f32> = None;
        for (idx, &node) in self.x_ticks.iter().enumerate() {
            if let Some(&(x, ref lbl)) = self.plot_data.x_labels.get(idx)
                && x.is_finite()
            {
                let left = clamp_f32(x, 0.0, max_left);
                if prev_x.is_some_and(|p_left| (left - p_left).abs() < 46.0) {
                    if self.last_x_tick_pos[idx].is_some() {
                        self.last_x_tick_pos[idx] = None;
                        self.last_x_tick_txt[idx] = SmolStr::new_static("");
                        let _ =
                            window.set_layout_style(node, LayoutStyle::default().display_none());
                        window.set_text_paint_only(node, "");
                    }
                    continue;
                }
                prev_x = Some(left);
                let left_q = (left * 2.0).round() as i32;
                if self.last_x_tick_pos[idx] != Some(left_q) {
                    self.last_x_tick_pos[idx] = Some(left_q);
                    let _ = window.set_layout_style(
                        node,
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(left), px(2.0))
                            .width(px(44.0)),
                    );
                }
                if theme_changed || self.last_x_tick_txt[idx] != *lbl {
                    self.last_x_tick_txt[idx] = lbl.clone();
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
                }
            } else if self.last_x_tick_pos[idx].is_some() {
                self.last_x_tick_pos[idx] = None;
                self.last_x_tick_txt[idx] = SmolStr::new_static("");
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }
    }

    fn hide_chart_ticks(&mut self, window: &mut Window) {
        for (idx, &node) in self.y_ticks.iter().enumerate() {
            if self.last_y_tick_pos[idx].is_some() {
                self.last_y_tick_pos[idx] = None;
                self.last_y_tick_txt[idx] = SmolStr::new_static("");
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }
        for (idx, &node) in self.x_ticks.iter().enumerate() {
            if self.last_x_tick_pos[idx].is_some() {
                self.last_x_tick_pos[idx] = None;
                self.last_x_tick_txt[idx] = SmolStr::new_static("");
                let _ = window.set_layout_style(node, LayoutStyle::default().display_none());
                window.set_text_paint_only(node, "");
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorPresentation {
    Closed,
    Docked(TopicIdx),
    Modal(TopicIdx),
}

pub struct InspectorDom {
    dock_panel: NodeId,
    dock_divider: NodeId,
    dock_body: InspectorBodyDom,
    dock_visible: bool,
    dock_open_flag: Rc<Cell<bool>>,
    modal: Option<ModalHandle>,
    modal_body: Option<InspectorBodyDom>,
    last_modal_size: (f32, f32),
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl InspectorDom {
    pub fn mount(
        content_host: NodeId,
        body_root: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;

        let dock_panel = ctx.mount_box(
            content_host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let dock_divider = ctx.mount_box(
            dock_panel,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
        let dock_inner = ctx.mount_box(
            dock_panel,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let dock_body = InspectorBodyDom::mount(ctx, dock_inner, lang, true, actions, dispatcher);

        let dock_open_flag = Rc::new(Cell::new(false));
        let flag_esc = Rc::clone(&dock_open_flag);
        let a_esc = Rc::clone(actions);
        let d_esc = dispatcher.clone();
        ctx.window
            .on_event(body_root, EventPhase::Bubble, move |ev, win| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                    && flag_esc.get()
                    && !win.has_open_popups()
                    && win
                        .focused_node()
                        .is_none_or(|n| win.editor_text(n).is_none())
                {
                    push_action(&a_esc, &d_esc, ViewAction::CloseInspector);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        Self {
            dock_panel,
            dock_divider,
            dock_body,
            dock_visible: false,
            dock_open_flag,
            modal: None,
            modal_body: None,
            last_modal_size: (0.0, 0.0),
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
        }
    }

    pub const fn is_dock_visible(&self) -> bool {
        self.dock_visible
    }

    pub fn is_modal_open(&self) -> bool {
        self.modal.is_some()
    }

    pub fn modal_panel_node(&self) -> Option<NodeId> {
        self.modal.map(|m| m.panel())
    }

    pub fn modal_popup_id(&self) -> Option<ui::interaction::PopupId> {
        self.modal.map(|m| m.id())
    }

    pub fn active_body(&self) -> Option<&InspectorBodyDom> {
        if let Some(mb) = &self.modal_body {
            Some(mb)
        } else if self.dock_visible {
            Some(&self.dock_body)
        } else {
            None
        }
    }

    pub fn active_body_mut(&mut self) -> Option<&mut InspectorBodyDom> {
        if let Some(mb) = &mut self.modal_body {
            Some(mb)
        } else if self.dock_visible {
            Some(&mut self.dock_body)
        } else {
            None
        }
    }

    pub fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        presentation: InspectorPresentation,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        match presentation {
            InspectorPresentation::Closed => {
                self.close(ctx.window);
            }
            InspectorPresentation::Docked(topic) => {
                if engine.topic(topic).is_none() {
                    self.close(ctx.window);
                    return;
                }
                self.close_modal_only(ctx.window);
                if !self.dock_visible {
                    self.dock_visible = true;
                    self.dock_open_flag.set(true);
                    let _ = ctx.window.set_layout_style(
                        self.dock_panel,
                        LayoutStyle::default()
                            .row()
                            .width(px(DOCK_WIDTH_PX))
                            .height_percent(1.0)
                            .flex_shrink(0.0)
                            .overflow_hidden(),
                    );
                }
                self.dock_body
                    .sync_topic(ctx.window, &ctx.theme, lang, engine, topic, offset, now_sec);
            }
            InspectorPresentation::Modal(topic) => {
                if engine.topic(topic).is_none() {
                    self.close(ctx.window);
                    return;
                }
                self.hide_dock_only(ctx.window);
                self.open_or_sync_modal(ctx, lang, engine, topic, offset, now_sec, true);
            }
        }
    }

    pub fn sync_countdown_only(
        &mut self,
        window: &mut Window,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        now_sec: i64,
    ) {
        if let Some(mb) = &mut self.modal_body {
            mb.sync_countdown_only(window, lang, engine, topic, now_sec);
        } else if self.dock_visible {
            self.dock_body
                .sync_countdown_only(window, lang, engine, topic, now_sec);
        }
    }

    pub fn handle_modal_dismissed(&mut self, pid: ui::interaction::PopupId) -> bool {
        if self.modal.is_some_and(|m| m.id() == pid) {
            self.modal = None;
            self.modal_body = None;
            self.last_modal_size = (0.0, 0.0);
            true
        } else {
            false
        }
    }

    pub fn close(&mut self, window: &mut Window) {
        self.hide_dock_only(window);
        self.close_modal_only(window);
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        presentation: InspectorPresentation,
        offset: UtcOffset,
        now_sec: i64,
    ) {
        let p = ctx.theme.palette;
        let _ = ctx.window.set_visual_style(
            self.dock_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.dock_body
            .on_theme_or_locale(ctx.window, &ctx.theme, lang);

        if self.modal.is_some() {
            self.close_modal_only(ctx.window);
            if let InspectorPresentation::Modal(t) = presentation
                && engine.topic(t).is_some()
            {
                self.open_or_sync_modal(ctx, lang, engine, t, offset, now_sec, false);
            }
        }
    }

    fn hide_dock_only(&mut self, window: &mut Window) {
        if self.dock_visible {
            self.dock_visible = false;
            self.dock_open_flag.set(false);
            let _ = window.set_layout_style(self.dock_panel, LayoutStyle::default().display_none());
            self.dock_body.clear_hover(window);
        }
    }

    fn close_modal_only(&mut self, window: &mut Window) {
        self.modal_body = None;
        self.last_modal_size = (0.0, 0.0);
        if let Some(modal) = self.modal.take()
            && window.is_alive(modal.panel())
        {
            let _ = window.close_overlay_immediately(modal.id());
        }
    }

    fn open_or_sync_modal(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        offset: UtcOffset,
        now_sec: i64,
        animate_enter: bool,
    ) {
        let (modal_w, modal_mh) = modal_bounds_for_viewport(ctx.window);

        let alive =
            self.modal.is_some_and(|m| ctx.window.is_alive(m.panel())) && self.modal_body.is_some();

        if !alive {
            self.close_modal_only(ctx.window);
            let title = lang.text("widget.market_indices.inspector.title");
            let a_dis = Rc::clone(&self.actions);
            let d_dis = self.dispatcher.clone();
            let modal = ModalShell::new(title)
                .preset(ModalPreset::Form)
                .width(px(modal_w))
                .max_height(px(modal_mh))
                .animate_enter(animate_enter)
                .mount(
                    ctx,
                    Some(Box::new(move |pid, _| {
                        push_action(&a_dis, &d_dis, ViewAction::InspectorModalDismissed(pid));
                    })),
                );

            let _ = ctx.window.set_layout_style(
                modal.panel(),
                LayoutStyle::default()
                    .column()
                    .width(px(modal_w))
                    .max_size(px(modal_w), px(modal_mh))
                    .overflow_hidden(),
            );
            let _ = ctx.window.set_layout_style(
                modal.body(),
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            );

            let body = InspectorBodyDom::mount(
                ctx,
                modal.body(),
                lang,
                false,
                &self.actions,
                &self.dispatcher,
            );
            self.modal = Some(modal);
            self.modal_body = Some(body);
            self.last_modal_size = (modal_w, modal_mh);
        } else if (self.last_modal_size.0 - modal_w).abs() > 0.5
            || (self.last_modal_size.1 - modal_mh).abs() > 0.5
        {
            self.last_modal_size = (modal_w, modal_mh);
            if let Some(modal) = self.modal {
                let _ = ctx.window.set_layout_style(
                    modal.panel(),
                    LayoutStyle::default()
                        .column()
                        .width(px(modal_w))
                        .max_size(px(modal_w), px(modal_mh))
                        .overflow_hidden(),
                );
            }
        }

        if let Some(body) = &mut self.modal_body {
            body.sync_topic(ctx.window, &ctx.theme, lang, engine, topic, offset, now_sec);
        }
    }
}

fn modal_bounds_for_viewport(window: &Window) -> (f32, f32) {
    let vp = window.viewport();
    let vw = vp.width.0;
    let vh = vp.height.0;
    let modal_w = if vw >= 552.0 {
        clamp_f32(vw - 32.0, 520.0, 560.0)
    } else {
        clamp_f32(vw - 24.0, 280.0, 520.0)
    };
    let modal_mh = if vh >= 368.0 {
        clamp_f32(vh - 48.0, 320.0, 720.0)
    } else {
        clamp_f32(vh - 24.0, 176.0, 344.0)
    };
    (modal_w, modal_mh)
}

fn metric_label_keys() -> [&'static str; 10] {
    [
        "widget.market_indices.inspector.cell_last",
        "widget.market_indices.inspector.cell_change",
        "widget.market_indices.inspector.cell_change_pct",
        "widget.market_indices.inspector.cell_open",
        "widget.market_indices.inspector.cell_high",
        "widget.market_indices.inspector.cell_low",
        "widget.market_indices.inspector.cell_prev_close",
        "widget.market_indices.inspector.cell_open_gap",
        "widget.market_indices.inspector.cell_amplitude",
        "widget.market_indices.inspector.cell_range_pos",
    ]
}

fn single_line_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color).tabular();
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
