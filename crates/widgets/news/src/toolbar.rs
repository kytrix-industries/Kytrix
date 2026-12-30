use std::{
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};

use data_core::translation::LocalTranslationStatus;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::NewsKind;
use smol_str::SmolStr;
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{
            Button, ButtonHandle, ButtonStyle, ButtonTone, SegmentedControl,
            SegmentedControlHandle, SegmentedOption,
        },
        forms::SettingRow,
        icon::IconName,
        input::{SearchInput, SearchInputHandle},
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        scroll_area::ScrollArea,
        toggle::{Switch, SwitchHandle},
    },
    event::KeyCode,
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    math::px,
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    config::{CategoryMask, NewsAlertConfig, NewsConfig, NewsViewMode},
    view::{NewsUiAction, bump_counter},
};

const TOOLBAR_POPOVER_WIDTH_PX: f32 = 240.0;
const SHORT_VIEWPORT_POPOVER_THRESHOLD_PX: f32 = 340.0;
const SEARCH_WRAP_MIN_WIDTH_PX: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarPopoverKind {
    Filter,
    Alerts,
    Ai,
}

pub const fn view_mode_segment_index(mode: NewsViewMode) -> usize {
    match mode {
        NewsViewMode::Feed => 0,
        NewsViewMode::Headlines => 1,
    }
}

pub const fn segment_index_to_view_mode(idx: usize) -> NewsViewMode {
    match idx {
        0 => NewsViewMode::Feed,
        _ => NewsViewMode::Headlines,
    }
}

pub const fn disabled_category_count(mask: CategoryMask) -> u8 {
    (CategoryMask::ALL.bits() & !mask.bits()).count_ones() as u8
}

pub const fn filter_inline_label(disabled_count: u8) -> Option<SmolStr> {
    match disabled_count {
        0 => None,
        1 => Some(SmolStr::new_static("1")),
        2 => Some(SmolStr::new_static("2")),
        _ => Some(SmolStr::new_static("3")),
    }
}

pub const fn alerts_icon_for(alerts: NewsAlertConfig) -> IconName {
    if !alerts.sound_enabled && !alerts.toast_enabled {
        IconName::BellSlash
    } else {
        IconName::Bell
    }
}

pub const fn ai_status_hint_key(status: LocalTranslationStatus) -> Option<&'static str> {
    match status {
        LocalTranslationStatus::Ready | LocalTranslationStatus::Standby => None,
        LocalTranslationStatus::Loading => Some("widget.news.translate_model_loading_hint"),
        LocalTranslationStatus::ModelUnset => Some("widget.news.translate_model_missing_hint"),
        LocalTranslationStatus::ModelFileMissing => {
            Some("widget.news.translate_model_file_missing_hint")
        }
        LocalTranslationStatus::Failed => Some("widget.news.translate_model_load_failed_hint"),
        LocalTranslationStatus::Unavailable => Some("widget.news.translate_unavailable"),
    }
}

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn col_w(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap)).width_percent(1.0)
}

fn row_w(gap: f32) -> LayoutStyle {
    ls().row().gap(px(gap), px(0.0)).width_percent(1.0)
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

fn mount_text_content(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    content: TextContent,
    layout: LayoutStyle,
) -> NodeId {
    let style = content.style_override.clone().unwrap_or_default();
    let node = ui.mount_text_styled(parent, content.text.clone(), style, layout);
    ui.window.set_text_content(node, content);
    node
}

fn mount_switch_setting_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    checked: bool,
    on_toggle: impl FnMut() + 'static,
) -> SwitchHandle {
    let a11y_label = label.clone();
    let (_, sw) = SettingRow::new(label).mount_with(ctx, parent, move |cc, slot| {
        let sw = Switch::new(checked)
            .size(ControlSize::Xs)
            .mount_with(cc, slot, on_toggle);
        cc.window.set_a11y_label(sw.root(), a11y_label);
        sw
    });
    sw
}

struct FilterPopoverDom {
    reset_btn: ButtonHandle,
    cat_general: SwitchHandle,
    cat_crypto: SwitchHandle,
    cat_political: SwitchHandle,
}

