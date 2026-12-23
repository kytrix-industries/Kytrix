use std::{cell::RefCell, rc::Rc};

use i18n::locale::Locale;
use kytrix_model::domains::CnnIndicatorKind;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        overlay::PopoverHandle,
        pane::PaneToolbar,
        select::{Combobox, ComboboxHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{Switch, SwitchHandle},
    },
    interaction::{PopupAlign, PopupDismissHandler, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, MarketColorScheme, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::{header::mount_leading_header, services::LanguageState};

use crate::{
    config::{FearAndGreedConfig, SentimentMarket, SentimentRangePreset, UsStocksViewMode},
    model::{CMC_BAND_THRESHOLDS, CNN_BAND_THRESHOLDS, SentimentLevel},
    service::{OverlayListingCandidate, PriceOverlayStatus, format_listing_key},
};

pub const WIDE_BREAKPOINT_PX: f32 = 760.0;
pub const MEDIUM_BREAKPOINT_PX: f32 = 460.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResponsiveTier {
    #[default]
    Wide,
    Medium,
    Narrow,
}

impl ResponsiveTier {
    pub fn from_width(width: f32) -> Self {
        if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else if width >= MEDIUM_BREAKPOINT_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }
}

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
    SelectOverlayCandidate(Option<usize>),
    ToggleLayersPopover,
    LayersPopoverDismissed,
    ToggleMethodologyPopover,
    MethodologyPopoverDismissed,
    ToggleOverflowPopover,
    OverflowPopoverDismissed,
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
    pub layers_slot: NodeId,
    pub layers_btn: ButtonHandle,
    pub jump_slot: NodeId,
    pub jump_btn: ButtonHandle,
    pub methodology_slot: NodeId,
    pub methodology_btn: ButtonHandle,
    pub overflow_slot: NodeId,
    pub overflow_btn: ButtonHandle,
    pub spacer: NodeId,
    pub freshness_badge: BadgeHandle,
    last_tier: ResponsiveTier,
    last_market: SentimentMarket,
    last_us_view: UsStocksViewMode,
    last_range: SentimentRangePreset,
    last_at_latest: bool,
    last_freshness_label: SmolStr,
    last_freshness_tone: BadgeTone,
    last_freshness_tooltip: SmolStr,
    last_layers_active: bool,
    last_locale: Locale,
    last_toolbar_labels: [SmolStr; 4],
}

