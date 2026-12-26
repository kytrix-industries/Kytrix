use std::{
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};

use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::domains::{XSelectionStatus, XUserProfile, parse_x_handle_or_url};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, Spinner,
        },
        forms::SectionCard,
        input::{SearchInput, SearchInputHandle, TextInput, TextInputHandle},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, clamp_f32, px},
    resources::{ImageContent, ImageFit, ResourceId},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    engine::SelectionsSummary,
    media::{MediaController, MediaTier, avatar_palette_index, initials_monogram},
    text::fold_lowercase,
    ui_types::{AccountsModalAction, AccountsModalRow, AccountsModalState, AccountsResolveState},
};

const ACCOUNTS_MODAL_WIDTH_PX: f32 = 560.0;
const ACCOUNTS_MODAL_MIN_W_PX: f32 = 240.0;
const ACCOUNTS_LIST_MIN_H_PX: f32 = 140.0;
const ACCOUNTS_LIST_MAX_H_PX: f32 = 360.0;
const PREVIEW_AVATAR_PX: f32 = 32.0;
const ROW_AVATAR_PX: f32 = 28.0;

pub fn validate_resolve_input(raw: &str) -> Result<SmolStr, &'static str> {
    parse_x_handle_or_url(raw).map_err(|_| "widget.x_feed.invalid_handle_or_url")
}

pub fn format_compact_count(count: u64) -> SmolStr {
    if count >= 1_000_000 {
        format_smolstr!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format_smolstr!("{:.1}K", count as f64 / 1_000.0)
    } else {
        format_smolstr!("{count}")
    }
}

pub fn row_matches_filter(row: &AccountsModalRow, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if let Some(prof) = &row.profile {
        if prof.username.to_ascii_lowercase().contains(needle_lower) {
            return true;
        }
        if fold_lowercase(prof.display_name.as_str()).contains(needle_lower) {
            return true;
        }
    }
    format_smolstr!("{}", row.selection.x_user_id).contains(needle_lower)
}

pub struct AccountsModalSyncCtx<'a> {
    pub theme: &'a Arc<Theme>,
    pub tr: &'a Translate,
    pub state: &'a AccountsModalState,
    pub media: &'a MediaController,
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

