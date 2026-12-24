use std::{cell::RefCell, rc::Rc};

use i18n::{locale::Locale, t};
use kytrix_model::domains::CnnIndicatorKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        forms::SettingRow,
        overlay::PopoverHandle,
        pane::PaneToolbar,
        select::{Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{RadioGroup, RadioGroupHandle, RadioOption, Switch, SwitchHandle},
    },
    interaction::{PopupAlign, PopupDismissHandler, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, MarketColorScheme, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::{
    header::mount_leading_header,
    services::{LanguageState, VenueHostRequest},
};

use crate::{
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    model::{CMC_BAND_THRESHOLDS, CNN_BAND_THRESHOLDS, SentimentLevel},
    service::{PriceOverlayStatus, format_listing_key},
};

pub const WIDE_TOP_BREAKPOINT_PX: f32 = 640.0;
pub const RANGE_SELECT_BREAKPOINT_W_PX: f32 = 440.0;

#[derive(Clone, Debug)]
pub enum ViewAction {
    SelectMarket(SentimentMarket),
    SelectUsView(UsStocksViewMode),
    SelectRange(SentimentRangePreset),
    SelectCnnIndicator(CnnIndicatorKind),
    ToggleZoneBands,
    ToggleMa7,
    ToggleMa30,
    ToggleCrossMarket,
    TogglePriceOverlay,
    SetPriceLogScale(bool),
    OpenOverlayPicker,
    ResetOverlaySymbol,
    RequestOverlayVenueAction(VenueHostRequest),
    ToggleLayersPopover,
    LayersPopoverDismissed,
    ToggleMethodologyPopover,
    MethodologyPopoverDismissed,
    JumpToLatest,
    LocateHistoryIdx(usize),
    OverviewPlotPointerMove(LogicalPoint),
    OverviewPlotPointerLeave,
    OverviewPlotPointerDown(LogicalPoint),
    OverviewPlotPointerUp,
    OverviewPlotWheel {
        position: LogicalPoint,
        delta_y: f32,
    },
    OverviewXAxisPointerDown {
        position: LogicalPoint,
        click_count: u8,
    },
    OverviewXAxisPointerMove(LogicalPoint),
    OverviewXAxisPointerUp,
    FactorPlotPointerMove(LogicalPoint),
    FactorPlotPointerLeave,
}

pub type ActionSink = Rc<RefCell<dyn FnMut(ViewAction)>>;

pub fn emit_action(sink: &ActionSink, action: ViewAction) {
    (sink.borrow_mut())(action);
}

pub struct HeaderSlotHandle {
    pub container: NodeId,
    pub tab_bar: TabBarHandle,
    pub active_market: SentimentMarket,
    last_locale: Locale,
    last_scheme: MarketColorScheme,
    last_labels: [SmolStr; 2],
}

impl HeaderSlotHandle {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        header_leading: NodeId,
        active_market: SentimentMarket,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let container = mount_leading_header(ctx, header_leading);
        let crypto_label = lang.text("widget.fear_and_greed.tab.crypto");
        let us_label = lang.text("widget.fear_and_greed.tab.us_stocks");
        let items = vec![
            TabItem::new("crypto", crypto_label.clone()),
            TabItem::new("us_stocks", us_label.clone()),
        ];
        let sink = Rc::clone(on_action);
        let tab_bar = TabBar::new(items, active_market.index())
            .size(ControlSize::Xs)
            .flush_bottom(true)
            .mount_with(ctx, container, move |idx| {
                if let Some(market) = SentimentMarket::from_index(idx) {
                    emit_action(&sink, ViewAction::SelectMarket(market));
                }
            });

        Self {
            container,
            tab_bar,
            active_market,
            last_locale: lang.current(),
            last_scheme: ctx.theme.config.market_scheme,
            last_labels: [crypto_label, us_label],
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        active_market: SentimentMarket,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        if self.active_market != active_market || self.last_scheme != theme.config.market_scheme {
            self.active_market = active_market;
            self.last_scheme = theme.config.market_scheme;
            let _ = self
                .tab_bar
                .set_active(window, active_market.index(), theme);
        }
        let cur_locale = lang.current();
        if self.last_locale == cur_locale {
            return;
        }
        self.last_locale = cur_locale;
        let keys = [
            "widget.fear_and_greed.tab.crypto",
            "widget.fear_and_greed.tab.us_stocks",
        ];
        let tabs = self.tab_bar.tabs();
        for (idx, key) in keys.iter().enumerate() {
            let next_label = lang.text(key);
            if self.last_labels[idx] == next_label {
                continue;
            }
            if let Some(&tab) = tabs.get(idx)
                && let Some(&row) = window.children(tab).first()
                && let Some(&lbl) = window.children(row).first()
            {
                window.set_text(lbl, next_label.clone());
                window.set_a11y_label(tab, next_label.clone());
                self.last_labels[idx] = next_label;
            }
        }
    }
}

pub struct ShellToolbarHandle {
    pub root: NodeId,
    pub row: NodeId,
    pub us_view_slot: NodeId,
    pub us_view_seg: SegmentedControlHandle,
    pub range_slot: NodeId,
    pub range_seg: SegmentedControlHandle,
    pub range_select_slot: NodeId,
    pub range_select: SelectHandle,
    pub layers_slot: NodeId,
    pub layers_btn: ButtonHandle,
    pub methodology_slot: NodeId,
    pub methodology_btn: ButtonHandle,
    last_compact_toolbar: bool,
    last_market: SentimentMarket,
    last_us_view: UsStocksViewMode,
    last_us_slot_vis: bool,
    last_range_seg_vis: bool,
    last_range_select_vis: bool,
    last_layers_vis: bool,
    last_range: SentimentRangePreset,
    last_layers_active: bool,
    last_locale: Locale,
}

impl ShellToolbarHandle {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &FearAndGreedConfig,
        compact_toolbar: bool,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let sp = ctx.theme.spacing;
        let (root, row) = PaneToolbar::new().justify_between(true).mount(ctx, parent);

        let is_us = config.active_market == SentimentMarket::UsStocks;
        let is_factors = config.is_factors_view();

        let left_group = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let overview_label = lang.text(UsStocksViewMode::Overview.label_key());
        let factors_label = lang.text(UsStocksViewMode::Factors.label_key());
        let us_view_slot = ctx.mount_box(left_group, slot_layout(is_us), VisualStyle::default());
        let sink_us = Rc::clone(on_action);
        let us_options = vec![
            SegmentedOption::new("overview", overview_label),
            SegmentedOption::new("factors", factors_label),
        ];
        let us_view_seg = SegmentedControl::new(us_options, config.us_view.index())
            .size(ControlSize::Xs)
            .mount_with(ctx, us_view_slot, move |idx| {
                let mode = if idx == 1 {
                    UsStocksViewMode::Factors
                } else {
                    UsStocksViewMode::Overview
                };
                emit_action(&sink_us, ViewAction::SelectUsView(mode));
            });

        let right_group = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );

        let range_slot = ctx.mount_box(
            right_group,
            slot_layout(!is_factors && !compact_toolbar),
            VisualStyle::default(),
        );
        let sink_range = Rc::clone(on_action);
        let range_options: Vec<SegmentedOption> = SentimentRangePreset::ALL
            .iter()
            .map(|r| SegmentedOption::new(r.id(), r.localized_label(lang)))
            .collect();
        let range_seg = SegmentedControl::new(range_options, config.range_preset.index())
            .size(ControlSize::Xs)
            .tabular(true)
            .mount_with(ctx, range_slot, move |idx| {
                if let Some(&preset) = SentimentRangePreset::ALL.get(idx) {
                    emit_action(&sink_range, ViewAction::SelectRange(preset));
                }
            });

        let range_select_slot = ctx.mount_box(
            right_group,
            slot_layout(!is_factors && compact_toolbar),
            VisualStyle::default(),
        );
        let sink_range_sel = Rc::clone(on_action);
        let range_select = Select::new(
            range_select_options(lang),
            Some(config.range_preset.index()),
        )
        .size(ControlSize::Xs)
        .width(px(62.0))
        .popup_min_width(px(96.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::End)
        .mount_with(ctx, range_select_slot, move |idx| {
            if let Some(&preset) = SentimentRangePreset::ALL.get(idx) {
                emit_action(&sink_range_sel, ViewAction::SelectRange(preset));
            }
        });

        let layers_label = lang.text("widget.fear_and_greed.toolbar.layers");
        let layers_slot = ctx.mount_box(
            right_group,
            slot_layout(!is_factors),
            VisualStyle::default(),
        );
        let sink_layers = Rc::clone(on_action);
        let layers_btn = Button::icon(IconName::Sliders, layers_label.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .tooltip(layers_label)
            .mount_with(ctx, layers_slot, move || {
                emit_action(&sink_layers, ViewAction::ToggleLayersPopover);
            });

        let methodology_label = lang.text("widget.fear_and_greed.toolbar.methodology");
        let methodology_slot =
            ctx.mount_box(right_group, slot_layout(true), VisualStyle::default());
        let sink_meth = Rc::clone(on_action);
        let methodology_btn = Button::icon(IconName::Info, methodology_label.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tooltip(methodology_label)
            .mount_with(ctx, methodology_slot, move || {
                emit_action(&sink_meth, ViewAction::ToggleMethodologyPopover);
            });

        Self {
            root,
            row,
            us_view_slot,
            us_view_seg,
            range_slot,
            range_seg,
            range_select_slot,
            range_select,
            layers_slot,
            layers_btn,
            methodology_slot,
            methodology_btn,
            last_compact_toolbar: compact_toolbar,
            last_market: config.active_market,
            last_us_view: config.us_view,
            last_us_slot_vis: is_us,
            last_range_seg_vis: !is_factors && !compact_toolbar,
            last_range_select_vis: !is_factors && compact_toolbar,
            last_layers_vis: !is_factors,
            last_range: config.range_preset,
            last_layers_active: false,
            last_locale: lang.current(),
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        compact_toolbar: bool,
        layers_open: bool,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let us_view_changed = self.last_us_view != config.us_view;
        if us_view_changed {
            let _ = self
                .us_view_seg
                .set_selected(window, config.us_view.index(), theme);
            self.last_us_view = config.us_view;
        }
        if self.last_range != config.range_preset {
            let _ = self
                .range_seg
                .set_selected(window, config.range_preset.index(), theme);
            let _ =
                self.range_select
                    .set_selected(window, Some(config.range_preset.index()), theme);
            self.last_range = config.range_preset;
        }
        if self.last_layers_active != layers_open {
            let _ = self.layers_btn.set_active(window, layers_open, theme);
            self.last_layers_active = layers_open;
        }

        if self.last_compact_toolbar != compact_toolbar
            || self.last_market != config.active_market
            || us_view_changed
        {
            self.apply_visibility(window, config, compact_toolbar);
        }

        let cur_locale = lang.current();
        if self.last_locale == cur_locale {
            return;
        }
        self.last_locale = cur_locale;

        let us_labels = [
            lang.text(UsStocksViewMode::Overview.label_key()),
            lang.text(UsStocksViewMode::Factors.label_key()),
        ];
        let _ = self.us_view_seg.set_labels(window, &us_labels);

        let range_labels: [SmolStr; 4] =
            std::array::from_fn(|i| SentimentRangePreset::ALL[i].localized_label(lang));
        let _ = self.range_seg.set_labels(window, &range_labels);

        self.range_select.set_options(
            window,
            range_select_options(lang),
            Some(config.range_preset.index()),
            theme,
        );

        let layers_label = lang.text("widget.fear_and_greed.toolbar.layers");
        window.set_a11y_label(self.layers_btn.root(), layers_label.clone());
        window.set_tooltip(self.layers_btn.root(), Some(layers_label));

        let methodology_label = lang.text("widget.fear_and_greed.toolbar.methodology");
        window.set_a11y_label(self.methodology_btn.root(), methodology_label.clone());
        window.set_tooltip(self.methodology_btn.root(), Some(methodology_label));
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.us_view_seg.sync_theme(window, theme);
        self.range_seg.sync_theme(window, theme);
        self.layers_btn.sync_theme(window, theme);
        self.methodology_btn.sync_theme(window, theme);
    }

    pub const fn layers_anchor(&self) -> NodeId {
        self.layers_btn.root()
    }

    pub const fn methodology_anchor(&self) -> NodeId {
        self.methodology_btn.root()
    }

    fn apply_visibility(
        &mut self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        compact_toolbar: bool,
    ) {
        self.last_compact_toolbar = compact_toolbar;
        self.last_market = config.active_market;
        self.last_us_view = config.us_view;

        let is_us = config.active_market == SentimentMarket::UsStocks;
        let is_factors = config.is_factors_view();
        let show_range_seg = !is_factors && !compact_toolbar;
        let show_range_select = !is_factors && compact_toolbar;
        let show_layers = !is_factors;

        if self.last_us_slot_vis != is_us {
            self.last_us_slot_vis = is_us;
            set_slot_visible(window, self.us_view_slot, is_us);
        }
        if self.last_range_seg_vis != show_range_seg {
            self.last_range_seg_vis = show_range_seg;
            set_slot_visible(window, self.range_slot, show_range_seg);
        }
        if self.last_range_select_vis != show_range_select {
            self.last_range_select_vis = show_range_select;
            set_slot_visible(window, self.range_select_slot, show_range_select);
        }
        if self.last_layers_vis != show_layers {
            self.last_layers_vis = show_layers;
            set_slot_visible(window, self.layers_slot, show_layers);
        }
    }
}

fn range_select_options(lang: &LanguageState) -> Vec<SelectOption> {
    SentimentRangePreset::ALL
        .iter()
        .map(|r| SelectOption::new(r.id(), r.localized_label(lang)))
        .collect()
}

fn slot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default().row().align_center().flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn set_slot_visible(window: &mut Window, node: NodeId, visible: bool) {
    if !window.is_alive(node) {
        return;
    }
    let _ = window.set_layout_style(node, slot_layout(visible));
}

pub struct LayersPopoverUi {
    pub zone_switch: SwitchHandle,
    pub ma7_switch: SwitchHandle,
    pub ma30_switch: SwitchHandle,
    pub cross_row: NodeId,
    pub cross_switch: SwitchHandle,
    pub price_row: NodeId,
    pub price_switch: SwitchHandle,
    pub symbol_btn: ButtonHandle,
    pub auto_btn: ButtonHandle,
    pub scale_radio: RadioGroupHandle,
    pub status_row: NodeId,
    pub status_text: NodeId,
    pub venue_action_btn: ButtonHandle,
    pub pending_venue_action: Rc<RefCell<Option<VenueHostRequest>>>,
}

pub struct LayersPopoverHandle {
    pub popover: PopoverHandle,
    ui: Rc<RefCell<Option<LayersPopoverUi>>>,
}

impl LayersPopoverHandle {
    pub fn dismiss(self, window: &mut Window) -> bool {
        self.popover.dismiss(window)
    }

    pub fn with_ui<R>(&self, f: impl FnOnce(&LayersPopoverUi) -> R) -> Option<R> {
        let guard = self.ui.borrow();
        guard.as_ref().map(f)
    }

    pub fn sync(
        &self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        has_comparison: bool,
        price_status: &PriceOverlayStatus,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let mut guard = self.ui.borrow_mut();
        let Some(ui) = guard.as_mut() else {
            return;
        };

        let _ = ui
            .zone_switch
            .set_checked(window, config.show_zone_bands, theme);
        let _ = ui.ma7_switch.set_checked(window, config.show_ma7, theme);
        let _ = ui.ma30_switch.set_checked(window, config.show_ma30, theme);

        let _ =
            ui.cross_switch
                .set_checked(window, config.show_cross_market && has_comparison, theme);
        let _ = ui.cross_switch.set_disabled(window, !has_comparison, theme);
        let cross_tip =
            (!has_comparison).then(|| comparison_unavailable_tooltip(config.active_market, lang));
        window.set_tooltip(ui.cross_row, cross_tip.clone());
        window.set_tooltip(ui.cross_switch.root(), cross_tip);

        let _ = ui
            .price_switch
            .set_checked(window, config.show_price_overlay, theme);
        let _ = ui.price_switch.set_disabled(window, false, theme);

        let (sym_label, sym_tip) = symbol_button_label(config, price_status, lang);
        let _ = ui.symbol_btn.set_label(window, sym_label);
        clamp_symbol_button(window, &ui.symbol_btn, theme);
        window.set_tooltip(ui.symbol_btn.root(), sym_tip);

        let _ = ui.auto_btn.set_disabled(
            window,
            config.overlay_symbol(config.active_market).is_none(),
            theme,
        );

        let _ =
            ui.scale_radio
                .set_selected(window, Some(usize::from(config.price_log_scale)), theme);
        let _ = ui
            .scale_radio
            .set_disabled(window, !config.show_price_overlay, theme);

        sync_venue_status_row(
            window,
            VenueStatusRowRef {
                status_row: ui.status_row,
                status_text: ui.status_text,
                venue_action_btn: &mut ui.venue_action_btn,
                pending_venue_action: &ui.pending_venue_action,
            },
            price_status,
            lang,
            theme,
        );
    }
}

pub fn open_layers_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    config: &FearAndGreedConfig,
    has_comparison: bool,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> LayersPopoverHandle {
    let config = config.clone();
    let price_status = price_status.clone();
    let lang = lang.clone();
    let sink = Rc::clone(on_action);
    let dismiss_sink = Rc::clone(on_action);
    let on_dismiss: PopupDismissHandler = Box::new(move |_, _| {
        emit_action(&dismiss_sink, ViewAction::LayersPopoverDismissed);
    });
    let ui_slot: Rc<RefCell<Option<LayersPopoverUi>>> = Rc::new(RefCell::new(None));
    let ui_slot_build = Rc::clone(&ui_slot);

    let popover = ui::controls::overlay::Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(292.0))
        .a11y_label(lang.text("widget.fear_and_greed.toolbar.layers"))
        .open_anchored(
            ctx,
            anchor,
            move |c, panel| {
                let ui = build_layers_popover_content(
                    c,
                    panel,
                    &config,
                    has_comparison,
                    &price_status,
                    &lang,
                    &sink,
                );
                *ui_slot_build.borrow_mut() = Some(ui);
            },
            Some(on_dismiss),
        );

    LayersPopoverHandle {
        popover,
        ui: ui_slot,
    }
}

fn comparison_unavailable_tooltip(market: SentimentMarket, lang: &LanguageState) -> SmolStr {
    match market {
        SentimentMarket::Crypto => lang.text("widget.fear_and_greed.empty.us_title"),
        SentimentMarket::UsStocks => lang.text("widget.fear_and_greed.empty.crypto_title"),
    }
}

fn symbol_button_label(
    config: &FearAndGreedConfig,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
) -> (SmolStr, Option<SmolStr>) {
    if let Some(key) = config.overlay_symbol(config.active_market) {
        return (key.symbol.clone(), Some(format_listing_key(key)));
    }
    if let PriceOverlayStatus::Ready(key) | PriceOverlayStatus::Loading(key) = price_status {
        return (key.symbol.clone(), Some(format_listing_key(key)));
    }
    (
        lang.text("widget.fear_and_greed.overlay.choose_symbol"),
        None,
    )
}

fn clamp_symbol_button(window: &mut Window, btn: &ButtonHandle, theme: &Theme) {
    let root = btn.root();
    if window.is_alive(root) {
        let lay = LayoutStyle::default()
            .row()
            .align_center()
            .justify_center()
            .gap(theme.spacing.xs, px(0.0))
            .height(ControlSize::Xs.height())
            .max_size(px(120.0), ControlSize::Xs.height())
            .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
            .flex_shrink(1.0)
            .overflow_hidden();
        let _ = window.set_layout_style(root, lay);
    }
    if let Some(lbl) = btn.label_node()
        && window.is_alive(lbl)
    {
        let _ = window.set_layout_style(
            lbl,
            LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)),
        );
        if let Some(mut content) = window.text_content(lbl).cloned() {
            let mut style = content.style_override.unwrap_or_else(|| {
                theme.text_style(ControlSize::Xs.text_role(), theme.palette.text_primary)
            });
            style.wrap = TextWrap::NoWrap;
            style.overflow = TextOverflow::Ellipsis;
            style.max_lines = Some(1);
            content.style_override = Some(style);
            content.version = content.version.wrapping_add(1);
            window.set_text_content(lbl, content);
        }
    }
}

