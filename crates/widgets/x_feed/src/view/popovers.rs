use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use data_core::download::LocalTranslationStatus;
use i18n::{locale::Locale, t};
use kytrix_model::domains::XSelectionStatus;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        feedback::{Badge, BadgeHandle, BadgeTone},
        input::{TextInput, TextInputHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{PersistentHoverCardHandle, Popover, PopoverHandle},
        select::{MultiCombobox, MultiComboboxHandle, SelectOption},
        toggle::{
            CheckState, Checkbox, CheckboxHandle, RadioGroup, RadioGroupHandle, RadioOption,
            Switch, SwitchHandle,
        },
    },
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    clock::format_count,
    config::{
        AccountScope, AlertScope, ContentFilterMask, FeedLayoutMode, MediaDisplayMode,
        TimeDisplayMode, XFeedConfig,
    },
    engine::{AuthorProfile, SelectionData, selection_username},
    media::{MediaCache, MediaEntry},
    view::{
        counters::{
            self, box_bg, col_g, ls, mount_box_plain, mount_ellipsis, mount_icon, mount_text_plain,
            row_c, row_w, set_pointer_transparent,
        },
        slot_pool::author_label,
    },
};

const HOVER_PLACEHOLDER_ID: ResourceId = ResourceId { 0: 0xFEFF_FFFD };
const MAX_VISIBLE_ACCOUNT_CHIPS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HoverCardRenderSig {
    user_id: u64,
    revision: u64,
    is_fallback: bool,
    is_vip: bool,
    is_muted: bool,
    selection_status: Option<XSelectionStatus>,
    anchor_x: i32,
    anchor_y: i32,
    locale: Locale,
    avatar_rid: Option<ResourceId>,
}

fn hover_placeholder_image() -> ImageContent {
    static IMG: std::sync::OnceLock<Arc<DecodedImage>> = std::sync::OnceLock::new();
    let img = Arc::clone(IMG.get_or_init(|| {
        Arc::new(DecodedImage {
            width: 1,
            height: 1,
            pixels: Bytes::from_static(&[0, 0, 0, 0]),
        })
    }));
    ImageContent::new(HOVER_PLACEHOLDER_ID, img).with_fit(ImageFit::Cover)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PopoverAction {
    SetAccountScope(AccountScope),
    ToggleContentMask(ContentFilterMask),
    ToggleMatchHighlightOnly,
    AddHighlightKeyword(SmolStr),
    RemoveHighlightKeyword(SmolStr),
    AddDiscardKeyword(SmolStr),
    RemoveDiscardKeyword(SmolStr),
    RemoveVipAccount(u64),
    RemoveMutedAccount(u64),
    ResetFilters,
    SetLayoutMode(FeedLayoutMode),
    SetMediaDisplay(MediaDisplayMode),
    SetTimeDisplay(TimeDisplayMode),
    ToggleAutoTranslate,
    ToggleSoundEnabled,
    ToggleToastEnabled,
    SetAlertScope(AlertScope),
    HoverToggleVip(u64),
    HoverToggleMute(u64),
    HoverFilterAuthor(u64),
    HoverCardLeave,
    ContextOpenX(u64),
    ContextCopyText(u64),
    ContextCopyLink(u64),
    ContextCopyHandle(u64),
    ContextTranslate(u64),
    ContextFilterAuthor(u64),
    ContextToggleVip(u64),
    ContextToggleMute(u64),
}

pub struct HoverCardTarget<'a> {
    pub profile: &'a AuthorProfile,
    pub is_vip: bool,
    pub is_muted: bool,
    pub selection_status: Option<XSelectionStatus>,
    pub anchor_point: Option<LogicalPoint>,
}

pub struct AuthorHoverCard {
    handle: PersistentHoverCardHandle,
    avatar_img: NodeId,
    avatar_initials: NodeId,
    name_node: NodeId,
    verified_slot: NodeId,
    protected_slot: NodeId,
    vip_badge_slot: NodeId,
    status_badge_slot: NodeId,
    status_badge: BadgeHandle,
    handle_node: NodeId,
    bio_node: NodeId,
    stats_node: NodeId,
    vip_btn: ButtonHandle,
    mute_btn: ButtonHandle,
    filter_btn: ButtonHandle,
    current_user_id: Rc<Cell<Option<u64>>>,
    last_anchor_point: Option<LogicalPoint>,
    last_render_sig: Option<HoverCardRenderSig>,
    current_avatar_url: Option<SmolStr>,
    current_avatar_ready: Option<ResourceId>,
}

impl AuthorHoverCard {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<PopoverAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let rad = ctx.theme.radius;
        let current_user_id: Rc<Cell<Option<u64>>> = Rc::new(Cell::new(None));

        let mut avatar_img = None;
        let mut avatar_initials = None;
        let mut name_node = None;
        let mut verified_slot = None;
        let mut protected_slot = None;
        let mut vip_badge_slot = None;
        let mut status_badge_slot = None;
        let mut status_badge = None;
        let mut handle_node = None;
        let mut bio_node = None;
        let mut stats_node = None;
        let mut vip_btn_opt = None;
        let mut mute_btn_opt = None;
        let mut filter_btn_opt = None;

