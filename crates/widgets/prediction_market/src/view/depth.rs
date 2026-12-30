use std::{cell::Cell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    context::UiContext,
    controls::{
        button::{Button, ButtonTone},
        feedback::BrandLoader,
        icon::IconName,
        plot::frame::{PlotFrame, PlotFrameConfig, PlotFrameHandle},
        surface::{EmptyState, Separator},
        text::{RetainedTextHandle, RetainedTextMode},
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, clamp_f32, clamp_f64, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use super::book::BookOverlayState;
use crate::{
    config::OddsUnit,
    math::{format_compact_usd, format_odds},
    scene::{DepthScene, PredictionSceneScratch, build_depth_scene},
    store::GroupedBookSnapshot,
    view::actions::{ActionSink, ViewAction, push_action},
    viewport::compute_safe_plot_rect,
};

const MAX_DEPTH_Y_TICKS: usize = 6;
const MAX_DEPTH_X_TICKS: usize = 6;
const DEPTH_Y_AXIS_W_PX: f32 = 52.0;
const DEPTH_X_AXIS_H_PX: f32 = 20.0;
const DEPTH_X_TICK_W_PX: f32 = 54.0;
const DEPTH_Y_TICK_H_PX: f32 = 14.0;
const DEPTH_HOVER_PILL_W_PX: f32 = 132.0;
const DEPTH_HOVER_PILL_H_PX: f32 = 20.0;

pub struct DepthView {
    root: NodeId,
    kpi_bar_root: NodeId,
    y_axis_col: NodeId,
    x_axis_row: NodeId,
    bid_2pp_label: RetainedTextHandle,
    bid_2pp_val: RetainedTextHandle,
    ask_2pp_label: RetainedTextHandle,
    ask_2pp_val: RetainedTextHandle,
    plot_frame: PlotFrameHandle,
    empty_slot: NodeId,
    rendered_overlay: Option<BookOverlayState>,
    chrome_shown: bool,
    y_tick_slots: [RetainedTextHandle; MAX_DEPTH_Y_TICKS],
    y_tick_shown: [bool; MAX_DEPTH_Y_TICKS],
    x_tick_slots: [RetainedTextHandle; MAX_DEPTH_X_TICKS],
    x_tick_shown: [bool; MAX_DEPTH_X_TICKS],
    hover_line: NodeId,
    hover_pill: NodeId,
    hover_pill_text: RetainedTextHandle,
    hover_shown: bool,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_book_version: u64,
    last_plot_w: f32,
    last_plot_h: f32,
    last_unit: OddsUnit,
    min_px: f64,
    max_px: f64,
}

impl DepthView {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let ch = theme.chrome;
        let kpi_bar_root = ui.mount_box(
            root,
            depth_kpi_bar_layout(false, ch.pane_toolbar.0),
            VisualStyle::default(),
        );
        let kpi_row = ui.mount_box(
            kpi_bar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        Separator::horizontal().mount(ui, kpi_bar_root);

        let left_chip = ui.mount_box(
            kpi_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let lbl_ts = depth_label_style(&theme, p.text_muted, TextAlign::Start);
        let bid_lbl_txt = lang.text("widget.prediction_market.depth.bid_2pp");
        let bid_lbl_node = ui.mount_text_styled(
            left_chip,
            bid_lbl_txt.clone(),
            lbl_ts.clone(),
            LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
        );
        let bid_val_ts = depth_value_style(&theme, p.market_up, TextAlign::Start);
        let bid_val_node = ui.mount_text_styled(
            left_chip,
            SmolStr::new_static("--"),
            bid_val_ts.clone(),
            LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
        );

        let right_chip = ui.mount_box(
            kpi_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let ask_lbl_txt = lang.text("widget.prediction_market.depth.ask_2pp");
        let ask_lbl_node = ui.mount_text_styled(
            right_chip,
            ask_lbl_txt.clone(),
            depth_label_style(&theme, p.text_muted, TextAlign::End),
            LayoutStyle::default().width(px(58.0)).flex_shrink(0.0),
        );
        let ask_val_ts = depth_value_style(&theme, p.market_down, TextAlign::End);
        let ask_val_node = ui.mount_text_styled(
            right_chip,
            SmolStr::new_static("--"),
            ask_val_ts.clone(),
            LayoutStyle::default().width(px(64.0)).flex_shrink(0.0),
        );

        let body_row = ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let plot_frame = PlotFrame::mount(
            ui,
            body_row,
            PlotFrameConfig::new(lang.text("widget.prediction_market.tab_depth"))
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
        ui.set_cursor(plot_host, Cursor::Default);
        ui.set_focusable(plot_host, FocusPolicy::None);

        let hover_line = ui.mount_box(
            plot_host,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(1.0))
                .height_percent(1.0),
            VisualStyle::default().with_background(p.text_muted.with_opacity(0.55)),
        );
        ui.set_local_layer(hover_line, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_line, true);
        ui.window
            .set_motion_scalar(hover_line, PropertyKind::Opacity, 0.0);

        let pill_vis = VisualStyle::default()
            .with_background(blend_over(p.glass_floating, p.window_backdrop))
            .with_radius(theme.radius.base);
        let hover_pill = ui.mount_box(
            plot_host,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width(px(DEPTH_HOVER_PILL_W_PX))
                .height(px(DEPTH_HOVER_PILL_H_PX))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .overflow_hidden(),
            pill_vis,
        );
        ui.set_local_layer(hover_pill, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(hover_pill, true);
        ui.window
            .set_motion_scalar(hover_pill, PropertyKind::Opacity, 0.0);
        let pill_ts = depth_value_style(&theme, p.text_primary, TextAlign::Center);
        let hover_pill_text_node = ui.mount_text_styled(
            hover_pill,
            SmolStr::new_static(""),
            pill_ts.clone(),
            LayoutStyle::default().width_percent(1.0),
        );
        ui.window
            .set_pointer_transparent(hover_pill_text_node, true);

        let empty_slot = ui.mount_box(
            plot_host,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        ui.set_cursor(empty_slot, Cursor::Default);
        ui.set_local_layer(empty_slot, LocalLayer::Hud);

        let y_axis_col = ui.mount_box(body_row, depth_y_axis_layout(false), VisualStyle::default());
        let y_tick_ts = depth_value_style(&theme, p.text_muted, TextAlign::Start);
        let y_tick_slots = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                y_axis_col,
                SmolStr::new_static(""),
                y_tick_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(4.0), px(0.0))
                    .width(px(DEPTH_Y_AXIS_W_PX - 6.0))
                    .height(px(DEPTH_Y_TICK_H_PX)),
            );
            ui.window.set_pointer_transparent(n, true);
            ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                y_tick_ts.clone(),
            )
        });

        let x_axis_row = ui.mount_box(root, depth_x_axis_layout(false), VisualStyle::default());
        let x_tick_ts = depth_value_style(&theme, p.text_muted, TextAlign::Center);
        let x_tick_slots = std::array::from_fn(|_| {
            let n = ui.mount_text_styled(
                x_axis_row,
                SmolStr::new_static(""),
                x_tick_ts.clone(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(2.0))
                    .width(px(DEPTH_X_TICK_W_PX))
                    .height(px(DEPTH_Y_TICK_H_PX)),
            );
            ui.window.set_pointer_transparent(n, true);
            ui.window.set_motion_scalar(n, PropertyKind::Opacity, 0.0);
            RetainedTextHandle::adopt(
                n,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                x_tick_ts.clone(),
            )
        });

        let prev_size = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let a_lay = Rc::clone(&actions);
        let d_lay = dispatcher.clone();
        ui.window.on_layout_change(plot_host, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                let (pw, ph) = prev_size.get();
                if (w - pw).abs() > 0.5 || (h - ph).abs() > 0.5 {
                    prev_size.set((w, h));
                    push_action(&a_lay, &d_lay, ViewAction::DepthPlotResized);
                }
            }
        });

        let a_ev = Rc::clone(&actions);
        let d_ev = dispatcher.clone();
        ui.window
            .on_event(plot_host, EventPhase::Target, move |ev, win| {
                match ev.event {
                    RoutedEvent::PointerMove { position, .. }
                    | RoutedEvent::PointerEnter { position, .. } => {
                        let r = win.node_screen_rect(plot_host);
                        push_action(
                            &a_ev,
                            &d_ev,
                            ViewAction::DepthHoverMove {
                                x: position.x.0 - r.origin.x.0,
                                y: position.y.0 - r.origin.y.0,
                            },
                        );
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(&a_ev, &d_ev, ViewAction::DepthHoverLeave);
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        Self {
            root,
            kpi_bar_root,
            y_axis_col,
            x_axis_row,
            bid_2pp_label: RetainedTextHandle::adopt(
                bid_lbl_node,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                bid_lbl_txt,
                lbl_ts,
            ),
            bid_2pp_val: RetainedTextHandle::adopt(
                bid_val_node,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static("--"),
                bid_val_ts,
            ),
            ask_2pp_label: RetainedTextHandle::adopt(
                ask_lbl_node,
                RetainedTextMode::FixedBox,
                TextRole::Meta,
                ask_lbl_txt,
                depth_label_style(&theme, p.text_muted, TextAlign::End),
            ),
            ask_2pp_val: RetainedTextHandle::adopt(
                ask_val_node,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static("--"),
                ask_val_ts,
            ),
            plot_frame,
            empty_slot,
            rendered_overlay: None,
            chrome_shown: false,
            y_tick_slots,
            y_tick_shown: [false; MAX_DEPTH_Y_TICKS],
            x_tick_slots,
            x_tick_shown: [false; MAX_DEPTH_X_TICKS],
            hover_line,
            hover_pill,
            hover_pill_text: RetainedTextHandle::adopt(
                hover_pill_text_node,
                RetainedTextMode::FixedBox,
                TextRole::NumericCompact,
                SmolStr::new_static(""),
                pill_ts,
            ),
            hover_shown: false,
            actions,
            dispatcher,
            last_book_version: u64::MAX,
            last_plot_w: 0.0,
            last_plot_h: 0.0,
            last_unit: OddsUnit::Percent,
            min_px: 0.0,
            max_px: 1.0,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn kpi_bar_root(&self) -> NodeId {
        self.kpi_bar_root
    }

    pub const fn y_axis_col(&self) -> NodeId {
        self.y_axis_col
    }

    pub const fn x_axis_row(&self) -> NodeId {
        self.x_axis_row
    }

    pub fn rect_changed(&self, window: &Window) -> bool {
        let (pw, ph) = window
            .node_geometry(self.plot_frame.plot_host())
            .map_or((0.0, 0.0), |g| {
                (
                    g.local_rect.size.width.0.max(0.0),
                    g.local_rect.size.height.0.max(0.0),
                )
            });
        (pw - self.last_plot_w).abs() > 0.5 || (ph - self.last_plot_h).abs() > 0.5
    }

    pub const fn chart_node(&self) -> NodeId {
        self.plot_frame.base_canvas_node()
    }

    pub const fn plot_host(&self) -> NodeId {
        self.plot_frame.plot_host()
    }

    pub fn apply_theme_or_locale(&mut self, ui: &mut UiContext<'_>, lang: &LanguageState) {
        let theme = ui.theme.clone();
        let p = theme.palette;
        self.plot_frame.sync_theme(ui.window, &theme);
        self.bid_2pp_label.invalidate_style();
        self.bid_2pp_val.invalidate_style();
        self.ask_2pp_label.invalidate_style();
        self.ask_2pp_val.invalidate_style();
        self.hover_pill_text.invalidate_style();
        self.bid_2pp_label.set_text_content(
            ui.window,
            TextContent::styled(
                lang.text("widget.prediction_market.depth.bid_2pp"),
                depth_label_style(&theme, p.text_muted, TextAlign::Start),
            ),
        );
        self.ask_2pp_label.set_text_content(
            ui.window,
            TextContent::styled(
                lang.text("widget.prediction_market.depth.ask_2pp"),
                depth_label_style(&theme, p.text_muted, TextAlign::End),
            ),
        );
        let _ = ui.window.set_visual_style(
            self.hover_line,
            VisualStyle::default().with_background(p.text_muted.with_opacity(0.55)),
        );
        let _ = ui.window.set_visual_style(
            self.hover_pill,
            VisualStyle::default()
                .with_background(blend_over(p.glass_floating, p.window_backdrop))
                .with_radius(theme.radius.base),
        );
        if let Some(cur_ov) = self.rendered_overlay.take() {
            self.set_overlay_state(ui, lang, cur_ov);
        }
        self.last_book_version = u64::MAX;
    }

    pub fn set_overlay_state(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        state: BookOverlayState,
    ) {
        if self.rendered_overlay.as_ref() == Some(&state) {
            return;
        }
        let theme = ui.theme.clone();
        self.rendered_overlay = Some(state.clone());
        let is_ready = matches!(state, BookOverlayState::Ready);
        self.set_chrome_visible(ui.window, &theme, is_ready);
        ui.clear_children(self.empty_slot);
        match state {
            BookOverlayState::Ready => {
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
                self.last_book_version = u64::MAX;
            }
            BookOverlayState::Loading => {
                self.clear_plot_for_overlay(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, depth_overlay_slot_layout());
                BrandLoader::new(px(24.0)).mount(ui, self.empty_slot);
            }
            BookOverlayState::Empty => {
                self.clear_plot_for_overlay(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, depth_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.depth.empty_levels"))
                    .icon(Some(IconName::ChartLine))
                    .mount(ui, self.empty_slot);
            }
            BookOverlayState::NoOrderBook => {
                self.clear_plot_for_overlay(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, depth_overlay_slot_layout());
                EmptyState::new(lang.text("widget.prediction_market.depth.empty"))
                    .icon(Some(IconName::ChartLine))
                    .mount(ui, self.empty_slot);
            }
            BookOverlayState::Error(err) => {
                self.clear_plot_for_overlay(ui.window);
                let _ = ui
                    .window
                    .set_layout_style(self.empty_slot, depth_overlay_slot_layout());
                let mut empty =
                    EmptyState::new(lang.text("widget.prediction_market.depth.load_failed"))
                        .icon(Some(IconName::AlertTriangle));
                if !err.is_empty() {
                    empty = empty.description(err);
                }
                let box_n = empty.mount(ui, self.empty_slot);
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                Button::new(lang.text("common.retry"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Xs)
                    .mount_with(ui, box_n, move || {
                        push_action(&a, &d, ViewAction::BookRetry);
                    });
            }
        }
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        self.clear_hover(window);
        if matches!(self.rendered_overlay, Some(BookOverlayState::Loading)) {
            self.rendered_overlay = None;
            window.clear_children(self.empty_slot);
            let _ = window.set_layout_style(self.empty_slot, LayoutStyle::default().display_none());
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        book: &GroupedBookSnapshot,
        unit: OddsUnit,
        scratch: &mut PredictionSceneScratch,
    ) {
        if self.rendered_overlay != Some(BookOverlayState::Ready) {
            return;
        }
        let (pw, ph) = window
            .node_geometry(self.plot_frame.plot_host())
            .map_or((0.0, 0.0), |g| {
                (
                    g.local_rect.size.width.0.max(0.0),
                    g.local_rect.size.height.0.max(0.0),
                )
            });

        let bid_2pp = if book.is_empty {
            SmolStr::new_static("--")
        } else {
            format_compact_usd(book.slippage.bid_depth_2pp_usd)
        };
        let ask_2pp = if book.is_empty {
            SmolStr::new_static("--")
        } else {
            format_compact_usd(book.slippage.ask_depth_2pp_usd)
        };
        self.bid_2pp_val.set_text_content(
            window,
            TextContent::styled(
                bid_2pp,
                depth_value_style(theme, theme.palette.market_up, TextAlign::Start),
            ),
        );
        self.ask_2pp_val.set_text_content(
            window,
            TextContent::styled(
                ask_2pp,
                depth_value_style(theme, theme.palette.market_down, TextAlign::End),
            ),
        );

        if !(pw.is_finite() && pw > 4.0 && ph.is_finite() && ph > 4.0) {
            return;
        }

        let dims_changed =
            (pw - self.last_plot_w).abs() > 0.5 || (ph - self.last_plot_h).abs() > 0.5;
        if !dims_changed && self.last_book_version == book.version && self.last_unit == unit {
            return;
        }
        self.last_book_version = book.version;
        self.last_plot_w = pw;
        self.last_plot_h = ph;
        self.last_unit = unit;

        if book.is_empty {
            self.clear_plot_for_overlay(window);
            return;
        }

        let plot = compute_safe_plot_rect(pw, ph, 6.0, 6.0, 6.0, 4.0);
        let scene: DepthScene = build_depth_scene(book, plot, unit, theme, scratch);
        if scene.is_empty {
            self.clear_plot_for_overlay(window);
            return;
        }

        self.plot_frame.set_base_canvas(window, scene.content);

        let mut min_px = f64::INFINITY;
        let mut max_px = f64::NEG_INFINITY;
        for &p in book.bid_prices.iter().chain(book.ask_prices.iter()) {
            if p.is_finite() {
                min_px = min_px.min(p);
                max_px = max_px.max(p);
            }
        }
        if min_px.is_finite() && max_px.is_finite() {
            if (max_px - min_px).abs() < 0.01 {
                let mid = 0.5 * (min_px + max_px);
                self.min_px = clamp_f64(mid - 0.05, 0.0, 1.0);
                let hi_lo = (self.min_px + 0.01).min(1.0);
                self.max_px = clamp_f64(mid + 0.05, hi_lo, 1.0);
            } else {
                self.min_px = min_px;
                self.max_px = max_px;
            }
        }

        let y_ts = depth_value_style(theme, theme.palette.text_muted, TextAlign::Start);
        let max_y = (ph - DEPTH_Y_TICK_H_PX).max(0.0);
        for i in 0..MAX_DEPTH_Y_TICKS {
            if let Some(tick) = scene.y_ticks.get(i) {
                let ty = clamp_f32(tick.y - DEPTH_Y_TICK_H_PX * 0.5, 0.0, max_y).round();
                self.y_tick_slots[i].set_text_content(
                    window,
                    TextContent::styled(tick.label.clone(), y_ts.clone()),
                );
                window.set_motion_scalar(self.y_tick_slots[i].node(), PropertyKind::TranslateY, ty);
                if !self.y_tick_shown[i] {
                    self.y_tick_shown[i] = true;
                    window.set_motion_scalar(
                        self.y_tick_slots[i].node(),
                        PropertyKind::Opacity,
                        1.0,
                    );
                }
            } else if self.y_tick_shown[i] {
                self.y_tick_shown[i] = false;
                window.set_motion_scalar(self.y_tick_slots[i].node(), PropertyKind::Opacity, 0.0);
            }
        }

        let x_ts = depth_value_style(theme, theme.palette.text_muted, TextAlign::Center);
        let max_x = (pw - DEPTH_X_TICK_W_PX).max(0.0);
        let mut last_right = f32::NEG_INFINITY;
        let mut used = 0usize;
        for tick in &scene.x_ticks {
            if used >= MAX_DEPTH_X_TICKS {
                break;
            }
            let tx = clamp_f32(tick.x - DEPTH_X_TICK_W_PX * 0.5, 0.0, max_x).round();
            if tx < last_right + 4.0 {
                continue;
            }
            last_right = tx + DEPTH_X_TICK_W_PX;
            self.x_tick_slots[used].set_text_content(
                window,
                TextContent::styled(tick.label.clone(), x_ts.clone()),
            );
            window.set_motion_scalar(self.x_tick_slots[used].node(), PropertyKind::TranslateX, tx);
            if !self.x_tick_shown[used] {
                self.x_tick_shown[used] = true;
                window.set_motion_scalar(
                    self.x_tick_slots[used].node(),
                    PropertyKind::Opacity,
                    1.0,
                );
            }
            used += 1;
        }
        for i in used..MAX_DEPTH_X_TICKS {
            if self.x_tick_shown[i] {
                self.x_tick_shown[i] = false;
                window.set_motion_scalar(self.x_tick_slots[i].node(), PropertyKind::Opacity, 0.0);
            }
        }
    }

    pub fn sync_hover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        book: &GroupedBookSnapshot,
        unit: OddsUnit,
        cursor_x: f32,
        cursor_y: f32,
    ) {
        if self.rendered_overlay != Some(BookOverlayState::Ready)
            || book.is_empty
            || !(self.last_plot_w.is_finite()
                && self.last_plot_w > 4.0
                && self.last_plot_h.is_finite()
                && self.last_plot_h > 4.0)
        {
            self.clear_hover(window);
            return;
        }
        let cx = clamp_f32(cursor_x, 0.0, self.last_plot_w);
        let norm = clamp_f64(f64::from(cx / self.last_plot_w), 0.0, 1.0);
        let px_val = self.min_px + norm * (self.max_px - self.min_px);
        let depth_usd = lookup_cumulative_depth(book, px_val);
        let label = format_smolstr!(
            "{} · {}",
            format_odds(px_val, unit),
            format_compact_usd(depth_usd)
        );
        self.hover_pill_text.set_text_content(
            window,
            TextContent::styled(
                label,
                depth_value_style(theme, theme.palette.text_primary, TextAlign::Center),
            ),
        );

        let pill_x = clamp_f32(
            cx - DEPTH_HOVER_PILL_W_PX * 0.5,
            2.0,
            (self.last_plot_w - DEPTH_HOVER_PILL_W_PX - 2.0).max(2.0),
        );
        let pill_y = clamp_f32(
            cursor_y - DEPTH_HOVER_PILL_H_PX - 6.0,
            4.0,
            (self.last_plot_h - DEPTH_HOVER_PILL_H_PX - 4.0).max(4.0),
        );
        window.set_motion_scalar(self.hover_line, PropertyKind::TranslateX, cx.round());
        window.set_motion_scalar(self.hover_pill, PropertyKind::TranslateX, pill_x.round());
        window.set_motion_scalar(self.hover_pill, PropertyKind::TranslateY, pill_y.round());
        if !self.hover_shown {
            self.hover_shown = true;
            window.set_motion_scalar(self.hover_line, PropertyKind::Opacity, 1.0);
            window.set_motion_scalar(self.hover_pill, PropertyKind::Opacity, 1.0);
        }
    }

    pub fn clear_hover(&mut self, window: &mut Window) {
        if self.hover_shown {
            self.hover_shown = false;
            window.set_motion_scalar(self.hover_line, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.hover_pill, PropertyKind::Opacity, 0.0);
        }
    }

    fn clear_plot_for_overlay(&mut self, window: &mut Window) {
        self.plot_frame.clear_base_canvas(window);
        self.hide_ticks(window);
        self.clear_hover(window);
    }

    fn set_chrome_visible(&mut self, window: &mut Window, theme: &Theme, visible: bool) {
        if self.chrome_shown == visible {
            return;
        }
        self.chrome_shown = visible;
        let _ = window.set_layout_style(
            self.kpi_bar_root,
            depth_kpi_bar_layout(visible, theme.chrome.pane_toolbar.0),
        );
        let _ = window.set_layout_style(self.y_axis_col, depth_y_axis_layout(visible));
        let _ = window.set_layout_style(self.x_axis_row, depth_x_axis_layout(visible));
        let _ = window.merge_inherited_patch(
            self.plot_frame.plot_host(),
            ui::style::InheritedPatch {
                cursor: ui::style::InheritValue::Value(if visible {
                    Cursor::Crosshair
                } else {
                    Cursor::Default
                }),
                ..Default::default()
            },
        );
    }

    fn hide_ticks(&mut self, window: &mut Window) {
        for i in 0..MAX_DEPTH_Y_TICKS {
            if self.y_tick_shown[i] {
                self.y_tick_shown[i] = false;
                window.set_motion_scalar(self.y_tick_slots[i].node(), PropertyKind::Opacity, 0.0);
            }
        }
        for i in 0..MAX_DEPTH_X_TICKS {
            if self.x_tick_shown[i] {
                self.x_tick_shown[i] = false;
                window.set_motion_scalar(self.x_tick_slots[i].node(), PropertyKind::Opacity, 0.0);
            }
        }
    }
}

fn lookup_cumulative_depth(book: &GroupedBookSnapshot, price: f64) -> f64 {
    let mid = book.mid.unwrap_or(0.5);
    if price <= mid {
        for (&p, &cum) in book.bid_prices.iter().zip(book.bid_cum_notional.iter()) {
            if p <= price {
                return cum;
            }
        }
        book.bid_cum_notional.last().copied().unwrap_or(0.0)
    } else {
        for (&p, &cum) in book.ask_prices.iter().zip(book.ask_cum_notional.iter()) {
            if p >= price {
                return cum;
            }
        }
        book.ask_cum_notional.last().copied().unwrap_or(0.0)
    }
}

fn depth_overlay_slot_layout() -> LayoutStyle {
    LayoutStyle::default()
        .absolute()
        .inset_all(px(0.0))
        .column()
        .align_center()
        .justify_center()
}

fn depth_kpi_bar_layout(shown: bool, bar_h: f32) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(bar_h + 1.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn depth_y_axis_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .width(px(DEPTH_Y_AXIS_W_PX))
        .height_percent(1.0)
        .flex_shrink(0.0)
        .relative()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn depth_x_axis_layout(shown: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(DEPTH_X_AXIS_H_PX))
        .flex_shrink(0.0)
        .relative()
        .overflow_hidden();
    if shown { base } else { base.display_none() }
}

fn depth_label_style(theme: &Theme, color: ui::color::Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn depth_value_style(theme: &Theme, color: ui::color::Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}
