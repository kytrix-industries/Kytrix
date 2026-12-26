use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use i18n::{locale::Locale, t};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        forms::{SectionCard, SettingRow},
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        select::{MultiSelect, MultiSelectHandle, Select, SelectHandle, SelectOption},
        tabs::{TabBar, TabBarHandle, TabItem},
        toggle::{RadioGroup, RadioGroupHandle, RadioOption, Switch, SwitchHandle},
        tooltip::Tooltip,
    },
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName, surface::EmptyState},
    math::{LogicalEdges, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, SurfaceRole, TextRole, Theme},
    tooltip::TooltipContent,
    tree::NodeId,
};
use widget::{header::mount_leading_header, services::LanguageState};

use crate::{
    analytics::{EtfProjection, WindowFlowSummary},
    config::{EtfBarMode, EtfGranularity, EtfMaPeriod, EtfView, EtfWindow, IssuerSortColumn},
    model::{EtfAsset, format_header_date, format_signed_money, format_updated_time},
    scene::flow_value_color,
    view::{flow_view::FlowView, issuers_view::IssuersView, ledger_view::LedgerView},
};

pub const ASSET_SELECT_BREAKPOINT_W_PX: f32 = 460.0;
pub const GRANULARITY_SELECT_BREAKPOINT_W_PX: f32 = 520.0;
pub const KPI_WRAP_BREAKPOINT_W_PX: f32 = 520.0;
pub const SHORT_KPI_BREAKPOINT_H_PX: f32 = 260.0;

const ASSET_SELECT_WIDTH_PX: f32 = 64.0;
const FUND_MULTI_WIDTH_PX: f32 = 76.0;
const GRANULARITY_SELECT_WIDTH_PX: f32 = 50.0;
const WINDOW_SELECT_WIDTH_PX: f32 = 70.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GranControlMode {
    Hidden,
    Segmented,
    Select,
}

thread_local! {
    pub(crate) static TOOLBAR_REBUILD_COUNTER: Cell<u64> = const { Cell::new(0) };
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    SelectView(EtfView),
    SelectAsset(EtfAsset),
    SelectSelectedFunds(Vec<SmolStr>),
    SelectGranularity(EtfGranularity),
    SelectWindow(EtfWindow),
    SetBarMode(EtfBarMode),
    ToggleShowCumulative,
    SetMaPeriod(EtfMaPeriod),
    ToggleLayersPopover,
    LayersPopoverDismissed,
    JumpToLatest,
    FlowPointerMove(ui::math::LogicalPoint),
    FlowPointerLeave,
    FlowPointerDown(ui::math::LogicalPoint),
    FlowPointerUp,
    FlowWheel {
        position: ui::math::LogicalPoint,
        delta_x: f32,
        delta_y: f32,
    },
    FlowXAxisPointerDown {
        position: ui::math::LogicalPoint,
        click_count: u8,
    },
    FlowXAxisPointerMove(ui::math::LogicalPoint),
    FlowXAxisPointerUp,
    IssuersSubtab(usize),
    IssuersSort(IssuerSortColumn),
    IssuersToggleCompare(usize),
    IssuersRemoveChip(usize),
    IssuersResetCompare,
    IssuersHoverTicker(Option<usize>),
    IssuersScrollDelta(f32),
    IssuersScrollTo(f32),
    IssuersTableViewportResized {
        height: f32,
    },
    IssuersPlotPointerMove(ui::math::LogicalPoint),
    IssuersPlotPointerLeave,
    LedgerScrollDelta {
        delta_x: f32,
        delta_y: f32,
        shift: bool,
    },
    LedgerScrollYTo(f32),
    LedgerScrollXTo(f32),
    LedgerViewportResized {
        width: f32,
        height: f32,
    },
    JumpToLedgerBar(usize),
}

#[derive(Clone, Debug, Default)]
struct KpiTooltipState {
    updated_fmt: SmolStr,
    disclosure_fmt: SmolStr,
}

struct LayersPopoverDom {
    handle: PopoverHandle,
    bar_mode_rg: RadioGroupHandle,
    cum_switch: SwitchHandle,
    ma_rg: RadioGroupHandle,
}

pub struct ToolbarSyncState<'a> {
    pub asset: EtfAsset,
    pub view: EtfView,
    pub tickers: &'a Arc<[SmolStr]>,
    pub selected_funds: &'a [SmolStr],
    pub granularity: EtfGranularity,
    pub window: EtfWindow,
    pub window_is_custom: bool,
    pub bar_mode: EtfBarMode,
    pub show_cumulative: bool,
    pub ma_period: EtfMaPeriod,
    pub disabled: bool,
    pub pane_w: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct KpiWindowState {
    pub summary: WindowFlowSummary,
    pub window: EtfWindow,
    pub is_custom: bool,
    pub granularity: EtfGranularity,
}

pub struct KpiSyncState<'a> {
    pub proj: &'a EtfProjection,
    pub window: KpiWindowState,
    pub updated_at_ms: i64,
    pub time_zone: UtcOffset,
    pub pane_w: f32,
    pub pane_h: f32,
}

pub struct EtfShellView {
    header_leading: NodeId,
    tab_bar: TabBarHandle,
    body_root: NodeId,
    toolbar: NodeId,
    asset_seg_slot: NodeId,
    asset_seg: SegmentedControlHandle,
    asset_select_slot: NodeId,
    asset_select: SelectHandle,
    fund_multi_slot: NodeId,
    fund_multi: MultiSelectHandle,
    fund_option_tickers: Rc<RefCell<Vec<SmolStr>>>,
    gran_seg_slot: NodeId,
    gran_seg: SegmentedControlHandle,
    gran_select_slot: NodeId,
    gran_select: SelectHandle,
    window_select_slot: NodeId,
    window_select: SelectHandle,
    layers_btn: ButtonHandle,
    layers_popover: Option<LayersPopoverDom>,