        let handle = Popover::new()
            .width(px(280.0))
            .side(PopupSide::Right)
            .trap_focus(false)
            .animate_enter(true)
            .a11y_label(lang.text("widget.x_feed.account_id"))
            .mount_persistent(ctx, |cx, panel| {
                let top_row = mount_box_plain(cx, panel, row_c(sp.sm.0).width_percent(1.0));
                let av_wrap = box_bg(
                    cx,
                    top_row,
                    ls().size(px(40.0), px(40.0))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_center()
                        .overflow_hidden(),
                    p.control,
                    rad.pill,
                );
                let initials = mount_text_plain(cx, av_wrap, "X", TextRole::Meta, p.text_secondary);
                set_pointer_transparent(cx, initials);
                avatar_initials = Some(initials);
                let av_img = cx.mount_image(
                    av_wrap,
                    hover_placeholder_image(),
                    ls().absolute().inset_all(px(0.0)),
                    rad.pill,
                );
                let _ = cx.window.set_visual_style(
                    av_img,
                    VisualStyle::default()
                        .with_radius(rad.pill)
                        .with_opacity(0.0),
                );
                avatar_img = Some(av_img);

                let id_col =
                    mount_box_plain(cx, top_row, col_g(2.0).flex_grow(1.0).min_width(px(0.0)));
                let name_line = mount_box_plain(
                    cx,
                    id_col,
                    row_c(sp.xs.0).width_percent(1.0).overflow_hidden(),
                );
                let mut n_style = cx.theme.text_style(TextRole::ControlLabel, p.text_primary);
                n_style.font_weight = 600;
                n_style.wrap = TextWrap::NoWrap;
                n_style.overflow = TextOverflow::Ellipsis;
                n_style.max_lines = Some(1);
                name_node = Some(cx.mount_text_styled(
                    name_line,
                    "",
                    n_style,
                    ls().flex_shrink(1.0).min_width(px(0.0)),
                ));
                let ver_slot = mount_box_plain(cx, name_line, ls().flex_shrink(0.0).display_none());
                mount_icon(
                    cx,
                    ver_slot,
                    IconName::CheckCircle,
                    IconSize::Xs.px().0,
                    p.accent,
                );
                verified_slot = Some(ver_slot);
                let prot_slot =
                    mount_box_plain(cx, name_line, ls().flex_shrink(0.0).display_none());
                mount_icon(
                    cx,
                    prot_slot,
                    IconName::Lock,
                    IconSize::Xs.px().0,
                    p.text_muted,
                );
                protected_slot = Some(prot_slot);
                let vip_slot = mount_box_plain(cx, name_line, ls().flex_shrink(0.0).display_none());
                Badge::new(lang.text("widget.x_feed.vip_badge"))
                    .tone(BadgeTone::Warning)
                    .mount(cx, vip_slot);
                vip_badge_slot = Some(vip_slot);
                let st_slot = mount_box_plain(cx, name_line, ls().flex_shrink(0.0).display_none());
                let st_badge = Badge::new("").tone(BadgeTone::Neutral).mount(cx, st_slot);
                status_badge_slot = Some(st_slot);
                status_badge = Some(st_badge);

                handle_node = Some(mount_ellipsis(
                    cx,
                    id_col,
                    SmolStr::new_static(""),
                    TextRole::Meta,
                    p.text_secondary,
                ));

                let mut b_style = cx.theme.text_style(TextRole::Meta, p.text_secondary);
                b_style.wrap = TextWrap::Word;
                b_style.max_lines = Some(3);
                b_style.overflow = TextOverflow::Ellipsis;
                bio_node = Some(cx.mount_text_styled(panel, "", b_style, ls().width_percent(1.0)));
                stats_node = Some(cx.mount_text(
                    panel,
                    "",
                    TextRole::Meta,
                    p.text_muted,
                    ls().width_percent(1.0),
                ));

                Separator::horizontal().mount(cx, panel);

                let btn_row = mount_box_plain(cx, panel, row_w(sp.xs.0).width_percent(1.0));
                let uid_vip = Rc::clone(&current_user_id);
                let act_vip = Rc::clone(&actions);
                vip_btn_opt = Some(
                    Button::new(lang.text("widget.x_feed.ctx_mark_vip"))
                        .size(ControlSize::Xs)
                        .tone(ButtonTone::Default)
                        .leading_icon(IconName::Star)
                        .mount_with(cx, btn_row, move || {
                            if let Some(uid) = uid_vip.get() {
                                act_vip
                                    .borrow_mut()
                                    .push(PopoverAction::HoverToggleVip(uid));
                            }
                        }),
                );

                let uid_mute = Rc::clone(&current_user_id);
                let act_mute = Rc::clone(&actions);
                mute_btn_opt = Some(
                    Button::new(lang.text("widget.x_feed.ctx_mute_author"))
                        .size(ControlSize::Xs)
                        .tone(ButtonTone::Default)
                        .leading_icon(IconName::EyeOff)
                        .mount_with(cx, btn_row, move || {
                            if let Some(uid) = uid_mute.get() {
                                act_mute
                                    .borrow_mut()
                                    .push(PopoverAction::HoverToggleMute(uid));
                            }
                        }),
                );

                let uid_filt = Rc::clone(&current_user_id);
                let act_filt = Rc::clone(&actions);
                filter_btn_opt = Some(
                    Button::new(lang.text("widget.x_feed.ctx_filter_author"))
                        .size(ControlSize::Xs)
                        .tone(ButtonTone::Ghost)
                        .leading_icon(IconName::Filter)
                        .mount_with(cx, btn_row, move || {
                            if let Some(uid) = uid_filt.get() {
                                act_filt
                                    .borrow_mut()
                                    .push(PopoverAction::HoverFilterAuthor(uid));
                            }
                        }),
                );
            });

