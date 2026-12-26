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
        input::{SearchInput, SearchInputHandle, TextInput, TextInputHandle},
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{EmptyState, Separator},
    },
    math::{LogicalEdges, LogicalPx, LogicalSize, clamp_f32, px},
    resources::{ImageContent, ImageFit, ResourceId},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    engine::SelectionsSummary,
    media::{MediaController, MediaTier, avatar_palette_index, initials_monogram},
    text::fold_lowercase,
    ui_types::{AccountsModalAction, AccountsModalRow, AccountsModalState, AccountsResolveState},
};

const ACCOUNTS_MODAL_WIDTH_PX: f32 = 780.0;
const ACCOUNTS_MODAL_MIN_W_PX: f32 = 320.0;
const ACCOUNTS_MODAL_MIN_H_PX: f32 = 320.0;
const ACCOUNTS_SPLIT_BREAKPOINT_PX: f32 = 660.0;
const ACCOUNTS_SPLIT_PRESET_MIN_W_PX: f32 = 760.0;
const ACCOUNTS_LIST_MIN_H_SPLIT_PX: f32 = 240.0;
const ACCOUNTS_LIST_MAX_H_SPLIT_PX: f32 = 460.0;
const ACCOUNTS_LIST_MIN_H_STACK_PX: f32 = 120.0;
const ACCOUNTS_LIST_MAX_H_STACK_PX: f32 = 260.0;
const PREVIEW_AVATAR_PX: f32 = 48.0;
const ROW_AVATAR_PX: f32 = 36.0;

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

#[derive(Clone, Copy)]
struct ViewportLayout {
    vp_sig: (u32, u32),
    panel_w: f32,
    max_h: f32,
    is_split: bool,
    list_min_h: f32,
    list_max_h: f32,
}