impl ShellToolbarHandle {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        config: &FearAndGreedConfig,
        tier: ResponsiveTier,
        initial_freshness_label: SmolStr,
        lang: &LanguageState,
        on_action: &ActionSink,
    ) -> Self {
        let sp = ctx.theme.spacing;
        let (root, row) = PaneToolbar::new().mount(ctx, parent);

        let is_us = config.active_market == SentimentMarket::UsStocks;
        let is_factors = config.is_factors_view();
        let is_narrow = tier == ResponsiveTier::Narrow;

        let overview_label = lang.text(UsStocksViewMode::Overview.label_key());
        let factors_label = lang.text(UsStocksViewMode::Factors.label_key());
        let layers_label = lang.text("widget.fear_and_greed.toolbar.layers");
        let jump_label = lang.text("widget.fear_and_greed.toolbar.jump_latest");
        let methodology_label = lang.text("widget.fear_and_greed.toolbar.methodology");
        let more_label = lang.text("widget.fear_and_greed.toolbar.more");

        let us_view_slot = ctx.mount_box(row, slot_layout(is_us), VisualStyle::default());
        let sink_us = Rc::clone(on_action);
        let us_options = vec![
            SegmentedOption::new("overview", overview_label.clone()),
            SegmentedOption::new("factors", factors_label.clone()),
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

        let range_slot = ctx.mount_box(
            row,
            slot_layout(!is_factors && !is_narrow),
            VisualStyle::default(),
        );
        let sink_range = Rc::clone(on_action);
        let range_options: Vec<SegmentedOption> = SentimentRangePreset::ALL
            .iter()
            .map(|r| SegmentedOption::new(r.id(), r.short_label()))
            .collect();
        let range_seg = SegmentedControl::new(range_options, config.range_preset.index())
            .size(ControlSize::Xs)
            .tabular(true)
            .mount_with(ctx, range_slot, move |idx| {
                if let Some(&preset) = SentimentRangePreset::ALL.get(idx) {
                    emit_action(&sink_range, ViewAction::SelectRange(preset));
                }
            });

        let layers_slot = ctx.mount_box(
            row,
            slot_layout(!is_factors && !is_narrow),
            VisualStyle::default(),
        );
        let sink_layers = Rc::clone(on_action);
        let layers_btn = Button::new(layers_label.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Sliders)
            .mount_with(ctx, layers_slot, move || {
                emit_action(&sink_layers, ViewAction::ToggleLayersPopover);
            });

        let jump_slot = ctx.mount_box(row, slot_layout(false), VisualStyle::default());
        let sink_jump = Rc::clone(on_action);
        let jump_btn = Button::new(jump_label.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::CaretLineRight)
            .mount_with(ctx, jump_slot, move || {
                emit_action(&sink_jump, ViewAction::JumpToLatest);
            });

        let methodology_slot = ctx.mount_box(row, slot_layout(!is_narrow), VisualStyle::default());
        let sink_meth = Rc::clone(on_action);
        let methodology_btn = Button::icon(IconName::Info, methodology_label.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .tooltip(methodology_label)
            .mount_with(ctx, methodology_slot, move || {
                emit_action(&sink_meth, ViewAction::ToggleMethodologyPopover);
            });

        let overflow_slot = ctx.mount_box(row, slot_layout(is_narrow), VisualStyle::default());
        let sink_over = Rc::clone(on_action);
        let overflow_btn = Button::icon(IconName::CirclesThreePlus, more_label.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tooltip(more_label)
            .mount_with(ctx, overflow_slot, move || {
                emit_action(&sink_over, ViewAction::ToggleOverflowPopover);
            });

        let spacer = ctx.mount_box(
            row,
            LayoutStyle::default()
                .flex_grow(1.0)
                .min_width(sp.xxs)
                .height(px(1.0)),
            VisualStyle::default(),
        );

        let freshness_badge = Badge::new(initial_freshness_label.clone())
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, row);

        Self {
            root,
            row,
            us_view_slot,
            us_view_seg,
            range_slot,
            range_seg,
            layers_slot,
            layers_btn,
            jump_slot,
            jump_btn,
            methodology_slot,
            methodology_btn,
            overflow_slot,
            overflow_btn,
            spacer,
            freshness_badge,
            last_tier: tier,
            last_market: config.active_market,
            last_us_view: config.us_view,
            last_range: config.range_preset,
            last_at_latest: true,
            last_freshness_label: initial_freshness_label,
            last_freshness_tone: BadgeTone::Neutral,
            last_freshness_tooltip: SmolStr::new_static(""),
            last_layers_active: false,
            last_locale: lang.current(),
            last_toolbar_labels: [overview_label, factors_label, layers_label, jump_label],
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        tier: ResponsiveTier,
        is_at_latest: bool,
        layers_open: bool,
        freshness_label: &str,
        freshness_tone: BadgeTone,
        freshness_tooltip: &str,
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
            self.last_range = config.range_preset;
        }
        if self.last_layers_active != layers_open {
            let _ = self.layers_btn.set_active(window, layers_open, theme);
            self.last_layers_active = layers_open;
        }

        if self.last_tier != tier
            || self.last_market != config.active_market
            || us_view_changed
            || self.last_at_latest != is_at_latest
        {
            self.apply_visibility(window, config, tier, is_at_latest, true);
        }

        if self.last_freshness_label.as_str() != freshness_label
            || self.last_freshness_tone != freshness_tone
        {
            self.freshness_badge
                .set_content(window, freshness_label, freshness_tone, theme);
            self.last_freshness_label = SmolStr::from(freshness_label);
            self.last_freshness_tone = freshness_tone;
        }

        if self.last_freshness_tooltip.as_str() != freshness_tooltip {
            let tip = if freshness_tooltip.is_empty() {
                None
            } else {
                Some(SmolStr::from(freshness_tooltip))
            };
            window.set_tooltip(self.freshness_badge.root(), tip);
            self.last_freshness_tooltip = SmolStr::from(freshness_tooltip);
        }

        let cur_locale = lang.current();
        if self.last_locale == cur_locale {
            return;
        }
        self.last_locale = cur_locale;

        let next_overview = lang.text(UsStocksViewMode::Overview.label_key());
        let next_factors = lang.text(UsStocksViewMode::Factors.label_key());
        let next_layers = lang.text("widget.fear_and_greed.toolbar.layers");
        let next_jump = lang.text("widget.fear_and_greed.toolbar.jump_latest");

        let us_btns = self.us_view_seg.buttons();
        if self.last_toolbar_labels[0] != next_overview
            && let Some(&b) = us_btns.first()
            && let Some(&lbl) = window.children(b).first()
        {
            window.set_text(lbl, next_overview.clone());
            self.last_toolbar_labels[0] = next_overview;
        }
        if self.last_toolbar_labels[1] != next_factors
            && let Some(&b) = us_btns.get(1)
            && let Some(&lbl) = window.children(b).first()
        {
            window.set_text(lbl, next_factors.clone());
            self.last_toolbar_labels[1] = next_factors;
        }
        if self.last_toolbar_labels[2] != next_layers {
            let _ = self.layers_btn.set_label(window, next_layers.clone());
            self.last_toolbar_labels[2] = next_layers;
        }
        if self.last_toolbar_labels[3] != next_jump {
            let _ = self.jump_btn.set_label(window, next_jump.clone());
            self.last_toolbar_labels[3] = next_jump;
        }
    }

    pub fn layers_anchor(&self) -> NodeId {
        if self.last_tier == ResponsiveTier::Narrow {
            self.overflow_btn.root()
        } else {
            self.layers_btn.root()
        }
    }

    pub fn methodology_anchor(&self) -> NodeId {
        if self.last_tier == ResponsiveTier::Narrow {
            self.overflow_btn.root()
        } else {
            self.methodology_btn.root()
        }
    }

    pub fn overflow_anchor(&self) -> NodeId {
        self.overflow_btn.root()
    }

    fn apply_visibility(
        &mut self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        tier: ResponsiveTier,
        is_at_latest: bool,
        force: bool,
    ) {
        if !force
            && self.last_tier == tier
            && self.last_market == config.active_market
            && self.last_us_view == config.us_view
            && self.last_at_latest == is_at_latest
        {
            return;
        }
        self.last_tier = tier;
        self.last_market = config.active_market;
        self.last_us_view = config.us_view;
        self.last_at_latest = is_at_latest;

        let is_us = config.active_market == SentimentMarket::UsStocks;
        let is_factors = config.is_factors_view();
        let is_narrow = tier == ResponsiveTier::Narrow;

        set_slot_visible(window, self.us_view_slot, is_us);
        set_slot_visible(window, self.range_slot, !is_factors && !is_narrow);
        set_slot_visible(window, self.layers_slot, !is_factors && !is_narrow);
        set_slot_visible(
            window,
            self.jump_slot,
            !is_factors && !is_at_latest && !is_narrow,
        );
        set_slot_visible(window, self.methodology_slot, !is_narrow);
        set_slot_visible(window, self.overflow_slot, is_narrow);
    }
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
    cross_row: NodeId,
    cross_switch: SwitchHandle,
    price_row: NodeId,
    price_switch: SwitchHandle,
    combo: ComboboxHandle,
    auto_btn: ButtonHandle,
    scale_seg: SegmentedControlHandle,
    status_node: NodeId,
}

pub struct LayersPopoverHandle {
    pub popover: PopoverHandle,
    ui: Rc<RefCell<Option<LayersPopoverUi>>>,
}

impl LayersPopoverHandle {
    pub fn dismiss(self, window: &mut Window) -> bool {
        self.popover.dismiss(window)
    }

    pub fn sync(
        &self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        has_comparison: bool,
        has_candidates: bool,
        selected_idx: Option<usize>,
        price_status: &PriceOverlayStatus,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let mut guard = self.ui.borrow_mut();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        let _ =
            ui.cross_switch
                .set_checked(window, config.show_cross_market && has_comparison, theme);
        let _ = ui.cross_switch.set_disabled(window, !has_comparison, theme);
        let cross_tip =
            (!has_comparison).then(|| comparison_unavailable_tooltip(config.active_market, lang));
        window.set_tooltip(ui.cross_row, cross_tip.clone());
        window.set_tooltip(ui.cross_switch.root(), cross_tip);

        let _ =
            ui.price_switch
                .set_checked(window, config.show_price_overlay && has_candidates, theme);
        let _ = ui.price_switch.set_disabled(window, !has_candidates, theme);
        let price_tip =
            (!has_candidates).then(|| lang.text("widget.fear_and_greed.overlay.price_unavailable"));
        window.set_tooltip(ui.price_row, price_tip.clone());
        window.set_tooltip(ui.price_switch.root(), price_tip);

        let _ = ui.combo.set_selected(window, selected_idx, theme);
        let _ = ui.auto_btn.set_disabled(
            window,
            config.overlay_symbol(config.active_market).is_none() || !has_candidates,
            theme,
        );
        let _ = ui
            .scale_seg
            .set_selected(window, usize::from(config.price_log_scale), theme);
        let _ =
            ui.scale_seg
                .set_disabled(window, !config.show_price_overlay || !has_candidates, theme);

        let note = price_status_note(price_status, lang).unwrap_or_default();
        if window.is_alive(ui.status_node) {
            window.set_text(ui.status_node, note);
        }
    }
}

pub fn open_layers_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    config: &FearAndGreedConfig,
    has_comparison: bool,
    candidates: &[OverlayListingCandidate],
    selected_idx: Option<usize>,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> LayersPopoverHandle {
    let config = config.clone();
    let candidates = candidates.to_vec();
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
        .align(PopupAlign::Start)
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
                    &candidates,
                    selected_idx,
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

fn price_status_note(price_status: &PriceOverlayStatus, lang: &LanguageState) -> Option<SmolStr> {
    match price_status {
        PriceOverlayStatus::Unavailable => {
            Some(lang.text("widget.fear_and_greed.overlay.price_unavailable"))
        }
        PriceOverlayStatus::Failed(_) => {
            Some(lang.text("widget.fear_and_greed.overlay.price_failed"))
        }
        PriceOverlayStatus::Loading(key) => Some(format_smolstr!(
            "{} · {}",
            lang.text("widget.fear_and_greed.overlay.price_loading"),
            format_listing_key(key)
        )),
        PriceOverlayStatus::Ready(_) | PriceOverlayStatus::Disabled => None,
    }
}

fn build_layers_popover_content(
    ctx: &mut UiContext<'_>,
    panel: NodeId,
    config: &FearAndGreedConfig,
    has_comparison: bool,
    candidates: &[OverlayListingCandidate],
    selected_idx: Option<usize>,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    sink: &ActionSink,
) -> LayersPopoverUi {
    let sp = ctx.theme.spacing;
    let p = ctx.theme.palette;

    let _ = mount_switch_row(
        ctx,
        panel,
        lang.text("widget.fear_and_greed.overlay.zone_bands"),
        config.show_zone_bands,
        false,
        None,
        {
            let sink = Rc::clone(sink);
            move || emit_action(&sink, ViewAction::ToggleZoneBands)
        },
    );
    let _ = mount_switch_row(
        ctx,
        panel,
        lang.text("widget.fear_and_greed.overlay.ma7"),
        config.show_ma7,
        false,
        None,
        {
            let sink = Rc::clone(sink);
            move || emit_action(&sink, ViewAction::ToggleMa7)
        },
    );
    let _ = mount_switch_row(
        ctx,
        panel,
        lang.text("widget.fear_and_greed.overlay.ma30"),
        config.show_ma30,
        false,
        None,
        {
            let sink = Rc::clone(sink);
            move || emit_action(&sink, ViewAction::ToggleMa30)
        },
    );

    let cross_tip =
        (!has_comparison).then(|| comparison_unavailable_tooltip(config.active_market, lang));
    let (cross_row, cross_switch) = mount_switch_row(
        ctx,
        panel,
        lang.text("widget.fear_and_greed.overlay.cross_market"),
        config.show_cross_market && has_comparison,
        !has_comparison,
        cross_tip,
        {
            let sink = Rc::clone(sink);
            move || emit_action(&sink, ViewAction::ToggleCrossMarket)
        },
    );

    let has_candidates = !candidates.is_empty();
    let price_tip =
        (!has_candidates).then(|| lang.text("widget.fear_and_greed.overlay.price_unavailable"));
    let (price_row, price_switch) = mount_switch_row(
        ctx,
        panel,
        lang.text("widget.fear_and_greed.overlay.price"),
        config.show_price_overlay && has_candidates,
        !has_candidates,
        price_tip,
        {
            let sink = Rc::clone(sink);
            move || emit_action(&sink, ViewAction::TogglePriceOverlay)
        },
    );

    let price_section = ctx.mount_box(
        panel,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .padding(LogicalEdges::new(sp.xs, px(0.0), px(0.0), px(0.0)))
            .gap(px(0.0), sp.xs),
        VisualStyle::default(),
    );

    let combo_options: Vec<SelectOption> = candidates
        .iter()
        .map(|cand| {
            SelectOption::new(
                format_smolstr!(
                    "{}:{}:{}",
                    cand.listing.route.venue.as_str(),
                    cand.listing.route.scope.as_str(),
                    cand.listing.symbol
                ),
                cand.label.clone(),
            )
            .meta(cand.detail.clone())
        })
        .collect();

    let symbol_row = ctx.mount_box(
        price_section,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );

    let combo_sink = Rc::clone(sink);
    let combo = Combobox::new(combo_options, selected_idx)
        .size(ControlSize::Xs)
        .width(px(184.0))
        .placeholder(lang.text("widget.fear_and_greed.overlay.symbol_placeholder"))
        .search_placeholder(lang.text("widget.fear_and_greed.overlay.symbol_search"))
        .empty_label(lang.text("widget.fear_and_greed.overlay.symbol_empty"))
        .disabled(!has_candidates)
        .mount_with(ctx, symbol_row, move |idx| {
            emit_action(&combo_sink, ViewAction::SelectOverlayCandidate(Some(idx)));
        });

    let auto_sink = Rc::clone(sink);
    let auto_btn = Button::new(lang.text("widget.fear_and_greed.overlay.auto_default"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Default)
        .disabled(config.overlay_symbol(config.active_market).is_none() || !has_candidates)
        .mount_with(ctx, symbol_row, move || {
            emit_action(&auto_sink, ViewAction::SelectOverlayCandidate(None));
        });

    let scale_row = ctx.mount_box(
        price_section,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0)),
        VisualStyle::default(),
    );
    ctx.mount_text_styled(
        scale_row,
        lang.text("widget.fear_and_greed.overlay.price_scale"),
        ctx.theme
            .text_style(TextRole::CompactLabel, p.text_secondary),
        LayoutStyle::default().flex_shrink(0.0),
    );
    let scale_sink = Rc::clone(sink);
    let scale_opts = vec![
        SegmentedOption::new("linear", lang.text("widget.fear_and_greed.scale.linear")),
        SegmentedOption::new("log", lang.text("widget.fear_and_greed.scale.log")),
    ];
    let scale_seg = SegmentedControl::new(scale_opts, usize::from(config.price_log_scale))
        .size(ControlSize::Xs)
        .disabled(!config.show_price_overlay || !has_candidates)
        .mount_with(ctx, scale_row, move |idx| {
            emit_action(&scale_sink, ViewAction::SetPriceLogScale(idx == 1));
        });

    let note = price_status_note(price_status, lang).unwrap_or_default();
    let mut ts = ctx.theme.text_style(TextRole::Meta, p.text_muted);
    ts.wrap = TextWrap::Word;
    let status_node = ctx.mount_text_styled(
        price_section,
        note,
        ts,
        LayoutStyle::default().width_percent(1.0),
    );

    LayersPopoverUi {
        cross_row,
        cross_switch,
        price_row,
        price_switch,
        combo,
        auto_btn,
        scale_seg,
        status_node,
    }
}

fn mount_switch_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    checked: bool,
    disabled: bool,
    tooltip: Option<SmolStr>,
    on_toggle: impl FnMut() + 'static,
) -> (NodeId, SwitchHandle) {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(sp.sm, px(0.0)),
        VisualStyle::default(),
    );
    let mut ts = ctx.theme.text_style(TextRole::CompactLabel, p.text_primary);
    ts.overflow = TextOverflow::Ellipsis;
    ctx.mount_text_styled(
        row,
        label,
        ts,
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    let sw = Switch::new(checked)
        .size(ControlSize::Xs)
        .disabled(disabled)
        .mount_with(ctx, row, on_toggle);
    if tooltip.is_some() {
        ctx.window.set_tooltip(row, tooltip.clone());
        ctx.window.set_tooltip(sw.root(), tooltip);
    }
    (row, sw)
}