impl FilterPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &NewsConfig,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        let hdr = mount_box_plain(
            ctx,
            body_parent,
            row_w(sp.xs.0).align_center().justify_between(),
        );
        let mut title_tc = TextContent::plain(tr.text("widget.news.filter"));
        title_tc.style_override = Some(
            ctx.theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        mount_text_content(ctx, hdr, title_tc, ls().flex_grow(1.0).min_width(px(0.0)));

        let emit_reset = Rc::clone(emit);
        let reset_btn = Button::new(tr.text("widget.news.reset"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .disabled(config.categories.is_all())
            .mount_with(ctx, hdr, move || {
                emit_reset(NewsUiAction::ResetCategories);
            });

        let emit_g = Rc::clone(emit);
        let cat_general = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.general"),
            config.categories.contains(NewsKind::General),
            move || emit_g(NewsUiAction::ToggleCategoryFlag(NewsKind::General)),
        );

        let emit_c = Rc::clone(emit);
        let cat_crypto = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.crypto"),
            config.categories.contains(NewsKind::Crypto),
            move || emit_c(NewsUiAction::ToggleCategoryFlag(NewsKind::Crypto)),
        );

        let emit_p = Rc::clone(emit);
        let cat_political = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.political"),
            config.categories.contains(NewsKind::Political),
            move || emit_p(NewsUiAction::ToggleCategoryFlag(NewsKind::Political)),
        );

        Self {
            reset_btn,
            cat_general,
            cat_crypto,
            cat_political,
        }
    }

    fn sync(&mut self, window: &mut Window, theme: &Theme, config: &NewsConfig) {
        self.reset_btn
            .set_disabled(window, config.categories.is_all(), theme);
        self.cat_general
            .set_checked(window, config.categories.contains(NewsKind::General), theme);
        self.cat_crypto
            .set_checked(window, config.categories.contains(NewsKind::Crypto), theme);
        self.cat_political.set_checked(
            window,
            config.categories.contains(NewsKind::Political),
            theme,
        );
    }
}

struct AlertsPopoverDom {
    sound_switch: SwitchHandle,
    toast_switch: SwitchHandle,
}

impl AlertsPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &NewsConfig,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        ctx.mount_text(
            body_parent,
            tr.text("widget.news.alerts_label"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let emit_snd = Rc::clone(emit);
        let sound_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.sound_enabled"),
            config.alerts.sound_enabled,
            move || emit_snd(NewsUiAction::ToggleSoundEnabled),
        );

        let emit_tst = Rc::clone(emit);
        let toast_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.toast_enabled"),
            config.alerts.toast_enabled,
            move || emit_tst(NewsUiAction::ToggleToastEnabled),
        );

        Self {
            sound_switch,
            toast_switch,
        }
    }

    fn sync(&mut self, window: &mut Window, theme: &Theme, config: &NewsConfig) {
        self.sound_switch
            .set_checked(window, config.alerts.sound_enabled, theme);
        self.toast_switch
            .set_checked(window, config.alerts.toast_enabled, theme);
    }
}

struct AiPopoverDom {
    auto_translate_switch: SwitchHandle,
    status_hint_node: NodeId,
    last_status_hint_key: Option<&'static str>,
}

impl AiPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        ctx.mount_text(
            body_parent,
            tr.text("widget.news.ai"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let emit_tr = Rc::clone(emit);
        let auto_translate_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.news.auto_translate"),
            config.auto_translate,
            move || emit_tr(NewsUiAction::ToggleAutoTranslate),
        );

        let hint_key = ai_status_hint_key(translation_status);
        let mut hint_tc =
            TextContent::plain(hint_key.map_or_else(|| SmolStr::new_static(""), |k| tr.text(k)));
        hint_tc.style_override = Some(
            ctx.theme
                .text_style(TextRole::Meta, p.text_muted)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let hint_lay = if hint_key.is_some() {
            ls().width_percent(1.0).min_width(px(0.0))
        } else {
            ls().display_none()
        };
        let status_hint_node = mount_text_content(ctx, body_parent, hint_tc, hint_lay);

        Self {
            auto_translate_switch,
            status_hint_node,
            last_status_hint_key: hint_key,
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
    ) {
        self.auto_translate_switch
            .set_checked(window, config.auto_translate, theme);
        let hint_key = ai_status_hint_key(translation_status);
        if self.last_status_hint_key != hint_key {
            self.last_status_hint_key = hint_key;
            if let Some(key) = hint_key {
                let _ = window.set_layout_style(
                    self.status_hint_node,
                    ls().width_percent(1.0).min_width(px(0.0)),
                );
                let _ = window.set_text(self.status_hint_node, tr.text(key));
            } else {
                let _ = window.set_layout_style(self.status_hint_node, ls().display_none());
            }
        }
    }
}

enum ActivePopoverContent {
    Filter(FilterPopoverDom),
    Alerts(AlertsPopoverDom),
    Ai(AiPopoverDom),
}

struct ActiveToolbarPopover {
    handle: PopoverHandle,
    dismissed: Rc<Cell<bool>>,
    content: ActivePopoverContent,
}

impl ActiveToolbarPopover {
    const fn kind(&self) -> ToolbarPopoverKind {
        match &self.content {
            ActivePopoverContent::Filter(_) => ToolbarPopoverKind::Filter,
            ActivePopoverContent::Alerts(_) => ToolbarPopoverKind::Alerts,
            ActivePopoverContent::Ai(_) => ToolbarPopoverKind::Ai,
        }
    }

    fn close(self, window: &mut Window) {
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.dismiss_overlay(self.handle.id());
        }
    }

    fn close_immediately(self, window: &mut Window) {
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.close_overlay_immediately(self.handle.id());
        }
    }
}