        let act_leave = Rc::clone(&actions);
        ctx.window
            .on_event(handle.root(), EventPhase::Target, move |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerLeave) {
                    act_leave.borrow_mut().push(PopoverAction::HoverCardLeave);
                }
                Propagation::Continue
            });

        let _ = ctx
            .window
            .set_layout_style(handle.root(), hover_panel_layout(&ctx.theme, false));

        Self {
            handle,
            avatar_img: avatar_img.expect("hover avatar img"),
            avatar_initials: avatar_initials.expect("hover avatar initials"),
            name_node: name_node.expect("hover name"),
            verified_slot: verified_slot.expect("hover verified"),
            protected_slot: protected_slot.expect("hover protected"),
            vip_badge_slot: vip_badge_slot.expect("hover vip badge"),
            status_badge_slot: status_badge_slot.expect("hover status slot"),
            status_badge: status_badge.expect("hover status badge"),
            handle_node: handle_node.expect("hover handle"),
            bio_node: bio_node.expect("hover bio"),
            stats_node: stats_node.expect("hover stats"),
            vip_btn: vip_btn_opt.expect("hover vip button"),
            mute_btn: mute_btn_opt.expect("hover mute button"),
            filter_btn: filter_btn_opt.expect("hover filter button"),
            current_user_id,
            last_anchor_point: None,
            last_render_sig: None,
            current_avatar_url: None,
            current_avatar_ready: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.handle.root()
    }

    pub fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub fn current_user_id(&self) -> Option<u64> {
        self.current_user_id.get()
    }

    pub fn matches_pointer_target(&self, x_user_id: u64, anchor: LogicalPoint) -> bool {
        self.handle.is_visible()
            && self.last_render_sig.is_some_and(|sig| {
                sig.user_id == x_user_id
                    && sig.anchor_x == anchor.x.0.round() as i32
                    && sig.anchor_y == anchor.y.0.round() as i32
            })
    }

    pub fn show_for_author(
        &mut self,
        window: &mut Window,
        target: HoverCardTarget<'_>,
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let HoverCardTarget {
            profile,
            is_vip,
            is_muted,
            selection_status,
            anchor_point,
        } = target;
        let anchor_point = anchor_point.or(self.last_anchor_point).unwrap_or_default();
        let av_url = (!profile.avatar_url.is_empty()).then(|| profile.avatar_url.clone());
        let av_ready = av_url
            .as_deref()
            .and_then(|u| media_cache.get(u))
            .and_then(|e| match e {
                MediaEntry::Ready { resource_id, image } => Some((*resource_id, Arc::clone(image))),
                _ => None,
            });
        let next_rid = av_ready.as_ref().map(|(r, _)| *r);
        let sig = HoverCardRenderSig {
            user_id: profile.x_user_id,
            revision: profile.revision,
            is_fallback: profile.is_fallback,
            is_vip,
            is_muted,
            selection_status,
            anchor_x: anchor_point.x.0.round() as i32,
            anchor_y: anchor_point.y.0.round() as i32,
            locale: lang.current(),
            avatar_rid: next_rid,
        };
        if self.handle.is_visible() && self.last_render_sig == Some(sig) {
            return;
        }
        self.last_anchor_point = Some(anchor_point);
        self.last_render_sig = Some(sig);
        self.current_user_id.set(Some(profile.x_user_id));

        let dname = author_label(profile);
        let _ = window.set_text(self.name_node, dname);
        let _ = window.set_text(self.avatar_initials, initials_of(dname));
        let _ = window.set_text(self.handle_node, format_smolstr!("@{}", profile.username));

        let _ = window.set_layout_style(
            self.verified_slot,
            if profile.verified {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_shrink(0.0).display_none()
            },
        );
        let _ = window.set_layout_style(
            self.protected_slot,
            if profile.protected {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_shrink(0.0).display_none()
            },
        );
        let _ = window.set_layout_style(
            self.vip_badge_slot,
            if is_vip {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_shrink(0.0).display_none()
            },
        );
        match selection_status {
            Some(XSelectionStatus::Active) => {
                let _ = window.set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0));
                self.status_badge.set_content(
                    window,
                    lang.text("widget.x_feed.active"),
                    BadgeTone::Success,
                    theme,
                );
            }
            Some(XSelectionStatus::PausedByQuota) => {
                let _ = window.set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0));
                self.status_badge.set_content(
                    window,
                    lang.text("widget.x_feed.paused_by_quota"),
                    BadgeTone::Warning,
                    theme,
                );
            }
            None => {
                let _ = window
                    .set_layout_style(self.status_badge_slot, ls().flex_shrink(0.0).display_none());
            }
        }

        let bio = if profile.description.trim().is_empty() {
            lang.text("widget.x_feed.bio_empty")
        } else {
            profile.description.clone()
        };
        let _ = window.set_text(self.bio_node, bio);

        let followers = format_count(profile.followers_count);
        let following = format_count(profile.following_count);
        let stats = if profile.followers_count == 1 {
            t!(
                lang.translate(),
                "widget.x_feed.followers_following_one_follower",
                followers = followers,
                following = following
            )
        } else {
            t!(
                lang.translate(),
                "widget.x_feed.followers_following",
                followers = followers,
                following = following
            )
        };
        let _ = window.set_text(self.stats_node, stats);

        let vip_lbl = if is_vip {
            lang.text("widget.x_feed.ctx_unmark_vip")
        } else {
            lang.text("widget.x_feed.ctx_mark_vip")
        };
        let _ = self.vip_btn.set_label(window, vip_lbl);
        let _ = self.vip_btn.set_active(window, is_vip, theme);

        let mute_lbl = if is_muted {
            lang.text("widget.x_feed.ctx_unmute_author")
        } else {
            lang.text("widget.x_feed.ctx_mute_author")
        };
        let _ = self.mute_btn.set_label(window, mute_lbl);
        let _ = self.mute_btn.set_active(window, is_muted, theme);
        let _ = self
            .filter_btn
            .set_label(window, lang.text("widget.x_feed.ctx_filter_author"));

        if self.current_avatar_url != av_url || self.current_avatar_ready != next_rid {
            self.current_avatar_url = av_url;
            self.current_avatar_ready = next_rid;
            if let Some((rid, img)) = av_ready {
                window.set_image(
                    self.avatar_img,
                    ImageContent::new(rid, img).with_fit(ImageFit::Cover),
                );
                let _ = window.set_visual_style(
                    self.avatar_img,
                    VisualStyle::default()
                        .with_radius(theme.radius.pill)
                        .with_opacity(1.0),
                );
            } else {
                window.set_image(self.avatar_img, hover_placeholder_image());
                let _ = window.set_visual_style(
                    self.avatar_img,
                    VisualStyle::default()
                        .with_radius(theme.radius.pill)
                        .with_opacity(0.0),
                );
            }
        }

        if !self.handle.is_visible() {
            let _ = window.set_layout_style(self.handle.root(), hover_panel_layout(theme, true));
            window.set_pointer_transparent(self.handle.root(), false);
        }
        self.handle.show_at_point(
            window,
            anchor_point,
            Some(LogicalSize::new(px(280.0), px(160.0))),
            theme,
        );
        counters::bump_hover_card_update();
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.current_user_id.set(None);
        self.last_anchor_point = None;
        self.last_render_sig = None;
        self.handle.hide(window, theme);
        window.set_pointer_transparent(self.handle.root(), true);
        let _ = window.set_layout_style(self.handle.root(), hover_panel_layout(theme, false));
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.current_user_id.set(None);
        self.last_anchor_point = None;
        self.last_render_sig = None;
        self.handle.unmount(window);
    }

    pub fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        entry: &MediaEntry,
        theme: &Theme,
    ) -> bool {
        if !self.handle.is_visible() || self.current_avatar_url.as_deref() != Some(url) {
            return false;
        }
        if let MediaEntry::Ready { resource_id, image } = entry
            && self.current_avatar_ready != Some(*resource_id)
        {
            self.current_avatar_ready = Some(*resource_id);
            if let Some(sig) = self.last_render_sig.as_mut() {
                sig.avatar_rid = Some(*resource_id);
            }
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

pub struct FilterPopoverState {
    pub handle: PopoverHandle,
    scope_seg: SegmentedControlHandle,
    combo: MultiComboboxHandle,
    reposts_cb: CheckboxHandle,
    quotes_cb: CheckboxHandle,
    media_only_cb: CheckboxHandle,
    vip_only_cb: CheckboxHandle,
    match_hl_sw: SwitchHandle,
    hl_input: TextInputHandle,
    dis_input: TextInputHandle,
    highlight_chips_wrap: NodeId,
    discard_chips_wrap: NodeId,
}

impl FilterPopoverState {
    pub fn sync(&mut self, window: &mut Window, config: &XFeedConfig, theme: &Theme) {
        let seg_idx = usize::from(matches!(config.account_scope, AccountScope::Selected(_)));
        let _ = self.scope_seg.set_selected(window, seg_idx, theme);
        let _ = self.reposts_cb.set_state(
            window,
            check_state(config.content_mask.contains(ContentFilterMask::REPOSTS)),
            theme,
        );
        let _ = self.quotes_cb.set_state(
            window,
            check_state(config.content_mask.contains(ContentFilterMask::QUOTES)),
            theme,
        );
        let _ = self.media_only_cb.set_state(
            window,
            check_state(config.content_mask.contains(ContentFilterMask::MEDIA_ONLY)),
            theme,
        );
        let _ = self.vip_only_cb.set_state(
            window,
            check_state(config.content_mask.contains(ContentFilterMask::VIP_ONLY)),
            theme,
        );
        let _ = self
            .match_hl_sw
            .set_checked(window, config.match_highlight_only, theme);
    }

    pub const fn panel(&self) -> NodeId {
        self.handle.panel()
    }

    pub fn dismiss(&self, window: &mut Window) -> bool {
        self.handle.dismiss(window)
    }

    pub const fn combo(&self) -> &MultiComboboxHandle {
        &self.combo
    }

    pub fn clear_highlight_input(&mut self, window: &mut Window) {
        self.hl_input.set_value(window, "", false);
    }

    pub fn clear_discard_input(&mut self, window: &mut Window) {
        self.dis_input.set_value(window, "", false);
    }

    pub const fn highlight_chips_wrap(&self) -> NodeId {
        self.highlight_chips_wrap
    }

    pub const fn discard_chips_wrap(&self) -> NodeId {
        self.discard_chips_wrap
    }
}

pub struct ViewPopoverState {
    pub handle: PopoverHandle,
    layout_seg: SegmentedControlHandle,
    media_seg: SegmentedControlHandle,
    time_seg: SegmentedControlHandle,
    auto_tr_sw: SwitchHandle,
    sound_sw: SwitchHandle,
    toast_sw: SwitchHandle,
    alert_scope_rg: RadioGroupHandle,
}

impl ViewPopoverState {
    pub fn sync(&mut self, window: &mut Window, config: &XFeedConfig, theme: &Theme) {
        let lay_idx = match config.layout_mode {
            FeedLayoutMode::Card => 0,
            FeedLayoutMode::CompactWire => 1,
        };
        let _ = self.layout_seg.set_selected(window, lay_idx, theme);

        let med_idx = match config.media_display {
            MediaDisplayMode::Show => 0,
            MediaDisplayMode::Collapsed => 1,
        };
        let _ = self.media_seg.set_selected(window, med_idx, theme);

        let tm_idx = match config.time_display {
            TimeDisplayMode::Relative => 0,
            TimeDisplayMode::Absolute => 1,
        };
        let _ = self.time_seg.set_selected(window, tm_idx, theme);

        let _ = self
            .auto_tr_sw
            .set_checked(window, config.auto_translate, theme);
        let _ = self
            .sound_sw
            .set_checked(window, config.alerts.sound_enabled, theme);
        let _ = self
            .toast_sw
            .set_checked(window, config.alerts.toast_enabled, theme);
        let asc_idx = match config.alerts.scope {
            AlertScope::Off => Some(0),
            AlertScope::VipAndKeywordOnly => Some(1),
            AlertScope::AllMatched => Some(2),
        };
        let _ = self.alert_scope_rg.set_selected(window, asc_idx, theme);
    }

    pub const fn panel(&self) -> NodeId {
        self.handle.panel()
    }

    pub fn dismiss(&self, window: &mut Window) -> bool {
        self.handle.dismiss(window)
    }
}

pub struct FilterPopoverArgs<'a> {
    pub anchor: NodeId,
    pub config: &'a XFeedConfig,
    pub selections: Option<&'a SelectionData>,
    pub hints: &'a AHashMap<u64, SmolStr>,
    pub lang: &'a LanguageState,
    pub actions: Rc<RefCell<Vec<PopoverAction>>>,
}

pub fn open_filter_popover(
    ctx: &mut UiContext<'_>,
    args: FilterPopoverArgs<'_>,
    on_dismiss: impl FnMut() + 'static,
) -> FilterPopoverState {
    let FilterPopoverArgs {
        anchor,
        config,
        selections,
        hints,
        lang,
        actions,
    } = args;
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let mut cb_dismiss = on_dismiss;

    let mut scope_seg_opt = None;
    let mut combo_opt = None;
    let mut reposts_opt = None;
    let mut quotes_opt = None;
    let mut media_only_opt = None;
    let mut vip_only_opt = None;
    let mut match_hl_opt = None;
    let mut hl_wrap = None;
    let mut dis_wrap = None;
    let mut hl_input_opt = None;
    let mut dis_input_opt = None;
    let sel_slice = selections.map(SelectionData::selections).unwrap_or(&[]);

    let handle = Popover::new()
        .width(px(340.0))
        .max_height(px(520.0))
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .a11y_label(lang.text("widget.x_feed.filters"))
        .open_anchored(
            ctx,
            anchor,
            |cx, panel| {
                let scope_lbl = lang.text("widget.x_feed.accounts_scope");
                mount_text_plain(cx, panel, scope_lbl, TextRole::SectionTitle, p.text_primary);

                let sel_ids_initial: Vec<u64> = match &config.account_scope {
                    AccountScope::All => Vec::new(),
                    AccountScope::Selected(ids) => ids.clone(),
                };
                let sel_ids_set: AHashSet<u64> = sel_ids_initial.iter().copied().collect();
                let mut options = Vec::with_capacity(sel_slice.len());
                let mut selected_indices = Vec::new();
                for (idx, sel) in sel_slice.iter().enumerate() {
                    let base_label = match selection_username(sel, hints) {
                        Some(uname) if !uname.is_empty() => format_smolstr!("@{uname}"),
                        _ => format_smolstr!("ID {}", sel.x_user_id),
                    };
                    let label = if sel.status == XSelectionStatus::PausedByQuota {
                        format_smolstr!(
                            "{base_label} ({})",
                            lang.text("widget.x_feed.paused_by_quota")
                        )
                    } else {
                        base_label
                    };
                    options.push(SelectOption::new(
                        format_smolstr!("{}", sel.x_user_id),
                        label,
                    ));
                    if sel_ids_set.contains(&sel.x_user_id) {
                        selected_indices.push(idx);
                    }
                }
                let sel_user_ids: Vec<u64> = sel_slice.iter().map(|s| s.x_user_id).collect();
                let act_scope = Rc::clone(&actions);
                let scope_seg_idx =
                    usize::from(matches!(config.account_scope, AccountScope::Selected(_)));
                let act_seg = Rc::clone(&actions);
                let seg_sel_ids = sel_ids_initial;
                scope_seg_opt = Some(
                    SegmentedControl::new(
                        vec![
                            SegmentedOption::new("all", lang.text("widget.x_feed.all_accounts")),
                            SegmentedOption::new(
                                "selected",
                                lang.text("widget.x_feed.accounts_scope"),
                            ),
                        ],
                        scope_seg_idx,
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, panel, move |idx| {
                        let next = if idx == 0 {
                            AccountScope::All
                        } else {
                            AccountScope::Selected(seg_sel_ids.clone())
                        };
                        act_scope
                            .borrow_mut()
                            .push(PopoverAction::SetAccountScope(next));
                    }),
                );

                combo_opt = Some(
                    MultiCombobox::new(options, selected_indices)
                        .size(ControlSize::Xs)
                        .width(px(316.0))
                        .placeholder(lang.text("widget.x_feed.all_accounts"))
                        .search_placeholder(lang.text("widget.x_feed.filter_placeholder"))
                        .empty_label(lang.text("widget.x_feed.no_matching_accounts"))
                        .clearable(true)
                        .mount_with(cx, panel, move |indices| {
                            let chosen: Vec<u64> = indices
                                .iter()
                                .filter_map(|&i| sel_user_ids.get(i).copied())
                                .collect();
                            let next = if chosen.is_empty() {
                                AccountScope::All
                            } else {
                                AccountScope::Selected(chosen)
                            };
                            act_seg
                                .borrow_mut()
                                .push(PopoverAction::SetAccountScope(next));
                        }),
                );

                Separator::horizontal().mount(cx, panel);

                mount_text_plain(
                    cx,
                    panel,
                    lang.text("widget.x_feed.content_types"),
                    TextRole::SectionTitle,
                    p.text_primary,
                );
                let mask_grid = mount_box_plain(cx, panel, col_g(sp.xs.0).width_percent(1.0));
                let act_rp = Rc::clone(&actions);
                reposts_opt = Some(
                    Checkbox::new(
                        lang.text("widget.x_feed.show_reposts"),
                        check_state(config.content_mask.contains(ContentFilterMask::REPOSTS)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, mask_grid, move || {
                        act_rp
                            .borrow_mut()
                            .push(PopoverAction::ToggleContentMask(ContentFilterMask::REPOSTS));
                    }),
                );
                let act_qt = Rc::clone(&actions);
                quotes_opt = Some(
                    Checkbox::new(
                        lang.text("widget.x_feed.show_quotes"),
                        check_state(config.content_mask.contains(ContentFilterMask::QUOTES)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, mask_grid, move || {
                        act_qt
                            .borrow_mut()
                            .push(PopoverAction::ToggleContentMask(ContentFilterMask::QUOTES));
                    }),
                );
                let act_mo = Rc::clone(&actions);
                media_only_opt = Some(
                    Checkbox::new(
                        lang.text("widget.x_feed.media_only"),
                        check_state(config.content_mask.contains(ContentFilterMask::MEDIA_ONLY)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, mask_grid, move || {
                        act_mo.borrow_mut().push(PopoverAction::ToggleContentMask(
                            ContentFilterMask::MEDIA_ONLY,
                        ));
                    }),
                );
                let act_vo = Rc::clone(&actions);
                vip_only_opt = Some(
                    Checkbox::new(
                        lang.text("widget.x_feed.vip_only"),
                        check_state(config.content_mask.contains(ContentFilterMask::VIP_ONLY)),
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, mask_grid, move || {
                        act_vo.borrow_mut().push(PopoverAction::ToggleContentMask(
                            ContentFilterMask::VIP_ONLY,
                        ));
                    }),
                );

                let act_hl_only = Rc::clone(&actions);
                match_hl_opt = Some(
                    Switch::new(config.match_highlight_only)
                        .label(lang.text("widget.x_feed.match_highlight_only"))
                        .size(ControlSize::Xs)
                        .mount_with(cx, panel, move || {
                            act_hl_only
                                .borrow_mut()
                                .push(PopoverAction::ToggleMatchHighlightOnly);
                        }),
                );

                Separator::horizontal().mount(cx, panel);

                let (hl_w, hl_in) = mount_keyword_section(
                    cx,
                    panel,
                    KeywordSectionSpec {
                        title: lang.text("widget.x_feed.highlight_keywords"),
                        keywords: &config.highlight_keywords,
                        tone: BadgeTone::Warning,
                        is_highlight: true,
                    },
                    lang,
                    &actions,
                );
                hl_wrap = Some(hl_w);
                hl_input_opt = Some(hl_in);

                let (dis_w, dis_in) = mount_keyword_section(
                    cx,
                    panel,
                    KeywordSectionSpec {
                        title: lang.text("widget.x_feed.discard_keywords"),
                        keywords: &config.discard_keywords,
                        tone: BadgeTone::Danger,
                        is_highlight: false,
                    },
                    lang,
                    &actions,
                );
                dis_wrap = Some(dis_w);
                dis_input_opt = Some(dis_in);

                if !config.vip_accounts.is_empty() || !config.muted_accounts.is_empty() {
                    Separator::horizontal().mount(cx, panel);
                    if !config.vip_accounts.is_empty() {
                        mount_account_chip_list(
                            cx,
                            panel,
                            AccountChipSpec {
                                title: lang.text("widget.x_feed.vip_accounts"),
                                ids: &config.vip_accounts,
                                selections,
                                hints,
                                tone: BadgeTone::Warning,
                                is_vip: true,
                            },
                            &actions,
                        );
                    }
                    if !config.muted_accounts.is_empty() {
                        mount_account_chip_list(
                            cx,
                            panel,
                            AccountChipSpec {
                                title: lang.text("widget.x_feed.muted_accounts"),
                                ids: &config.muted_accounts,
                                selections,
                                hints,
                                tone: BadgeTone::Neutral,
                                is_vip: false,
                            },
                            &actions,
                        );
                    }
                }

                Separator::horizontal().mount(cx, panel);
                let footer =
                    mount_box_plain(cx, panel, row_c(sp.xs.0).width_percent(1.0).justify_end());
                let act_reset = Rc::clone(&actions);
                Button::new(lang.text("widget.x_feed.reset_filters"))
                    .size(ControlSize::Xs)
                    .tone(ButtonTone::Ghost)
                    .mount_with(cx, footer, move || {
                        act_reset.borrow_mut().push(PopoverAction::ResetFilters);
                    });
            },
            Some(Box::new(move |_, _| {
                cb_dismiss();
            })),
        );

    FilterPopoverState {
        handle,
        scope_seg: scope_seg_opt.expect("scope seg"),
        combo: combo_opt.expect("combo"),
        reposts_cb: reposts_opt.expect("reposts cb"),
        quotes_cb: quotes_opt.expect("quotes cb"),
        media_only_cb: media_only_opt.expect("media only cb"),
        vip_only_cb: vip_only_opt.expect("vip only cb"),
        match_hl_sw: match_hl_opt.expect("match hl sw"),
        hl_input: hl_input_opt.expect("hl input"),
        dis_input: dis_input_opt.expect("dis input"),
        highlight_chips_wrap: hl_wrap.expect("hl chips wrap"),
        discard_chips_wrap: dis_wrap.expect("dis chips wrap"),
    }
}

struct KeywordSectionSpec<'a> {
    title: SmolStr,
    keywords: &'a [SmolStr],
    tone: BadgeTone,
    is_highlight: bool,
}

fn mount_keyword_section(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: KeywordSectionSpec<'_>,
    lang: &LanguageState,
    actions: &Rc<RefCell<Vec<PopoverAction>>>,
) -> (NodeId, TextInputHandle) {
    let KeywordSectionSpec {
        title,
        keywords,
        tone,
        is_highlight,
    } = spec;
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    mount_text_plain(ctx, parent, title, TextRole::SectionTitle, p.text_primary);

    let add_row = mount_box_plain(ctx, parent, row_c(sp.xs.0).width_percent(1.0));
    let draft: Rc<RefCell<SmolStr>> = Rc::new(RefCell::new(SmolStr::new_static("")));
    let draft_edit = Rc::clone(&draft);
    let draft_sub = Rc::clone(&draft);
    let act_submit = Rc::clone(actions);
    let input = TextInput::new("")
        .size(ControlSize::Xs)
        .placeholder(lang.text("widget.x_feed.keyword_placeholder"))
        .mount_with(
            ctx,
            add_row,
            move |txt| {
                *draft_edit.borrow_mut() = txt;
            },
            move |txt| {
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    let ev = if is_highlight {
                        PopoverAction::AddHighlightKeyword(trimmed.into())
                    } else {
                        PopoverAction::AddDiscardKeyword(trimmed.into())
                    };
                    act_submit.borrow_mut().push(ev);
                    *draft_sub.borrow_mut() = SmolStr::new_static("");
                }
            },
        );
    let _ = ctx
        .window
        .set_layout_style(input.root(), ls().flex_grow(1.0).min_width(px(0.0)));

    let act_btn = Rc::clone(actions);
    Button::new(lang.text("widget.x_feed.add_keyword"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Default)
        .mount_with(ctx, add_row, move || {
            let txt = draft.borrow().clone();
            let trimmed = txt.trim();
            if !trimmed.is_empty() {
                let ev = if is_highlight {
                    PopoverAction::AddHighlightKeyword(trimmed.into())
                } else {
                    PopoverAction::AddDiscardKeyword(trimmed.into())
                };
                act_btn.borrow_mut().push(ev);
                *draft.borrow_mut() = SmolStr::new_static("");
            }
        });

    let chips = mount_box_plain(ctx, parent, row_w(sp.xs.0).width_percent(1.0));
    for kw in keywords {
        let chip = box_bg(
            ctx,
            chips,
            row_c(sp.xxs.0).padding(LogicalEdges::xy(sp.xs, px(2.0))),
            p.control,
            ctx.theme.radius.base,
        );
        Badge::new(kw.clone()).tone(tone).mount(ctx, chip);
        let act_rm = Rc::clone(actions);
        let kw_owned = kw.clone();
        Button::icon(IconName::Close, kw.clone())
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chip, move || {
                let ev = if is_highlight {
                    PopoverAction::RemoveHighlightKeyword(kw_owned.clone())
                } else {
                    PopoverAction::RemoveDiscardKeyword(kw_owned.clone())
                };
                act_rm.borrow_mut().push(ev);
            });
    }
    (chips, input)
}

struct AccountChipSpec<'a> {
    title: SmolStr,
    ids: &'a [u64],
    selections: Option<&'a SelectionData>,
    hints: &'a AHashMap<u64, SmolStr>,
    tone: BadgeTone,
    is_vip: bool,
}

fn mount_account_chip_list(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: AccountChipSpec<'_>,
    actions: &Rc<RefCell<Vec<PopoverAction>>>,
) {
    let AccountChipSpec {
        title,
        ids,
        selections,
        hints,
        tone,
        is_vip,
    } = spec;
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    mount_text_plain(ctx, parent, title, TextRole::Meta, p.text_secondary);
    let chips = mount_box_plain(ctx, parent, row_w(sp.xs.0).width_percent(1.0));
    for &uid in ids.iter().take(MAX_VISIBLE_ACCOUNT_CHIPS) {
        let uname = selections
            .and_then(|s| s.get_by_user_id(uid))
            .and_then(|s| selection_username(s, hints))
            .filter(|u| !u.is_empty());
        let label = match uname {
            Some(u) => format_smolstr!("@{u}"),
            None => format_smolstr!("{uid}"),
        };
        let chip = box_bg(
            ctx,
            chips,
            row_c(sp.xxs.0).padding(LogicalEdges::xy(sp.xs, px(2.0))),
            p.control,
            ctx.theme.radius.base,
        );
        Badge::new(label.clone()).tone(tone).mount(ctx, chip);
        let act_rm = Rc::clone(actions);
        Button::icon(IconName::Close, label)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, chip, move || {
                let ev = if is_vip {
                    PopoverAction::RemoveVipAccount(uid)
                } else {
                    PopoverAction::RemoveMutedAccount(uid)
                };
                act_rm.borrow_mut().push(ev);
            });
    }
    if ids.len() > MAX_VISIBLE_ACCOUNT_CHIPS {
        let overflow = ids.len() - MAX_VISIBLE_ACCOUNT_CHIPS;
        Badge::new(format_smolstr!("+{overflow}"))
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, chips);
    }
}