pub fn open_methodology_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    market: SentimentMarket,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> ui::controls::overlay::PopoverHandle {
    let lang = lang.clone();
    let dismiss_sink = Rc::clone(on_action);
    let on_dismiss: PopupDismissHandler = Box::new(move |_, _| {
        emit_action(&dismiss_sink, ViewAction::MethodologyPopoverDismissed);
    });

    ui::controls::overlay::Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::Start)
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

pub struct OverflowPopoverHandle {
    pub popover: PopoverHandle,
    layers_ui: Rc<RefCell<Option<LayersPopoverUi>>>,
}

impl OverflowPopoverHandle {
    pub fn dismiss(self, window: &mut Window) -> bool {
        self.popover.dismiss(window)
    }

    pub fn sync_layers(
        &self,
        window: &mut Window,
        config: &FearAndGreedConfig,
        has_comparison: bool,
        has_candidates: bool,
        selected_idx: Option<usize>,
        price_status: &PriceOverlayStatus,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let mut guard = self.layers_ui.borrow_mut();
        let Some(ui) = guard.as_mut() else {
            return;
        };
        let _ =
            ui.cross_switch
                .set_checked(window, config.show_cross_market && has_comparison, theme);
        let _ = ui.cross_switch.set_disabled(window, !has_comparison, theme);
        let cross_tip =
            (!has_comparison).then(|| comparison_unavailable_tooltip(config.active_market, lang));
        window.set_tooltip(ui.cross_row, cross_tip.clone());
        window.set_tooltip(ui.cross_switch.root(), cross_tip);

        let _ =
            ui.price_switch
                .set_checked(window, config.show_price_overlay && has_candidates, theme);
        let _ = ui.price_switch.set_disabled(window, !has_candidates, theme);
        let price_tip =
            (!has_candidates).then(|| lang.text("widget.fear_and_greed.overlay.price_unavailable"));
        window.set_tooltip(ui.price_row, price_tip.clone());
        window.set_tooltip(ui.price_switch.root(), price_tip);

        let _ = ui.combo.set_selected(window, selected_idx, theme);
        let _ = ui.auto_btn.set_disabled(
            window,
            config.overlay_symbol(config.active_market).is_none() || !has_candidates,
            theme,
        );
        let _ = ui
            .scale_seg
            .set_selected(window, usize::from(config.price_log_scale), theme);
        let _ =
            ui.scale_seg
                .set_disabled(window, !config.show_price_overlay || !has_candidates, theme);

        let note = price_status_note(price_status, lang).unwrap_or_default();
        if window.is_alive(ui.status_node) {
            window.set_text(ui.status_node, note);
        }
    }
}