fn open_toolbar_popover_shell<T>(
    ui: &mut UiContext<'_>,
    anchor: NodeId,
    a11y_label: SmolStr,
    emit: &Rc<dyn Fn(NewsUiAction)>,
    build: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
) -> (PopoverHandle, Rc<Cell<bool>>, T) {
    bump_counter(|c| c.popover_rebuilds += 1);
    let dismissed = Rc::new(Cell::new(false));
    let dismissed_cb = Rc::clone(&dismissed);
    let emit_weak: Weak<dyn Fn(NewsUiAction)> = Rc::downgrade(emit);
    let vp_h = ui.window.viewport().height.0;
    let max_h = if vp_h.is_finite() {
        (vp_h - 16.0).max(160.0)
    } else {
        320.0
    };
    let mut built_slot: Option<T> = None;
    let handle = Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(TOOLBAR_POPOVER_WIDTH_PX))
        .max_height(px(max_h))
        .a11y_label(a11y_label)
        .open_anchored(
            ui,
            anchor,
            |ctx, panel| {
                let sp = ctx.theme.spacing;
                let body_parent = if vp_h < SHORT_VIEWPORT_POPOVER_THRESHOLD_PX {
                    let sa =
                        ScrollArea::new()
                            .axes(ScrollAxes::Vertical)
                            .layout(ls().width_percent(1.0).max_size(
                                px(TOOLBAR_POPOVER_WIDTH_PX),
                                px((max_h - 16.0).max(144.0)),
                            ))
                            .mount(ctx, panel);
                    mount_box_plain(ctx, sa.viewport(), col_w(sp.sm.0))
                } else {
                    panel
                };
                built_slot = Some(build(ctx, body_parent));
            },
            Some(Box::new(move |pid, _win| {
                dismissed_cb.set(true);
                if let Some(cb) = emit_weak.upgrade() {
                    cb(NewsUiAction::ToolbarPopoverDismissed(pid));
                }
            })),
        );
    let built = built_slot.expect("toolbar popover content");
    (handle, dismissed, built)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolbarSyncSig {
    view_mode: NewsViewMode,
    disabled_category_count: u8,
    alerts_muted: bool,
    open_popover: Option<ToolbarPopoverKind>,
    locale: Locale,
    theme_rev: u64,
}

pub struct NewsToolbarDom {
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    view_mode_seg: SegmentedControlHandle,
    search_wrap: NodeId,
    search_input: SearchInputHandle,
    filter_btn: ButtonHandle,
    alerts_btn: ButtonHandle,
    ai_btn: ButtonHandle,
    active_popover: Option<ActiveToolbarPopover>,
    last_search_query: SmolStr,
    last_search_ed_version: u64,
    last_sig: Option<ToolbarSyncSig>,
    emit: Rc<dyn Fn(NewsUiAction)>,
}

