use std::{
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};

use data_core::download::LocalTranslationStatus;
use i18n::{locale::Locale, t, translate::Translate};
use market_model::venue::VenueId;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        forms::SettingRow,
        input::{SearchInput, SearchInputHandle, TextInput, TextInputHandle},
        navigation::ScrollArea,
        overlay::{Popover, PopoverHandle},
        pane::PaneToolbar,
        toggle::{RadioGroup, RadioGroupHandle, RadioOption, Switch, SwitchHandle},
    },
    event::KeyCode,
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    config::{
        AssetClassPreference, CryptoSpotVenue, XFeedAlertConfig, XFeedConfig, XFeedFilterConfig,
    },
    text::TOOLBAR_NARROW_BREAKPOINT_PX,
    ui_types::{ToolbarPopoverKind, ToolbarRenderState, XFeedUiAction},
};

pub const FILTER_POPOVER_WIDTH_PX: f32 = 264.0;
pub const MARKET_POPOVER_WIDTH_PX: f32 = 272.0;
pub const ALERTS_POPOVER_WIDTH_PX: f32 = 248.0;
pub const AI_POPOVER_WIDTH_PX: f32 = 248.0;
const SHORT_VIEWPORT_POPOVER_THRESHOLD_PX: f32 = 340.0;
const SEARCH_WRAP_MIN_WIDTH_PX: f32 = 48.0;
const STATUS_DOT_SIZE_PX: f32 = 6.0;

pub fn is_toolbar_narrow(pane_width_px: f32) -> bool {
    pane_width_px.is_finite() && pane_width_px > 0.0 && pane_width_px < TOOLBAR_NARROW_BREAKPOINT_PX
}

pub fn accounts_inline_label(
    tr: &Translate,
    monitored_count: usize,
    is_narrow: bool,
) -> Option<SmolStr> {
    if is_narrow {
        return None;
    }
    let base = tr.text("widget.x_feed.accounts_button");
    if monitored_count > 0 {
        Some(format_smolstr!("{base} ({monitored_count})"))
    } else {
        Some(base)
    }
}

pub fn active_filter_count(filter: &XFeedFilterConfig, has_author_focus: bool) -> usize {
    filter.active_filter_count() + usize::from(has_author_focus)
}

pub fn filter_inline_label(active_count: usize) -> Option<SmolStr> {
    if active_count == 0 {
        None
    } else if active_count > 99 {
        Some(SmolStr::new_static("99+"))
    } else {
        Some(format_smolstr!("{active_count}"))
    }
}

pub const fn alerts_icon_for(alerts: &XFeedAlertConfig) -> IconName {
    if !alerts.sound_enabled && !alerts.toast_enabled {
        IconName::BellSlash
    } else {
        IconName::Bell
    }
}

pub const fn ai_status_hint_key(status: LocalTranslationStatus) -> Option<&'static str> {
    match status {
        LocalTranslationStatus::Ready => None,
        LocalTranslationStatus::ModelNotLoaded | LocalTranslationStatus::Loading => {
            Some("widget.x_feed.translate_model_missing_hint")
        }
        LocalTranslationStatus::Unavailable => Some("widget.x_feed.translate_unavailable"),
    }
}

pub const fn asset_class_index(pref: AssetClassPreference) -> usize {
    match pref {
        AssetClassPreference::CryptoFirst => 0,
        AssetClassPreference::EquitiesFirst => 1,
    }
}

pub const fn index_to_asset_class(idx: usize) -> AssetClassPreference {
    match idx {
        0 => AssetClassPreference::CryptoFirst,
        _ => AssetClassPreference::EquitiesFirst,
    }
}

pub const fn popover_width_for(kind: ToolbarPopoverKind) -> f32 {
    match kind {
        ToolbarPopoverKind::Filter => FILTER_POPOVER_WIDTH_PX,
        ToolbarPopoverKind::Market => MARKET_POPOVER_WIDTH_PX,
        ToolbarPopoverKind::Alerts => ALERTS_POPOVER_WIDTH_PX,
        ToolbarPopoverKind::Ai => AI_POPOVER_WIDTH_PX,
    }
}

pub struct ToolbarSyncCtx<'a> {
    pub theme: &'a Arc<Theme>,
    pub tr: &'a Translate,
    pub config: &'a XFeedConfig,
    pub state: &'a ToolbarRenderState,
    pub locale: Locale,
    pub theme_rev: u64,
}

fn ls() -> LayoutStyle {
    LayoutStyle::default()
}

fn col_w(gap: f32) -> LayoutStyle {
    ls().column().gap(px(0.0), px(gap)).width_percent(1.0)
}

fn row_c(gap: f32) -> LayoutStyle {
    ls().row().align_center().gap(px(gap), px(0.0))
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
    disabled: bool,
    on_toggle: impl FnMut() + 'static,
) -> SwitchHandle {
    let a11y_label = label.clone();
    let (_, sw) = SettingRow::new(label).mount_with(ctx, parent, move |cc, slot| {
        let sw = Switch::new(checked)
            .size(ControlSize::Xs)
            .disabled(disabled)
            .mount_with(cc, slot, on_toggle);
        cc.window.set_a11y_label(sw.root(), a11y_label);
        sw
    });
    sw
}

fn mount_keyword_chips(
    ctx: &mut UiContext<'_>,
    container: NodeId,
    keywords: &[SmolStr],
    tr: &Translate,
    is_highlight: bool,
    emit: &Rc<dyn Fn(XFeedUiAction)>,
) {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    ctx.clear_children(container);
    if keywords.is_empty() {
        ctx.set_layout_style(container, ls().display_none());
        return;
    }
    ctx.set_layout_style(
        container,
        ls().row().wrap().gap(sp.xs, sp.xs).width_percent(1.0),
    );
    let chip_bg = if is_highlight {
        p.accent_soft
    } else {
        p.control
    };
    let chip_fg = if is_highlight {
        p.accent
    } else {
        p.text_secondary
    };
    let remove_tip = tr.text("widget.x_feed.remove_keyword");
    for kw in keywords {
        let chip = ctx.mount_box(
            container,
            row_c(sp.xxs.0)
                .height(px(22.0))
                .padding(LogicalEdges::new(px(0.0), px(2.0), px(0.0), sp.xs))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(chip_bg)
                .with_radius(ctx.theme.radius.base),
        );
        ctx.mount_text(chip, kw.clone(), TextRole::CompactLabel, chip_fg, ls());
        let kw_rm = kw.clone();
        let emit_rm = Rc::clone(emit);
        let a11y = format_smolstr!("{remove_tip} {kw}");
        let _ = Button::icon(IconName::Close, a11y)
            .size(ControlSize::Xs)
            .style(ButtonStyle::TintOnly)
            .icon_size(IconSize::Xs.px())
            .tooltip(remove_tip.clone())
            .mount_with(ctx, chip, move || {
                if is_highlight {
                    emit_rm(XFeedUiAction::RemoveHighlightKeyword(kw_rm.clone()));
                } else {
                    emit_rm(XFeedUiAction::RemoveMuteKeyword(kw_rm.clone()));
                }
            });
    }
}

