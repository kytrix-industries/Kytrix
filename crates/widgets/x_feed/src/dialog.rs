use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use ahash::AHashMap;
use bytes::Bytes;
use i18n::{locale::Locale, t};
use kytrix_model::domains::{XSelectionStatus, XUserProfile, parse_x_handle_or_url};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::Window,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, ProgressBar,
            ProgressBarHandle,
        },
        input::{SearchInput, SearchInputHandle},
        overlay::{ConfirmDialog, ModalHandle, ModalPreset, ModalShell},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        tabs::{TabBar, TabBarHandle, TabItem},
        tooltip::Tooltip,
    },
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, clamp_f32, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::VisualStyle,
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    engine::{
        DialogError, DialogNotice, DialogPage, SelectionData, format_followers_following,
        format_followers_following_counts, selection_matches_lower_needle, selection_status_label,
        selection_username,
    },
    media::{MediaCache, MediaEntry},
    service::EntitlementSnapshot,
    view::counters::{
        self, box_bg, col_g, ls, mount_box_plain, mount_ellipsis, mount_icon, mount_text_plain,
        row_c, set_pointer_transparent,
    },
};

pub const DIALOG_WIDTH_PX: f32 = 580.0;
pub const DIALOG_ROW_HEIGHT_PX: f32 = 68.0;
pub const DIALOG_POOL_CAPACITY: usize = 16;
const DIALOG_PLACEHOLDER_ID: ResourceId = ResourceId { 0: 0xFEFF_FFFB };

fn dialog_placeholder() -> ImageContent {
    static IMG: OnceLock<Arc<DecodedImage>> = OnceLock::new();
    let img = Arc::clone(IMG.get_or_init(|| {
        Arc::new(DecodedImage {
            width: 1,
            height: 1,
            pixels: Bytes::from_static(&[0, 0, 0, 0]),
        })
    }));
    ImageContent::new(DIALOG_PLACEHOLDER_ID, img).with_fit(ImageFit::Cover)
}

#[derive(Clone, Debug, PartialEq)]
pub enum DialogAction {
    SwitchPage(DialogPage),
    FilterChanged(SmolStr),
    DraftHandleChanged(SmolStr),
    ResolveSubmitted(SmolStr, u64),
    Refresh,
    RequestRemove(u64, SmolStr, XSelectionStatus),
    ConfirmRemove(u64),
    AddUser(XUserProfile),
    OpenViewPlans,
    ScrollTo(f32),
    Dismissed,
}

#[derive(Clone, Debug, PartialEq)]
enum DialogRowModel {
    Monitored {
        x_user_id: u64,
        display_name: SmolStr,
        username: SmolStr,
        avatar_url: Option<SmolStr>,
        verified: bool,
        status: XSelectionStatus,
        description: SmolStr,
        stats_counts: Option<(u64, u64)>,
    },
    ResolvedProfile {
        item: XUserProfile,
        already_monitored: bool,
        quota_full: bool,
        swaps_exhausted: bool,
    },
}

struct DialogRowSlotDom {
    root: NodeId,
    avatar_img: NodeId,
    avatar_initials: NodeId,
    name_node: NodeId,
    verified_slot: NodeId,
    protected_slot: NodeId,
    handle_node: NodeId,
    status_badge_slot: NodeId,
    status_badge: BadgeHandle,
    desc_node: NodeId,
    stats_node: NodeId,
    add_btn_slot: NodeId,
    add_btn: ButtonHandle,
    del_btn_slot: NodeId,
    del_btn: ButtonHandle,
    bound_key: Option<(u64, bool)>,
    bound_sig: Option<(u64, bool, u64, bool, Locale)>,
    avatar_url: Option<SmolStr>,
    avatar_rid: Option<ResourceId>,
}

