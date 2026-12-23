use std::{cell::RefCell, rc::Rc};

use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        overlay::{HoverCard, PersistentHoverCardHandle},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalSize, clamp_f32, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    analytics::BarIssuerBreakdown,
    config::EtfGranularity,
    model::{EtfAssetMatrix, format_signed_money},
    scene::{
        FlowBaseScene, FlowHoverFrame, HudSnapshot, MAX_HUD_TOKENS, XTick, YAxisGeometry,
        flow_value_color, format_bar_period_label,
    },
    view::shell::ViewAction,
};

pub const LEFT_AXIS_WIDTH_PX: f32 = 56.0;
pub const RIGHT_AXIS_WIDTH_PX: f32 = 56.0;
pub const X_AXIS_HEIGHT_PX: f32 = 24.0;
const LEFT_Y_TICK_POOL: usize = 8;
const RIGHT_Y_TICK_POOL: usize = 8;
const X_TICK_POOL: usize = 12;
const X_TICK_WIDTH_PX: f32 = 76.0;
const HOVER_X_PILL_WIDTH_PX: f32 = 96.0;
const PILL_HEIGHT_PX: f32 = 20.0;
const BADGE_HEIGHT_PX: f32 = 20.0;
const Y_TICK_HEIGHT_PX: f32 = 15.0;
const HOVER_CARD_WIDTH_PX: f32 = 204.0;
const HOVER_CARD_ROWS: usize = 6;

struct HudSlotDom {
    container: NodeId,
    swatch: NodeId,
    label: NodeId,
    value: NodeId,
    active: bool,
    swatch_color: Option<Color>,
    value_color: Option<Color>,
    last_label: SmolStr,
    last_value: SmolStr,
}

struct HoverCardRowDom {
    row: NodeId,
    swatch: NodeId,
    ticker: NodeId,
    value: NodeId,
    active: bool,
    swatch_color: Option<Color>,
    value_color: Option<Color>,
    last_ticker: SmolStr,
    last_value: SmolStr,
}

pub struct FlowHoverSyncArgs<'a> {
    pub matrix: Option<&'a EtfAssetMatrix>,
    pub granularity: EtfGranularity,
    pub bars: &'a [crate::analytics::ResampledBar],
    pub hover: Option<FlowHoverFrame>,
    pub rest_hud: Option<&'a HudSnapshot>,
    pub canvas_w: f32,
    pub canvas_h: f32,
}

struct HoverCardSyncArgs<'a> {
    matrix: &'a EtfAssetMatrix,
    title: &'a SmolStr,
    breakdown: &'a BarIssuerBreakdown,
    local_x: f32,
    local_y: f32,
}

pub struct FlowView {
    root: NodeId,
    left_axis_col: NodeId,
    left_axis_divider: NodeId,
    left_axis_visible: bool,
    left_y_ticks: [NodeId; LEFT_Y_TICK_POOL],
    left_y_tick_y: [f32; LEFT_Y_TICK_POOL],
    left_y_tick_labels: [SmolStr; LEFT_Y_TICK_POOL],
    left_y_tick_color: Option<Color>,
    hover_left_pill: NodeId,
    hover_left_text: NodeId,
    hover_left_shown: bool,
    last_hover_left: SmolStr,

    plot_canvas_box: NodeId,
    base_chart_node: NodeId,
    hover_chart_node: NodeId,
    hover_chart_non_empty: bool,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    crosshair_shown: bool,

    hud_bar: NodeId,
    hud_bar_visible: bool,
    hud_time_text: NodeId,
    hud_time_visible: bool,
    last_hud_time: SmolStr,
    hud_slots: [HudSlotDom; MAX_HUD_TOKENS],

    jump_latest_wrap: NodeId,
    jump_latest_panel: NodeId,
    jump_latest_btn: ui::controls::button::ButtonHandle,
    jump_latest_visible: bool,

    right_axis_divider: NodeId,
    right_axis_col: NodeId,
    right_axis_visible: bool,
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
    left_axis_corner_spacer: NodeId,
    x_axis_row: NodeId,
    right_axis_corner_spacer: NodeId,
    x_ticks: [NodeId; X_TICK_POOL],
    x_tick_x: [f32; X_TICK_POOL],
    x_tick_labels: [SmolStr; X_TICK_POOL],
    hover_x_pill: NodeId,
    hover_x_text: NodeId,
    hover_x_shown: bool,
    last_hover_x: SmolStr,

    hover_card: PersistentHoverCardHandle,
    hover_card_title: NodeId,
    hover_card_rows: [HoverCardRowDom; HOVER_CARD_ROWS],
    hover_card_unreported: NodeId,
    hover_card_unreported_shown: bool,
    last_card_title: SmolStr,
    last_card_unreported: SmolStr,
}

