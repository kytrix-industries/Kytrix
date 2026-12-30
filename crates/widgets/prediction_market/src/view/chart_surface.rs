use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use market_model::prediction::PredictionLegRef;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::{LocalLayer, Window},
    canvas::{CanvasContent, DiscInstance},
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::BrandLoader,
        icon::IconName,
        overlay::{HoverCard, PersistentHoverCardHandle},
        plot::frame::{PlotFrame, PlotFrameConfig, PlotFrameHandle},
        surface::{EmptyState, Separator},
        text::{RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    },
    event::{KeyCode, Modifiers, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, LogicalPx, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    distribution::{ImpliedDistribution, format_strike_value},
    math::format_duration_span,
    scene::{BaseScene, DistributionScene, HoverEval, RangeRulerEval},
    store::MAX_VISIBLE_SERIES,
    view::actions::{ActionSink, ChartSurfaceId, ViewAction, push_action},
};

const RIGHT_AXIS_W_PX: f32 = 54.0;
const LEFT_AXIS_W_PX: f32 = 46.0;
const X_AXIS_H_PX: f32 = 22.0;
const LEGEND_LABEL_MAX_W_PX: f32 = 148.0;
const COMPACT_LEGEND_ROW_H_PX: f32 = 22.0;
const COMPACT_LEGEND_CHIP_H_PX: f32 = 18.0;
const MAX_Y_TICKS: usize = 8;
const MAX_X_TICKS: usize = 10;
const Y_TICK_H_PX: f32 = 15.0;
const X_TICK_W_PX: f32 = 96.0;
const PILL_H_PX: f32 = 20.0;
const HOVER_X_PILL_W_PX: f32 = 108.0;
const RULER_PILL_W_PX: f32 = 168.0;
const RULER_PILL_H_PX: f32 = 22.0;
const HOVER_CARD_W_PX: f32 = 220.0;
const DOUBLE_CLICK_S: f64 = 0.35;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ChartOverlayState {
    #[default]
    None,
    Loading,
    Empty(SmolStr),
    Error(SmolStr),
}

#[derive(Clone, Debug)]
pub struct LegendChipInfo {
    pub leg: PredictionLegRef,
    pub label: SmolStr,
    pub value: SmolStr,
    pub color: Color,
    pub hidden: bool,
    pub dimmed: bool,
}

struct LegendChipSlot {
    root: NodeId,
    dot: NodeId,
    label_text: RetainedTextHandle,
    value_text: RetainedTextHandle,
    bound_leg: Rc<RefCell<Option<PredictionLegRef>>>,
    active: bool,
    last_bg: Option<Color>,
    last_dot_col: Option<Color>,
    last_opacity: f32,
    last_a11y_label: SmolStr,
    last_a11y_val: SmolStr,
}

struct EndPillSlot {
    root: NodeId,
    text: RetainedTextHandle,
    shown: bool,
    last_y: f32,
    last_color: Option<Color>,
}

struct HoverCardRowSlot {
    row: NodeId,
    dot: NodeId,
    label: RetainedTextHandle,
    value: RetainedTextHandle,
    shown: bool,
    last_dot_col: Option<Color>,
}

struct ChartHoverCardState {
    handle: PersistentHoverCardHandle,
    time_text: RetainedTextHandle,
    rows: Vec<HoverCardRowSlot>,
    ruler_row: NodeId,
    ruler_text: RetainedTextHandle,
    ruler_shown: bool,
}

pub struct ChartSurface {
    surface_id: ChartSurfaceId,
    root: NodeId,
    legend_bar: NodeId,
    legend_scroll: NodeId,
    legend_divider: NodeId,
    compact_legend: bool,
    legend_chips: Vec<LegendChipSlot>,
    left_axis_col: NodeId,
    left_axis_visible: bool,
    left_y_ticks: [RetainedTextHandle; MAX_Y_TICKS],
    left_y_shown: [bool; MAX_Y_TICKS],
    left_y_last_y: [f32; MAX_Y_TICKS],
    plot_frame: PlotFrameHandle,
    crosshair_v: NodeId,
    crosshair_h: NodeId,
    crosshair_shown: bool,
    future_dim_mask: NodeId,
    future_dim_shown: bool,
    ruler_band: NodeId,
    ruler_start: NodeId,
    ruler_end: NodeId,
    ruler_pill: NodeId,
    ruler_pill_text: RetainedTextHandle,
    ruler_shown: bool,
    last_ruler_up: Option<bool>,
    last_ruler_pill_pos: (f32, f32),
    book_proj_line: NodeId,
    book_proj_shown: bool,
    back_latest_wrap: NodeId,
    back_latest_btn: ButtonHandle,
    back_latest_visible: bool,
    dist_kpi_wrap: NodeId,
    dist_kpi_text: RetainedTextHandle,
    dist_kpi_visible: bool,
    overlay_slot: NodeId,
    rendered_overlay: Option<ChartOverlayState>,
    chrome_hidden_for_overlay: bool,
    overlay_active_flag: Rc<Cell<bool>>,
    plot_drag_mode: Rc<Cell<u8>>,
    xaxis_dragging: Rc<Cell<bool>>,
    right_axis_divider: NodeId,
    right_axis_col: NodeId,
    right_y_ticks: [RetainedTextHandle; MAX_Y_TICKS],
    right_y_shown: [bool; MAX_Y_TICKS],
    right_y_last_y: [f32; MAX_Y_TICKS],
    end_pills: Vec<EndPillSlot>,
    hover_y_pill: NodeId,
    hover_y_text: RetainedTextHandle,
    hover_y_shown: bool,
    x_axis_divider: NodeId,
    x_bar: NodeId,
    x_axis_row: NodeId,
    x_ticks: [RetainedTextHandle; MAX_X_TICKS],
    x_tick_shown: [bool; MAX_X_TICKS],
    x_tick_last_x: [f32; MAX_X_TICKS],
    hover_x_pill: NodeId,
    hover_x_text: RetainedTextHandle,
    hover_x_shown: bool,
    hover_card: ChartHoverCardState,
    ruler_mode_flag: Rc<Cell<bool>>,
    last_hover_cursor_px: Option<(f32, f32)>,
    last_plot_w: f32,
    last_plot_h: f32,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl ChartSurface {
    pub(crate) fn mount(
        parent: NodeId,
        surface_id: ChartSurfaceId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let legend_bar = ui.mount_box(
            root,
            legend_bar_layout(surface_id, false, &theme),
            VisualStyle::default(),
        );
        let legend_scroll = ui.mount_box(
            legend_bar,
            legend_scroll_layout(surface_id, false, &theme),
            VisualStyle::default(),
        );
        ui.enable_scroll(legend_scroll, ScrollAxes::Horizontal);
        let legend_divider = Separator::horizontal().mount(ui, legend_bar);

        let mut legend_chips = Vec::with_capacity(MAX_VISIBLE_SERIES);
        let chip_lbl_ts = legend_label_ts(&theme, p.text_secondary);
        let chip_val_ts = legend_val_ts(&theme, p.text_primary);
        for _ in 0..MAX_VISIBLE_SERIES {
            let bound_leg: Rc<RefCell<Option<PredictionLegRef>>> = Rc::new(RefCell::new(None));
            let last_click_s = Rc::new(Cell::new(-10.0f64));
            let chip_root = ui.mount_box(
                legend_scroll,
                LayoutStyle::default().display_none(),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(theme.radius.base),
            );
            ui.set_cursor(chip_root, Cursor::Pointer);
            ui.set_focusable(chip_root, FocusPolicy::TabStop);

            let bl_ev = Rc::clone(&bound_leg);
            let lc_ev = Rc::clone(&last_click_s);
            let a_ev = Rc::clone(&actions);
            let d_ev = dispatcher.clone();
            ui.window
                .on_event(chip_root, EventPhase::Target, move |ev, win| {
                    match ev.event {
                        RoutedEvent::PointerEnter { .. } => {
                            if let Some(leg) = bl_ev.borrow().clone() {
                                push_action(
                                    &a_ev,
                                    &d_ev,
                                    ViewAction::LegendHover {
                                        surface: surface_id,
                                        leg: Some(leg),
                                    },
                                );
                            }
                            Propagation::Continue
                        }
                        RoutedEvent::PointerLeave => {
                            push_action(
                                &a_ev,
                                &d_ev,
                                ViewAction::LegendHover {
                                    surface: surface_id,
                                    leg: None,
                                },
                            );
                            Propagation::Continue
                        }
                        RoutedEvent::PointerDown {
                            button: PointerButton::Primary,
                            modifiers,
                            ..
                        } => {
                            if let Some(leg) = bl_ev.borrow().clone() {
                                let now_s = win.clock_s();
                                let prev_s = lc_ev.replace(now_s);
                                if modifiers.contains(Modifiers::CTRL)
                                    || modifiers.contains(Modifiers::META)
                                    || now_s - prev_s <= DOUBLE_CLICK_S
                                {
                                    lc_ev.set(-10.0);
                                    push_action(
                                        &a_ev,
                                        &d_ev,
                                        ViewAction::LegendSolo {
                                            surface: surface_id,
                                            leg,
                                        },
                                    );
                                } else {
                                    push_action(
                                        &a_ev,
                                        &d_ev,
                                        ViewAction::LegendToggle {
                                            surface: surface_id,
                                            leg,
                                        },
                                    );
                                }
                            }
                            Propagation::Stop
                        }
                        RoutedEvent::KeyDown {
                            key: KeyCode::Enter | KeyCode::Space,
                            repeat: false,
                            ..
                        } => {
                            if let Some(leg) = bl_ev.borrow().clone() {
                                push_action(
                                    &a_ev,
                                    &d_ev,
                                    ViewAction::LegendToggle {
                                        surface: surface_id,
                                        leg,
                                    },
                                );
                            }
                            Propagation::Stop
                        }
                        _ => Propagation::Continue,
                    }
                });

            let dot = ui.mount_box(
                chip_root,
                LayoutStyle::default()
                    .size(px(6.0), px(6.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(theme.radius.pill),
            );
            ui.window.set_pointer_transparent(dot, true);
            let lbl_n = ui.mount_text_styled(
                chip_root,
                SmolStr::new_static(""),
                chip_lbl_ts.clone(),
                LayoutStyle::default()
                    .min_width(px(0.0))
                    .max_size(px(LEGEND_LABEL_MAX_W_PX), px(18.0))
                    .flex_shrink(1.0),
            );
            ui.window.set_pointer_transparent(lbl_n, true);
            let val_n = ui.mount_text_styled(
                chip_root,
                SmolStr::new_static(""),
                chip_val_ts.clone(),
                LayoutStyle::default().width(px(42.0)).flex_shrink(0.0),
            );
            ui.window.set_pointer_transparent(val_n, true);

            legend_chips.push(LegendChipSlot {
                root: chip_root,
                dot,
                label_text: RetainedTextHandle::adopt(
                    lbl_n,
                    RetainedTextMode::IntrinsicTabularSans,
                    TextRole::CompactLabel,
                    SmolStr::new_static(""),
                    chip_lbl_ts.clone(),
                ),
                value_text: RetainedTextHandle::adopt(
                    val_n,
                    RetainedTextMode::FixedBox,
                    TextRole::NumericCompact,
                    SmolStr::new_static(""),
                    chip_val_ts.clone(),
                ),
                bound_leg,
                active: false,
                last_bg: None,
                last_dot_col: None,
                last_opacity: -1.0,
                last_a11y_label: SmolStr::new_static(""),
                last_a11y_val: SmolStr::new_static(""),
            });
        }

        let plot_row = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_axis_col = ui.mount_box(
            plot_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let left_y_ts = axis_tick_ts(&theme, p.text_secondary, TextAlign::End);
        let left_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                left_axis_col,
                SmolStr::new_static(""),
                left_y_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(LEFT_AXIS_W_PX - 6.0))
                    .height(px(Y_TICK_H_PX)),
            );
            ui.window.set_pointer_transparent(n, true);
            ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                left_y_ts.clone(),
            )
        });