fn compute_viewport_layout(vp: LogicalSize) -> ViewportLayout {
    let vp_w = if vp.width.0.is_finite() && vp.width.0 > 0.0 {
        vp.width.0
    } else {
        ACCOUNTS_MODAL_WIDTH_PX + 32.0
    };
    let vp_h = if vp.height.0.is_finite() && vp.height.0 > 0.0 {
        vp.height.0
    } else {
        700.0
    };
    let vp_sig = (vp_w.round() as u32, vp_h.round() as u32);
    let max_w = (vp_w - 32.0).max(ACCOUNTS_MODAL_MIN_W_PX);
    let max_h = (vp_h - 48.0).max(ACCOUNTS_MODAL_MIN_H_PX);
    let panel_w = clamp_f32(ACCOUNTS_MODAL_WIDTH_PX, ACCOUNTS_MODAL_MIN_W_PX, max_w);
    let is_split = vp_w >= ACCOUNTS_SPLIT_BREAKPOINT_PX;
    let body_h = (max_h - 69.0).max(160.0);
    let (list_min_h, list_max_h) = if is_split {
        let max_lh = clamp_f32(body_h - 84.0, 180.0, ACCOUNTS_LIST_MAX_H_SPLIT_PX);
        (ACCOUNTS_LIST_MIN_H_SPLIT_PX.min(max_lh), max_lh)
    } else {
        let max_lh = clamp_f32(
            body_h * 0.42,
            ACCOUNTS_LIST_MIN_H_STACK_PX,
            ACCOUNTS_LIST_MAX_H_STACK_PX,
        );
        (ACCOUNTS_LIST_MIN_H_STACK_PX.min(max_lh), max_lh)
    };
    ViewportLayout {
        vp_sig,
        panel_w,
        max_h,
        is_split,
        list_min_h,
        list_max_h,
    }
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

fn modal_body_layout(is_split: bool, gap_md: LogicalPx) -> LayoutStyle {
    if is_split {
        ls().row()
            .width_percent(1.0)
            .padding(LogicalEdges::all(gap_md))
            .flex_grow(1.0)
            .min_height(px(0.0))
            .gap(gap_md, px(0.0))
    } else {
        ls().column()
            .width_percent(1.0)
            .padding(LogicalEdges::all(gap_md))
            .flex_grow(1.0)
            .min_height(px(0.0))
            .gap(px(0.0), gap_md)
    }
}

fn left_header_layout(vl: ViewportLayout, gap_xs: LogicalPx) -> LayoutStyle {
    let base = ls()
        .row()
        .width_percent(1.0)
        .align_center()
        .justify_between()
        .gap(gap_xs, gap_xs)
        .flex_shrink(0.0);
    if !vl.is_split && vl.panel_w < 420.0 {
        base.wrap()
    } else {
        base
    }
}

fn left_col_layout(is_split: bool, gap_sm: LogicalPx) -> LayoutStyle {
    if is_split {
        ls().column()
            .gap(px(0.0), gap_sm)
            .flex_basis(px(0.0))
            .flex_grow(1.35)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
    } else {
        ls().column()
            .gap(px(0.0), gap_sm)
            .width_percent(1.0)
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
    }
}

fn split_sep_layout(is_split: bool) -> LayoutStyle {
    if is_split {
        ls().width(px(1.0)).flex_shrink(0.0)
    } else {
        ls().display_none()
    }
}

fn right_col_layout(is_split: bool, gap_sm: LogicalPx) -> LayoutStyle {
    if is_split {
        ls().column()
            .gap(px(0.0), gap_sm)
            .flex_basis(px(0.0))
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .min_height(px(0.0))
    } else {
        ls().column()
            .gap(px(0.0), gap_sm)
            .width_percent(1.0)
            .flex_shrink(0.0)
            .min_width(px(0.0))
    }
}

fn scroll_area_layout(vl: ViewportLayout) -> LayoutStyle {
    ls().width_percent(1.0)
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_height(px(vl.list_min_h))
        .max_size(px(vl.panel_w), px(vl.list_max_h))
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

fn localized_followers_unit(tr: &Translate) -> SmolStr {
    let probe = t!(
        tr,
        "widget.x_feed.followers_following",
        followers = "",
        following = "0"
    );
    let unit = probe.split(" · ").next().unwrap_or(probe.as_str()).trim();
    SmolStr::new(unit)
}

fn quota_badge_parts(tr: &Translate, summary: SelectionsSummary) -> (SmolStr, BadgeTone) {
    let lbl = t!(
        tr,
        "widget.x_feed.quota_summary",
        used = summary.total,
        limit = summary.quota_limit
    );
    let tone = if summary.quota_limit > 0 && summary.total >= summary.quota_limit as usize {
        BadgeTone::Warning
    } else {
        BadgeTone::Neutral
    };
    (lbl, tone)
}

fn swaps_badge_parts(tr: &Translate, summary: SelectionsSummary) -> (SmolStr, BadgeTone) {
    let lbl = t!(
        tr,
        "widget.x_feed.swaps_summary",
        used = summary.swaps_used_30d,
        limit = summary.swaps_limit_30d
    );
    let tone = if summary.swaps_limit_30d > 0 && summary.swaps_used_30d >= summary.swaps_limit_30d {
        BadgeTone::Warning
    } else {
        BadgeTone::Neutral
    };
    (lbl, tone)
}

fn resolve_hint_parts(
    ctx: &AccountsModalSyncCtx<'_>,
    live_invalid: bool,
    is_resolving: bool,
) -> Option<(SmolStr, ui::color::Color)> {
    let p = ctx.theme.palette;
    if let Some(err) = &ctx.state.resolve_validation_error {
        Some((err.clone(), p.danger))
    } else if live_invalid {
        Some((ctx.tr.text("widget.x_feed.invalid_handle_or_url"), p.danger))
    } else if is_resolving {
        Some((
            ctx.tr.text("widget.x_feed.resolving_handle"),
            p.text_secondary,
        ))
    } else {
        None
    }
}

fn resolve_preview_meta(ctx: &AccountsModalSyncCtx<'_>) -> (bool, Option<ResourceId>) {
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
    (already_followed, avatar_res)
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
    let cached = profile
        .map(|pr| pr.avatar_url.as_str())
        .filter(|u| !u.is_empty())
        .and_then(|url| media.peek(MediaTier::Avatar, url));
    if let Some(img) = cached {
        let content = ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Cover);
        return ui.mount_image(
            parent,
            content,
            ls().size(px(size_px), px(size_px)).flex_shrink(0.0),
            r.pill,
        );
    }
    let username = profile.map_or("", |pr| pr.username.as_str());
    let display_name = profile.map_or("", |pr| pr.display_name.as_str());
    let fg_group = p.follow_groups[avatar_palette_index(uid, username)];
    let box_node = ui.mount_box(
        parent,
        ls().row()
            .size(px(size_px), px(size_px))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(fg_group.background)
            .with_radius(r.pill),
    );
    let mono = initials_monogram(display_name, username);
    ui.mount_text(
        box_node,
        mono,
        TextRole::CompactLabel,
        fg_group.foreground,
        ls(),
    );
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
    left_col: NodeId,
    left_header: NodeId,
    split_sep: NodeId,
    right_col: NodeId,
    list_title_node: NodeId,
    quota_badge: BadgeHandle,
    swaps_badge: BadgeHandle,
    paused_slot: NodeId,
    paused_banner: Option<AlertBannerHandle>,
    error_slot: NodeId,
    error_banner: Option<AlertBannerHandle>,
    retry_btn: Option<ButtonHandle>,
    resolve_title_node: NodeId,
    resolve_input: TextInputHandle,
    resolve_btn: ButtonHandle,
    resolve_hint_slot: NodeId,
    resolve_hint_node: Option<NodeId>,
    resolve_error_slot: NodeId,
    resolve_error_banner: Option<AlertBannerHandle>,
    resolved_preview_slot: NodeId,
    add_resolved_btn_node: Option<NodeId>,
    filter_input: SearchInputHandle,
    scroll_area: ScrollAreaHandle,
    list_container: NodeId,
    spacing_xs: LogicalPx,
    spacing_sm: LogicalPx,
    spacing_md: LogicalPx,
    last_viewport_sig: Cell<Option<(u32, u32)>>,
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
        let vl = compute_viewport_layout(ui.window.viewport());
        let dismissed = Rc::new(Cell::new(false));
        let suppress_close = Rc::new(Cell::new(false));
        let dismissed_cb = Rc::clone(&dismissed);
        let suppress_cb = Rc::clone(&suppress_close);
        let dismiss_weak: Weak<dyn Fn(AccountsModalAction)> = Rc::downgrade(emit);

        let modal = ModalShell::new(ctx.tr.text("widget.x_feed.accounts_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(vl.panel_w))
            .max_height(px(vl.max_h))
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

        if vl.panel_w < ACCOUNTS_SPLIT_PRESET_MIN_W_PX {
            let _ = ui.window.set_layout_style(
                modal.panel(),
                ls().column()
                    .width(px(vl.panel_w))
                    .max_size(px(vl.panel_w), px(vl.max_h))
                    .overflow_hidden(),
            );
        }

        let _ = ui
            .window
            .set_layout_style(modal.body(), modal_body_layout(vl.is_split, sp.md));

        let left_col = mount_box_plain(ui, modal.body(), left_col_layout(vl.is_split, sp.sm));

        let left_header = mount_box_plain(ui, left_col, left_header_layout(vl, sp.xs));
        let list_title_node = ui.mount_text(
            left_header,
            ctx.tr.text("widget.x_feed.accounts_list_title"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().flex_shrink(0.0),
        );
        let summary_badges = mount_box_plain(ui, left_header, row_c(sp.xs.0).flex_shrink(0.0));
        let (quota_lbl, quota_tone) = quota_badge_parts(ctx.tr, ctx.state.summary);
        let quota_badge = Badge::new(quota_lbl)
            .tone(quota_tone)
            .tabular(true)
            .mount(ui, summary_badges);
        let (swaps_lbl, swaps_tone) = swaps_badge_parts(ctx.tr, ctx.state.summary);
        let swaps_badge = Badge::new(swaps_lbl)
            .tone(swaps_tone)
            .tabular(true)
            .mount(ui, summary_badges);

        let (paused_slot, paused_banner) = if ctx.state.summary.paused_by_quota > 0 {
            let slot = mount_box_plain(ui, left_col, col_w(0.0).flex_shrink(0.0));
            let txt = t!(
                ctx.tr,
                "widget.x_feed.paused_accounts_banner",
                count = ctx.state.summary.paused_by_quota
            );
            let banner = AlertBanner::new(txt, AlertTone::Warning).mount(ui, slot);
            (slot, Some(banner))
        } else {
            (mount_box_plain(ui, left_col, ls().display_none()), None)
        };

        let (error_slot, error_banner, retry_btn) = if let Some(err) = &ctx.state.error_banner {
            let slot =
                mount_box_plain(ui, left_col, row_w(sp.xs.0).align_center().flex_shrink(0.0));
            let (banner, btn) = mount_error_row_contents(ui, slot, err.clone(), ctx.tr, emit);
            (slot, Some(banner), Some(btn))
        } else {
            (
                mount_box_plain(ui, left_col, ls().display_none()),
                None,
                None,
            )
        };

        let filter_ph = ctx.tr.text("widget.x_feed.accounts_search_placeholder");
        let emit_fq = Rc::clone(emit);
        let filter_input = SearchInput::new(ctx.state.filter_query.as_str())
            .size(ControlSize::Sm)
            .placeholder(filter_ph.clone())
            .a11y_label(filter_ph)
            .mount_with(
                ui,
                left_col,
                move |next| emit_fq(AccountsModalAction::FilterQueryChanged(next)),
                |_| {},
            );

        let scroll_area = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(scroll_area_layout(vl))
            .mount(ui, left_col);
        let list_container = mount_box_plain(ui, scroll_area.viewport(), col_w(sp.sm.0));
        populate_accounts_list(ui, list_container, ctx, emit);

        let split_sep = Separator::vertical().mount(ui, modal.body());
        ui.set_layout_style(split_sep, split_sep_layout(vl.is_split));

        let right_col = mount_box_plain(ui, modal.body(), right_col_layout(vl.is_split, sp.sm));

        let resolve_title_node = ui.mount_text(
            right_col,
            ctx.tr.text("widget.x_feed.accounts_add_title"),
            TextRole::SectionTitle,
            p.text_primary,
            ls().width_percent(1.0).flex_shrink(0.0),
        );

        let trimmed = ctx.state.resolve_input.trim();
        let live_invalid = !trimmed.is_empty() && validate_resolve_input(trimmed).is_err();
        let has_val_err = ctx.state.resolve_validation_error.is_some() || live_invalid;
        let is_resolving = matches!(
            ctx.state.resolve_state,
            AccountsResolveState::Resolving { .. }
        );

        let resolve_row = mount_box_plain(
            ui,
            right_col,
            row_w(sp.xs.0).align_center().flex_shrink(0.0),
        );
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
            .size(ControlSize::Sm)
            .invalid(has_val_err)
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
            .size(ControlSize::Sm)
            .tone(ButtonTone::Primary)
            .loading(is_resolving)
            .disabled(trimmed.is_empty() || has_val_err || is_resolving)
            .mount_with(ui, resolve_row, move || {
                emit_rbtn(AccountsModalAction::ResolveSubmit);
            });

        let (resolve_hint_slot, resolve_hint_node) = if let Some((hint_text, hint_color)) =
            resolve_hint_parts(ctx, live_invalid, is_resolving)
        {
            let slot = mount_box_plain(ui, right_col, col_w(0.0).flex_shrink(0.0));
            let node = mount_resolve_hint_text(ui, slot, hint_text, hint_color);
            (slot, Some(node))
        } else {
            (mount_box_plain(ui, right_col, ls().display_none()), None)
        };

        let (resolve_error_slot, resolve_error_banner) =
            if let AccountsResolveState::Error(err_msg) = &ctx.state.resolve_state {
                let slot = mount_box_plain(ui, right_col, col_w(0.0).flex_shrink(0.0));
                let banner = AlertBanner::new(err_msg.clone(), AlertTone::Danger).mount(ui, slot);
                (slot, Some(banner))
            } else {
                (mount_box_plain(ui, right_col, ls().display_none()), None)
            };

        let (already_followed, avatar_res) = resolve_preview_meta(ctx);
        let preview_lay = if matches!(ctx.state.resolve_state, AccountsResolveState::Error(_)) {
            ls().display_none()
        } else {
            col_w(sp.sm.0).flex_grow(1.0).min_height(px(0.0))
        };
        let resolved_preview_slot = mount_box_plain(ui, right_col, preview_lay);
        let add_resolved_btn_node =
            mount_resolve_preview_body(ui, resolved_preview_slot, ctx, already_followed, emit);

        let last_resolve_ed_version = ui
            .window
            .editor(resolve_input.text_node())
            .map_or(0, |ed| ed.version);
        let last_filter_ed_version = ui
            .window
            .editor(filter_input.text_node())
            .map_or(0, |ed| ed.version);

        Self {
            modal,
            left_col,
            left_header,
            split_sep,
            right_col,
            list_title_node,
            quota_badge,
            swaps_badge,
            paused_slot,
            paused_banner,
            error_slot,
            error_banner,
            retry_btn,
            resolve_title_node,
            resolve_input,
            resolve_btn,
            resolve_hint_slot,
            resolve_hint_node,
            resolve_error_slot,
            resolve_error_banner,
            resolved_preview_slot,
            add_resolved_btn_node,
            filter_input,
            scroll_area,
            list_container,
            spacing_xs: sp.xs,
            spacing_sm: sp.sm,
            spacing_md: sp.md,
            last_viewport_sig: Cell::new(Some(vl.vp_sig)),
            last_resolve_input: ctx.state.resolve_input.clone(),
            last_resolve_ed_version,
            last_filter_query: ctx.state.filter_query.clone(),
            last_filter_ed_version,
            last_header_sig: Some(HeaderSig {
                summary: ctx.state.summary,
                error_banner: ctx.state.error_banner.clone(),
                locale: ctx.locale,
                theme_rev: ctx.theme_rev,
            }),
            last_resolve_sig: Some(ResolveSig {
                resolve_input: ctx.state.resolve_input.clone(),
                validation_error: ctx.state.resolve_validation_error.clone(),
                resolve_state: ctx.state.resolve_state.clone(),
                is_adding_user_id: ctx.state.is_adding_user_id,
                already_followed,
                avatar_res,
                locale: ctx.locale,
                theme_rev: ctx.theme_rev,
            }),
            last_list_sig: Some(ListSig {
                filter_query: ctx.state.filter_query.clone(),
                rows: ctx.state.rows.clone(),
                is_removing_user_id: ctx.state.is_removing_user_id,
                loading: ctx.state.loading,
                media_gen: ctx.media.media_gen(),
                locale: ctx.locale,
                theme_rev: ctx.theme_rev,
            }),
            dismissed,
            suppress_close,
            emit: Rc::clone(emit),
        }
    }

    pub fn sync_viewport_bounds(&self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let vl = compute_viewport_layout(window.viewport());
        if self.last_viewport_sig.get() == Some(vl.vp_sig) {
            return;
        }
        self.last_viewport_sig.set(Some(vl.vp_sig));

        let _ = window.set_layout_style(
            self.modal.panel(),
            ls().column()
                .width(px(vl.panel_w))
                .max_size(px(vl.panel_w), px(vl.max_h))
                .overflow_hidden(),
        );
        let _ = window.set_layout_style(
            self.modal.body(),
            modal_body_layout(vl.is_split, self.spacing_md),
        );
        let _ =
            window.set_layout_style(self.left_col, left_col_layout(vl.is_split, self.spacing_sm));
        let _ = window.set_layout_style(self.left_header, left_header_layout(vl, self.spacing_xs));
        let _ = window.set_layout_style(self.split_sep, split_sep_layout(vl.is_split));
        let _ = window.set_layout_style(
            self.right_col,
            right_col_layout(vl.is_split, self.spacing_sm),
        );
        let _ = window.set_layout_style(
            self.scroll_area.outer(),
            scroll_area_layout(vl).relative().overflow_hidden(),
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
        let _ = window.set_text(
            self.list_title_node,
            ctx.tr.text("widget.x_feed.accounts_list_title"),
        );

        let (quota_lbl, quota_tone) = quota_badge_parts(ctx.tr, s);
        self.quota_badge
            .set_content(window, quota_lbl, quota_tone, ctx.theme);

        let (swaps_lbl, swaps_tone) = swaps_badge_parts(ctx.tr, s);
        self.swaps_badge
            .set_content(window, swaps_lbl, swaps_tone, ctx.theme);

        if s.paused_by_quota > 0 {
            let txt = t!(
                ctx.tr,
                "widget.x_feed.paused_accounts_banner",
                count = s.paused_by_quota
            );
            let _ = window.set_layout_style(self.paused_slot, col_w(0.0).flex_shrink(0.0));
            if let Some(banner) = &mut self.paused_banner {
                banner.set_content(window, AlertTone::Warning, txt, None, ctx.theme);
            } else {
                let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
                self.paused_banner = Some(
                    AlertBanner::new(txt, AlertTone::Warning).mount(&mut ui, self.paused_slot),
                );
            }
        } else {
            let _ = window.set_layout_style(self.paused_slot, ls().display_none());
        }

        if let Some(err) = &ctx.state.error_banner {
            let _ = window.set_layout_style(
                self.error_slot,
                row_w(sp.xs.0).align_center().flex_shrink(0.0),
            );
            if let (Some(banner), Some(btn)) = (&mut self.error_banner, &mut self.retry_btn) {
                banner.set_content(window, AlertTone::Danger, err.clone(), None, ctx.theme);
                btn.set_label(window, ctx.tr.text("widget.x_feed.retry"));
            } else {
                let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
                let (banner, btn) = mount_error_row_contents(
                    &mut ui,
                    self.error_slot,
                    err.clone(),
                    ctx.tr,
                    &self.emit,
                );
                self.error_banner = Some(banner);
                self.retry_btn = Some(btn);
            }
        } else {
            let _ = window.set_layout_style(self.error_slot, ls().display_none());
        }

        let _ = window.set_text(
            self.resolve_title_node,
            ctx.tr.text("widget.x_feed.accounts_add_title"),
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
        let (already_followed, avatar_res) = resolve_preview_meta(ctx);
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

        if let Some((hint_text, hint_color)) = resolve_hint_parts(ctx, live_invalid, is_resolving) {
            let _ = window.set_layout_style(self.resolve_hint_slot, col_w(0.0).flex_shrink(0.0));
            if let Some(node) = self.resolve_hint_node {
                let _ = window.set_text(node, hint_text);
                window.set_text_color(node, hint_color);
            } else {
                let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
                self.resolve_hint_node = Some(mount_resolve_hint_text(
                    &mut ui,
                    self.resolve_hint_slot,
                    hint_text,
                    hint_color,
                ));
            }
        } else {
            let _ = window.set_layout_style(self.resolve_hint_slot, ls().display_none());
        }

        if let AccountsResolveState::Error(err_msg) = &ctx.state.resolve_state {
            let _ = window.set_layout_style(self.resolve_error_slot, col_w(0.0).flex_shrink(0.0));
            if let Some(banner) = &mut self.resolve_error_banner {
                banner.set_content(window, AlertTone::Danger, err_msg.clone(), None, ctx.theme);
            } else {
                let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
                self.resolve_error_banner = Some(
                    AlertBanner::new(err_msg.clone(), AlertTone::Danger)
                        .mount(&mut ui, self.resolve_error_slot),
                );
            }
        } else {
            let _ = window.set_layout_style(self.resolve_error_slot, ls().display_none());
        }

        window.clear_children(self.resolved_preview_slot);
        if matches!(ctx.state.resolve_state, AccountsResolveState::Error(_)) {
            let _ = window.set_layout_style(self.resolved_preview_slot, ls().display_none());
            self.add_resolved_btn_node = None;
        } else {
            let _ = window.set_layout_style(
                self.resolved_preview_slot,
                col_w(sp.sm.0).flex_grow(1.0).min_height(px(0.0)),
            );
            let mut ui = UiContext::new(window, Arc::clone(ctx.theme));
            self.add_resolved_btn_node = mount_resolve_preview_body(
                &mut ui,
                self.resolved_preview_slot,
                ctx,
                already_followed,
                &self.emit,
            );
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
        populate_accounts_list(&mut ui, self.list_container, ctx, &self.emit);
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        let _ = window.set_visual_style(
            self.split_sep,
            VisualStyle::default().with_background(theme.palette.divider),
        );
        self.scroll_area.sync_theme(window, theme);
        self.resolve_btn.sync_theme(window, theme);
        if let Some(btn) = &self.retry_btn {
            btn.sync_theme(window, theme);
        }
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn left_col_node(&self) -> NodeId {
        self.left_col
    }

    pub const fn right_col_node(&self) -> NodeId {
        self.right_col
    }

    pub const fn split_separator_node(&self) -> NodeId {
        self.split_sep
    }

    pub fn retry_btn_node(&self) -> Option<NodeId> {
        self.retry_btn.as_ref().map(ButtonHandle::root)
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

fn mount_resolve_hint_text(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    text: SmolStr,
    color: ui::color::Color,
) -> NodeId {
    let style = ui
        .theme
        .text_style(TextRole::Meta, color)
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Clip);
    ui.mount_text_styled(
        parent,
        text,
        style,
        ls().width_percent(1.0).min_width(px(0.0)),
    )
}

fn mount_error_row_contents(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    err: SmolStr,
    tr: &Translate,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) -> (AlertBannerHandle, ButtonHandle) {
    let err_banner_wrap = mount_box_plain(ui, parent, ls().row().flex_grow(1.0).min_width(px(0.0)));
    let error_banner = AlertBanner::new(err, AlertTone::Danger).mount(ui, err_banner_wrap);
    let emit_retry = Rc::clone(emit);
    let retry_btn = Button::new(tr.text("widget.x_feed.retry"))
        .size(ControlSize::Sm)
        .tone(ButtonTone::Default)
        .mount_with(ui, parent, move || {
            emit_retry(AccountsModalAction::RetryLoad);
        });
    (error_banner, retry_btn)
}

fn mount_resolve_preview_body(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    ctx: &AccountsModalSyncCtx<'_>,
    already_followed: bool,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) -> Option<NodeId> {
    match &ctx.state.resolve_state {
        AccountsResolveState::Idle => {
            mount_resolve_idle_card(ui, parent, ctx.tr);
            None
        }
        AccountsResolveState::Resolving { .. } => {
            mount_resolving_card(ui, parent, ctx.tr);
            None
        }
        AccountsResolveState::Resolved(profile) => {
            mount_resolved_profile_card(ui, parent, profile, ctx, already_followed, emit)
        }
        AccountsResolveState::Error(_) => None,
    }
}

fn populate_accounts_list(
    ui: &mut UiContext<'_>,
    list_container: NodeId,
    ctx: &AccountsModalSyncCtx<'_>,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;

    if ctx.state.loading && ctx.state.rows.is_empty() {
        let load_box = mount_box_plain(
            ui,
            list_container,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .justify_center()
                .padding(LogicalEdges::all(sp.lg)),
        );
        let _ = Spinner::new(px(16.0)).mount(ui, load_box);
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
            .mount(ui, list_container);
        return;
    }

    let needle_lower = fold_lowercase(ctx.state.filter_query.trim());
    let mut matched_any = false;
    let mut followers_unit: Option<SmolStr> = None;

    for row in &ctx.state.rows {
        if !row_matches_filter(row, needle_lower.as_str()) {
            continue;
        }
        matched_any = true;
        let has_followers = row
            .profile
            .as_ref()
            .is_some_and(|pr| pr.followers_count > 0);
        let unit = if has_followers {
            followers_unit
                .get_or_insert_with(|| localized_followers_unit(ctx.tr))
                .as_str()
        } else {
            ""
        };
        mount_account_row(ui, list_container, row, ctx, unit, emit);
    }

    if !matched_any {
        EmptyState::new(ctx.tr.text("widget.x_feed.no_matching_accounts"))
            .icon(Some(IconName::Search))
            .mount(ui, list_container);
    }
}

fn mount_resolve_idle_card(ui: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;
    let card = ui.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        ls().column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .align_center()
            .justify_center()
            .gap(px(0.0), sp.sm)
            .padding(LogicalEdges::all(sp.lg)),
    );
    let _ = Icon::new(IconName::UserCircleGear)
        .icon_size(IconSize::Lg)
        .color(p.text_muted)
        .mount(ui, card);
    let title_style = ui
        .theme
        .text_style(TextRole::PanelTitle, p.text_secondary)
        .with_align(TextAlign::Center)
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Clip);
    ui.mount_text_styled(
        card,
        tr.text("widget.x_feed.accounts_resolve_idle_title"),
        title_style,
        ls().width_percent(1.0).min_width(px(0.0)),
    );
    let hint_style = ui
        .theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_align(TextAlign::Center)
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Clip);
    ui.mount_text_styled(
        card,
        tr.text("widget.x_feed.accounts_resolve_idle_hint"),
        hint_style,
        ls().width_percent(1.0).min_width(px(0.0)),
    );
}

fn mount_resolving_card(ui: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;
    let card = ui.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        ls().column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .align_center()
            .justify_center()
            .gap(px(0.0), sp.sm)
            .padding(LogicalEdges::all(sp.lg)),
    );
    let _ = Spinner::new(px(20.0)).mount(ui, card);
    ui.mount_text(
        card,
        tr.text("widget.x_feed.resolving_handle"),
        TextRole::Meta,
        p.text_secondary,
        ls(),
    );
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
        SurfaceRole::SectionCard,
        col_w(sp.sm.0).padding(LogicalEdges::all(sp.md)),
    );
    let top_row = mount_box_plain(ui, card, row_c(sp.md.0).width_percent(1.0));
    let _ = mount_avatar_circle(
        ui,
        top_row,
        PREVIEW_AVATAR_PX,
        profile.x_user_id,
        Some(profile),
        ctx.media,
    );
    let info_col = mount_box_plain(
        ui,
        top_row,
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
    let name_style = ui
        .theme
        .text_style(TextRole::SectionTitle, p.text_primary)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ui.mount_text_styled(
        name_row,
        display,
        name_style,
        ls().flex_shrink(1.0).min_width(px(0.0)),
    );
    if profile.verified {
        let _ = Icon::new(IconName::CheckCircle)
            .icon_size(IconSize::Xs)
            .color(p.info)
            .mount(ui, name_row);
    }
    let hd_style = ui
        .theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    ui.mount_text_styled(
        info_col,
        format_smolstr!("@{}", profile.username),
        hd_style,
        ls().width_percent(1.0).min_width(px(0.0)),
    );

    if !profile.description.trim().is_empty() {
        let bio_style = ui
            .theme
            .text_style(TextRole::Body, p.text_secondary)
            .with_wrap(TextWrap::Word)
            .with_overflow(TextOverflow::Clip);
        ui.mount_text_styled(
            card,
            profile.description.clone(),
            bio_style,
            ls().width_percent(1.0).min_width(px(0.0)),
        );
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

    let action_wrap = mount_box_plain(
        ui,
        card,
        ls().row()
            .width_percent(1.0)
            .align_center()
            .margin(LogicalEdges::new(px(0.0), sp.xs, px(0.0), px(0.0))),
    );
    if profile.protected {
        Badge::new(ctx.tr.text("widget.x_feed.protected_account"))
            .tone(BadgeTone::Warning)
            .mount(ui, action_wrap);
        None
    } else if already_followed {
        Badge::new(ctx.tr.text("widget.x_feed.account_already_followed"))
            .tone(BadgeTone::Neutral)
            .mount(ui, action_wrap);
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
        .size(ControlSize::Sm)
        .tone(ButtonTone::Primary)
        .full_width(true)
        .loading(is_adding)
        .mount_with(ui, action_wrap, move || {
            emit_add(AccountsModalAction::AddResolvedAccount(uid));
        });
        Some(btn.root())
    }
}

fn mount_account_row(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    row: &AccountsModalRow,
    ctx: &AccountsModalSyncCtx<'_>,
    followers_unit: &str,
    emit: &Rc<dyn Fn(AccountsModalAction)>,
) {
    let p = ui.theme.palette;
    let sp = ui.theme.spacing;
    let uid = row.selection.x_user_id;
    let card = ui.mount_surface(
        parent,
        SurfaceRole::SectionCard,
        row_w(sp.md.0)
            .align_center()
            .padding(LogicalEdges::xy(sp.md, sp.sm)),
    );

    let _ = mount_avatar_circle(
        ui,
        card,
        ROW_AVATAR_PX,
        uid,
        row.profile.as_ref(),
        ctx.media,
    );

    let info_col = mount_box_plain(
        ui,
        card,
        ls().column()
            .gap(px(0.0), sp.xxs)
            .flex_grow(1.0)
            .min_width(px(0.0)),
    );
    let (display_name, handle_str, verified, followers_count) = match &row.profile {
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
            (dn, hd, prof.verified, prof.followers_count)
        }
        None => (
            format_smolstr!("User {uid}"),
            format_smolstr!("@{uid}"),
            false,
            0,
        ),
    };

    let is_paused = row.selection.status == XSelectionStatus::PausedByQuota;
    let name_style = ui
        .theme
        .text_style(TextRole::ControlLabel, p.text_primary)
        .with_weight(600)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    if verified || row.is_starred || row.is_muted || is_paused {
        let name_row = mount_box_plain(ui, info_col, row_c(sp.xs.0).width_percent(1.0));
        ui.mount_text_styled(
            name_row,
            display_name,
            name_style,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        if verified {
            let _ = Icon::new(IconName::CheckCircle)
                .icon_size(IconSize::Xs)
                .color(p.info)
                .mount(ui, name_row);
        }
        if row.is_starred {
            Badge::new(ctx.tr.text("widget.x_feed.starred_badge"))
                .tone(BadgeTone::Accent)
                .mount(ui, name_row);
        }
        if row.is_muted {
            Badge::new(ctx.tr.text("widget.x_feed.muted_badge"))
                .tone(BadgeTone::Neutral)
                .mount(ui, name_row);
        }
        if is_paused {
            Badge::new(ctx.tr.text("widget.x_feed.paused_by_quota"))
                .tone(BadgeTone::Warning)
                .mount(ui, name_row);
        }
    } else {
        ui.mount_text_styled(
            info_col,
            display_name,
            name_style,
            ls().width_percent(1.0).min_width(px(0.0)),
        );
    }

    let sub_style = ui
        .theme
        .text_style(TextRole::Meta, p.text_muted)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    let sub_text = if followers_count > 0 {
        let compact = format_compact_count(followers_count);
        if followers_unit.is_empty() {
            format_smolstr!("{handle_str} · {compact}")
        } else {
            format_smolstr!("{handle_str} · {compact} {followers_unit}")
        }
    } else {
        handle_str.clone()
    };
    ui.mount_text_styled(
        info_col,
        sub_text,
        sub_style,
        ls().width_percent(1.0).min_width(px(0.0)),
    );

    let actions = mount_box_plain(ui, card, row_c(sp.xs.0).flex_shrink(0.0));
    let star_lbl = if row.is_starred {
        ctx.tr.text("widget.x_feed.unstar_account")
    } else {
        ctx.tr.text("widget.x_feed.star_account")
    };
    let emit_star = Rc::clone(emit);
    let _ = Button::icon(
        if row.is_starred {
            IconName::StarFill
        } else {
            IconName::Star
        },
        format_smolstr!("{star_lbl} {handle_str}"),
    )
    .size(ControlSize::Sm)
    .style(ButtonStyle::Surface)
    .tone(ButtonTone::Default)
    .active(row.is_starred)
    .tooltip(star_lbl)
    .mount_with(ui, actions, move || {
        emit_star(AccountsModalAction::ToggleStarred(uid));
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
    .size(ControlSize::Sm)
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
        .size(ControlSize::Sm)
        .style(ButtonStyle::Surface)
        .tone(ButtonTone::Danger)
        .loading(is_removing)
        .tooltip(rm_lbl)
        .mount_with(ui, actions, move || {
            emit_rm(AccountsModalAction::RemoveAccount(uid));
        });
}