fn mount_avatar_circle(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    size_px: f32,
    uid: u64,
    profile: Option<&XUserProfile>,
    media: &MediaController,
) -> NodeId {
    let p = ui.theme.palette;
    let r = ui.theme.radius;
    let username = profile.map_or("", |pr| pr.username.as_str());
    let display_name = profile.map_or("", |pr| pr.display_name.as_str());
    let fg_group = p.follow_groups[avatar_palette_index(uid, username)];
    let box_node = ui.mount_box(
        parent,
        ls().row()
            .size(px(size_px), px(size_px))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(fg_group.background)
            .with_radius(r.pill),
    );
    let cached = profile
        .map(|pr| pr.avatar_url.as_str())
        .filter(|u| !u.is_empty())
        .and_then(|url| media.peek(MediaTier::Avatar, url));
    if let Some(img) = cached {
        let content = ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Cover);
        ui.mount_image(box_node, content, ls().fill(), r.pill);
    } else {
        let mono = initials_monogram(display_name, username);
        ui.mount_text(
            box_node,
            mono,
            TextRole::CompactLabel,
            fg_group.foreground,
            ls(),
        );
    }
    box_node
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeaderSig {
    summary: SelectionsSummary,
    error_banner: Option<SmolStr>,
    locale: Locale,
    theme_rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolveSig {
    resolve_input: SmolStr,
    validation_error: Option<SmolStr>,
    resolve_state: AccountsResolveState,
    is_adding_user_id: Option<u64>,
    already_followed: bool,
    avatar_res: Option<ResourceId>,
    locale: Locale,
    theme_rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ListSig {
    filter_query: SmolStr,
    rows: Vec<AccountsModalRow>,
    is_removing_user_id: Option<u64>,
    loading: bool,
    media_gen: u64,
    locale: Locale,
    theme_rev: u64,
}

pub struct XFeedAccountsModalDom {
    modal: ModalHandle,
    quota_badge: BadgeHandle,
    swaps_badge: BadgeHandle,
    paused_banner: AlertBannerHandle,
    error_row: NodeId,
    error_banner: AlertBannerHandle,
    retry_btn: ButtonHandle,
    resolve_title_node: NodeId,
    resolve_input: TextInputHandle,
    resolve_btn: ButtonHandle,
    resolve_hint_node: NodeId,
    resolve_error_banner: AlertBannerHandle,
    resolved_preview_slot: NodeId,
    add_resolved_btn_node: Option<NodeId>,
    filter_input: SearchInputHandle,
    scroll_area: ScrollAreaHandle,
    list_container: NodeId,
    last_resolve_input: SmolStr,
    last_resolve_ed_version: u64,
    last_filter_query: SmolStr,
    last_filter_ed_version: u64,
    last_header_sig: Option<HeaderSig>,
    last_resolve_sig: Option<ResolveSig>,
    last_list_sig: Option<ListSig>,
    dismissed: Rc<Cell<bool>>,
    suppress_close: Rc<Cell<bool>>,
    emit: Rc<dyn Fn(AccountsModalAction)>,
}

impl XFeedAccountsModalDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        ctx: &AccountsModalSyncCtx<'_>,
        emit: &Rc<dyn Fn(AccountsModalAction)>,
        on_modal_dismiss: impl Fn() + 'static,
    ) -> Self {
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;
        let dismissed = Rc::new(Cell::new(false));
        let suppress_close = Rc::new(Cell::new(false));
        let dismissed_cb = Rc::clone(&dismissed);
        let suppress_cb = Rc::clone(&suppress_close);
        let dismiss_weak: Weak<dyn Fn(AccountsModalAction)> = Rc::downgrade(emit);

        let modal = ModalShell::new(ctx.tr.text("widget.x_feed.accounts_title"))
            .preset(ModalPreset::Form)
            .width(px(ACCOUNTS_MODAL_WIDTH_PX))
            .dismissible(true)
            .mount(
                ui,
                Some(Box::new(move |_pid, _win| {
                    dismissed_cb.set(true);
                    if !suppress_cb.get() {
                        on_modal_dismiss();
                        if let Some(cb) = dismiss_weak.upgrade() {
                            cb(AccountsModalAction::Close);
                        }
                    }
                })),
            );

        let _ = ui.window.set_layout_style(
            modal.body(),
            col_w(sp.sm.0)
                .padding(LogicalEdges::all(sp.md))
                .flex_grow(1.0)
                .min_height(px(0.0)),
        );

        let summary_row = mount_box_plain(ui, modal.body(), row_w(sp.xs.0).align_center());
        let quota_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ui, summary_row);
        let swaps_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ui, summary_row);

        let paused_banner = AlertBanner::new("", AlertTone::Warning).mount(ui, modal.body());
        ui.set_layout_style(paused_banner.root(), ls().display_none());

        let error_row = mount_box_plain(ui, modal.body(), ls().display_none());
        let err_banner_wrap =
            mount_box_plain(ui, error_row, ls().row().flex_grow(1.0).min_width(px(0.0)));
        let error_banner = AlertBanner::new("", AlertTone::Danger).mount(ui, err_banner_wrap);
        let emit_retry = Rc::clone(emit);
        let retry_btn = Button::new(ctx.tr.text("widget.x_feed.retry"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, error_row, move || {
                emit_retry(AccountsModalAction::RetryLoad);
            });

        let resolve_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, modal.body());
        let resolve_title_node = ui.mount_text(
            resolve_card,
            ctx.tr.text("widget.x_feed.resolve_title"),
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0),
        );
        let resolve_row = mount_box_plain(ui, resolve_card, row_w(sp.xs.0).align_center());
        let resolve_input_wrap = mount_box_plain(
            ui,
            resolve_row,
            ls().row()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        );
        let resolve_ph = ctx.tr.text("widget.x_feed.resolve_placeholder");
        let emit_rc = Rc::clone(emit);
        let emit_rs = Rc::clone(emit);
        let resolve_input = TextInput::new(ctx.state.resolve_input.as_str())
            .size(ControlSize::Xs)
            .placeholder(resolve_ph.clone())
            .a11y_label(resolve_ph)
            .mount_with(
                ui,
                resolve_input_wrap,
                move |next| emit_rc(AccountsModalAction::ResolveInputChanged(next)),
                move |_| emit_rs(AccountsModalAction::ResolveSubmit),
            );
        let emit_rbtn = Rc::clone(emit);
        let resolve_btn = Button::new(ctx.tr.text("widget.x_feed.resolve_action"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .mount_with(ui, resolve_row, move || {
                emit_rbtn(AccountsModalAction::ResolveSubmit);
            });

        let mut hint_tc = TextContent::plain(ctx.tr.text("widget.x_feed.resolve_hint"));
        hint_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Meta, p.text_muted)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let resolve_hint_node = mount_text_content(
            ui,
            resolve_card,
            hint_tc,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let resolve_error_banner = AlertBanner::new("", AlertTone::Danger).mount(ui, resolve_card);
        ui.set_layout_style(resolve_error_banner.root(), ls().display_none());

        let resolved_preview_slot = mount_box_plain(ui, resolve_card, ls().display_none());

        Separator::horizontal().mount(ui, modal.body());

        let filter_ph = ctx.tr.text("widget.x_feed.accounts_search_placeholder");
        let emit_fq = Rc::clone(emit);
        let filter_input = SearchInput::new(ctx.state.filter_query.as_str())
            .size(ControlSize::Xs)
            .placeholder(filter_ph.clone())
            .a11y_label(filter_ph)
            .mount_with(
                ui,
                modal.body(),
                move |next| emit_fq(AccountsModalAction::FilterQueryChanged(next)),
                |_| {},
            );

        let scroll_area = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(
                ls().width_percent(1.0)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_height(px(ACCOUNTS_LIST_MIN_H_PX))
                    .max_size(px(ACCOUNTS_MODAL_WIDTH_PX), px(ACCOUNTS_LIST_MAX_H_PX)),
            )
            .mount(ui, modal.body());
        let list_container = mount_box_plain(ui, scroll_area.viewport(), col_w(sp.xs.0));

        let last_resolve_ed_version = ui
            .window
            .editor(resolve_input.text_node())
            .map_or(0, |ed| ed.version);
        let last_filter_ed_version = ui
            .window
            .editor(filter_input.text_node())
            .map_or(0, |ed| ed.version);

        let mut dom = Self {
            modal,
            quota_badge,
            swaps_badge,
            paused_banner,
            error_row,
            error_banner,
            retry_btn,
            resolve_title_node,
            resolve_input,
            resolve_btn,
            resolve_hint_node,
            resolve_error_banner,
            resolved_preview_slot,
            add_resolved_btn_node: None,
            filter_input,
            scroll_area,
            list_container,
            last_resolve_input: ctx.state.resolve_input.clone(),
            last_resolve_ed_version,
            last_filter_query: ctx.state.filter_query.clone(),
            last_filter_ed_version,
            last_header_sig: None,
            last_resolve_sig: None,
            last_list_sig: None,
            dismissed,
            suppress_close,
            emit: Rc::clone(emit),
        };
        dom.sync(ui.window, ctx);
        dom
    }

    pub fn sync_viewport_bounds(&self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let vp = window.viewport();
        let vp_w = if vp.width.0.is_finite() && vp.width.0 > 0.0 {
            vp.width.0
        } else {
            ACCOUNTS_MODAL_WIDTH_PX + 24.0
        };
        let vp_h = if vp.height.0.is_finite() && vp.height.0 > 0.0 {
            vp.height.0
        } else {
            680.0
        };
        let max_w = (vp_w - 24.0).max(ACCOUNTS_MODAL_MIN_W_PX);
        let max_h = (vp_h - 48.0).max(240.0);
        let w = clamp_f32(ACCOUNTS_MODAL_WIDTH_PX, ACCOUNTS_MODAL_MIN_W_PX, max_w);
        let list_max_h = clamp_f32(
            max_h - 240.0,
            ACCOUNTS_LIST_MIN_H_PX,
            ACCOUNTS_LIST_MAX_H_PX,
        );
        let _ = window.set_layout_style(
            self.modal.panel(),
            ls().column()
                .width(px(w))
                .max_size(px(w), px(max_h))
                .overflow_hidden(),
        );
        let _ = window.set_layout_style(
            self.scroll_area.outer(),
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_height(px(ACCOUNTS_LIST_MIN_H_PX.min(list_max_h)))
                .max_size(px(w), px(list_max_h))
                .overflow_hidden(),
        );
    }

    pub fn sync(&mut self, window: &mut Window, ctx: &AccountsModalSyncCtx<'_>) {
        self.sync_viewport_bounds(window);
        self.sync_inputs(window, ctx);
        self.sync_header(window, ctx);
        self.sync_resolve_section(window, ctx);
        self.sync_accounts_list(window, ctx);
    }

    fn sync_inputs(&mut self, window: &mut Window, ctx: &AccountsModalSyncCtx<'_>) {
        let r_node = self.resolve_input.text_node();
        let r_ver = window.editor(r_node).map_or(0, |ed| ed.version);
        if self.last_resolve_input != ctx.state.resolve_input
            || r_ver != self.last_resolve_ed_version
        {
            let matches = window
                .editor(r_node)
                .is_some_and(|ed| ed.buffer.as_str() == ctx.state.resolve_input.as_str());
            if !matches {
                self.resolve_input
                    .set_value(window, ctx.state.resolve_input.as_str(), false);
            }
            self.last_resolve_input = ctx.state.resolve_input.clone();
            self.last_resolve_ed_version = window.editor(r_node).map_or(0, |ed| ed.version);
        }

        let f_node = self.filter_input.text_node();
        let f_ver = window.editor(f_node).map_or(0, |ed| ed.version);
        if self.last_filter_query != ctx.state.filter_query || f_ver != self.last_filter_ed_version
        {
            let matches = window
                .editor(f_node)
                .is_some_and(|ed| ed.buffer.as_str() == ctx.state.filter_query.as_str());
            if !matches {
                self.filter_input
                    .set_value(window, ctx.state.filter_query.as_str(), false);
            }
            self.last_filter_query = ctx.state.filter_query.clone();
            self.last_filter_ed_version = window.editor(f_node).map_or(0, |ed| ed.version);
        }
    }

    fn sync_header(&mut self, window: &mut Window, ctx: &AccountsModalSyncCtx<'_>) {
        let sig = HeaderSig {
            summary: ctx.state.summary,
            error_banner: ctx.state.error_banner.clone(),
            locale: ctx.locale,
            theme_rev: ctx.theme_rev,
        };
        if self.last_header_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_header_sig = Some(sig);

        let sp = ctx.theme.spacing;
        let s = ctx.state.summary;
        let quota_lbl = t!(
            ctx.tr,
            "widget.x_feed.quota_summary",
            used = s.total,
            limit = s.quota_limit
        );
        let quota_tone = if s.quota_limit > 0 && s.total >= s.quota_limit as usize {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        self.quota_badge
            .set_content(window, quota_lbl, quota_tone, ctx.theme);

        let swaps_lbl = t!(
            ctx.tr,
            "widget.x_feed.swaps_summary",
            used = s.swaps_used_30d,
            limit = s.swaps_limit_30d
        );
        let swaps_tone = if s.swaps_limit_30d > 0 && s.swaps_used_30d >= s.swaps_limit_30d {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        self.swaps_badge
            .set_content(window, swaps_lbl, swaps_tone, ctx.theme);

        if s.paused_by_quota > 0 {
            let _ = window.set_layout_style(
                self.paused_banner.root(),
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm)),
            );
            let txt = t!(
                ctx.tr,
                "widget.x_feed.paused_accounts_banner",
                count = s.paused_by_quota
            );
            self.paused_banner
                .set_content(window, AlertTone::Warning, txt, None, ctx.theme);
        } else {
            let _ = window.set_layout_style(self.paused_banner.root(), ls().display_none());
        }

        if let Some(err) = &ctx.state.error_banner {
            let _ = window.set_layout_style(self.error_row, row_w(sp.xs.0).align_center());
            self.error_banner
                .set_content(window, AlertTone::Danger, err.clone(), None, ctx.theme);
            self.retry_btn
                .set_label(window, ctx.tr.text("widget.x_feed.retry"));
        } else {
            let _ = window.set_layout_style(self.error_row, ls().display_none());
        }

        let _ = window.set_text(
            self.resolve_title_node,
            ctx.tr.text("widget.x_feed.resolve_title"),
        );
        self.resolve_input.set_placeholder(
            window,
            ctx.tr.text("widget.x_feed.resolve_placeholder"),
            ctx.theme,
        );
        self.filter_input.set_placeholder(
            window,
            ctx.tr.text("widget.x_feed.accounts_search_placeholder"),
            ctx.theme,
        );
    }

    fn sync_resolve_section(&mut self, window: &mut Window, ctx: &AccountsModalSyncCtx<'_>) {
        let already_followed = match &ctx.state.resolve_state {
            AccountsResolveState::Resolved(prof) => ctx
                .state
                .rows
                .iter()
                .any(|r| r.selection.x_user_id == prof.x_user_id),
            _ => false,
        };
        let avatar_res = match &ctx.state.resolve_state {
            AccountsResolveState::Resolved(prof) if !prof.avatar_url.is_empty() => ctx
                .media
                .peek(MediaTier::Avatar, prof.avatar_url.as_str())
                .map(|c| c.resource_id),
            _ => None,
        };
        let sig = ResolveSig {
            resolve_input: ctx.state.resolve_input.clone(),
            validation_error: ctx.state.resolve_validation_error.clone(),
            resolve_state: ctx.state.resolve_state.clone(),
            is_adding_user_id: ctx.state.is_adding_user_id,
            already_followed,
            avatar_res,
            locale: ctx.locale,
            theme_rev: ctx.theme_rev,
        };
        if self.last_resolve_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_resolve_sig = Some(sig);

        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let trimmed = ctx.state.resolve_input.trim();
        let live_invalid = !trimmed.is_empty() && validate_resolve_input(trimmed).is_err();
        let has_val_err = ctx.state.resolve_validation_error.is_some() || live_invalid;
        let is_resolving = matches!(
            ctx.state.resolve_state,
            AccountsResolveState::Resolving { .. }
        );

        self.resolve_input
            .set_invalid(window, has_val_err, ctx.theme);
        self.resolve_btn
            .set_loading(window, is_resolving, ctx.theme);
        self.resolve_btn.set_disabled(
            window,
            trimmed.is_empty() || has_val_err || is_resolving,
            ctx.theme,
        );
        self.resolve_btn
            .set_label(window, ctx.tr.text("widget.x_feed.resolve_action"));

        if let Some(err) = &ctx.state.resolve_validation_error {
            let _ = window.set_text(self.resolve_hint_node, err.clone());
            window.set_text_color(self.resolve_hint_node, p.danger);
        } else if live_invalid {
            let _ = window.set_text(
                self.resolve_hint_node,
                ctx.tr.text("widget.x_feed.invalid_handle_or_url"),
            );
            window.set_text_color(self.resolve_hint_node, p.danger);
        } else if is_resolving {
            let _ = window.set_text(
                self.resolve_hint_node,
                ctx.tr.text("widget.x_feed.resolving_handle"),
            );
            window.set_text_color(self.resolve_hint_node, p.text_secondary);
        } else {
            let _ = window.set_text(
                self.resolve_hint_node,
                ctx.tr.text("widget.x_feed.resolve_hint"),
            );
            window.set_text_color(self.resolve_hint_node, p.text_muted);
        }

        if let AccountsResolveState::Error(err_msg) = &ctx.state.resolve_state {
            let _ = window.set_layout_style(
                self.resolve_error_banner.root(),
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm)),
            );
            self.resolve_error_banner.set_content(
                window,
                AlertTone::Danger,
                err_msg.clone(),
                None,
                ctx.theme,
            );
        } else {
            let _ = window.set_layout_style(self.resolve_error_banner.root(), ls().display_none());
        }

        window.clear_children(self.resolved_preview_slot);
        self.add_resolved_btn_node = None;
        if let AccountsResolveState::Resolved(profile) = &ctx.state.resolve_state {
            let _ = window.set_layout_style(
                self.resolved_preview_slot,
                col_w(sp.xs.0).width_percent(1.0),
            );
            let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
            self.add_resolved_btn_node = Some(mount_resolved_profile_card(
                &mut ui,
                self.resolved_preview_slot,
                profile,
                ctx,
                already_followed,
                &self.emit,
            ))
            .flatten();
        } else {
            let _ = window.set_layout_style(self.resolved_preview_slot, ls().display_none());
        }
    }

    fn sync_accounts_list(&mut self, window: &mut Window, ctx: &AccountsModalSyncCtx<'_>) {
        let sig = ListSig {
            filter_query: ctx.state.filter_query.clone(),
            rows: ctx.state.rows.clone(),
            is_removing_user_id: ctx.state.is_removing_user_id,
            loading: ctx.state.loading,
            media_gen: ctx.media.media_gen(),
            locale: ctx.locale,
            theme_rev: ctx.theme_rev,
        };
        if self.last_list_sig.as_ref() == Some(&sig) {
            return;
        }
        self.last_list_sig = Some(sig);

        window.clear_children(self.list_container);
        let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;

        if ctx.state.loading && ctx.state.rows.is_empty() {
            let load_box = mount_box_plain(
                &mut ui,
                self.list_container,
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .justify_center()
                    .padding(LogicalEdges::all(sp.lg)),
            );
            let _ = Spinner::new(px(16.0)).mount(&mut ui, load_box);
            ui.mount_text(
                load_box,
                ctx.tr.text("widget.x_feed.loading"),
                TextRole::Meta,
                p.text_muted,
                ls(),
            );
            return;
        }

        if ctx.state.rows.is_empty() {
            EmptyState::new(ctx.tr.text("widget.x_feed.empty_accounts_title"))
                .description(ctx.tr.text("widget.x_feed.empty_accounts_hint"))
                .icon(Some(IconName::UserCircleGear))
                .mount(&mut ui, self.list_container);
            return;
        }

        let needle_lower = fold_lowercase(ctx.state.filter_query.trim());
        let matched: Vec<&AccountsModalRow> = ctx
            .state
            .rows
            .iter()
            .filter(|row| row_matches_filter(row, needle_lower.as_str()))
            .collect();

        if matched.is_empty() {
            EmptyState::new(ctx.tr.text("widget.x_feed.no_matching_accounts"))
                .icon(Some(IconName::Search))
                .mount(&mut ui, self.list_container);
            return;
        }

        for row in matched {
            mount_account_row(&mut ui, self.list_container, row, ctx, &self.emit);
        }
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scroll_area.sync_theme(window, theme);
        self.resolve_btn.sync_theme(window, theme);
        self.retry_btn.sync_theme(window, theme);
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn resolve_input_handle(&self) -> &TextInputHandle {
        &self.resolve_input
    }

    pub const fn resolve_btn_node(&self) -> NodeId {
        self.resolve_btn.root()
    }

    pub const fn add_resolved_btn_node(&self) -> Option<NodeId> {
        self.add_resolved_btn_node
    }

    pub const fn filter_input_handle(&self) -> &SearchInputHandle {
        &self.filter_input
    }

    pub const fn list_container_node(&self) -> NodeId {
        self.list_container
    }

    pub fn is_externally_dismissed(&self, window: &Window) -> bool {
        self.dismissed.get() || !window.is_alive(self.modal.panel())
    }

    pub fn close(self, window: &mut Window) {
        self.suppress_close.set(true);
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.close_overlay_immediately(self.modal.id());
        }
    }
}

