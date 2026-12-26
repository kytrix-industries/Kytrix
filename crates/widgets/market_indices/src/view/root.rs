use std::{cell::Cell, rc::Rc};

use i18n::locale::Locale;
use time::UtcOffset;
use ui::{
    app::Window,
    controls::menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalPoint, LogicalSize, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    config::MarketIndicesView,
    engine::{MarketIndicesEngine, SelectorDraft},
    flash::TickFlashTracker,
    model::TopicIdx,
    scene::SparklineCache,
    view::{
        actions::{ActionSink, DragSurfaceKind, ViewAction, push_action},
        chrome::ChromeDom,
        compare::{CompareSyncOptions, CompareViewDom},
        grid::{GridSyncOptions, GridViewDom},
        heatmap::{HeatmapSyncOptions, HeatmapViewDom},
        inspector::{InspectorDom, InspectorPresentation},
        preview_card::PreviewCardDom,
        selector::SelectorModalDom,
        table::{TableSyncOptions, TableViewDom},
    },
};

#[derive(Clone, Copy, Debug)]
pub struct DragState {
    pub source: TopicIdx,
    pub kind: DragSurfaceKind,
    pub band_idx: usize,
    pub source_vis_pos: usize,
    pub target_vis_pos: usize,
}

pub struct MarketIndicesRootView {
    actions: ActionSink,
    dispatcher: Dispatcher,
    chrome: ChromeDom,
    view_stage: NodeId,
    stage_size_cell: Rc<Cell<LogicalSize>>,
    grid: GridViewDom,
    table: TableViewDom,
    heatmap: HeatmapViewDom,
    compare: CompareViewDom,
    inspector: InspectorDom,
    preview_card: PreviewCardDom,
    selector: Option<SelectorModalDom>,
    context_menu: Option<MenuHandle>,
    context_menu_topic: Option<TopicIdx>,
    drag: Option<DragState>,
    grid_scroll_px: f32,
    table_scroll_px: f32,
    movers_scroll_px: f32,
    hovered_topic: Option<TopicIdx>,
    body_w: f32,
}