        let plot_frame = PlotFrame::mount(
            ui,
            plot_row,
            PlotFrameConfig::new(lang.text("widget.names.prediction_market"))
                .left_axis_width(None)
                .right_axis_width(None)
                .x_axis_height(0.0)
                .enable_zoom_pan(false)
                .show_back_to_latest(false),
        );
        ui.set_layout_style(
            plot_frame.root(),
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
        );
        let plot_host = plot_frame.plot_host();
        ui.set_focusable(plot_host, FocusPolicy::PointerOnly);

        let ch_vis = VisualStyle::default().with_background(p.text_muted.with_opacity(0.45));
        let crosshair_v = ui.mount_box(
            plot_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            ch_vis.clone(),
        );
        ui.set_local_layer(crosshair_v, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(crosshair_v, true);
        ui.window
            .set_motion_scalar(crosshair_v, PropertyKind::Opacity, 0.0);

        let crosshair_h = ui.mount_box(
            plot_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(1.0)),
            ch_vis,
        );
        ui.set_local_layer(crosshair_h, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(crosshair_h, true);
        ui.window
            .set_motion_scalar(crosshair_h, PropertyKind::Opacity, 0.0);

        let future_dim_mask = mount_gpu_quad(
            ui,
            plot_host,
            VisualStyle::default().with_background(p.scrim.with_opacity(0.32)),
            LocalLayer::Overlay,
        );
        let ruler_band = mount_gpu_quad(
            ui,
            plot_host,
            VisualStyle::default().with_background(p.market_up.with_opacity(0.14)),
            LocalLayer::Overlay,
        );
        let ruler_start = mount_gpu_quad(
            ui,
            plot_host,
            VisualStyle::default().with_background(p.market_up),
            LocalLayer::Overlay,
        );
        let ruler_end = mount_gpu_quad(
            ui,
            plot_host,
            VisualStyle::default().with_background(p.market_up),
            LocalLayer::Overlay,
        );
        let book_proj_line = mount_gpu_quad(
            ui,
            plot_host,
            VisualStyle::default().with_background(p.accent.with_opacity(0.75)),
            LocalLayer::Overlay,
        );

        let pill_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.window_backdrop))
            .with_radius(theme.radius.base);

        let ruler_pill = ui.mount_box(
            plot_host,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(RULER_PILL_W_PX))
                .height(px(RULER_PILL_H_PX))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            pill_vis.clone(),
        );
        ui.set_local_layer(ruler_pill, LocalLayer::Hud);
        ui.window.set_pointer_transparent(ruler_pill, true);
        ui.window
            .set_motion_scalar(ruler_pill, PropertyKind::Opacity, 0.0);
        let rp_ts = axis_tick_ts(&theme, p.text_primary, TextAlign::Center).with_weight(600);
        let rp_txt_n = ui.mount_text_styled(
            ruler_pill,
            SmolStr::new_static(""),
            rp_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(rp_txt_n, true);

        let back_latest_wrap = ui.mount_box(
            plot_host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(back_latest_wrap, LocalLayer::Hud);
        ui.window.set_pointer_transparent(back_latest_wrap, true);
        let bl_row = ui.mount_box(
            back_latest_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_end(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(bl_row, true);
        let bl_lbl = lang.text("widget.prediction_market.back_to_latest");
        let a_bl = Rc::clone(&actions);
        let d_bl = dispatcher.clone();
        let back_latest_btn = Button::new(bl_lbl.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .trailing_icon(IconName::CaretLineRight)
            .tooltip(bl_lbl)
            .mount_with(ui, bl_row, move || {
                push_action(&a_bl, &d_bl, ViewAction::ChartBackToLatest(surface_id));
            });

        let dist_kpi_wrap = ui.mount_box(
            plot_host,
            LayoutStyle::default().display_none(),
            pill_vis.clone(),
        );
        ui.set_local_layer(dist_kpi_wrap, LocalLayer::Hud);
        ui.window.set_pointer_transparent(dist_kpi_wrap, true);
        let dk_ts = axis_tick_ts(&theme, p.text_primary, TextAlign::Start);
        let dk_txt_n = ui.mount_text_styled(
            dist_kpi_wrap,
            SmolStr::new_static(""),
            dk_ts.clone(),
            LayoutStyle::default().width(px(344.0)).overflow_hidden(),
        );
        ui.window.set_pointer_transparent(dk_txt_n, true);

        let overlay_slot = ui.mount_box(
            plot_host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_local_layer(overlay_slot, LocalLayer::Hud);
        ui.set_cursor(overlay_slot, Cursor::Default);

        let right_axis_divider = ui.mount_box(
            plot_row,
            right_axis_divider_layout(),
            VisualStyle::default().with_background(p.divider),
        );

        let right_axis_col =
            ui.mount_box(plot_row, right_axis_col_layout(), VisualStyle::default());
        let right_y_ts = axis_tick_ts(&theme, p.text_secondary, TextAlign::Start);
        let right_y_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                right_axis_col,
                SmolStr::new_static(""),
                right_y_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(4.0), px(0.0))
                    .width(px(RIGHT_AXIS_W_PX - 6.0))
                    .height(px(Y_TICK_H_PX)),
            );
            ui.window.set_pointer_transparent(n, true);
            ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                right_y_ts.clone(),
            )
        });

        let mut end_pills = Vec::with_capacity(MAX_VISIBLE_SERIES);
        let ep_ts = axis_tick_ts(&theme, p.on_accent, TextAlign::Start).with_weight(600);
        for _ in 0..MAX_VISIBLE_SERIES {
            let ep_root = ui.mount_box(
                right_axis_col,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(2.0), px(0.0))
                    .width(px(RIGHT_AXIS_W_PX - 4.0))
                    .height(px(18.0))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center()
                    .overflow_hidden(),
                VisualStyle::default()
                    .with_background(p.accent)
                    .with_radius(theme.radius.base),
            );
            ui.set_local_layer(ep_root, LocalLayer::Raised);
            ui.window.set_pointer_transparent(ep_root, true);
            ui.window
                .set_motion_scalar(ep_root, PropertyKind::Opacity, 0.0);
            let txt_n = ui.mount_text_styled(
                ep_root,
                SmolStr::new_static(""),
                ep_ts.clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            ui.window.set_pointer_transparent(txt_n, true);
            end_pills.push(EndPillSlot {
                root: ep_root,
                text: RetainedTextHandle::adopt(
                    txt_n,
                    RetainedTextMode::FixedBox,
                    TextRole::NumericCompact,
                    SmolStr::new_static(""),
                    ep_ts.clone(),
                ),
                shown: false,
                last_y: f32::NAN,
                last_color: None,
            });
        }

        let hover_y_pill = ui.mount_box(
            right_axis_col,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(2.0), px(0.0))
                .width(px(RIGHT_AXIS_W_PX - 4.0))
                .height(px(PILL_H_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            pill_vis.clone(),
        );
        ui.set_local_layer(hover_y_pill, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_y_pill, true);
        ui.window
            .set_motion_scalar(hover_y_pill, PropertyKind::Opacity, 0.0);
        let hy_ts = axis_tick_ts(&theme, p.text_primary, TextAlign::Start);
        let hy_txt_n = ui.mount_text_styled(
            hover_y_pill,
            SmolStr::new_static(""),
            hy_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(hy_txt_n, true);

        let x_axis_divider = ui.mount_box(
            root,
            x_axis_divider_layout(),
            VisualStyle::default().with_background(p.divider),
        );

        let x_bar = ui.mount_box(root, x_bar_layout(), VisualStyle::default());
        let x_axis_row = ui.mount_box(
            x_bar,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_cursor(x_axis_row, Cursor::ResizeEw);

        let x_ts = axis_tick_ts(&theme, p.text_muted, TextAlign::Center);
        let x_ticks = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                x_axis_row,
                SmolStr::new_static(""),
                x_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(4.0))
                    .width(px(X_TICK_W_PX))
                    .height(px(Y_TICK_H_PX))
                    .overflow_hidden(),
            );
            ui.window.set_pointer_transparent(n, true);
            ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                x_ts.clone(),
            )
        });

        let hover_x_pill = ui.mount_box(
            x_axis_row,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(1.0))
                .width(px(HOVER_X_PILL_W_PX))
                .height(px(PILL_H_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            pill_vis,
        );
        ui.set_local_layer(hover_x_pill, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_x_pill, true);
        ui.window
            .set_motion_scalar(hover_x_pill, PropertyKind::Opacity, 0.0);
        let hx_ts = axis_tick_ts(&theme, p.text_primary, TextAlign::Center);
        let hx_txt_n = ui.mount_text_styled(
            hover_x_pill,
            SmolStr::new_static(""),
            hx_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window.set_pointer_transparent(hx_txt_n, true);

        ui.mount_box(
            x_bar,
            LayoutStyle::default()
                .width(px(RIGHT_AXIS_W_PX + 1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let hover_card = mount_chart_hover_card(ui);
        let ruler_mode_flag = Rc::new(Cell::new(false));
        let overlay_active_flag = Rc::new(Cell::new(false));
        let plot_drag_mode = Rc::new(Cell::new(0u8));
        let xaxis_dragging = Rc::new(Cell::new(false));
        wire_plot_events(
            ui,
            plot_host,
            surface_id,
            Rc::clone(&ruler_mode_flag),
            Rc::clone(&overlay_active_flag),
            Rc::clone(&plot_drag_mode),
            &actions,
            &dispatcher,
        );
        wire_xaxis_events(
            ui,
            x_axis_row,
            surface_id,
            Rc::clone(&overlay_active_flag),
            Rc::clone(&xaxis_dragging),
            &actions,
            &dispatcher,
        );

        Self {
            surface_id,
            root,
            legend_bar,
            legend_scroll,
            legend_divider,
            compact_legend: false,
            legend_chips,
            left_axis_col,
            left_axis_visible: false,
            left_y_ticks,
            left_y_shown: [false; MAX_Y_TICKS],
            left_y_last_y: [f32::NAN; MAX_Y_TICKS],
            plot_frame,
            crosshair_v,
            crosshair_h,
            crosshair_shown: false,
            future_dim_mask,
            future_dim_shown: false,
            ruler_band,
            ruler_start,
            ruler_end,
            ruler_pill,
            ruler_pill_text: RetainedTextHandle::adopt(
                rp_txt_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                rp_ts,
            ),
            ruler_shown: false,
            last_ruler_up: None,
            last_ruler_pill_pos: (f32::NAN, f32::NAN),
            book_proj_line,
            book_proj_shown: false,
            back_latest_wrap,
            back_latest_btn,
            back_latest_visible: false,
            dist_kpi_wrap,
            dist_kpi_text: RetainedTextHandle::adopt(
                dk_txt_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                dk_ts,
            ),
            dist_kpi_visible: false,
            overlay_slot,
            rendered_overlay: None,
            chrome_hidden_for_overlay: false,
            overlay_active_flag,
            plot_drag_mode,
            xaxis_dragging,
            right_axis_divider,
            right_axis_col,
            right_y_ticks,
            right_y_shown: [false; MAX_Y_TICKS],
            right_y_last_y: [f32::NAN; MAX_Y_TICKS],
            end_pills,
            hover_y_pill,
            hover_y_text: RetainedTextHandle::adopt(
                hy_txt_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                hy_ts,
            ),
            hover_y_shown: false,
            x_axis_divider,
            x_bar,
            x_axis_row,
            x_ticks,
            x_tick_shown: [false; MAX_X_TICKS],
            x_tick_last_x: [f32::NAN; MAX_X_TICKS],
            hover_x_pill,
            hover_x_text: RetainedTextHandle::adopt(
                hx_txt_n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                hx_ts,
            ),
            hover_x_shown: false,
            hover_card,
            ruler_mode_flag,
            last_hover_cursor_px: None,
            last_plot_w: -1.0,
            last_plot_h: -1.0,
            actions,
            dispatcher,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn plot_host(&self) -> NodeId {
        self.plot_frame.plot_host()
    }

    pub const fn base_chart_node(&self) -> NodeId {
        self.plot_frame.base_canvas_node()
    }

    pub const fn hover_chart_node(&self) -> NodeId {
        self.plot_frame.hover_canvas_node()
    }

    pub const fn crosshair_v(&self) -> NodeId {
        self.crosshair_v
    }

    pub const fn crosshair_h(&self) -> NodeId {
        self.crosshair_h
    }

    pub const fn future_dim_mask(&self) -> NodeId {
        self.future_dim_mask
    }

    pub const fn ruler_band(&self) -> NodeId {
        self.ruler_band
    }

    pub const fn book_proj_line(&self) -> NodeId {
        self.book_proj_line
    }

    pub const fn x_axis_row(&self) -> NodeId {
        self.x_axis_row
    }

    pub const fn legend_scroll(&self) -> NodeId {
        self.legend_scroll
    }

    pub const fn legend_bar_node(&self) -> NodeId {
        self.legend_bar
    }

    pub const fn right_axis_col(&self) -> NodeId {
        self.right_axis_col
    }

    pub const fn x_bar_node(&self) -> NodeId {
        self.x_bar
    }

    pub const fn hover_y_pill(&self) -> NodeId {
        self.hover_y_pill
    }

    pub fn legend_chip_nodes(&self) -> Vec<NodeId> {
        self.legend_chips
            .iter()
            .filter(|c| c.active)
            .map(|c| c.root)
            .collect()
    }

    pub const fn hover_card_node(&self) -> Option<NodeId> {
        if self.hover_card.handle.is_visible() {
            Some(self.hover_card.handle.root())
        } else {
            None
        }
    }

    pub fn set_ruler_mode_flag(&self, active: bool) {
        self.ruler_mode_flag.set(active);
    }

    pub fn plot_size(&self, window: &Window) -> (f32, f32) {
        window
            .node_geometry(self.plot_frame.plot_host())
            .map_or((0.0, 0.0), |g| {
                (
                    g.local_rect.size.width.0.max(0.0),
                    g.local_rect.size.height.0.max(0.0),
                )
            })
    }

    pub fn effective_ready_plot_size(
        &self,
        window: &Window,
        theme: &Theme,
        has_left_axis: bool,
    ) -> (f32, f32) {
        let (pw, ph) = self.plot_size(window);
        if !self.chrome_hidden_for_overlay {
            return (pw, ph);
        }
        let left_w = if has_left_axis { LEFT_AXIS_W_PX } else { 0.0 };
        let sub_w = RIGHT_AXIS_W_PX + 1.0 + left_w;
        let sub_h =
            legend_bar_total_h(self.surface_id, self.compact_legend, theme) + 1.0 + X_AXIS_H_PX;
        ((pw - sub_w).max(0.0), (ph - sub_h).max(0.0))
    }

    pub fn set_compact_legend(&mut self, window: &mut Window, theme: &Theme, compact: bool) {
        let eff = compact && self.surface_id == ChartSurfaceId::Main;
        if self.compact_legend == eff {
            return;
        }
        self.compact_legend = eff;
        let _ = window.set_layout_style(
            self.legend_scroll,
            legend_scroll_layout(self.surface_id, self.compact_legend, theme),
        );
        if !self.chrome_hidden_for_overlay {
            let _ = window.set_layout_style(
                self.legend_bar,
                legend_bar_layout(self.surface_id, self.compact_legend, theme),
            );
        }
        let chip_h = legend_chip_h(self.surface_id, self.compact_legend);
        for slot in &self.legend_chips {
            if slot.active {
                let _ = window.set_layout_style(slot.root, legend_chip_layout(chip_h));
            }
        }
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let (pw, ph) = self.plot_size(window);
        (pw - self.last_plot_w).abs() > 0.5 || (ph - self.last_plot_h).abs() > 0.5
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if matches!(self.rendered_overlay, Some(ChartOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.overlay_slot);
            let _ =
                window.set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn set_overlay_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: ChartOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        self.rendered_overlay = Some(state.clone());
        let overlay_active = !matches!(state, ChartOverlayState::None);
        if self.chrome_hidden_for_overlay != overlay_active {
            self.chrome_hidden_for_overlay = overlay_active;
            self.overlay_active_flag.set(overlay_active);
            if overlay_active {
                let none = LayoutStyle::default().display_none();
                let _ = ui.window.set_layout_style(self.legend_bar, none.clone());
                let _ = ui
                    .window
                    .set_layout_style(self.right_axis_divider, none.clone());
                let _ = ui
                    .window
                    .set_layout_style(self.right_axis_col, none.clone());
                let _ = ui
                    .window
                    .set_layout_style(self.x_axis_divider, none.clone());
                let _ = ui.window.set_layout_style(self.x_bar, none);
                self.set_left_axis_visible(ui.window, false);
                let theme = ui.theme.clone();
                self.clear_hover(ui.window, &theme);
                self.clear_ruler(ui.window);
                self.sync_book_projection_line(ui.window, None);
                self.set_back_latest_visible(ui.window, false);
                self.set_dist_kpi_visible(ui.window, false);
                self.plot_drag_mode.set(0);
                self.xaxis_dragging.set(false);
                ui.window.release_pointer(self.plot_frame.plot_host());
                ui.window.release_pointer(self.x_axis_row);
                let _ = ui.window.merge_inherited_patch(
                    self.plot_frame.plot_host(),
                    InheritedPatch {
                        cursor: InheritValue::Value(Cursor::Default),
                        ..Default::default()
                    },
                );
            } else {
                let theme = ui.theme.clone();
                let _ = ui.window.set_layout_style(
                    self.legend_bar,
                    legend_bar_layout(self.surface_id, self.compact_legend, &theme),
                );
                let _ = ui
                    .window
                    .set_layout_style(self.right_axis_divider, right_axis_divider_layout());
                let _ = ui
                    .window
                    .set_layout_style(self.right_axis_col, right_axis_col_layout());
                let _ = ui
                    .window
                    .set_layout_style(self.x_axis_divider, x_axis_divider_layout());
                let _ = ui.window.set_layout_style(self.x_bar, x_bar_layout());
                let _ = ui.window.merge_inherited_patch(
                    self.plot_frame.plot_host(),
                    InheritedPatch {
                        cursor: InheritValue::Value(Cursor::Crosshair),
                        ..Default::default()
                    },
                );
            }
        }
        ui.clear_children(self.overlay_slot);
        match state {
            ChartOverlayState::None => {
                let _ = ui
                    .window
                    .set_layout_style(self.overlay_slot, LayoutStyle::default().display_none());
            }
            ChartOverlayState::Loading => {
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let loader_size = match self.surface_id {
                    ChartSurfaceId::Main => px(32.0),
                    ChartSurfaceId::Detail => px(24.0),
                };
                BrandLoader::new(loader_size).mount(ui, self.overlay_slot);
            }
            ChartOverlayState::Empty(msg) => {
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                EmptyState::new(msg)
                    .icon(Some(IconName::Empty))
                    .mount(ui, self.overlay_slot);
            }
            ChartOverlayState::Error(msg) => {
                let _ = ui.window.set_layout_style(
                    self.overlay_slot,
                    LayoutStyle::default()
                        .absolute()
                        .inset_all(px(0.0))
                        .column()
                        .align_center()
                        .justify_center(),
                );
                let box_n = EmptyState::new(msg)
                    .icon(Some(IconName::AlertTriangle))
                    .mount(ui, self.overlay_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                let sid = self.surface_id;
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::ChartRetry(sid));
                    });
            }
        }
    }

    pub fn sync_legend(&mut self, window: &mut Window, theme: &Theme, chips: &[LegendChipInfo]) {
        let p = theme.palette;
        let chip_h = legend_chip_h(self.surface_id, self.compact_legend);
        let used = chips.len().min(self.legend_chips.len());
        for i in 0..used {
            let info = &chips[i];
            let slot = &mut self.legend_chips[i];
            let newly_activated = !slot.active;
            if newly_activated {
                slot.active = true;
                let _ = window.set_layout_style(slot.root, legend_chip_layout(chip_h));
            }
            *slot.bound_leg.borrow_mut() = Some(info.leg.clone());
            let (bg, opacity, dot_col, lbl_col, val_col) = if info.hidden {
                (
                    p.input_well,
                    0.42f32,
                    info.color.with_opacity(0.30),
                    p.text_dim,
                    p.text_dim,
                )
            } else if info.dimmed {
                (p.control, 0.55f32, info.color, p.text_muted, p.text_muted)
            } else {
                (
                    p.control,
                    1.0f32,
                    info.color,
                    p.text_secondary,
                    p.text_primary,
                )
            };
            if slot.last_bg != Some(bg) || (slot.last_opacity - opacity).abs() > 1e-3 {
                slot.last_bg = Some(bg);
                slot.last_opacity = opacity;
                let _ = window.set_visual_style(
                    slot.root,
                    VisualStyle::default()
                        .with_background(bg)
                        .with_radius(theme.radius.base)
                        .with_opacity(opacity),
                );
            }
            if slot.last_dot_col != Some(dot_col) {
                slot.last_dot_col = Some(dot_col);
                let _ = window.set_visual_style(
                    slot.dot,
                    VisualStyle::default()
                        .with_background(dot_col)
                        .with_radius(theme.radius.pill),
                );
            }
            let lbl_outcome = slot.label_text.set_text_content(
                window,
                TextContent::styled(info.label.clone(), legend_label_ts(theme, lbl_col)),
            );
            if newly_activated || lbl_outcome != RetainedTextUpdate::Unchanged {
                window.set_tooltip_when_truncated(
                    slot.root,
                    slot.label_text.node(),
                    Some(info.label.clone()),
                );
            }
            slot.value_text.set_text_content(
                window,
                TextContent::styled(info.value.clone(), legend_val_ts(theme, val_col)),
            );
            if slot.last_a11y_label != info.label || slot.last_a11y_val != info.value {
                slot.last_a11y_label = info.label.clone();
                slot.last_a11y_val = info.value.clone();
                window.set_a11y(
                    slot.root,
                    accesskit::Role::Button,
                    info.label.clone(),
                    Some(info.value.clone()),
                );
            }
        }
        for slot in self.legend_chips.iter_mut().skip(used) {
            if slot.active {
                slot.active = false;
                *slot.bound_leg.borrow_mut() = None;
                window.set_tooltip_when_truncated(slot.root, slot.label_text.node(), None);
                let _ = window.set_layout_style(slot.root, LayoutStyle::default().display_none());
            }
        }
    }

    pub fn sync_trend_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        scene: &mut BaseScene,
        canvas_w: f32,
        canvas_h: f32,
        show_back_latest: bool,
    ) {
        self.last_plot_w = canvas_w;
        self.last_plot_h = canvas_h;
        self.set_left_axis_visible(window, false);
        self.set_dist_kpi_visible(window, false);
        let content = std::mem::take(&mut scene.content);
        self.plot_frame.set_base_canvas(window, content);

        let right_ts = axis_tick_ts(theme, theme.palette.text_secondary, TextAlign::Start);
        let max_y = (canvas_h - Y_TICK_H_PX).max(0.0);
        let mut last_placed_ry: Option<f32> = None;
        for i in 0..MAX_Y_TICKS {
            let show_tick = scene.y_ticks.get(i).and_then(|tick| {
                let ty = clamp_f32(tick.y - Y_TICK_H_PX * 0.5, 0.0, max_y).round();
                if last_placed_ry.is_some_and(|prev| (ty - prev).abs() < Y_TICK_H_PX + 2.0) {
                    None
                } else {
                    last_placed_ry = Some(ty);
                    Some((tick, ty))
                }
            });
            if let Some((tick, ty)) = show_tick {
                self.right_y_ticks[i].set_text_content(
                    window,
                    TextContent::styled(tick.label.clone(), right_ts.clone()),
                );
                if !self.right_y_shown[i] || (self.right_y_last_y[i] - ty).abs() > 0.25 {
                    self.right_y_last_y[i] = ty;
                    window.set_motion_scalar(
                        self.right_y_ticks[i].node(),
                        PropertyKind::TranslateY,
                        ty,
                    );
                }
                if !self.right_y_shown[i] {
                    self.right_y_shown[i] = true;
                    window.set_motion_scalar(
                        self.right_y_ticks[i].node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                }
            } else if self.right_y_shown[i] {
                self.right_y_shown[i] = false;
                self.right_y_last_y[i] = f32::NAN;
                window.set_motion_scalar(self.right_y_ticks[i].node(), PropertyKind::Opacity, 0.0);
            }
        }

        let ep_ts = axis_tick_ts(theme, theme.palette.on_accent, TextAlign::Start).with_weight(600);
        let max_pill_y = (canvas_h - 18.0).max(0.0);
        let mut last_placed_py: Option<f32> = None;
        for (i, slot) in self.end_pills.iter_mut().enumerate() {
            let show_pill = scene.end_pills.get(i).and_then(|pill| {
                let py = clamp_f32(pill.resolved_y - 9.0, 0.0, max_pill_y).round();
                if last_placed_py.is_some_and(|prev| (py - prev).abs() < 18.0) {
                    None
                } else {
                    last_placed_py = Some(py);
                    Some((pill, py))
                }
            });
            if let Some((pill, py)) = show_pill {
                if slot.last_color != Some(pill.color) {
                    slot.last_color = Some(pill.color);
                    let _ = window.set_visual_style(
                        slot.root,
                        VisualStyle::default()
                            .with_background(pill.color)
                            .with_radius(theme.radius.base),
                    );
                }
                slot.text.set_text_content(
                    window,
                    TextContent::styled(pill.value_label.clone(), ep_ts.clone()),
                );
                if !slot.shown || (slot.last_y - py).abs() > 0.25 {
                    window.set_motion_scalar(slot.root, PropertyKind::TranslateY, py);
                    slot.last_y = py;
                }
                if !slot.shown {
                    slot.shown = true;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                }
            } else if slot.shown {
                slot.shown = false;
                slot.last_y = f32::NAN;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
            }
        }

        self.sync_x_ticks(window, theme, &scene.x_ticks, canvas_w);
        self.set_back_latest_visible(window, show_back_latest);
    }

    pub fn sync_distribution_base(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        scene: &mut DistributionScene,
        dist: Option<&ImpliedDistribution>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        self.last_plot_w = canvas_w;
        self.last_plot_h = canvas_h;
        self.set_back_latest_visible(window, false);
        for slot in &mut self.end_pills {
            if slot.shown {
                slot.shown = false;
                window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
            }
        }

        let content = std::mem::take(&mut scene.content);
        self.plot_frame.set_base_canvas(window, content);

        self.set_left_axis_visible(window, !scene.is_empty);
        let max_y = (canvas_h - Y_TICK_H_PX).max(0.0);

        let left_ts = axis_tick_ts(theme, theme.palette.text_secondary, TextAlign::End);
        let mut last_placed_ly: Option<f32> = None;
        for i in 0..MAX_Y_TICKS {
            let show_tick = scene.left_y_ticks.get(i).and_then(|tick| {
                let ty = clamp_f32(tick.y - Y_TICK_H_PX * 0.5, 0.0, max_y).round();
                if last_placed_ly.is_some_and(|prev| (ty - prev).abs() < Y_TICK_H_PX + 2.0) {
                    None
                } else {
                    last_placed_ly = Some(ty);
                    Some((tick, ty))
                }
            });
            if let Some((tick, ty)) = show_tick {
                self.left_y_ticks[i].set_text_content(
                    window,
                    TextContent::styled(tick.label.clone(), left_ts.clone()),
                );
                if !self.left_y_shown[i] || (self.left_y_last_y[i] - ty).abs() > 0.25 {
                    self.left_y_last_y[i] = ty;
                    window.set_motion_scalar(
                        self.left_y_ticks[i].node(),
                        PropertyKind::TranslateY,
                        ty,
                    );
                }
                if !self.left_y_shown[i] {
                    self.left_y_shown[i] = true;
                    window.set_motion_scalar(
                        self.left_y_ticks[i].node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                }
            } else if self.left_y_shown[i] {
                self.left_y_shown[i] = false;
                self.left_y_last_y[i] = f32::NAN;
                window.set_motion_scalar(self.left_y_ticks[i].node(), PropertyKind::Opacity, 0.0);
            }
        }

        let right_ts = axis_tick_ts(theme, theme.palette.text_secondary, TextAlign::Start);
        let mut last_placed_ry: Option<f32> = None;
        for i in 0..MAX_Y_TICKS {
            let show_tick = scene.right_y_ticks.get(i).and_then(|tick| {
                let ty = clamp_f32(tick.y - Y_TICK_H_PX * 0.5, 0.0, max_y).round();
                if last_placed_ry.is_some_and(|prev| (ty - prev).abs() < Y_TICK_H_PX + 2.0) {
                    None
                } else {
                    last_placed_ry = Some(ty);
                    Some((tick, ty))
                }
            });
            if let Some((tick, ty)) = show_tick {
                self.right_y_ticks[i].set_text_content(
                    window,
                    TextContent::styled(tick.label.clone(), right_ts.clone()),
                );
                if !self.right_y_shown[i] || (self.right_y_last_y[i] - ty).abs() > 0.25 {
                    self.right_y_last_y[i] = ty;
                    window.set_motion_scalar(
                        self.right_y_ticks[i].node(),
                        PropertyKind::TranslateY,
                        ty,
                    );
                }
                if !self.right_y_shown[i] {
                    self.right_y_shown[i] = true;
                    window.set_motion_scalar(
                        self.right_y_ticks[i].node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                }
            } else if self.right_y_shown[i] {
                self.right_y_shown[i] = false;
                self.right_y_last_y[i] = f32::NAN;
                window.set_motion_scalar(self.right_y_ticks[i].node(), PropertyKind::Opacity, 0.0);
            }
        }

        self.sync_x_ticks(window, theme, &scene.x_ticks, canvas_w);

        if let Some(d) = dist {
            let ev = format_strike_value(d.expected_value, d.unit);
            let p25 = format_strike_value(d.p25, d.unit);
            let p50 = format_strike_value(d.p50, d.unit);
            let p75 = format_strike_value(d.p75, d.unit);
            let ev_lbl = lang.text("widget.prediction_market.chart.dist_ev_short");
            let p50_lbl = lang.text("widget.prediction_market.chart.dist_p50");
            let text = format_smolstr!("{ev_lbl} {ev} · {p50_lbl} {p50} · P25 {p25} · P75 {p75}");
            self.dist_kpi_text.set_text_content(
                window,
                TextContent::styled(
                    text,
                    axis_tick_ts(theme, theme.palette.text_primary, TextAlign::Start),
                ),
            );
            self.set_dist_kpi_visible(window, true);
        } else {
            self.set_dist_kpi_visible(window, false);
        }
    }

    pub fn sync_hover_full(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        eval: &HoverEval,
        ruler: Option<&RangeRulerEval>,
        future_dimming: bool,
        cursor_x: f32,
        cursor_y: f32,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        if eval.series_values.is_empty() {
            self.plot_frame.clear_hover_canvas(window);
        } else {
            let mut hover_discs = CanvasContent::new();
            let discs: Vec<DiscInstance> = eval
                .series_values
                .iter()
                .map(|s| {
                    DiscInstance::new(
                        LogicalPoint::new(px(eval.snapped_x), px(s.point_y)),
                        4.0,
                        s.color,
                    )
                })
                .collect();
            hover_discs.push_discs(discs);
            self.plot_frame.set_hover_canvas(window, hover_discs);
        }

        let dpr = window.scale().value().max(1.0);
        let vx = snap_px(eval.snapped_x, dpr);
        let cx = snap_px(cursor_x, dpr);
        let cy = snap_px(cursor_y, dpr);
        self.last_hover_cursor_px = Some((cx, cy));

        window.set_motion_scalar(self.crosshair_v, PropertyKind::TranslateX, vx);
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);
        if !self.crosshair_shown {
            self.crosshair_shown = true;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 1.0);
        }

        let plot_screen = window.node_screen_rect(self.plot_frame.plot_host());
        if future_dimming && plot_screen.size.width.0 > 1.0 && plot_screen.size.height.0 > 1.0 {
            let mask_x = plot_screen.origin.x.0 + eval.snapped_x;
            let mask_w = (plot_screen.size.width.0 - eval.snapped_x).max(0.0);
            window.set_motion_rect(
                self.future_dim_mask,
                [
                    mask_x,
                    plot_screen.origin.y.0,
                    mask_w,
                    plot_screen.size.height.0,
                ],
            );
            if !self.future_dim_shown {
                self.future_dim_shown = true;
                window.set_motion_scalar(self.future_dim_mask, PropertyKind::Opacity, 1.0);
            }
        } else if self.future_dim_shown {
            self.future_dim_shown = false;
            window.set_motion_rect(self.future_dim_mask, [0.0; 4]);
            window.set_motion_scalar(self.future_dim_mask, PropertyKind::Opacity, 0.0);
        }

        if let Some(first) = eval.series_values.first() {
            let hy = snap_clamped(
                first.point_y - PILL_H_PX * 0.5,
                (canvas_h - PILL_H_PX).max(0.0),
                dpr,
            );
            self.hover_y_text.set_text_content(
                window,
                TextContent::styled(
                    first.formatted_value.clone(),
                    axis_tick_ts(theme, theme.palette.text_primary, TextAlign::Start),
                ),
            );
            window.set_motion_scalar(self.hover_y_pill, PropertyKind::TranslateY, hy);
            if !self.hover_y_shown {
                self.hover_y_shown = true;
                window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 1.0);
            }
        } else if self.hover_y_shown {
            self.hover_y_shown = false;
            window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 0.0);
        }

        let hx = snap_clamped(
            eval.snapped_x - HOVER_X_PILL_W_PX * 0.5,
            (canvas_w - HOVER_X_PILL_W_PX).max(0.0),
            dpr,
        );
        self.hover_x_text.set_text_content(
            window,
            TextContent::styled(
                eval.x_pill_label.clone(),
                axis_tick_ts(theme, theme.palette.text_primary, TextAlign::Center),
            ),
        );
        window.set_motion_scalar(self.hover_x_pill, PropertyKind::TranslateX, hx);
        if !self.hover_x_shown {
            self.hover_x_shown = true;
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 1.0);
        }

        self.sync_ruler_overlay(window, theme, lang, ruler, canvas_w, canvas_h);
        self.sync_hover_card(window, theme, lang, eval, ruler, cursor_x, cursor_y);
    }

    pub fn sync_hover_cursor_y_motion_only(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        cursor_x: f32,
        cursor_y: f32,
    ) {
        if !self.crosshair_shown {
            return;
        }
        let dpr = window.scale().value().max(1.0);
        let cx = snap_px(cursor_x, dpr);
        let cy = snap_px(cursor_y, dpr);
        if let Some((px_prev, py_prev)) = self.last_hover_cursor_px
            && (cx - px_prev).abs() < 0.01
            && (cy - py_prev).abs() < 0.01
        {
            return;
        }
        self.last_hover_cursor_px = Some((cx, cy));
        window.set_motion_scalar(self.crosshair_h, PropertyKind::TranslateY, cy);

        if self.hover_card.handle.is_visible() {
            let plot_screen = window.node_screen_rect(self.plot_frame.plot_host());
            let target_pt = LogicalPoint::new(
                px(plot_screen.origin.x.0 + cx),
                px(plot_screen.origin.y.0 + cy),
            );
            self.hover_card
                .handle
                .show_at_point(window, target_pt, None, theme);
        }
    }

    pub fn sync_ruler_overlay(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        ruler: Option<&RangeRulerEval>,
        canvas_w: f32,
        canvas_h: f32,
    ) {
        let Some(r) = ruler else {
            self.clear_ruler(window);
            return;
        };
        let plot_screen = window.node_screen_rect(self.plot_frame.plot_host());
        if !(plot_screen.size.width.0 > 1.0 && plot_screen.size.height.0 > 1.0) {
            return;
        }
        let x0 = r.start_x.min(r.end_x);
        let x1 = r.start_x.max(r.end_x);
        let w = (x1 - x0).max(1.0);
        let is_up = r.delta_pp >= 0.0;
        let col = theme.market_color(is_up);
        window.set_motion_rect(
            self.ruler_band,
            [
                plot_screen.origin.x.0 + x0,
                plot_screen.origin.y.0,
                w,
                plot_screen.size.height.0,
            ],
        );
        window.set_motion_rect(
            self.ruler_start,
            [
                plot_screen.origin.x.0 + r.start_x,
                plot_screen.origin.y.0,
                1.0,
                plot_screen.size.height.0,
            ],
        );
        window.set_motion_rect(
            self.ruler_end,
            [
                plot_screen.origin.x.0 + r.end_x,
                plot_screen.origin.y.0,
                1.0,
                plot_screen.size.height.0,
            ],
        );
        let color_changed = self.last_ruler_up != Some(is_up);
        if color_changed {
            self.last_ruler_up = Some(is_up);
            let band_col = col.with_opacity(0.14);
            window.animate_color(
                Some(self.ruler_band),
                PropertyKind::Fill,
                band_col,
                band_col,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
            window.animate_color(
                Some(self.ruler_start),
                PropertyKind::Fill,
                col,
                col,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
            window.animate_color(
                Some(self.ruler_end),
                PropertyKind::Fill,
                col,
                col,
                0.0,
                Easing::Linear,
                RepeatMode::Once,
                0.0,
            );
        }

        let delta_str = format_smolstr!("{:+.1}pp", r.delta_pp);
        let dur_str = format_duration_span(r.duration_ms);
        let pill_txt = format_smolstr!("Δ {delta_str} · {dur_str}");
        if color_changed {
            self.ruler_pill_text.set_text_content(
                window,
                TextContent::styled(
                    pill_txt,
                    axis_tick_ts(theme, col, TextAlign::Center).with_weight(600),
                ),
            );
        } else {
            self.ruler_pill_text.set_text(window, pill_txt.as_str());
        }
        let mid_x = 0.5 * (x0 + x1);
        let px_pos = clamp_f32(
            mid_x - RULER_PILL_W_PX * 0.5,
            4.0,
            (canvas_w - RULER_PILL_W_PX - 4.0).max(4.0),
        )
        .round();
        let py_pos = clamp_f32(8.0, 4.0, (canvas_h - RULER_PILL_H_PX - 4.0).max(4.0)).round();
        if !self.ruler_shown
            || (self.last_ruler_pill_pos.0 - px_pos).abs() > 0.25
            || (self.last_ruler_pill_pos.1 - py_pos).abs() > 0.25
        {
            self.last_ruler_pill_pos = (px_pos, py_pos);
            window.set_motion_scalar(self.ruler_pill, PropertyKind::TranslateX, px_pos);
            window.set_motion_scalar(self.ruler_pill, PropertyKind::TranslateY, py_pos);
        }

        if !self.ruler_shown {
            self.ruler_shown = true;
            window.set_motion_scalar(self.ruler_band, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.ruler_start, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.ruler_end, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.ruler_pill, PropertyKind::Opacity, 1.0);
        }
        let _ = lang;
    }

    pub fn clear_ruler(&mut self, window: &mut Window) {
        self.last_ruler_up = None;
        if self.ruler_shown {
            self.ruler_shown = false;
            window.set_motion_rect(self.ruler_band, [0.0; 4]);
            window.set_motion_rect(self.ruler_start, [0.0; 4]);
            window.set_motion_rect(self.ruler_end, [0.0; 4]);
            window.set_motion_scalar(self.ruler_band, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.ruler_start, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.ruler_end, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.ruler_pill, PropertyKind::Opacity, 0.0);
        }
    }

    pub fn sync_book_projection_line(&mut self, window: &mut Window, proj_y: Option<f32>) {
        match proj_y {
            Some(y) if y.is_finite() => {
                let r = window.node_screen_rect(self.plot_frame.plot_host());
                if r.size.width.0 > 1.0 && r.size.height.0 > 1.0 {
                    let cy = clamp_f32(y, 0.0, r.size.height.0);
                    window.set_motion_rect(
                        self.book_proj_line,
                        [r.origin.x.0, r.origin.y.0 + cy, r.size.width.0, 1.0],
                    );
                    if !self.book_proj_shown {
                        self.book_proj_shown = true;
                        window.set_motion_scalar(self.book_proj_line, PropertyKind::Opacity, 1.0);
                    }
                }
            }
            _ => {
                if self.book_proj_shown {
                    self.book_proj_shown = false;
                    window.set_motion_rect(self.book_proj_line, [0.0; 4]);
                    window.set_motion_scalar(self.book_proj_line, PropertyKind::Opacity, 0.0);
                }
            }
        }
    }

    pub fn clear_hover(&mut self, window: &mut Window, theme: &Theme) {
        self.last_hover_cursor_px = None;
        self.plot_frame.clear_hover_canvas(window);
        if self.crosshair_shown {
            self.crosshair_shown = false;
            window.set_motion_scalar(self.crosshair_v, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.crosshair_h, PropertyKind::Opacity, 0.0);
        }
        if self.future_dim_shown {
            self.future_dim_shown = false;
            window.set_motion_rect(self.future_dim_mask, [0.0; 4]);
            window.set_motion_scalar(self.future_dim_mask, PropertyKind::Opacity, 0.0);
        }
        if self.hover_y_shown {
            self.hover_y_shown = false;
            window.set_motion_scalar(self.hover_y_pill, PropertyKind::Opacity, 0.0);
        }
        if self.hover_x_shown {
            self.hover_x_shown = false;
            window.set_motion_scalar(self.hover_x_pill, PropertyKind::Opacity, 0.0);
        }
        self.hover_card.handle.hide(window, theme);
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = ui.theme.clone();
        let p = theme.palette;
        self.plot_frame.sync_theme(ui.window, &theme);
        self.hover_card.handle.apply_theme(ui.window, &theme);
        self.back_latest_btn.sync_theme(ui.window, &theme);
        let bl_lbl = lang.text("widget.prediction_market.back_to_latest");
        self.back_latest_btn.set_label(ui.window, bl_lbl.clone());
        ui.window
            .set_tooltip(self.back_latest_btn.root(), Some(bl_lbl));
        let pill_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.window_backdrop))
            .with_radius(theme.radius.base);
        let _ = ui
            .window
            .set_visual_style(self.hover_y_pill, pill_vis.clone());
        let _ = ui
            .window
            .set_visual_style(self.hover_x_pill, pill_vis.clone());
        let _ = ui
            .window
            .set_visual_style(self.ruler_pill, pill_vis.clone());
        let _ = ui.window.set_visual_style(self.dist_kpi_wrap, pill_vis);
        let _ = ui.window.set_visual_style(
            self.future_dim_mask,
            VisualStyle::default().with_background(p.scrim.with_opacity(0.32)),
        );
        let _ = ui.window.set_visual_style(
            self.book_proj_line,
            VisualStyle::default().with_background(p.accent.with_opacity(0.75)),
        );
        let div_vis = VisualStyle::default().with_background(p.divider);
        let _ = ui
            .window
            .set_visual_style(self.right_axis_divider, div_vis.clone());
        let _ = ui
            .window
            .set_visual_style(self.x_axis_divider, div_vis.clone());
        let _ = ui.window.set_visual_style(self.legend_divider, div_vis);
        self.last_ruler_up = None;
        self.hover_y_text.invalidate_style();
        self.hover_x_text.invalidate_style();
        self.ruler_pill_text.invalidate_style();
        self.dist_kpi_text.invalidate_style();
        self.hover_card.time_text.invalidate_style();
        self.hover_card.ruler_text.invalidate_style();
        for r in &mut self.hover_card.rows {
            r.label.invalidate_style();
            r.value.invalidate_style();
        }
        for t in &mut self.right_y_ticks {
            t.invalidate_style();
        }
        for t in &mut self.left_y_ticks {
            t.invalidate_style();
        }
        for t in &mut self.x_ticks {
            t.invalidate_style();
        }
        if let Some(cur_ov) = self.rendered_overlay.take() {
            self.set_overlay_state(ui, lang, cur_ov);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.suspend_loading(window);
        self.plot_drag_mode.set(0);
        self.xaxis_dragging.set(false);
        window.release_pointer(self.plot_frame.plot_host());
        window.release_pointer(self.x_axis_row);
        self.hover_card.handle.unmount(window);
    }

    fn sync_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        eval: &HoverEval,
        ruler: Option<&RangeRulerEval>,
        cursor_x: f32,
        cursor_y: f32,
    ) {
        if eval.series_values.is_empty() {
            self.hover_card.handle.hide(window, theme);
            return;
        }
        self.hover_card.time_text.set_text_content(
            window,
            TextContent::styled(
                eval.x_pill_label.clone(),
                axis_tick_ts(theme, theme.palette.text_muted, TextAlign::Start),
            ),
        );

        let lbl_ts = legend_label_ts(theme, theme.palette.text_secondary);
        let val_ts = legend_val_ts(theme, theme.palette.text_primary);
        for (i, slot) in self.hover_card.rows.iter_mut().enumerate() {
            if let Some(sample) = eval.series_values.get(i) {
                if !slot.shown {
                    slot.shown = true;
                    let _ = window.set_layout_style(
                        slot.row,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(18.0))
                            .align_center()
                            .justify_between()
                            .gap(px(6.0), px(0.0)),
                    );
                }
                if slot.last_dot_col != Some(sample.color) {
                    slot.last_dot_col = Some(sample.color);
                    let _ = window.set_visual_style(
                        slot.dot,
                        VisualStyle::default()
                            .with_background(sample.color)
                            .with_radius(theme.radius.pill),
                    );
                }
                slot.label.set_text_content(
                    window,
                    TextContent::styled(sample.label.clone(), lbl_ts.clone()),
                );
                slot.value.set_text_content(
                    window,
                    TextContent::styled(sample.formatted_value.clone(), val_ts.clone()),
                );
            } else if slot.shown {
                slot.shown = false;
                let _ = window.set_layout_style(slot.row, LayoutStyle::default().display_none());
            }
        }

        match ruler {
            Some(r) => {
                let delta_s = format_smolstr!("{:+.1}pp", r.delta_pp);
                let dur_s = format_duration_span(r.duration_ms);
                let txt = format_smolstr!(
                    "Δ {delta_s} · {dur_s} ({})",
                    lang.text("widget.prediction_market.chart.ruler_esc_hint")
                );
                self.hover_card.ruler_text.set_text_content(
                    window,
                    TextContent::styled(
                        txt,
                        axis_tick_ts(
                            theme,
                            theme.market_color(r.delta_pp >= 0.0),
                            TextAlign::Start,
                        ),
                    ),
                );
                if !self.hover_card.ruler_shown {
                    self.hover_card.ruler_shown = true;
                    let _ = window.set_layout_style(
                        self.hover_card.ruler_row,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(18.0))
                            .align_center(),
                    );
                }
            }
            None => {
                if self.hover_card.ruler_shown {
                    self.hover_card.ruler_shown = false;
                    let _ = window.set_layout_style(
                        self.hover_card.ruler_row,
                        LayoutStyle::default().display_none(),
                    );
                }
            }
        }

        let plot_screen = window.node_screen_rect(self.plot_frame.plot_host());
        let pt = LogicalPoint::new(
            px(plot_screen.origin.x.0 + cursor_x),
            px(plot_screen.origin.y.0 + cursor_y),
        );
        self.hover_card
            .handle
            .show_at_point(window, pt, None, theme);
    }

    fn sync_x_ticks(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        x_ticks: &[crate::scene::XTick],
        canvas_w: f32,
    ) {
        let max_x = (canvas_w - X_TICK_W_PX).max(0.0);
        let x_ts = axis_tick_ts(theme, theme.palette.text_muted, TextAlign::Center);
        let mut last_right = f32::NEG_INFINITY;
        let mut used = 0usize;
        for tick in x_ticks {
            if used >= MAX_X_TICKS {
                break;
            }
            let tx = clamp_f32(tick.x - X_TICK_W_PX * 0.5, 0.0, max_x).round();
            if tx < last_right + 4.0 {
                continue;
            }
            last_right = tx + X_TICK_W_PX;
            self.x_ticks[used].set_text_content(
                window,
                TextContent::styled(tick.label.clone(), x_ts.clone()),
            );
            if !self.x_tick_shown[used] || (self.x_tick_last_x[used] - tx).abs() > 0.25 {
                self.x_tick_last_x[used] = tx;
                window.set_motion_scalar(self.x_ticks[used].node(), PropertyKind::TranslateX, tx);
            }
            if !self.x_tick_shown[used] {
                self.x_tick_shown[used] = true;
                window.set_motion_scalar(self.x_ticks[used].node(), PropertyKind::Opacity, 1.0);
            }
            used += 1;
        }
        for i in used..MAX_X_TICKS {
            if self.x_tick_shown[i] {
                self.x_tick_shown[i] = false;
                self.x_tick_last_x[i] = f32::NAN;
                window.set_motion_scalar(self.x_ticks[i].node(), PropertyKind::Opacity, 0.0);
            }
        }
    }

    fn set_left_axis_visible(&mut self, window: &mut Window, visible: bool) {
        if self.left_axis_visible == visible {
            return;
        }
        self.left_axis_visible = visible;
        let lay = if visible {
            LayoutStyle::default()
                .column()
                .width(px(LEFT_AXIS_W_PX))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .relative()
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.left_axis_col, lay);
    }

    fn set_back_latest_visible(&mut self, window: &mut Window, visible: bool) {
        if self.back_latest_visible == visible {
            return;
        }
        self.back_latest_visible = visible;
        let lay = if visible {
            LayoutStyle::default()
                .column()
                .absolute()
                .inset_all(px(0.0))
                .justify_end()
                .padding(LogicalEdges::all(px(8.0)))
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.back_latest_wrap, lay);
    }

    fn set_dist_kpi_visible(&mut self, window: &mut Window, visible: bool) {
        if self.dist_kpi_visible == visible {
            return;
        }
        self.dist_kpi_visible = visible;
        let lay = if visible {
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(8.0), px(8.0))
                .height(px(22.0))
                .max_size(px(360.0), px(22.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.dist_kpi_wrap, lay);
    }
}