pub fn open_view_popover(
    ctx: &mut UiContext<'_>,
    anchor: NodeId,
    config: &XFeedConfig,
    translator_availability: LocalTranslationStatus,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<PopoverAction>>>,
    on_dismiss: impl FnMut() + 'static,
) -> ViewPopoverState {
    let p = ctx.theme.palette;
    let mut cb_dismiss = on_dismiss;

    let mut layout_seg_opt = None;
    let mut media_seg_opt = None;
    let mut time_seg_opt = None;
    let mut auto_tr_opt = None;
    let mut sound_opt = None;
    let mut toast_opt = None;
    let mut alert_rg_opt = None;

    let handle = Popover::new()
        .width(px(320.0))
        .side(PopupSide::Bottom)
        .align(PopupAlign::End)
        .a11y_label(lang.text("widget.x_feed.view_and_alerts"))
        .open_anchored(
            ctx,
            anchor,
            |cx, panel| {
                let layout_idx = match config.layout_mode {
                    FeedLayoutMode::Card => 0,
                    FeedLayoutMode::CompactWire => 1,
                };
                let act_lay = Rc::clone(&actions);
                layout_seg_opt = Some(
                    SegmentedControl::new(
                        vec![
                            SegmentedOption::new("card", lang.text("widget.x_feed.layout_card")),
                            SegmentedOption::new("wire", lang.text("widget.x_feed.layout_wire")),
                        ],
                        layout_idx,
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, panel, move |idx| {
                        let mode = if idx == 0 {
                            FeedLayoutMode::Card
                        } else {
                            FeedLayoutMode::CompactWire
                        };
                        act_lay
                            .borrow_mut()
                            .push(PopoverAction::SetLayoutMode(mode));
                    }),
                );

                let media_idx = match config.media_display {
                    MediaDisplayMode::Show => 0,
                    MediaDisplayMode::Collapsed => 1,
                };
                let act_med = Rc::clone(&actions);
                media_seg_opt = Some(
                    SegmentedControl::new(
                        vec![
                            SegmentedOption::new("show", lang.text("widget.x_feed.media_show")),
                            SegmentedOption::new(
                                "collapsed",
                                lang.text("widget.x_feed.media_collapsed"),
                            ),
                        ],
                        media_idx,
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, panel, move |idx| {
                        let mode = if idx == 0 {
                            MediaDisplayMode::Show
                        } else {
                            MediaDisplayMode::Collapsed
                        };
                        act_med
                            .borrow_mut()
                            .push(PopoverAction::SetMediaDisplay(mode));
                    }),
                );

                let time_idx = match config.time_display {
                    TimeDisplayMode::Relative => 0,
                    TimeDisplayMode::Absolute => 1,
                };
                let act_tm = Rc::clone(&actions);
                time_seg_opt = Some(
                    SegmentedControl::new(
                        vec![
                            SegmentedOption::new("rel", lang.text("widget.x_feed.time_relative")),
                            SegmentedOption::new("abs", lang.text("widget.x_feed.time_absolute")),
                        ],
                        time_idx,
                    )
                    .size(ControlSize::Xs)
                    .mount_with(cx, panel, move |idx| {
                        let mode = if idx == 0 {
                            TimeDisplayMode::Relative
                        } else {
                            TimeDisplayMode::Absolute
                        };
                        act_tm
                            .borrow_mut()
                            .push(PopoverAction::SetTimeDisplay(mode));
                    }),
                );

                Separator::horizontal().mount(cx, panel);

                let act_tr = Rc::clone(&actions);
                auto_tr_opt = Some(
                    Switch::new(config.auto_translate)
                        .label(lang.text("widget.x_feed.auto_translate"))
                        .size(ControlSize::Xs)
                        .mount_with(cx, panel, move || {
                            act_tr.borrow_mut().push(PopoverAction::ToggleAutoTranslate);
                        }),
                );

                match translator_availability {
                    LocalTranslationStatus::Ready => {}
                    LocalTranslationStatus::ModelNotLoaded | LocalTranslationStatus::Loading => {
                        mount_text_plain(
                            cx,
                            panel,
                            lang.text("widget.x_feed.translation_model_required"),
                            TextRole::Meta,
                            p.text_muted,
                        );
                    }
                    LocalTranslationStatus::Unavailable => {
                        mount_text_plain(
                            cx,
                            panel,
                            lang.text("widget.x_feed.translation_unavailable"),
                            TextRole::Meta,
                            p.text_muted,
                        );
                    }
                }

                Separator::horizontal().mount(cx, panel);

                let act_snd = Rc::clone(&actions);
                sound_opt = Some(
                    Switch::new(config.alerts.sound_enabled)
                        .label(lang.text("widget.x_feed.alerts_sound"))
                        .size(ControlSize::Xs)
                        .mount_with(cx, panel, move || {
                            act_snd.borrow_mut().push(PopoverAction::ToggleSoundEnabled);
                        }),
                );

                let act_tst = Rc::clone(&actions);
                toast_opt = Some(
                    Switch::new(config.alerts.toast_enabled)
                        .label(lang.text("widget.x_feed.alerts_toast"))
                        .size(ControlSize::Xs)
                        .mount_with(cx, panel, move || {
                            act_tst.borrow_mut().push(PopoverAction::ToggleToastEnabled);
                        }),
                );

                mount_text_plain(
                    cx,
                    panel,
                    lang.text("widget.x_feed.alert_scope"),
                    TextRole::SectionTitle,
                    p.text_primary,
                );
                let scope_idx = match config.alerts.scope {
                    AlertScope::Off => Some(0),
                    AlertScope::VipAndKeywordOnly => Some(1),
                    AlertScope::AllMatched => Some(2),
                };
                let act_asc = Rc::clone(&actions);
                alert_rg_opt = Some(
                    RadioGroup::new(
                        vec![
                            RadioOption::new("off", lang.text("widget.x_feed.scope_off")),
                            RadioOption::new(
                                "vip_keyword",
                                lang.text("widget.x_feed.scope_vip_keyword"),
                            ),
                            RadioOption::new("all", lang.text("widget.x_feed.scope_all")),
                        ],
                        scope_idx,
                    )
                    .size(ControlSize::Xs)
                    .a11y_label(lang.text("widget.x_feed.alert_scope"))
                    .mount_with(cx, panel, move |idx| {
                        let scope = match idx {
                            0 => AlertScope::Off,
                            1 => AlertScope::VipAndKeywordOnly,
                            _ => AlertScope::AllMatched,
                        };
                        act_asc
                            .borrow_mut()
                            .push(PopoverAction::SetAlertScope(scope));
                    }),
                );
            },
            Some(Box::new(move |_, _| {
                cb_dismiss();
            })),
        );

    ViewPopoverState {
        handle,
        layout_seg: layout_seg_opt.expect("layout seg"),
        media_seg: media_seg_opt.expect("media seg"),
        time_seg: time_seg_opt.expect("time seg"),
        auto_tr_sw: auto_tr_opt.expect("auto tr sw"),
        sound_sw: sound_opt.expect("sound sw"),
        toast_sw: toast_opt.expect("toast sw"),
        alert_scope_rg: alert_rg_opt.expect("alert rg"),
    }
}