    kpi_strip: NodeId,
    kpi_cards: [NodeId; 4],
    kpi1_title: NodeId,
    kpi1_date: NodeId,
    kpi1_value: NodeId,
    kpi1_badge_slot: NodeId,
    kpi1_badge: BadgeHandle,
    kpi1_badge_visible: bool,
    kpi2_title: NodeId,
    kpi2_value: NodeId,
    kpi3_title: NodeId,
    kpi3_value: NodeId,
    kpi3_sub: NodeId,
    kpi4_title: NodeId,
    kpi4_value: NodeId,
    kpi4_sub: NodeId,
    kpi_tooltip_state: Rc<RefCell<KpiTooltipState>>,

    empty_asset_slot: NodeId,
    empty_asset_text_root: NodeId,
    flow_view: Box<FlowView>,
    issuers_view: Box<IssuersView>,
    ledger_view: Option<Box<LedgerView>>,

    last_locale: Locale,
    toolbar_rebuilds: u64,
    last_tickers: Arc<[SmolStr]>,
    last_asset_narrow: Option<bool>,
    last_fund_multi_shown: Option<bool>,
    last_gran_mode: Option<GranControlMode>,
    last_layers_shown: Option<bool>,
    last_kpi_wrap: Option<bool>,
    last_kpi_short: Option<bool>,
    last_kpi_visible: bool,
    last_empty_visible: bool,
    last_kpi1_date: SmolStr,
    last_kpi3_title: SmolStr,
    last_kpi3_value: SmolStr,
    last_kpi3_sub: SmolStr,
    actions: Rc<RefCell<Vec<ViewAction>>>,
    dispatcher: Dispatcher,
}