impl MarketIndicesRootView {
    pub fn mount(
        header_slot: NodeId,
        body_slot: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        dispatcher: Dispatcher,
    ) -> Self {
        let actions: ActionSink = Rc::new(std::cell::RefCell::new(Vec::with_capacity(16)));
        let chrome = ChromeDom::mount(
            header_slot,
            body_slot,
            ctx,
            lang,
            &engine.config,
            &actions,
            &dispatcher,
        );

        let view_stage = ctx.mount_box(
            chrome.content_host(),
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let stage_size_cell = Rc::new(Cell::new(LogicalSize::ZERO));
        let ss_stage = Rc::clone(&stage_size_cell);
        let stage_last_size: Rc<Cell<(f32, f32)>> = Rc::new(Cell::new((0.0, 0.0)));
        let a_stage = Rc::clone(&actions);
        let d_stage = dispatcher.clone();
        ctx.window.on_layout_change(view_stage, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            let (pw, ph) = stage_last_size.get();
            if w.is_finite()
                && h.is_finite()
                && w > 1.0
                && h > 1.0
                && ((w - pw).abs() > 0.5 || (h - ph).abs() > 0.5)
            {
                stage_last_size.set((w, h));
                ss_stage.set(geom.world_rect.size);
                push_action(&a_stage, &d_stage, ViewAction::ComparePlotResized);
            }
        });

        let mut grid = GridViewDom::mount(view_stage, ctx, lang, &actions, &dispatcher);
        let mut table = TableViewDom::mount(view_stage, ctx, lang, &actions, &dispatcher);
        let mut heatmap = HeatmapViewDom::mount(view_stage, ctx, lang, &actions, &dispatcher);
        let mut compare = CompareViewDom::mount(view_stage, ctx, lang, &actions, &dispatcher);

        grid.attach_escape_handler(ctx.window, chrome.body_root());
        table.attach_escape_handler(ctx.window, chrome.body_root());

        let active_view = engine.config.view;
        grid.set_visible(ctx.window, active_view == MarketIndicesView::Grid);
        table.set_visible(ctx.window, active_view == MarketIndicesView::Table);
        heatmap.set_visible(ctx.window, active_view == MarketIndicesView::Heatmap);
        compare.set_visible(ctx.window, active_view == MarketIndicesView::Compare);

        let inspector = InspectorDom::mount(
            chrome.content_host(),
            chrome.body_root(),
            ctx,
            lang,
            &actions,
            &dispatcher,
        );
        let preview_card = PreviewCardDom::mount(ctx, lang);

        let initial_w = ctx.window.node_screen_rect(chrome.body_root()).size.width.0;
        let body_w = if initial_w > 1.0 {
            initial_w
        } else {
            ctx.window.viewport().width.0
        };

        Self {
            actions,
            dispatcher,
            chrome,
            view_stage,
            stage_size_cell,
            grid,
            table,
            heatmap,
            compare,
            inspector,
            preview_card,
            selector: None,
            context_menu: None,
            context_menu_topic: None,
            drag: None,
            grid_scroll_px: 0.0,
            table_scroll_px: 0.0,
            movers_scroll_px: 0.0,
            hovered_topic: None,
            body_w,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.clear();
        let mut guard = self.actions.borrow_mut();
        out.append(&mut *guard);
    }

    pub const fn chrome(&self) -> &ChromeDom {
        &self.chrome
    }

    pub fn chrome_mut(&mut self) -> &mut ChromeDom {
        &mut self.chrome
    }

    pub const fn grid(&self) -> &GridViewDom {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut GridViewDom {
        &mut self.grid
    }

    pub const fn table(&self) -> &TableViewDom {
        &self.table
    }

    pub fn table_mut(&mut self) -> &mut TableViewDom {
        &mut self.table
    }

    pub const fn heatmap(&self) -> &HeatmapViewDom {
        &self.heatmap
    }

    pub fn heatmap_mut(&mut self) -> &mut HeatmapViewDom {
        &mut self.heatmap
    }

    pub const fn compare(&self) -> &CompareViewDom {
        &self.compare
    }

    pub fn compare_mut(&mut self) -> &mut CompareViewDom {
        &mut self.compare
    }

    pub const fn inspector(&self) -> &InspectorDom {
        &self.inspector
    }

    pub fn inspector_mut(&mut self) -> &mut InspectorDom {
        &mut self.inspector
    }

    pub const fn preview_card(&self) -> &PreviewCardDom {
        &self.preview_card
    }

    pub fn preview_card_mut(&mut self) -> &mut PreviewCardDom {
        &mut self.preview_card
    }

    pub fn selector(&self) -> Option<&SelectorModalDom> {
        self.selector.as_ref()
    }

    pub fn selector_mut(&mut self) -> Option<&mut SelectorModalDom> {
        self.selector.as_mut()
    }

    pub const fn view_stage_node(&self) -> NodeId {
        self.view_stage
    }

    pub const fn body_w(&self) -> f32 {
        self.body_w
    }

    pub fn set_body_w(&mut self, w: f32) {
        if w.is_finite() && w > 1.0 {
            self.body_w = w;
        }
    }

    pub const fn grid_scroll_px(&self) -> f32 {
        self.grid_scroll_px
    }

    pub fn set_grid_scroll_px(&mut self, px: f32) {
        self.grid_scroll_px = px.max(0.0);
    }

    pub const fn table_scroll_px(&self) -> f32 {
        self.table_scroll_px
    }

    pub fn set_table_scroll_px(&mut self, px: f32) {
        self.table_scroll_px = px.max(0.0);
    }

    pub const fn movers_scroll_px(&self) -> f32 {
        self.movers_scroll_px
    }

    pub fn set_movers_scroll_px(&mut self, px: f32) {
        self.movers_scroll_px = px.max(0.0);
    }

    pub const fn hovered_topic(&self) -> Option<TopicIdx> {
        self.hovered_topic
    }

    pub fn set_hovered_topic(&mut self, topic: Option<TopicIdx>) {
        self.hovered_topic = topic;
    }

    pub const fn drag_state(&self) -> Option<DragState> {
        self.drag
    }

    pub fn set_drag_state(&mut self, drag: Option<DragState>) {
        self.drag = drag;
    }

    pub fn is_hover_frozen(&self, window: &Window) -> bool {
        self.hovered_topic.is_some()
            || self.drag.is_some()
            || self.is_context_menu_open(window)
            || self.table.is_hover_or_drag_active()
    }

    pub fn is_context_menu_open(&self, window: &Window) -> bool {
        self.context_menu
            .as_ref()
            .is_some_and(|m| window.is_alive(m.panel()))
    }

    pub fn context_menu_node(&self, window: &Window) -> Option<NodeId> {
        self.context_menu
            .as_ref()
            .filter(|m| window.is_alive(m.panel()))
            .map(|m| m.panel())
    }

    pub fn reconcile_closed_popups(&mut self, window: &Window) -> bool {
        if let Some(menu) = &self.context_menu
            && !window.is_alive(menu.panel())
        {
            self.context_menu = None;
            self.context_menu_topic = None;
            return true;
        }
        false
    }

    pub fn close_context_menu(&mut self, window: &mut Window) {
        if let Some(menu) = self.context_menu.take() {
            menu.close(window);
        }
        self.context_menu_topic = None;
    }

    pub fn toggle_overflow_popover(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
    ) {
        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let body_w = self.body_w;
        self.chrome
            .toggle_overflow_popover(ctx, lang, engine, body_w, &actions, &dispatcher);
    }

    pub fn open_context_menu(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        topic: TopicIdx,
        pos: LogicalPoint,
    ) {
        let Some(rec) = engine.topic(topic) else {
            return;
        };
        self.close_context_menu(ctx.window);
        self.preview_card.hide(ctx.window, &ctx.theme);

        let pin_entry = MenuItem::new(
            "ctx_pin",
            lang.text(if rec.pinned {
                "widget.market_indices.context.unpin"
            } else {
                "widget.market_indices.context.pin"
            }),
        )
        .icon(if rec.pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        });

        let compare_entry = MenuItem::new(
            "ctx_compare",
            lang.text(if rec.in_compare {
                "widget.market_indices.context.remove_compare"
            } else {
                "widget.market_indices.context.add_compare"
            }),
        )
        .icon(IconName::LineChart);

        let entries = vec![
            MenuEntry::Item(
                MenuItem::new(
                    "ctx_inspect",
                    lang.text("widget.market_indices.context.inspect"),
                )
                .icon(IconName::Info),
            ),
            MenuEntry::Item(pin_entry),
            MenuEntry::Item(compare_entry),
            MenuEntry::Item(
                MenuItem::new(
                    "ctx_copy_code",
                    lang.text("widget.market_indices.context.copy_code"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Item(
                MenuItem::new(
                    "ctx_copy_summary",
                    lang.text("widget.market_indices.context.copy_summary"),
                )
                .icon(IconName::Copy),
            ),
            MenuEntry::Divider,
            MenuEntry::Item(
                MenuItem::new(
                    "ctx_remove",
                    lang.text("widget.market_indices.context.remove"),
                )
                .icon(IconName::Trash)
                .danger(true),
            ),
        ];

        let actions = Rc::clone(&self.actions);
        let dispatcher = self.dispatcher.clone();
        let handle = ContextMenu::new(entries)
            .min_width(px(196.0))
            .open_at(ctx, pos, move |id| {
                let act = match id.as_str() {
                    "ctx_inspect" => Some(ViewAction::InspectTopic(topic)),
                    "ctx_pin" => Some(ViewAction::TogglePin(topic)),
                    "ctx_compare" => Some(ViewAction::ToggleCompare(topic)),
                    "ctx_copy_code" => Some(ViewAction::CopyCode(topic)),
                    "ctx_copy_summary" => Some(ViewAction::CopySummary(topic)),
                    "ctx_remove" => Some(ViewAction::RemoveTopic(topic)),
                    _ => None,
                };
                if let Some(a) = act {
                    push_action(&actions, &dispatcher, a);
                }
            });
        self.context_menu = Some(handle);
        self.context_menu_topic = Some(topic);
    }

    pub fn open_selector(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &MarketIndicesEngine,
        draft: &SelectorDraft,
        animate_enter: bool,
    ) {
        self.close_context_menu(ctx.window);
        self.chrome.dismiss_overflow_popover(ctx.window, &ctx.theme);
        self.preview_card.hide(ctx.window, &ctx.theme);
        if let Some(prev) = self.selector.take() {
            prev.close_immediately(ctx.window);
        }
        let dom = SelectorModalDom::open(
            ctx,
            lang,
            engine,
            draft,
            animate_enter,
            &self.actions,
            &self.dispatcher,
        );
        self.selector = Some(dom);
    }

    pub fn close_selector(&mut self, window: &mut Window, restore_focus: bool) {
        if let Some(dom) = self.selector.take() {
            dom.close_immediately(window);
            if restore_focus {
                let target = self.chrome.choose_btn_node();
                if window.is_alive(target) {
                    let _ = window.focus_node(target, false);
                }
            }
        }
    }

    pub fn sync_visible_view_only(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        scene: &mut SparklineCache,
        flash: &mut TickFlashTracker,
        offset: UtcOffset,
        now_s: f64,
        reduce_motion: bool,
    ) {
        let view = engine.config.view;
        self.grid
            .set_visible(ctx.window, view == MarketIndicesView::Grid);
        self.table
            .set_visible(ctx.window, view == MarketIndicesView::Table);
        self.heatmap
            .set_visible(ctx.window, view == MarketIndicesView::Heatmap);
        self.compare
            .set_visible(ctx.window, view == MarketIndicesView::Compare);

        let r = ctx.window.node_screen_rect(self.view_stage);
        let stage_size = if r.size.is_finite() && r.size.width.0 > 1.0 && r.size.height.0 > 1.0 {
            r.size
        } else {
            self.stage_size_cell.get()
        };

        let drag_tuple = self
            .drag
            .map(|d| (d.source, d.band_idx, d.source_vis_pos, d.target_vis_pos));

        match view {
            MarketIndicesView::Grid => {
                self.grid.sync(
                    ctx,
                    lang,
                    engine,
                    scene,
                    flash,
                    GridSyncOptions {
                        scroll_px: self.grid_scroll_px,
                        now_s,
                        reduce_motion,
                        dragging: drag_tuple
                            .filter(|_| self.drag.is_some_and(|d| d.kind == DragSurfaceKind::Grid)),
                        stage_size,
                    },
                );
                self.grid_scroll_px = self.grid_scroll_px.min(self.grid.max_scroll_px());
            }
            MarketIndicesView::Table => {
                self.table.sync(
                    ctx,
                    lang,
                    engine,
                    scene,
                    flash,
                    TableSyncOptions {
                        scroll_px: self.table_scroll_px,
                        now_s,
                        reduce_motion,
                        offset,
                        dragging: drag_tuple.filter(|_| {
                            self.drag.is_some_and(|d| d.kind == DragSurfaceKind::Table)
                        }),
                        stage_size,
                    },
                );
                self.table_scroll_px = self.table_scroll_px.min(self.table.max_scroll_px());
            }
            MarketIndicesView::Heatmap => {
                self.heatmap.sync(
                    ctx,
                    lang,
                    engine,
                    HeatmapSyncOptions {
                        now_ms: (now_s * 1000.0) as i64,
                        hovered_topic: self.hovered_topic,
                        stage_size,
                    },
                );
            }
            MarketIndicesView::Compare => {
                self.compare.sync(
                    ctx,
                    lang,
                    engine,
                    CompareSyncOptions {
                        scroll_px: self.movers_scroll_px,
                        offset,
                        stage_size,
                    },
                );
                self.movers_scroll_px = self.movers_scroll_px.min(self.compare.max_scroll_px());
            }
        }
    }

    pub fn sync_all(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        scene: &mut SparklineCache,
        flash: &mut TickFlashTracker,
        inspected: InspectorPresentation,
        draft: Option<&SelectorDraft>,
        offset: UtcOffset,
        now_sec: i64,
        now_s: f64,
        reduce_motion: bool,
    ) {
        self.chrome.sync(ctx, lang, engine, self.body_w);
        self.inspector
            .sync(ctx, lang, engine, inspected, offset, now_sec);
        self.sync_visible_view_only(
            ctx,
            lang,
            engine,
            scene,
            flash,
            offset,
            now_s,
            reduce_motion,
        );
        if let (Some(sel), Some(dr)) = (&mut self.selector, draft) {
            sel.sync(ctx, lang, engine, dr);
        }
        let theme = ctx.theme.clone();
        self.preview_card
            .refresh_if_visible(ctx.window, &theme, lang, engine, offset, now_sec);
    }

    pub fn on_theme_or_locale(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &mut MarketIndicesEngine,
        scene: &mut SparklineCache,
        flash: &mut TickFlashTracker,
        inspected: InspectorPresentation,
        draft: Option<&SelectorDraft>,
        offset: UtcOffset,
        now_sec: i64,
        now_s: f64,
        reduce_motion: bool,
    ) {
        self.close_context_menu(ctx.window);
        scene.clear();
        self.chrome
            .on_theme_or_locale(ctx, lang, engine, self.body_w);
        self.grid.on_theme_or_locale(ctx, lang, engine);
        self.table.on_theme_or_locale(ctx, lang, engine);
        self.heatmap.on_theme_or_locale(ctx, lang);
        self.compare.on_theme_or_locale(ctx, lang, engine);
        self.inspector
            .on_theme_or_locale(ctx, lang, engine, inspected, offset, now_sec);
        let theme = ctx.theme.clone();
        self.preview_card
            .on_theme_or_locale(ctx.window, &theme, lang, engine, offset, now_sec);

        if self.selector.is_some()
            && let Some(dr) = draft
        {
            self.open_selector(ctx, lang, engine, dr, false);
        }

        let is_zh = lang.current() == Locale::ZhCn;
        engine.project(is_zh, (now_s * 1000.0) as i64, false);
        self.sync_all(
            ctx,
            lang,
            engine,
            scene,
            flash,
            inspected,
            draft,
            offset,
            now_sec,
            now_s,
            reduce_motion,
        );
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_context_menu(window);
        self.close_selector(window, false);
        self.inspector.close(window);
        self.preview_card.unmount(window);
    }
}