fn legend_row_h(surface_id: ChartSurfaceId, compact: bool, theme: &Theme) -> LogicalPx {
    if surface_id == ChartSurfaceId::Main && compact {
        px(COMPACT_LEGEND_ROW_H_PX)
    } else {
        theme.chrome.pane_toolbar
    }
}

fn legend_chip_h(surface_id: ChartSurfaceId, compact: bool) -> LogicalPx {
    if surface_id == ChartSurfaceId::Main && compact {
        px(COMPACT_LEGEND_CHIP_H_PX)
    } else {
        ControlSize::Xs.height()
    }
}

fn legend_chip_layout(chip_h: LogicalPx) -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .height(chip_h)
        .padding(LogicalEdges::xy(px(6.0), px(0.0)))
        .align_center()
        .gap(px(4.0), px(0.0))
        .flex_shrink(0.0)
}

fn legend_bar_total_h(surface_id: ChartSurfaceId, compact: bool, theme: &Theme) -> f32 {
    legend_row_h(surface_id, compact, theme).0 + 1.0
}

fn legend_bar_layout(surface_id: ChartSurfaceId, compact: bool, theme: &Theme) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(legend_bar_total_h(surface_id, compact, theme)))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn legend_scroll_layout(surface_id: ChartSurfaceId, compact: bool, theme: &Theme) -> LayoutStyle {
    let sp = theme.spacing;
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(legend_row_h(surface_id, compact, theme))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(sp.xs, px(0.0)))
        .align_center()
        .gap(sp.xs, px(0.0))
        .overflow_scroll()
}