impl DialogRowSlotDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_idx: usize,
        lang: &LanguageState,
        row_action_target: &Rc<RefCell<Vec<Option<DialogRowModel>>>>,
        actions: &Rc<RefCell<Vec<DialogAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let rad = ctx.theme.radius;

        let root = mount_box_plain(
            ctx,
            parent,
            ls().column()
                .width_percent(1.0)
                .height(px(DIALOG_ROW_HEIGHT_PX))
                .display_none(),
        );
        let row = mount_box_plain(
            ctx,
            root,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs)),
        );

        let av_wrap = box_bg(
            ctx,
            row,
            ls().size(px(40.0), px(40.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            p.control,
            rad.pill,
        );
        let avatar_initials = mount_text_plain(ctx, av_wrap, "X", TextRole::Meta, p.text_secondary);
        set_pointer_transparent(ctx, avatar_initials);
        let avatar_img = ctx.mount_image(
            av_wrap,
            dialog_placeholder(),
            ls().absolute().inset_all(px(0.0)),
            rad.pill,
        );
        let _ = ctx.window.set_visual_style(
            avatar_img,
            VisualStyle::default()
                .with_radius(rad.pill)
                .with_opacity(0.0),
        );

        let col = mount_box_plain(ctx, row, col_g(2.0).flex_grow(1.0).min_width(px(0.0)));

        let top_line = mount_box_plain(
            ctx,
            col,
            row_c(sp.xs.0).width_percent(1.0).overflow_hidden(),
        );
        let mut name_style = ctx.theme.text_style(TextRole::ControlLabel, p.text_primary);
        name_style.font_weight = 600;
        name_style.wrap = TextWrap::NoWrap;
        name_style.overflow = TextOverflow::Ellipsis;
        name_style.max_lines = Some(1);
        let name_node = ctx.mount_text_styled(
            top_line,
            "",
            name_style,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let verified_slot = mount_box_plain(ctx, top_line, ls().flex_shrink(0.0).display_none());
        mount_icon(
            ctx,
            verified_slot,
            IconName::CheckCircle,
            IconSize::Xs.px().0,
            p.accent,
        );
        let protected_slot = mount_box_plain(ctx, top_line, ls().flex_shrink(0.0).display_none());
        mount_icon(
            ctx,
            protected_slot,
            IconName::Lock,
            IconSize::Xs.px().0,
            p.text_muted,
        );

        let handle_node = mount_ellipsis(
            ctx,
            top_line,
            SmolStr::new_static(""),
            TextRole::Meta,
            p.text_secondary,
        );
        let status_badge_slot =
            mount_box_plain(ctx, top_line, ls().flex_shrink(0.0).display_none());
        let status_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .mount(ctx, status_badge_slot);

        let mut desc_style = ctx.theme.text_style(TextRole::Meta, p.text_secondary);
        desc_style.wrap = TextWrap::NoWrap;
        desc_style.overflow = TextOverflow::Ellipsis;
        desc_style.max_lines = Some(1);
        let desc_node = ctx.mount_text_styled(col, "", desc_style, ls().width_percent(1.0));

        let mut stats_style = ctx
            .theme
            .text_style(TextRole::CompactLabel, p.text_muted)
            .tabular();
        stats_style.wrap = TextWrap::NoWrap;
        stats_style.overflow = TextOverflow::Ellipsis;
        stats_style.max_lines = Some(1);
        let stats_node = ctx.mount_text_styled(col, "", stats_style, ls().width_percent(1.0));

        let action_col = mount_box_plain(ctx, row, row_c(sp.xs.0).flex_shrink(0.0));

        let add_btn_slot = mount_box_plain(ctx, action_col, ls().flex_shrink(0.0).display_none());
        let tgt_add = Rc::clone(row_action_target);
        let act_add = Rc::clone(actions);
        let add_btn = Button::new(lang.text("widget.x_feed.add_keyword"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::Plus)
            .mount_with(ctx, add_btn_slot, move || {
                if let Some(Some(DialogRowModel::ResolvedProfile { item, .. })) =
                    tgt_add.borrow().get(slot_idx)
                {
                    act_add
                        .borrow_mut()
                        .push(DialogAction::AddUser(item.clone()));
                }
            });

        let del_btn_slot = mount_box_plain(ctx, action_col, ls().flex_shrink(0.0).display_none());
        let tgt_del = Rc::clone(row_action_target);
        let act_del = Rc::clone(actions);
        let del_btn = Button::icon(
            IconName::Trash,
            lang.text("widget.x_feed.confirm_delete_action"),
        )
        .size(ControlSize::Xs)
        .tone(ButtonTone::Danger)
        .mount_with(ctx, del_btn_slot, move || {
            if let Some(Some(DialogRowModel::Monitored {
                x_user_id,
                username,
                status,
                ..
            })) = tgt_del.borrow().get(slot_idx)
            {
                act_del.borrow_mut().push(DialogAction::RequestRemove(
                    *x_user_id,
                    username.clone(),
                    *status,
                ));
            }
        });

        Separator::horizontal().mount(ctx, root);

        Self {
            root,
            avatar_img,
            avatar_initials,
            name_node,
            verified_slot,
            protected_slot,
            handle_node,
            status_badge_slot,
            status_badge,
            desc_node,
            stats_node,
            add_btn_slot,
            add_btn,
            del_btn_slot,
            del_btn,
            bound_key: None,
            bound_sig: None,
            avatar_url: None,
            avatar_rid: None,
        }
    }

    fn hide(&mut self, window: &mut Window) {
        if self.bound_key.is_some() {
            self.bound_key = None;
            self.bound_sig = None;
            let _ = window.set_layout_style(self.root, ls().display_none());
        }
    }

    fn bind(
        &mut self,
        window: &mut Window,
        model: &DialogRowModel,
        media_cache: &MediaCache,
        bind_state: (u64, bool),
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (models_rev, mutating) = bind_state;
        let locale = lang.current();
        let rad = theme.radius;
        let (uid, is_resolve) = match model {
            DialogRowModel::Monitored { x_user_id, .. } => (*x_user_id, false),
            DialogRowModel::ResolvedProfile { item, .. } => (item.x_user_id, true),
        };
        let next_sig = (uid, is_resolve, models_rev, mutating, locale);
        if self.bound_sig == Some(next_sig) {
            return;
        }
        self.bound_sig = Some(next_sig);

        let _ = window.set_layout_style(
            self.root,
            ls().column()
                .width_percent(1.0)
                .height(px(DIALOG_ROW_HEIGHT_PX)),
        );

        match model {
            DialogRowModel::Monitored {
                x_user_id,
                display_name,
                username,
                avatar_url,
                verified,
                status,
                description,
                stats_counts,
            } => {
                self.bound_key = Some((*x_user_id, false));
                let title = if display_name.is_empty() {
                    if username.is_empty() {
                        format_smolstr!("{x_user_id}")
                    } else {
                        format_smolstr!("@{username}")
                    }
                } else {
                    display_name.clone()
                };
                let _ = window.set_text(self.name_node, title.clone());
                let name_color = match status {
                    XSelectionStatus::Active => theme.palette.text_primary,
                    XSelectionStatus::PausedByQuota => theme.palette.text_muted,
                };
                window.set_text_color(self.name_node, name_color);
                let _ = window.set_text(self.avatar_initials, initials_of(title.as_str()));
                let handle_str = if username.is_empty() {
                    t!(
                        lang.translate(),
                        "widget.x_feed.account_id",
                        id = *x_user_id
                    )
                } else {
                    format_smolstr!("@{username}")
                };
                let _ = window.set_text(self.handle_node, handle_str);
                let _ = window.set_layout_style(
                    self.verified_slot,
                    if *verified {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    },
                );
                let _ = window.set_layout_style(self.protected_slot, ls().display_none());
                let _ = window.set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0));
                let status_label = selection_status_label(*status, lang);
                let status_tone = match status {
                    XSelectionStatus::Active => BadgeTone::Success,
                    XSelectionStatus::PausedByQuota => BadgeTone::Warning,
                };
                self.status_badge
                    .set_content(window, status_label, status_tone, theme);

                let desc = if description.trim().is_empty() {
                    lang.text("widget.x_feed.bio_empty")
                } else {
                    description.clone()
                };
                let _ = window.set_text(self.desc_node, desc);
                let stats = stats_counts
                    .map(|(followers, following)| {
                        format_followers_following_counts(followers, following, lang)
                    })
                    .unwrap_or_default();
                let _ = window.set_text(self.stats_node, stats);

                let _ = window.set_layout_style(self.add_btn_slot, ls().display_none());
                let _ = window.set_layout_style(self.del_btn_slot, ls().flex_shrink(0.0));
                let _ = self.del_btn.set_disabled(window, mutating, theme);

                self.sync_avatar(window, avatar_url.clone(), media_cache, rad.pill);
            }
            DialogRowModel::ResolvedProfile {
                item,
                already_monitored,
                quota_full,
                swaps_exhausted,
            } => {
                self.bound_key = Some((item.x_user_id, true));
                let title = if item.display_name.is_empty() {
                    format_smolstr!("@{}", item.username)
                } else {
                    item.display_name.clone()
                };
                window.set_text_color(self.name_node, theme.palette.text_primary);
                let _ = window.set_text(self.name_node, title.clone());
                let _ = window.set_text(self.avatar_initials, initials_of(title.as_str()));
                let _ = window.set_text(self.handle_node, format_smolstr!("@{}", item.username));
                let _ = window.set_layout_style(
                    self.verified_slot,
                    if item.verified {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    },
                );
                let _ = window.set_layout_style(
                    self.protected_slot,
                    if item.protected {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    },
                );

                if *already_monitored {
                    let _ = window.set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0));
                    self.status_badge.set_content(
                        window,
                        lang.text("widget.x_feed.already_monitored"),
                        BadgeTone::Success,
                        theme,
                    );
                } else if item.protected {
                    let _ = window.set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0));
                    self.status_badge.set_content(
                        window,
                        lang.text("widget.x_feed.protected"),
                        BadgeTone::Warning,
                        theme,
                    );
                } else {
                    let _ = window.set_layout_style(self.status_badge_slot, ls().display_none());
                }

                let desc = if item.description.trim().is_empty() {
                    lang.text("widget.x_feed.bio_empty")
                } else {
                    item.description.clone()
                };
                let _ = window.set_text(self.desc_node, desc);
                let stats = format_followers_following(item, lang);
                let _ = window.set_text(self.stats_node, stats);

                let _ = window.set_layout_style(self.del_btn_slot, ls().display_none());
                let _ = window.set_layout_style(self.add_btn_slot, ls().flex_shrink(0.0));
                let _ = self
                    .add_btn
                    .set_label(window, lang.text("widget.x_feed.add_keyword"));
                window.set_a11y_label(
                    self.add_btn.root(),
                    t!(
                        lang.translate(),
                        "widget.x_feed.add_resolved_profile",
                        username = item.username
                    ),
                );
                let add_disabled = mutating
                    || *already_monitored
                    || item.protected
                    || *quota_full
                    || *swaps_exhausted;
                let _ = self.add_btn.set_disabled(window, add_disabled, theme);

                let av_url = (!item.avatar_url.is_empty()).then(|| item.avatar_url.clone());
                self.sync_avatar(window, av_url, media_cache, rad.pill);
            }
        }
    }

    fn sync_avatar(
        &mut self,
        window: &mut Window,
        avatar_url: Option<SmolStr>,
        media_cache: &MediaCache,
        pill_radius: ui::math::LogicalPx,
    ) {
        let ready = avatar_url
            .as_deref()
            .and_then(|u| media_cache.get(u))
            .and_then(|e| match e {
                MediaEntry::Ready { resource_id, image } => Some((*resource_id, Arc::clone(image))),
                _ => None,
            });
        let next_rid = ready.as_ref().map(|(r, _)| *r);
        if self.avatar_url == avatar_url && self.avatar_rid == next_rid {
            return;
        }
        self.avatar_url = avatar_url;
        self.avatar_rid = next_rid;
        if let Some((rid, img)) = ready {
            window.set_image(
                self.avatar_img,
                ImageContent::new(rid, img).with_fit(ImageFit::Cover),
            );
            let _ = window.set_visual_style(
                self.avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(1.0),
            );
        } else {
            window.set_image(self.avatar_img, dialog_placeholder());
            let _ = window.set_visual_style(
                self.avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(0.0),
            );
        }
    }

    fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        entry: &MediaEntry,
        theme: &Theme,
    ) -> bool {
        if self.bound_key.is_none() || self.avatar_url.as_deref() != Some(url) {
            return false;
        }
        if let MediaEntry::Ready { resource_id, image } = entry
            && self.avatar_rid != Some(*resource_id)
        {
            self.avatar_rid = Some(*resource_id);
            window.set_image(
                self.avatar_img,
                ImageContent::new(*resource_id, Arc::clone(image)).with_fit(ImageFit::Cover),
            );
            let _ = window.set_visual_style(
                self.avatar_img,
                VisualStyle::default()
                    .with_radius(theme.radius.pill)
                    .with_opacity(1.0),
            );
            return true;
        }
        false
    }
}