pub fn open_overflow_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    config: &FearAndGreedConfig,
    has_comparison: bool,
    is_at_latest: bool,
    candidates: &[OverlayListingCandidate],
    selected_idx: Option<usize>,
    price_status: &PriceOverlayStatus,
    lang: &LanguageState,
    on_action: &ActionSink,
) -> OverflowPopoverHandle {
    let config = config.clone();
    let candidates = candidates.to_vec();
    let price_status = price_status.clone();
    let lang = lang.clone();
    let sink = Rc::clone(on_action);
    let dismiss_sink = Rc::clone(on_action);
    let on_dismiss: PopupDismissHandler = Box::new(move |_, _| {
        emit_action(&dismiss_sink, ViewAction::OverflowPopoverDismissed);
    });
    let ui_slot: Rc<RefCell<Option<LayersPopoverUi>>> = Rc::new(RefCell::new(None));
    let ui_slot_build = Rc::clone(&ui_slot);

    let popover = ui::controls::overlay::Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(292.0))
        .a11y_label(lang.text("widget.fear_and_greed.toolbar.more"))
        .open_anchored(
            ctx,
            anchor,
            move |c, panel| {
                let is_factors = config.is_factors_view();
                if !is_factors {
                    let sp = c.theme.spacing;
                    let range_opts: Vec<SegmentedOption> = SentimentRangePreset::ALL
                        .iter()
                        .map(|r| SegmentedOption::new(r.id(), r.short_label()))
                        .collect();
                    let range_sink = Rc::clone(&sink);
                    let _range = SegmentedControl::new(range_opts, config.range_preset.index())
                        .size(ControlSize::Xs)
                        .tabular(true)
                        .mount_with(c, panel, move |idx| {
                            if let Some(&preset) = SentimentRangePreset::ALL.get(idx) {
                                emit_action(&range_sink, ViewAction::SelectRange(preset));
                            }
                        });

                    if !is_at_latest {
                        let jump_sink = Rc::clone(&sink);
                        let _jump =
                            Button::new(lang.text("widget.fear_and_greed.toolbar.jump_latest"))
                                .size(ControlSize::Xs)
                                .tone(ButtonTone::Default)
                                .leading_icon(IconName::CaretLineRight)
                                .mount_with(c, panel, move || {
                                    emit_action(&jump_sink, ViewAction::JumpToLatest);
                                });
                    }

                    c.mount_box(
                        panel,
                        LayoutStyle::default().width_percent(1.0).height(px(1.0)),
                        VisualStyle::default().with_background(c.theme.palette.divider),
                    );
                    let ui = build_layers_popover_content(
                        c,
                        panel,
                        &config,
                        has_comparison,
                        &candidates,
                        selected_idx,
                        &price_status,
                        &lang,
                        &sink,
                    );
                    *ui_slot_build.borrow_mut() = Some(ui);
                    c.mount_box(
                        panel,
                        LayoutStyle::default()
                            .width_percent(1.0)
                            .height(px(1.0))
                            .margin(LogicalEdges::xy(px(0.0), sp.xxs)),
                        VisualStyle::default().with_background(c.theme.palette.divider),
                    );
                }
                build_methodology_content(c, panel, config.active_market, &lang);
            },
            Some(on_dismiss),
        );

    OverflowPopoverHandle {
        popover,
        layers_ui: ui_slot,
    }
}