fn right_axis_divider_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width(px(1.0))
        .height_percent(1.0)
        .flex_shrink(0.0)
}

fn right_axis_col_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width(px(RIGHT_AXIS_W_PX))
        .height_percent(1.0)
        .flex_shrink(0.0)
        .relative()
        .overflow_hidden()
}

fn x_axis_divider_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width_percent(1.0)
        .height(px(1.0))
        .flex_shrink(0.0)
}

fn x_bar_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(X_AXIS_H_PX))
        .flex_shrink(0.0)
        .overflow_hidden()
}

fn wire_plot_events(
    ui: &mut UiContext<'_>,
    plot_host: NodeId,
    surface_id: ChartSurfaceId,
    ruler_mode: Rc<Cell<bool>>,
    overlay_active: Rc<Cell<bool>>,
    drag_mode: Rc<Cell<u8>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let a_lay = Rc::clone(actions);
    let d_lay = dispatcher.clone();
    ui.window.on_layout_change(plot_host, move |_, _| {
        push_action(&a_lay, &d_lay, ViewAction::PlotResized(surface_id));
    });

    let last_x = Rc::new(Cell::new(0.0f32));
    let last_down_s = Rc::new(Cell::new(-10.0f64));
    let last_down_pos = Rc::new(Cell::new((0.0f32, 0.0f32)));

    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    ui.window
        .on_event(plot_host, EventPhase::Target, move |ev, win| {
            if overlay_active.get() {
                drag_mode.set(0);
                return Propagation::Continue;
            }
            let rect = win.node_screen_rect(plot_host);
            match ev.event {
                RoutedEvent::Scroll {
                    position, delta_y, ..
                } if delta_y.is_finite() && delta_y != 0.0 => {
                    let norm_x = if rect.size.width.0.is_finite() && rect.size.width.0 > 1.0 {
                        f64::from((position.x.0 - rect.origin.x.0) / rect.size.width.0)
                    } else {
                        0.5
                    };
                    push_action(
                        &a,
                        &d,
                        ViewAction::ChartWheelZoom {
                            surface: surface_id,
                            norm_x,
                            delta_y: f64::from(delta_y),
                        },
                    );
                    Propagation::Stop
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    modifiers,
                    ..
                } => {
                    let lx = position.x.0 - rect.origin.x.0;
                    let ly = position.y.0 - rect.origin.y.0;
                    let now_s = win.clock_s();
                    let prev_s = last_down_s.replace(now_s);
                    let (px0, py0) = last_down_pos.replace((lx, ly));
                    if now_s - prev_s <= DOUBLE_CLICK_S
                        && (lx - px0).abs() <= 6.0
                        && (ly - py0).abs() <= 6.0
                    {
                        last_down_s.set(-10.0);
                        drag_mode.set(0);
                        push_action(&a, &d, ViewAction::ResetZoom(Some(surface_id)));
                        return Propagation::Stop;
                    }
                    win.focus_node(plot_host, false);
                    win.capture_pointer(plot_host);
                    if modifiers.contains(Modifiers::SHIFT) || ruler_mode.get() {
                        drag_mode.set(2);
                        push_action(
                            &a,
                            &d,
                            ViewAction::ChartRulerStart {
                                surface: surface_id,
                                x: lx,
                                y: ly,
                            },
                        );
                    } else {
                        drag_mode.set(1);
                        last_x.set(position.x.0);
                    }
                    Propagation::Stop
                }
                RoutedEvent::PointerMove { position, .. } => {
                    let lx = position.x.0 - rect.origin.x.0;
                    let ly = position.y.0 - rect.origin.y.0;
                    match drag_mode.get() {
                        1 => {
                            let dx = f64::from(position.x.0 - last_x.replace(position.x.0));
                            if dx.abs() > 0.01 {
                                push_action(
                                    &a,
                                    &d,
                                    ViewAction::ChartDragPan {
                                        surface: surface_id,
                                        dx_px: dx,
                                    },
                                );
                            }
                            Propagation::Stop
                        }
                        2 => {
                            push_action(
                                &a,
                                &d,
                                ViewAction::ChartRulerUpdate {
                                    surface: surface_id,
                                    x: lx,
                                    y: ly,
                                },
                            );
                            Propagation::Stop
                        }
                        _ => {
                            push_action(
                                &a,
                                &d,
                                ViewAction::ChartHoverMove {
                                    surface: surface_id,
                                    x: lx,
                                    y: ly,
                                },
                            );
                            Propagation::Continue
                        }
                    }
                }
                RoutedEvent::PointerEnter { position, .. } => {
                    if drag_mode.get() == 0 {
                        let lx = position.x.0 - rect.origin.x.0;
                        let ly = position.y.0 - rect.origin.y.0;
                        push_action(
                            &a,
                            &d,
                            ViewAction::ChartHoverMove {
                                surface: surface_id,
                                x: lx,
                                y: ly,
                            },
                        );
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    let mode = drag_mode.replace(0);
                    if mode != 0 {
                        win.release_pointer(plot_host);
                        if mode == 2 {
                            push_action(&a, &d, ViewAction::ChartRulerFinish(surface_id));
                        }
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerCancel => {
                    let mode = drag_mode.replace(0);
                    if mode != 0 {
                        win.release_pointer(plot_host);
                        if mode == 2 {
                            push_action(&a, &d, ViewAction::ChartRulerFinish(surface_id));
                        }
                    }
                    Propagation::Continue
                }
                RoutedEvent::PointerLeave => {
                    if drag_mode.get() == 0 {
                        push_action(&a, &d, ViewAction::ChartHoverLeave(surface_id));
                    }
                    Propagation::Continue
                }
                RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } => {
                    push_action(&a, &d, ViewAction::ChartEscape(surface_id));
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
}

fn wire_xaxis_events(
    ui: &mut UiContext<'_>,
    x_axis_row: NodeId,
    surface_id: ChartSurfaceId,
    overlay_active: Rc<Cell<bool>>,
    dragging: Rc<Cell<bool>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    let start_x = Rc::new(Cell::new(0.0f32));
    let anchor_norm = Rc::new(Cell::new(0.5f64));
    let last_down_s = Rc::new(Cell::new(-10.0f64));
    let a = Rc::clone(actions);
    let d = dispatcher.clone();

    ui.window
        .on_event(x_axis_row, EventPhase::Target, move |ev, win| {
            if overlay_active.get() {
                dragging.set(false);
                return Propagation::Continue;
            }
            let rect = win.node_screen_rect(x_axis_row);
            match ev.event {
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let now_s = win.clock_s();
                    let prev_s = last_down_s.replace(now_s);
                    if now_s - prev_s <= DOUBLE_CLICK_S {
                        last_down_s.set(-10.0);
                        dragging.set(false);
                        push_action(&a, &d, ViewAction::ResetZoom(Some(surface_id)));
                        return Propagation::Stop;
                    }
                    let norm = if rect.size.width.0.is_finite() && rect.size.width.0 > 1.0 {
                        f64::from((position.x.0 - rect.origin.x.0) / rect.size.width.0)
                    } else {
                        0.5
                    };
                    dragging.set(true);
                    start_x.set(position.x.0);
                    anchor_norm.set(norm);
                    win.capture_pointer(x_axis_row);
                    push_action(&a, &d, ViewAction::ChartXAxisStretchStart(surface_id));
                    Propagation::Stop
                }
                RoutedEvent::PointerMove { position, .. } if dragging.get() => {
                    let total_dx = f64::from(position.x.0 - start_x.get());
                    push_action(
                        &a,
                        &d,
                        ViewAction::ChartXAxisStretchMove {
                            surface: surface_id,
                            total_dx_px: total_dx,
                            norm_x: anchor_norm.get(),
                        },
                    );
                    Propagation::Stop
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } if dragging.get() => {
                    dragging.set(false);
                    win.release_pointer(x_axis_row);
                    push_action(&a, &d, ViewAction::ChartXAxisStretchEnd(surface_id));
                    Propagation::Stop
                }
                RoutedEvent::PointerCancel if dragging.get() => {
                    dragging.set(false);
                    win.release_pointer(x_axis_row);
                    push_action(&a, &d, ViewAction::ChartXAxisStretchEnd(surface_id));
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            }
        });
}

fn mount_chart_hover_card(ui: &mut UiContext<'_>) -> ChartHoverCardState {
    let theme = ui.theme.clone();
    let p = theme.palette;
    let sp = theme.spacing;
    let time_ts = axis_tick_ts(&theme, p.text_muted, TextAlign::Start);
    let lbl_ts = legend_label_ts(&theme, p.text_secondary);
    let val_ts = legend_val_ts(&theme, p.text_primary);
    let mut time_slot = None;
    let mut rows = Vec::with_capacity(MAX_VISIBLE_SERIES);
    let mut ruler_pair = None;

    let handle = HoverCard::new()
        .side(PopupSide::Right)
        .align(PopupAlign::Start)
        .offset(10.0)
        .margin(8.0)
        .width(px(HOVER_CARD_W_PX))
        .padding(LogicalEdges::xy(sp.sm, sp.xs))
        .mount_persistent(ui, |ctx, root| {
            let tn = ctx.mount_text_styled(
                root,
                SmolStr::new_static(""),
                time_ts.clone(),
                LayoutStyle::default().width_percent(1.0).height(px(16.0)),
            );
            ctx.window.set_pointer_transparent(tn, true);
            time_slot = Some(RetainedTextHandle::adopt(
                tn,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                time_ts.clone(),
            ));

            for _ in 0..MAX_VISIBLE_SERIES {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(row, true);
                let left = ctx.mount_box(
                    row,
                    LayoutStyle::default()
                        .row()
                        .align_center()
                        .gap(px(4.0), px(0.0))
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                ctx.window.set_pointer_transparent(left, true);
                let dot = ctx.mount_box(
                    left,
                    LayoutStyle::default()
                        .size(px(6.0), px(6.0))
                        .flex_shrink(0.0),
                    VisualStyle::default()
                        .with_background(p.accent)
                        .with_radius(theme.radius.pill),
                );
                ctx.window.set_pointer_transparent(dot, true);
                let ln = ctx.mount_text_styled(
                    left,
                    SmolStr::new_static(""),
                    lbl_ts.clone(),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                ctx.window.set_pointer_transparent(ln, true);
                let vn = ctx.mount_text_styled(
                    row,
                    SmolStr::new_static(""),
                    val_ts.clone(),
                    LayoutStyle::default().width(px(50.0)).flex_shrink(0.0),
                );
                ctx.window.set_pointer_transparent(vn, true);
                rows.push(HoverCardRowSlot {
                    row,
                    dot,
                    label: RetainedTextHandle::adopt(
                        ln,
                        RetainedTextMode::FixedBox,
                        TextRole::CompactLabel,
                        SmolStr::new_static(""),
                        lbl_ts.clone(),
                    ),
                    value: RetainedTextHandle::adopt(
                        vn,
                        RetainedTextMode::FixedBox,
                        TextRole::NumericCompact,
                        SmolStr::new_static(""),
                        val_ts.clone(),
                    ),
                    shown: false,
                    last_dot_col: None,
                });
            }

            let ruler_row = ctx.mount_box(
                root,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(ruler_row, true);
            let rn = ctx.mount_text_styled(
                ruler_row,
                SmolStr::new_static(""),
                time_ts.clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            ctx.window.set_pointer_transparent(rn, true);
            ruler_pair = Some((
                ruler_row,
                RetainedTextHandle::adopt(
                    rn,
                    RetainedTextMode::FixedBox,
                    TextRole::NumericCompact,
                    SmolStr::new_static(""),
                    time_ts.clone(),
                ),
            ));
        });

    let (ruler_row, ruler_text) = ruler_pair.expect("ruler row");
    ChartHoverCardState {
        handle,
        time_text: time_slot.expect("time slot"),
        rows,
        ruler_row,
        ruler_text,
        ruler_shown: false,
    }
}

fn mount_gpu_quad(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    vis: VisualStyle,
    layer: LocalLayer,
) -> NodeId {
    let n = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        vis,
    );
    ui.set_local_layer(n, layer);
    ui.window.set_pointer_transparent(n, true);
    ui.set_a11y_hidden(n, true);
    ui.window.set_motion_rect(n, [0.0; 4]);
    ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
    n
}

fn snap_px(v: f32, dpr: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * dpr).round() / dpr
}

fn snap_clamped(v: f32, hi: f32, dpr: f32) -> f32 {
    let safe_hi = if hi.is_finite() && hi > 0.0 { hi } else { 0.0 };
    snap_px(clamp_f32(v, 0.0, safe_hi), dpr)
}

fn axis_tick_ts(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn legend_label_ts(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn legend_val_ts(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}
