use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::domains::XUserProfile;
use market_model::instrument::ListingKey;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, Spinner,
        },
        forms::SectionCard,
        navigation::{ScrollArea, ScrollAreaHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    resources::{ImageContent, ImageFit, ResourceId},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    entities::{MAX_ROW_CHIPS, PostEntity},
    market::{MarketFeedController, format_change_pct, format_spot_price},
    media::{MediaController, MediaTier, avatar_palette_index, initials_monogram},
    text::{RichTextPalette, build_rich_text_spans, post_display_parts},
    translation::{TranslationEntryRef, TranslationEntryState},
    ui_types::{InspectorAction, InspectorRenderData, LightboxMediaItem, LightboxMediaKind},
};

pub const MAX_INSPECTOR_MEDIA: usize = 4;
const AVATAR_SIZE_PX: f32 = 32.0;
const MEDIA_THUMB_HEIGHT_PX: f32 = 116.0;
const MODAL_WIDTH_PX: f32 = 560.0;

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

fn set_rich_text(
    window: &mut Window,
    node: NodeId,
    text: &str,
    search_needle_lower: &str,
    highlight_keywords: &[SmolStr],
    theme: &Theme,
) {
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.text = SmolStr::new(text);
    content.spans = build_rich_text_spans(
        text,
        search_needle_lower,
        highlight_keywords,
        RichTextPalette::from_theme(theme),
    );
    content.version = content.version.wrapping_add(1);
    window.set_text_content(node, content);
}

fn display_author_strings(profile: Option<&XUserProfile>, uid: u64) -> (SmolStr, SmolStr, bool) {
    if let Some(p) = profile {
        let name = if p.display_name.trim().is_empty() {
            if p.username.is_empty() {
                format_smolstr!("User {uid}")
            } else {
                p.username.clone()
            }
        } else {
            p.display_name.clone()
        };
        let handle = if p.username.is_empty() {
            format_smolstr!("@{uid}")
        } else {
            format_smolstr!("@{}", p.username)
        };
        (name, handle, p.verified)
    } else {
        (
            format_smolstr!("User {uid}"),
            format_smolstr!("@{uid}"),
            false,
        )
    }
}

fn tr_state_matches_ref(owned: &TranslationEntryState, borrowed: TranslationEntryRef<'_>) -> bool {
    match (owned, borrowed) {
        (TranslationEntryState::Idle, TranslationEntryRef::Idle) => true,
        (TranslationEntryState::Pending, TranslationEntryRef::Pending) => true,
        (TranslationEntryState::Ready(a), TranslationEntryRef::Ready(b)) => a == b,
        (TranslationEntryState::Failed(a), TranslationEntryRef::Failed(b)) => a.as_str() == b,
        _ => false,
    }
}

#[derive(Clone, Debug, Default)]
struct ActiveInspectorContext {
    post_id: u64,
    author_uid: u64,
    post_url: SmolStr,
}

struct MediaSlotDom {
    root: NodeId,
    img_slot: NodeId,
    img_node: Option<NodeId>,
    placeholder_icon: NodeId,
    failed_label: NodeId,
    badge_box: NodeId,
    badge_text: NodeId,
    bound_res: Option<ResourceId>,
}