impl EtfShellView {
    pub fn mount(
        header_slot: NodeId,
        body_slot: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let header_leading = mount_leading_header(ctx, header_slot);
        let tab_bar = mount_view_tabs(ctx, header_leading, lang, EtfView::Flow, &actions);

        let body_root = ctx.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let (_, toolbar) = PaneToolbar::new()
            .justify_between(true)
            .mount(ctx, body_root);

        let toolbar_left = ctx.mount_box(
            toolbar,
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

        let asset_seg_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let asset_seg = mount_asset_seg(ctx, asset_seg_slot, lang, EtfAsset::Btc, &actions);

        let asset_select_slot = ctx.mount_box(
            toolbar_left,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let asset_select =
            mount_asset_select(ctx, asset_select_slot, lang, EtfAsset::Btc, &actions);

        let toolbar_right = ctx.mount_box(
            toolbar,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.xs, px(0.0)),
            VisualStyle::default(),
        );

        let fund_option_tickers = Rc::new(RefCell::new(Vec::new()));
        let fund_multi_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let fund_multi = mount_fund_multi(
            ctx,
            fund_multi_slot,
            lang,
            &[],
            &[],
            true,
            &fund_option_tickers,
            &actions,
        );

        let gran_seg_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let gran_seg = mount_granularity_seg(
            ctx,
            gran_seg_slot,
            lang,
            EtfGranularity::Daily,
            true,
            &actions,
        );

        let gran_select_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let gran_select = mount_granularity_select(
            ctx,
            gran_select_slot,
            lang,
            EtfGranularity::Daily,
            true,
            &actions,
        );

        let window_select_slot = ctx.mount_box(
            toolbar_right,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let window_select = mount_window_select(
            ctx,
            window_select_slot,
            lang,
            Some(EtfWindow::Days90),
            true,
            &actions,
        );

        let layers_label = lang.text("widget.crypto_etf.layers");
        let q_layers = Rc::clone(&actions);
        let layers_btn = Button::icon(IconName::Sliders, layers_label.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(layers_label)
            .disabled(true)
            .mount_with(ctx, toolbar_right, move || {
                q_layers.borrow_mut().push(ViewAction::ToggleLayersPopover);
            });

        let kpi_strip = ctx.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let mut header_lbl_ts = theme.text_style(TextRole::Meta, p.text_muted);
        header_lbl_ts.wrap = TextWrap::NoWrap;
        header_lbl_ts.overflow = TextOverflow::Ellipsis;
        header_lbl_ts.max_lines = Some(1);

        let mut date_ts = theme.text_style(TextRole::NumericCompact, p.text_muted);
        date_ts.wrap = TextWrap::NoWrap;
        date_ts.tabular_nums = true;

        let mut kpi_val_ts = theme.text_style(TextRole::Numeric, p.text_primary);
        kpi_val_ts.font_weight = 600;
        kpi_val_ts.wrap = TextWrap::NoWrap;
        kpi_val_ts.overflow = TextOverflow::Ellipsis;
        kpi_val_ts.max_lines = Some(1);
        kpi_val_ts.tabular_nums = true;

        let mut sub_ts = theme.text_style(TextRole::Meta, p.text_muted);
        sub_ts.wrap = TextWrap::NoWrap;
        sub_ts.overflow = TextOverflow::Ellipsis;
        sub_ts.max_lines = Some(1);

        let kpi1 = mount_kpi_card(ctx, kpi_strip);
        let kpi1_hdr = ctx.mount_box(
            kpi1,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .align_center()
                .justify_between()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let kpi1_title = ctx.mount_text_styled(
            kpi1_hdr,
            lang.text("widget.crypto_etf.latest_flow"),
            header_lbl_ts.clone(),
            LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0),
        );
        let kpi1_date = ctx.mount_text_styled(
            kpi1_hdr,
            "--",
            date_ts,
            LayoutStyle::default().flex_shrink(0.0),
        );
        let kpi1_val_row = ctx.mount_box(
            kpi1,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .min_width(px(0.0))
                .align_center()
                .justify_between()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let kpi1_value = ctx.mount_text_styled(
            kpi1_val_row,
            "--",
            kpi_val_ts.clone(),
            LayoutStyle::default()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .flex_shrink(1.0),
        );
        let kpi1_badge_slot = ctx.mount_box(
            kpi1_val_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let kpi1_badge = Badge::new("")
            .tone(BadgeTone::Warning)
            .tabular(true)
            .mount(ctx, kpi1_badge_slot);

        let kpi_tooltip_state = Rc::new(RefCell::new(KpiTooltipState::default()));
        let tt_state = Rc::clone(&kpi_tooltip_state);
        Tooltip::attach_dynamic(ctx, kpi1, move || {
            let st = tt_state.borrow();
            if st.updated_fmt.is_empty() && st.disclosure_fmt.is_empty() {
                return None;
            }
            let text = if st.disclosure_fmt.is_empty() {
                st.updated_fmt.clone()
            } else if st.updated_fmt.is_empty() {
                st.disclosure_fmt.clone()
            } else {
                format_smolstr!("{}\n{}", st.updated_fmt, st.disclosure_fmt)
            };
            Some(TooltipContent::plain(text).with_tabular_nums(true))
        });

        let kpi2 = mount_kpi_card(ctx, kpi_strip);
        let kpi2_title = ctx.mount_text_styled(
            kpi2,
            lang.text("widget.crypto_etf.cumulative_net_flow"),
            header_lbl_ts.clone(),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let kpi2_value = ctx.mount_text_styled(
            kpi2,
            "--",
            kpi_val_ts.clone(),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );

        let kpi3 = mount_kpi_card(ctx, kpi_strip);
        let kpi3_title = ctx.mount_text_styled(
            kpi3,
            lang.text("widget.crypto_etf.col_window"),
            header_lbl_ts.clone(),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let kpi3_value = ctx.mount_text_styled(
            kpi3,
            "--",
            kpi_val_ts.clone(),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let kpi3_sub = ctx.mount_text_styled(
            kpi3,
            "",
            sub_ts.clone(),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );

        let kpi4 = mount_kpi_card(ctx, kpi_strip);
        let kpi4_title = ctx.mount_text_styled(
            kpi4,
            lang.text("widget.crypto_etf.streak"),
            header_lbl_ts,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let kpi4_value = ctx.mount_text_styled(
            kpi4,
            "--",
            kpi_val_ts,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let kpi4_sub = ctx.mount_text_styled(
            kpi4,
            "",
            sub_ts,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );

        let empty_asset_slot = ctx.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_asset_text_root = EmptyState::new(lang.text("error.crypto_etf.no_data"))
            .icon(Some(IconName::Info))
            .mount(ctx, empty_asset_slot);

        let flow_view = Box::new(FlowView::mount(body_root, ctx, lang, &actions));
        let issuers_view = Box::new(IssuersView::mount(
            body_root,
            ctx,
            lang,
            &actions,
            dispatcher.clone(),
        ));

        Self {
            header_leading,
            tab_bar,
            body_root,
            toolbar,
            asset_seg_slot,
            asset_seg,
            asset_select_slot,
            asset_select,
            fund_multi_slot,
            fund_multi,
            fund_option_tickers,
            gran_seg_slot,
            gran_seg,
            gran_select_slot,
            gran_select,
            window_select_slot,
            window_select,
            layers_btn,
            layers_popover: None,
            kpi_strip,
            kpi_cards: [kpi1, kpi2, kpi3, kpi4],
            kpi1_title,
            kpi1_date,
            kpi1_value,
            kpi1_badge_slot,
            kpi1_badge,
            kpi1_badge_visible: false,
            kpi2_title,
            kpi2_value,
            kpi3_title,
            kpi3_value,
            kpi3_sub,
            kpi4_title,
            kpi4_value,
            kpi4_sub,
            kpi_tooltip_state,
            empty_asset_slot,
            empty_asset_text_root,
            flow_view,
            issuers_view,
            ledger_view: None,
            last_locale: lang.current(),
            toolbar_rebuilds: 0,
            last_tickers: Arc::from([]),
            last_asset_narrow: None,
            last_fund_multi_shown: None,
            last_gran_mode: None,
            last_layers_shown: None,
            last_kpi_wrap: None,
            last_kpi_short: None,
            last_kpi_visible: false,
            last_empty_visible: false,
            last_kpi1_date: SmolStr::new_static(""),
            last_kpi3_title: SmolStr::new_static(""),
            last_kpi3_value: SmolStr::new_static(""),
            last_kpi3_sub: SmolStr::new_static(""),
            actions,
            dispatcher,
        }
    }

    pub const fn toolbar_node(&self) -> NodeId {
        self.toolbar
    }

    pub const fn kpi_strip_node(&self) -> NodeId {
        self.kpi_strip
    }

    pub const fn kpi_card_nodes(&self) -> [NodeId; 4] {
        self.kpi_cards
    }

    pub const fn empty_asset_slot(&self) -> NodeId {
        self.empty_asset_slot
    }

    pub const fn toolbar_rebuilds(&self) -> u64 {
        self.toolbar_rebuilds
    }

    pub fn flow(&self) -> &FlowView {
        &self.flow_view
    }

    pub fn flow_mut(&mut self) -> &mut FlowView {
        &mut self.flow_view
    }

    pub fn issuers(&self) -> &IssuersView {
        &self.issuers_view
    }

    pub fn issuers_mut(&mut self) -> &mut IssuersView {
        &mut self.issuers_view
    }

    pub fn ledger(&self) -> Option<&LedgerView> {
        self.ledger_view.as_deref()
    }

    pub fn ledger_mut(&mut self) -> Option<&mut LedgerView> {
        self.ledger_view.as_deref_mut()
    }

    pub fn ensure_ledger(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
    ) -> &mut LedgerView {
        if self.ledger_view.is_none() {
            self.ledger_view = Some(Box::new(LedgerView::mount(
                self.body_root,
                ctx,
                lang,
                &self.actions,
                self.dispatcher.clone(),
            )));
        }
        self.ledger_view.as_deref_mut().expect("ledger mounted")
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    pub fn measure_pane_size(&self, window: &Window) -> (f32, f32) {
        if let Some(geom) = window.node_geometry(self.body_root) {
            let w = geom.world_rect.size.width.value();
            let h = geom.world_rect.size.height.value();
            if w > 1.0 && h > 1.0 {
                return (w, h);
            }
        }
        let vp = window.viewport();
        (vp.width.value(), vp.height.value())
    }

    pub fn set_active_view_stack(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        has_asset_data: bool,
        view: EtfView,
    ) {
        if !has_asset_data {
            self.set_kpi_visible(window, false);
            self.set_empty_visible(window, true);
            self.flow_view.set_visible(window, false);
            self.flow_view.hide_hover_card(window, theme);
            self.issuers_view.set_visible(window, false);
            self.issuers_view.hide_hover_card(window, theme);
            if let Some(ledger) = &self.ledger_view {
                ledger.set_visible(window, false);
            }
            self.dismiss_layers_popover(window);
            return;
        }
        self.set_empty_visible(window, false);
        self.set_kpi_visible(window, view == EtfView::Flow);
        self.flow_view.set_visible(window, view == EtfView::Flow);
        if view != EtfView::Flow {
            self.flow_view.hide_hover_card(window, theme);
            self.dismiss_layers_popover(window);
        }
        self.issuers_view
            .set_visible(window, view == EtfView::Issuers);
        if view != EtfView::Issuers {
            self.issuers_view.hide_hover_card(window, theme);
        }
        if let Some(ledger) = &self.ledger_view {
            ledger.set_visible(window, view == EtfView::Ledger);
        }
    }

    pub fn hide_all_content(&mut self, window: &mut Window, theme: &Theme) {
        self.set_kpi_visible(window, false);
        self.set_empty_visible(window, false);
        self.flow_view.set_visible(window, false);
        self.flow_view.hide_hover_card(window, theme);
        self.issuers_view.set_visible(window, false);
        self.issuers_view.hide_hover_card(window, theme);
        if let Some(ledger) = &self.ledger_view {
            ledger.set_visible(window, false);
        }
        self.dismiss_layers_popover(window);
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        state: ToolbarSyncState<'_>,
    ) {
        self.tab_bar.set_active(window, state.view.index(), theme);
        self.tab_bar.set_disabled(window, state.disabled, theme);

        let asset_narrow = state.pane_w < ASSET_SELECT_BREAKPOINT_W_PX;
        if self.last_asset_narrow != Some(asset_narrow) {
            self.last_asset_narrow = Some(asset_narrow);
            let _ = window.set_layout_style(
                self.asset_seg_slot,
                if asset_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                },
            );
            let _ = window.set_layout_style(
                self.asset_select_slot,
                if asset_narrow {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        self.asset_seg.set_disabled(window, state.disabled, theme);
        self.asset_seg
            .set_selected(window, state.asset.index(), theme);
        self.asset_select
            .set_disabled(window, state.disabled, theme);
        self.asset_select
            .set_selected(window, Some(state.asset.index()), theme);

        if self.last_tickers.as_ref() != state.tickers.as_ref() {
            self.last_tickers = Arc::clone(state.tickers);
            let mut ticker_list = self.fund_option_tickers.borrow_mut();
            ticker_list.clear();
            ticker_list.extend(state.tickers.iter().cloned());
            let opts: Vec<SelectOption> = state
                .tickers
                .iter()
                .map(|t| SelectOption::new(t.clone(), t.clone()))
                .collect();
            let sel = selected_indices_for_funds(state.tickers, state.selected_funds);
            self.fund_multi.set_options(window, opts, sel, theme);
        } else {
            let sel = selected_indices_for_funds(state.tickers, state.selected_funds);
            if self.fund_multi.selected() != sel {
                self.fund_multi.set_selected(window, sel, theme);
            }
        }
        let show_funds = state.view != EtfView::Issuers;
        if self.last_fund_multi_shown != Some(show_funds) {
            self.last_fund_multi_shown = Some(show_funds);
            let _ = window.set_layout_style(
                self.fund_multi_slot,
                if show_funds {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        let fund_dis = state.disabled || state.tickers.is_empty();
        self.fund_multi.set_disabled(window, fund_dis, theme);

        let gran_mode = if state.view == EtfView::Issuers {
            GranControlMode::Hidden
        } else if state.pane_w < GRANULARITY_SELECT_BREAKPOINT_W_PX {
            GranControlMode::Select
        } else {
            GranControlMode::Segmented
        };
        if self.last_gran_mode != Some(gran_mode) {
            self.last_gran_mode = Some(gran_mode);
            let _ = window.set_layout_style(
                self.gran_seg_slot,
                if gran_mode == GranControlMode::Segmented {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            let _ = window.set_layout_style(
                self.gran_select_slot,
                if gran_mode == GranControlMode::Select {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        self.gran_seg.set_disabled(window, state.disabled, theme);
        self.gran_seg
            .set_selected(window, state.granularity.index(), theme);
        self.gran_select.set_disabled(window, state.disabled, theme);
        self.gran_select
            .set_selected(window, Some(state.granularity.index()), theme);

        let win_sel = (!state.window_is_custom).then_some(state.window.index());
        self.window_select
            .set_disabled(window, state.disabled, theme);
        self.window_select.set_selected(window, win_sel, theme);
        let win_lbl = if state.window_is_custom {
            lang.text("widget.crypto_etf.window_custom")
        } else {
            state.window.localized_label(lang)
        };
        window.set_a11y_label(
            self.window_select.root(),
            format_smolstr!("{}: {win_lbl}", lang.text("widget.crypto_etf.time_window")),
        );
        window.set_a11y_value(self.window_select.root(), Some(win_lbl));

        let show_layers = state.view == EtfView::Flow;
        if self.last_layers_shown != Some(show_layers) {
            self.last_layers_shown = Some(show_layers);
            let _ = window.set_layout_style(
                self.layers_btn.root(),
                if show_layers {
                    Button::square_layout(theme.chrome.control_xs)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        self.layers_btn.set_disabled(window, state.disabled, theme);
        self.layers_btn.set_active(
            window,
            !state.disabled && self.layers_popover.is_some(),
            theme,
        );

        if let Some(pop) = self.layers_popover.as_mut() {
            pop.bar_mode_rg
                .set_selected(window, Some(state.bar_mode.index()), theme);
            pop.cum_switch
                .set_checked(window, state.show_cumulative, theme);
            let ma_disabled = state.granularity != EtfGranularity::Daily;
            pop.ma_rg.set_disabled(window, ma_disabled, theme);
            pop.ma_rg
                .set_selected(window, Some(state.ma_period.index()), theme);
        }
    }

    pub fn sync_kpi_strip(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        state: KpiSyncState<'_>,
    ) {
        let wrap = state.pane_w < KPI_WRAP_BREAKPOINT_W_PX;
        let short = state.pane_h < SHORT_KPI_BREAKPOINT_H_PX;
        if self.last_kpi_wrap != Some(wrap) || self.last_kpi_short != Some(short) {
            self.last_kpi_wrap = Some(wrap);
            self.last_kpi_short = Some(short);
            let strip_pad = if short {
                LogicalEdges::xy(px(6.0), px(4.0))
            } else {
                LogicalEdges::xy(theme.spacing.sm, px(6.0))
            };
            if self.last_kpi_visible {
                let _ = window.set_layout_style(
                    self.kpi_strip,
                    LayoutStyle::default()
                        .row()
                        .wrap()
                        .width_percent(1.0)
                        .padding(strip_pad)
                        .gap(px(6.0), px(6.0))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
            }
            for &card in &self.kpi_cards {
                let _ = window.set_layout_style(card, kpi_card_layout(theme, wrap, short));
            }
            let sub_lay = if short {
                LayoutStyle::default().display_none()
            } else {
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0))
            };
            let _ = window.set_layout_style(self.kpi3_sub, sub_lay.clone());
            let _ = window.set_layout_style(self.kpi4_sub, sub_lay);
        }

        let p = theme.palette;
        let tr = lang.translate();
        let proj = state.proj;

        let date_str = proj
            .latest_date
            .map_or_else(|| SmolStr::new_static("--"), format_header_date);
        if self.last_kpi1_date != date_str {
            self.last_kpi1_date = date_str.clone();
            window.set_text(self.kpi1_date, date_str);
        }

        match proj.latest_flow {
            Some(v) => {
                window.set_text_paint_only(self.kpi1_value, format_signed_money(v));
                window.set_text_color(self.kpi1_value, flow_value_color(v, theme));
            }
            None => {
                window.set_text_paint_only(self.kpi1_value, "--");
                window.set_text_color(self.kpi1_value, p.text_muted);
            }
        }

        if let Some((reported, expected)) = proj.partial_disclosure {
            let badge_txt = t!(
                tr,
                "widget.crypto_etf.partial_badge",
                reported = reported,
                expected = expected
            );
            if !self.kpi1_badge_visible {
                self.kpi1_badge_visible = true;
                let _ = window.set_layout_style(
                    self.kpi1_badge_slot,
                    LayoutStyle::default().row().align_center().flex_shrink(0.0),
                );
            }
            self.kpi1_badge
                .set_content(window, badge_txt, BadgeTone::Warning, theme);
        } else if self.kpi1_badge_visible {
            self.kpi1_badge_visible = false;
            let _ = window
                .set_layout_style(self.kpi1_badge_slot, LayoutStyle::default().display_none());
        }

        let updated_time = format_updated_time(state.updated_at_ms, state.time_zone);
        let updated_fmt = t!(tr, "widget.crypto_etf.updated_at", time = updated_time);
        let (rep, exp) = proj.active_counts();
        let disclosure_fmt = if exp == 0 {
            SmolStr::new_static("")
        } else if proj.partial_disclosure.is_some() {
            t!(
                tr,
                "widget.crypto_etf.disclosure_partial",
                reported = rep,
                expected = exp
            )
        } else {
            t!(tr, "widget.crypto_etf.disclosure_complete", count = exp)
        };
        {
            let mut tt = self.kpi_tooltip_state.borrow_mut();
            tt.updated_fmt = updated_fmt;
            tt.disclosure_fmt = disclosure_fmt;
        }

        window.set_text_paint_only(self.kpi2_value, format_signed_money(proj.inception_cum));
        window.set_text_color(self.kpi2_value, flow_value_color(proj.inception_cum, theme));

        self.sync_kpi_window_card(window, theme, lang, state.window);

        let streak = proj.streak;
        let (streak_txt, streak_col, streak_sub) = if streak.direction > 0 {
            (
                t!(tr, "widget.crypto_etf.streak_inflow", count = streak.days),
                theme.market_color(true),
                format_signed_money(streak.cumulative_flow),
            )
        } else if streak.direction < 0 {
            (
                t!(tr, "widget.crypto_etf.streak_outflow", count = streak.days),
                theme.market_color(false),
                format_signed_money(streak.cumulative_flow),
            )
        } else {
            (
                lang.text("widget.crypto_etf.streak_flat"),
                p.text_secondary,
                SmolStr::new_static("--"),
            )
        };
        window.set_text_paint_only(self.kpi4_value, streak_txt);
        window.set_text_color(self.kpi4_value, streak_col);
        window.set_text_paint_only(self.kpi4_sub, streak_sub);
    }

    pub fn sync_kpi_window_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        state: KpiWindowState,
    ) {
        let tr = lang.translate();
        let title_text = if state.is_custom {
            lang.text("widget.crypto_etf.kpi_window_custom")
        } else {
            let win_lbl = state.window.localized_label(lang);
            t!(tr, "widget.crypto_etf.kpi_window_title", window = win_lbl)
        };
        if self.last_kpi3_title != title_text {
            self.last_kpi3_title = title_text.clone();
            window.set_text_paint_only(self.kpi3_title, title_text);
        }
        let win_total = state.summary.total_flow;
        let win_text = format_signed_money(win_total);
        if self.last_kpi3_value != win_text {
            self.last_kpi3_value = win_text.clone();
            window.set_text_paint_only(self.kpi3_value, win_text);
        }
        window.set_text_color(self.kpi3_value, flow_value_color(win_total, theme));
        let avg_val = format_signed_money(state.summary.avg_flow);
        let unit = state.granularity.localized_unit(lang);
        let avg_str = t!(
            tr,
            "widget.crypto_etf.period_avg",
            value = avg_val,
            unit = unit
        );
        if self.last_kpi3_sub != avg_str {
            self.last_kpi3_sub = avg_str.clone();
            window.set_text_paint_only(self.kpi3_sub, avg_str);
        }
    }

    pub fn toggle_layers_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        bar_mode: EtfBarMode,
        show_cumulative: bool,
        ma_period: EtfMaPeriod,
        granularity: EtfGranularity,
    ) {
        if let Some(pop) = self.layers_popover.take() {
            pop.handle.dismiss(ctx.window);
            self.layers_btn.set_active(ctx.window, false, &ctx.theme);
            return;
        }

        let sp = ctx.theme.spacing;
        let mut bar_mode_rg: Option<RadioGroupHandle> = None;
        let mut cum_switch: Option<SwitchHandle> = None;
        let mut ma_rg: Option<RadioGroupHandle> = None;

        let q_dismiss = Rc::clone(&self.actions);
        let q_mode = Rc::clone(&self.actions);
        let q_cum = Rc::clone(&self.actions);
        let q_ma = Rc::clone(&self.actions);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(272.0))
            .padding(LogicalEdges::all(sp.sm))
            .a11y_label(lang.text("widget.crypto_etf.layers"))
            .open_anchored(
                ctx,
                self.layers_btn.root(),
                |c, panel| {
                    let mode_opts: Vec<RadioOption> = EtfBarMode::ALL
                        .iter()
                        .map(|m| RadioOption::new(m.id(), m.localized_label(lang)))
                        .collect();
                    let (_, rg_mode) = SettingRow::new(lang.text("widget.crypto_etf.bar_mode"))
                        .mount_with(c, panel, |c, slot| {
                            RadioGroup::new(mode_opts, Some(bar_mode.index()))
                                .horizontal(true)
                                .size(ControlSize::Xs)
                                .a11y_label(lang.text("widget.crypto_etf.bar_mode"))
                                .mount_with(c, slot, move |idx| {
                                    if let Some(mode) = EtfBarMode::from_index(idx) {
                                        q_mode.borrow_mut().push(ViewAction::SetBarMode(mode));
                                    }
                                })
                        });
                    bar_mode_rg = Some(rg_mode);

                    let (_, sw_cum) =
                        SettingRow::new(lang.text("widget.crypto_etf.cumulative_net_flow"))
                            .mount_with(c, panel, |c, slot| {
                                Switch::new(show_cumulative)
                                    .size(ControlSize::Xs)
                                    .mount_with(c, slot, move || {
                                        q_cum.borrow_mut().push(ViewAction::ToggleShowCumulative);
                                    })
                            });
                    cum_switch = Some(sw_cum);

                    let ma_disabled = granularity != EtfGranularity::Daily;
                    let mut ma_row = SettingRow::new(lang.text("widget.crypto_etf.moving_average"));
                    if ma_disabled {
                        ma_row = ma_row.description(lang.text("widget.crypto_etf.ma_daily_only"));
                    }
                    let ma_opts: Vec<RadioOption> = EtfMaPeriod::ALL
                        .iter()
                        .map(|m| RadioOption::new(m.id(), m.localized_label(lang)))
                        .collect();
                    let (_, rg_ma) = ma_row.mount_with(c, panel, |c, slot| {
                        RadioGroup::new(ma_opts, Some(ma_period.index()))
                            .horizontal(true)
                            .size(ControlSize::Xs)
                            .disabled(ma_disabled)
                            .a11y_label(lang.text("widget.crypto_etf.moving_average"))
                            .mount_with(c, slot, move |idx| {
                                if let Some(ma) = EtfMaPeriod::from_index(idx) {
                                    q_ma.borrow_mut().push(ViewAction::SetMaPeriod(ma));
                                }
                            })
                    });
                    ma_rg = Some(rg_ma);
                },
                Some(Box::new(move |_, _| {
                    q_dismiss
                        .borrow_mut()
                        .push(ViewAction::LayersPopoverDismissed);
                })),
            );

        self.layers_popover = Some(LayersPopoverDom {
            handle,
            bar_mode_rg: bar_mode_rg.expect("bar mode radio group mounted"),
            cum_switch: cum_switch.expect("cum switch mounted"),
            ma_rg: ma_rg.expect("ma radio group mounted"),
        });
        self.layers_btn.set_active(ctx.window, true, &ctx.theme);
    }

    pub fn on_layers_popover_dismissed(&mut self, window: &mut Window, theme: &Theme) {
        self.layers_popover = None;
        self.layers_btn.set_active(window, false, theme);
    }

    pub fn dismiss_layers_popover(&mut self, window: &mut Window) {
        if let Some(pop) = self.layers_popover.take() {
            pop.handle.dismiss(window);
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        sync: ToolbarSyncState<'_>,
    ) {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        ctx.set_visual_style(self.body_root, VisualStyle::default());

        let card_vis = theme.surface_visual(SurfaceRole::SectionCard);
        for &card in &self.kpi_cards {
            ctx.set_visual_style(card, card_vis.clone());
        }
        ctx.window.set_text_color(self.kpi1_title, p.text_muted);
        ctx.window.set_text_color(self.kpi1_date, p.text_muted);
        ctx.window.set_text_color(self.kpi2_title, p.text_muted);
        ctx.window.set_text_color(self.kpi3_title, p.text_muted);
        ctx.window.set_text_color(self.kpi3_sub, p.text_muted);
        ctx.window.set_text_color(self.kpi4_title, p.text_muted);
        ctx.window.set_text_color(self.kpi4_sub, p.text_muted);

        let locale_changed = lang.current() != self.last_locale;
        if locale_changed {
            self.last_locale = lang.current();
            self.toolbar_rebuilds = self.toolbar_rebuilds.wrapping_add(1);
            TOOLBAR_REBUILD_COUNTER.with(|c| c.set(c.get().wrapping_add(1)));

            self.dismiss_layers_popover(ctx.window);

            ctx.clear_children(self.header_leading);
            self.tab_bar =
                mount_view_tabs(ctx, self.header_leading, lang, sync.view, &self.actions);

            ctx.clear_children(self.asset_seg_slot);
            self.asset_seg =
                mount_asset_seg(ctx, self.asset_seg_slot, lang, sync.asset, &self.actions);

            ctx.clear_children(self.gran_seg_slot);
            self.gran_seg = mount_granularity_seg(
                ctx,
                self.gran_seg_slot,
                lang,
                sync.granularity,
                sync.disabled,
                &self.actions,
            );

            ctx.clear_children(self.fund_multi_slot);
            let sel_indices = selected_indices_for_funds(sync.tickers, sync.selected_funds);
            let fund_dis = sync.disabled || sync.tickers.is_empty();
            self.fund_multi = mount_fund_multi(
                ctx,
                self.fund_multi_slot,
                lang,
                sync.tickers,
                &sel_indices,
                fund_dis,
                &self.fund_option_tickers,
                &self.actions,
            );
            self.last_tickers = Arc::clone(sync.tickers);

            ctx.clear_children(self.window_select_slot);
            let active_win = (!sync.window_is_custom).then_some(sync.window);
            self.window_select = mount_window_select(
                ctx,
                self.window_select_slot,
                lang,
                active_win,
                sync.disabled,
                &self.actions,
            );

            let gran_opts: Vec<SelectOption> = EtfGranularity::ALL
                .iter()
                .map(|g| SelectOption::new(g.id(), g.localized_label(lang)))
                .collect();
            self.gran_select.set_options(
                ctx.window,
                gran_opts,
                Some(sync.granularity.index()),
                &theme,
            );

            let layers_lbl = lang.text("widget.crypto_etf.layers");
            ctx.window
                .set_tooltip(self.layers_btn.root(), Some(layers_lbl.clone()));
            ctx.window
                .set_a11y_label(self.layers_btn.root(), layers_lbl);

            ctx.window
                .set_text(self.kpi1_title, lang.text("widget.crypto_etf.latest_flow"));
            ctx.window.set_text(
                self.kpi2_title,
                lang.text("widget.crypto_etf.cumulative_net_flow"),
            );
            ctx.window
                .set_text(self.kpi4_title, lang.text("widget.crypto_etf.streak"));

            ctx.clear_children(self.empty_asset_slot);
            self.empty_asset_text_root = EmptyState::new(lang.text("error.crypto_etf.no_data"))
                .icon(Some(IconName::Info))
                .mount(ctx, self.empty_asset_slot);
        } else {
            self.layers_btn
                .set_tone(ctx.window, ButtonTone::Ghost, &theme);
            self.layers_btn
                .set_tone(ctx.window, ButtonTone::Default, &theme);
        }

        self.flow_view
            .apply_theme_or_locale(ctx.window, &theme, lang, locale_changed);
        self.issuers_view
            .apply_theme_or_locale(ctx, lang, locale_changed);
        if let Some(ledger) = &mut self.ledger_view {
            ledger.apply_theme_or_locale(ctx.window, &theme, lang, locale_changed);
        }
        self.last_kpi3_title = SmolStr::new_static("");
        self.last_kpi3_value = SmolStr::new_static("");
        self.last_kpi3_sub = SmolStr::new_static("");

        self.sync_toolbar(ctx.window, &theme, lang, sync);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.dismiss_layers_popover(window);
        self.flow_view.unmount(window);
        self.issuers_view.unmount(window);
        self.clear_actions();
    }

    fn set_kpi_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_kpi_visible == visible {
            return;
        }
        self.last_kpi_visible = visible;
        let layout = if visible {
            let short = self.last_kpi_short.unwrap_or(false);
            let pad = if short {
                LogicalEdges::xy(px(6.0), px(4.0))
            } else {
                LogicalEdges::xy(px(8.0), px(6.0))
            };
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .padding(pad)
                .gap(px(6.0), px(6.0))
                .flex_shrink(0.0)
                .overflow_hidden()
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.kpi_strip, layout);
    }

    fn set_empty_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_empty_visible == visible {
            return;
        }
        self.last_empty_visible = visible;
        let layout = if visible {
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(px(16.0)))
        } else {
            LayoutStyle::default().display_none()
        };
        let _ = window.set_layout_style(self.empty_asset_slot, layout);
    }
}

fn mount_view_tabs(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: EtfView,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> TabBarHandle {
    let items: Vec<TabItem> = EtfView::ALL
        .iter()
        .map(|v| TabItem::new(v.id(), v.localized_label(lang)))
        .collect();
    let q = Rc::clone(actions);
    TabBar::new(items, active.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .mount_with(ctx, parent, move |idx| {
            if let Some(view) = EtfView::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectView(view));
            }
        })
}

fn mount_asset_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: EtfAsset,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let options: Vec<SegmentedOption> = EtfAsset::ALL
        .iter()
        .map(|a| SegmentedOption::new(a.id(), a.label()))
        .collect();
    let q = Rc::clone(actions);
    SegmentedControl::new(options, active.index())
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.crypto_etf.asset"))
        .mount_with(ctx, parent, move |idx| {
            if let Some(asset) = EtfAsset::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectAsset(asset));
            }
        })
}

fn mount_asset_select(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: EtfAsset,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SelectHandle {
    let options: Vec<SelectOption> = EtfAsset::ALL
        .iter()
        .map(|a| SelectOption::new(a.id(), a.label()))
        .collect();
    let q = Rc::clone(actions);
    let handle = Select::new(options, Some(active.index()))
        .size(ControlSize::Xs)
        .width(px(ASSET_SELECT_WIDTH_PX))
        .popup_min_width(px(84.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::Start)
        .mount_with(ctx, parent, move |idx| {
            if let Some(asset) = EtfAsset::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectAsset(asset));
            }
        });
    ctx.set_a11y(
        handle.root(),
        accesskit::Role::ComboBox,
        lang.text("widget.crypto_etf.asset"),
        Some(SmolStr::new_static(active.label())),
    );
    handle
}

fn mount_fund_multi(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    tickers: &[SmolStr],
    selected: &[usize],
    disabled: bool,
    option_tickers: &Rc<RefCell<Vec<SmolStr>>>,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> MultiSelectHandle {
    {
        let mut list = option_tickers.borrow_mut();
        list.clear();
        list.extend(tickers.iter().cloned());
    }
    let options: Vec<SelectOption> = tickers
        .iter()
        .map(|t| SelectOption::new(t.clone(), t.clone()))
        .collect();
    let q = Rc::clone(actions);
    let ticker_ref = Rc::clone(option_tickers);
    let handle = MultiSelect::new(options, selected.to_vec())
        .size(ControlSize::Xs)
        .width(px(FUND_MULTI_WIDTH_PX))
        .popup_min_width(px(140.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::End)
        .clearable(true)
        .placeholder(lang.text("widget.crypto_etf.all"))
        .disabled(disabled)
        .mount_with(ctx, parent, move |indices| {
            let list = ticker_ref.borrow();
            let chosen: Vec<SmolStr> = indices
                .iter()
                .filter_map(|&i| list.get(i).cloned())
                .collect();
            q.borrow_mut().push(ViewAction::SelectSelectedFunds(chosen));
        });
    ctx.set_a11y(
        handle.root(),
        accesskit::Role::ComboBox,
        lang.text("widget.crypto_etf.fund"),
        None,
    );
    handle
}

fn mount_granularity_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: EtfGranularity,
    disabled: bool,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let options: Vec<SegmentedOption> = EtfGranularity::ALL
        .iter()
        .map(|g| SegmentedOption::new(g.id(), g.localized_label(lang)))
        .collect();
    let q = Rc::clone(actions);
    SegmentedControl::new(options, active.index())
        .size(ControlSize::Xs)
        .disabled(disabled)
        .a11y_label(lang.text("widget.crypto_etf.granularity"))
        .mount_with(ctx, parent, move |idx| {
            if let Some(g) = EtfGranularity::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectGranularity(g));
            }
        })
}

fn mount_granularity_select(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: EtfGranularity,
    disabled: bool,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SelectHandle {
    let options: Vec<SelectOption> = EtfGranularity::ALL
        .iter()
        .map(|g| SelectOption::new(g.id(), g.localized_label(lang)))
        .collect();
    let q = Rc::clone(actions);
    let handle = Select::new(options, Some(active.index()))
        .size(ControlSize::Xs)
        .width(px(GRANULARITY_SELECT_WIDTH_PX))
        .popup_min_width(px(72.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::End)
        .disabled(disabled)
        .mount_with(ctx, parent, move |idx| {
            if let Some(g) = EtfGranularity::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectGranularity(g));
            }
        });
    ctx.set_a11y(
        handle.root(),
        accesskit::Role::ComboBox,
        lang.text("widget.crypto_etf.granularity"),
        Some(active.localized_label(lang)),
    );
    handle
}

fn mount_window_select(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: Option<EtfWindow>,
    disabled: bool,
    actions: &Rc<RefCell<Vec<ViewAction>>>,
) -> SelectHandle {
    let options: Vec<SelectOption> = EtfWindow::ALL
        .iter()
        .map(|w| SelectOption::new(w.id(), w.localized_label(lang)))
        .collect();
    let custom_lbl = lang.text("widget.crypto_etf.window_custom");
    let q = Rc::clone(actions);
    let handle = Select::new(options, active.map(EtfWindow::index))
        .placeholder(custom_lbl.clone())
        .size(ControlSize::Xs)
        .width(px(WINDOW_SELECT_WIDTH_PX))
        .popup_min_width(px(92.0))
        .popup_side(PopupSide::Bottom)
        .popup_align(PopupAlign::End)
        .disabled(disabled)
        .mount_with(ctx, parent, move |idx| {
            if let Some(w) = EtfWindow::from_index(idx) {
                q.borrow_mut().push(ViewAction::SelectWindow(w));
            }
        });
    let active_lbl = active.map_or(custom_lbl, |w| w.localized_label(lang));
    ctx.set_a11y(
        handle.root(),
        accesskit::Role::ComboBox,
        format_smolstr!(
            "{}: {active_lbl}",
            lang.text("widget.crypto_etf.time_window")
        ),
        Some(active_lbl),
    );
    handle
}

fn mount_kpi_card(ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    let pad = LogicalEdges::xy(px(8.0), px(6.0));
    let card = SectionCard::new()
        .padding(pad)
        .gap(px(2.0))
        .mount(ctx, parent);
    ctx.set_layout_style(card, kpi_card_layout(&ctx.theme, false, false));
    card
}

fn kpi_card_layout(theme: &Theme, wrap: bool, short: bool) -> LayoutStyle {
    let pad = if short {
        LogicalEdges::xy(px(6.0), px(4.0))
    } else {
        LogicalEdges::xy(theme.spacing.sm, px(6.0))
    };
    let mut lay = LayoutStyle::default()
        .column()
        .flex_grow(1.0)
        .padding(pad)
        .gap(px(0.0), px(2.0))
        .overflow_hidden();
    if wrap {
        lay = lay.flex_basis(px(136.0)).min_width(px(136.0));
    } else {
        lay = lay.flex_basis(px(0.0)).min_width(px(0.0));
    }
    lay
}

fn selected_indices_for_funds(tickers: &[SmolStr], selected_funds: &[SmolStr]) -> Vec<usize> {
    if selected_funds.is_empty() {
        return Vec::new();
    }
    let mut indices = Vec::with_capacity(selected_funds.len());
    for (i, t) in tickers.iter().enumerate() {
        if selected_funds.iter().any(|s| s == t) {
            indices.push(i);
        }
    }
    indices
}
