use std::rc::Rc;

use i18n::locale::Locale;
use market_model::prediction::PredictionMarket;
use smol_str::SmolStr;
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        icon::IconName,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        select::{Select, SelectHandle, SelectOption},
        surface::Separator,
        tabs::{TabBar, TabBarHandle, TabItem},
        text::{RetainedTextHandle, RetainedTextMode, RetainedTextUpdate},
    },
    interaction::{PopupAlign, PopupId, PopupSide},
    math::{LogicalEdges, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};
use widget::services::LanguageState;

use crate::{
    config::{DetailTab, PredictionMarketTabConfig},
    view::{
        actions::{ActionSink, ChartSurfaceId, ViewAction, push_action, record_detail_panel_mount},
        book::BookView,
        chart_surface::ChartSurface,
        depth::DepthView,
        subpanel::split_toggle_target,
        trades::TradesView,
    },
    viewport::DetailHostMode,
};

const MODAL_MIN_W_PX: f32 = 560.0;
const MODAL_MAX_W_PX: f32 = 640.0;
const MODAL_MIN_H_PX: f32 = 360.0;
const MODAL_MAX_H_PX: f32 = 560.0;
const MODAL_HEADER_AND_DIVIDER_PX: f32 = 45.0;
const MODAL_MIN_BODY_H_PX: f32 = 260.0;

enum DetailLegControl {
    None,
    Segmented(SegmentedControlHandle),
    Select(SelectHandle),
}

struct DetailHeaderDom {
    root: NodeId,
    title_text: RetainedTextHandle,
    dock_toggle_slot: NodeId,
    dock_toggle_btn: ButtonHandle,
    dock_toggle_visible: bool,
    last_dock_toggle_sig: Option<(DetailHostMode, Locale)>,
    close_btn: ButtonHandle,
}