pub struct ManageAccountsDialog {
    modal: ModalHandle,
    confirm_modal: Option<ModalHandle>,
    prev_focus: Option<NodeId>,
    quota_bar: ProgressBarHandle,
    quota_badge: BadgeHandle,
    swaps_badge: BadgeHandle,
    refresh_btn: ButtonHandle,
    paused_banner_slot: NodeId,
    paused_banner: AlertBannerHandle,
    paused_view_plans_btn: ButtonHandle,
    alert_wrap: NodeId,
    alert_banner: AlertBannerHandle,
    view_plans_slot: NodeId,
    view_plans_btn: ButtonHandle,
    tab_bar: TabBarHandle,
    search_input: SearchInputHandle,
    resolve_btn_slot: NodeId,
    resolve_btn: ButtonHandle,
    list_stage: NodeId,
    rows_layer: NodeId,
    slots: Vec<DialogRowSlotDom>,
    scrollbar: OverlayScrollbarHandle,
    empty_label: NodeId,
    close_btn: ButtonHandle,
    page: DialogPage,
    cur_page_cell: Rc<Cell<DialogPage>>,
    seq_cell: Rc<Cell<u64>>,
    add_query_cell: Rc<RefCell<SmolStr>>,
    monitored_filter: SmolStr,
    add_query: SmolStr,
    resolve_seq: u64,
    resolved_profile: Option<XUserProfile>,
    resolving: bool,
    loading_selections: bool,
    mutating: bool,
    error: Option<DialogError>,
    notice: Option<DialogNotice>,
    scroll_y: Rc<Cell<f32>>,
    total_rows_len: Rc<Cell<usize>>,
    last_range: Range<usize>,
    last_frac: f32,
    last_viewport_h: f32,
    last_selections_rev: u64,
    last_locale: Locale,
    last_mutating: bool,
    models_rev: u64,
    chrome_dirty: bool,
    models_dirty: bool,
    viewport_dirty: bool,
    row_models: Vec<DialogRowModel>,
    row_action_target: Rc<RefCell<Vec<Option<DialogRowModel>>>>,
    actions: Rc<RefCell<Vec<DialogAction>>>,
}