pub struct PostContextMenuArgs<'a> {
    pub position: LogicalPoint,
    pub tweet_id: u64,
    pub is_vip: bool,
    pub is_muted: bool,
    pub has_translation: bool,
    pub can_translate: bool,
    pub lang: &'a LanguageState,
    pub actions: Rc<RefCell<Vec<PopoverAction>>>,
}

pub fn open_post_context_menu(
    ctx: &mut UiContext<'_>,
    args: PostContextMenuArgs<'_>,
) -> MenuHandle {
    let PostContextMenuArgs {
        position,
        tweet_id,
        is_vip,
        is_muted,
        has_translation,
        can_translate,
        lang,
        actions,
    } = args;
    let mut entries = vec![
        MenuEntry::Item(
            MenuItem::new("open_x", lang.text("widget.x_feed.ctx_open_x"))
                .icon(IconName::ExternalLink),
        ),
        MenuEntry::Item(
            MenuItem::new("copy_text", lang.text("widget.x_feed.ctx_copy_text"))
                .icon(IconName::Copy),
        ),
        MenuEntry::Item(
            MenuItem::new("copy_link", lang.text("widget.x_feed.ctx_copy_link"))
                .icon(IconName::Link),
        ),
        MenuEntry::Item(
            MenuItem::new("copy_handle", lang.text("widget.x_feed.ctx_copy_handle"))
                .icon(IconName::Copy),
        ),
        MenuEntry::Divider,
    ];

    if can_translate || has_translation {
        let tr_lbl = if has_translation {
            lang.text("widget.x_feed.show_original")
        } else {
            lang.text("widget.x_feed.translate")
        };
        entries.push(MenuEntry::Item(
            MenuItem::new("translate", tr_lbl).icon(IconName::Translate),
        ));
    }

    entries.push(MenuEntry::Item(
        MenuItem::new(
            "filter_author",
            lang.text("widget.x_feed.ctx_filter_author"),
        )
        .icon(IconName::Filter),
    ));
    let vip_lbl = if is_vip {
        lang.text("widget.x_feed.ctx_unmark_vip")
    } else {
        lang.text("widget.x_feed.ctx_mark_vip")
    };
    entries.push(MenuEntry::Item(
        MenuItem::new("toggle_vip", vip_lbl).icon(IconName::Star),
    ));
    let mute_lbl = if is_muted {
        lang.text("widget.x_feed.ctx_unmute_author")
    } else {
        lang.text("widget.x_feed.ctx_mute_author")
    };
    entries.push(MenuEntry::Item(
        MenuItem::new("toggle_mute", mute_lbl).icon(IconName::EyeOff),
    ));

    ContextMenu::new(entries).open_at(ctx, position, move |id| {
        let ev = match id.as_str() {
            "open_x" => PopoverAction::ContextOpenX(tweet_id),
            "copy_text" => PopoverAction::ContextCopyText(tweet_id),
            "copy_link" => PopoverAction::ContextCopyLink(tweet_id),
            "copy_handle" => PopoverAction::ContextCopyHandle(tweet_id),
            "translate" => PopoverAction::ContextTranslate(tweet_id),
            "filter_author" => PopoverAction::ContextFilterAuthor(tweet_id),
            "toggle_vip" => PopoverAction::ContextToggleVip(tweet_id),
            "toggle_mute" => PopoverAction::ContextToggleMute(tweet_id),
            _ => return,
        };
        actions.borrow_mut().push(ev);
    })
}

fn check_state(checked: bool) -> CheckState {
    if checked {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
}

fn hover_panel_layout(theme: &Theme, visible: bool) -> LayoutStyle {
    let lay = ls()
        .column()
        .absolute()
        .inset_xy(px(0.0), px(0.0))
        .padding(LogicalEdges::all(theme.spacing.sm))
        .gap(px(0.0), theme.spacing.xs)
        .width(px(280.0));
    if visible { lay } else { lay.display_none() }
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