fn mount_keyword_editor_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    tr: &Translate,
    is_highlight: bool,
    emit: &Rc<dyn Fn(XFeedUiAction)>,
) -> TextInputHandle {
    let sp = ctx.theme.spacing;
    let row = mount_box_plain(ctx, parent, row_w(sp.xs.0).align_center());
    let input_wrap = mount_box_plain(
        ctx,
        row,
        ls().row()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0)),
    );
    let placeholder = tr.text("widget.x_feed.keyword_placeholder");
    let section_key = if is_highlight {
        "widget.x_feed.highlight_keywords"
    } else {
        "widget.x_feed.mute_keywords"
    };
    let a11y = tr.text(section_key);
    let submit_clear = Rc::new(Cell::new(false));
    let submit_clear_cb = Rc::clone(&submit_clear);
    let emit_sub = Rc::clone(emit);
    let input = TextInput::new("")
        .size(ControlSize::Xs)
        .placeholder(placeholder)
        .a11y_label(a11y)
        .mount_with(
            ctx,
            input_wrap,
            |_| {},
            move |val| {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    if is_highlight {
                        emit_sub(XFeedUiAction::AddHighlightKeyword(SmolStr::new(trimmed)));
                    } else {
                        emit_sub(XFeedUiAction::AddMuteKeyword(SmolStr::new(trimmed)));
                    }
                    submit_clear_cb.set(true);
                }
            },
        );
    let mut input_for_enter = input.clone();
    ctx.window
        .on_event(input.text_node(), EventPhase::Target, move |_, win| {
            if submit_clear.replace(false) {
                input_for_enter.set_value(win, "", false);
            }
            Propagation::Continue
        });

    let add_clicked = Rc::new(Cell::new(false));
    let add_clicked_cb = Rc::clone(&add_clicked);
    let add_lbl = tr.text("widget.x_feed.add_keyword");
    let add_btn = Button::icon(IconName::Plus, add_lbl.clone())
        .size(ControlSize::Xs)
        .style(ButtonStyle::Surface)
        .tone(ButtonTone::Default)
        .tooltip(add_lbl)
        .mount_with(ctx, row, move || {
            add_clicked_cb.set(true);
        });
    let mut input_for_btn = input.clone();
    let emit_btn = Rc::clone(emit);
    ctx.window
        .on_event(add_btn.root(), EventPhase::Target, move |_, win| {
            if add_clicked.replace(false) {
                let raw = input_for_btn.value(win);
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    if is_highlight {
                        emit_btn(XFeedUiAction::AddHighlightKeyword(SmolStr::new(trimmed)));
                    } else {
                        emit_btn(XFeedUiAction::AddMuteKeyword(SmolStr::new(trimmed)));
                    }
                    input_for_btn.set_value(win, "", false);
                }
            }
            Propagation::Continue
        });

    input
}

struct FilterPopoverDom {
    reset_btn: ButtonHandle,
    author_focus_row: NodeId,
    author_focus_text: NodeId,
    show_reposts: SwitchHandle,
    show_quotes: SwitchHandle,
    media_only: SwitchHandle,
    priority_only: SwitchHandle,
    show_thumbnails: SwitchHandle,
    highlight_chips_row: NodeId,
    mute_chips_row: NodeId,
    last_author_focus: Option<SmolStr>,
    last_highlight_keywords: Vec<SmolStr>,
    last_mute_keywords: Vec<SmolStr>,
    emit: Rc<dyn Fn(XFeedUiAction)>,
}