pub struct DetailPanelDom {
    root: NodeId,
    header: Option<DetailHeaderDom>,
    tab_bar_root: NodeId,
    tab_bar_wrap: NodeId,
    tab_bar: TabBarHandle,
    leg_control_slot: NodeId,
    leg_control: DetailLegControl,
    leg_ids_sig: Vec<(SmolStr, SmolStr)>,
    leg_control_visible: bool,
    body_slots: [NodeId; 4],
    active_tab: DetailTab,
    chart: Option<ChartSurface>,
    book: Option<BookView>,
    depth: Option<DepthView>,
    trades: Option<TradesView>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl DetailPanelDom {
    pub(crate) fn mount(
        parent: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        show_header: bool,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        record_detail_panel_mount();
        let theme = ui.theme.clone();
        let sp = theme.spacing;
        let ch = theme.chrome;

        let root = ui.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header = show_header.then(|| {
            let hdr_root = ui.mount_box(
                root,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(ch.pane_toolbar.0 + 1.0))
                    .flex_shrink(0.0)
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let hdr_row = ui.mount_box(
                hdr_root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(ch.pane_toolbar)
                    .flex_shrink(0.0)
                    .padding(LogicalEdges::new(sp.sm, px(0.0), sp.xs, px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(sp.xs, px(0.0))
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let title_ts = detail_header_title_ts(&theme);
            let title_node = ui.mount_text_styled(
                hdr_row,
                SmolStr::new_static(""),
                title_ts.clone(),
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_width(px(0.0))
                    .overflow_hidden(),
            );
            let dock_toggle_slot = ui.mount_box(
                hdr_row,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );
            let (init_dock_icon, init_dock_key) = split_toggle_target(true);
            let init_dock_tip = lang.text(init_dock_key);
            let a_dk = Rc::clone(&actions);
            let d_dk = dispatcher.clone();
            let dock_toggle_btn = Button::icon(init_dock_icon, init_dock_tip.clone())
                .style(ButtonStyle::TintOnly)
                .size(ControlSize::Xs)
                .active(false)
                .tooltip(init_dock_tip)
                .mount_with(ui, dock_toggle_slot, move || {
                    push_action(&a_dk, &d_dk, ViewAction::ToggleDetailInlineDock);
                });
            let close_tip = lang.text("widget.prediction_market.detail_close");
            let a_cl = Rc::clone(&actions);
            let d_cl = dispatcher.clone();
            let close_btn = Button::icon(IconName::Close, close_tip.clone())
                .style(ButtonStyle::TintOnly)
                .size(ControlSize::Xs)
                .tooltip(close_tip)
                .mount_with(ui, hdr_row, move || {
                    push_action(&a_cl, &d_cl, ViewAction::CloseDetailPanel);
                });
            Separator::horizontal().mount(ui, hdr_root);
            DetailHeaderDom {
                root: hdr_root,
                title_text: RetainedTextHandle::adopt(
                    title_node,
                    RetainedTextMode::FixedBox,
                    TextRole::PanelTitle,
                    SmolStr::new_static(""),
                    title_ts,
                ),
                dock_toggle_slot,
                dock_toggle_btn,
                dock_toggle_visible: false,
                last_dock_toggle_sig: None,
                close_btn,
            }
        });

        let tab_bar_root = ui.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(ch.pane_toolbar.0 + 1.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let tab_bar_row = ui.mount_box(
            tab_bar_root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.pane_toolbar)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let tab_bar_wrap = ui.mount_box(
            tab_bar_row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .overflow_scroll(),
            VisualStyle::default(),
        );
        ui.enable_scroll(tab_bar_wrap, ScrollAxes::Horizontal);
        let tab_bar = mount_detail_tab_bar(
            ui,
            tab_bar_wrap,
            lang,
            config.detail_tab,
            &actions,
            &dispatcher,
        );
        let leg_control_slot = ui.mount_box(
            tab_bar_row,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        Separator::horizontal().mount(ui, tab_bar_root);

        let bodies_host = ui.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let body_slots = std::array::from_fn(|idx| {
            ui.mount_box(
                bodies_host,
                detail_body_layout(idx == config.detail_tab.index()),
                VisualStyle::default(),
            )
        });

        Self {
            root,
            header,
            tab_bar_root,
            tab_bar_wrap,
            tab_bar,
            leg_control_slot,
            leg_control: DetailLegControl::None,
            leg_ids_sig: Vec::new(),
            leg_control_visible: false,
            body_slots,
            active_tab: config.detail_tab,
            chart: None,
            book: None,
            depth: None,
            trades: None,
            actions,
            dispatcher,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn active_tab(&self) -> DetailTab {
        self.active_tab
    }

    pub const fn leg_control_slot(&self) -> NodeId {
        self.leg_control_slot
    }

    pub fn header_root(&self) -> Option<NodeId> {
        self.header.as_ref().map(|h| h.root)
    }

    pub const fn tab_bar_root(&self) -> NodeId {
        self.tab_bar_root
    }

    pub fn dock_toggle_button_node(&self) -> Option<NodeId> {
        self.header.as_ref().map(|h| h.dock_toggle_btn.root())
    }

    pub fn close_button_node(&self) -> Option<NodeId> {
        self.header.as_ref().map(|h| h.close_btn.root())
    }

    pub fn sync_dock_toggle(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        mode: DetailHostMode,
        can_toggle: bool,
    ) {
        let Some(hdr) = &mut self.header else {
            return;
        };
        let show =
            can_toggle && matches!(mode, DetailHostMode::DockRight | DetailHostMode::DockBottom);
        if hdr.dock_toggle_visible != show {
            hdr.dock_toggle_visible = show;
            let _ = window.set_layout_style(
                hdr.dock_toggle_slot,
                if show {
                    LayoutStyle::default().row().align_center().flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if show {
            let sig = (mode, lang.current());
            if hdr.last_dock_toggle_sig != Some(sig) {
                hdr.last_dock_toggle_sig = Some(sig);
                let (icon, tip_key) = split_toggle_target(mode == DetailHostMode::DockRight);
                let tip = lang.text(tip_key);
                hdr.dock_toggle_btn.set_icon(window, icon, theme);
                hdr.dock_toggle_btn.set_label(window, tip.clone());
                window.set_tooltip(hdr.dock_toggle_btn.root(), Some(tip));
            }
        }
    }

    pub fn chart(&self) -> Option<&ChartSurface> {
        self.chart.as_ref()
    }

    pub fn chart_mut(&mut self) -> Option<&mut ChartSurface> {
        self.chart.as_mut()
    }

    pub fn book(&self) -> Option<&BookView> {
        self.book.as_ref()
    }

    pub fn book_mut(&mut self) -> Option<&mut BookView> {
        self.book.as_mut()
    }

    pub fn depth(&self) -> Option<&DepthView> {
        self.depth.as_ref()
    }

    pub fn depth_mut(&mut self) -> Option<&mut DepthView> {
        self.depth.as_mut()
    }

    pub fn trades(&self) -> Option<&TradesView> {
        self.trades.as_ref()
    }

    pub fn trades_mut(&mut self) -> Option<&mut TradesView> {
        self.trades.as_mut()
    }

    pub fn ensure_tab_mounted(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        tab: DetailTab,
    ) {
        let slot = self.body_slots[tab.index()];
        match tab {
            DetailTab::YesNoChart if self.chart.is_none() => {
                let ch = ChartSurface::mount(
                    slot,
                    ChartSurfaceId::Detail,
                    ui,
                    lang,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                );
                ch.set_ruler_mode_flag(config.ruler_active);
                self.chart = Some(ch);
            }
            DetailTab::Book if self.book.is_none() => {
                self.book = Some(BookView::mount(
                    slot,
                    ui,
                    lang,
                    config,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            DetailTab::Depth if self.depth.is_none() => {
                self.depth = Some(DepthView::mount(
                    slot,
                    ui,
                    lang,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            DetailTab::Trades if self.trades.is_none() => {
                self.trades = Some(TradesView::mount(
                    slot,
                    ui,
                    lang,
                    config,
                    Rc::clone(&self.actions),
                    self.dispatcher.clone(),
                ));
            }
            _ => {}
        }
    }

    pub fn sync_tab_and_market(
        &mut self,
        ui: &mut UiContext<'_>,
        market: Option<&PredictionMarket>,
        tab: DetailTab,
        detail_leg_id: Option<&str>,
        translated_market_label: Option<&str>,
    ) {
        let theme = ui.theme.clone();
        if self.active_tab != tab {
            let prev = self.active_tab.index();
            let next = tab.index();
            self.active_tab = tab;
            let _ = ui
                .window
                .set_layout_style(self.body_slots[prev], detail_body_layout(false));
            let _ = ui
                .window
                .set_layout_style(self.body_slots[next], detail_body_layout(true));
            if prev == DetailTab::YesNoChart.index()
                && let Some(ch) = &mut self.chart
            {
                ch.clear_hover(ui.window, &theme);
                ch.suspend_loading(ui.window);
            }
            if prev == DetailTab::Book.index()
                && let Some(b) = &mut self.book
            {
                b.hide_hover(ui.window, &theme);
                b.suspend_loading(ui.window);
            }
            if prev == DetailTab::Depth.index()
                && let Some(d) = &mut self.depth
            {
                d.clear_hover(ui.window);
                d.suspend_loading(ui.window);
            }
            if prev == DetailTab::Trades.index()
                && let Some(t) = &mut self.trades
            {
                t.suspend_loading(ui.window);
            }
        }
        self.tab_bar.set_active(ui.window, tab.index(), &theme);

        if let Some(hdr) = &mut self.header {
            let title = match (translated_market_label, market) {
                (Some(t), _) if !t.is_empty() => SmolStr::new(t),
                (_, Some(m)) => m.label.clone(),
                _ => SmolStr::new_static(""),
            };
            let outcome = hdr.title_text.set_text_content(
                ui.window,
                TextContent::styled(title.clone(), detail_header_title_ts(&theme)),
            );
            if outcome != RetainedTextUpdate::Unchanged {
                ui.window.set_tooltip_when_truncated(
                    hdr.title_text.node(),
                    hdr.title_text.node(),
                    Some(title),
                );
            }
        }

        let legs: Vec<(SmolStr, SmolStr)> = market
            .map(|m| {
                m.legs
                    .iter()
                    .map(|l| (l.leg.leg_id.clone(), l.label.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let show_legs =
            matches!(tab, DetailTab::Book | DetailTab::Depth | DetailTab::Trades) && legs.len() > 1;
        if self.leg_control_visible != show_legs {
            self.leg_control_visible = show_legs;
            if !show_legs && let DetailLegControl::Select(sel) = &mut self.leg_control {
                let _ = sel.close(ui.window);
            }
            let _ = ui.window.set_layout_style(
                self.leg_control_slot,
                leg_control_slot_layout(show_legs, theme.spacing.xs),
            );
        }

        let sel_idx = detail_leg_id
            .and_then(|fid| legs.iter().position(|(id, _)| id.as_str() == fid))
            .unwrap_or(0);

        if self.leg_ids_sig != legs {
            if let DetailLegControl::Select(sel) = &mut self.leg_control {
                let _ = sel.close(ui.window);
            }
            self.leg_ids_sig = legs.clone();
            ui.clear_children(self.leg_control_slot);
            if legs.len() <= 1 {
                self.leg_control = DetailLegControl::None;
            } else if legs.len() <= 3 {
                let opts: Vec<SegmentedOption> = legs
                    .iter()
                    .map(|(id, lbl)| SegmentedOption::new(id.clone(), lbl.clone()))
                    .collect();
                let ids: Vec<SmolStr> = legs.iter().map(|(id, _)| id.clone()).collect();
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                let handle = SegmentedControl::new(opts, sel_idx.min(legs.len() - 1))
                    .size(ControlSize::Xs)
                    .mount_with(ui, self.leg_control_slot, move |idx| {
                        if let Some(leg_id) = ids.get(idx) {
                            push_action(&a, &d, ViewAction::SelectDetailLeg(leg_id.clone()));
                        }
                    });
                self.leg_control = DetailLegControl::Segmented(handle);
            } else {
                let opts: Vec<SelectOption> = legs
                    .iter()
                    .map(|(id, lbl)| SelectOption::new(id.clone(), lbl.clone()))
                    .collect();
                let ids: Vec<SmolStr> = legs.iter().map(|(id, _)| id.clone()).collect();
                let a = Rc::clone(&self.actions);
                let d = self.dispatcher.clone();
                let handle = Select::new(opts, Some(sel_idx.min(legs.len() - 1)))
                    .size(ControlSize::Xs)
                    .fit_content(true)
                    .popup_min_width(px(120.0))
                    .popup_side(PopupSide::Bottom)
                    .popup_align(PopupAlign::End)
                    .mount_with(ui, self.leg_control_slot, move |idx| {
                        if let Some(leg_id) = ids.get(idx) {
                            push_action(&a, &d, ViewAction::SelectDetailLeg(leg_id.clone()));
                        }
                    });
                self.leg_control = DetailLegControl::Select(handle);
            }
        } else {
            match &mut self.leg_control {
                DetailLegControl::None => {}
                DetailLegControl::Segmented(seg) => {
                    seg.set_selected(ui.window, sel_idx, &theme);
                }
                DetailLegControl::Select(sel) => {
                    sel.set_selected(ui.window, Some(sel_idx), &theme);
                }
            }
        }
    }

    pub fn clear_hover_and_popups(&mut self, window: &mut Window, theme: &Theme) {
        if let DetailLegControl::Select(sel) = &mut self.leg_control {
            let _ = sel.close(window);
        }
        if let Some(ch) = &mut self.chart {
            ch.clear_hover(window, theme);
        }
        if let Some(b) = &mut self.book {
            b.hide_hover(window, theme);
        }
        if let Some(d) = &mut self.depth {
            d.clear_hover(window);
        }
    }

    pub fn apply_theme_or_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
    ) {
        let theme = ui.theme.clone();
        if let Some(hdr) = &mut self.header {
            hdr.title_text.invalidate_style();
            hdr.dock_toggle_btn.sync_theme(ui.window, &theme);
            hdr.last_dock_toggle_sig = None;
            hdr.close_btn.sync_theme(ui.window, &theme);
            let close_tip = lang.text("widget.prediction_market.detail_close");
            hdr.close_btn.set_label(ui.window, close_tip.clone());
            ui.window.set_tooltip(hdr.close_btn.root(), Some(close_tip));
        }
        ui.clear_children(self.tab_bar_wrap);
        self.tab_bar = mount_detail_tab_bar(
            ui,
            self.tab_bar_wrap,
            lang,
            self.active_tab,
            &self.actions,
            &self.dispatcher,
        );
        match &mut self.leg_control {
            DetailLegControl::Segmented(seg) => seg.sync_theme(ui.window, &theme),
            DetailLegControl::Select(sel) => {
                let _ = sel.close(ui.window);
            }
            DetailLegControl::None => {}
        }
        if let Some(ch) = &mut self.chart {
            ch.apply_theme_or_locale(ui, lang);
        }
        if let Some(b) = &mut self.book {
            b.apply_theme_or_locale(ui, lang, config);
        }
        if let Some(d) = &mut self.depth {
            d.apply_theme_or_locale(ui, lang);
        }
        if let Some(t) = &mut self.trades {
            t.apply_theme_or_locale(ui, lang, config);
        }
    }

    pub fn suspend_loading(&mut self, window: &mut Window) {
        if let Some(ch) = &mut self.chart {
            ch.suspend_loading(window);
        }
        if let Some(b) = &mut self.book {
            b.suspend_loading(window);
        }
        if let Some(d) = &mut self.depth {
            d.suspend_loading(window);
        }
        if let Some(t) = &mut self.trades {
            t.suspend_loading(window);
        }
    }

    pub fn suspend_inactive_tab_loading(&mut self, window: &mut Window, active: DetailTab) {
        if active != DetailTab::YesNoChart
            && let Some(ch) = &mut self.chart
        {
            ch.suspend_loading(window);
        }
        if active != DetailTab::Book
            && let Some(b) = &mut self.book
        {
            b.suspend_loading(window);
        }
        if active != DetailTab::Depth
            && let Some(d) = &mut self.depth
        {
            d.suspend_loading(window);
        }
        if active != DetailTab::Trades
            && let Some(t) = &mut self.trades
        {
            t.suspend_loading(window);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        if let DetailLegControl::Select(sel) = &mut self.leg_control {
            let _ = sel.close(window);
        }
        if let Some(ch) = &mut self.chart {
            ch.unmount(window);
        }
        if let Some(b) = &mut self.book {
            b.unmount(window);
        }
        if let Some(d) = &mut self.depth {
            d.suspend_loading(window);
        }
        if let Some(t) = &mut self.trades {
            t.unmount(window);
        }
        self.chart = None;
        self.book = None;
        self.depth = None;
        self.trades = None;
    }
}

pub struct ModalDetailDom {
    modal: ModalHandle,
    body_host: NodeId,
    detail: DetailPanelDom,
    last_modal_size: (f32, f32),
}

impl ModalDetailDom {
    pub(crate) fn open(
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &PredictionMarketTabConfig,
        title: SmolStr,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let (modal_w, modal_h) = modal_bounds_for_viewport(ui.window);
        let body_h = modal_body_height(modal_h);
        let a_dis = Rc::clone(&actions);
        let d_dis = dispatcher.clone();
        let modal = ModalShell::new(title)
            .preset(ModalPreset::Form)
            .width(px(modal_w))
            .max_height(px(modal_h))
            .flush_body(true)
            .animate_enter(false)
            .mount(
                ui,
                Some(Box::new(move |pid, _win| {
                    push_action(&a_dis, &d_dis, ViewAction::DetailModalDismissed(pid));
                })),
            );
        let body_host = ui.mount_box(
            modal.body(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .height(px(body_h))
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let detail = DetailPanelDom::mount(body_host, ui, lang, config, false, actions, dispatcher);
        Self {
            modal,
            body_host,
            detail,
            last_modal_size: (modal_w, modal_h),
        }
    }

    pub const fn modal_id(&self) -> PopupId {
        self.modal.id()
    }

    pub const fn modal_panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn detail(&self) -> &DetailPanelDom {
        &self.detail
    }

    pub fn detail_mut(&mut self) -> &mut DetailPanelDom {
        &mut self.detail
    }

    pub fn sync_viewport(&mut self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let (modal_w, modal_h) = modal_bounds_for_viewport(window);
        let (last_w, last_h) = self.last_modal_size;
        if (modal_w - last_w).abs() > 0.5 || (modal_h - last_h).abs() > 0.5 {
            self.last_modal_size = (modal_w, modal_h);
            let _ = window.set_layout_style(
                self.modal.panel(),
                LayoutStyle::default()
                    .column()
                    .width(px(modal_w))
                    .max_size(px(modal_w), px(modal_h))
                    .overflow_hidden(),
            );
            let body_h = modal_body_height(modal_h);
            let _ = window.set_layout_style(
                self.body_host,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(body_h))
                    .min_size(px(0.0), px(0.0))
                    .overflow_hidden(),
            );
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.detail.unmount(window);
        if window.is_alive(self.modal.panel()) {
            let _ = window.close_overlay_immediately(self.modal.id());
        }
    }
}

fn modal_bounds_for_viewport(window: &Window) -> (f32, f32) {
    let vp = window.viewport();
    let vw = if vp.width.0.is_finite() && vp.width.0 > 0.0 {
        vp.width.0
    } else {
        MODAL_MAX_W_PX
    };
    let vh = if vp.height.0.is_finite() && vp.height.0 > 0.0 {
        vp.height.0
    } else {
        MODAL_MAX_H_PX
    };
    let modal_w = clamp_f32(vw - 32.0, MODAL_MIN_W_PX, MODAL_MAX_W_PX);
    let modal_h = clamp_f32(vh - 48.0, MODAL_MIN_H_PX, MODAL_MAX_H_PX);
    (modal_w, modal_h)
}

fn modal_body_height(modal_h: f32) -> f32 {
    (modal_h - MODAL_HEADER_AND_DIVIDER_PX).max(MODAL_MIN_BODY_H_PX)
}

fn mount_detail_tab_bar(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: DetailTab,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TabBarHandle {
    let items = vec![
        TabItem::new(
            "yes_no_chart",
            lang.text("widget.prediction_market.tab_yes_no_chart"),
        ),
        TabItem::new("book", lang.text("widget.prediction_market.tab_book")),
        TabItem::new("depth", lang.text("widget.prediction_market.tab_depth")),
        TabItem::new("trades", lang.text("widget.prediction_market.tab_trades")),
    ];
    let a = Rc::clone(actions);
    let d = dispatcher.clone();
    TabBar::new(items, active.index())
        .size(ControlSize::Xs)
        .flush_bottom(true)
        .fit_content(true)
        .mount_with(ui, parent, move |idx| {
            push_action(
                &a,
                &d,
                ViewAction::SelectDetailTab(DetailTab::from_index(idx)),
            );
        })
}

fn leg_control_slot_layout(shown: bool, gap_x: ui::math::LogicalPx) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .align_center()
        .gap(gap_x, px(0.0))
        .flex_shrink(0.0);
    if shown { base } else { base.display_none() }
}

fn detail_body_layout(active: bool) -> LayoutStyle {
    let base = LayoutStyle::default()
        .column()
        .fill()
        .min_size(px(0.0), px(0.0))
        .overflow_hidden();
    if active { base } else { base.display_none() }
}

fn detail_header_title_ts(theme: &Theme) -> TextStyle {
    let mut ts = theme.text_style(TextRole::PanelTitle, theme.palette.text_primary);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}