fn build_layers_popover_content(
    ctx: &mut UiContext<'_>,
    panel: NodeId,
    config: &FearAndGreedConfig,
    has_comparison: bool,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    sink: &ActionSink,
) -> LayersPopoverUi {
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;

    let (_, zone_switch) = SettingRow::new(lang.text("widget.fear_and_greed.overlay.zone_bands"))
        .mount_with(ctx, panel, |c, slot| {
            let s = Rc::clone(sink);
            Switch::new(config.show_zone_bands)
                .size(ControlSize::Xs)
                .mount_with(c, slot, move || {
                    emit_action(&s, ViewAction::ToggleZoneBands);
                })
        });

    let (_, ma7_switch) = SettingRow::new(lang.text("widget.fear_and_greed.overlay.ma7"))
        .mount_with(ctx, panel, |c, slot| {
            let s = Rc::clone(sink);
            Switch::new(config.show_ma7)
                .size(ControlSize::Xs)
                .mount_with(c, slot, move || {
                    emit_action(&s, ViewAction::ToggleMa7);
                })
        });

    let (_, ma30_switch) = SettingRow::new(lang.text("widget.fear_and_greed.overlay.ma30"))
        .mount_with(ctx, panel, |c, slot| {
            let s = Rc::clone(sink);
            Switch::new(config.show_ma30)
                .size(ControlSize::Xs)
                .mount_with(c, slot, move || {
                    emit_action(&s, ViewAction::ToggleMa30);
                })
        });

    let cross_tip =
        (!has_comparison).then(|| comparison_unavailable_tooltip(config.active_market, lang));
    let (cross_row, cross_switch) = SettingRow::new(
        lang.text("widget.fear_and_greed.overlay.cross_market"),
    )
    .mount_with(ctx, panel, |c, slot| {
        let s = Rc::clone(sink);
        Switch::new(config.show_cross_market && has_comparison)
            .size(ControlSize::Xs)
            .disabled(!has_comparison)
            .mount_with(c, slot, move || {
                emit_action(&s, ViewAction::ToggleCrossMarket);
            })
    });
    if cross_tip.is_some() {
        ctx.window.set_tooltip(cross_row, cross_tip.clone());
        ctx.window.set_tooltip(cross_switch.root(), cross_tip);
    }

    Separator::horizontal().mount(ctx, panel);

    let (price_row, price_switch) = SettingRow::new(
        lang.text("widget.fear_and_greed.overlay.price"),
    )
    .mount_with(ctx, panel, |c, slot| {
        let s = Rc::clone(sink);
        Switch::new(config.show_price_overlay)
            .size(ControlSize::Xs)
            .mount_with(c, slot, move || {
                emit_action(&s, ViewAction::TogglePriceOverlay);
            })
    });

    let (sym_label, sym_tip) = symbol_button_label(config, price_status, lang);
    let (_, (symbol_btn, auto_btn)) = SettingRow::new(
        lang.text("widget.fear_and_greed.overlay.symbol_label"),
    )
    .mount_with(ctx, panel, |c, slot| {
        let sym_sink = Rc::clone(sink);
        let symbol_btn = Button::new(sym_label)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(c, slot, move || {
                emit_action(&sym_sink, ViewAction::OpenOverlayPicker);
            });
        clamp_symbol_button(c.window, &symbol_btn, &c.theme);
        c.window.set_tooltip(symbol_btn.root(), sym_tip);

        let auto_sink = Rc::clone(sink);
        let auto_btn = Button::new(lang.text("widget.fear_and_greed.overlay.auto_default"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .disabled(config.overlay_symbol(config.active_market).is_none())
            .mount_with(c, slot, move || {
                emit_action(&auto_sink, ViewAction::ResetOverlaySymbol);
            });
        (symbol_btn, auto_btn)
    });

    let (_, scale_radio) = SettingRow::new(lang.text("widget.fear_and_greed.overlay.price_scale"))
        .mount_with(ctx, panel, |c, slot| {
            let scale_sink = Rc::clone(sink);
            let opts = vec![
                RadioOption::new("linear", lang.text("widget.fear_and_greed.scale.linear")),
                RadioOption::new("log", lang.text("widget.fear_and_greed.scale.log")),
            ];
            RadioGroup::new(opts, Some(usize::from(config.price_log_scale)))
                .size(ControlSize::Xs)
                .horizontal(true)
                .disabled(!config.show_price_overlay)
                .mount_with(c, slot, move |idx| {
                    emit_action(&scale_sink, ViewAction::SetPriceLogScale(idx == 1));
                })
        });

    let status_row = ctx.mount_box(
        panel,
        LayoutStyle::default().display_none(),
        VisualStyle::default(),
    );
    let mut ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
    ts.wrap = TextWrap::Word;
    let status_text = ctx.mount_text_styled(
        status_row,
        "",
        ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );

    let pending_venue_action: Rc<RefCell<Option<VenueHostRequest>>> = Rc::new(RefCell::new(None));
    let pending_click = Rc::clone(&pending_venue_action);
    let action_sink = Rc::clone(sink);
    let mut venue_action_btn = Button::new("")
        .size(ControlSize::Xs)
        .tone(ButtonTone::Primary)
        .mount_with(ctx, status_row, move || {
            if let Some(req) = pending_click.borrow().clone() {
                emit_action(&action_sink, ViewAction::RequestOverlayVenueAction(req));
            }
        });
    let theme = ctx.theme.clone();
    sync_venue_status_row(
        ctx.window,
        VenueStatusRowRef {
            status_row,
            status_text,
            venue_action_btn: &mut venue_action_btn,
            pending_venue_action: &pending_venue_action,
        },
        price_status,
        lang,
        &theme,
    );
    let _ = sp;

    LayersPopoverUi {
        zone_switch,
        ma7_switch,
        ma30_switch,
        cross_row,
        cross_switch,
        price_row,
        price_switch,
        symbol_btn,
        auto_btn,
        scale_radio,
        status_row,
        status_text,
        venue_action_btn,
        pending_venue_action,
    }
}

struct VenueStatusRowRef<'a> {
    status_row: NodeId,
    status_text: NodeId,
    venue_action_btn: &'a mut ButtonHandle,
    pending_venue_action: &'a Rc<RefCell<Option<VenueHostRequest>>>,
}

fn sync_venue_status_row(
    window: &mut Window,
    row: VenueStatusRowRef<'_>,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    theme: &Theme,
) {
    if !window.is_alive(row.status_row) {
        return;
    }
    let sp = theme.spacing;
    let visible_row_layout = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .align_center()
        .justify_between()
        .gap(sp.xs, px(0.0));
    match price_status {
        PriceOverlayStatus::Disabled | PriceOverlayStatus::Ready(_) => {
            *row.pending_venue_action.borrow_mut() = None;
            let _ = window.set_layout_style(row.status_row, LayoutStyle::default().display_none());
        }
        PriceOverlayStatus::NeedsConnect(venue) => {
            let venue_name = lang.text(venue.display_name_key());
            let label = t!(
                lang.translate(),
                "widget.fear_and_greed.overlay.connect_venue",
                venue = venue_name
            );
            *row.pending_venue_action.borrow_mut() = Some(VenueHostRequest::Connect(*venue));
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(row.status_text, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default()
                    .row()
                    .height(ControlSize::Xs.height())
                    .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                    .align_center()
                    .justify_center()
                    .width_percent(1.0),
            );
            let _ = row.venue_action_btn.set_label(window, label);
        }
        PriceOverlayStatus::NeedsCredentials(venue) => {
            let venue_name = lang.text(venue.display_name_key());
            let label = t!(
                lang.translate(),
                "widget.fear_and_greed.overlay.configure_credentials",
                venue = venue_name
            );
            *row.pending_venue_action.borrow_mut() =
                Some(VenueHostRequest::ConfigureCredentials(*venue));
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(row.status_text, LayoutStyle::default().display_none());
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default()
                    .row()
                    .height(ControlSize::Xs.height())
                    .padding(LogicalEdges::xy(ControlSize::Xs.pad_x(), px(0.0)))
                    .align_center()
                    .justify_center()
                    .width_percent(1.0),
            );
            let _ = row.venue_action_btn.set_label(window, label);
        }
        PriceOverlayStatus::Connecting(venue) => {
            let venue_name = lang.text(venue.display_name_key());
            let text = t!(
                lang.translate(),
                "widget.fear_and_greed.overlay.connecting_venue",
                venue = venue_name
            );
            *row.pending_venue_action.borrow_mut() = None;
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(
                row.status_text,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default().display_none(),
            );
            window.set_text(row.status_text, text);
        }
        PriceOverlayStatus::Loading(key) => {
            let text = format_smolstr!(
                "{} · {}",
                lang.text("widget.fear_and_greed.overlay.price_loading"),
                format_listing_key(key)
            );
            *row.pending_venue_action.borrow_mut() = None;
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(
                row.status_text,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default().display_none(),
            );
            window.set_text(row.status_text, text);
        }
        PriceOverlayStatus::Failed(_) => {
            let text = lang.text("widget.fear_and_greed.overlay.price_failed");
            *row.pending_venue_action.borrow_mut() = None;
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(
                row.status_text,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default().display_none(),
            );
            window.set_text(row.status_text, text);
        }
        PriceOverlayStatus::Unavailable => {
            let text = lang.text("widget.fear_and_greed.overlay.price_unavailable");
            *row.pending_venue_action.borrow_mut() = None;
            let _ = window.set_layout_style(row.status_row, visible_row_layout);
            let _ = window.set_layout_style(
                row.status_text,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
            let _ = window.set_layout_style(
                row.venue_action_btn.root(),
                LayoutStyle::default().display_none(),
            );
            window.set_text(row.status_text, text);
        }
    }
}

pub fn open_methodology_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    market: SentimentMarket,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> PopoverHandle {
    let lang = lang.clone();
    let dismiss_sink = Rc::clone(on_action);
    let on_dismiss: PopupDismissHandler = Box::new(move |_, _| {
        emit_action(&dismiss_sink, ViewAction::MethodologyPopoverDismissed);
    });

    ui::controls::overlay::Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(290.0))
        .a11y_label(lang.text("widget.fear_and_greed.toolbar.methodology"))
        .open_anchored(
            ctx,
            anchor,
            move |c, panel| build_methodology_content(c, panel, market, &lang),
            Some(on_dismiss),
        )
}