fn mount_resolved_profile_card(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    profile: &XUserProfile,
    ctx: &AccountsModalSyncCtx<'_>,
    already_followed: bool,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) -> Option<NodeId> {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;
    let card = ui.mount_surface(
        parent,
        SurfaceRole::Control,
        col_w(sp.xs.0).padding(LogicalEdges::all(sp.sm)),
    );
    let top_row = mount_box_plain(ui, card, row_w(sp.sm.0).align_center().justify_between());
    let left = mount_box_plain(
        ui,
        top_row,
        row_c(sp.sm.0).flex_grow(1.0).min_width(px(0.0)),
    );
    let _ = mount_avatar_circle(
        ui,
        left,
        PREVIEW_AVATAR_PX,
        profile.x_user_id,
        Some(profile),
        ctx.media,
    );
    let info_col = mount_box_plain(
        ui,
        left,
        ls().column()
            .gap(px(0.0), sp.xxs)
            .flex_grow(1.0)
            .min_width(px(0.0)),
    );
    let name_row = mount_box_plain(ui, info_col, row_c(sp.xs.0).width_percent(1.0));
    let display = if profile.display_name.trim().is_empty() {
        profile.username.clone()
    } else {
        profile.display_name.clone()
    };
    let mut name_tc = TextContent::plain(display);
    name_tc.style_override = Some(
        ui.theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1)),
    );
    mount_text_content(
        ui,
        name_row,
        name_tc,
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    if profile.verified {
        let _ = Icon::new(IconName::CheckCircle)
            .icon_size(IconSize::Xs)
            .color(p.info)
            .mount(ui, name_row);
    }
    ui.mount_text(
        info_col,
        format_smolstr!("@{}", profile.username),
        TextRole::Meta,
        p.text_muted,
        ls().width_percent(1.0),
    );

    let add_btn_node = if profile.protected {
        Badge::new(ctx.tr.text("widget.x_feed.protected_account"))
            .tone(BadgeTone::Warning)
            .mount(ui, top_row);
        None
    } else if already_followed {
        Badge::new(ctx.tr.text("widget.x_feed.account_already_followed"))
            .tone(BadgeTone::Neutral)
            .mount(ui, top_row);
        None
    } else {
        let uid = profile.x_user_id;
        let is_adding = ctx.state.is_adding_user_id == Some(uid);
        let emit_add = Rc::clone(emit);
        let btn = Button::new(if is_adding {
            ctx.tr.text("widget.x_feed.adding_account")
        } else {
            ctx.tr.text("widget.x_feed.add_account")
        })
        .leading_icon(IconName::Plus)
        .size(ControlSize::Xs)
        .tone(ButtonTone::Primary)
        .loading(is_adding)
        .mount_with(ui, top_row, move || {
            emit_add(AccountsModalAction::AddResolvedAccount(uid));
        });
        Some(btn.root())
    };

    if !profile.description.trim().is_empty() {
        let mut bio_tc = TextContent::plain(profile.description.clone());
        bio_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Meta, p.text_secondary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        mount_text_content(ui, card, bio_tc, ls().width_percent(1.0).min_width(px(0.0)));
    }

    let followers = format_compact_count(profile.followers_count);
    let following = format_compact_count(profile.following_count);
    let stats_txt = t!(
        ctx.tr,
        "widget.x_feed.followers_following",
        followers = followers.as_str(),
        following = following.as_str()
    );
    let stats_ts = ui.theme.text_style(TextRole::Meta, p.text_muted).tabular();
    ui.mount_text_styled(card, stats_txt, stats_ts, ls().width_percent(1.0));

    add_btn_node
}

