use std::{cell::RefCell, rc::Rc};

use i18n::{locale::Locale, t};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{SearchInput, SearchInputHandle},
        pane::PaneToolbar,
        tooltip::Tooltip,
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, px},
    theme::{ControlSize, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::view::counters::{self, ls, mount_box_plain, row_c};

pub const WIDE_TOOLBAR_BREAKPOINT_PX: f32 = 480.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolbarAction {
    SearchChanged(SmolStr),
    ToggleNarrowSearch,
    ToggleFilterPopover,
    ToggleViewPopover,
    TogglePause,
    OpenManageAccounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolbarRenderState {
    wide: bool,
    narrow_search_expanded: bool,
    active_filter_count: usize,
    paused: bool,
    active_count: usize,
    paused_count: usize,
    quota_limit: u32,
    locale: Locale,
}

pub struct XFeedToolbar {
    root: NodeId,
    inline_search_slot: NodeId,
    inline_search: SearchInputHandle,
    search_toggle_slot: NodeId,
    search_toggle_btn: ButtonHandle,
    narrow_drawer: NodeId,
    narrow_search: SearchInputHandle,
    filter_btn: ButtonHandle,
    filter_badge_slot: NodeId,
    filter_badge: BadgeHandle,
    view_btn: ButtonHandle,
    pause_btn: ButtonHandle,
    quota_badge: BadgeHandle,
    manage_btn: ButtonHandle,
    narrow_search_expanded: bool,
    last_state: ToolbarRenderState,
    last_search_query: SmolStr,
    last_inline_ed_version: u64,
    last_narrow_ed_version: u64,
    actions: Rc<RefCell<Vec<ToolbarAction>>>,
}

impl XFeedToolbar {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<ToolbarAction>>>,
    ) -> Self {
        counters::bump_toolbar_rebuild();
        let locale = lang.current();
        let sp = ctx.theme.spacing;
        let root = mount_box_plain(
            ctx,
            parent,
            ls().column().width_percent(1.0).flex_shrink(0.0),
        );
        let (_bar_root, bar_row) = PaneToolbar::new().mount(ctx, root);

        let left = mount_box_plain(
            ctx,
            bar_row,
            row_c(sp.xs.0)
                .height_percent(1.0)
                .flex_grow(1.0)
                .min_width(px(0.0))
                .overflow_hidden(),
        );

        let search_placeholder = lang.text("widget.x_feed.search_placeholder_feed");
        let inline_search_slot = mount_box_plain(
            ctx,
            left,
            ls().flex_grow(1.0)
                .min_width(px(120.0))
                .max_size(px(260.0), px(f32::INFINITY)),
        );
        let actions_edit = Rc::clone(&actions);
        let actions_clear = Rc::clone(&actions);
        let inline_search = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(search_placeholder.clone())
            .a11y_label(search_placeholder.clone())
            .mount_with(
                ctx,
                inline_search_slot,
                move |q| {
                    actions_edit
                        .borrow_mut()
                        .push(ToolbarAction::SearchChanged(q));
                },
                move |q| {
                    actions_clear
                        .borrow_mut()
                        .push(ToolbarAction::SearchChanged(q));
                },
            );

        let search_toggle_slot = mount_box_plain(ctx, left, ls().flex_shrink(0.0).display_none());
        let actions_search_toggle = Rc::clone(&actions);
        let search_toggle_btn = Button::icon(IconName::Search, search_placeholder.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, search_toggle_slot, move || {
                actions_search_toggle
                    .borrow_mut()
                    .push(ToolbarAction::ToggleNarrowSearch);
            });
        Tooltip::plain(search_placeholder.clone()).attach(ctx, search_toggle_btn.root());

        let right = mount_box_plain(ctx, bar_row, row_c(sp.xs.0).flex_shrink(0.0));

        let filter_label = lang.text("widget.x_feed.filters");
        let actions_filter = Rc::clone(&actions);
        let filter_btn = Button::new(filter_label)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .leading_icon(IconName::Filter)
            .mount_with(ctx, right, move || {
                actions_filter
                    .borrow_mut()
                    .push(ToolbarAction::ToggleFilterPopover);
            });

        let filter_badge_slot = mount_box_plain(ctx, right, ls().flex_shrink(0.0).display_none());
        let filter_badge = Badge::new("0")
            .tone(BadgeTone::Accent)
            .tabular(true)
            .mount(ctx, filter_badge_slot);

        let view_tip = lang.text("widget.x_feed.view_and_alerts");
        let actions_view = Rc::clone(&actions);
        let view_btn = Button::icon(IconName::Sliders, view_tip.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, right, move || {
                actions_view
                    .borrow_mut()
                    .push(ToolbarAction::ToggleViewPopover);
            });
        Tooltip::plain(view_tip).attach(ctx, view_btn.root());

        let pause_tip = lang.text("widget.x_feed.pause_stream");
        let actions_pause = Rc::clone(&actions);
        let pause_btn = Button::icon(IconName::Pause, pause_tip.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, right, move || {
                actions_pause.borrow_mut().push(ToolbarAction::TogglePause);
            });
        Tooltip::plain(pause_tip).attach(ctx, pause_btn.root());

        let quota_badge = Badge::new("0/0")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, right);

        let manage_tip = lang.text("widget.x_feed.manage");
        let actions_manage = Rc::clone(&actions);
        let manage_btn = Button::icon(IconName::Settings, manage_tip.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, right, move || {
                actions_manage
                    .borrow_mut()
                    .push(ToolbarAction::OpenManageAccounts);
            });
        Tooltip::plain(manage_tip).attach(ctx, manage_btn.root());

        let narrow_drawer =
            mount_box_plain(ctx, root, ls().column().width_percent(1.0).display_none());
        let narrow_row = mount_box_plain(
            ctx,
            narrow_drawer,
            row_c(sp.xs.0)
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.xs)),
        );
        let actions_narrow_edit = Rc::clone(&actions);
        let actions_narrow_clear = Rc::clone(&actions);
        let narrow_search = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(search_placeholder.clone())
            .a11y_label(search_placeholder)
            .mount_with(
                ctx,
                narrow_row,
                move |q| {
                    actions_narrow_edit
                        .borrow_mut()
                        .push(ToolbarAction::SearchChanged(q));
                },
                move |q| {
                    actions_narrow_clear
                        .borrow_mut()
                        .push(ToolbarAction::SearchChanged(q));
                },
            );
        let _ = ctx
            .window
            .set_layout_style(narrow_search.root(), ls().flex_grow(1.0).min_width(px(0.0)));
        Separator::horizontal().mount(ctx, narrow_drawer);

        let last_inline_ed_version = ctx
            .window
            .editor(inline_search.text_node())
            .map_or(0, |ed| ed.version);
        let last_narrow_ed_version = ctx
            .window
            .editor(narrow_search.text_node())
            .map_or(0, |ed| ed.version);

        Self {
            root,
            inline_search_slot,
            inline_search,
            search_toggle_slot,
            search_toggle_btn,
            narrow_drawer,
            narrow_search,
            filter_btn,
            filter_badge_slot,
            filter_badge,
            view_btn,
            pause_btn,
            quota_badge,
            manage_btn,
            narrow_search_expanded: false,
            last_state: ToolbarRenderState {
                wide: true,
                narrow_search_expanded: false,
                active_filter_count: 0,
                paused: false,
                active_count: 0,
                paused_count: 0,
                quota_limit: 0,
                locale,
            },
            last_search_query: SmolStr::new_static(""),
            last_inline_ed_version,
            last_narrow_ed_version,
            actions,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn inline_search(&self) -> &SearchInputHandle {
        &self.inline_search
    }

    pub const fn narrow_search(&self) -> &SearchInputHandle {
        &self.narrow_search
    }

    pub const fn search_toggle_button_node(&self) -> NodeId {
        self.search_toggle_btn.root()
    }

    pub const fn filter_button_node(&self) -> NodeId {
        self.filter_btn.root()
    }

    pub const fn view_button_node(&self) -> NodeId {
        self.view_btn.root()
    }

    pub const fn pause_button_node(&self) -> NodeId {
        self.pause_btn.root()
    }

    pub const fn quota_badge_node(&self) -> NodeId {
        self.quota_badge.root()
    }

    pub const fn manage_button_node(&self) -> NodeId {
        self.manage_btn.root()
    }

    pub const fn is_wide(&self) -> bool {
        self.last_state.wide
    }

    pub const fn is_narrow_search_expanded(&self) -> bool {
        self.narrow_search_expanded
    }

    pub fn toggle_narrow_search(&mut self, window: &mut Window, theme: &Theme) -> bool {
        self.narrow_search_expanded = !self.narrow_search_expanded;
        self.apply_search_visibility(window, self.last_state.wide, theme);
        if self.narrow_search_expanded && !self.last_state.wide {
            let _ = self.narrow_search.focus(window);
        }
        self.narrow_search_expanded
    }

    pub fn focus_search(&mut self, window: &mut Window, theme: &Theme) {
        if self.last_state.wide {
            let _ = self.inline_search.focus(window);
        } else {
            if !self.narrow_search_expanded {
                self.narrow_search_expanded = true;
                self.apply_search_visibility(window, false, theme);
            }
            let _ = self.narrow_search.focus(window);
        }
    }

    pub fn sync_search_text(&mut self, window: &mut Window, query: &str) {
        let query_same = self.last_search_query.as_str() == query;
        let inline_node = self.inline_search.text_node();
        let inline_ed = window.editor(inline_node);
        let inline_ver = inline_ed.map_or(0, |ed| ed.version);
        if !(query_same && inline_ver == self.last_inline_ed_version) {
            if inline_ed.is_none_or(|ed| ed.buffer.as_str() != query) {
                self.inline_search.set_value(window, query, false);
            }
            self.last_inline_ed_version = window.editor(inline_node).map_or(0, |ed| ed.version);
        }

        let narrow_node = self.narrow_search.text_node();
        let narrow_ed = window.editor(narrow_node);
        let narrow_ver = narrow_ed.map_or(0, |ed| ed.version);
        if !(query_same && narrow_ver == self.last_narrow_ed_version) {
            if narrow_ed.is_none_or(|ed| ed.buffer.as_str() != query) {
                self.narrow_search.set_value(window, query, false);
            }
            self.last_narrow_ed_version = window.editor(narrow_node).map_or(0, |ed| ed.version);
        }

        if !query_same {
            self.last_search_query = SmolStr::new(query);
        }
    }

    pub fn set_filter_popover_active(&mut self, window: &mut Window, active: bool, theme: &Theme) {
        let _ = self.filter_btn.set_active(window, active, theme);
    }

    pub fn set_view_popover_active(&mut self, window: &mut Window, active: bool, theme: &Theme) {
        let _ = self.view_btn.set_active(window, active, theme);
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        width: f32,
        search_query: &str,
        active_filter_count: usize,
        stream_stats: (bool, usize, usize, u32),
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (paused, active_count, paused_count, quota_limit) = stream_stats;
        let locale = lang.current();
        let wide = width <= 0.0 || width >= WIDE_TOOLBAR_BREAKPOINT_PX;
        self.sync_search_text(window, search_query);

        let next = ToolbarRenderState {
            wide,
            narrow_search_expanded: self.narrow_search_expanded,
            active_filter_count,
            paused,
            active_count,
            paused_count,
            quota_limit,
            locale,
        };
        if next == self.last_state {
            return;
        }

        if next.wide != self.last_state.wide
            || next.narrow_search_expanded != self.last_state.narrow_search_expanded
        {
            self.apply_search_visibility(window, wide, theme);
        }

        if next.locale != self.last_state.locale {
            let search_ph = lang.text("widget.x_feed.search_placeholder_feed");
            let _ = self
                .filter_btn
                .set_label(window, lang.text("widget.x_feed.filters"));
            window.set_tooltip(self.search_toggle_btn.root(), Some(search_ph.clone()));
            window.set_a11y_label(self.search_toggle_btn.root(), search_ph);
            let view_tip = lang.text("widget.x_feed.view_and_alerts");
            window.set_tooltip(self.view_btn.root(), Some(view_tip.clone()));
            window.set_a11y_label(self.view_btn.root(), view_tip);
            let manage_tip = lang.text("widget.x_feed.manage");
            window.set_tooltip(self.manage_btn.root(), Some(manage_tip.clone()));
            window.set_a11y_label(self.manage_btn.root(), manage_tip);
        }

        if next.active_filter_count != self.last_state.active_filter_count {
            if active_filter_count > 0 {
                let _ = window.set_layout_style(self.filter_badge_slot, ls().flex_shrink(0.0));
                self.filter_badge.set_content(
                    window,
                    format_smolstr!("{active_filter_count}"),
                    BadgeTone::Accent,
                    theme,
                );
            } else {
                let _ = window
                    .set_layout_style(self.filter_badge_slot, ls().flex_shrink(0.0).display_none());
            }
        }

        if next.paused != self.last_state.paused || next.locale != self.last_state.locale {
            let icon = if paused {
                IconName::Play
            } else {
                IconName::Pause
            };
            let tip = if paused {
                lang.text("widget.x_feed.resume_stream")
            } else {
                lang.text("widget.x_feed.pause_stream")
            };
            let _ = self.pause_btn.set_icon(window, icon, theme);
            let _ = self.pause_btn.set_active(window, paused, theme);
            window.set_tooltip(self.pause_btn.root(), Some(tip.clone()));
            window.set_a11y_label(self.pause_btn.root(), tip);
        }

        if next.active_count != self.last_state.active_count
            || next.paused_count != self.last_state.paused_count
            || next.quota_limit != self.last_state.quota_limit
            || next.locale != self.last_state.locale
        {
            let tone =
                if paused_count > 0 || (quota_limit > 0 && active_count >= quota_limit as usize) {
                    BadgeTone::Warning
                } else {
                    BadgeTone::Neutral
                };
            self.quota_badge.set_content(
                window,
                format_smolstr!("{active_count}/{quota_limit}"),
                tone,
                theme,
            );
            let tip = (paused_count > 0).then(|| {
                t!(
                    lang.translate(),
                    "widget.x_feed.monitored_active_paused",
                    active = active_count,
                    paused = paused_count
                )
            });
            window.set_tooltip(self.quota_badge.root(), tip);
        }

        self.last_state = next;
    }

    pub fn actions_handle(&self) -> &Rc<RefCell<Vec<ToolbarAction>>> {
        &self.actions
    }

    fn apply_search_visibility(&mut self, window: &mut Window, wide: bool, theme: &Theme) {
        if wide {
            let _ = window.set_layout_style(
                self.inline_search_slot,
                ls().flex_grow(1.0)
                    .min_width(px(120.0))
                    .max_size(px(260.0), px(f32::INFINITY)),
            );
            let _ = window.set_layout_style(
                self.search_toggle_slot,
                ls().flex_shrink(0.0).display_none(),
            );
            let _ = window.set_layout_style(
                self.narrow_drawer,
                ls().column().width_percent(1.0).display_none(),
            );
        } else {
            let _ = window.set_layout_style(self.inline_search_slot, ls().display_none());
            let _ = window.set_layout_style(self.search_toggle_slot, ls().flex_shrink(0.0));
            let _ = self
                .search_toggle_btn
                .set_active(window, self.narrow_search_expanded, theme);
            let drawer_lay = if self.narrow_search_expanded {
                ls().column().width_percent(1.0)
            } else {
                ls().column().width_percent(1.0).display_none()
            };
            let _ = window.set_layout_style(self.narrow_drawer, drawer_lay);
        }
    }
}