struct ChipSlotDom {
    root: NodeId,
    sym_label: NodeId,
    quote_label: NodeId,
    bound_ticker: Rc<RefCell<Option<(ListingKey, SmolStr)>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InspectorBodySig {
    post_id: u64,
    author_uid: u64,
    time_label: SmolStr,
    is_priority: bool,
    is_muted: bool,
    is_repost: bool,
    has_quote: bool,
    search_needle_lower: SmolStr,
    highlight_keywords: Vec<SmolStr>,
    locale: Locale,
    accent_rgba: [u8; 4],
    is_modal: bool,
    tr_state: TranslationEntryState,
    show_translated: bool,
    model_missing: bool,
    avatar_res: Option<ResourceId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InspectorMediaSig {
    post_id: u64,
    media_gen: u64,
    items: Vec<LightboxMediaItem>,
    locale: Locale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InspectorChipsSig {
    post_id: u64,
    entities_gen: u64,
    quotes_version: u64,
    market_up_rgba: [u8; 4],
}

pub struct XFeedInspectorBodyDom {
    root: NodeId,
    scroll_area: ScrollAreaHandle,
    repost_row: NodeId,
    repost_text: NodeId,
    avatar_box: NodeId,
    avatar_img_slot: NodeId,
    avatar_img_node: Option<NodeId>,
    avatar_monogram_node: NodeId,
    author_name_node: NodeId,
    verified_icon: NodeId,
    author_handle_node: NodeId,
    close_btn: ButtonHandle,
    priority_badge: BadgeHandle,
    muted_badge: BadgeHandle,
    thread_badge: BadgeHandle,
    edited_badge: BadgeHandle,
    time_text: NodeId,
    body_text: NodeId,
    translate_btn: ButtonHandle,
    tr_spinner_slot: NodeId,
    tr_error_text: NodeId,
    model_banner: AlertBannerHandle,
    quote_card: NodeId,
    quote_header_text: NodeId,
    quote_body_text: NodeId,
    media_grid: NodeId,
    media_slots: Vec<MediaSlotDom>,
    chips_row: NodeId,
    chip_slots: Vec<ChipSlotDom>,
    copy_text_btn: ButtonHandle,
    copy_link_btn: ButtonHandle,
    open_on_x_btn: ButtonHandle,
    priority_btn: ButtonHandle,
    focus_author_btn: ButtonHandle,
    mute_btn: ButtonHandle,
    active_ctx: Rc<RefCell<ActiveInspectorContext>>,
    rendered_post_id: Option<u64>,
    last_body_sig: Option<InspectorBodySig>,
    last_media_sig: Option<InspectorMediaSig>,
    last_chips_sig: Option<InspectorChipsSig>,
}

impl XFeedInspectorBodyDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
        is_modal: bool,
        emit: &Rc<dyn Fn(InspectorAction)>,
    ) -> Self {
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;
        let r = ui.theme.radius;
        let active_ctx = Rc::new(RefCell::new(ActiveInspectorContext::default()));

        let root = mount_box_plain(
            ui,
            parent,
            col_w(0.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );
        let scroll_area = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(
                ls().width_percent(1.0)
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_height(px(0.0)),
            )
            .mount(ui, root);

        let content_col = mount_box_plain(
            ui,
            scroll_area.viewport(),
            col_w(sp.sm.0).padding(LogicalEdges::all(sp.sm)),
        );

        let repost_row = mount_box_plain(ui, content_col, ls().display_none());
        let rp_ic = Icon::new(IconName::Repeat)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ui, repost_row);
        ui.window.set_pointer_transparent(rp_ic, true);
        let repost_text = ui.mount_text(
            repost_row,
            "",
            TextRole::Meta,
            p.text_muted,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let header_row = mount_box_plain(
            ui,
            content_col,
            row_w(sp.sm.0).align_center().justify_between(),
        );
        let author_left = mount_box_plain(
            ui,
            header_row,
            row_c(sp.sm.0).flex_grow(1.0).min_width(px(0.0)),
        );

        let avatar_box = ui.mount_box(
            author_left,
            ls().row()
                .relative()
                .size(px(AVATAR_SIZE_PX), px(AVATAR_SIZE_PX))
                .align_center()
                .justify_center()
                .flex_shrink(0.0)
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.follow_groups[0].background)
                .with_radius(r.pill),
        );
        let avatar_img_slot = mount_box_plain(ui, avatar_box, ls().display_none());
        let avatar_monogram_node = ui.mount_text(
            avatar_box,
            "?",
            TextRole::CompactLabel,
            p.follow_groups[0].foreground,
            ls(),
        );

        let name_col = mount_box_plain(
            ui,
            author_left,
            ls().column()
                .gap(px(0.0), sp.xxs)
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        let name_line = mount_box_plain(ui, name_col, row_c(sp.xs.0).width_percent(1.0));
        let mut author_name_tc = TextContent::plain(SmolStr::new_static(""));
        author_name_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let author_name_node = mount_text_content(
            ui,
            name_line,
            author_name_tc,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        let verified_icon = Icon::new(IconName::CheckCircle)
            .icon_size(IconSize::Xs)
            .color(p.info)
            .mount(ui, name_line);
        ui.set_layout_style(verified_icon, ls().display_none());

        let mut handle_tc = TextContent::plain(SmolStr::new_static(""));
        handle_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Meta, p.text_muted)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(1)),
        );
        let author_handle_node = mount_text_content(
            ui,
            name_col,
            handle_tc,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let emit_close = Rc::clone(emit);
        let close_lbl = tr.text("widget.x_feed.close");
        let close_btn = Button::icon(IconName::Close, close_lbl.clone())
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(close_lbl)
            .mount_with(ui, header_row, move || {
                emit_close(InspectorAction::Close);
            });
        if is_modal {
            let _ = ui
                .window
                .set_layout_style(close_btn.root(), ls().display_none());
        }

        let meta_row = mount_box_plain(
            ui,
            content_col,
            ls().row()
                .wrap()
                .align_center()
                .gap(sp.xs, sp.xs)
                .width_percent(1.0),
        );
        let priority_badge = Badge::new(tr.text("widget.x_feed.priority_badge"))
            .tone(BadgeTone::Accent)
            .mount(ui, meta_row);
        ui.set_layout_style(priority_badge.root(), ls().display_none());
        let muted_badge = Badge::new(tr.text("widget.x_feed.muted_badge"))
            .tone(BadgeTone::Warning)
            .mount(ui, meta_row);
        ui.set_layout_style(muted_badge.root(), ls().display_none());
        let thread_badge = Badge::new(tr.text("widget.x_feed.thread_badge"))
            .tone(BadgeTone::Info)
            .mount(ui, meta_row);
        ui.set_layout_style(thread_badge.root(), ls().display_none());
        let edited_badge = Badge::new(tr.text("widget.x_feed.edited_label"))
            .tone(BadgeTone::Neutral)
            .mount(ui, meta_row);
        ui.set_layout_style(edited_badge.root(), ls().display_none());

        let mut time_tc = TextContent::plain(SmolStr::new_static(""));
        time_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::NumericCompact, p.text_secondary)
                .tabular()
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis),
        );
        let time_text = mount_text_content(ui, meta_row, time_tc, ls().flex_shrink(0.0));

        let body_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content_col);
        let mut body_tc = TextContent::plain(SmolStr::new_static(""));
        body_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Body, p.text_primary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let body_text = mount_text_content(
            ui,
            body_card,
            body_tc,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let tr_bar = mount_box_plain(ui, body_card, row_c(sp.xs.0).width_percent(1.0));
        let ctx_tr = Rc::clone(&active_ctx);
        let emit_tr = Rc::clone(emit);
        let translate_btn = Button::new(tr.text("widget.x_feed.translate_action"))
            .leading_icon(IconName::Translate)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ui, tr_bar, move || {
                let id = ctx_tr.borrow().post_id;
                if id != 0 {
                    emit_tr(InspectorAction::TranslateOrToggle(id));
                }
            });
        let tr_spinner_slot = mount_box_plain(ui, tr_bar, ls().display_none());
        let _ = Spinner::new(px(12.0)).mount(ui, tr_spinner_slot);
        let tr_error_text = ui.mount_text(
            tr_bar,
            tr.text("widget.x_feed.translate_failed"),
            TextRole::Meta,
            p.danger,
            ls().display_none(),
        );
        let model_banner = AlertBanner::new(
            tr.text("widget.x_feed.translate_model_missing_hint"),
            AlertTone::Warning,
        )
        .mount(ui, body_card);
        ui.set_layout_style(model_banner.root(), ls().display_none());

        let quote_card = ui.mount_box(
            content_col,
            ls().display_none(),
            VisualStyle::default()
                .with_background(p.section_card)
                .with_radius(r.base)
                .with_border(px(1.0), p.accent_border),
        );
        let quote_header_text = ui.mount_text(
            quote_card,
            "",
            TextRole::CompactLabel,
            p.text_secondary,
            ls().width_percent(1.0).min_width(px(0.0)),
        );
        let mut quote_body_tc = TextContent::plain(SmolStr::new_static(""));
        quote_body_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Body, p.text_secondary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let quote_body_text = mount_text_content(
            ui,
            quote_card,
            quote_body_tc,
            ls().width_percent(1.0).min_width(px(0.0)),
        );

        let media_grid = mount_box_plain(ui, content_col, ls().display_none());
        let mut media_slots = Vec::with_capacity(MAX_INSPECTOR_MEDIA);
        for idx in 0..MAX_INSPECTOR_MEDIA {
            let slot_root = ui.mount_box(
                media_grid,
                ls().display_none(),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(r.base),
            );
            let slot_lbl =
                format_smolstr!("{} {}", tr.text("widget.x_feed.lightbox_title"), idx + 1);
            ui.set_a11y(slot_root, accesskit::Role::Button, slot_lbl, None);
            ui.set_focusable(slot_root, FocusPolicy::TabStop);
            ui.set_cursor(slot_root, Cursor::Pointer);

            let img_slot = mount_box_plain(ui, slot_root, ls().display_none());
            ui.window.set_pointer_transparent(img_slot, true);
            let placeholder_icon = Icon::new(IconName::Image)
                .icon_size(IconSize::Md)
                .color(p.text_muted)
                .mount(ui, slot_root);
            ui.window.set_pointer_transparent(placeholder_icon, true);
            let failed_label = ui.mount_text(
                slot_root,
                tr.text("widget.x_feed.media_load_failed"),
                TextRole::Meta,
                p.text_muted,
                ls().display_none(),
            );
            ui.window.set_pointer_transparent(failed_label, true);

            let badge_box = ui.mount_box(
                slot_root,
                ls().display_none(),
                VisualStyle::default()
                    .with_background(p.media_badge_bg)
                    .with_border(px(1.0), p.media_badge_border)
                    .with_radius(r.base),
            );
            ui.window.set_pointer_transparent(badge_box, true);
            let badge_text =
                ui.mount_text(badge_box, "", TextRole::CompactLabel, p.text_primary, ls());
            ui.window.set_pointer_transparent(badge_text, true);

            let ctx_m = Rc::clone(&active_ctx);
            let emit_m = Rc::clone(emit);
            ui.window
                .on_event(slot_root, EventPhase::Target, move |ev, _| {
                    if matches!(
                        ev.event,
                        RoutedEvent::Click {
                            button: PointerButton::Primary,
                            ..
                        }
                    ) {
                        let pid = ctx_m.borrow().post_id;
                        if pid != 0 {
                            emit_m(InspectorAction::OpenLightbox {
                                post_id: pid,
                                media_index: idx,
                            });
                            return Propagation::Stop;
                        }
                    }
                    Propagation::Continue
                });

            media_slots.push(MediaSlotDom {
                root: slot_root,
                img_slot,
                img_node: None,
                placeholder_icon,
                failed_label,
                badge_box,
                badge_text,
                bound_res: None,
            });
        }

        let chips_row = mount_box_plain(ui, content_col, ls().display_none());
        let mut chip_slots = Vec::with_capacity(MAX_ROW_CHIPS);
        for _ in 0..MAX_ROW_CHIPS {
            let chip_root = ui.mount_box(
                chips_row,
                ls().display_none(),
                VisualStyle::default()
                    .with_background(p.control)
                    .with_radius(r.base),
            );
            let sym_label = ui.mount_text(
                chip_root,
                "",
                TextRole::CompactLabel,
                p.text_primary,
                ls().flex_shrink(0.0),
            );
            ui.window.set_pointer_transparent(sym_label, true);
            let quote_ts = ui
                .theme
                .text_style(TextRole::NumericCompact, p.text_secondary)
                .tabular();
            let quote_label = ui.mount_text_styled(chip_root, "", quote_ts, ls().display_none());
            ui.window.set_pointer_transparent(quote_label, true);

            let bound_ticker: Rc<RefCell<Option<(ListingKey, SmolStr)>>> =
                Rc::new(RefCell::new(None));
            let bt_cb = Rc::clone(&bound_ticker);
            let emit_ch = Rc::clone(emit);
            ui.window
                .on_event(chip_root, EventPhase::Target, move |ev, _| {
                    if matches!(
                        ev.event,
                        RoutedEvent::Click {
                            button: PointerButton::Primary,
                            ..
                        }
                    ) && let Some((listing, symbol)) = bt_cb.borrow().clone()
                    {
                        emit_ch(InspectorAction::PublishSpotTicker { listing, symbol });
                        return Propagation::Stop;
                    }
                    Propagation::Continue
                });

            chip_slots.push(ChipSlotDom {
                root: chip_root,
                sym_label,
                quote_label,
                bound_ticker,
            });
        }

        let actions_row = mount_box_plain(
            ui,
            content_col,
            ls().row()
                .wrap()
                .align_center()
                .gap(sp.xs, sp.xs)
                .width_percent(1.0),
        );

        let ctx_cp = Rc::clone(&active_ctx);
        let emit_cp = Rc::clone(emit);
        let copy_text_btn = Button::new(tr.text("widget.x_feed.copy_text"))
            .leading_icon(IconName::Copy)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let id = ctx_cp.borrow().post_id;
                if id != 0 {
                    emit_cp(InspectorAction::CopyText(id));
                }
            });

        let ctx_lk = Rc::clone(&active_ctx);
        let emit_lk = Rc::clone(emit);
        let copy_link_btn = Button::new(tr.text("widget.x_feed.copy_link"))
            .leading_icon(IconName::Link)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let url = ctx_lk.borrow().post_url.clone();
                if !url.is_empty() {
                    emit_lk(InspectorAction::CopyLink(url));
                }
            });

        let ctx_ox = Rc::clone(&active_ctx);
        let emit_ox = Rc::clone(emit);
        let open_on_x_btn = Button::new(tr.text("widget.x_feed.open_on_x"))
            .leading_icon(IconName::ExternalLink)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let url = ctx_ox.borrow().post_url.clone();
                if !url.is_empty() {
                    emit_ox(InspectorAction::OpenOnX(url));
                }
            });

        let ctx_pr = Rc::clone(&active_ctx);
        let emit_pr = Rc::clone(emit);
        let priority_btn = Button::new(tr.text("widget.x_feed.mark_priority"))
            .leading_icon(IconName::Star)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let uid = ctx_pr.borrow().author_uid;
                if uid != 0 {
                    emit_pr(InspectorAction::TogglePriorityAuthor(uid));
                }
            });

        let ctx_fa = Rc::clone(&active_ctx);
        let emit_fa = Rc::clone(emit);
        let focus_author_btn = Button::new(tr.text("widget.x_feed.focus_author"))
            .leading_icon(IconName::Filter)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let uid = ctx_fa.borrow().author_uid;
                if uid != 0 {
                    emit_fa(InspectorAction::FocusAuthor(uid));
                }
            });

        let ctx_mu = Rc::clone(&active_ctx);
        let emit_mu = Rc::clone(emit);
        let mute_btn = Button::new(tr.text("widget.x_feed.mute_account"))
            .leading_icon(IconName::EyeOff)
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ui, actions_row, move || {
                let uid = ctx_mu.borrow().author_uid;
                if uid != 0 {
                    emit_mu(InspectorAction::ToggleMuteAuthor(uid));
                }
            });

        Self {
            root,
            scroll_area,
            repost_row,
            repost_text,
            avatar_box,
            avatar_img_slot,
            avatar_img_node: None,
            avatar_monogram_node,
            author_name_node,
            verified_icon,
            author_handle_node,
            close_btn,
            priority_badge,
            muted_badge,
            thread_badge,
            edited_badge,
            time_text,
            body_text,
            translate_btn,
            tr_spinner_slot,
            tr_error_text,
            model_banner,
            quote_card,
            quote_header_text,
            quote_body_text,
            media_grid,
            media_slots,
            chips_row,
            chip_slots,
            copy_text_btn,
            copy_link_btn,
            open_on_x_btn,
            priority_btn,
            focus_author_btn,
            mute_btn,
            active_ctx,
            rendered_post_id: None,
            last_body_sig: None,
            last_media_sig: None,
            last_chips_sig: None,
        }
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        data: &InspectorRenderData<'_>,
        media: &MediaController,
        market: &MarketFeedController,
    ) {
        let post_id = data.post.canonical_id;
        if self.rendered_post_id != Some(post_id) {
            self.rendered_post_id = Some(post_id);
            *self.active_ctx.borrow_mut() = ActiveInspectorContext {
                post_id,
                author_uid: data.post.author_user_id,
                post_url: data.post_url.clone(),
            };
            window.set_scroll_offset(self.scroll_area.viewport(), LogicalPoint::ZERO);
        } else {
            let mut guard = self.active_ctx.borrow_mut();
            guard.author_uid = data.post.author_user_id;
            guard.post_url = data.post_url.clone();
        }

        let avatar_cached = data
            .author_profile
            .map(|prof| prof.avatar_url.as_str())
            .filter(|u| !u.is_empty())
            .and_then(|url| media.peek(MediaTier::Avatar, url));
        let avatar_res = avatar_cached.as_ref().map(|c| c.resource_id);

        let accent_rgba = theme.palette.accent.to_srgb_u8();
        let body_unchanged = self.last_body_sig.as_ref().is_some_and(|sig| {
            sig.post_id == post_id
                && sig.author_uid == data.post.author_user_id
                && sig.time_label == data.time_label
                && sig.is_priority == data.is_priority
                && sig.is_muted == data.is_muted
                && sig.is_repost == data.post.is_repost
                && sig.has_quote == data.post.has_quote
                && sig.search_needle_lower.as_str() == data.search_needle_lower
                && sig.highlight_keywords.as_slice() == data.highlight_keywords
                && sig.locale == data.locale
                && sig.accent_rgba == accent_rgba
                && sig.is_modal == data.is_modal
                && sig.show_translated == data.show_translated
                && sig.model_missing == data.model_missing
                && sig.avatar_res == avatar_res
                && tr_state_matches_ref(&sig.tr_state, data.tr_state)
        });

        if !body_unchanged {
            self.sync_body_section(window, theme, tr, data, avatar_cached);
            self.last_body_sig = Some(InspectorBodySig {
                post_id,
                author_uid: data.post.author_user_id,
                time_label: data.time_label.clone(),
                is_priority: data.is_priority,
                is_muted: data.is_muted,
                is_repost: data.post.is_repost,
                has_quote: data.post.has_quote,
                search_needle_lower: SmolStr::new(data.search_needle_lower),
                highlight_keywords: data.highlight_keywords.to_vec(),
                locale: data.locale,
                accent_rgba,
                is_modal: data.is_modal,
                tr_state: data.tr_state.to_owned_state(),
                show_translated: data.show_translated,
                model_missing: data.model_missing,
                avatar_res,
            });
        }

        let media_sig = InspectorMediaSig {
            post_id,
            media_gen: media.media_gen(),
            items: data.media_items.clone(),
            locale: data.locale,
        };
        if self.last_media_sig.as_ref() != Some(&media_sig) {
            self.sync_media_section(window, theme, tr, &data.media_items, media);
            self.last_media_sig = Some(media_sig);
        }

        let chips_sig = InspectorChipsSig {
            post_id,
            entities_gen: data.post.entities_gen,
            quotes_version: market.quotes_version(),
            market_up_rgba: theme.palette.market_up.to_srgb_u8(),
        };
        if self.last_chips_sig.as_ref() != Some(&chips_sig) {
            self.sync_chips_section(window, theme, data, market);
            self.last_chips_sig = Some(chips_sig);
        }
    }

    fn sync_body_section(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        data: &InspectorRenderData<'_>,
        avatar_cached: Option<crate::media::CachedMediaImage>,
    ) {
        let p = theme.palette;
        let sp = theme.spacing;
        let r = theme.radius;

        if data.post.is_repost {
            let (rep_name, _, _) = display_author_strings(
                data.reposter_profile,
                data.post.reposter_user_id.unwrap_or(0),
            );
            let _ = window.set_layout_style(self.repost_row, row_c(sp.xs.0).width_percent(1.0));
            let _ = window.set_text(
                self.repost_text,
                t!(tr, "widget.x_feed.reposted_by", name = rep_name.as_str()),
            );
        } else {
            let _ = window.set_layout_style(self.repost_row, ls().display_none());
        }

        let (author_name, author_handle, verified) =
            display_author_strings(data.author_profile, data.post.author_user_id);
        let _ = window.set_text(self.author_name_node, author_name.clone());
        let _ = window.set_text(self.author_handle_node, author_handle);
        let _ = window.set_layout_style(
            self.verified_icon,
            if verified {
                let sz = IconSize::Xs.px();
                ls().size(sz, sz).flex_shrink(0.0)
            } else {
                ls().display_none()
            },
        );

        let palette_idx = avatar_palette_index(
            data.post.author_user_id,
            data.author_profile
                .map_or("", |prof| prof.username.as_str()),
        );
        let fg_group = p.follow_groups[palette_idx];
        let _ = window.set_visual_style(
            self.avatar_box,
            VisualStyle::default()
                .with_background(fg_group.background)
                .with_radius(r.pill),
        );
        if let Some(cached) = avatar_cached {
            let _ = window.set_layout_style(self.avatar_monogram_node, ls().display_none());
            let _ = window.set_layout_style(self.avatar_img_slot, ls().fill().overflow_hidden());
            let content =
                ImageContent::new(cached.resource_id, cached.image).with_fit(ImageFit::Cover);
            if let Some(img_n) = self.avatar_img_node
                && window.is_alive(img_n)
            {
                window.set_image(img_n, content);
            } else {
                let mut ui = UiContext::new(window, Arc::clone(theme));
                let img_n = ui.mount_image(self.avatar_img_slot, content, ls().fill(), r.pill);
                self.avatar_img_node = Some(img_n);
            }
        } else {
            let _ = window.set_layout_style(self.avatar_img_slot, ls().display_none());
            let _ = window.set_layout_style(self.avatar_monogram_node, ls());
            let mono = initials_monogram(
                author_name.as_str(),
                data.author_profile
                    .map_or("", |prof| prof.username.as_str()),
            );
            let _ = window.set_text(self.avatar_monogram_node, mono);
            window.set_text_color(self.avatar_monogram_node, fg_group.foreground);
        }

        let badge_vis = |show: bool| {
            if show {
                row_c(sp.xs.0)
                    .height(px(20.0))
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .flex_shrink(0.0)
            } else {
                ls().display_none()
            }
        };
        self.priority_badge.set_content(
            window,
            tr.text("widget.x_feed.priority_badge"),
            BadgeTone::Accent,
            theme,
        );
        let _ = window.set_layout_style(self.priority_badge.root(), badge_vis(data.is_priority));
        self.muted_badge.set_content(
            window,
            tr.text("widget.x_feed.muted_badge"),
            BadgeTone::Warning,
            theme,
        );
        let _ = window.set_layout_style(self.muted_badge.root(), badge_vis(data.is_muted));
        self.thread_badge.set_content(
            window,
            tr.text("widget.x_feed.thread_badge"),
            BadgeTone::Info,
            theme,
        );
        let _ = window.set_layout_style(
            self.thread_badge.root(),
            badge_vis(data.post.raw.is_self_thread),
        );
        self.edited_badge.set_content(
            window,
            tr.text("widget.x_feed.edited_label"),
            BadgeTone::Neutral,
            theme,
        );
        let _ = window.set_layout_style(
            self.edited_badge.root(),
            badge_vis(data.post.raw.is_edited()),
        );
        let _ = window.set_text(self.time_text, data.time_label.clone());

        let tr_ready = match data.tr_state {
            TranslationEntryRef::Ready(t) if data.show_translated => Some(t),
            _ => None,
        };
        let shown_body = tr_ready
            .map(|t| t.body.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(data.post.body_text.as_str());
        set_rich_text(
            window,
            self.body_text,
            shown_body,
            data.search_needle_lower,
            data.highlight_keywords,
            theme,
        );

        match data.tr_state {
            TranslationEntryRef::Ready(_) => {
                self.translate_btn.set_loading(window, false, theme);
                self.translate_btn
                    .set_active(window, data.show_translated, theme);
                let lbl = if data.show_translated {
                    tr.text("widget.x_feed.show_original")
                } else {
                    tr.text("widget.x_feed.show_translated")
                };
                self.translate_btn.set_label(window, lbl);
                let _ = window.set_layout_style(self.tr_spinner_slot, ls().display_none());
                let _ = window.set_layout_style(self.tr_error_text, ls().display_none());
            }
            TranslationEntryRef::Pending => {
                self.translate_btn.set_active(window, false, theme);
                self.translate_btn.set_loading(window, true, theme);
                self.translate_btn
                    .set_label(window, tr.text("widget.x_feed.translating"));
                let _ = window.set_layout_style(self.tr_spinner_slot, row_c(0.0).flex_shrink(0.0));
                let _ = window.set_layout_style(self.tr_error_text, ls().display_none());
            }
            TranslationEntryRef::Failed(_) => {
                self.translate_btn.set_loading(window, false, theme);
                self.translate_btn.set_active(window, false, theme);
                self.translate_btn
                    .set_label(window, tr.text("widget.x_feed.translate_action"));
                let _ = window.set_layout_style(self.tr_spinner_slot, ls().display_none());
                let _ = window.set_layout_style(self.tr_error_text, ls());
                let _ = window.set_text(
                    self.tr_error_text,
                    tr.text("widget.x_feed.translate_failed"),
                );
            }
            TranslationEntryRef::Idle => {
                self.translate_btn.set_loading(window, false, theme);
                self.translate_btn.set_active(window, false, theme);
                self.translate_btn
                    .set_label(window, tr.text("widget.x_feed.translate_action"));
                let _ = window.set_layout_style(self.tr_spinner_slot, ls().display_none());
                let _ = window.set_layout_style(self.tr_error_text, ls().display_none());
            }
        }

        if data.model_missing {
            let _ = window.set_layout_style(
                self.model_banner.root(),
                row_c(sp.sm.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(sp.md, sp.sm)),
            );
            self.model_banner.set_content(
                window,
                AlertTone::Warning,
                tr.text("widget.x_feed.translate_model_missing_hint"),
                None,
                theme,
            );
        } else {
            let _ = window.set_layout_style(self.model_banner.root(), ls().display_none());
        }

        let parts = post_display_parts(&data.post.raw);
        if let Some(quoted) = parts.quoted_content {
            let _ = window.set_layout_style(
                self.quote_card,
                col_w(sp.xs.0).padding(LogicalEdges::all(sp.sm)),
            );
            let (q_name, q_handle, _) =
                display_author_strings(data.quoted_author_profile, quoted.x_user_id);
            let q_prefix = tr.text("widget.x_feed.quoted_post");
            let _ = window.set_text(
                self.quote_header_text,
                format_smolstr!("{q_prefix} · {q_name} {q_handle}"),
            );
            let shown_quote = tr_ready
                .and_then(|t| t.quote_body.as_deref())
                .or(data.post.quote_text.as_deref())
                .unwrap_or("");
            set_rich_text(
                window,
                self.quote_body_text,
                shown_quote,
                data.search_needle_lower,
                data.highlight_keywords,
                theme,
            );
        } else {
            let _ = window.set_layout_style(self.quote_card, ls().display_none());
        }

        self.copy_text_btn
            .set_label(window, tr.text("widget.x_feed.copy_text"));
        self.copy_link_btn
            .set_label(window, tr.text("widget.x_feed.copy_link"));
        self.open_on_x_btn
            .set_label(window, tr.text("widget.x_feed.open_on_x"));
        self.priority_btn.set_icon(
            window,
            if data.is_priority {
                IconName::StarFill
            } else {
                IconName::Star
            },
            theme,
        );
        self.priority_btn
            .set_active(window, data.is_priority, theme);
        self.priority_btn.set_label(
            window,
            if data.is_priority {
                tr.text("widget.x_feed.unmark_priority")
            } else {
                tr.text("widget.x_feed.mark_priority")
            },
        );
        self.focus_author_btn
            .set_label(window, tr.text("widget.x_feed.focus_author"));
        self.mute_btn.set_icon(
            window,
            if data.is_muted {
                IconName::Eye
            } else {
                IconName::EyeOff
            },
            theme,
        );
        self.mute_btn.set_active(window, data.is_muted, theme);
        self.mute_btn.set_label(
            window,
            if data.is_muted {
                tr.text("widget.x_feed.unmute_account")
            } else {
                tr.text("widget.x_feed.mute_account")
            },
        );
        if !data.is_modal {
            let close_lbl = tr.text("widget.x_feed.close");
            window.set_a11y_label(self.close_btn.root(), close_lbl.clone());
            window.set_tooltip(self.close_btn.root(), Some(close_lbl));
        }
    }

    fn sync_media_section(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        items: &[LightboxMediaItem],
        media: &MediaController,
    ) {
        let count = items.len().min(MAX_INSPECTOR_MEDIA);
        if count == 0 {
            let _ = window.set_layout_style(self.media_grid, ls().display_none());
            for slot in &mut self.media_slots {
                let _ = window.set_layout_style(slot.root, ls().display_none());
            }
            return;
        }
        let sp = theme.spacing;
        let r = theme.radius;
        let _ = window.set_layout_style(
            self.media_grid,
            ls().row().wrap().gap(sp.xs, sp.xs).width_percent(1.0),
        );
        for (idx, slot) in self.media_slots.iter_mut().enumerate() {
            if idx >= count {
                let _ = window.set_layout_style(slot.root, ls().display_none());
                continue;
            }
            let item = &items[idx];
            let slot_lay = if count == 1 {
                ls().row()
                    .relative()
                    .width_percent(1.0)
                    .height(px(MEDIA_THUMB_HEIGHT_PX * 1.35))
                    .align_center()
                    .justify_center()
                    .overflow_hidden()
            } else {
                ls().row()
                    .relative()
                    .flex_basis(px(110.0))
                    .flex_grow(1.0)
                    .height(px(MEDIA_THUMB_HEIGHT_PX))
                    .align_center()
                    .justify_center()
                    .overflow_hidden()
            };
            let _ = window.set_layout_style(slot.root, slot_lay);
            let a11y_lbl =
                format_smolstr!("{} {}", tr.text("widget.x_feed.lightbox_title"), idx + 1);
            window.set_a11y_label(slot.root, a11y_lbl);

            let cached = media
                .peek(MediaTier::Thumbnail, item.preview_url.as_str())
                .or_else(|| media.peek(MediaTier::Lightbox, item.full_url.as_str()));
            if let Some(img) = cached {
                let _ = window.set_layout_style(slot.placeholder_icon, ls().display_none());
                let _ = window.set_layout_style(slot.failed_label, ls().display_none());
                let _ = window.set_layout_style(slot.img_slot, ls().fill().overflow_hidden());
                if slot.bound_res != Some(img.resource_id) {
                    slot.bound_res = Some(img.resource_id);
                    let content =
                        ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Cover);
                    if let Some(img_n) = slot.img_node
                        && window.is_alive(img_n)
                    {
                        window.set_image(img_n, content);
                    } else {
                        let mut ui = UiContext::new(window, Arc::clone(theme));
                        let img_n = ui.mount_image(slot.img_slot, content, ls().fill(), r.base);
                        ui.window.set_pointer_transparent(img_n, true);
                        slot.img_node = Some(img_n);
                    }
                }
            } else {
                slot.bound_res = None;
                let _ = window.set_layout_style(slot.img_slot, ls().display_none());
                let failed = media.is_failed(item.preview_url.as_str());
                let _ = window.set_layout_style(
                    slot.placeholder_icon,
                    if failed {
                        ls().display_none()
                    } else {
                        let sz = IconSize::Md.px();
                        ls().size(sz, sz).flex_shrink(0.0)
                    },
                );
                let _ = window.set_layout_style(
                    slot.failed_label,
                    if failed { ls() } else { ls().display_none() },
                );
                if failed {
                    let _ = window.set_text(
                        slot.failed_label,
                        tr.text("widget.x_feed.media_load_failed"),
                    );
                }
            }

            let badge_opt = match item.kind {
                LightboxMediaKind::Image => None,
                LightboxMediaKind::Video => Some(tr.text("widget.x_feed.media_video")),
                LightboxMediaKind::Gif => Some(tr.text("widget.x_feed.media_gif")),
            };
            if let Some(lbl) = badge_opt {
                let _ = window.set_layout_style(
                    slot.badge_box,
                    row_c(sp.xxs.0)
                        .absolute()
                        .inset_xy(sp.xs, sp.xs)
                        .height(px(20.0))
                        .padding(LogicalEdges::xy(sp.xs, px(0.0))),
                );
                let _ = window.set_text(slot.badge_text, lbl);
            } else {
                let _ = window.set_layout_style(slot.badge_box, ls().display_none());
            }
        }
    }

    fn sync_chips_section(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        data: &InspectorRenderData<'_>,
        market: &MarketFeedController,
    ) {
        let chips = &data.post.entities.chips;
        if chips.is_empty() {
            let _ = window.set_layout_style(self.chips_row, ls().display_none());
            for slot in &mut self.chip_slots {
                let _ = window.set_layout_style(slot.root, ls().display_none());
                *slot.bound_ticker.borrow_mut() = None;
            }
            return;
        }
        let p = theme.palette;
        let sp = theme.spacing;
        let r = theme.radius;
        let m = theme.motion;
        let _ = window.set_layout_style(
            self.chips_row,
            ls().row().wrap().gap(sp.xs, sp.xs).width_percent(1.0),
        );

        for (idx, slot) in self.chip_slots.iter_mut().enumerate() {
            let Some(entity) = chips.get(idx) else {
                let _ = window.set_layout_style(slot.root, ls().display_none());
                *slot.bound_ticker.borrow_mut() = None;
                continue;
            };
            let _ = window.set_layout_style(
                slot.root,
                row_c(sp.xs.0)
                    .height(px(22.0))
                    .padding(LogicalEdges::xy(sp.xs, px(0.0)))
                    .flex_shrink(0.0),
            );
            match entity {
                PostEntity::SpotTicker(ticker) => {
                    *slot.bound_ticker.borrow_mut() =
                        Some((ticker.listing_key.clone(), ticker.symbol.clone()));
                    let quote = market.quote_for(&ticker.listing_key);
                    let (bg, hover_bg, fg) = match quote {
                        Some(q) if q.change_pct >= 0.0 => {
                            (p.market_up_soft, p.control_hover, p.market_up)
                        }
                        Some(_) => (p.market_down_soft, p.control_hover, p.market_down),
                        None => (p.accent_soft, p.accent_soft_hover, p.accent),
                    };
                    let _ = window.set_visual_style(
                        slot.root,
                        VisualStyle::default()
                            .with_background(bg)
                            .with_radius(r.base),
                    );
                    window.set_state_style(
                        slot.root,
                        NodeStateStyle::default()
                            .with_rest(StateStyleTarget::default().with_fill(bg))
                            .with_hover(StateStyleTarget::default().with_fill(hover_bg))
                            .with_focus_ring(theme.focus_ring())
                            .with_durations(m.hover_duration_s, m.press_duration_s),
                    );
                    window.set_focus_policy(slot.root, FocusPolicy::TabStop);
                    let _ = window.merge_inherited_patch(
                        slot.root,
                        InheritedPatch {
                            cursor: InheritValue::Value(Cursor::Pointer),
                            ..Default::default()
                        },
                    );
                    window.set_a11y(
                        slot.root,
                        accesskit::Role::Button,
                        ticker.symbol.clone(),
                        None,
                    );
                    let _ = window.set_text(slot.sym_label, format_smolstr!("${}", ticker.symbol));
                    window.set_text_color(slot.sym_label, p.text_primary);
                    if let Some(q) = quote {
                        let price_s = format_spot_price(q.last, Some(ticker.price_decimals));
                        let pct_s = format_change_pct(q.change_pct);
                        let _ = window.set_layout_style(slot.quote_label, ls().flex_shrink(0.0));
                        let _ =
                            window.set_text(slot.quote_label, format_smolstr!("{price_s} {pct_s}"));
                        window.set_text_color(slot.quote_label, fg);
                    } else {
                        let _ = window.set_layout_style(slot.quote_label, ls().display_none());
                    }
                }
                PostEntity::Cashtag(sym) => {
                    *slot.bound_ticker.borrow_mut() = None;
                    apply_passive_chip(
                        window,
                        slot,
                        format_smolstr!("${sym}"),
                        p.control,
                        p.text_secondary,
                        r.base,
                    );
                }
                PostEntity::Hashtag(tag) => {
                    *slot.bound_ticker.borrow_mut() = None;
                    apply_passive_chip(
                        window,
                        slot,
                        format_smolstr!("#{tag}"),
                        p.control,
                        p.text_secondary,
                        r.base,
                    );
                }
            }
        }
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scroll_area.sync_theme(window, theme);
        self.translate_btn.sync_theme(window, theme);
        self.copy_text_btn.sync_theme(window, theme);
        self.copy_link_btn.sync_theme(window, theme);
        self.open_on_x_btn.sync_theme(window, theme);
        self.priority_btn.sync_theme(window, theme);
        self.focus_author_btn.sync_theme(window, theme);
        self.mute_btn.sync_theme(window, theme);
        self.close_btn.sync_theme(window, theme);
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn close_btn_node(&self) -> NodeId {
        self.close_btn.root()
    }

    pub const fn translate_btn_node(&self) -> NodeId {
        self.translate_btn.root()
    }

    pub const fn copy_text_btn_node(&self) -> NodeId {
        self.copy_text_btn.root()
    }

    pub const fn copy_link_btn_node(&self) -> NodeId {
        self.copy_link_btn.root()
    }

    pub const fn open_on_x_btn_node(&self) -> NodeId {
        self.open_on_x_btn.root()
    }

    pub const fn priority_btn_node(&self) -> NodeId {
        self.priority_btn.root()
    }

    pub const fn focus_author_btn_node(&self) -> NodeId {
        self.focus_author_btn.root()
    }

    pub const fn mute_btn_node(&self) -> NodeId {
        self.mute_btn.root()
    }

    pub fn media_slot_node(&self, index: usize) -> Option<NodeId> {
        self.media_slots.get(index).map(|s| s.root)
    }

    pub fn chip_slot_node(&self, index: usize) -> Option<NodeId> {
        self.chip_slots.get(index).map(|s| s.root)
    }
}