impl FilterPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &XFeedConfig,
        state: &ToolbarRenderState,
        emit: &Rc<dyn Fn(XFeedUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;

        let hdr = mount_box_plain(
            ctx,
            body_parent,
            row_w(sp.xs.0).align_center().justify_between(),
        );
        let mut title_tc = TextContent::plain(tr.text("widget.x_feed.filter_title"));
        title_tc.style_override = Some(
            ctx.theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        mount_text_content(ctx, hdr, title_tc, ls().flex_grow(1.0).min_width(px(0.0)));

        let reset_disabled =
            config.filter.is_default_filters() && state.author_focus_handle.is_none();
        let emit_reset = Rc::clone(emit);
        let reset_btn = Button::new(tr.text("widget.x_feed.filter_reset"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .disabled(reset_disabled)
            .mount_with(ctx, hdr, move || {
                emit_reset(XFeedUiAction::ResetFilters);
            });

        let focus_visible = state.author_focus_handle.is_some();
        let author_focus_lay = if focus_visible {
            row_w(sp.xs.0)
                .align_center()
                .justify_between()
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
        } else {
            ls().display_none()
        };
        let author_focus_row = ctx.mount_box(
            body_parent,
            author_focus_lay,
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(ctx.theme.radius.base),
        );
        let focus_text_val = state
            .author_focus_handle
            .as_deref()
            .map(|handle| t!(tr, "widget.x_feed.author_focus_banner", handle = handle))
            .unwrap_or_default();
        let mut focus_tc = TextContent::plain(focus_text_val);
        focus_tc.style_override = Some(
            ctx.theme
                .text_style(TextRole::CompactLabel, p.accent)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let author_focus_text = mount_text_content(
            ctx,
            author_focus_row,
            focus_tc,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let emit_clear = Rc::clone(emit);
        let _ = Button::new(tr.text("widget.x_feed.clear_author_focus"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, author_focus_row, move || {
                emit_clear(XFeedUiAction::ClearAuthorFocus);
            });

        let emit_rep = Rc::clone(emit);
        let show_reposts = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.show_reposts"),
            config.filter.show_reposts,
            false,
            move || emit_rep(XFeedUiAction::ToggleShowReposts),
        );

        let emit_quo = Rc::clone(emit);
        let show_quotes = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.show_quotes"),
            config.filter.show_quotes,
            false,
            move || emit_quo(XFeedUiAction::ToggleShowQuotes),
        );

        let emit_med = Rc::clone(emit);
        let media_only = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.media_only"),
            config.filter.media_only,
            false,
            move || emit_med(XFeedUiAction::ToggleMediaOnly),
        );

        let emit_pri = Rc::clone(emit);
        let priority_only = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.priority_only"),
            config.filter.priority_only,
            false,
            move || emit_pri(XFeedUiAction::TogglePriorityOnly),
        );

        let emit_th = Rc::clone(emit);
        let show_thumbnails = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.show_thumbnails"),
            config.filter.show_thumbnails,
            false,
            move || emit_th(XFeedUiAction::ToggleShowThumbnails),
        );

        Separator::horizontal().mount(ctx, body_parent);

        let hl_sec = mount_box_plain(ctx, body_parent, col_w(sp.xs.0));
        ctx.mount_text(
            hl_sec,
            tr.text("widget.x_feed.highlight_keywords"),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );
        let highlight_chips_row = mount_box_plain(ctx, hl_sec, ls().display_none());
        mount_keyword_chips(
            ctx,
            highlight_chips_row,
            &config.filter.highlight_keywords,
            tr,
            true,
            emit,
        );
        let _ = mount_keyword_editor_row(ctx, hl_sec, tr, true, emit);

        let mute_sec = mount_box_plain(ctx, body_parent, col_w(sp.xs.0));
        ctx.mount_text(
            mute_sec,
            tr.text("widget.x_feed.mute_keywords"),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );
        let mute_chips_row = mount_box_plain(ctx, mute_sec, ls().display_none());
        mount_keyword_chips(
            ctx,
            mute_chips_row,
            &config.filter.mute_keywords,
            tr,
            false,
            emit,
        );
        let _ = mount_keyword_editor_row(ctx, mute_sec, tr, false, emit);

        Self {
            reset_btn,
            author_focus_row,
            author_focus_text,
            show_reposts,
            show_quotes,
            media_only,
            priority_only,
            show_thumbnails,
            highlight_chips_row,
            mute_chips_row,
            last_author_focus: state.author_focus_handle.clone(),
            last_highlight_keywords: config.filter.highlight_keywords.clone(),
            last_mute_keywords: config.filter.mute_keywords.clone(),
            emit: Rc::clone(emit),
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        config: &XFeedConfig,
        state: &ToolbarRenderState,
    ) {
        let reset_disabled =
            config.filter.is_default_filters() && state.author_focus_handle.is_none();
        self.reset_btn.set_disabled(window, reset_disabled, theme);
        self.show_reposts
            .set_checked(window, config.filter.show_reposts, theme);
        self.show_quotes
            .set_checked(window, config.filter.show_quotes, theme);
        self.media_only
            .set_checked(window, config.filter.media_only, theme);
        self.priority_only
            .set_checked(window, config.filter.priority_only, theme);
        self.show_thumbnails
            .set_checked(window, config.filter.show_thumbnails, theme);

        if self.last_author_focus != state.author_focus_handle {
            self.last_author_focus = state.author_focus_handle.clone();
            let sp = theme.spacing;
            if let Some(handle) = &state.author_focus_handle {
                let _ = window.set_layout_style(
                    self.author_focus_row,
                    row_w(sp.xs.0)
                        .align_center()
                        .justify_between()
                        .padding(LogicalEdges::xy(sp.sm, sp.xs)),
                );
                let txt = t!(
                    tr,
                    "widget.x_feed.author_focus_banner",
                    handle = handle.as_str()
                );
                let _ = window.set_text(self.author_focus_text, txt);
            } else {
                let _ = window.set_layout_style(self.author_focus_row, ls().display_none());
            }
        }

        if self.last_highlight_keywords != config.filter.highlight_keywords {
            self.last_highlight_keywords = config.filter.highlight_keywords.clone();
            let mut ui = UiContext::new(window, Arc::clone(theme));
            mount_keyword_chips(
                &mut ui,
                self.highlight_chips_row,
                &config.filter.highlight_keywords,
                tr,
                true,
                &self.emit,
            );
        }

        if self.last_mute_keywords != config.filter.mute_keywords {
            self.last_mute_keywords = config.filter.mute_keywords.clone();
            let mut ui = UiContext::new(window, Arc::clone(theme));
            mount_keyword_chips(
                &mut ui,
                self.mute_chips_row,
                &config.filter.mute_keywords,
                tr,
                false,
                &self.emit,
            );
        }
    }
}

struct CryptoVenueRowDom {
    bound_venue: Rc<Cell<CryptoSpotVenue>>,
    icon_node: NodeId,
    name_node: NodeId,
    status_dot: NodeId,
    up_btn: ButtonHandle,
    down_btn: ButtonHandle,
    last_connected: bool,
}

fn is_venue_connected(state: &ToolbarRenderState, venue: VenueId) -> bool {
    if state.us_equities_venue.venue == venue {
        return state.us_equities_venue.connected;
    }
    state
        .crypto_venues
        .iter()
        .find(|v| v.venue == venue)
        .is_some_and(|v| v.connected)
}

fn venue_status_color(theme: &Theme, connected: bool) -> ui::color::Color {
    if connected {
        theme.palette.success
    } else {
        theme.palette.text_dim
    }
}

fn venue_status_tooltip(tr: &Translate, connected: bool) -> SmolStr {
    if connected {
        tr.text("widget.x_feed.venue_connected")
    } else {
        tr.text("widget.x_feed.venue_disconnected")
    }
}

struct MarketPopoverDom {
    show_sparklines: SwitchHandle,
    crypto_rows: [CryptoVenueRowDom; 3],
    equities_dot: NodeId,
    equities_switch: SwitchHandle,
    asset_class_radio: RadioGroupHandle,
    last_equities_connected: bool,
}

impl MarketPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &XFeedConfig,
        state: &ToolbarRenderState,
        emit: &Rc<dyn Fn(XFeedUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let r = ctx.theme.radius;

        ctx.mount_text(
            body_parent,
            tr.text("widget.x_feed.market_title"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0),
        );

        let emit_spk = Rc::clone(emit);
        let show_sparklines = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.show_sparklines"),
            config.market.show_sparklines,
            false,
            move || emit_spk(XFeedUiAction::ToggleShowSparklines),
        );

        Separator::horizontal().mount(ctx, body_parent);

        let crypto_sec = mount_box_plain(ctx, body_parent, col_w(sp.xs.0));
        ctx.mount_text(
            crypto_sec,
            tr.text("widget.x_feed.crypto_spot_priority"),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );

        let ordered = config.market.crypto_spot_priority_deduped();
        let move_up_lbl = tr.text("widget.x_feed.move_up");
        let move_down_lbl = tr.text("widget.x_feed.move_down");
        let mut rows_vec = Vec::with_capacity(3);
        for (idx, venue) in ordered.into_iter().enumerate() {
            let connected = is_venue_connected(state, venue.venue_id());
            let row = ctx.mount_surface(
                crypto_sec,
                SurfaceRole::SectionCard,
                row_w(sp.xs.0)
                    .height(ctx.theme.chrome.row_height)
                    .align_center()
                    .padding(LogicalEdges::xy(sp.sm, px(0.0))),
            );
            let icon_node = Icon::new(venue.brand_icon())
                .icon_size(IconSize::Sm)
                .color(p.text_primary)
                .mount(ctx, row);
            ctx.window.set_pointer_transparent(icon_node, true);

            let venue_name = tr.text(venue.display_name_key());
            let mut name_tc = TextContent::plain(venue_name.clone());
            name_tc.style_override = Some(
                ctx.theme
                    .text_style(TextRole::ControlLabel, p.text_primary)
                    .with_wrap(TextWrap::NoWrap)
                    .with_overflow(TextOverflow::Ellipsis)
                    .with_max_lines(Some(1)),
            );
            let name_node = mount_text_content(
                ctx,
                row,
                name_tc,
                ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
            );

            let status_dot = ctx.mount_box(
                row,
                ls().size(px(STATUS_DOT_SIZE_PX), px(STATUS_DOT_SIZE_PX))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(venue_status_color(&ctx.theme, connected))
                    .with_radius(r.pill),
            );
            let dot_tip = venue_status_tooltip(tr, connected);
            ctx.set_tooltip(status_dot, dot_tip.clone());
            ctx.set_a11y(status_dot, accesskit::Role::Label, dot_tip, None);

            let bound_venue = Rc::new(Cell::new(venue));
            let bv_up = Rc::clone(&bound_venue);
            let emit_up = Rc::clone(emit);
            let up_a11y = format_smolstr!("{move_up_lbl} {venue_name}");
            let up_btn = Button::icon(IconName::ArrowUp, up_a11y)
                .size(ControlSize::Xs)
                .style(ButtonStyle::Surface)
                .tone(ButtonTone::Default)
                .disabled(idx == 0)
                .tooltip(move_up_lbl.clone())
                .mount_with(ctx, row, move || {
                    emit_up(XFeedUiAction::MoveCryptoVenueUp(bv_up.get()));
                });

            let bv_dn = Rc::clone(&bound_venue);
            let emit_dn = Rc::clone(emit);
            let dn_a11y = format_smolstr!("{move_down_lbl} {venue_name}");
            let down_btn = Button::icon(IconName::ArrowDown, dn_a11y)
                .size(ControlSize::Xs)
                .style(ButtonStyle::Surface)
                .tone(ButtonTone::Default)
                .disabled(idx + 1 >= 3)
                .tooltip(move_down_lbl.clone())
                .mount_with(ctx, row, move || {
                    emit_dn(XFeedUiAction::MoveCryptoVenueDown(bv_dn.get()));
                });

            rows_vec.push(CryptoVenueRowDom {
                bound_venue,
                icon_node,
                name_node,
                status_dot,
                up_btn,
                down_btn,
                last_connected: connected,
            });
        }
        let crypto_rows: [CryptoVenueRowDom; 3] = rows_vec
            .try_into()
            .ok()
            .expect("crypto spot venue priority has 3 entries");

        Separator::horizontal().mount(ctx, body_parent);

        let eq_sec = mount_box_plain(ctx, body_parent, col_w(sp.xs.0));
        ctx.mount_text(
            eq_sec,
            tr.text("widget.x_feed.us_equities_spot"),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );
        let eq_connected = is_venue_connected(state, VenueId::Longbridge);
        let eq_row = ctx.mount_surface(
            eq_sec,
            SurfaceRole::SectionCard,
            row_w(sp.xs.0)
                .height(ctx.theme.chrome.row_height)
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0))),
        );
        let eq_icon = Icon::new(IconName::BrandLongbridge)
            .icon_size(IconSize::Sm)
            .color(p.text_primary)
            .mount(ctx, eq_row);
        ctx.window.set_pointer_transparent(eq_icon, true);
        let mut eq_name_tc = TextContent::plain(tr.text(VenueId::Longbridge.display_name_key()));
        eq_name_tc.style_override = Some(
            ctx.theme
                .text_style(TextRole::ControlLabel, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        mount_text_content(
            ctx,
            eq_row,
            eq_name_tc,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );
        let equities_dot = ctx.mount_box(
            eq_row,
            ls().size(px(STATUS_DOT_SIZE_PX), px(STATUS_DOT_SIZE_PX))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(venue_status_color(&ctx.theme, eq_connected))
                .with_radius(r.pill),
        );
        let eq_tip = venue_status_tooltip(tr, eq_connected);
        ctx.set_tooltip(equities_dot, eq_tip.clone());
        ctx.set_a11y(equities_dot, accesskit::Role::Label, eq_tip, None);

        let eq_a11y = tr.text("widget.x_feed.enable_us_equities");
        let emit_eq = Rc::clone(emit);
        let equities_switch = Switch::new(config.market.us_equities_enabled)
            .size(ControlSize::Xs)
            .mount_with(ctx, eq_row, move || {
                emit_eq(XFeedUiAction::ToggleUsEquities);
            });
        ctx.window.set_a11y_label(equities_switch.root(), eq_a11y);

        Separator::horizontal().mount(ctx, body_parent);

        let pref_sec = mount_box_plain(ctx, body_parent, col_w(sp.xs.0));
        let pref_lbl = tr.text("widget.x_feed.asset_class_priority");
        ctx.mount_text(
            pref_sec,
            pref_lbl.clone(),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );
        let emit_pref = Rc::clone(emit);
        let asset_class_radio = RadioGroup::new(
            vec![
                RadioOption::new("crypto", tr.text("widget.x_feed.asset_class_crypto")),
                RadioOption::new("equities", tr.text("widget.x_feed.asset_class_equities")),
            ],
            Some(asset_class_index(config.market.asset_class_preference)),
        )
        .size(ControlSize::Xs)
        .a11y_label(pref_lbl)
        .mount_with(ctx, pref_sec, move |idx| {
            emit_pref(XFeedUiAction::SetAssetClassPreference(
                index_to_asset_class(idx),
            ));
        });

        Self {
            show_sparklines,
            crypto_rows,
            equities_dot,
            equities_switch,
            asset_class_radio,
            last_equities_connected: eq_connected,
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        tr: &Translate,
        config: &XFeedConfig,
        state: &ToolbarRenderState,
    ) {
        self.show_sparklines
            .set_checked(window, config.market.show_sparklines, theme);

        let ordered = config.market.crypto_spot_priority_deduped();
        let move_up_lbl = tr.text("widget.x_feed.move_up");
        let move_down_lbl = tr.text("widget.x_feed.move_down");
        for (idx, (&venue, row)) in ordered.iter().zip(self.crypto_rows.iter_mut()).enumerate() {
            let connected = is_venue_connected(state, venue.venue_id());
            if row.bound_venue.get() != venue {
                row.bound_venue.set(venue);
                Icon::new(venue.brand_icon())
                    .icon_size(IconSize::Sm)
                    .color(theme.palette.text_primary)
                    .update_node(window, row.icon_node, theme.palette.text_primary);
                let venue_name = tr.text(venue.display_name_key());
                let _ = window.set_text(row.name_node, venue_name.clone());
                window.set_a11y_label(
                    row.up_btn.root(),
                    format_smolstr!("{move_up_lbl} {venue_name}"),
                );
                window.set_a11y_label(
                    row.down_btn.root(),
                    format_smolstr!("{move_down_lbl} {venue_name}"),
                );
            }
            if row.last_connected != connected {
                row.last_connected = connected;
                let _ = window.set_visual_style(
                    row.status_dot,
                    VisualStyle::default()
                        .with_background(venue_status_color(theme, connected))
                        .with_radius(theme.radius.pill),
                );
                let tip = venue_status_tooltip(tr, connected);
                window.set_tooltip(row.status_dot, Some(tip.clone()));
                window.set_a11y_label(row.status_dot, tip);
            }
            row.up_btn.set_disabled(window, idx == 0, theme);
            row.down_btn.set_disabled(window, idx + 1 >= 3, theme);
        }

        let eq_connected = is_venue_connected(state, VenueId::Longbridge);
        if self.last_equities_connected != eq_connected {
            self.last_equities_connected = eq_connected;
            let _ = window.set_visual_style(
                self.equities_dot,
                VisualStyle::default()
                    .with_background(venue_status_color(theme, eq_connected))
                    .with_radius(theme.radius.pill),
            );
            let tip = venue_status_tooltip(tr, eq_connected);
            window.set_tooltip(self.equities_dot, Some(tip.clone()));
            window.set_a11y_label(self.equities_dot, tip);
        }
        self.equities_switch
            .set_checked(window, config.market.us_equities_enabled, theme);
        self.asset_class_radio.set_selected(
            window,
            Some(asset_class_index(config.market.asset_class_preference)),
            theme,
        );
    }
}

struct AlertsPopoverDom {
    sound_switch: SwitchHandle,
    priority_sound_switch: SwitchHandle,
    toast_switch: SwitchHandle,
}

impl AlertsPopoverDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        body_parent: NodeId,
        tr: &Translate,
        config: &XFeedConfig,
        emit: &Rc<dyn Fn(XFeedUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        ctx.mount_text(
            body_parent,
            tr.text("widget.x_feed.alerts_title"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let emit_snd = Rc::clone(emit);
        let sound_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.sound_alerts"),
            config.alerts.sound_enabled,
            false,
            move || emit_snd(XFeedUiAction::ToggleSoundEnabled),
        );

        let emit_pri = Rc::clone(emit);
        let priority_sound_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.priority_sound_only"),
            config.alerts.priority_sound_only,
            !config.alerts.sound_enabled,
            move || emit_pri(XFeedUiAction::TogglePrioritySoundOnly),
        );

        let emit_tst = Rc::clone(emit);
        let toast_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.toast_alerts"),
            config.alerts.toast_enabled,
            false,
            move || emit_tst(XFeedUiAction::ToggleToastEnabled),
        );

        Self {
            sound_switch,
            priority_sound_switch,
            toast_switch,
        }
    }

    fn sync(&mut self, window: &mut Window, theme: &Theme, config: &XFeedConfig) {
        self.sound_switch
            .set_checked(window, config.alerts.sound_enabled, theme);
        self.priority_sound_switch
            .set_checked(window, config.alerts.priority_sound_only, theme);
        self.priority_sound_switch
            .set_disabled(window, !config.alerts.sound_enabled, theme);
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
        config: &XFeedConfig,
        translation_status: LocalTranslationStatus,
        emit: &Rc<dyn Fn(XFeedUiAction)>,
    ) -> Self {
        let p = ctx.theme.palette;
        ctx.mount_text(
            body_parent,
            tr.text("widget.x_feed.ai_title"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let emit_tr = Rc::clone(emit);
        let auto_translate_switch = mount_switch_setting_row(
            ctx,
            body_parent,
            tr.text("widget.x_feed.auto_translate"),
            config.auto_translate,
            false,
            move || emit_tr(XFeedUiAction::ToggleAutoTranslate),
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
        config: &XFeedConfig,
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
    Market(MarketPopoverDom),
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
            ActivePopoverContent::Market(_) => ToolbarPopoverKind::Market,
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
    width_px: f32,
    always_scroll: bool,
    a11y_label: SmolStr,
    emit: &Rc<dyn Fn(XFeedUiAction)>,
    build: impl FnOnce(&mut UiContext<'_>, NodeId) -> T,
) -> (PopoverHandle, Rc<Cell<bool>>, T) {
    let dismissed = Rc::new(Cell::new(false));
    let dismissed_cb = Rc::clone(&dismissed);
    let emit_weak: Weak<dyn Fn(XFeedUiAction)> = Rc::downgrade(emit);
    let vp_h = ui.window.viewport().height.0;
    let max_h = if vp_h.is_finite() && vp_h > 0.0 {
        (vp_h - 16.0).max(160.0)
    } else {
        360.0
    };
    let use_scroll = always_scroll
        || (vp_h.is_finite() && vp_h > 0.0 && vp_h < SHORT_VIEWPORT_POPOVER_THRESHOLD_PX);
    let mut built_slot: Option<T> = None;
    let handle = Popover::new()
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .width(px(width_px))
        .max_height(px(max_h))
        .a11y_label(a11y_label)
        .open_anchored(
            ui,
            anchor,
            |ctx, panel| {
                let sp = ctx.theme.spacing;
                let body_parent = if use_scroll {
                    let sa = ScrollArea::new()
                        .axes(ScrollAxes::Vertical)
                        .layout(ls().width_percent(1.0).max_size(
                            px((width_px - 16.0).max(120.0)),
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
                    cb(XFeedUiAction::ToolbarPopoverDismissed(u64::from(pid.0)));
                }
            })),
        );
    let built = built_slot.expect("toolbar popover content");
    (handle, dismissed, built)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolbarSyncSig {
    monitored_count: usize,
    is_narrow: bool,
    active_filter_count: usize,
    alerts_muted: bool,
    open_popover: Option<ToolbarPopoverKind>,
    locale: Locale,
    theme_rev: u64,
}

pub struct XFeedToolbarDom {
    toolbar_root: NodeId,
    toolbar_row: NodeId,
    accounts_btn: ButtonHandle,
    search_wrap: NodeId,
    search_input: SearchInputHandle,
    filter_btn: ButtonHandle,
    market_btn: ButtonHandle,
    alerts_btn: ButtonHandle,
    ai_btn: ButtonHandle,
    active_popover: Option<ActiveToolbarPopover>,
    last_search_query: SmolStr,
    last_search_ed_version: u64,
    last_sig: Option<ToolbarSyncSig>,
    emit: Rc<dyn Fn(XFeedUiAction)>,
}

impl XFeedToolbarDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        body_root: NodeId,
        ctx: &ToolbarSyncCtx<'_>,
        emit: &Rc<dyn Fn(XFeedUiAction)>,
    ) -> Self {
        let (toolbar_root, toolbar_row) = PaneToolbar::new().mount(ui, body_root);
        ui.set_a11y(
            toolbar_row,
            accesskit::Role::Toolbar,
            ctx.tr.text("widget.names.x_feed"),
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

        let accounts_lbl = ctx.tr.text("widget.x_feed.accounts_button");
        let accounts_inline =
            accounts_inline_label(ctx.tr, ctx.state.monitored_count, ctx.state.is_narrow);
        let emit_acc = Rc::clone(emit);
        let accounts_btn = Button::icon(IconName::UserCircleGear, accounts_lbl.clone())
            .inline_label(accounts_inline)
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tabular(true)
            .tooltip(accounts_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_acc(XFeedUiAction::OpenAccountsModal);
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
        let search_ph = ctx.tr.text("widget.x_feed.search_posts_placeholder");
        let search_input = SearchInput::new(ctx.state.search_query.as_str())
            .size(ControlSize::Xs)
            .placeholder(search_ph.clone())
            .a11y_label(search_ph)
            .mount_with(
                ui,
                search_wrap,
                move |next| emit_search(XFeedUiAction::SearchChanged(next)),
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
                emit_esc(XFeedUiAction::KeyEscape);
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

        let filter_lbl = ctx.tr.text("widget.x_feed.filter_title");
        let emit_filter = Rc::clone(emit);
        let filter_btn = Button::icon(IconName::Filter, filter_lbl.clone())
            .inline_label(filter_inline_label(ctx.state.active_filter_count))
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tabular(true)
            .tooltip(filter_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_filter(XFeedUiAction::ToggleToolbarPopover(
                    ToolbarPopoverKind::Filter,
                ));
            });
        ui.window.set_a11y_expanded(filter_btn.root(), Some(false));

        let market_lbl = ctx.tr.text("widget.x_feed.market_title");
        let emit_market = Rc::clone(emit);
        let market_btn = Button::icon(IconName::LineChart, market_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(market_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_market(XFeedUiAction::ToggleToolbarPopover(
                    ToolbarPopoverKind::Market,
                ));
            });
        ui.window.set_a11y_expanded(market_btn.root(), Some(false));

        let alerts_lbl = ctx.tr.text("widget.x_feed.alerts_title");
        let emit_alerts = Rc::clone(emit);
        let alerts_btn = Button::icon(alerts_icon_for(&ctx.config.alerts), alerts_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(alerts_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_alerts(XFeedUiAction::ToggleToolbarPopover(
                    ToolbarPopoverKind::Alerts,
                ));
            });
        ui.window.set_a11y_expanded(alerts_btn.root(), Some(false));

        let ai_lbl = ctx.tr.text("widget.x_feed.ai_title");
        let emit_ai = Rc::clone(emit);
        let ai_btn = Button::icon(IconName::Sparkle, ai_lbl.clone())
            .size(ControlSize::Xs)
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .tooltip(ai_lbl)
            .mount_with(ui, toolbar_row, move || {
                emit_ai(XFeedUiAction::ToggleToolbarPopover(ToolbarPopoverKind::Ai));
            });
        ui.window.set_a11y_expanded(ai_btn.root(), Some(false));

        let last_search_ed_version = ui
            .window
            .editor(search_input.text_node())
            .map_or(0, |ed| ed.version);
        let last_sig = Some(ToolbarSyncSig {
            monitored_count: ctx.state.monitored_count,
            is_narrow: ctx.state.is_narrow,
            active_filter_count: ctx.state.active_filter_count,
            alerts_muted: !ctx.config.alerts.sound_enabled && !ctx.config.alerts.toast_enabled,
            open_popover: None,
            locale: ctx.locale,
            theme_rev: ctx.theme_rev,
        });

        Self {
            toolbar_root,
            toolbar_row,
            accounts_btn,
            search_wrap,
            search_input,
            filter_btn,
            market_btn,
            alerts_btn,
            ai_btn,
            active_popover: None,
            last_search_query: ctx.state.search_query.clone(),
            last_search_ed_version,
            last_sig,
            emit: Rc::clone(emit),
        }
    }

    pub fn sync(&mut self, window: &mut Window, ctx: &ToolbarSyncCtx<'_>) {
        let ed_node = self.search_input.text_node();
        let ed_version = window.editor(ed_node).map_or(0, |ed| ed.version);
        if self.last_search_query != ctx.state.search_query
            || ed_version != self.last_search_ed_version
        {
            let matches_editor = window
                .editor(ed_node)
                .is_some_and(|ed| ed.buffer.as_str() == ctx.state.search_query.as_str());
            if !matches_editor {
                self.search_input
                    .set_value(window, ctx.state.search_query.as_str(), false);
            }
            self.last_search_query = ctx.state.search_query.clone();
            self.last_search_ed_version = window.editor(ed_node).map_or(0, |ed| ed.version);
        }

        if let Some(pop) = &self.active_popover
            && (pop.dismissed.get() || !window.is_alive(pop.handle.panel()))
        {
            self.active_popover = None;
        }

        let next_sig = ToolbarSyncSig {
            monitored_count: ctx.state.monitored_count,
            is_narrow: ctx.state.is_narrow,
            active_filter_count: ctx.state.active_filter_count,
            alerts_muted: !ctx.config.alerts.sound_enabled && !ctx.config.alerts.toast_enabled,
            open_popover: self.active_popover_kind(),
            locale: ctx.locale,
            theme_rev: ctx.theme_rev,
        };
        if self.last_sig == Some(next_sig) {
            self.sync_popover(window, ctx);
            return;
        }
        let prev_sig = self.last_sig;
        self.last_sig = Some(next_sig);

        let theme_changed = prev_sig.is_none_or(|p| p.theme_rev != ctx.theme_rev);
        let locale_changed = prev_sig.is_none_or(|p| p.locale != ctx.locale);

        if locale_changed
            || prev_sig.is_none_or(|p| {
                p.monitored_count != ctx.state.monitored_count || p.is_narrow != ctx.state.is_narrow
            })
        {
            let inline_lbl =
                accounts_inline_label(ctx.tr, ctx.state.monitored_count, ctx.state.is_narrow);
            self.accounts_btn
                .set_inline_label(window, inline_lbl, ctx.theme);
        }

        if prev_sig.is_none_or(|p| p.active_filter_count != ctx.state.active_filter_count) {
            self.filter_btn.set_inline_label(
                window,
                filter_inline_label(ctx.state.active_filter_count),
                ctx.theme,
            );
        }

        if prev_sig.is_none_or(|p| p.alerts_muted != next_sig.alerts_muted) {
            self.alerts_btn
                .set_icon(window, alerts_icon_for(&ctx.config.alerts), ctx.theme);
        }

        if prev_sig.is_none_or(|p| p.open_popover != next_sig.open_popover) {
            let filter_open = next_sig.open_popover == Some(ToolbarPopoverKind::Filter);
            let market_open = next_sig.open_popover == Some(ToolbarPopoverKind::Market);
            let alerts_open = next_sig.open_popover == Some(ToolbarPopoverKind::Alerts);
            let ai_open = next_sig.open_popover == Some(ToolbarPopoverKind::Ai);
            self.filter_btn.set_active(window, filter_open, ctx.theme);
            self.market_btn.set_active(window, market_open, ctx.theme);
            self.alerts_btn.set_active(window, alerts_open, ctx.theme);
            self.ai_btn.set_active(window, ai_open, ctx.theme);
            window.set_a11y_expanded(self.filter_btn.root(), Some(filter_open));
            window.set_a11y_expanded(self.market_btn.root(), Some(market_open));
            window.set_a11y_expanded(self.alerts_btn.root(), Some(alerts_open));
            window.set_a11y_expanded(self.ai_btn.root(), Some(ai_open));
        }

        if locale_changed {
            window.set_a11y_label(self.toolbar_row, ctx.tr.text("widget.names.x_feed"));
            let acc_lbl = ctx.tr.text("widget.x_feed.accounts_button");
            window.set_a11y_label(self.accounts_btn.root(), acc_lbl.clone());
            window.set_tooltip(self.accounts_btn.root(), Some(acc_lbl));
            self.search_input.set_placeholder(
                window,
                ctx.tr.text("widget.x_feed.search_posts_placeholder"),
                ctx.theme,
            );
            let f_lbl = ctx.tr.text("widget.x_feed.filter_title");
            window.set_a11y_label(self.filter_btn.root(), f_lbl.clone());
            window.set_tooltip(self.filter_btn.root(), Some(f_lbl));
            let m_lbl = ctx.tr.text("widget.x_feed.market_title");
            window.set_a11y_label(self.market_btn.root(), m_lbl.clone());
            window.set_tooltip(self.market_btn.root(), Some(m_lbl));
            let a_lbl = ctx.tr.text("widget.x_feed.alerts_title");
            window.set_a11y_label(self.alerts_btn.root(), a_lbl.clone());
            window.set_tooltip(self.alerts_btn.root(), Some(a_lbl));
            let ai_lbl = ctx.tr.text("widget.x_feed.ai_title");
            window.set_a11y_label(self.ai_btn.root(), ai_lbl.clone());
            window.set_tooltip(self.ai_btn.root(), Some(ai_lbl));
        }

        if theme_changed {
            self.accounts_btn.sync_theme(window, ctx.theme);
            self.filter_btn.sync_theme(window, ctx.theme);
            self.market_btn.sync_theme(window, ctx.theme);
            self.alerts_btn.sync_theme(window, ctx.theme);
            self.ai_btn.sync_theme(window, ctx.theme);
            if !locale_changed {
                self.search_input.set_placeholder(
                    window,
                    ctx.tr.text("widget.x_feed.search_posts_placeholder"),
                    ctx.theme,
                );
            }
        }

        self.sync_popover(window, ctx);
        let _ = self.search_wrap;
    }

    pub fn open_popover(
        &mut self,
        window: &mut Window,
        kind: ToolbarPopoverKind,
        ctx: &ToolbarSyncCtx<'_>,
    ) {
        if let Some(pop) = &self.active_popover
            && (pop.dismissed.get() || !window.is_alive(pop.handle.panel()))
        {
            self.active_popover = None;
        }
        if let Some(prev) = self.active_popover.take() {
            prev.close_immediately(window);
        }
        let emit = Rc::clone(&self.emit);
        let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
        let width_px = popover_width_for(kind);
        let (handle, dismissed, content) = match kind {
            ToolbarPopoverKind::Filter => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.filter_btn.root(),
                    width_px,
                    true,
                    ctx.tr.text("widget.x_feed.filter_title"),
                    &emit,
                    |u, body| {
                        FilterPopoverDom::mount(u, body, ctx.tr, ctx.config, ctx.state, &emit)
                    },
                );
                (h, d, ActivePopoverContent::Filter(dom))
            }
            ToolbarPopoverKind::Market => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.market_btn.root(),
                    width_px,
                    false,
                    ctx.tr.text("widget.x_feed.market_title"),
                    &emit,
                    |u, body| {
                        MarketPopoverDom::mount(u, body, ctx.tr, ctx.config, ctx.state, &emit)
                    },
                );
                (h, d, ActivePopoverContent::Market(dom))
            }
            ToolbarPopoverKind::Alerts => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.alerts_btn.root(),
                    width_px,
                    false,
                    ctx.tr.text("widget.x_feed.alerts_title"),
                    &emit,
                    |u, body| AlertsPopoverDom::mount(u, body, ctx.tr, ctx.config, &emit),
                );
                (h, d, ActivePopoverContent::Alerts(dom))
            }
            ToolbarPopoverKind::Ai => {
                let (h, d, dom) = open_toolbar_popover_shell(
                    &mut ui,
                    self.ai_btn.root(),
                    width_px,
                    false,
                    ctx.tr.text("widget.x_feed.ai_title"),
                    &emit,
                    |u, body| {
                        AiPopoverDom::mount(
                            u,
                            body,
                            ctx.tr,
                            ctx.config,
                            ctx.state.translation_status,
                            &emit,
                        )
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
        self.sync(window, ctx);
    }

    pub fn toggle_popover(
        &mut self,
        window: &mut Window,
        kind: ToolbarPopoverKind,
        ctx: &ToolbarSyncCtx<'_>,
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
                self.sync(window, ctx);
                return;
            }
        }
        self.open_popover(window, kind, ctx);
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

    pub fn on_popover_dismissed(&mut self, pid: u64) {
        if self
            .active_popover
            .as_ref()
            .is_some_and(|p| u64::from(p.handle.id().0) == pid)
        {
            self.active_popover = None;
        }
    }

    pub fn sync_popover(&mut self, window: &mut Window, ctx: &ToolbarSyncCtx<'_>) {
        let Some(pop) = &mut self.active_popover else {
            return;
        };
        if pop.dismissed.get() || !window.is_alive(pop.handle.panel()) {
            self.active_popover = None;
            return;
        }
        match &mut pop.content {
            ActivePopoverContent::Filter(dom) => {
                dom.sync(window, ctx.theme, ctx.tr, ctx.config, ctx.state)
            }
            ActivePopoverContent::Market(dom) => {
                dom.sync(window, ctx.theme, ctx.tr, ctx.config, ctx.state)
            }
            ActivePopoverContent::Alerts(dom) => dom.sync(window, ctx.theme, ctx.config),
            ActivePopoverContent::Ai(dom) => {
                dom.sync(
                    window,
                    ctx.theme,
                    ctx.tr,
                    ctx.config,
                    ctx.state.translation_status,
                );
            }
        }
    }

    pub fn rebuild_for_theme_or_locale(&mut self, window: &mut Window, ctx: &ToolbarSyncCtx<'_>) {
        let reopen_kind = self.active_popover_kind();
        if reopen_kind.is_some() {
            self.close_popover_immediately(window);
        }
        self.last_sig = None;
        self.sync(window, ctx);
        if let Some(kind) = reopen_kind {
            self.open_popover(window, kind, ctx);
        }
    }

    pub fn focus_search(&self, window: &mut Window) -> bool {
        self.search_input.focus(window)
    }

    pub fn is_search_focused(&self, window: &Window) -> bool {
        window.focused_node() == Some(self.search_input.text_node())
    }

    pub fn set_search_text(&mut self, window: &mut Window, text: &str) {
        self.search_input.set_value(window, text, false);
        self.last_search_query = SmolStr::new(text);
        self.last_search_ed_version = window
            .editor(self.search_input.text_node())
            .map_or(0, |ed| ed.version);
    }

    pub const fn toolbar_root(&self) -> NodeId {
        self.toolbar_root
    }

    pub const fn toolbar_row(&self) -> NodeId {
        self.toolbar_row
    }

    pub const fn accounts_btn_node(&self) -> NodeId {
        self.accounts_btn.root()
    }

    pub const fn accounts_label_visible(&self) -> bool {
        !self.accounts_btn.is_icon_only()
    }

    pub const fn search_input_handle(&self) -> &SearchInputHandle {
        &self.search_input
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

    pub const fn market_trigger_node(&self) -> NodeId {
        self.market_btn.root()
    }

    pub const fn alerts_trigger_node(&self) -> NodeId {
        self.alerts_btn.root()
    }

    pub const fn ai_trigger_node(&self) -> NodeId {
        self.ai_btn.root()
    }

    pub const fn alerts_button_icon(&self) -> Option<IconName> {
        self.alerts_btn.icon()
    }

    pub fn active_popover_kind(&self) -> Option<ToolbarPopoverKind> {
        self.active_popover.as_ref().map(ActiveToolbarPopover::kind)
    }

    pub fn active_popover_panel(&self) -> Option<NodeId> {
        self.active_popover.as_ref().map(|p| p.handle.panel())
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

    pub fn accounts_inline_label_text(&self, window: &Window) -> Option<SmolStr> {
        if self.accounts_btn.is_icon_only() {
            return None;
        }
        self.accounts_btn
            .label_node()
            .and_then(|n| window.text_content(n))
            .map(|tc| tc.text.clone())
            .filter(|s| !s.is_empty())
    }
}