impl NewsToolbarDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        body_root: NodeId,
        config: &NewsConfig,
        locale: Locale,
        tr: &Translate,
        emit: &Rc<dyn Fn(NewsUiAction)>,
    ) -> Self {
        let (toolbar_root, toolbar_row) = PaneToolbar::new().mount(ui, body_root);
        bump_counter(|c| c.toolbar_rebuilds += 1);
        ui.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            tr.text("widget.names.news"),
            None,
        );
        ui.window
            .on_event(toolbar_root, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event
                    && matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::Enter)
                {
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let feed_lbl = tr.text("widget.news.view_feed");
        let head_lbl = tr.text("widget.news.view_headlines");
        let emit_vm = Rc::clone(emit);
        let view_mode_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("feed", IconName::Article, feed_lbl.clone())
                    .tooltip(feed_lbl),
                SegmentedOption::icon("headlines", IconName::List, head_lbl.clone())
                    .tooltip(head_lbl),
            ],
            view_mode_segment_index(config.view_mode),
        )
        .size(ControlSize::Xs)
        .a11y_label(tr.text("widget.news.view_mode_label"))
        .mount_with(ui, toolbar_row, move |idx| {
            emit_vm(NewsUiAction::ViewModeChanged(segment_index_to_view_mode(
                idx,
            )));
        });

        let search_wrap = mount_box_plain(
            ui,
            toolbar_row,
            ls().row()
                .align_center()
                .flex_basis(px(0.0))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(SEARCH_WRAP_MIN_WIDTH_PX))
                .height(ControlSize::Xs.height())
                .overflow_hidden(),
        );
        let emit_search = Rc::clone(emit);
        let search_ph = tr.text("widget.news.search_placeholder");
        let search_input = SearchInput::new("")
            .size(ControlSize::Xs)
            .placeholder(search_ph.clone())
            .a11y_label(search_ph)
            .mount_with(
                ui,
                search_wrap,
                move |next| emit_search(NewsUiAction::SearchChanged(next)),
                |_| {},
            );

        let emit_esc = Rc::clone(emit);
        let esc_handler = Rc::new(move |ev: &RoutedEvent| -> Propagation {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                modifiers,
                ..
            } = ev
                && modifiers.is_empty()
            {
                emit_esc(NewsUiAction::KeyEscape);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let esc_t = Rc::clone(&esc_handler);
        ui.window
            .on_event(search_input.root(), EventPhase::Target, move |ev, _| {
                esc_t(&ev.event)
            });
        ui.window
            .on_event(search_input.root(), EventPhase::Bubble, move |ev, _| {
                esc_handler(&ev.event)
            });

        let disabled_count = disabled_category_count(config.categories);
        let filter_lbl = tr.text("widget.news.filter");
        let emit_filter = Rc::clone(emit);
        let filter_btn = Button::icon(IconName::Filter, filter_lbl.clone())
            .inline_label(filter_inline_label(disabled_count))
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tabular(true)
            .tooltip(filter_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_filter(NewsUiAction::ToggleToolbarPopover(
                    ToolbarPopoverKind::Filter,
                ));
            });
        ui.window.set_a11y_expanded(filter_btn.root(), Some(false));

        let alerts_lbl = tr.text("widget.news.alerts_label");
        let emit_alerts = Rc::clone(emit);
        let alerts_btn = Button::icon(alerts_icon_for(config.alerts), alerts_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(alerts_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_alerts(NewsUiAction::ToggleToolbarPopover(
                    ToolbarPopoverKind::Alerts,
                ));
            });
        ui.window.set_a11y_expanded(alerts_btn.root(), Some(false));

        let ai_lbl = tr.text("widget.news.ai");
        let emit_ai = Rc::clone(emit);
        let ai_btn = Button::icon(IconName::Sparkle, ai_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(ai_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_ai(NewsUiAction::ToggleToolbarPopover(ToolbarPopoverKind::Ai));
            });
        ui.window.set_a11y_expanded(ai_btn.root(), Some(false));

        let last_search_ed_version = ui
            .window
            .editor(search_input.text_node())
            .map_or(0, |ed| ed.version);
        let last_sig = Some(ToolbarSyncSig {
            view_mode: config.view_mode,
            disabled_category_count: disabled_count,
            alerts_muted: !config.alerts.sound_enabled && !config.alerts.toast_enabled,
            open_popover: None,
            locale,
            theme_rev: 1,
        });

        Self {
            toolbar_root,
            toolbar_row,
            view_mode_seg,
            search_wrap,
            search_input,
            filter_btn,
            alerts_btn,
            ai_btn,
            active_popover: None,
            last_search_query: SmolStr::new_static(""),
            last_search_ed_version,
            last_sig,
            emit: Rc::clone(emit),
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &NewsConfig,
        search_query: &str,
        locale: Locale,
        theme_rev: u64,
    ) {
        let ed_node = self.search_input.text_node();
        let ed_version = window.editor(ed_node).map_or(0, |ed| ed.version);
        if self.last_search_query.as_str() != search_query
            || ed_version != self.last_search_ed_version
        {
            let matches_editor = window
                .editor(ed_node)
                .is_some_and(|ed| ed.buffer.as_str() == search_query);
            if !matches_editor {
                self.search_input.set_value(window, search_query, false);
            }
            self.last_search_query = SmolStr::new(search_query);
            self.last_search_ed_version = window.editor(ed_node).map_or(0, |ed| ed.version);
        }

        if let Some(pop) = &self.active_popover
            && (pop.dismissed.get() || !window.is_alive(pop.handle.panel()))
        {
            self.active_popover = None;
        }

        let disabled_count = disabled_category_count(config.categories);
        let next_sig = ToolbarSyncSig {
            view_mode: config.view_mode,
            disabled_category_count: disabled_count,
            alerts_muted: !config.alerts.sound_enabled && !config.alerts.toast_enabled,
            open_popover: self.active_popover_kind(),
            locale,
            theme_rev,
        };
        if self.last_sig == Some(next_sig) {
            return;
        }
        let prev_sig = self.last_sig;
        self.last_sig = Some(next_sig);

        let theme_changed = prev_sig.is_none_or(|p| p.theme_rev != theme_rev);
        let locale_changed = prev_sig.is_none_or(|p| p.locale != locale);

        if prev_sig.is_none_or(|p| p.view_mode != config.view_mode) {
            self.view_mode_seg.set_selected(
                window,
                view_mode_segment_index(config.view_mode),
                theme,
            );
        }

        if prev_sig.is_none_or(|p| p.disabled_category_count != disabled_count) {
            self.filter_btn
                .set_inline_label(window, filter_inline_label(disabled_count), theme);
        }

        if prev_sig.is_none_or(|p| p.alerts_muted != next_sig.alerts_muted) {
            self.alerts_btn
                .set_icon(window, alerts_icon_for(config.alerts), theme);
        }

        if prev_sig.is_none_or(|p| p.open_popover != next_sig.open_popover) {
            let filter_open = next_sig.open_popover == Some(ToolbarPopoverKind::Filter);
            let alerts_open = next_sig.open_popover == Some(ToolbarPopoverKind::Alerts);
            let ai_open = next_sig.open_popover == Some(ToolbarPopoverKind::Ai);
            self.filter_btn.set_active(window, filter_open, theme);
            self.alerts_btn.set_active(window, alerts_open, theme);
            self.ai_btn.set_active(window, ai_open, theme);
            window.set_a11y_expanded(self.filter_btn.root(), Some(filter_open));
            window.set_a11y_expanded(self.alerts_btn.root(), Some(alerts_open));
            window.set_a11y_expanded(self.ai_btn.root(), Some(ai_open));
        }

        if locale_changed {
            window.set_a11y_label(self.toolbar_row, tr.text("widget.names.news"));
            window.set_a11y_label(
                self.view_mode_seg.root(),
                tr.text("widget.news.view_mode_label"),
            );
            let buttons = self.view_mode_seg.buttons();
            if let Some(&b0) = buttons.first() {
                let lbl0 = tr.text("widget.news.view_feed");
                window.set_a11y_label(b0, lbl0.clone());
                window.set_tooltip(b0, Some(lbl0));
            }
            if let Some(&b1) = buttons.get(1) {
                let lbl1 = tr.text("widget.news.view_headlines");
                window.set_a11y_label(b1, lbl1.clone());
                window.set_tooltip(b1, Some(lbl1));
            }
            self.search_input.set_placeholder(
                window,
                tr.text("widget.news.search_placeholder"),
                theme,
            );
            let f_lbl = tr.text("widget.news.filter");
            window.set_a11y_label(self.filter_btn.root(), f_lbl.clone());
            window.set_tooltip(self.filter_btn.root(), Some(f_lbl));
            let a_lbl = tr.text("widget.news.alerts_label");
            window.set_a11y_label(self.alerts_btn.root(), a_lbl.clone());
            window.set_tooltip(self.alerts_btn.root(), Some(a_lbl));
            let ai_lbl = tr.text("widget.news.ai");
            window.set_a11y_label(self.ai_btn.root(), ai_lbl.clone());
            window.set_tooltip(self.ai_btn.root(), Some(ai_lbl));
        }

        if theme_changed {
            self.view_mode_seg.sync_theme(window, theme);
            self.filter_btn.sync_theme(window, theme);
            self.alerts_btn.sync_theme(window, theme);
            self.ai_btn.sync_theme(window, theme);
            if !locale_changed {
                self.search_input.set_placeholder(
                    window,
                    tr.text("widget.news.search_placeholder"),
                    theme,
                );
            }
        }

        let _ = self.search_wrap;
    }

    pub fn toggle_popover(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        kind: ToolbarPopoverKind,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
    ) {
        if let Some(pop) = &self.active_popover
            && (pop.dismissed.get() || !window.is_alive(pop.handle.panel()))
        {
            self.active_popover = None;
        }
        if let Some(prev) = self.active_popover.take() {
            let same_kind = prev.kind() == kind;
            prev.close(window);
            if same_kind {
                return;
            }
        }

        let emit = Rc::clone(&self.emit);
        let mut ui = UiContext::new(window, Arc::clone(theme));
        let (handle, dismissed, content) = match kind {
            ToolbarPopoverKind::Filter => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.filter_btn.root(),
                    tr.text("widget.news.filter"),
                    &emit,
                    |ctx, body| FilterPopoverDom::mount(ctx, body, tr, config, &emit),
                );
                (h, d, ActivePopoverContent::Filter(dom))
            }
            ToolbarPopoverKind::Alerts => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.alerts_btn.root(),
                    tr.text("widget.news.alerts_label"),
                    &emit,
                    |ctx, body| AlertsPopoverDom::mount(ctx, body, tr, config, &emit),
                );
                (h, d, ActivePopoverContent::Alerts(dom))
            }
            ToolbarPopoverKind::Ai => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.ai_btn.root(),
                    tr.text("widget.news.ai"),
                    &emit,
                    |ctx, body| {
                        AiPopoverDom::mount(ctx, body, tr, config, translation_status, &emit)
                    },
                );
                (h, d, ActivePopoverContent::Ai(dom))
            }
        };

        self.active_popover = Some(ActiveToolbarPopover {
            handle,
            dismissed,
            content,
        });
    }

    pub fn close_popover(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popover.take() {
            pop.close(window);
        }
    }

    pub fn close_popover_immediately(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popover.take() {
            pop.close_immediately(window);
        }
    }

    pub fn on_popover_dismissed(&mut self, pid: PopupId) {
        if self
            .active_popover
            .as_ref()
            .is_some_and(|p| p.handle.id() == pid)
        {
            self.active_popover = None;
        }
    }

    pub fn sync_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &NewsConfig,
        translation_status: LocalTranslationStatus,
    ) {
        let Some(pop) = &mut self.active_popover else {
            return;
        };
        if pop.dismissed.get() || !window.is_alive(pop.handle.panel()) {
            self.active_popover = None;
            return;
        }
        match &mut pop.content {
            ActivePopoverContent::Filter(dom) => dom.sync(window, theme, config),
            ActivePopoverContent::Alerts(dom) => dom.sync(window, theme, config),
            ActivePopoverContent::Ai(dom) => {
                dom.sync(window, theme, tr, config, translation_status)
            }
        }
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn toolbar_row(&self) -> NodeId {
        self.toolbar_row
    }

    pub fn view_mode_buttons(&self) -> &[NodeId] {
        self.view_mode_seg.buttons()
    }

    pub const fn search_input_node(&self) -> NodeId {
        self.search_input.text_node()
    }

    pub const fn search_input_root(&self) -> NodeId {
        self.search_input.root()
    }

    pub const fn filter_trigger_node(&self) -> NodeId {
        self.filter_btn.root()
    }

    pub const fn alerts_trigger_node(&self) -> NodeId {
        self.alerts_btn.root()
    }

    pub const fn ai_trigger_node(&self) -> NodeId {
        self.ai_btn.root()
    }

    pub fn active_popover_kind(&self) -> Option<ToolbarPopoverKind> {
        self.active_popover.as_ref().map(ActiveToolbarPopover::kind)
    }

    pub fn active_popover_panel(&self) -> Option<NodeId> {
        self.active_popover.as_ref().map(|p| p.handle.panel())
    }

    pub const fn alerts_button_icon(&self) -> Option<IconName> {
        self.alerts_btn.icon()
    }

    pub fn filter_inline_label_text(&self, window: &Window) -> Option<SmolStr> {
        if self.filter_btn.is_icon_only() {
            return None;
        }
        self.filter_btn
            .label_node()
            .and_then(|n| window.text_content(n))
            .map(|tc| tc.text.clone())
            .filter(|s| !s.is_empty())
    }

    pub fn focus_search(&self, window: &mut Window) -> bool {
        self.search_input.focus(window)
    }

    pub fn is_search_focused(&self, window: &Window) -> bool {
        window.focused_node() == Some(self.search_input.text_node())
    }
}