fn apply_passive_chip(
    window: &mut Window,
    slot: &ChipSlotDom,
    label: SmolStr,
    bg: Color,
    fg: Color,
    radius: ui::math::LogicalPx,
) {
    let _ = window.set_visual_style(
        slot.root,
        VisualStyle::default()
            .with_background(bg)
            .with_radius(radius),
    );
    window.set_state_style(slot.root, NodeStateStyle::default());
    window.set_focus_policy(slot.root, FocusPolicy::None);
    let _ = window.merge_inherited_patch(
        slot.root,
        InheritedPatch {
            cursor: InheritValue::Value(Cursor::Default),
            ..Default::default()
        },
    );
    window.set_a11y(slot.root, accesskit::Role::Label, label.clone(), None);
    let _ = window.set_text(slot.sym_label, label);
    window.set_text_color(slot.sym_label, fg);
    let _ = window.set_layout_style(slot.quote_label, ls().display_none());
}

pub struct XFeedModalInspectorDom {
    modal: ModalHandle,
    body: XFeedInspectorBodyDom,
    dismissed: Rc<Cell<bool>>,
    suppress_close: Rc<Cell<bool>>,
}

impl XFeedModalInspectorDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        tr: &Translate,
        emit: &Rc<dyn Fn(InspectorAction)>,
        on_modal_dismiss: impl Fn() + 'static,
    ) -> Self {
        let dismissed = Rc::new(Cell::new(false));
        let suppress_close = Rc::new(Cell::new(false));
        let dismissed_cb = Rc::clone(&dismissed);
        let suppress_cb = Rc::clone(&suppress_close);
        let dismiss_weak: Weak<dyn Fn(InspectorAction)> = Rc::downgrade(emit);
        let modal = ModalShell::new(tr.text("widget.x_feed.detail_title"))
            .preset(ModalPreset::Form)
            .width(px(MODAL_WIDTH_PX))
            .dismissible(true)
            .mount(
                ui,
                Some(Box::new(move |_pid, _win| {
                    dismissed_cb.set(true);
                    if !suppress_cb.get() {
                        on_modal_dismiss();
                        if let Some(cb) = dismiss_weak.upgrade() {
                            cb(InspectorAction::Close);
                        }
                    }
                })),
            );
        let _ = ui
            .window
            .set_layout_style(modal.body(), col_w(0.0).flex_grow(1.0).min_height(px(0.0)));
        let body = XFeedInspectorBodyDom::mount(ui, modal.body(), tr, true, emit);
        let dom = Self {
            modal,
            body,
            dismissed,
            suppress_close,
        };
        dom.sync_viewport_bounds(ui.window);
        dom
    }

    pub const fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub const fn body(&self) -> &XFeedInspectorBodyDom {
        &self.body
    }

    pub fn is_externally_dismissed(&self, window: &Window) -> bool {
        self.dismissed.get() || !window.is_alive(self.modal.panel())
    }

    pub fn sync_viewport_bounds(&self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let vp = window.viewport();
        let vp_w = if vp.width.0.is_finite() && vp.width.0 > 0.0 {
            vp.width.0
        } else {
            MODAL_WIDTH_PX + 24.0
        };
        let vp_h = if vp.height.0.is_finite() && vp.height.0 > 0.0 {
            vp.height.0
        } else {
            640.0
        };
        let max_w = (vp_w - 24.0).max(160.0);
        let max_h = (vp_h - 48.0).max(160.0);
        let w = clamp_f32(MODAL_WIDTH_PX, 160.0, max_w);
        let _ = window.set_layout_style(
            self.modal.panel(),
            ls().column()
                .width(px(w))
                .max_size(px(w), px(max_h))
                .overflow_hidden(),
        );
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.body.sync_theme(window, theme);
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        data: &InspectorRenderData<'_>,
        media: &MediaController,
        market: &MarketFeedController,
    ) {
        self.sync_viewport_bounds(window);
        self.body.sync(window, theme, tr, data, media, market);
    }

    pub fn close(self, window: &mut Window) {
        self.suppress_close.set(true);
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.close_overlay_immediately(self.modal.id());
        }
    }
}
