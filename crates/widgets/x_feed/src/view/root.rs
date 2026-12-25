use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use data_core::download::LocalTranslationStatus;
use i18n::{locale::Locale, t};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    app::{LocalLayer, Window},
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        menu::MenuHandle,
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px},
    style::Cursor,
    text::shaper::{TextAlign, TextOverflow, TextShaper, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    clock::next_relative_bucket_boundary_ms,
    config::XFeedConfig,
    engine::{CompiledFilter, PendingUnread, SelectionData, XFeedEngine},
    flash::XFeedFlashTracker,
    media::{MediaCache, MediaEntry},
    translate::TranslationCache,
    view::{
        counters::{
            bg_vis, box_bg, col_g, ls, mount_box_plain, mount_icon, mount_text_plain, row_c,
            set_pointer_transparent,
        },
        popovers::{
            AuthorHoverCard, FilterPopoverArgs, FilterPopoverState, PopoverAction,
            PostContextMenuArgs, ViewPopoverState, open_filter_popover, open_post_context_menu,
            open_view_popover,
        },
        slot_pool::{
            POOL_CAPACITY, SlotAction, SlotBindArgs, SlotPool, filter_highlight_signature,
            hit_test_text_link,
        },
        toolbar::{ToolbarAction, XFeedToolbar},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyNoticeKind {
    None,
    SignedOut,
    EntitlementRequired,
    NoSelections,
    NoFilteredPosts,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewAction {
    Toolbar(ToolbarAction),
    Slot(SlotAction),
    Popover(PopoverAction),
    ScrollTo(f32),
    JumpToTop,
    OpenUrl(SmolStr),
    OpenMedia(u64, usize),
    OpenQuote(u64),
    OpenPostById(u64),
    OpenContextMenu(u64, LogicalPoint),
    HoverAuthor(u64, LogicalPoint),
    HideHoverCard,
    OpenViewPlans,
    OpenManageAccounts,
    ResumeStream,
    SelectDelta(isize),
    OpenSelectedPost,
    CopySelectedPost,
    TogglePause,
    FocusSearch,
    ClearSearchOrClose,
}

#[derive(Clone, Copy, Debug)]
struct HitSlotRef {
    row_idx: usize,
    slot_idx: usize,
    tweet_id: u64,
    author_user_id: u64,
    quote_user_id: Option<u64>,
}

pub struct XFeedView {
    body_root: NodeId,
    toolbar: XFeedToolbar,
    paused_banner: NodeId,
    paused_label: NodeId,
    paused_resume_btn: ButtonHandle,
    list_stage: NodeId,
    rows_layer: NodeId,
    slot_pool: SlotPool,
    scrollbar: OverlayScrollbarHandle,
    jump_pill_btn: NodeId,
    jump_pill_label: NodeId,
    jump_pill_visible: Rc<Cell<bool>>,
    last_jump_text: SmolStr,
    empty_notice_wrap: NodeId,
    empty_notice_title: NodeId,
    empty_notice_cta_slot: NodeId,
    empty_notice_cta_btn: ButtonHandle,
    empty_notice_kind: EmptyNoticeKind,
    hover_card: AuthorHoverCard,
    filter_popover: Option<FilterPopoverState>,
    view_popover: Option<ViewPopoverState>,
    context_menu: Option<MenuHandle>,
    scroll_y: Rc<Cell<f32>>,
    total_height_cell: Rc<Cell<f32>>,
    last_scroll_y: f32,
    last_range: Range<usize>,
    last_frac: f32,
    last_total_height: f32,
    last_viewport_h: f32,
    last_paused: bool,
    last_locale: Locale,
    last_empty_notice_locale: Locale,
    selected_row_idx: Option<usize>,
    hit_slots: Rc<RefCell<Vec<HitSlotRef>>>,
    toolbar_actions: Rc<RefCell<Vec<ToolbarAction>>>,
    slot_actions: Rc<RefCell<Vec<SlotAction>>>,
    popover_actions: Rc<RefCell<Vec<PopoverAction>>>,
    view_actions: Rc<RefCell<Vec<ViewAction>>>,
    list_pointer_events: Rc<RefCell<Vec<RoutedEvent>>>,
    modal_open: Rc<Cell<bool>>,
    shaper: TextShaper,
}

pub struct ListSyncArgs<'a> {
    pub engine: &'a XFeedEngine,
    pub config: &'a XFeedConfig,
    pub filter: &'a CompiledFilter,
    pub media_cache: &'a MediaCache,
    pub translations: &'a TranslationCache,
    pub flash: &'a mut XFeedFlashTracker,
    pub now_ms: i64,
    pub zone: UtcOffset,
    pub lang: &'a LanguageState,
    pub theme: &'a Theme,
    pub force_rebind: bool,
}

impl XFeedView {
    pub fn mount(ctx: &mut UiContext<'_>, parent: NodeId, lang: &LanguageState) -> Self {
        let locale = lang.current();
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let rad = ctx.theme.radius;

        let toolbar_actions = Rc::new(RefCell::new(Vec::new()));
        let slot_actions = Rc::new(RefCell::new(Vec::new()));
        let popover_actions = Rc::new(RefCell::new(Vec::new()));
        let view_actions = Rc::new(RefCell::new(Vec::new()));
        let scroll_y = Rc::new(Cell::new(0.0f32));
        let total_height_cell = Rc::new(Cell::new(0.0f32));
        let hit_slots = Rc::new(RefCell::new(Vec::new()));
        let list_pointer_events = Rc::new(RefCell::new(Vec::new()));
        let modal_open = Rc::new(Cell::new(false));
        let jump_pill_visible = Rc::new(Cell::new(false));

        let body_root = mount_box_plain(
            ctx,
            parent,
            ls().column()
                .width_percent(1.0)
                .height_percent(1.0)
                .overflow_hidden(),
        );

        let toolbar = XFeedToolbar::mount(ctx, body_root, lang, Rc::clone(&toolbar_actions));

        let paused_banner = box_bg(
            ctx,
            body_root,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .justify_between()
                .flex_shrink(0.0)
                .display_none(),
            p.warning_soft,
            px(0.0),
        );
        let paused_left = mount_box_plain(ctx, paused_banner, row_c(sp.xs.0));
        mount_icon(
            ctx,
            paused_left,
            IconName::Pause,
            IconSize::Xs.px().0,
            p.warning,
        );
        let paused_label = mount_text_plain(
            ctx,
            paused_left,
            lang.text("widget.x_feed.paused_banner"),
            TextRole::Meta,
            p.warning,
        );
        let va_res = Rc::clone(&view_actions);
        let paused_resume_btn = Button::new(lang.text("widget.x_feed.resume_stream"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, paused_banner, move || {
                va_res.borrow_mut().push(ViewAction::ResumeStream);
            });

        let list_stage = mount_box_plain(
            ctx,
            body_root,
            ls().flex_grow(1.0)
                .width_percent(1.0)
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
        );
        ctx.set_focusable(list_stage, FocusPolicy::TabStop);

        let rows_layer = mount_box_plain(
            ctx,
            list_stage,
            ls().width_percent(1.0).height_percent(1.0).relative(),
        );

        let slot_pool = SlotPool::mount(ctx, rows_layer, lang, Rc::clone(&slot_actions));

        let va_scroll = Rc::clone(&view_actions);
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, list_stage, move |next_y| {
            va_scroll.borrow_mut().push(ViewAction::ScrollTo(next_y));
        });

        let jump_pill_wrap = mount_box_plain(
            ctx,
            list_stage,
            ls().absolute()
                .inset_xy(px(0.0), px(10.0))
                .width_percent(1.0)
                .align_center()
                .justify_center(),
        );
        ctx.set_local_layer(jump_pill_wrap, LocalLayer::Hud);
        set_pointer_transparent(ctx, jump_pill_wrap);

        let jump_pill_btn = ctx.mount_box(
            jump_pill_wrap,
            row_c(sp.xs.0)
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .align_center()
                .justify_center(),
            bg_vis(p.accent, rad.base).with_opacity(0.0),
        );
        set_pointer_transparent(ctx, jump_pill_btn);
        ctx.set_cursor(jump_pill_btn, Cursor::Pointer);
        let mut jp_style = ctx
            .theme
            .text_style(TextRole::ControlLabel, p.on_accent)
            .tabular();
        jp_style.font_weight = 600;
        jp_style.align = TextAlign::Center;
        jp_style.wrap = TextWrap::NoWrap;
        jp_style.overflow = TextOverflow::Ellipsis;
        let jump_pill_label =
            ctx.mount_text_styled(jump_pill_btn, "", jp_style, ls().min_width(px(140.0)));
        set_pointer_transparent(ctx, jump_pill_label);

        let jp_vis_click = Rc::clone(&jump_pill_visible);
        let va_jump = Rc::clone(&view_actions);
        ctx.window
            .on_event(jump_pill_btn, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::Click {
                        button: PointerButton::Primary,
                        ..
                    }
                ) && jp_vis_click.get()
                {
                    va_jump.borrow_mut().push(ViewAction::JumpToTop);
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });

        let empty_notice_wrap = mount_box_plain(
            ctx,
            list_stage,
            ls().absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg))
                .display_none(),
        );
        let empty_card = mount_box_plain(
            ctx,
            empty_notice_wrap,
            col_g(sp.sm.0)
                .max_size(px(320.0), px(f32::INFINITY))
                .align_center()
                .justify_center(),
        );
        let mut empty_style = ctx.theme.text_style(TextRole::Body, p.text_secondary);
        empty_style.align = TextAlign::Center;
        empty_style.wrap = TextWrap::Word;
        let empty_notice_title =
            ctx.mount_text_styled(empty_card, "", empty_style, ls().width_percent(1.0));
        let empty_notice_cta_slot =
            mount_box_plain(ctx, empty_card, ls().flex_shrink(0.0).display_none());
        let va_cta = Rc::clone(&view_actions);
        let empty_notice_cta_btn = Button::new("")
            .size(ControlSize::Sm)
            .tone(ButtonTone::Primary)
            .mount_with(ctx, empty_notice_cta_slot, move || {
                va_cta.borrow_mut().push(ViewAction::OpenViewPlans);
            });

        let hover_card = AuthorHoverCard::mount(ctx, lang, Rc::clone(&popover_actions));

        for phase in [EventPhase::Capture, EventPhase::Target, EventPhase::Bubble] {
            let va_stage_wheel = Rc::clone(&view_actions);
            let sy_wheel = Rc::clone(&scroll_y);
            let total_h_wheel = Rc::clone(&total_height_cell);
            ctx.window.on_event(list_stage, phase, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.01
                {
                    let total = total_h_wheel.get();
                    let max_s = (total - ev.current_rect.size.height.0).max(0.0);
                    let next = clamp_f32(sy_wheel.get() + delta_y, 0.0, max_s);
                    va_stage_wheel.borrow_mut().push(ViewAction::ScrollTo(next));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let pe_q = Rc::clone(&list_pointer_events);
            ctx.window
                .on_event(list_stage, phase, move |ev, _| match &ev.event {
                    RoutedEvent::Click {
                        button: PointerButton::Primary,
                        ..
                    }
                    | RoutedEvent::PointerDown {
                        button: PointerButton::Secondary,
                        ..
                    } => {
                        pe_q.borrow_mut().push(ev.event.clone());
                        Propagation::Stop
                    }
                    RoutedEvent::PointerMove { .. } | RoutedEvent::PointerLeave => {
                        pe_q.borrow_mut().push(ev.event.clone());
                        Propagation::Continue
                    }
                    _ => Propagation::Continue,
                });
        }

        let va_kbd = Rc::clone(&view_actions);
        let modal_kbd = Rc::clone(&modal_open);
        ctx.window
            .on_event(body_root, EventPhase::Bubble, move |ev, win| {
                let RoutedEvent::KeyDown {
                    key,
                    modifiers,
                    repeat: false,
                    ..
                } = ev.event
                else {
                    return Propagation::Continue;
                };
                if win.has_open_popups() || modal_kbd.get() {
                    return Propagation::Continue;
                }
                if win
                    .focused_node()
                    .is_some_and(|f| win.editor_text(f).is_some())
                {
                    if key == KeyCode::Escape {
                        va_kbd.borrow_mut().push(ViewAction::ClearSearchOrClose);
                        return Propagation::Stop;
                    }
                    return Propagation::Continue;
                }
                if modifiers.primary_command() || modifiers.contains(ui::event::Modifiers::ALT) {
                    return Propagation::Continue;
                }
                let action = match key {
                    KeyCode::KeyJ | KeyCode::ArrowDown => Some(ViewAction::SelectDelta(1)),
                    KeyCode::KeyK | KeyCode::ArrowUp => Some(ViewAction::SelectDelta(-1)),
                    KeyCode::KeyO | KeyCode::Enter => Some(ViewAction::OpenSelectedPost),
                    KeyCode::KeyC => Some(ViewAction::CopySelectedPost),
                    KeyCode::Space => Some(ViewAction::TogglePause),
                    KeyCode::Slash => Some(ViewAction::FocusSearch),
                    KeyCode::Escape => Some(ViewAction::ClearSearchOrClose),
                    _ => None,
                };
                if let Some(act) = action {
                    va_kbd.borrow_mut().push(act);
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });

        Self {
            body_root,
            toolbar,
            paused_banner,
            paused_label,
            paused_resume_btn,
            list_stage,
            rows_layer,
            slot_pool,
            scrollbar,
            jump_pill_btn,
            jump_pill_label,
            jump_pill_visible,
            last_jump_text: SmolStr::new_static(""),
            empty_notice_wrap,
            empty_notice_title,
            empty_notice_cta_slot,
            empty_notice_cta_btn,
            empty_notice_kind: EmptyNoticeKind::None,
            hover_card,
            filter_popover: None,
            view_popover: None,
            context_menu: None,
            scroll_y,
            total_height_cell,
            last_scroll_y: f32::NAN,
            last_range: 0..0,
            last_frac: 0.0,
            last_total_height: 0.0,
            last_viewport_h: 0.0,
            last_paused: false,
            last_locale: locale,
            last_empty_notice_locale: locale,
            selected_row_idx: None,
            hit_slots,
            toolbar_actions,
            slot_actions,
            popover_actions,
            view_actions,
            list_pointer_events,
            modal_open,
            shaper: TextShaper::new(),
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn list_stage(&self) -> NodeId {
        self.list_stage
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub const fn toolbar(&self) -> &XFeedToolbar {
        &self.toolbar
    }

    pub fn toolbar_mut(&mut self) -> &mut XFeedToolbar {
        &mut self.toolbar
    }

    pub const fn slot_pool(&self) -> &SlotPool {
        &self.slot_pool
    }

    pub fn slot_pool_mut(&mut self) -> &mut SlotPool {
        &mut self.slot_pool
    }

    pub const fn hover_card(&self) -> &AuthorHoverCard {
        &self.hover_card
    }

    pub fn hover_card_mut(&mut self) -> &mut AuthorHoverCard {
        &mut self.hover_card
    }

    pub const fn jump_pill_node(&self) -> NodeId {
        self.jump_pill_btn
    }

    pub fn jump_pill_visible(&self) -> bool {
        self.jump_pill_visible.get()
    }

    pub const fn empty_notice_node(&self) -> NodeId {
        self.empty_notice_wrap
    }

    pub const fn empty_notice_cta_node(&self) -> NodeId {
        self.empty_notice_cta_btn.root()
    }

    pub const fn empty_notice_kind(&self) -> EmptyNoticeKind {
        self.empty_notice_kind
    }

    pub fn scroll_y(&self) -> f32 {
        self.scroll_y.get()
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        self.scroll_y.set(y.max(0.0));
    }

    pub const fn last_frac(&self) -> f32 {
        self.last_frac
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.last_range.clone()
    }

    pub fn set_modal_open(&self, open: bool) {
        self.modal_open.set(open);
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        if let Some(fp) = &self.filter_popover {
            return Some(fp.panel());
        }
        if let Some(vp) = &self.view_popover {
            return Some(vp.panel());
        }
        if let Some(cm) = &self.context_menu {
            return Some(cm.panel());
        }
        None
    }

    pub fn is_filter_popover_open(&self) -> bool {
        self.filter_popover.is_some()
    }

    pub fn is_view_popover_open(&self) -> bool {
        self.view_popover.is_some()
    }

    pub fn filter_popover_mut(&mut self) -> Option<&mut FilterPopoverState> {
        self.filter_popover.as_mut()
    }

    pub fn view_popover_mut(&mut self) -> Option<&mut ViewPopoverState> {
        self.view_popover.as_mut()
    }

    pub const fn selected_row_idx(&self) -> Option<usize> {
        self.selected_row_idx
    }

    pub fn set_selected_row_idx(&mut self, idx: Option<usize>) {
        self.selected_row_idx = idx;
    }

    pub fn shaper_mut(&mut self) -> &mut TextShaper {
        &mut self.shaper
    }

    pub fn viewport_size(&self, window: &Window) -> (f32, f32) {
        let r = window.node_screen_rect(self.list_stage);
        (r.size.width.0, r.size.height.0)
    }

    pub fn body_width(&self, window: &Window) -> f32 {
        window.node_screen_rect(self.body_root).size.width.0
    }

    pub fn has_open_popovers(&self) -> bool {
        self.filter_popover.is_some() || self.view_popover.is_some() || self.context_menu.is_some()
    }

    pub fn next_relative_tick_ms(&self, engine: &XFeedEngine, now_ms: i64) -> Option<i64> {
        let mut earliest: Option<i64> = None;
        for slot in self.slot_pool.slots() {
            if slot.is_parked() {
                continue;
            }
            let Some(tid) = slot.bound_tweet_id() else {
                continue;
            };
            let Some(tweet) = engine.post(tid) else {
                continue;
            };
            let (displayed, _) = tweet.raw.displayed();
            if let Some(boundary) = next_relative_bucket_boundary_ms(displayed.timestamp, now_ms) {
                earliest = Some(earliest.map_or(boundary, |cur| cur.min(boundary)));
            }
        }
        earliest
    }

    pub fn toggle_filter_popover(
        &mut self,
        window: &mut Window,
        config: &XFeedConfig,
        selections: Option<&SelectionData>,
        hints: &AHashMap<u64, SmolStr>,
        lang: &LanguageState,
        theme: &Arc<Theme>,
    ) {
        if let Some(fp) = self.filter_popover.take() {
            let _ = fp.dismiss(window);
            self.toolbar.set_filter_popover_active(window, false, theme);
            return;
        }
        if let Some(vp) = self.view_popover.take() {
            let _ = vp.dismiss(window);
            self.toolbar.set_view_popover_active(window, false, theme);
        }
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let anchor = self.toolbar.filter_button_node();
        let state = open_filter_popover(
            &mut ctx,
            FilterPopoverArgs {
                anchor,
                config,
                selections,
                hints,
                lang,
                actions: Rc::clone(&self.popover_actions),
            },
            || {},
        );
        self.filter_popover = Some(state);
        self.toolbar.set_filter_popover_active(window, true, theme);
    }

    pub fn toggle_view_popover(
        &mut self,
        window: &mut Window,
        config: &XFeedConfig,
        translator_availability: LocalTranslationStatus,
        lang: &LanguageState,
        theme: &Arc<Theme>,
    ) {
        if let Some(vp) = self.view_popover.take() {
            let _ = vp.dismiss(window);
            self.toolbar.set_view_popover_active(window, false, theme);
            return;
        }
        if let Some(fp) = self.filter_popover.take() {
            let _ = fp.dismiss(window);
            self.toolbar.set_filter_popover_active(window, false, theme);
        }
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let anchor = self.toolbar.view_button_node();
        let state = open_view_popover(
            &mut ctx,
            anchor,
            config,
            translator_availability,
            lang,
            Rc::clone(&self.popover_actions),
            || {},
        );
        self.view_popover = Some(state);
        self.toolbar.set_view_popover_active(window, true, theme);
    }

    pub fn dismiss_popovers(&mut self, window: &mut Window, theme: &Theme) -> bool {
        let mut any = false;
        if let Some(fp) = self.filter_popover.take() {
            let _ = fp.dismiss(window);
            self.toolbar.set_filter_popover_active(window, false, theme);
            any = true;
        }
        if let Some(vp) = self.view_popover.take() {
            let _ = vp.dismiss(window);
            self.toolbar.set_view_popover_active(window, false, theme);
            any = true;
        }
        if let Some(cm) = self.context_menu.take() {
            let _ = cm.close(window);
            any = true;
        }
        any
    }

    pub fn open_context_menu(
        &mut self,
        window: &mut Window,
        position: LogicalPoint,
        tweet_id: u64,
        flags: (bool, bool, bool, bool),
        lang: &LanguageState,
        theme: &Arc<Theme>,
    ) {
        let (is_vip, is_muted, has_translation, can_translate) = flags;
        let _ = self.dismiss_popovers(window, theme);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let menu = open_post_context_menu(
            &mut ctx,
            PostContextMenuArgs {
                position,
                tweet_id,
                is_vip,
                is_muted,
                has_translation,
                can_translate,
                lang,
                actions: Rc::clone(&self.popover_actions),
            },
        );
        self.context_menu = Some(menu);
    }

    pub fn sync_popovers_alive(&mut self, window: &mut Window, theme: &Theme) -> bool {
        let mut closed_any = false;
        if let Some(fp) = &self.filter_popover
            && !window.is_alive(fp.panel())
        {
            self.filter_popover = None;
            self.toolbar.set_filter_popover_active(window, false, theme);
            closed_any = true;
        }
        if let Some(vp) = &self.view_popover
            && !window.is_alive(vp.panel())
        {
            self.view_popover = None;
            self.toolbar.set_view_popover_active(window, false, theme);
            closed_any = true;
        }
        if let Some(cm) = &self.context_menu
            && !window.is_alive(cm.panel())
        {
            self.context_menu = None;
            closed_any = true;
        }
        closed_any
    }

    pub fn sync_toolbar(
        &mut self,
        window: &mut Window,
        config: &XFeedConfig,
        search_query: &str,
        stream_stats: (bool, usize, usize, u32),
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (paused, active_count, paused_count, quota_limit) = stream_stats;
        let locale = lang.current();
        let width = window.node_screen_rect(self.body_root).size.width.0;
        let active_filters =
            config.active_filter_count() + usize::from(!search_query.trim().is_empty());
        self.toolbar.sync(
            window,
            width,
            search_query,
            active_filters,
            (paused, active_count, paused_count, quota_limit),
            lang,
            theme,
        );

        if self.last_paused != paused || self.last_locale != locale {
            self.last_paused = paused;
            let _ = window.set_text(self.paused_label, lang.text("widget.x_feed.paused_banner"));
            let _ = self
                .paused_resume_btn
                .set_label(window, lang.text("widget.x_feed.resume_stream"));
            let sp = theme.spacing;
            let lay = if paused {
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.xs))
                    .justify_between()
                    .flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(self.paused_banner, lay);
        }
        self.last_locale = locale;
    }

    pub fn sync_list(&mut self, window: &mut Window, args: ListSyncArgs<'_>) {
        let ListSyncArgs {
            engine,
            config,
            filter,
            media_cache,
            translations,
            flash,
            now_ms,
            zone,
            lang,
            theme,
            force_rebind,
        } = args;
        let stage_rect = window.node_screen_rect(self.list_stage);
        let avail_w = stage_rect.size.width.0;
        let viewport_h = stage_rect.size.height.0;
        let total_h = engine.height_table.total_height;
        self.total_height_cell.set(total_h);
        let max_scroll = (total_h - viewport_h).max(0.0);
        let scroll_y = clamp_f32(self.scroll_y.get(), 0.0, max_scroll);
        self.scroll_y.set(scroll_y);

        let range = engine.height_table.visible_range(scroll_y, viewport_h, 2);
        let vis_len = range.len().min(POOL_CAPACITY);
        let effective_range = range.start..(range.start + vis_len);
        let frac = if vis_len > 0 && effective_range.start < engine.height_table.row_offsets.len() {
            (scroll_y - engine.height_table.row_offsets[effective_range.start]).max(0.0)
        } else {
            0.0
        };

        let same_window = !force_rebind
            && effective_range == self.last_range
            && (viewport_h - self.last_viewport_h).abs() < 0.25
            && (total_h - self.last_total_height).abs() < 0.25;

        if !same_window {
            self.last_range = effective_range.clone();
            self.last_viewport_h = viewport_h;
            self.last_total_height = total_h;

            self.slot_pool.snapshot_prev_ids();

            let mut row_to_slot: [Option<usize>; POOL_CAPACITY] = [None; POOL_CAPACITY];
            let mut slot_taken: [bool; POOL_CAPACITY] = [false; POOL_CAPACITY];
            let pool_len = self.slot_pool.slots().len().min(POOL_CAPACITY);

            for (rel_idx, row_idx) in effective_range.clone().enumerate() {
                let tid = engine.visible_rows[row_idx].tweet_id;
                if let Some((slot_idx, _)) = self
                    .slot_pool
                    .slots()
                    .iter()
                    .take(pool_len)
                    .enumerate()
                    .find(|(s_idx, s)| !slot_taken[*s_idx] && s.bound_tweet_id() == Some(tid))
                {
                    row_to_slot[rel_idx] = Some(slot_idx);
                    slot_taken[slot_idx] = true;
                }
            }

            for (rel_idx, _) in effective_range.clone().enumerate() {
                if row_to_slot[rel_idx].is_some() {
                    continue;
                }
                if let Some((slot_idx, _)) = self
                    .slot_pool
                    .slots()
                    .iter()
                    .take(pool_len)
                    .enumerate()
                    .find(|(s_idx, s)| !slot_taken[*s_idx] && s.is_parked() && s.is_activated())
                {
                    row_to_slot[rel_idx] = Some(slot_idx);
                    slot_taken[slot_idx] = true;
                }
            }

            for (rel_idx, _) in effective_range.clone().enumerate() {
                if row_to_slot[rel_idx].is_some() {
                    continue;
                }
                if let Some((slot_idx, _)) = self
                    .slot_pool
                    .slots()
                    .iter()
                    .take(pool_len)
                    .enumerate()
                    .find(|(s_idx, s)| !slot_taken[*s_idx] && !s.is_parked())
                {
                    row_to_slot[rel_idx] = Some(slot_idx);
                    slot_taken[slot_idx] = true;
                }
            }

            for (rel_idx, _) in effective_range.clone().enumerate() {
                if row_to_slot[rel_idx].is_some() {
                    continue;
                }
                if let Some(slot_idx) = slot_taken[..pool_len].iter().position(|&taken| !taken) {
                    row_to_slot[rel_idx] = Some(slot_idx);
                    slot_taken[slot_idx] = true;
                }
            }

            for (slot_idx, &taken) in slot_taken.iter().enumerate().take(pool_len) {
                if !taken {
                    self.slot_pool.park_slot(slot_idx, window);
                }
            }

            let mut hit_slots = self.hit_slots.borrow_mut();
            hit_slots.clear();
            let highlight_sig = filter_highlight_signature(filter);

            for (rel_idx, row_idx) in effective_range.enumerate() {
                let Some(slot_idx) = row_to_slot[rel_idx] else {
                    continue;
                };
                let row = &engine.visible_rows[row_idx];
                let Some(tweet) = engine.post(row.tweet_id) else {
                    self.slot_pool.park_slot(slot_idx, window);
                    continue;
                };
                self.slot_pool
                    .set_bound_id(slot_idx, Some(tweet.outer_post_id));
                let author = engine.author(tweet.primary_user_id);
                let reposter = if tweet.is_repost {
                    Some(engine.author(tweet.outer_user_id))
                } else {
                    None
                };
                let quote_author = tweet.quote_user_id.map(|qid| engine.author(qid));
                let is_vip = filter.vip_accounts.contains(&tweet.primary_user_id);
                let is_priority = row.match_info.is_priority();
                let row_h = engine
                    .height_table
                    .row_heights
                    .get(row_idx)
                    .copied()
                    .unwrap_or(68.0);
                let top_y = engine
                    .height_table
                    .row_offsets
                    .get(row_idx)
                    .copied()
                    .unwrap_or(0.0)
                    - scroll_y;

                hit_slots.push(HitSlotRef {
                    row_idx,
                    slot_idx,
                    tweet_id: tweet.outer_post_id,
                    author_user_id: tweet.primary_user_id,
                    quote_user_id: tweet.quote_user_id,
                });

                self.slot_pool.bind_slot(
                    slot_idx,
                    window,
                    top_y,
                    SlotBindArgs {
                        tweet,
                        author: author.as_ref(),
                        reposter: reposter.as_deref(),
                        quote_author: quote_author.as_deref(),
                        row_height: row_h,
                        avail_width: avail_w,
                        layout_mode: config.layout_mode,
                        media_display: config.media_display,
                        time_display: config.time_display,
                        is_priority,
                        is_vip,
                        filter,
                        highlight_sig,
                        media_cache,
                        translations,
                        now_ms,
                        zone,
                        lang,
                        theme,
                    },
                );
            }

            let now_s = window.clock_s();
            let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
            let mut flash_actions = Vec::new();
            let mut bound = [None; POOL_CAPACITY];
            let mut prev = [None; POOL_CAPACITY];
            let bound_src = self.slot_pool.bound_tweet_ids();
            let prev_src = self.slot_pool.prev_tweet_ids();
            bound[..pool_len].copy_from_slice(&bound_src[..pool_len]);
            prev[..pool_len].copy_from_slice(&prev_src[..pool_len]);
            flash.reconcile_slots(
                &bound[..pool_len],
                &prev[..pool_len],
                now_s,
                reduce_motion,
                &mut flash_actions,
            );
            self.slot_pool
                .apply_flash_actions(window, &flash_actions, theme);
        } else if !(self.last_scroll_y.is_finite() && (scroll_y - self.last_scroll_y).abs() <= 0.01)
        {
            let hit_slots = self.hit_slots.borrow();
            for h in hit_slots.iter() {
                let top_y = engine
                    .height_table
                    .row_offsets
                    .get(h.row_idx)
                    .copied()
                    .unwrap_or(0.0)
                    - scroll_y;
                if let Some(slot) = self.slot_pool.slots_mut().get_mut(h.slot_idx) {
                    slot.set_top_y(window, top_y);
                }
            }
        }

        self.last_frac = frac;
        self.last_scroll_y = scroll_y;
        self.scrollbar.sync(window, viewport_h, total_h, scroll_y);
    }

    pub fn sync_relative_times(
        &mut self,
        window: &mut Window,
        engine: &XFeedEngine,
        now_ms: i64,
        zone: UtcOffset,
        lang: &LanguageState,
    ) -> usize {
        let mut updated = 0;
        for slot in self.slot_pool.slots_mut() {
            if slot.is_parked() {
                continue;
            }
            let Some(tid) = slot.bound_tweet_id() else {
                continue;
            };
            let Some(tweet) = engine.post(tid) else {
                continue;
            };
            if slot.update_relative_time_paint_only(window, now_ms, tweet, zone, lang) {
                updated += 1;
            }
        }
        updated
    }

    pub fn sync_jump_pill(
        &mut self,
        window: &mut Window,
        pending: &PendingUnread,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let show = pending.total > 0;
        let next_txt = if !show {
            SmolStr::new_static("")
        } else if pending.priority_count > 0 {
            t!(
                lang.translate(),
                "widget.x_feed.unread_jump_priority",
                count = pending.total,
                priority = pending.priority_count
            )
        } else {
            t!(
                lang.translate(),
                "widget.x_feed.unread_jump",
                count = pending.total
            )
        };

        if show != self.jump_pill_visible.get() {
            self.jump_pill_visible.set(show);
            window.set_pointer_transparent(self.jump_pill_btn, !show);
            let p = theme.palette;
            let vis = if show {
                bg_vis(p.accent, theme.radius.base)
            } else {
                bg_vis(p.accent, theme.radius.base).with_opacity(0.0)
            };
            let _ = window.set_visual_style(self.jump_pill_btn, vis);
        }

        if next_txt != self.last_jump_text {
            self.last_jump_text = next_txt.clone();
            let _ = window.set_text_paint_only(self.jump_pill_label, next_txt);
        }
    }

    pub fn sync_empty_notice(
        &mut self,
        window: &mut Window,
        kind: EmptyNoticeKind,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let locale = lang.current();
        if self.empty_notice_kind == kind && self.last_empty_notice_locale == locale {
            return;
        }
        self.empty_notice_kind = kind;
        self.last_empty_notice_locale = locale;
        let sp = theme.spacing;

        if kind == EmptyNoticeKind::None {
            let _ = window.set_layout_style(self.empty_notice_wrap, ls().display_none());
            return;
        }

        let _ = window.set_layout_style(
            self.empty_notice_wrap,
            ls().absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center()
                .padding(LogicalEdges::all(sp.lg)),
        );

        let title = match kind {
            EmptyNoticeKind::None => SmolStr::new_static(""),
            EmptyNoticeKind::SignedOut => lang.text("widget.x_feed.logged_out"),
            EmptyNoticeKind::EntitlementRequired => lang.text("widget.x_feed.entitlement_required"),
            EmptyNoticeKind::NoSelections => lang.text("widget.x_feed.empty_accounts"),
            EmptyNoticeKind::NoFilteredPosts => lang.text("widget.x_feed.no_filtered_posts"),
        };
        let _ = window.set_text(self.empty_notice_title, title);

        match kind {
            EmptyNoticeKind::EntitlementRequired => {
                let _ = window.set_layout_style(self.empty_notice_cta_slot, ls().flex_shrink(0.0));
                let _ = self
                    .empty_notice_cta_btn
                    .set_label(window, lang.text("widget.x_feed.view_plans"));
            }
            EmptyNoticeKind::NoSelections => {
                let _ = window.set_layout_style(self.empty_notice_cta_slot, ls().flex_shrink(0.0));
                let _ = self
                    .empty_notice_cta_btn
                    .set_label(window, lang.text("widget.x_feed.add_account"));
            }
            EmptyNoticeKind::None
            | EmptyNoticeKind::SignedOut
            | EmptyNoticeKind::NoFilteredPosts => {
                let _ = window.set_layout_style(self.empty_notice_cta_slot, ls().display_none());
            }
        }
    }

    pub fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        entry: &MediaEntry,
        theme: &Theme,
    ) -> bool {
        let a = self.slot_pool.swap_media_url(window, url, entry, theme);
        let b = self.hover_card.swap_media_url(window, url, entry, theme);
        a || b
    }

    pub fn route_list_pointer_event(
        &mut self,
        event: &RoutedEvent,
        window: &Window,
        engine: &XFeedEngine,
    ) -> Option<ViewAction> {
        let stage_rect = window.node_screen_rect(self.list_stage);
        match *event {
            RoutedEvent::Click {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                if !rect_contains(stage_rect, position) {
                    return None;
                }
                let hit = self.hit_slot_at_y(position.y.0, stage_rect.origin.y.0, engine)?;
                let tweet = engine.post(hit.tweet_id)?;
                let slot = &self.slot_pool.slots()[hit.slot_idx];
                let slot_ty = slot.translate_y();
                let child_pt = LogicalPoint::new(position.x, px(position.y.0 - slot_ty));
                let (displayed, _) = tweet.raw.displayed();

                if let Some(url) = hit_test_text_link(
                    slot.body_node(),
                    child_pt,
                    &displayed.text.links,
                    window,
                    &mut self.shaper,
                ) {
                    return Some(ViewAction::OpenUrl(url.into()));
                }
                if let Some(quoted) = displayed.quoted()
                    && let Some(url) = hit_test_text_link(
                        slot.quote_body_node(),
                        child_pt,
                        &quoted.text.links,
                        window,
                        &mut self.shaper,
                    )
                {
                    return Some(ViewAction::OpenUrl(url.into()));
                }
                if let Some(url) = hit_test_text_link(
                    slot.wire_body_node(),
                    child_pt,
                    &displayed.text.links,
                    window,
                    &mut self.shaper,
                ) {
                    return Some(ViewAction::OpenUrl(url.into()));
                }

                for (m_idx, tile_node) in slot.media_tile_nodes().into_iter().enumerate() {
                    if m_idx < displayed.media.len()
                        && rect_contains(adjusted_rect(window, tile_node, slot_ty), position)
                    {
                        return Some(ViewAction::OpenMedia(hit.tweet_id, m_idx));
                    }
                }

                if displayed.quoted().is_some()
                    && rect_contains(adjusted_rect(window, slot.quote_card(), slot_ty), position)
                {
                    return Some(ViewAction::OpenQuote(hit.tweet_id));
                }

                Some(ViewAction::OpenPostById(hit.tweet_id))
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Secondary,
                ..
            } => {
                if !rect_contains(stage_rect, position) {
                    return None;
                }
                let hit = self.hit_slot_at_y(position.y.0, stage_rect.origin.y.0, engine)?;
                Some(ViewAction::OpenContextMenu(hit.tweet_id, position))
            }
            RoutedEvent::PointerMove { position, .. } => {
                if !rect_contains(stage_rect, position) {
                    return self
                        .hover_card
                        .is_visible()
                        .then_some(ViewAction::HideHoverCard);
                }
                let Some(hit) = self.hit_slot_at_y(position.y.0, stage_rect.origin.y.0, engine)
                else {
                    return self
                        .hover_card
                        .is_visible()
                        .then_some(ViewAction::HideHoverCard);
                };
                let slot = &self.slot_pool.slots()[hit.slot_idx];
                let slot_ty = slot.translate_y();
                let candidates = [
                    (slot.avatar_wrap(), Some(hit.author_user_id)),
                    (slot.author_hit_row(), Some(hit.author_user_id)),
                    (slot.wire_avatar_wrap(), Some(hit.author_user_id)),
                    (slot.wire_author_hit(), Some(hit.author_user_id)),
                    (slot.quote_author_row(), hit.quote_user_id),
                ];
                for (node, maybe_uid) in candidates {
                    if let Some(uid) = maybe_uid {
                        let rect = adjusted_rect(window, node, slot_ty);
                        if rect_contains(rect, position) {
                            let anchor = LogicalPoint::new(
                                px(rect.origin.x.0 + rect.size.width.0),
                                rect.origin.y,
                            );
                            if self.hover_card.matches_pointer_target(uid, anchor) {
                                return None;
                            }
                            return Some(ViewAction::HoverAuthor(uid, anchor));
                        }
                    }
                }
                self.hover_card
                    .is_visible()
                    .then_some(ViewAction::HideHoverCard)
            }
            RoutedEvent::PointerLeave => self
                .hover_card
                .is_visible()
                .then_some(ViewAction::HideHoverCard),
            _ => None,
        }
    }

    pub fn drain_actions(&self) -> Vec<ViewAction> {
        let mut out = Vec::new();
        for a in self.toolbar_actions.borrow_mut().drain(..) {
            out.push(ViewAction::Toolbar(a));
        }
        for a in self.slot_actions.borrow_mut().drain(..) {
            out.push(ViewAction::Slot(a));
        }
        for a in self.popover_actions.borrow_mut().drain(..) {
            out.push(ViewAction::Popover(a));
        }
        for a in self.view_actions.borrow_mut().drain(..) {
            if matches!(a, ViewAction::OpenViewPlans)
                && self.empty_notice_kind == EmptyNoticeKind::NoSelections
            {
                out.push(ViewAction::OpenManageAccounts);
            } else {
                out.push(a);
            }
        }
        out
    }

    pub fn drain_pointer_events(
        &mut self,
        window: &Window,
        engine: &XFeedEngine,
    ) -> Vec<ViewAction> {
        let raw: Vec<RoutedEvent> = std::mem::take(&mut *self.list_pointer_events.borrow_mut());
        let mut out = Vec::new();
        for ev in raw {
            if let Some(act) = self.route_list_pointer_event(&ev, window, engine) {
                out.push(act);
            }
        }
        out
    }

    fn hit_slot_at_y(
        &self,
        pointer_y: f32,
        stage_top: f32,
        engine: &XFeedEngine,
    ) -> Option<HitSlotRef> {
        let content_y = self.scroll_y.get() + (pointer_y - stage_top);
        if content_y < 0.0 {
            return None;
        }
        let offsets = &engine.height_table.row_offsets;
        let row_idx = offsets
            .partition_point(|&y| y <= content_y)
            .checked_sub(1)?;
        self.hit_slots
            .borrow()
            .iter()
            .find(|h| h.row_idx == row_idx)
            .copied()
    }
}

fn adjusted_rect(window: &Window, node: NodeId, slot_top_y: f32) -> LogicalRect {
    let mut r = window.node_screen_rect(node);
    r.origin = LogicalPoint::new(r.origin.x, px(r.origin.y.0 + slot_top_y));
    r
}

fn rect_contains(rect: LogicalRect, pt: LogicalPoint) -> bool {
    rect.size.width.0 > 0.0
        && rect.size.height.0 > 0.0
        && pt.x.0 >= rect.origin.x.0
        && pt.x.0 <= rect.origin.x.0 + rect.size.width.0
        && pt.y.0 >= rect.origin.y.0
        && pt.y.0 <= rect.origin.y.0 + rect.size.height.0
}