fn mount_account_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    row: &AccountsModalRow,
    ctx: &AccountsModalSyncCtx<'_>,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;
    let uid = row.selection.x_user_id;
    let card = ui.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        row_w(sp.sm.0)
            .align_center()
            .justify_between()
            .padding(LogicalEdges::xy(sp.sm, sp.xs)),
    );

    let left = mount_box_plain(ui, card, row_c(sp.sm.0).flex_grow(1.0).min_width(px(0.0)));
    let _ = mount_avatar_circle(
        ui,
        left,
        ROW_AVATAR_PX,
        uid,
        row.profile.as_ref(),
        ctx.media,
    );

    let info_col = mount_box_plain(
        ui,
        left,
        ls().column()
            .gap(px(0.0), sp.xxs)
            .flex_grow(1.0)
            .min_width(px(0.0)),
    );
    let name_row = mount_box_plain(ui, info_col, row_c(sp.xs.0).width_percent(1.0));
    let (display_name, handle_str, verified) = match &row.profile {
        Some(prof) => {
            let dn = if prof.display_name.trim().is_empty() {
                if prof.username.is_empty() {
                    format_smolstr!("User {uid}")
                } else {
                    prof.username.clone()
                }
            } else {
                prof.display_name.clone()
            };
            let hd = if prof.username.is_empty() {
                format_smolstr!("@{uid}")
            } else {
                format_smolstr!("@{}", prof.username)
            };
            (dn, hd, prof.verified)
        }
        None => (
            format_smolstr!("User {uid}"),
            format_smolstr!("@{uid}"),
            false,
        ),
    };
    let mut name_tc = TextContent::plain(display_name);
    name_tc.style_override = Some(
        ui.theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1)),
    );
    mount_text_content(
        ui,
        name_row,
        name_tc,
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    if verified {
        let _ = Icon::new(IconName::CheckCircle)
            .icon_size(IconSize::Xs)
            .color(p.info)
            .mount(ui, name_row);
    }
    let mut hd_tc = TextContent::plain(handle_str.clone());
    hd_tc.style_override = Some(
        ui.theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1)),
    );
    mount_text_content(
        ui,
        name_row,
        hd_tc,
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );

    let is_paused = row.selection.status == XSelectionStatus::PausedByQuota;
    if is_paused || row.is_priority || row.is_muted {
        let badges = mount_box_plain(
            ui,
            info_col,
            ls().row().wrap().align_center().gap(sp.xs, sp.xxs),
        );
        if is_paused {
            Badge::new(ctx.tr.text("widget.x_feed.paused_by_quota"))
                .tone(BadgeTone::Warning)
                .mount(ui, badges);
        }
        if row.is_priority {
            Badge::new(ctx.tr.text("widget.x_feed.priority_badge"))
                .tone(BadgeTone::Accent)
                .mount(ui, badges);
        }
        if row.is_muted {
            Badge::new(ctx.tr.text("widget.x_feed.muted_badge"))
                .tone(BadgeTone::Neutral)
                .mount(ui, badges);
        }
    }

    let actions = mount_box_plain(ui, card, row_c(sp.xs.0).flex_shrink(0.0));
    let pri_lbl = if row.is_priority {
        ctx.tr.text("widget.x_feed.unmark_priority")
    } else {
        ctx.tr.text("widget.x_feed.mark_priority")
    };
    let emit_pri = Rc::clone(emit);
    let _ = Button::icon(
        if row.is_priority {
            IconName::StarFill
        } else {
            IconName::Star
        },
        format_smolstr!("{pri_lbl} {handle_str}"),
    )
    .size(ControlSize::Xs)
    .style(ButtonStyle::Surface)
    .tone(ButtonTone::Default)
    .active(row.is_priority)
    .tooltip(pri_lbl)
    .mount_with(ui, actions, move || {
        emit_pri(AccountsModalAction::TogglePriority(uid));
    });

    let mute_lbl = if row.is_muted {
        ctx.tr.text("widget.x_feed.unmute_account")
    } else {
        ctx.tr.text("widget.x_feed.mute_account")
    };
    let emit_mute = Rc::clone(emit);
    let _ = Button::icon(
        if row.is_muted {
            IconName::EyeOff
        } else {
            IconName::Eye
        },
        format_smolstr!("{mute_lbl} {handle_str}"),
    )
    .size(ControlSize::Xs)
    .style(ButtonStyle::Surface)
    .tone(ButtonTone::Default)
    .active(row.is_muted)
    .tooltip(mute_lbl)
    .mount_with(ui, actions, move || {
        emit_mute(AccountsModalAction::ToggleMute(uid));
    });

    let is_removing = row.is_removing || ctx.state.is_removing_user_id == Some(uid);
    let rm_lbl = if is_removing {
        ctx.tr.text("widget.x_feed.removing_account")
    } else {
        ctx.tr.text("widget.x_feed.remove_account")
    };
    let emit_rm = Rc::clone(emit);
    let _ = Button::icon(IconName::Trash, format_smolstr!("{rm_lbl} {handle_str}"))
        .size(ControlSize::Xs)
        .style(ButtonStyle::Surface)
        .tone(ButtonTone::Danger)
        .loading(is_removing)
        .tooltip(rm_lbl)
        .mount_with(ui, actions, move || {
            emit_rm(AccountsModalAction::RemoveAccount(uid));
        });
}