impl ManageAccountsDialog {
    pub fn open(window: &mut Window, lang: &LanguageState, theme: &Arc<Theme>) -> Self {
        counters::bump_dialog_input_rebuild();
        let prev_focus = window.focused_node();
        let p = theme.palette;
        let sp = theme.spacing;

        let actions: Rc<RefCell<Vec<DialogAction>>> = Rc::new(RefCell::new(Vec::new()));
        let scroll_y = Rc::new(Cell::new(0.0f32));
        let total_rows_len = Rc::new(Cell::new(0usize));
        let row_action_target = Rc::new(RefCell::new(vec![None; DIALOG_POOL_CAPACITY]));

        let act_dismiss = Rc::clone(&actions);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let modal = ModalShell::new(lang.text("widget.x_feed.dialog_title"))
            .preset(ModalPreset::Form)
            .width(px(DIALOG_WIDTH_PX))
            .max_height(px(620.0))
            .show_footer(true)
            .dismissible(true)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    act_dismiss.borrow_mut().push(DialogAction::Dismissed);
                })),
            );

        let body = modal.body();

        let quota_row = mount_box_plain(
            &mut ctx,
            body,
            row_c(sp.sm.0).width_percent(1.0).justify_between(),
        );
        let quota_left = mount_box_plain(
            &mut ctx,
            quota_row,
            col_g(sp.xxs.0).flex_grow(1.0).min_width(px(0.0)),
        );
        let quota_badges_row = mount_box_plain(
            &mut ctx,
            quota_left,
            row_c(sp.xs.0).width_percent(1.0).justify_between(),
        );
        let quota_badge = Badge::new("0/0")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(&mut ctx, quota_badges_row);
        let swaps_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(&mut ctx, quota_badges_row);
        let quota_bar = ProgressBar::new(0.0)
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, quota_left);

        let act_ref = Rc::clone(&actions);
        let ref_tip = lang.text("widget.x_feed.refresh");
        let refresh_btn = Button::icon(IconName::Refresh, ref_tip.clone())
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .mount_with(&mut ctx, quota_row, move || {
                act_ref.borrow_mut().push(DialogAction::Refresh);
            });
        Tooltip::plain(ref_tip).attach(&mut ctx, refresh_btn.root());

        let paused_banner_slot = mount_box_plain(
            &mut ctx,
            body,
            col_g(sp.xs.0).width_percent(1.0).display_none(),
        );
        let paused_banner =
            AlertBanner::new("", AlertTone::Warning).mount(&mut ctx, paused_banner_slot);
        let act_paused_plans = Rc::clone(&actions);
        let paused_view_plans_btn = Button::new(lang.text("widget.x_feed.view_plans"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .mount_with(&mut ctx, paused_banner_slot, move || {
                act_paused_plans
                    .borrow_mut()
                    .push(DialogAction::OpenViewPlans);
            });

        let alert_wrap = mount_box_plain(
            &mut ctx,
            body,
            col_g(sp.xs.0).width_percent(1.0).display_none(),
        );
        let alert_banner = AlertBanner::new("", AlertTone::Warning).mount(&mut ctx, alert_wrap);
        let view_plans_slot =
            mount_box_plain(&mut ctx, alert_wrap, ls().flex_shrink(0.0).display_none());
        let act_plans = Rc::clone(&actions);
        let view_plans_btn = Button::new(lang.text("widget.x_feed.view_plans"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .mount_with(&mut ctx, view_plans_slot, move || {
                act_plans.borrow_mut().push(DialogAction::OpenViewPlans);
            });

        let act_tab = Rc::clone(&actions);
        let tab_bar = TabBar::new(
            vec![
                TabItem::new("monitored", lang.text("widget.x_feed.dialog_title")),
                TabItem::new("add", lang.text("widget.x_feed.add_account")),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount_with(&mut ctx, body, move |idx| {
            let page = if idx == 0 {
                DialogPage::Monitored
            } else {
                DialogPage::Add
            };
            act_tab.borrow_mut().push(DialogAction::SwitchPage(page));
        });

        let cur_page_cell = Rc::new(Cell::new(DialogPage::Monitored));
        let seq_cell = Rc::new(Cell::new(0u64));
        let add_query_cell: Rc<RefCell<SmolStr>> = Rc::new(RefCell::new(SmolStr::new_static("")));

        let search_row = mount_box_plain(&mut ctx, body, row_c(sp.xs.0).width_percent(1.0));
        let page_edit = Rc::clone(&cur_page_cell);
        let draft_edit = Rc::clone(&add_query_cell);
        let act_edit = Rc::clone(&actions);
        let page_sub = Rc::clone(&cur_page_cell);
        let seq_sub = Rc::clone(&seq_cell);
        let draft_sub = Rc::clone(&add_query_cell);
        let act_sub = Rc::clone(&actions);

        let search_input = SearchInput::new("")
            .size(ControlSize::Sm)
            .placeholder(lang.text("widget.x_feed.filter_placeholder"))
            .a11y_label(lang.text("widget.x_feed.filter_placeholder"))
            .mount_with(
                &mut ctx,
                search_row,
                move |txt| match page_edit.get() {
                    DialogPage::Monitored => {
                        act_edit.borrow_mut().push(DialogAction::FilterChanged(txt));
                    }
                    DialogPage::Add => {
                        *draft_edit.borrow_mut() = txt.clone();
                        act_edit
                            .borrow_mut()
                            .push(DialogAction::DraftHandleChanged(txt));
                    }
                },
                move |txt| {
                    if page_sub.get() == DialogPage::Add {
                        *draft_sub.borrow_mut() = txt.clone();
                        let next_seq = seq_sub.get().wrapping_add(1);
                        seq_sub.set(next_seq);
                        act_sub
                            .borrow_mut()
                            .push(DialogAction::ResolveSubmitted(txt, next_seq));
                    }
                },
            );
        let _ = ctx
            .window
            .set_layout_style(search_input.root(), ls().flex_grow(1.0).min_width(px(0.0)));

        let resolve_btn_slot =
            mount_box_plain(&mut ctx, search_row, ls().flex_shrink(0.0).display_none());
        let page_btn = Rc::clone(&cur_page_cell);
        let seq_btn = Rc::clone(&seq_cell);
        let draft_btn = Rc::clone(&add_query_cell);
        let act_btn = Rc::clone(&actions);
        let resolve_btn = Button::new(lang.text("widget.x_feed.resolve_action"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Primary)
            .mount_with(&mut ctx, resolve_btn_slot, move || {
                if page_btn.get() == DialogPage::Add {
                    let txt = draft_btn.borrow().clone();
                    let next_seq = seq_btn.get().wrapping_add(1);
                    seq_btn.set(next_seq);
                    act_btn
                        .borrow_mut()
                        .push(DialogAction::ResolveSubmitted(txt, next_seq));
                }
            });

        let list_stage = mount_box_plain(
            &mut ctx,
            body,
            ls().width_percent(1.0)
                .height(px(300.0))
                .relative()
                .overflow_hidden(),
        );
        let rows_layer = mount_box_plain(&mut ctx, list_stage, ls().column().width_percent(1.0));

        let mut slots = Vec::with_capacity(DIALOG_POOL_CAPACITY);
        for idx in 0..DIALOG_POOL_CAPACITY {
            slots.push(DialogRowSlotDom::mount(
                &mut ctx,
                rows_layer,
                idx,
                lang,
                &row_action_target,
                &actions,
            ));
        }

        let act_scroll = Rc::clone(&actions);
        let scrollbar = OverlayScrollbar::vertical().mount(&mut ctx, list_stage, move |next_y| {
            act_scroll.borrow_mut().push(DialogAction::ScrollTo(next_y));
        });

        let empty_label = ctx.mount_text(
            list_stage,
            "",
            TextRole::Body,
            p.text_muted,
            ls().absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::all(sp.lg))
                .display_none(),
        );

        let act_wheel = Rc::clone(&actions);
        let sy_wheel = Rc::clone(&scroll_y);
        let tr_wheel = Rc::clone(&total_rows_len);
        ctx.window
            .on_event(list_stage, EventPhase::Capture, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.01
                {
                    let total_h = tr_wheel.get() as f32 * DIALOG_ROW_HEIGHT_PX;
                    let max_s = (total_h - ev.current_rect.size.height.0).max(0.0);
                    let next = clamp_f32(sy_wheel.get() + delta_y, 0.0, max_s);
                    act_wheel.borrow_mut().push(DialogAction::ScrollTo(next));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let footer = modal.footer().expect("dialog footer");
        let close_flag = Rc::new(Cell::new(false));
        let cf = Rc::clone(&close_flag);
        let close_btn = Button::new(lang.text("common.close"))
            .size(ControlSize::Sm)
            .tone(ButtonTone::Default)
            .mount_with(&mut ctx, footer, move || cf.set(true));
        let pid = modal.id();
        let act_close = Rc::clone(&actions);
        ctx.window
            .on_event(close_btn.root(), EventPhase::Target, move |_, win| {
                if close_flag.replace(false) {
                    win.dismiss_overlay(pid);
                    act_close.borrow_mut().push(DialogAction::Dismissed);
                }
                Propagation::Continue
            });

        Self {
            modal,
            confirm_modal: None,
            prev_focus,
            quota_bar,
            quota_badge,
            swaps_badge,
            refresh_btn,
            paused_banner_slot,
            paused_banner,
            paused_view_plans_btn,
            alert_wrap,
            alert_banner,
            view_plans_slot,
            view_plans_btn,
            tab_bar,
            search_input,
            resolve_btn_slot,
            resolve_btn,
            list_stage,
            rows_layer,
            slots,
            scrollbar,
            empty_label,
            close_btn,
            page: DialogPage::Monitored,
            cur_page_cell,
            seq_cell,
            add_query_cell,
            monitored_filter: SmolStr::new_static(""),
            add_query: SmolStr::new_static(""),
            resolve_seq: 0,
            resolved_profile: None,
            resolving: false,
            loading_selections: false,
            mutating: false,
            error: None,
            notice: None,
            scroll_y,
            total_rows_len,
            last_range: usize::MAX..usize::MAX,
            last_frac: f32::NAN,
            last_viewport_h: 0.0,
            last_selections_rev: u64::MAX,
            last_locale: lang.current(),
            last_mutating: false,
            models_rev: 1,
            chrome_dirty: true,
            models_dirty: true,
            viewport_dirty: true,
            row_models: Vec::new(),
            row_action_target,
            actions,
        }
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn search_input(&self) -> &SearchInputHandle {
        &self.search_input
    }

    pub const fn page(&self) -> DialogPage {
        self.page
    }

    pub const fn resolve_seq(&self) -> u64 {
        self.resolve_seq
    }

    pub const fn resolve_button_node(&self) -> NodeId {
        self.resolve_btn.root()
    }

    pub const fn swaps_badge_node(&self) -> NodeId {
        self.swaps_badge.root()
    }

    pub const fn paused_banner_slot_node(&self) -> NodeId {
        self.paused_banner_slot
    }

    pub const fn view_plans_button_node(&self) -> NodeId {
        self.view_plans_btn.root()
    }

    pub const fn refresh_button_node(&self) -> NodeId {
        self.refresh_btn.root()
    }

    pub const fn close_button_node(&self) -> NodeId {
        self.close_btn.root()
    }

    pub const fn alert_wrap_node(&self) -> NodeId {
        self.alert_wrap
    }

    pub fn first_row_add_button_node(&self) -> Option<NodeId> {
        self.slots.first().map(|s| s.add_btn.root())
    }

    pub fn first_row_delete_button_node(&self) -> Option<NodeId> {
        self.slots.first().map(|s| s.del_btn.root())
    }

    pub const fn confirm_modal(&self) -> Option<ModalHandle> {
        self.confirm_modal
    }

    pub fn set_loading_selections(&mut self, loading: bool) {
        if self.loading_selections != loading {
            self.loading_selections = loading;
            self.chrome_dirty = true;
            if self.row_models.is_empty() {
                self.viewport_dirty = true;
            }
        }
    }

    pub fn set_mutating(&mut self, mutating: bool) {
        if self.mutating != mutating {
            self.mutating = mutating;
            self.viewport_dirty = true;
        }
    }

    pub fn set_error(&mut self, err: Option<DialogError>) {
        if self.error != err || (err.is_some() && self.notice.is_some()) {
            self.error = err;
            if self.error.is_some() {
                self.notice = None;
            }
            self.chrome_dirty = true;
        }
    }

    pub fn set_notice(&mut self, notice: Option<DialogNotice>) {
        match notice {
            Some(DialogNotice::Error(err)) => {
                self.error = Some(err);
                self.notice = None;
                self.chrome_dirty = true;
            }
            other => {
                if self.notice != other || (other.is_some() && self.error.is_some()) {
                    self.notice = other;
                    if self.notice.is_some() {
                        self.error = None;
                    }
                    self.chrome_dirty = true;
                }
            }
        }
    }

    pub fn set_page(
        &mut self,
        window: &mut Window,
        page: DialogPage,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        if self.page == page {
            return;
        }
        self.page = page;
        self.cur_page_cell.set(page);
        self.resolve_seq = self.resolve_seq.wrapping_add(1);
        self.seq_cell.set(self.resolve_seq);
        self.resolving = false;
        self.resolved_profile = None;
        if matches!(
            self.error,
            Some(DialogError::InvalidHandleOrUrl | DialogError::HandleNotFound)
        ) {
            self.error = None;
        }
        self.scroll_y.set(0.0);
        self.last_range = usize::MAX..usize::MAX;
        self.chrome_dirty = true;
        self.models_dirty = true;
        self.viewport_dirty = true;
        let tab_idx = match page {
            DialogPage::Monitored => 0,
            DialogPage::Add => 1,
        };
        let _ = self.tab_bar.set_active(window, tab_idx, theme);
        let resolve_lay = match page {
            DialogPage::Monitored => ls().flex_shrink(0.0).display_none(),
            DialogPage::Add => ls().flex_shrink(0.0),
        };
        let _ = window.set_layout_style(self.resolve_btn_slot, resolve_lay);
        let ph = match page {
            DialogPage::Monitored => lang.text("widget.x_feed.filter_placeholder"),
            DialogPage::Add => lang.text("widget.x_feed.resolve_placeholder"),
        };
        self.search_input.set_placeholder(window, ph, theme);
        let text = match page {
            DialogPage::Monitored => self.monitored_filter.as_str(),
            DialogPage::Add => {
                *self.add_query_cell.borrow_mut() = self.add_query.clone();
                self.add_query.as_str()
            }
        };
        self.search_input.set_value(window, text, false);
    }

    pub fn set_monitored_filter(&mut self, q: SmolStr) {
        if self.monitored_filter != q {
            self.monitored_filter = q;
            self.scroll_y.set(0.0);
            self.models_dirty = true;
            self.viewport_dirty = true;
        }
    }

    pub fn set_draft_handle(&mut self, q: SmolStr) {
        let changed = self.add_query != q;
        self.add_query = q.clone();
        *self.add_query_cell.borrow_mut() = q;
        if changed {
            let had_resolve_state = self.resolving || self.resolved_profile.is_some();
            self.resolve_seq = self.resolve_seq.wrapping_add(1);
            self.seq_cell.set(self.resolve_seq);
            self.resolving = false;
            self.resolved_profile = None;
            let cleared_err = matches!(
                self.error,
                Some(DialogError::InvalidHandleOrUrl | DialogError::HandleNotFound)
            );
            if cleared_err {
                self.error = None;
            }
            if had_resolve_state || cleared_err {
                self.chrome_dirty = true;
                self.models_dirty = true;
                self.viewport_dirty = true;
            } else if self.row_models.is_empty() {
                self.viewport_dirty = true;
            }
        } else if matches!(self.error, Some(DialogError::InvalidHandleOrUrl)) {
            self.error = None;
            self.chrome_dirty = true;
            self.viewport_dirty = true;
        }
    }

    pub fn begin_resolve(&mut self, query: SmolStr, seq: u64) -> Option<SmolStr> {
        if seq < self.resolve_seq {
            return None;
        }
        self.resolve_seq = seq;
        self.seq_cell.set(seq);
        self.add_query = query.clone();
        *self.add_query_cell.borrow_mut() = query.clone();
        self.scroll_y.set(0.0);
        self.chrome_dirty = true;
        self.models_dirty = true;
        self.viewport_dirty = true;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            self.resolving = false;
            self.resolved_profile = None;
            self.error = None;
            return None;
        }
        match parse_x_handle_or_url(trimmed) {
            Ok(canonical) => {
                self.error = None;
                self.notice = None;
                self.resolving = true;
                self.resolved_profile = None;
                Some(canonical)
            }
            Err(_) => {
                self.resolving = false;
                self.resolved_profile = None;
                self.error = Some(DialogError::InvalidHandleOrUrl);
                None
            }
        }
    }

    pub fn apply_resolve_result(&mut self, seq: u64, result: Result<XUserProfile, DialogError>) {
        if seq < self.resolve_seq || self.page != DialogPage::Add {
            return;
        }
        self.resolving = false;
        self.chrome_dirty = true;
        self.models_dirty = true;
        self.viewport_dirty = true;
        match result {
            Ok(profile) => {
                self.resolved_profile = Some(profile);
                self.error = None;
            }
            Err(err) => {
                self.resolved_profile = None;
                self.error = Some(err);
            }
        }
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        let next = if y.is_finite() { y.max(0.0) } else { 0.0 };
        if (next - self.scroll_y.get()).abs() > 0.01 {
            self.scroll_y.set(next);
            self.viewport_dirty = true;
        }
    }

    pub fn needs_sync(&self, window: &Window, selections_rev: u64, locale: Locale) -> bool {
        if self.chrome_dirty
            || self.models_dirty
            || self.viewport_dirty
            || self.last_selections_rev != selections_rev
            || self.last_locale != locale
            || self.last_mutating != self.mutating
        {
            return true;
        }
        if let Some(cm) = self.confirm_modal
            && !window.is_alive(cm.panel())
        {
            return true;
        }
        let stage_h = window
            .node_screen_rect(self.list_stage)
            .size
            .height
            .0
            .max(200.0);
        (stage_h - self.last_viewport_h).abs() > 0.5
    }

    pub fn open_confirm_remove(
        &mut self,
        window: &mut Window,
        x_user_id: u64,
        username: &str,
        status: XSelectionStatus,
        swaps_used_30d: u32,
        swaps_limit_30d: u32,
        lang: &LanguageState,
        theme: &Arc<Theme>,
    ) {
        let account_label = if username.is_empty() {
            format_smolstr!("{x_user_id}")
        } else {
            format_smolstr!("@{username}")
        };
        let desc = match status {
            XSelectionStatus::Active => t!(
                lang.translate(),
                "widget.x_feed.confirm_delete_desc_active",
                account = account_label,
                used = swaps_used_30d.saturating_add(1),
                limit = swaps_limit_30d
            ),
            XSelectionStatus::PausedByQuota => t!(
                lang.translate(),
                "widget.x_feed.confirm_delete_desc_paused",
                account = account_label
            ),
        };
        let act_confirm = Rc::clone(&self.actions);
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let handle = ConfirmDialog::new(lang.text("widget.x_feed.confirm_delete_title"))
            .description(desc)
            .cancel_label(lang.text("common.cancel"))
            .confirm_label(
                lang.text("widget.x_feed.confirm_delete_action"),
                ButtonTone::Danger,
            )
            .mount_with(
                &mut ctx,
                move || {
                    act_confirm
                        .borrow_mut()
                        .push(DialogAction::ConfirmRemove(x_user_id));
                },
                || {},
                None,
            );
        self.confirm_modal = Some(handle);
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        selections: Option<&SelectionData>,
        selections_rev: u64,
        hints: &AHashMap<u64, SmolStr>,
        entitlement_and_quota: (Option<&EntitlementSnapshot>, Option<u32>),
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        if let Some(cm) = self.confirm_modal
            && !window.is_alive(cm.panel())
        {
            self.confirm_modal = None;
        }
        let locale = lang.current();
        let stage_rect = window.node_screen_rect(self.list_stage);
        let viewport_h = stage_rect.size.height.0.max(200.0);

        let data_changed = self.last_selections_rev != selections_rev;
        let locale_changed = self.last_locale != locale;
        let viewport_resized = (viewport_h - self.last_viewport_h).abs() > 0.5;
        let mutating_changed = self.last_mutating != self.mutating;

        if data_changed || locale_changed {
            self.chrome_dirty = true;
            self.models_dirty = true;
            self.viewport_dirty = true;
        }
        if viewport_resized || mutating_changed {
            self.viewport_dirty = true;
        }
        if !self.chrome_dirty && !self.models_dirty && !self.viewport_dirty {
            return;
        }

        let (entitlements, session_quota) = entitlement_and_quota;
        let (limit, is_entitled) = resolve_quota_and_entitlement(entitlements, session_quota);
        let active_count = selections.map_or(0, SelectionData::active_count);
        let paused_count = selections.map_or(0, SelectionData::paused_count);
        let quota_full = limit > 0 && active_count >= limit as usize;
        let swaps_used = selections.map_or(0, SelectionData::swaps_used_30d);
        let swaps_limit = selections.map_or_else(
            || limit.saturating_mul(3),
            |s| s.effective_swaps_limit(limit),
        );
        let swaps_exhausted = selections.is_some_and(|s| s.swaps_exhausted(limit));

        if self.chrome_dirty {
            let quota_lbl = t!(
                lang.translate(),
                "widget.x_feed.monitored_accounts",
                current = active_count,
                limit = limit
            );
            let q_tone = if !is_entitled || quota_full || paused_count > 0 {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            self.quota_badge
                .set_content(window, quota_lbl, q_tone, theme);
            let swaps_lbl = t!(
                lang.translate(),
                "widget.x_feed.swaps_quota",
                used = swaps_used,
                limit = swaps_limit
            );
            let swaps_tone = if swaps_limit > 0 && swaps_used >= swaps_limit {
                BadgeTone::Danger
            } else if swaps_limit > 0 && swaps_limit.saturating_sub(swaps_used) <= 1 {
                BadgeTone::Warning
            } else {
                BadgeTone::Neutral
            };
            self.swaps_badge
                .set_content(window, swaps_lbl, swaps_tone, theme);
            let frac = if limit == 0 {
                0.0
            } else {
                clamp_f32(active_count as f32 / limit as f32, 0.0, 1.0)
            };
            let _ = self.quota_bar.set_value(window, frac);
            let _ = self
                .refresh_btn
                .set_loading(window, self.loading_selections, theme);

            if paused_count > 0 {
                let _ = window.set_layout_style(
                    self.paused_banner_slot,
                    col_g(theme.spacing.xs.0).width_percent(1.0),
                );
                let msg = t!(
                    lang.translate(),
                    "widget.x_feed.paused_accounts_banner",
                    count = paused_count
                );
                self.paused_banner
                    .set_content(window, AlertTone::Warning, msg, None, theme);
                let _ = self
                    .paused_view_plans_btn
                    .set_label(window, lang.text("widget.x_feed.view_plans"));
            } else {
                let _ = window.set_layout_style(self.paused_banner_slot, ls().display_none());
            }

            self.sync_banner(
                window,
                is_entitled,
                quota_full,
                (swaps_exhausted, swaps_used, swaps_limit),
                lang,
                theme,
            );

            let input_locked = !is_entitled;
            let _ = self.search_input.set_disabled(window, input_locked, theme);
            let _ = self.search_input.set_loading(window, false, theme);
            let _ = self.search_input.set_invalid(
                window,
                self.page == DialogPage::Add
                    && matches!(self.error, Some(DialogError::InvalidHandleOrUrl)),
                theme,
            );
            let _ = self
                .resolve_btn
                .set_disabled(window, !is_entitled || self.resolving, theme);
            let _ = self.resolve_btn.set_loading(window, self.resolving, theme);
            if locale_changed {
                let ph = match self.page {
                    DialogPage::Monitored => lang.text("widget.x_feed.filter_placeholder"),
                    DialogPage::Add => lang.text("widget.x_feed.resolve_placeholder"),
                };
                self.search_input.set_placeholder(window, ph, theme);
                let _ = self
                    .resolve_btn
                    .set_label(window, lang.text("widget.x_feed.resolve_action"));
                let _ = self
                    .view_plans_btn
                    .set_label(window, lang.text("widget.x_feed.view_plans"));
                let _ = self.close_btn.set_label(window, lang.text("common.close"));
            }
            self.chrome_dirty = false;
        }

        let rebuilt_models = self.models_dirty;
        if self.models_dirty {
            self.rebuild_row_models(selections, hints, quota_full, swaps_exhausted);
            self.models_rev = self.models_rev.wrapping_add(1).max(1);
            self.models_dirty = false;
            self.viewport_dirty = true;
        }

        if self.viewport_dirty {
            let n_rows = self.row_models.len();
            self.total_rows_len.set(n_rows);

            let total_h = n_rows as f32 * DIALOG_ROW_HEIGHT_PX;
            let max_scroll = (total_h - viewport_h).max(0.0);
            let scroll_y = clamp_f32(self.scroll_y.get(), 0.0, max_scroll);
            self.scroll_y.set(scroll_y);

            let first = (scroll_y / DIALOG_ROW_HEIGHT_PX).floor() as usize;
            let vis_count = ((viewport_h / DIALOG_ROW_HEIGHT_PX).ceil() as usize + 2)
                .min(DIALOG_POOL_CAPACITY)
                .min(n_rows.saturating_sub(first));
            let range: Range<usize> = first..(first + vis_count);
            let frac_y = (scroll_y - (first as f32 * DIALOG_ROW_HEIGHT_PX)).max(0.0);

            let need_rebind =
                rebuilt_models || range != self.last_range || mutating_changed || locale_changed;

            self.last_range = range.clone();
            self.last_frac = frac_y;
            self.last_viewport_h = viewport_h;

            if need_rebind {
                {
                    let mut tgt = self.row_action_target.borrow_mut();
                    for item in tgt.iter_mut() {
                        *item = None;
                    }
                    for (slot_idx, row_idx) in range.enumerate() {
                        let model = &self.row_models[row_idx];
                        tgt[slot_idx] = Some(model.clone());
                        self.slots[slot_idx].bind(
                            window,
                            model,
                            media_cache,
                            (self.models_rev, self.mutating),
                            lang,
                            theme,
                        );
                    }
                }
                for idx in vis_count..self.slots.len() {
                    self.slots[idx].hide(window);
                }
            }

            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, -frac_y);
            self.scrollbar.sync(window, viewport_h, total_h, scroll_y);

            if n_rows == 0 {
                let empty_txt = match self.page {
                    DialogPage::Monitored => {
                        if self.loading_selections {
                            lang.text("widget.x_feed.loading_accounts")
                        } else if !self.monitored_filter.trim().is_empty() {
                            lang.text("common.no_matches")
                        } else {
                            lang.text("widget.x_feed.empty_accounts")
                        }
                    }
                    DialogPage::Add => {
                        if self.resolving {
                            lang.text("widget.x_feed.resolving_handle")
                        } else if self.error.is_none() {
                            lang.text("widget.x_feed.resolve_hint")
                        } else {
                            SmolStr::new_static("")
                        }
                    }
                };
                if empty_txt.is_empty() {
                    let _ = window.set_layout_style(self.empty_label, ls().display_none());
                } else {
                    let _ = window.set_layout_style(
                        self.empty_label,
                        ls().absolute()
                            .inset_all(px(0.0))
                            .padding(LogicalEdges::all(theme.spacing.lg)),
                    );
                    let _ = window.set_text(self.empty_label, empty_txt);
                }
            } else {
                let _ = window.set_layout_style(self.empty_label, ls().display_none());
            }
            self.viewport_dirty = false;
        }

        self.last_selections_rev = selections_rev;
        self.last_locale = locale;
        self.last_mutating = self.mutating;
    }

    pub fn visible_range(&self) -> Range<usize> {
        if self.last_range.start == usize::MAX {
            0..0
        } else {
            self.last_range.clone()
        }
    }

    pub fn visible_avatar_urls(&self, overscan: usize) -> Vec<SmolStr> {
        let range = self.visible_range();
        let start = range.start.saturating_sub(overscan);
        let end = range
            .end
            .saturating_add(overscan)
            .min(self.row_models.len());
        let mut urls = Vec::with_capacity(end.saturating_sub(start));
        for model in &self.row_models[start..end] {
            let maybe = match model {
                DialogRowModel::Monitored { avatar_url, .. } => avatar_url.as_deref(),
                DialogRowModel::ResolvedProfile { item, .. } => {
                    (!item.avatar_url.is_empty()).then_some(item.avatar_url.as_str())
                }
            };
            if let Some(url) = maybe {
                urls.push(SmolStr::new(url));
            }
        }
        urls
    }

    pub fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        entry: &MediaEntry,
        theme: &Theme,
    ) -> bool {
        let mut any = false;
        for slot in &mut self.slots {
            if slot.swap_media_url(window, url, entry, theme) {
                any = true;
            }
        }
        any
    }

    pub fn drain_actions(&self) -> Vec<DialogAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }

    pub fn close(self, window: &mut Window) {
        if let Some(cm) = self.confirm_modal {
            let _ = cm.dismiss(window);
        }
        let _ = self.modal.dismiss(window);
        if let Some(prev) = self.prev_focus
            && window.is_alive(prev)
        {
            window.focus_node(prev, true);
        }
    }

    pub fn restore_focus(&self, window: &mut Window) {
        if let Some(prev) = self.prev_focus
            && window.is_alive(prev)
        {
            window.focus_node(prev, true);
        }
    }

    fn sync_banner(
        &mut self,
        window: &mut Window,
        is_entitled: bool,
        quota_full: bool,
        swaps: (bool, u32, u32),
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (swaps_exhausted, swaps_used, swaps_limit) = swaps;
        let mut show_cta = false;
        let banner_spec: Option<(AlertTone, SmolStr, Option<SmolStr>)> = if let Some(err) =
            &self.error
        {
            show_cta = matches!(
                err,
                DialogError::QuotaFull { .. }
                    | DialogError::SwapsExceeded { .. }
                    | DialogError::Service(kytrix_model::error::KytrixError::EntitlementRequired)
            );
            Some((AlertTone::Danger, err.localized_message(lang), err.detail()))
        } else if !is_entitled {
            show_cta = true;
            Some((
                AlertTone::Warning,
                lang.text("widget.x_feed.entitlement_required"),
                None,
            ))
        } else if self.page == DialogPage::Add && quota_full {
            show_cta = true;
            Some((
                AlertTone::Warning,
                lang.text("widget.x_feed.quota_exceeded"),
                None,
            ))
        } else if self.page == DialogPage::Add && swaps_exhausted {
            show_cta = true;
            Some((
                AlertTone::Warning,
                t!(
                    lang.translate(),
                    "widget.x_feed.swaps_exceeded",
                    used = swaps_used,
                    limit = swaps_limit
                ),
                None,
            ))
        } else if let Some(notice) = &self.notice {
            match notice {
                DialogNotice::Added => Some((
                    AlertTone::Success,
                    lang.text("widget.x_feed.add_success"),
                    None,
                )),
                DialogNotice::Error(err) => {
                    show_cta = matches!(
                        err,
                        DialogError::QuotaFull { .. }
                            | DialogError::SwapsExceeded { .. }
                            | DialogError::Service(
                                kytrix_model::error::KytrixError::EntitlementRequired
                            )
                    );
                    Some((AlertTone::Danger, err.localized_message(lang), err.detail()))
                }
            }
        } else {
            None
        };

        if let Some((tone, msg, detail)) = banner_spec {
            let _ = window.set_layout_style(
                self.alert_wrap,
                col_g(theme.spacing.xs.0).width_percent(1.0),
            );
            self.alert_banner
                .set_content(window, tone, msg, detail, theme);
            let cta_lay = if show_cta {
                ls().flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(self.view_plans_slot, cta_lay);
        } else {
            let _ = window.set_layout_style(self.alert_wrap, ls().display_none());
            let _ = window.set_layout_style(self.view_plans_slot, ls().display_none());
        }
    }

    fn rebuild_row_models(
        &mut self,
        selections: Option<&SelectionData>,
        hints: &AHashMap<u64, SmolStr>,
        quota_full: bool,
        swaps_exhausted: bool,
    ) {
        self.row_models.clear();
        let sel_slice = selections.map(SelectionData::selections).unwrap_or(&[]);
        match self.page {
            DialogPage::Monitored => {
                let needle_lower = self.monitored_filter.trim().to_lowercase();
                for sel in sel_slice {
                    if !needle_lower.is_empty()
                        && !selection_matches_lower_needle(sel, hints, needle_lower.as_str())
                    {
                        continue;
                    }
                    let uname: SmolStr = selection_username(sel, hints).unwrap_or("").into();
                    let dname: SmolStr = sel
                        .profile
                        .as_ref()
                        .map(|p| p.display_name.clone())
                        .unwrap_or_default();
                    let avatar_url = sel
                        .profile
                        .as_ref()
                        .filter(|p| !p.avatar_url.is_empty())
                        .map(|p| p.avatar_url.clone());
                    let verified = sel.profile.as_ref().is_some_and(|p| p.verified);
                    let description: SmolStr = sel
                        .profile
                        .as_ref()
                        .map(|p| p.description.clone())
                        .unwrap_or_default();
                    let stats_counts = sel
                        .profile
                        .as_ref()
                        .map(|p| (p.followers_count, p.following_count));
                    self.row_models.push(DialogRowModel::Monitored {
                        x_user_id: sel.x_user_id,
                        display_name: dname,
                        username: uname,
                        avatar_url,
                        verified,
                        status: sel.status,
                        description,
                        stats_counts,
                    });
                }
                self.row_models.sort_by_key(|row| match row {
                    DialogRowModel::Monitored { status, .. } => match status {
                        XSelectionStatus::Active => 0u8,
                        XSelectionStatus::PausedByQuota => 1u8,
                    },
                    DialogRowModel::ResolvedProfile { .. } => 2u8,
                });
            }
            DialogPage::Add => {
                if let Some(item) = &self.resolved_profile {
                    let already_monitored =
                        selections.is_some_and(|s| s.contains_user_id(item.x_user_id));
                    self.row_models.push(DialogRowModel::ResolvedProfile {
                        item: item.clone(),
                        already_monitored,
                        quota_full,
                        swaps_exhausted,
                    });
                }
            }
        }
    }
}

fn resolve_quota_and_entitlement(
    entitlements: Option<&EntitlementSnapshot>,
    session_quota: Option<u32>,
) -> (u32, bool) {
    match entitlements {
        Some(snap) => {
            let limit = session_quota.unwrap_or(snap.quota);
            (limit, snap.quota > 0)
        }
        None => (
            session_quota.unwrap_or(0),
            session_quota.is_none_or(|q| q > 0),
        ),
    }
}

fn initials_of(name: &str) -> SmolStr {
    let mut out = String::with_capacity(4);
    if let Some(c1) = name.trim().chars().next() {
        for uc in c1.to_uppercase() {
            out.push(uc);
        }
    }
    if let Some(c2) = name
        .split_whitespace()
        .nth(1)
        .and_then(|w| w.chars().next())
    {
        for uc in c2.to_uppercase() {
            out.push(uc);
        }
    }
    if out.is_empty() {
        SmolStr::new_static("X")
    } else {
        out.into()
    }
}