impl FlowView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &Rc<RefCell<Vec<ViewAction>>>,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let left_y_tick_style = compact_numeric_style(&theme, p.text_secondary, TextAlign::End);
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ctx.mount_text_styled(
                left_axis_col,
                "",
                left_y_tick_style.clone(),
                LayoutStyle::default().display_none(),
            );
            ctx.window.set_pointer_transparent(n, true);
            n
        });

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(theme.radius.base);
        let hover_left_pill = ctx.mount_box(
            left_axis_col,
            LayoutStyle::default().display_none(),
            pill_vis.clone(),
        );
        ctx.window.set_pointer_transparent(hover_left_pill, true);
        ctx.set_local_layer(hover_left_pill, LocalLayer::Overlay);
        ctx.window
            .set_motion_scalar(hover_left_pill, PropertyKind::Opacity, 0.0);
        let hover_left_text = ctx.mount_text_styled(
            hover_left_pill,
            "",
            compact_numeric_style(&theme, p.text_primary, TextAlign::End),
            LayoutStyle::default().width_percent(1.0),
        );
        ctx.window.set_pointer_transparent(hover_left_text, true);

        let left_axis_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.divider),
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
            lang.text("widget.crypto_etf.chart"),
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

        let hud_bar = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.set_local_layer(hud_bar, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(hud_bar, true);

        let hud_row = ctx.mount_box(
            hud_bar,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .wrap()
                .align_center()
                .gap(px(8.0), px(2.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(hud_row, true);

        let hud_time_text = ctx.mount_text_styled(
            hud_row,
            "",
            compact_numeric_style(&theme, p.text_muted, TextAlign::Start),
            LayoutStyle::default().display_none(),
        );
        ctx.window.set_pointer_transparent(hud_time_text, true);

        let hud_label_ts = hud_label_style(&theme, p.text_muted);
        let hud_val_ts = compact_numeric_style(&theme, p.text_primary, TextAlign::Start);
        let hud_slots = std::array::from_fn(|_| {
            let container = ctx.mount_box(
                hud_row,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(container, true);
            let swatch = ctx.mount_box(
                container,
                LayoutStyle::default().display_none(),
                VisualStyle::default().with_radius(theme.radius.base),
            );
            ctx.window.set_pointer_transparent(swatch, true);
            let label = ctx.mount_text_styled(
                container,
                "",
                hud_label_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(label, true);
            let value = ctx.mount_text_styled(
                container,
                "",
                hud_val_ts.clone(),
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.window.set_pointer_transparent(value, true);
            HudSlotDom {
                container,
                swatch,
                label,
                value,
                active: false,
                swatch_color: None,
                value_color: None,
                last_label: SmolStr::new_static(""),
                last_value: SmolStr::new_static(""),
            }
        });

        let jump_latest_wrap = ctx.mount_box(
            plot_canvas_box,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ctx.set_local_layer(jump_latest_wrap, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(jump_latest_wrap, true);

        let jump_latest_row = ctx.mount_box(
            jump_latest_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(jump_latest_row, true);

        let jump_latest_panel = ctx.mount_box(
            jump_latest_row,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            jump_panel_visual(&theme),
        );
        let jump_label = lang.text("widget.crypto_etf.jump_to_latest");
        let q_jump = Rc::clone(actions);
        let jump_latest_btn = Button::new(jump_label.clone())
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .trailing_icon(IconName::CaretLineRight)
            .mount_with(ctx, jump_latest_panel, move || {
                q_jump.borrow_mut().push(ViewAction::JumpToLatest);
            });
        ctx.window
            .set_tooltip(jump_latest_btn.root(), Some(jump_label));

        let right_axis_divider = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default().with_background(p.divider),
        );

        let right_axis_col = ctx.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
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
            root,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let xaxis_and_corner = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(X_AXIS_HEIGHT_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_corner_spacer = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default().display_none(),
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
        ctx.set_cursor(x_axis_row, Cursor::ResizeEw);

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

        let right_axis_corner_spacer = ctx.mount_box(
            xaxis_and_corner,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let mut hover_card_title: Option<NodeId> = None;
        let mut card_rows_opt: [Option<HoverCardRowDom>; HOVER_CARD_ROWS] =
            [const { None }; HOVER_CARD_ROWS];
        let mut hover_card_unreported: Option<NodeId> = None;

        let sp = theme.spacing;
        let hover_card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .animate_enter(false)
            .mount_persistent(ctx, |c, card_root| {
                let mut title_ts = theme.text_style(TextRole::CompactLabel, p.text_secondary);
                title_ts.wrap = TextWrap::NoWrap;
                let title_node = c.mount_text_styled(
                    card_root,
                    "",
                    title_ts,
                    LayoutStyle::default().width_percent(1.0),
                );
                c.window.set_pointer_transparent(title_node, true);
                hover_card_title = Some(title_node);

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
                    let value = c.mount_text_styled(
                        row,
                        "",
                        val_ts.clone(),
                        LayoutStyle::default().width(px(76.0)).flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(value, true);
                    *slot = Some(HoverCardRowDom {
                        row,
                        swatch,
                        ticker,
                        value,
                        active: false,
                        swatch_color: None,
                        value_color: None,
                        last_ticker: SmolStr::new_static(""),
                        last_value: SmolStr::new_static(""),
                    });
                }

                let mut unrep_ts = theme.text_style(TextRole::Meta, p.text_muted);
                unrep_ts.wrap = TextWrap::NoWrap;
                let unrep_node = c.mount_text_styled(
                    card_root,
                    "",
                    unrep_ts,
                    LayoutStyle::default().display_none(),
                );
                c.window.set_pointer_transparent(unrep_node, true);
                hover_card_unreported = Some(unrep_node);
            });

        let hover_card_title = hover_card_title.expect("hover card title initialized");
        let hover_card_rows = card_rows_opt.map(|o| o.expect("hover card row initialized"));
        let hover_card_unreported =
            hover_card_unreported.expect("hover card unreported initialized");

        wire_plot_events(ctx, plot_canvas_box, Rc::clone(actions));
        wire_xaxis_events(ctx, x_axis_row, Rc::clone(actions));

        Self {
            root,
            left_axis_col,
            left_axis_divider,
            left_axis_visible: false,
            left_y_ticks,
            left_y_tick_y: [f32::NAN; LEFT_Y_TICK_POOL],
            left_y_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            left_y_tick_color: None,
            hover_left_pill,
            hover_left_text,
            hover_left_shown: false,
            last_hover_left: SmolStr::new_static(""),
            plot_canvas_box,
            base_chart_node,
            hover_chart_node,
            hover_chart_non_empty: false,
            crosshair_v,
            crosshair_h,
            crosshair_shown: false,
            hud_bar,
            hud_bar_visible: false,
            hud_time_text,
            hud_time_visible: false,
            last_hud_time: SmolStr::new_static(""),
            hud_slots,
            jump_latest_wrap,
            jump_latest_panel,
            jump_latest_btn,
            jump_latest_visible: false,
            right_axis_divider,
            right_axis_col,
            right_axis_visible: false,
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
            left_axis_corner_spacer,
            x_axis_row,
            right_axis_corner_spacer,
            x_ticks,
            x_tick_x: [f32::NAN; X_TICK_POOL],
            x_tick_labels: std::array::from_fn(|_| SmolStr::new_static("")),
            hover_x_pill,
            hover_x_text,
            hover_x_shown: false,
            last_hover_x: SmolStr::new_static(""),
            hover_card,
            hover_card_title,
            hover_card_rows,
            hover_card_unreported,
            hover_card_unreported_shown: false,
            last_card_title: SmolStr::new_static(""),
            last_card_unreported: SmolStr::new_static(""),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn plot_canvas_box(&self) -> NodeId {
        self.plot_canvas_box
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.base_chart_node
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.hover_chart_node
    }

    pub const fn x_axis_row(&self) -> NodeId {
        self.x_axis_row
    }

    pub const fn jump_latest_node(&self) -> NodeId {
        self.jump_latest_btn.root()
    }

    pub const fn right_axis_col_node(&self) -> NodeId {
        self.right_axis_col
    }

    pub const fn hover_card_root(&self) -> NodeId {
        self.hover_card.root()
    }

    pub fn is_hover_card_visible(&self) -> bool {
        self.hover_card.is_visible()
    }

    pub fn set_visible(&self, window: &mut Window, visible: bool) {
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.root, layout);
    }

    pub fn measure_plot_size(&self, window: &Window) -> Option<LogicalSize> {
        let geom = window.node_geometry(self.plot_canvas_box)?;
        let w = geom.world_rect.size.width.value();
        let h = geom.world_rect.size.height.value();
        (w > 10.0 && h > 10.0).then_some(geom.world_rect.size)
    }

    pub fn estimate_plot_size(&self, window: &Window, show_cumulative: bool) -> LogicalSize {
        let vp = window.viewport();
        let left = LEFT_AXIS_WIDTH_PX + 1.0;
        let right = if show_cumulative {
            RIGHT_AXIS_WIDTH_PX + 1.0
        } else {
            0.0
        };
        let w = (vp.width.value() - left - right).max(120.0);
        let h = (vp.height.value() - 32.0 - 33.0 - 56.0 - X_AXIS_HEIGHT_PX - 1.0).max(88.0);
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

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        locale_changed: bool,
    ) {
        let p = theme.palette;
        let r = theme.radius.base;
        let div_vis = VisualStyle::default().with_background(p.divider);
        let _ = window.set_visual_style(self.left_axis_divider, div_vis.clone());
        let _ = window.set_visual_style(self.right_axis_divider, div_vis.clone());
        let _ = window.set_visual_style(self.x_axis_divider, div_vis);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let _ = window.set_visual_style(self.crosshair_v, ch_vis.clone());
        let _ = window.set_visual_style(self.crosshair_h, ch_vis);

        let pill_vis = VisualStyle::default()
            .with_background(p.control)
            .with_radius(r);
        let _ = window.set_visual_style(self.hover_left_pill, pill_vis.clone());
        let _ = window.set_visual_style(self.hover_right_pill, pill_vis.clone());
        let _ = window.set_visual_style(self.hover_x_pill, pill_vis);

        window.set_text_color(self.hover_left_text, p.text_primary);
        window.set_text_color(self.hover_right_text, p.text_primary);
        window.set_text_color(self.hover_x_text, p.text_primary);
        window.set_text_color(self.latest_right_text, p.on_accent);
        self.latest_right_bg = None;

        for &n in &self.left_y_ticks {
            window.set_text_color(n, p.text_secondary);
        }
        self.left_y_tick_color = Some(p.text_secondary);
        for &n in &self.right_y_ticks {
            window.set_text_color(n, p.text_secondary);
        }
        for &n in &self.x_ticks {
            window.set_text_color(n, p.text_muted);
        }

        window.set_text_color(self.hud_time_text, p.text_muted);
        for slot in &mut self.hud_slots {
            slot.swatch_color = None;
            slot.value_color = None;
            window.set_text_color(slot.label, p.text_muted);
        }

        let _ = window.set_visual_style(self.jump_latest_panel, jump_panel_visual(theme));
        self.hover_card.apply_theme(window, theme);
        window.set_text_color(self.hover_card_title, p.text_secondary);
        window.set_text_color(self.hover_card_unreported, p.text_muted);
        for row in &mut self.hover_card_rows {
            row.swatch_color = None;
            row.value_color = None;
            window.set_text_color(row.ticker, p.text_primary);
        }

        if locale_changed {
            let jump_label = lang.text("widget.crypto_etf.jump_to_latest");
            self.jump_latest_btn.set_label(window, jump_label.clone());
            window.set_tooltip(self.jump_latest_btn.root(), Some(jump_label));
            window.set_a11y_label(self.plot_canvas_box, lang.text("widget.crypto_etf.chart"));
        } else {
            self.jump_latest_btn
                .set_tone(window, ButtonTone::Default, theme);
            self.jump_latest_btn
                .set_tone(window, ButtonTone::Ghost, theme);
        }
    }

    pub fn hide_hover_card(&mut self, window: &mut Window, theme: &Theme) {
        self.hover_card.hide(window, theme);
    }

    pub fn clear_surface(&mut self, window: &mut Window, theme: &Theme) {
        window.set_chart(self.base_chart_node, ChartContent::default());
        if self.hover_chart_non_empty {
            self.hover_chart_non_empty = false;
            window.set_chart(self.hover_chart_node, ChartContent::default());
        }
        self.set_left_axis_visible(window, false);
        self.set_right_axis_visible(window, false);
        self.hide_crosshair_and_pills(window);
        self.hide_hud(window);
        self.set_jump_latest_visible(window, false);
        self.hide_latest_right_badge(window);
        self.hide_all_ticks(window);
        self.hover_card.hide(window, theme);
    }

    pub fn sync_base_scene(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &mut FlowBaseScene,
        canvas_w: f32,
        canvas_h: f32,
        show_jump_latest: bool,
    ) {
        let content = std::mem::take(&mut scene.content);
        window.set_chart(self.base_chart_node, content);

        self.set_left_axis_visible(window, scene.left_axis.is_some());
        if let Some(left) = &scene.left_axis {
            self.sync_left_axis_ticks(window, left, canvas_h);
        } else {
            self.hide_left_ticks(window);
            self.hide_hover_left_pill(window);
        }

        self.set_right_axis_visible(window, scene.right_axis.is_some());
        if let Some(right) = &scene.right_axis {
            let badge_span = self.sync_latest_right_badge(
                window,
                theme,
                scene.latest_right_badge.as_ref(),
                canvas_h,
            );
            self.sync_right_axis_ticks(window, right, canvas_h, badge_span);
        } else {
            self.hide_latest_right_badge(window);
            self.hide_right_ticks(window);
            self.hide_hover_right_pill(window);
        }

        self.sync_x_ticks(window, &scene.x_ticks, canvas_w);
        self.sync_hud(window, theme, &scene.rest_hud);
        self.set_jump_latest_visible(window, show_jump_latest);
    }

    pub fn sync_hover_frame(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        args: FlowHoverSyncArgs<'_>,
    ) {
        let Some(frame) = args.hover else {
            if self.hover_chart_non_empty {
                self.hover_chart_non_empty = false;
                window.set_chart(self.hover_chart_node, ChartContent::default());
            }
            self.hide_crosshair_and_pills(window);
            self.hover_card.hide(window, theme);
            if let Some(hud) = args.rest_hud {
                self.sync_hud(window, theme, hud);
            }
            return;
        };

        self.hover_chart_non_empty = true;
        window.set_chart(self.hover_chart_node, frame.hover_content);
        let dpr = window.scale().value().max(1.0);
        let vx = snap_physical(frame.snapped_x, dpr);
        let cy = snap_physical(frame.crosshair_y, dpr);

        if frame.show_crosshair {
            window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
            if !self.crosshair_shown {
                self.crosshair_shown = true;
                window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
                window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
            }
        } else if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }

        self.sync_hover_y_pills(
            window,
            frame.left_pill.as_ref(),
            frame.right_pill.as_ref(),
            args.canvas_h,
            dpr,
        );

        let (xx, xlabel) = &frame.x_pill;
        let hx = snap_clamped_physical(
            *xx - HOVER_X_PILL_WIDTH_PX * 0.5,
            (args.canvas_w - HOVER_X_PILL_WIDTH_PX).max(0.0),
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

        self.sync_hud(window, theme, &frame.hud);

        if let (Some(bd), Some(mat), Some(bar)) = (
            &frame.breakdown,
            args.matrix,
            args.bars.get(frame.bar_index),
        ) {
            let title = format_bar_period_label(args.granularity, bar.start_date, bar.end_date);
            self.sync_hover_card(
                window,
                theme,
                lang,
                HoverCardSyncArgs {
                    matrix: mat,
                    title: &title,
                    breakdown: bd,
                    local_x: frame.snapped_x,
                    local_y: frame.flow_y,
                },
            );
        } else {
            self.hover_card.hide(window, theme);
        }
    }

    pub fn sync_hover_y_only(
        &mut self,
        window: &mut Window,
        crosshair_y: f32,
        left_pill: Option<&(f32, SmolStr, Color)>,
        right_pill: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
    ) {
        let dpr = window.scale().value().max(1.0);
        let cy = snap_physical(crosshair_y, dpr);
        if self.crosshair_shown {
            window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        }
        self.sync_hover_y_pills(window, left_pill, right_pill, canvas_h, dpr);
    }

    fn sync_hover_y_pills(
        &mut self,
        window: &mut Window,
        left_pill: Option<&(f32, SmolStr, Color)>,
        right_pill: Option<&(f32, SmolStr, Color)>,
        canvas_h: f32,
        dpr: f32,
    ) {
        if let Some((ly, label, _)) = left_pill
            && self.left_axis_visible
        {
            let hy = snap_clamped_physical(
                *ly - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if !self.hover_left_shown {
                self.hover_left_shown = true;
                let _ = window.set_layout_style(
                    self.hover_left_pill,
                    hover_y_pill_layout(LEFT_AXIS_WIDTH_PX, true),
                );
            }
            if self.last_hover_left != *label {
                self.last_hover_left = label.clone();
                window.set_text_paint_only(self.hover_left_text, label.clone());
            }
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::TranslateY, hy);
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 1.0);
        } else {
            self.hide_hover_left_pill(window);
        }

        if let Some((ry, rlabel, _)) = right_pill
            && self.right_axis_visible
        {
            let hy = snap_clamped_physical(
                *ry - PILL_HEIGHT_PX * 0.5,
                (canvas_h - PILL_HEIGHT_PX).max(0.0),
                dpr,
            );
            if !self.hover_right_shown {
                self.hover_right_shown = true;
                let _ = window.set_layout_style(
                    self.hover_right_pill,
                    hover_y_pill_layout(RIGHT_AXIS_WIDTH_PX, false),
                );
            }
            if self.last_hover_right != *rlabel {
                self.last_hover_right = rlabel.clone();
                window.set_text_paint_only(self.hover_right_text, rlabel.clone());
            }
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::TranslateY, hy);
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 1.0);
        } else {
            self.hide_hover_right_pill(window);
        }
    }

    pub fn set_jump_latest_visible(&mut self, window: &mut Window, visible: bool) {
        if self.jump_latest_visible == visible {
            return;
        }
        self.jump_latest_visible = visible;
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .justify_end()
                .padding(LogicalEdges::all(px(10.0)))
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.jump_latest_wrap, layout);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.hover_card.unmount(window);
    }

    fn sync_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        args: HoverCardSyncArgs<'_>,
    ) {
        if self.last_card_title != *args.title {
            self.last_card_title = args.title.clone();
            window.set_text_paint_only(self.hover_card_title, args.title.clone());
        }

        let entries = args.breakdown.entries();
        let others_label = lang.text("widget.crypto_etf.others");
        for (i, row_dom) in self.hover_card_rows.iter_mut().enumerate() {
            if let Some(entry) = entries.get(i) {
                if !row_dom.active {
                    row_dom.active = true;
                    let _ = window.set_layout_style(
                        row_dom.row,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(px(6.0), px(0.0)),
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
                let name = match entry.ticker_idx {
                    Some(ti) => args.matrix.tickers[usize::from(ti)].clone(),
                    None => others_label.clone(),
                };
                if row_dom.last_ticker != name {
                    row_dom.last_ticker = name.clone();
                    window.set_text_paint_only(row_dom.ticker, name);
                }
                let val_txt = format_signed_money(entry.flow);
                if row_dom.last_value != val_txt {
                    row_dom.last_value = val_txt.clone();
                    window.set_text_paint_only(row_dom.value, val_txt);
                }
                let val_col = flow_value_color(entry.flow, theme);
                if row_dom.value_color != Some(val_col) {
                    row_dom.value_color = Some(val_col);
                    window.set_text_color(row_dom.value, val_col);
                }
            } else if row_dom.active {
                row_dom.active = false;
                row_dom.swatch_color = None;
                row_dom.value_color = None;
                row_dom.last_ticker = SmolStr::new_static("");
                row_dom.last_value = SmolStr::new_static("");
                let _ = window.set_layout_style(row_dom.row, LayoutStyle::default().display_none());
                window.set_text_paint_only(row_dom.ticker, "");
                window.set_text_paint_only(row_dom.value, "");
            }
        }

        if args.breakdown.unreported_count > 0 {
            let tr = lang.translate();
            let txt = i18n::t!(
                tr,
                "widget.crypto_etf.unreported_count",
                count = args.breakdown.unreported_count
            );
            if !self.hover_card_unreported_shown {
                self.hover_card_unreported_shown = true;
                let _ = window.set_layout_style(
                    self.hover_card_unreported,
                    LayoutStyle::default().width_percent(1.0),
                );
            }
            if self.last_card_unreported != txt {
                self.last_card_unreported = txt.clone();
                window.set_text_paint_only(self.hover_card_unreported, txt);
            }
        } else if self.hover_card_unreported_shown {
            self.hover_card_unreported_shown = false;
            self.last_card_unreported = SmolStr::new_static("");
            let _ = window.set_layout_style(
                self.hover_card_unreported,
                LayoutStyle::default().display_none(),
            );
            window.set_text_paint_only(self.hover_card_unreported, "");
        }

        let rect = window.node_screen_rect(self.plot_canvas_box);
        let screen_pt = LogicalPoint::new(
            px(rect.origin.x.value() + args.local_x),
            px(rect.origin.y.value() + args.local_y),
        );
        let est_h = 34.0
            + (entries.len() as f32) * 18.0
            + if args.breakdown.unreported_count > 0 {
                18.0
            } else {
                0.0
            };
        self.hover_card.show_at_point(
            window,
            screen_pt,
            Some(LogicalSize::new(px(HOVER_CARD_WIDTH_PX), px(est_h))),
            theme,
        );
    }

    fn set_left_axis_visible(&mut self, window: &mut Window, visible: bool) {
        if self.left_axis_visible == visible {
            return;
        }
        self.left_axis_visible = visible;
        if visible {
            let _ = window.set_layout_style(
                self.left_axis_col,
                LayoutStyle::default()
                    .column()
                    .width(px(LEFT_AXIS_WIDTH_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default()
                    .width(px(LEFT_AXIS_WIDTH_PX + 1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
        } else {
            let _ =
                window.set_layout_style(self.left_axis_col, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                self.left_axis_divider,
                LayoutStyle::default().display_none(),
            );
            let _ = window.set_layout_style(
                self.left_axis_corner_spacer,
                LayoutStyle::default().display_none(),
            );
        }
    }

    fn set_right_axis_visible(&mut self, window: &mut Window, visible: bool) {
        if self.right_axis_visible == visible {
            return;
        }
        self.right_axis_visible = visible;
        if visible {
            let _ = window.set_layout_style(
                self.right_axis_divider,
                LayoutStyle::default()
                    .width(px(1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
            let _ = window.set_layout_style(
                self.right_axis_col,
                LayoutStyle::default()
                    .column()
                    .width(px(RIGHT_AXIS_WIDTH_PX))
                    .height_percent(1.0)
                    .flex_shrink(0.0)
                    .relative()
                    .overflow_hidden(),
            );
            let _ = window.set_layout_style(
                self.right_axis_corner_spacer,
                LayoutStyle::default()
                    .width(px(RIGHT_AXIS_WIDTH_PX + 1.0))
                    .height_percent(1.0)
                    .flex_shrink(0.0),
            );
        } else {
            let _ = window.set_layout_style(
                self.right_axis_divider,
                LayoutStyle::default().display_none(),
            );
            let _ =
                window.set_layout_style(self.right_axis_col, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                self.right_axis_corner_spacer,
                LayoutStyle::default().display_none(),
            );
        }
    }

    fn sync_left_axis_ticks(&mut self, window: &mut Window, axis: &YAxisGeometry, canvas_h: f32) {
        if self.left_y_tick_color != Some(axis.accent_color) {
            self.left_y_tick_color = Some(axis.accent_color);
            for &node in &self.left_y_ticks {
                window.set_text_color(node, axis.accent_color);
            }
        }
        let max_y = (canvas_h - Y_TICK_HEIGHT_PX).max(0.0);
        let mut used = 0usize;
        let mut last_bot = f32::NEG_INFINITY;
        for tick in &axis.ticks {
            if used >= LEFT_Y_TICK_POOL {
                break;
            }
            let ty = clamp_f32(tick.y - Y_TICK_HEIGHT_PX * 0.5, 0.0, max_y).round();
            if ty < last_bot + 2.0 {
                continue;
            }
            last_bot = ty + Y_TICK_HEIGHT_PX;
            let node = self.left_y_ticks[used];
            if self.left_y_tick_labels[used] != tick.label {
                self.left_y_tick_labels[used] = tick.label.clone();
                window.set_text_paint_only(node, tick.label.clone());
            }
            if self.left_y_tick_y[used] != ty {
                self.left_y_tick_y[used] = ty;
                let _ = window.set_layout_style(
                    node,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(4.0), px(ty))
                        .width(px(LEFT_AXIS_WIDTH_PX - 8.0)),
                );
            }
            used += 1;
        }
        for i in used..LEFT_Y_TICK_POOL {
            if self.left_y_tick_y[i].is_finite() {
                self.left_y_tick_y[i] = f32::NAN;
                self.left_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.left_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.left_y_ticks[i], "");
            }
        }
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

    fn sync_hud(&mut self, window: &mut Window, theme: &Theme, hud: &HudSnapshot) {
        if !self.hud_bar_visible {
            self.hud_bar_visible = true;
            let _ = window.set_layout_style(
                self.hud_bar,
                LayoutStyle::default()
                    .column()
                    .absolute()
                    .inset_all(px(0.0))
                    .padding(LogicalEdges::xy(px(8.0), px(4.0)))
                    .overflow_hidden(),
            );
        }

        if hud.has_time {
            if !self.hud_time_visible {
                self.hud_time_visible = true;
                let _ = window
                    .set_layout_style(self.hud_time_text, LayoutStyle::default().flex_shrink(0.0));
            }
            if self.last_hud_time != hud.time_label {
                self.last_hud_time = hud.time_label.clone();
                window.set_text_paint_only(self.hud_time_text, hud.time_label.clone());
            }
        } else if self.hud_time_visible {
            self.hud_time_visible = false;
            self.last_hud_time = SmolStr::new_static("");
            let _ =
                window.set_layout_style(self.hud_time_text, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hud_time_text, "");
        }

        let used = hud.len.min(MAX_HUD_TOKENS);
        for (i, token) in hud.tokens.iter().enumerate().take(used) {
            let slot = &mut self.hud_slots[i];
            if !slot.active {
                slot.active = true;
                let _ = window.set_layout_style(
                    slot.container,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(4.0), px(0.0))
                        .flex_shrink(0.0),
                );
            }
            match token.swatch {
                Some(col) => {
                    if slot.swatch_color != Some(col) {
                        let was_none = slot.swatch_color.is_none();
                        slot.swatch_color = Some(col);
                        if was_none {
                            let _ = window.set_layout_style(
                                slot.swatch,
                                LayoutStyle::default()
                                    .size(px(8.0), px(8.0))
                                    .flex_shrink(0.0),
                            );
                        }
                        let _ = window.set_visual_style(
                            slot.swatch,
                            VisualStyle::default()
                                .with_background(col)
                                .with_radius(theme.radius.base),
                        );
                    }
                }
                None => {
                    if slot.swatch_color.take().is_some() {
                        let _ = window
                            .set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                    }
                }
            }
            if slot.last_label != token.label {
                slot.last_label = token.label.clone();
                window.set_text_paint_only(slot.label, token.label.clone());
            }
            if slot.last_value != token.value {
                slot.last_value = token.value.clone();
                window.set_text_paint_only(slot.value, token.value.clone());
            }
            if slot.value_color != Some(token.color) {
                slot.value_color = Some(token.color);
                window.set_text_color(slot.value, token.color);
            }
        }

        for slot in self.hud_slots.iter_mut().skip(used) {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.value_color = None;
                slot.last_label = SmolStr::new_static("");
                slot.last_value = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                window.set_text_paint_only(slot.label, "");
                window.set_text_paint_only(slot.value, "");
            }
        }
    }

    fn hide_hud(&mut self, window: &mut Window) {
        if self.hud_bar_visible {
            self.hud_bar_visible = false;
            let _ = window.set_layout_style(self.hud_bar, LayoutStyle::default().display_none());
        }
        if self.hud_time_visible {
            self.hud_time_visible = false;
            self.last_hud_time = SmolStr::new_static("");
            let _ =
                window.set_layout_style(self.hud_time_text, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hud_time_text, "");
        }
        for slot in &mut self.hud_slots {
            if slot.active {
                slot.active = false;
                slot.swatch_color = None;
                slot.value_color = None;
                slot.last_label = SmolStr::new_static("");
                slot.last_value = SmolStr::new_static("");
                let _ =
                    window.set_layout_style(slot.container, LayoutStyle::default().display_none());
                let _ = window.set_layout_style(slot.swatch, LayoutStyle::default().display_none());
                window.set_text_paint_only(slot.label, "");
                window.set_text_paint_only(slot.value, "");
            }
        }
    }

    fn hide_crosshair_and_pills(&mut self, window: &mut Window) {
        if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        self.hide_hover_left_pill(window);
        self.hide_hover_right_pill(window);
        if self.hover_x_shown {
            self.hover_x_shown = false;
            self.last_hover_x = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
            let _ =
                window.set_layout_style(self.hover_x_pill, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hover_x_text, "");
        }
    }

    fn hide_hover_left_pill(&mut self, window: &mut Window) {
        if self.hover_left_shown {
            self.hover_left_shown = false;
            self.last_hover_left = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_left_pill, PropertyKind::Opacity, 0.0);
            let _ = window
                .set_layout_style(self.hover_left_pill, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hover_left_text, "");
        }
    }

    fn hide_hover_right_pill(&mut self, window: &mut Window) {
        if self.hover_right_shown {
            self.hover_right_shown = false;
            self.last_hover_right = SmolStr::new_static("");
            window.set_motion_scalar(self.hover_right_pill, PropertyKind::Opacity, 0.0);
            let _ = window
                .set_layout_style(self.hover_right_pill, LayoutStyle::default().display_none());
            window.set_text_paint_only(self.hover_right_text, "");
        }
    }

    fn hide_left_ticks(&mut self, window: &mut Window) {
        for i in 0..LEFT_Y_TICK_POOL {
            if self.left_y_tick_y[i].is_finite() {
                self.left_y_tick_y[i] = f32::NAN;
                self.left_y_tick_labels[i] = SmolStr::new_static("");
                let _ = window
                    .set_layout_style(self.left_y_ticks[i], LayoutStyle::default().display_none());
                window.set_text_paint_only(self.left_y_ticks[i], "");
            }
        }
    }

    fn hide_right_ticks(&mut self, window: &mut Window) {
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
    }

    fn hide_all_ticks(&mut self, window: &mut Window) {
        self.hide_left_ticks(window);
        self.hide_right_ticks(window);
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

fn wire_plot_events(
    ctx: &mut UiContext<'_>,
    plot_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerMove { position, .. } | RoutedEvent::PointerEnter { position } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::FlowPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::FlowPointerDown(position));
                Propagation::Stop
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } => {
                actions.borrow_mut().push(ViewAction::FlowPointerUp);
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                actions.borrow_mut().push(ViewAction::FlowPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::PointerCancel => {
                let mut q = actions.borrow_mut();
                q.push(ViewAction::FlowPointerUp);
                q.push(ViewAction::FlowPointerLeave);
                Propagation::Continue
            }
            RoutedEvent::Scroll {
                position,
                delta_x,
                delta_y,
                ..
            } if delta_x != 0.0 || delta_y != 0.0 => {
                actions.borrow_mut().push(ViewAction::FlowWheel {
                    position,
                    delta_x,
                    delta_y,
                });
                Propagation::Stop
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

fn wire_xaxis_events(
    ctx: &mut UiContext<'_>,
    xaxis_node: NodeId,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) {
    let handler = Rc::new(RefCell::new(
        move |ev: &ui::interaction::DispatchedEvent| match ev.event {
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                click_count,
                ..
            } => {
                actions.borrow_mut().push(ViewAction::FlowXAxisPointerDown {
                    position,
                    click_count,
                });
                Propagation::Stop
            }
            RoutedEvent::PointerMove { position, .. } => {
                actions
                    .borrow_mut()
                    .push(ViewAction::FlowXAxisPointerMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            }
            | RoutedEvent::PointerCancel => {
                actions.borrow_mut().push(ViewAction::FlowXAxisPointerUp);
                Propagation::Continue
            }
            _ => Propagation::Continue,
        },
    ));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let h = Rc::clone(&handler);
        ctx.window
            .on_event(xaxis_node, phase, move |ev, _| (h.borrow_mut())(ev));
    }
}

fn compact_numeric_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn hud_label_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.wrap = TextWrap::NoWrap;
    ts
}

fn jump_panel_visual(theme: &Theme) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_radius(theme.radius.base)
        .with_shadow(p.shadow_tooltip)
}

fn hover_y_pill_layout(col_w: f32, align_end: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .absolute()
        .inset_xy(px(2.0), px(0.0))
        .width(px(col_w - 4.0))
        .height(px(PILL_HEIGHT_PX))
        .padding(LogicalEdges::xy(px(4.0), px(0.0)))
        .align_center();
    if align_end { base.justify_end() } else { base }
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