fn build_methodology_content(
    ctx: &mut UiContext<'_>,
    panel: NodeId,
    market: SentimentMarket,
    lang: &LanguageState,
) {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let title_key = match market {
        SentimentMarket::Crypto => "widget.fear_and_greed.method.crypto_title",
        SentimentMarket::UsStocks => "widget.fear_and_greed.method.us_title",
    };
    let body_key = match market {
        SentimentMarket::Crypto => "widget.fear_and_greed.method.crypto_body",
        SentimentMarket::UsStocks => "widget.fear_and_greed.method.us_body",
    };

    ctx.mount_text_styled(
        panel,
        lang.text(title_key),
        ctx.theme.text_style(TextRole::SectionTitle, p.text_primary),
        LayoutStyle::default().width_percent(1.0),
    );

    let mut body_ts = ctx.theme.text_style(TextRole::Meta, p.text_secondary);
    body_ts.wrap = TextWrap::Word;
    ctx.mount_text_styled(
        panel,
        lang.text(body_key),
        body_ts,
        LayoutStyle::default().width_percent(1.0),
    );

    let thresholds = match market {
        SentimentMarket::Crypto => CMC_BAND_THRESHOLDS,
        SentimentMarket::UsStocks => CNN_BAND_THRESHOLDS,
    };
    let ranges = [
        (
            SentimentLevel::ExtremeFear,
            format_smolstr!("0–{}", thresholds[0].saturating_sub(1)),
        ),
        (
            SentimentLevel::Fear,
            format_smolstr!("{}–{}", thresholds[0], thresholds[1].saturating_sub(1)),
        ),
        (
            SentimentLevel::Neutral,
            format_smolstr!("{}–{}", thresholds[1], thresholds[2].saturating_sub(1)),
        ),
        (
            SentimentLevel::Greed,
            format_smolstr!("{}–{}", thresholds[2], thresholds[3].saturating_sub(1)),
        ),
        (
            SentimentLevel::ExtremeGreed,
            format_smolstr!("{}–100", thresholds[3]),
        ),
    ];

    let card = ctx.mount_box(
        panel,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(sp.xs))
            .gap(px(0.0), sp.xxs),
        ctx.theme.surface_visual(SurfaceRole::SectionCard),
    );
    for (lvl, span) in ranges {
        let row = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );
        let dot_vis = VisualStyle::default()
            .with_background(p.sentiment_scale[lvl.index()])
            .with_radius(ctx.theme.radius.pill);
        ctx.mount_box(left, LayoutStyle::default().size(px(7.0), px(7.0)), dot_vis);
        ctx.mount_text_styled(
            left,
            lvl.localized_label(lang),
            ctx.theme.text_style(TextRole::CompactLabel, p.text_primary),
            LayoutStyle::default(),
        );
        ctx.mount_text_styled(
            row,
            span,
            ctx.theme
                .text_style(TextRole::NumericCompact, p.text_secondary)
                .tabular(),
            LayoutStyle::default(),
        );
    }
}
