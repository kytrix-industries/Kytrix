use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use ahash::AHashMap;
use bytes::Bytes;
use i18n::{locale::Locale, t};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode},
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        tooltip::Tooltip,
    },
    kit::{context::UiContext, icon::IconName, surface::Separator},
    math::{LogicalEdges, LogicalPx, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::VisualStyle,
    text::shaper::{TextContent, TextOverflow, TextSpan, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    clock::{format_absolute_time, format_relative_time},
    config::{FeedLayoutMode, MediaDisplayMode, TimeDisplayMode},
    engine::{
        AVATAR_SIZE_PX, AuthorProfile, COMPACT_AVATAR_SIZE_PX, CompiledFilter, IndexedTweet,
        NARROW_CARD_BREAKPOINT_PX, QUOTE_AVATAR_SIZE_PX, SpanKind, TweetItem, TweetMediaItem,
        TweetMediaKind, TweetTextLink, find_highlight_ranges, merge_links_and_highlights,
    },
    flash::{FlashTier, XFeedSlotFlashAction},
    media::{MediaCache, MediaEntry},
    translate::{TranslationCache, TranslationStatus},
    view::counters::{
        self, bg_vis, box_bg, col_g, ls, mount_box_plain, mount_ellipsis, mount_icon,
        mount_text_plain, row_c, set_pointer_transparent,
    },
};

pub const POOL_CAPACITY: usize = 32;
pub const PRIORITY_ACCENT_WIDTH_PX: f32 = 3.0;
const SLOT_BASE_STRIDE_PX: f32 = 640.0;
const PARK_OFFSCREEN_Y: f32 = -10_000.0;
const MAX_RICH_SPAN_CACHE: usize = 1_024;
const PLACEHOLDER_RESOURCE_ID: ResourceId = ResourceId { 0: 0xFEFF_FFFE };

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct RichSpanCacheKey {
    tweet_id: u64,
    is_quote: bool,
    highlight_sig: u64,
    content_rev: u32,
    translation_rev: u32,
    accent_rgba: [u8; 4],
    warning_rgba: [u8; 4],
}

#[derive(Default)]
pub struct RichSpanCache {
    entries: AHashMap<RichSpanCacheKey, Arc<[TextSpan]>>,
}

impl RichSpanCache {
    pub fn new() -> Self {
        Self {
            entries: AHashMap::with_capacity(128),
        }
    }

    pub fn get_or_build(
        &mut self,
        tweet_id: u64,
        is_quote: bool,
        content_rev: u32,
        translation_rev: u32,
        text: &str,
        links: &[TweetTextLink],
        filter: &CompiledFilter,
        highlight_sig: u64,
        theme: &Theme,
    ) -> Vec<TextSpan> {
        if links.is_empty() && filter.highlight_needles.is_empty() {
            return Vec::new();
        }
        let p = theme.palette;
        let key = RichSpanCacheKey {
            tweet_id,
            is_quote,
            highlight_sig,
            content_rev,
            translation_rev,
            accent_rgba: p.accent.to_srgb_u8(),
            warning_rgba: p.warning.to_srgb_u8(),
        };
        if let Some(cached) = self.entries.get(&key) {
            return cached.as_ref().to_vec();
        }
        let spans = build_rich_spans(text, links, filter, theme);
        if self.entries.len() >= MAX_RICH_SPAN_CACHE {
            self.entries.clear();
        }
        self.entries.insert(key, Arc::from(spans.as_slice()));
        spans
    }
}

fn transparent_placeholder_image() -> Arc<DecodedImage> {
    static PLACEHOLDER: OnceLock<Arc<DecodedImage>> = OnceLock::new();
    Arc::clone(PLACEHOLDER.get_or_init(|| {
        Arc::new(DecodedImage {
            width: 1,
            height: 1,
            pixels: Bytes::from_static(&[0, 0, 0, 0]),
        })
    }))
}

fn placeholder_content(fit: ImageFit) -> ImageContent {
    ImageContent::new(PLACEHOLDER_RESOURCE_ID, transparent_placeholder_image()).with_fit(fit)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotAction {
    ToggleTranslate(usize),
    ToggleVip(usize),
    OpenPost(usize),
    OpenMediaCollapsed(usize),
    RetryMedia(usize, usize),
    ToggleTranslationCollapse(usize),
    RetryTranslation(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaTileState {
    Hidden,
    Loading,
    Ready(ResourceId),
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
struct SlotRenderCache {
    bound_tweet_id: Option<u64>,
    bound_content_rev: u32,
    card_bound_tweet_id: Option<u64>,
    card_content_rev: u32,
    wire_bound_tweet_id: Option<u64>,
    wire_content_rev: u32,
    card_initialized: bool,
    wire_initialized: bool,
    card_body_visible: bool,
    wire_body_visible: bool,
    reposted: bool,
    bound_row_height: f32,
    layout_initialized: bool,
    layout_mode: FeedLayoutMode,
    media_display: MediaDisplayMode,
    time_display: TimeDisplayMode,
    narrow_avatar: bool,
    is_priority: bool,
    is_vip: bool,
    is_self_thread: bool,
    is_edited: bool,
    repost_name: SmolStr,
    card_display_name: SmolStr,
    wire_display_name: SmolStr,
    card_initials: SmolStr,
    wire_initials: SmolStr,
    verified: bool,
    protected: bool,
    handle: SmolStr,
    card_time_text: SmolStr,
    wire_time_text: SmolStr,
    card_avatar_url: Option<SmolStr>,
    card_avatar_ready: Option<ResourceId>,
    wire_avatar_url: Option<SmolStr>,
    wire_avatar_ready: Option<ResourceId>,
    card_body_text: SmolStr,
    card_body_highlight_sig: u64,
    wire_body_text: SmolStr,
    wire_body_highlight_sig: u64,
    needs_translate_btn: bool,
    translation_sig: u64,
    media_urls: [Option<SmolStr>; 4],
    media_kinds: [Option<TweetMediaKind>; 4],
    media_states: [MediaTileState; 4],
    media_count: usize,
    wire_media_count: usize,
    wire_media_locale: Locale,
    quote_present: bool,
    quote_author: SmolStr,
    quote_handle: SmolStr,
    quote_verified: bool,
    quote_avatar_url: Option<SmolStr>,
    quote_avatar_ready: Option<ResourceId>,
    quote_text: SmolStr,
    quote_highlight_sig: u64,
    card_locale: Locale,
    wire_locale: Locale,
}

impl Default for SlotRenderCache {
    fn default() -> Self {
        Self {
            bound_tweet_id: None,
            bound_content_rev: 0,
            card_bound_tweet_id: None,
            card_content_rev: 0,
            wire_bound_tweet_id: None,
            wire_content_rev: 0,
            card_initialized: false,
            wire_initialized: false,
            card_body_visible: false,
            wire_body_visible: false,
            reposted: false,
            bound_row_height: 0.0,
            layout_initialized: false,
            layout_mode: FeedLayoutMode::Card,
            media_display: MediaDisplayMode::Show,
            time_display: TimeDisplayMode::Relative,
            narrow_avatar: false,
            is_priority: false,
            is_vip: false,
            is_self_thread: false,
            is_edited: false,
            repost_name: SmolStr::new_static(""),
            card_display_name: SmolStr::new_static(""),
            wire_display_name: SmolStr::new_static(""),
            card_initials: SmolStr::new_static(""),
            wire_initials: SmolStr::new_static(""),
            verified: false,
            protected: false,
            handle: SmolStr::new_static(""),
            card_time_text: SmolStr::new_static(""),
            wire_time_text: SmolStr::new_static(""),
            card_avatar_url: None,
            card_avatar_ready: None,
            wire_avatar_url: None,
            wire_avatar_ready: None,
            card_body_text: SmolStr::new_static(""),
            card_body_highlight_sig: 0,
            wire_body_text: SmolStr::new_static(""),
            wire_body_highlight_sig: 0,
            needs_translate_btn: false,
            translation_sig: 0,
            media_urls: [None, None, None, None],
            media_kinds: [None, None, None, None],
            media_states: [MediaTileState::Hidden; 4],
            media_count: 0,
            wire_media_count: 0,
            wire_media_locale: Locale::En,
            quote_present: false,
            quote_author: SmolStr::new_static(""),
            quote_handle: SmolStr::new_static(""),
            quote_verified: false,
            quote_avatar_url: None,
            quote_avatar_ready: None,
            quote_text: SmolStr::new_static(""),
            quote_highlight_sig: 0,
            card_locale: Locale::En,
            wire_locale: Locale::En,
        }
    }
}

struct MediaTileDom {
    box_node: NodeId,
    image_node: NodeId,
    kind_badge_slot: NodeId,
    kind_badge: BadgeHandle,
    retry_slot: NodeId,
    retry_btn: ButtonHandle,
}

pub struct TweetSlotDom {
    root: NodeId,
    flash_bg: NodeId,
    priority_bar: NodeId,
    card_root: NodeId,
    repost_row: NodeId,
    repost_text: NodeId,
    avatar_wrap: NodeId,
    avatar_initials: NodeId,
    avatar_img: NodeId,
    author_hit_row: NodeId,
    display_name: NodeId,
    verified_slot: NodeId,
    protected_slot: NodeId,
    vip_badge_slot: NodeId,
    thread_badge_slot: NodeId,
    thread_badge: BadgeHandle,
    handle_node: NodeId,
    time_node: NodeId,
    edited_sep: NodeId,
    edited_node: NodeId,
    translate_btn_slot: NodeId,
    star_btn: ButtonHandle,
    body_node: NodeId,
    translation_box: NodeId,
    translation_toggle_slot: NodeId,
    translation_toggle_btn: ButtonHandle,
    translation_retry_slot: NodeId,
    translation_retry_btn: ButtonHandle,
    translation_text: NodeId,
    media_collapsed_btn_slot: NodeId,
    media_collapsed_btn: ButtonHandle,
    media_grid_root: NodeId,
    media_row_bottom: NodeId,
    media_tiles: [MediaTileDom; 4],
    quote_card: NodeId,
    quote_author_row: NodeId,
    quote_avatar_initials: NodeId,
    quote_avatar_img: NodeId,
    quote_author: NodeId,
    quote_verified_slot: NodeId,
    quote_handle: NodeId,
    quote_body: NodeId,
    quote_translation_text: NodeId,
    wire_root: NodeId,
    wire_avatar_wrap: NodeId,
    wire_avatar_initials: NodeId,
    wire_avatar_img: NodeId,
    wire_author_hit: NodeId,
    wire_author: NodeId,
    wire_body: NodeId,
    wire_media_slot: NodeId,
    wire_media_badge: BadgeHandle,
    wire_time: NodeId,
    base_y: f32,
    activated: bool,
    parked: bool,
    last_top_y: f32,
    last_translate_y: f32,
    cache: SlotRenderCache,
}

pub struct SlotBindArgs<'a> {
    pub tweet: &'a IndexedTweet,
    pub author: &'a AuthorProfile,
    pub reposter: Option<&'a AuthorProfile>,
    pub quote_author: Option<&'a AuthorProfile>,
    pub row_height: f32,
    pub avail_width: f32,
    pub layout_mode: FeedLayoutMode,
    pub media_display: MediaDisplayMode,
    pub time_display: TimeDisplayMode,
    pub is_priority: bool,
    pub is_vip: bool,
    pub filter: &'a CompiledFilter,
    pub highlight_sig: u64,
    pub media_cache: &'a MediaCache,
    pub translations: &'a TranslationCache,
    pub now_ms: i64,
    pub zone: UtcOffset,
    pub lang: &'a LanguageState,
    pub theme: &'a Theme,
}

impl TweetSlotDom {
    fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        slot_index: usize,
        lang: &LanguageState,
        actions: &Rc<RefCell<Vec<SlotAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let rad = ctx.theme.radius;

        let base_y = (slot_index as f32) * SLOT_BASE_STRIDE_PX;
        let root = ctx.mount_box(
            parent,
            ls().column()
                .absolute()
                .inset_xy(px(0.0), px(base_y))
                .width_percent(1.0)
                .height(px(68.0))
                .display_none(),
            VisualStyle::default().with_opacity(0.0),
        );
        let parked_translate = PARK_OFFSCREEN_Y - base_y;
        ctx.window.set_pointer_transparent(root, true);
        let flash_bg = ctx.mount_box(
            root,
            ls().absolute().inset_all(px(0.0)),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        set_pointer_transparent(ctx, flash_bg);

        let priority_bar = ctx.mount_box(
            root,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .height_percent(1.0)
                .width(px(PRIORITY_ACCENT_WIDTH_PX)),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        set_pointer_transparent(ctx, priority_bar);

        let card_root = mount_box_plain(
            ctx,
            root,
            col_g(sp.xs.0)
                .width_percent(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .padding(LogicalEdges::xy(sp.md, sp.sm)),
        );

        let repost_row = mount_box_plain(
            ctx,
            card_root,
            row_c(sp.xs.0)
                .width_percent(1.0)
                .padding(LogicalEdges::new(px(44.0), px(0.0), px(0.0), px(0.0)))
                .display_none(),
        );
        let rp_icon = mount_icon(
            ctx,
            repost_row,
            IconName::Repeat,
            IconSize::Xs.px().0,
            p.text_muted,
        );
        set_pointer_transparent(ctx, rp_icon);
        let repost_text = mount_ellipsis(
            ctx,
            repost_row,
            SmolStr::new_static(""),
            TextRole::Meta,
            p.text_muted,
        );

        let main_row = mount_box_plain(
            ctx,
            card_root,
            ls().row().gap(sp.sm, px(0.0)).width_percent(1.0),
        );

        let avatar_wrap = box_bg(
            ctx,
            main_row,
            ls().size(px(AVATAR_SIZE_PX), px(AVATAR_SIZE_PX))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            p.control,
            rad.pill,
        );
        let avatar_initials =
            mount_text_plain(ctx, avatar_wrap, "", TextRole::Meta, p.text_secondary);
        set_pointer_transparent(ctx, avatar_initials);
        let avatar_img = ctx.mount_image(
            avatar_wrap,
            placeholder_content(ImageFit::Cover),
            ls().absolute().inset_all(px(0.0)),
            rad.pill,
        );
        let _ = ctx.window.set_visual_style(
            avatar_img,
            VisualStyle::default()
                .with_radius(rad.pill)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ctx, avatar_img);

        let content_col = mount_box_plain(
            ctx,
            main_row,
            col_g(sp.xs.0).flex_grow(1.0).min_width(px(0.0)),
        );

        let header_row = mount_box_plain(
            ctx,
            content_col,
            row_c(sp.xs.0).width_percent(1.0).justify_between(),
        );
        let author_hit_row = mount_box_plain(
            ctx,
            header_row,
            col_g(1.0).flex_grow(1.0).min_width(px(0.0)),
        );
        let name_line = mount_box_plain(
            ctx,
            author_hit_row,
            row_c(sp.xs.0).width_percent(1.0).overflow_hidden(),
        );
        let mut name_style = ctx.theme.text_style(TextRole::ControlLabel, p.text_primary);
        name_style.font_weight = 600;
        name_style.wrap = TextWrap::NoWrap;
        name_style.overflow = TextOverflow::Ellipsis;
        name_style.max_lines = Some(1);
        let display_name = ctx.mount_text_styled(
            name_line,
            "",
            name_style,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ctx, display_name);

        let verified_slot = mount_box_plain(ctx, name_line, ls().flex_shrink(0.0).display_none());
        let v_ic = mount_icon(
            ctx,
            verified_slot,
            IconName::CheckCircle,
            IconSize::Xs.px().0,
            p.accent,
        );
        set_pointer_transparent(ctx, v_ic);

        let protected_slot = mount_box_plain(ctx, name_line, ls().flex_shrink(0.0).display_none());
        let p_ic = mount_icon(
            ctx,
            protected_slot,
            IconName::Lock,
            IconSize::Xs.px().0,
            p.text_muted,
        );
        set_pointer_transparent(ctx, p_ic);

        let vip_badge_slot = mount_box_plain(ctx, name_line, ls().flex_shrink(0.0).display_none());
        let _vip_badge = Badge::new(lang.text("widget.x_feed.vip_badge"))
            .tone(BadgeTone::Warning)
            .mount(ctx, vip_badge_slot);

        let thread_badge_slot =
            mount_box_plain(ctx, name_line, ls().flex_shrink(0.0).display_none());
        let thread_badge = Badge::new(lang.text("widget.x_feed.thread_badge"))
            .tone(BadgeTone::Info)
            .mount(ctx, thread_badge_slot);

        let meta_line = mount_box_plain(
            ctx,
            author_hit_row,
            row_c(sp.xs.0).width_percent(1.0).overflow_hidden(),
        );
        let handle_node = ctx.mount_text(
            meta_line,
            "",
            TextRole::Meta,
            p.text_secondary,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ctx, handle_node);
        let sep = mount_text_plain(ctx, meta_line, "·", TextRole::Meta, p.text_muted);
        set_pointer_transparent(ctx, sep);
        let mut time_style = ctx.theme.text_style(TextRole::Meta, p.text_muted).tabular();
        time_style.wrap = TextWrap::NoWrap;
        let time_node = ctx.mount_text_styled(meta_line, "", time_style, ls().flex_shrink(0.0));
        let edited_sep = ctx.mount_text(
            meta_line,
            "·",
            TextRole::Meta,
            p.text_muted,
            ls().flex_shrink(0.0).display_none(),
        );
        set_pointer_transparent(ctx, edited_sep);
        let mut edited_style = ctx.theme.text_style(TextRole::Meta, p.text_muted);
        edited_style.wrap = TextWrap::NoWrap;
        let edited_node = ctx.mount_text_styled(
            meta_line,
            lang.text("widget.x_feed.edited_label"),
            edited_style,
            ls().flex_shrink(0.0).display_none(),
        );
        set_pointer_transparent(ctx, edited_node);

        let header_actions = mount_box_plain(ctx, header_row, row_c(sp.xxs.0).flex_shrink(0.0));
        let translate_btn_slot =
            mount_box_plain(ctx, header_actions, ls().flex_shrink(0.0).display_none());
        let act_tr = Rc::clone(actions);
        let translate_btn = Button::icon(IconName::Translate, lang.text("widget.x_feed.translate"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, translate_btn_slot, move || {
                act_tr
                    .borrow_mut()
                    .push(SlotAction::ToggleTranslate(slot_index));
            });
        Tooltip::plain(lang.text("widget.x_feed.translate")).attach(ctx, translate_btn.root());

        let act_vip = Rc::clone(actions);
        let star_btn = Button::icon(IconName::Star, lang.text("widget.x_feed.ctx_mark_vip"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, header_actions, move || {
                act_vip.borrow_mut().push(SlotAction::ToggleVip(slot_index));
            });

        let act_open = Rc::clone(actions);
        let open_btn = Button::icon(
            IconName::ExternalLink,
            lang.text("widget.x_feed.ctx_open_x"),
        )
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .mount_with(ctx, header_actions, move || {
            act_open.borrow_mut().push(SlotAction::OpenPost(slot_index));
        });
        Tooltip::plain(lang.text("widget.x_feed.ctx_open_x")).attach(ctx, open_btn.root());

        let mut body_style = ctx.theme.text_style(TextRole::Body, p.text_primary);
        body_style.wrap = TextWrap::Word;
        let body_node = ctx.mount_text_styled(
            content_col,
            "",
            body_style,
            ls().width_percent(1.0).display_none(),
        );

        let translation_box = box_bg(
            ctx,
            content_col,
            col_g(sp.xxs.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs))
                .display_none(),
            p.input_well,
            rad.base,
        );
        let trans_hdr = mount_box_plain(ctx, translation_box, row_c(sp.xs.0).width_percent(1.0));
        let translation_toggle_slot =
            mount_box_plain(ctx, trans_hdr, ls().flex_shrink(0.0).display_none());
        let act_tcol = Rc::clone(actions);
        let translation_toggle_btn = Button::new(lang.text("widget.x_feed.show_original"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount_with(ctx, translation_toggle_slot, move || {
                act_tcol
                    .borrow_mut()
                    .push(SlotAction::ToggleTranslationCollapse(slot_index));
            });
        let translation_retry_slot =
            mount_box_plain(ctx, trans_hdr, ls().flex_shrink(0.0).display_none());
        let act_tretry = Rc::clone(actions);
        let translation_retry_btn = Button::new(lang.text("common.retry"))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount_with(ctx, translation_retry_slot, move || {
                act_tretry
                    .borrow_mut()
                    .push(SlotAction::RetryTranslation(slot_index));
            });
        let mut trans_style = ctx.theme.text_style(TextRole::Body, p.text_secondary);
        trans_style.wrap = TextWrap::Word;
        let translation_text =
            ctx.mount_text_styled(translation_box, "", trans_style, ls().width_percent(1.0));

        let media_collapsed_btn_slot =
            mount_box_plain(ctx, content_col, ls().flex_shrink(0.0).display_none());
        let act_mcol = Rc::clone(actions);
        let media_collapsed_btn = Button::new("")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Image)
            .mount_with(ctx, media_collapsed_btn_slot, move || {
                act_mcol
                    .borrow_mut()
                    .push(SlotAction::OpenMediaCollapsed(slot_index));
            });

        let media_grid_root = mount_box_plain(
            ctx,
            content_col,
            col_g(6.0)
                .width_percent(1.0)
                .max_size(px(420.0), px(f32::INFINITY))
                .display_none(),
        );
        let media_row_top = mount_box_plain(ctx, media_grid_root, row_c(6.0).width_percent(1.0));
        let media_row_bottom = mount_box_plain(
            ctx,
            media_grid_root,
            row_c(6.0).width_percent(1.0).display_none(),
        );

        let t0 = mount_media_tile(ctx, media_row_top, slot_index, 0, lang, actions);
        let t1 = mount_media_tile(ctx, media_row_top, slot_index, 1, lang, actions);
        let t2 = mount_media_tile(ctx, media_row_bottom, slot_index, 2, lang, actions);
        let t3 = mount_media_tile(ctx, media_row_bottom, slot_index, 3, lang, actions);
        let media_tiles = [t0, t1, t2, t3];

        let quote_card = box_bg(
            ctx,
            content_col,
            col_g(sp.xxs.0)
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.sm))
                .display_none(),
            p.input_well,
            rad.base,
        );
        let quote_author_row = mount_box_plain(ctx, quote_card, row_c(sp.xs.0).width_percent(1.0));
        let quote_avatar_wrap = box_bg(
            ctx,
            quote_author_row,
            ls().size(px(QUOTE_AVATAR_SIZE_PX), px(QUOTE_AVATAR_SIZE_PX))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            p.control,
            rad.pill,
        );
        let quote_avatar_initials = mount_text_plain(
            ctx,
            quote_avatar_wrap,
            "",
            TextRole::CompactLabel,
            p.text_secondary,
        );
        set_pointer_transparent(ctx, quote_avatar_initials);
        let quote_avatar_img = ctx.mount_image(
            quote_avatar_wrap,
            placeholder_content(ImageFit::Cover),
            ls().absolute().inset_all(px(0.0)),
            rad.pill,
        );
        let _ = ctx.window.set_visual_style(
            quote_avatar_img,
            VisualStyle::default()
                .with_radius(rad.pill)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ctx, quote_avatar_img);

        let mut q_name_style = ctx.theme.text_style(TextRole::ControlLabel, p.text_primary);
        q_name_style.font_weight = 600;
        q_name_style.wrap = TextWrap::NoWrap;
        q_name_style.overflow = TextOverflow::Ellipsis;
        q_name_style.max_lines = Some(1);
        let quote_author = ctx.mount_text_styled(
            quote_author_row,
            "",
            q_name_style,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ctx, quote_author);
        let quote_verified_slot =
            mount_box_plain(ctx, quote_author_row, ls().flex_shrink(0.0).display_none());
        let qv_ic = mount_icon(
            ctx,
            quote_verified_slot,
            IconName::CheckCircle,
            IconSize::Xs.px().0,
            p.accent,
        );
        set_pointer_transparent(ctx, qv_ic);
        let quote_handle = mount_ellipsis(
            ctx,
            quote_author_row,
            SmolStr::new_static(""),
            TextRole::Meta,
            p.text_muted,
        );

        let mut q_body_style = ctx.theme.text_style(TextRole::Body, p.text_primary);
        q_body_style.wrap = TextWrap::Word;
        let quote_body =
            ctx.mount_text_styled(quote_card, "", q_body_style, ls().width_percent(1.0));
        let mut q_trans_style = ctx.theme.text_style(TextRole::Meta, p.text_secondary);
        q_trans_style.wrap = TextWrap::Word;
        let quote_translation_text = ctx.mount_text_styled(
            quote_card,
            "",
            q_trans_style,
            ls().width_percent(1.0).display_none(),
        );

        let wire_root = mount_box_plain(
            ctx,
            root,
            row_c(sp.sm.0)
                .width_percent(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
                .padding(LogicalEdges::xy(sp.md, sp.xs))
                .display_none(),
        );
        let wire_avatar_wrap = box_bg(
            ctx,
            wire_root,
            ls().size(px(COMPACT_AVATAR_SIZE_PX), px(COMPACT_AVATAR_SIZE_PX))
                .flex_shrink(0.0)
                .align_center()
                .justify_center()
                .overflow_hidden(),
            p.control,
            rad.pill,
        );
        let wire_avatar_initials = mount_text_plain(
            ctx,
            wire_avatar_wrap,
            "",
            TextRole::CompactLabel,
            p.text_secondary,
        );
        set_pointer_transparent(ctx, wire_avatar_initials);
        let wire_avatar_img = ctx.mount_image(
            wire_avatar_wrap,
            placeholder_content(ImageFit::Cover),
            ls().absolute().inset_all(px(0.0)),
            rad.pill,
        );
        let _ = ctx.window.set_visual_style(
            wire_avatar_img,
            VisualStyle::default()
                .with_radius(rad.pill)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ctx, wire_avatar_img);

        let wire_author_hit = mount_box_plain(
            ctx,
            wire_root,
            row_c(sp.xs.0)
                .width(px(110.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let wire_author = mount_ellipsis(
            ctx,
            wire_author_hit,
            SmolStr::new_static(""),
            TextRole::ControlLabel,
            p.text_primary,
        );

        let mut wire_body_style = ctx.theme.text_style(TextRole::Body, p.text_primary);
        wire_body_style.wrap = TextWrap::Word;
        wire_body_style.max_lines = Some(2);
        wire_body_style.overflow = TextOverflow::Ellipsis;
        let wire_body = ctx.mount_text_styled(
            wire_root,
            "",
            wire_body_style,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let wire_media_slot = mount_box_plain(ctx, wire_root, ls().flex_shrink(0.0).display_none());
        let wire_media_badge = Badge::new("")
            .tone(BadgeTone::Neutral)
            .tabular(true)
            .mount(ctx, wire_media_slot);

        let mut wire_time_style = ctx.theme.text_style(TextRole::Meta, p.text_muted).tabular();
        wire_time_style.wrap = TextWrap::NoWrap;
        let wire_time =
            ctx.mount_text_styled(wire_root, "", wire_time_style, ls().flex_shrink(0.0));

        Separator::horizontal().mount(ctx, root);

        Self {
            root,
            flash_bg,
            priority_bar,
            card_root,
            repost_row,
            repost_text,
            avatar_wrap,
            avatar_initials,
            avatar_img,
            author_hit_row,
            display_name,
            verified_slot,
            protected_slot,
            vip_badge_slot,
            thread_badge_slot,
            thread_badge,
            handle_node,
            time_node,
            edited_sep,
            edited_node,
            translate_btn_slot,
            star_btn,
            body_node,
            translation_box,
            translation_toggle_slot,
            translation_toggle_btn,
            translation_retry_slot,
            translation_retry_btn,
            translation_text,
            media_collapsed_btn_slot,
            media_collapsed_btn,
            media_grid_root,
            media_row_bottom,
            media_tiles,
            quote_card,
            quote_author_row,
            quote_avatar_initials,
            quote_avatar_img,
            quote_author,
            quote_verified_slot,
            quote_handle,
            quote_body,
            quote_translation_text,
            wire_root,
            wire_avatar_wrap,
            wire_avatar_initials,
            wire_avatar_img,
            wire_author_hit,
            wire_author,
            wire_body,
            wire_media_slot,
            wire_media_badge,
            wire_time,
            base_y,
            activated: false,
            parked: true,
            last_top_y: PARK_OFFSCREEN_Y,
            last_translate_y: parked_translate,
            cache: SlotRenderCache::default(),
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn flash_bg(&self) -> NodeId {
        self.flash_bg
    }

    pub const fn avatar_wrap(&self) -> NodeId {
        self.avatar_wrap
    }

    pub const fn author_hit_row(&self) -> NodeId {
        self.author_hit_row
    }

    pub const fn wire_avatar_wrap(&self) -> NodeId {
        self.wire_avatar_wrap
    }

    pub const fn wire_author_hit(&self) -> NodeId {
        self.wire_author_hit
    }

    pub const fn quote_author_row(&self) -> NodeId {
        self.quote_author_row
    }

    pub const fn quote_card(&self) -> NodeId {
        self.quote_card
    }

    pub const fn body_node(&self) -> NodeId {
        self.body_node
    }

    pub const fn quote_body_node(&self) -> NodeId {
        self.quote_body
    }

    pub const fn wire_body_node(&self) -> NodeId {
        self.wire_body
    }

    pub const fn media_collapsed_node(&self) -> NodeId {
        self.media_collapsed_btn.root()
    }

    pub const fn media_tile_nodes(&self) -> [NodeId; 4] {
        [
            self.media_tiles[0].box_node,
            self.media_tiles[1].box_node,
            self.media_tiles[2].box_node,
            self.media_tiles[3].box_node,
        ]
    }

    pub const fn media_retry_nodes(&self) -> [NodeId; 4] {
        [
            self.media_tiles[0].retry_btn.root(),
            self.media_tiles[1].retry_btn.root(),
            self.media_tiles[2].retry_btn.root(),
            self.media_tiles[3].retry_btn.root(),
        ]
    }

    pub fn bound_tweet_id(&self) -> Option<u64> {
        self.cache.bound_tweet_id
    }

    pub const fn top_y(&self) -> f32 {
        self.last_top_y
    }

    pub const fn translate_y(&self) -> f32 {
        self.last_translate_y
    }

    pub const fn is_parked(&self) -> bool {
        self.parked
    }

    pub const fn is_activated(&self) -> bool {
        self.activated
    }

    pub fn set_top_y(&mut self, window: &mut Window, top_y: f32) {
        if (self.last_top_y - top_y).abs() > 0.05 {
            self.last_top_y = top_y;
            let ty = top_y - self.base_y;
            self.last_translate_y = ty;
            if self.activated {
                window.set_motion_scalar(self.root, PropertyKind::TranslateY, ty);
            }
        }
    }

    pub fn rekey_bound_tweet_id(&mut self, prev_id: u64, next_id: u64) {
        if self.cache.bound_tweet_id == Some(prev_id) {
            self.cache.bound_tweet_id = Some(next_id);
        }
        if self.cache.card_bound_tweet_id == Some(prev_id) {
            self.cache.card_bound_tweet_id = Some(next_id);
        }
        if self.cache.wire_bound_tweet_id == Some(prev_id) {
            self.cache.wire_bound_tweet_id = Some(next_id);
        }
    }

    pub fn park(&mut self, window: &mut Window) {
        if self.parked {
            return;
        }
        self.parked = true;
        self.cache.bound_tweet_id = None;
        self.cache.bound_content_rev = 0;
        self.last_top_y = PARK_OFFSCREEN_Y;
        let ty = PARK_OFFSCREEN_Y - self.base_y;
        self.last_translate_y = ty;
        if self.activated {
            window.set_motion_scalar(self.root, PropertyKind::TranslateY, ty);
        }
        let _ = window.set_visual_style(self.root, VisualStyle::default().with_opacity(0.0));
        window.set_pointer_transparent(self.root, true);
        window.cancel_node_animations(self.flash_bg);
        window.clear_motion_property(self.flash_bg, PropertyKind::Fill);
    }

    pub fn hide(&mut self, window: &mut Window) {
        self.park(window);
    }

    pub fn bind(
        &mut self,
        window: &mut Window,
        args: SlotBindArgs<'_>,
        span_cache: &mut RichSpanCache,
    ) {
        let SlotBindArgs {
            tweet,
            author,
            reposter,
            quote_author,
            row_height,
            avail_width,
            layout_mode,
            media_display,
            time_display,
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
        } = args;
        let locale = lang.current();
        let p = theme.palette;
        let sp = theme.spacing;
        let rad = theme.radius;
        let (displayed, reposted) = tweet.raw.displayed();
        let target_lang = translations.current_target_lang();
        let translation_entry = translations.peek_current(tweet.primary_post_id);
        let translation_rev = translation_entry.map_or(0, |e| e.revision);

        let newly_activated = !self.activated;
        if newly_activated {
            self.activated = true;
            window.set_motion_scalar(self.root, PropertyKind::TranslateY, self.last_translate_y);
        }

        if self.parked {
            self.parked = false;
            let _ = window.set_visual_style(self.root, VisualStyle::default().with_opacity(1.0));
            window.set_pointer_transparent(self.root, false);
        }

        let tweet_changed = self.cache.bound_tweet_id != Some(tweet.outer_post_id)
            || self.cache.bound_content_rev != tweet.content_rev;
        let height_changed = (self.cache.bound_row_height - row_height).abs() > 0.25;
        let layout_changed =
            !self.cache.layout_initialized || self.cache.layout_mode != layout_mode;

        if newly_activated || height_changed {
            let _ = window.set_layout_style(
                self.root,
                ls().column()
                    .absolute()
                    .inset_xy(px(0.0), px(self.base_y))
                    .width_percent(1.0)
                    .height(px(row_height)),
            );
            self.cache.bound_row_height = row_height;
        }
        self.cache.bound_tweet_id = Some(tweet.outer_post_id);
        self.cache.bound_content_rev = tweet.content_rev;

        if layout_changed {
            self.cache.layout_initialized = true;
            self.cache.layout_mode = layout_mode;
            match layout_mode {
                FeedLayoutMode::Card => {
                    let _ = window.set_layout_style(
                        self.card_root,
                        col_g(sp.xs.0)
                            .width_percent(1.0)
                            .height_percent(1.0)
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                            .padding(LogicalEdges::xy(sp.md, sp.sm)),
                    );
                    let _ = window.set_layout_style(
                        self.wire_root,
                        row_c(sp.sm.0)
                            .width_percent(1.0)
                            .height_percent(1.0)
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                            .padding(LogicalEdges::xy(sp.md, sp.xs))
                            .display_none(),
                    );
                }
                FeedLayoutMode::CompactWire => {
                    let _ = window.set_layout_style(
                        self.card_root,
                        col_g(sp.xs.0)
                            .width_percent(1.0)
                            .height_percent(1.0)
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                            .padding(LogicalEdges::xy(sp.md, sp.sm))
                            .display_none(),
                    );
                    let _ = window.set_layout_style(
                        self.wire_root,
                        row_c(sp.sm.0)
                            .width_percent(1.0)
                            .height_percent(1.0)
                            .min_size(px(0.0), px(0.0))
                            .overflow_hidden()
                            .padding(LogicalEdges::xy(sp.md, sp.xs)),
                    );
                }
            }
        }

        if self.cache.is_priority != is_priority {
            self.cache.is_priority = is_priority;
            let bar_color = if is_priority {
                p.warning
            } else {
                Color::TRANSPARENT
            };
            let _ = window.set_visual_style(
                self.priority_bar,
                VisualStyle::default().with_background(bar_color),
            );
        }

        let mut content_updated = tweet_changed || layout_changed;
        let dname = author_label(author);
        let avatar_url = (!author.avatar_url.is_empty()).then_some(author.avatar_url.as_str());
        let body_str = displayed.text.text.as_str();

        match layout_mode {
            FeedLayoutMode::Card => {
                let card_init = !self.cache.card_initialized;
                let card_changed = self.cache.card_bound_tweet_id != Some(tweet.outer_post_id)
                    || self.cache.card_content_rev != tweet.content_rev;
                let narrow_avatar = avail_width > 0.0 && avail_width < NARROW_CARD_BREAKPOINT_PX;
                if card_init || self.cache.narrow_avatar != narrow_avatar {
                    self.cache.narrow_avatar = narrow_avatar;
                    let sz = if narrow_avatar {
                        COMPACT_AVATAR_SIZE_PX
                    } else {
                        AVATAR_SIZE_PX
                    };
                    let _ = window.set_layout_style(
                        self.avatar_wrap,
                        ls().size(px(sz), px(sz))
                            .flex_shrink(0.0)
                            .align_center()
                            .justify_center()
                            .overflow_hidden(),
                    );
                }

                let repost_name = if reposted {
                    reposter.map(author_label).unwrap_or("")
                } else {
                    ""
                };
                if card_init
                    || self.cache.reposted != reposted
                    || self.cache.repost_name.as_str() != repost_name
                    || (reposted && self.cache.card_locale != locale)
                {
                    self.cache.reposted = reposted;
                    self.cache.repost_name = repost_name.into();
                    if reposted {
                        let txt = t!(
                            lang.translate(),
                            "widget.x_feed.reposted",
                            name = repost_name
                        );
                        let _ = window.set_layout_style(
                            self.repost_row,
                            row_c(sp.xs.0).width_percent(1.0).padding(LogicalEdges::new(
                                px(44.0),
                                px(0.0),
                                px(0.0),
                                px(0.0),
                            )),
                        );
                        let _ = window.set_text(self.repost_text, txt);
                    } else {
                        let _ = window.set_layout_style(self.repost_row, ls().display_none());
                    }
                    content_updated = true;
                }

                if card_init || self.cache.card_display_name.as_str() != dname {
                    let initials = author_initials(dname);
                    let dname_smol = SmolStr::new(dname);
                    self.cache.card_display_name = dname_smol.clone();
                    self.cache.card_initials = initials.clone();
                    let _ = window.set_text(self.display_name, dname_smol);
                    let _ = window.set_text(self.avatar_initials, initials);
                    content_updated = true;
                }

                if card_init || self.cache.verified != author.verified {
                    self.cache.verified = author.verified;
                    let lay = if author.verified {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.verified_slot, lay);
                }

                if card_init || self.cache.protected != author.protected {
                    self.cache.protected = author.protected;
                    let lay = if author.protected {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.protected_slot, lay);
                }

                if card_init || self.cache.is_vip != is_vip || self.cache.card_locale != locale {
                    self.cache.is_vip = is_vip;
                    let vip_lay = if is_vip {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.vip_badge_slot, vip_lay);
                    let _ = self.star_btn.set_active(window, is_vip, theme);
                    let tip = if is_vip {
                        lang.text("widget.x_feed.ctx_unmark_vip")
                    } else {
                        lang.text("widget.x_feed.ctx_mark_vip")
                    };
                    window.set_tooltip(self.star_btn.root(), Some(tip.clone()));
                    window.set_a11y_label(self.star_btn.root(), tip);
                }

                if card_init
                    || self.cache.is_self_thread != tweet.is_self_thread
                    || (tweet.is_self_thread && self.cache.card_locale != locale)
                {
                    self.cache.is_self_thread = tweet.is_self_thread;
                    let thread_lay = if tweet.is_self_thread {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.thread_badge_slot, thread_lay);
                    if tweet.is_self_thread {
                        self.thread_badge.set_content(
                            window,
                            lang.text("widget.x_feed.thread_badge"),
                            BadgeTone::Info,
                            theme,
                        );
                    }
                }

                if card_init
                    || self.cache.handle.strip_prefix('@') != Some(author.username.as_str())
                {
                    let handle_txt = format_smolstr!("@{}", author.username);
                    self.cache.handle = handle_txt.clone();
                    let _ = window.set_text(self.handle_node, handle_txt);
                }

                let time_txt = match time_display {
                    TimeDisplayMode::Relative => {
                        format_relative_time(displayed.timestamp, now_ms, zone, lang.translate())
                    }
                    TimeDisplayMode::Absolute => format_absolute_time(displayed.timestamp, zone),
                };
                let prev_time_display = self.cache.time_display;
                self.cache.time_display = time_display;
                if card_init || self.cache.card_time_text != time_txt {
                    let same_len = self.cache.card_time_text.len() == time_txt.len();
                    self.cache.card_time_text = time_txt.clone();
                    if !card_init
                        && prev_time_display == TimeDisplayMode::Relative
                        && time_display == TimeDisplayMode::Relative
                        && (!card_changed || same_len)
                    {
                        let _ = window.set_text_paint_only(self.time_node, time_txt);
                    } else {
                        let _ = window.set_text(self.time_node, time_txt);
                    }
                }

                if card_init
                    || self.cache.is_edited != tweet.is_edited
                    || (tweet.is_edited && self.cache.card_locale != locale)
                {
                    self.cache.is_edited = tweet.is_edited;
                    let edited_lay = if tweet.is_edited {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.edited_sep, edited_lay.clone());
                    let _ = window.set_layout_style(self.edited_node, edited_lay);
                    if tweet.is_edited {
                        let _ = window
                            .set_text(self.edited_node, lang.text("widget.x_feed.edited_label"));
                    }
                }

                self.sync_card_avatar_image(window, avatar_url, media_cache, rad.pill);

                let has_body = !body_str.is_empty();
                if card_init
                    || card_changed
                    || self.cache.card_body_visible != has_body
                    || self.cache.card_body_text != displayed.text.text
                    || self.cache.card_body_highlight_sig != highlight_sig
                {
                    let vis_changed = card_init || self.cache.card_body_visible != has_body;
                    self.cache.card_body_visible = has_body;
                    self.cache.card_body_text = displayed.text.text.clone();
                    self.cache.card_body_highlight_sig = highlight_sig;
                    if !has_body {
                        if vis_changed {
                            let _ = window.set_layout_style(
                                self.body_node,
                                ls().width_percent(1.0).display_none(),
                            );
                        }
                    } else {
                        if vis_changed {
                            let _ =
                                window.set_layout_style(self.body_node, ls().width_percent(1.0));
                        }
                        let spans = span_cache.get_or_build(
                            tweet.primary_post_id,
                            false,
                            tweet.content_rev,
                            translation_rev,
                            body_str,
                            &displayed.text.links,
                            filter,
                            highlight_sig,
                            theme,
                        );
                        let mut body_style = theme.text_style(TextRole::Body, p.text_primary);
                        body_style.wrap = TextWrap::Word;
                        let mut content =
                            TextContent::styled(displayed.text.text.clone(), body_style);
                        content.spans = spans;
                        window.set_text_content(self.body_node, content);
                    }
                    content_updated = true;
                }

                let show_tr_btn = tweet.needs_translation_for(target_lang);
                if card_init || self.cache.needs_translate_btn != show_tr_btn {
                    self.cache.needs_translate_btn = show_tr_btn;
                    let lay = if show_tr_btn {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().flex_shrink(0.0).display_none()
                    };
                    let _ = window.set_layout_style(self.translate_btn_slot, lay);
                }

                let trans_sig = translation_signature(translation_entry);
                if card_init
                    || self.cache.translation_sig != trans_sig
                    || (translation_entry.is_some() && self.cache.card_locale != locale)
                {
                    self.cache.translation_sig = trans_sig;
                    self.sync_translation(window, translation_entry, lang, theme);
                    content_updated = true;
                }

                self.sync_card_media(
                    window,
                    &displayed.media,
                    (media_display, card_init || card_changed),
                    media_cache,
                    lang,
                    theme,
                );

                self.sync_quote(
                    window,
                    (
                        displayed.quoted().map(Arc::as_ref),
                        quote_author,
                        card_init || card_changed,
                    ),
                    filter,
                    highlight_sig,
                    media_cache,
                    theme,
                    (tweet.content_rev, translation_rev),
                    span_cache,
                );

                self.cache.card_initialized = true;
                self.cache.card_bound_tweet_id = Some(tweet.outer_post_id);
                self.cache.card_content_rev = tweet.content_rev;
                self.cache.card_locale = locale;
            }
            FeedLayoutMode::CompactWire => {
                let wire_init = !self.cache.wire_initialized;
                let wire_changed = self.cache.wire_bound_tweet_id != Some(tweet.outer_post_id)
                    || self.cache.wire_content_rev != tweet.content_rev;

                if wire_init || self.cache.wire_display_name.as_str() != dname {
                    let initials = author_initials(dname);
                    let dname_smol = SmolStr::new(dname);
                    self.cache.wire_display_name = dname_smol.clone();
                    self.cache.wire_initials = initials.clone();
                    let _ = window.set_text(self.wire_author, dname_smol);
                    let _ = window.set_text(self.wire_avatar_initials, initials);
                    content_updated = true;
                }

                let time_txt = match time_display {
                    TimeDisplayMode::Relative => {
                        format_relative_time(displayed.timestamp, now_ms, zone, lang.translate())
                    }
                    TimeDisplayMode::Absolute => format_absolute_time(displayed.timestamp, zone),
                };
                let prev_time_display = self.cache.time_display;
                self.cache.time_display = time_display;
                if wire_init || self.cache.wire_time_text != time_txt {
                    let same_len = self.cache.wire_time_text.len() == time_txt.len();
                    self.cache.wire_time_text = time_txt.clone();
                    if !wire_init
                        && prev_time_display == TimeDisplayMode::Relative
                        && time_display == TimeDisplayMode::Relative
                        && (!wire_changed || same_len)
                    {
                        let _ = window.set_text_paint_only(self.wire_time, time_txt);
                    } else {
                        let _ = window.set_text(self.wire_time, time_txt);
                    }
                }

                self.sync_wire_avatar_image(window, avatar_url, media_cache, rad.pill);

                let has_body = !body_str.is_empty();
                if wire_init
                    || wire_changed
                    || self.cache.wire_body_visible != has_body
                    || self.cache.wire_body_text != displayed.text.text
                    || self.cache.wire_body_highlight_sig != highlight_sig
                {
                    let vis_changed = wire_init || self.cache.wire_body_visible != has_body;
                    self.cache.wire_body_visible = has_body;
                    self.cache.wire_body_text = displayed.text.text.clone();
                    self.cache.wire_body_highlight_sig = highlight_sig;
                    if !has_body {
                        if vis_changed {
                            let _ = window.set_layout_style(
                                self.wire_body,
                                ls().flex_grow(1.0).min_width(px(0.0)).display_none(),
                            );
                        }
                        let _ = window.set_text(self.wire_body, "");
                    } else {
                        if vis_changed {
                            let _ = window.set_layout_style(
                                self.wire_body,
                                ls().flex_grow(1.0).min_width(px(0.0)),
                            );
                        }
                        let spans = span_cache.get_or_build(
                            tweet.primary_post_id,
                            false,
                            tweet.content_rev,
                            translation_rev,
                            body_str,
                            &displayed.text.links,
                            filter,
                            highlight_sig,
                            theme,
                        );
                        let mut wire_style = theme.text_style(TextRole::Body, p.text_primary);
                        wire_style.wrap = TextWrap::Word;
                        wire_style.max_lines = Some(2);
                        wire_style.overflow = TextOverflow::Ellipsis;
                        let mut wire_content =
                            TextContent::styled(displayed.text.text.clone(), wire_style);
                        wire_content.spans = spans;
                        window.set_text_content(self.wire_body, wire_content);
                    }
                    content_updated = true;
                }

                let media_count = displayed.media.len().min(4);
                if wire_init
                    || self.cache.wire_media_count != media_count
                    || (media_count > 0 && self.cache.wire_media_locale != locale)
                {
                    self.cache.wire_media_count = media_count;
                    self.cache.wire_media_locale = locale;
                    if media_count == 0 {
                        let _ = window.set_layout_style(self.wire_media_slot, ls().display_none());
                    } else {
                        let badge_txt = collapsed_media_label(&displayed.media, lang);
                        let _ =
                            window.set_layout_style(self.wire_media_slot, ls().flex_shrink(0.0));
                        self.wire_media_badge.set_content(
                            window,
                            badge_txt,
                            BadgeTone::Neutral,
                            theme,
                        );
                    }
                }

                self.cache.wire_initialized = true;
                self.cache.wire_bound_tweet_id = Some(tweet.outer_post_id);
                self.cache.wire_content_rev = tweet.content_rev;
                self.cache.wire_locale = locale;
            }
        }

        if content_updated {
            counters::bump_slot_content_update();
        }
    }

    pub fn update_relative_time_paint_only(
        &mut self,
        window: &mut Window,
        now_ms: i64,
        tweet: &IndexedTweet,
        zone: UtcOffset,
        lang: &LanguageState,
    ) -> bool {
        if self.parked || self.cache.bound_tweet_id != Some(tweet.outer_post_id) {
            return false;
        }
        if self.cache.time_display != TimeDisplayMode::Relative {
            return false;
        }
        let (displayed, _) = tweet.raw.displayed();
        let next_txt = format_relative_time(displayed.timestamp, now_ms, zone, lang.translate());
        match self.cache.layout_mode {
            FeedLayoutMode::Card => {
                if next_txt == self.cache.card_time_text {
                    return false;
                }
                self.cache.card_time_text = next_txt.clone();
                let _ = window.set_text_paint_only(self.time_node, next_txt);
            }
            FeedLayoutMode::CompactWire => {
                if next_txt == self.cache.wire_time_text {
                    return false;
                }
                self.cache.wire_time_text = next_txt.clone();
                let _ = window.set_text_paint_only(self.wire_time, next_txt);
            }
        }
        counters::bump_relative_time_paint_update();
        true
    }

    pub fn swap_media_url(
        &mut self,
        window: &mut Window,
        url: &str,
        entry: &MediaEntry,
        theme: &Theme,
    ) -> bool {
        if self.parked || self.cache.bound_tweet_id.is_none() {
            return false;
        }
        let mut swapped = false;
        match self.cache.layout_mode {
            FeedLayoutMode::Card => {
                if self.cache.card_avatar_url.as_deref() == Some(url)
                    && let MediaEntry::Ready { resource_id, image } = entry
                    && self.cache.card_avatar_ready != Some(*resource_id)
                {
                    self.cache.card_avatar_ready = Some(*resource_id);
                    let content = ImageContent::new(*resource_id, Arc::clone(image))
                        .with_fit(ImageFit::Cover);
                    window.set_image(self.avatar_img, content);
                    let _ = window.set_visual_style(
                        self.avatar_img,
                        VisualStyle::default()
                            .with_radius(theme.radius.pill)
                            .with_opacity(1.0),
                    );
                    let _ = window.set_visual_style(
                        self.avatar_initials,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    counters::bump_media_swap();
                    swapped = true;
                }
                if self.cache.quote_avatar_url.as_deref() == Some(url)
                    && let MediaEntry::Ready { resource_id, image } = entry
                    && self.cache.quote_avatar_ready != Some(*resource_id)
                {
                    self.cache.quote_avatar_ready = Some(*resource_id);
                    let content = ImageContent::new(*resource_id, Arc::clone(image))
                        .with_fit(ImageFit::Cover);
                    window.set_image(self.quote_avatar_img, content);
                    let _ = window.set_visual_style(
                        self.quote_avatar_img,
                        VisualStyle::default()
                            .with_radius(theme.radius.pill)
                            .with_opacity(1.0),
                    );
                    let _ = window.set_visual_style(
                        self.quote_avatar_initials,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    counters::bump_media_swap();
                    swapped = true;
                }
                for idx in 0..4 {
                    if self.cache.media_urls[idx].as_deref() == Some(url) {
                        let tile = &self.media_tiles[idx];
                        match entry {
                            MediaEntry::Ready { resource_id, image } => {
                                if self.cache.media_states[idx]
                                    != MediaTileState::Ready(*resource_id)
                                {
                                    let prev = self.cache.media_states[idx];
                                    self.cache.media_states[idx] =
                                        MediaTileState::Ready(*resource_id);
                                    let content =
                                        ImageContent::new(*resource_id, Arc::clone(image))
                                            .with_fit(ImageFit::Cover);
                                    window.set_image(tile.image_node, content);
                                    let _ = window.set_visual_style(
                                        tile.image_node,
                                        VisualStyle::default()
                                            .with_radius(theme.radius.base)
                                            .with_opacity(1.0),
                                    );
                                    if prev == MediaTileState::Failed {
                                        let _ = window
                                            .set_layout_style(tile.retry_slot, ls().display_none());
                                    }
                                    counters::bump_media_swap();
                                    swapped = true;
                                }
                            }
                            MediaEntry::Failed => {
                                if self.cache.media_states[idx] != MediaTileState::Failed {
                                    self.cache.media_states[idx] = MediaTileState::Failed;
                                    let _ = window.set_layout_style(
                                        tile.retry_slot,
                                        ls().width_percent(1.0)
                                            .height_percent(1.0)
                                            .align_center()
                                            .justify_center(),
                                    );
                                    swapped = true;
                                }
                            }
                            MediaEntry::Loading => {}
                        }
                    }
                }
            }
            FeedLayoutMode::CompactWire => {
                if self.cache.wire_avatar_url.as_deref() == Some(url)
                    && let MediaEntry::Ready { resource_id, image } = entry
                    && self.cache.wire_avatar_ready != Some(*resource_id)
                {
                    self.cache.wire_avatar_ready = Some(*resource_id);
                    let content = ImageContent::new(*resource_id, Arc::clone(image))
                        .with_fit(ImageFit::Cover);
                    window.set_image(self.wire_avatar_img, content);
                    let _ = window.set_visual_style(
                        self.wire_avatar_img,
                        VisualStyle::default()
                            .with_radius(theme.radius.pill)
                            .with_opacity(1.0),
                    );
                    let _ = window.set_visual_style(
                        self.wire_avatar_initials,
                        VisualStyle::default().with_opacity(0.0),
                    );
                    counters::bump_media_swap();
                    swapped = true;
                }
            }
        }
        swapped
    }

    fn sync_card_avatar_image(
        &mut self,
        window: &mut Window,
        avatar_url: Option<&str>,
        media_cache: &MediaCache,
        pill_radius: LogicalPx,
    ) {
        let entry = avatar_url.and_then(|u| media_cache.get(u));
        let ready = match entry {
            Some(MediaEntry::Ready { resource_id, image }) => {
                Some((*resource_id, Arc::clone(image)))
            }
            _ => None,
        };
        let next_rid = ready.as_ref().map(|(rid, _)| *rid);
        let url_same = self.cache.card_avatar_url.as_deref() == avatar_url;
        if url_same && self.cache.card_avatar_ready == next_rid {
            return;
        }
        if !url_same {
            self.cache.card_avatar_url = avatar_url.map(SmolStr::new);
        }
        self.cache.card_avatar_ready = next_rid;
        if let Some((rid, img)) = ready {
            let content = ImageContent::new(rid, img).with_fit(ImageFit::Cover);
            window.set_image(self.avatar_img, content);
            let _ = window.set_visual_style(
                self.avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(1.0),
            );
            let _ = window.set_visual_style(
                self.avatar_initials,
                VisualStyle::default().with_opacity(0.0),
            );
        } else {
            let ph = placeholder_content(ImageFit::Cover);
            window.set_image(self.avatar_img, ph);
            let _ = window.set_visual_style(
                self.avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(0.0),
            );
            let _ = window.set_visual_style(
                self.avatar_initials,
                VisualStyle::default().with_opacity(1.0),
            );
        }
    }

    fn sync_wire_avatar_image(
        &mut self,
        window: &mut Window,
        avatar_url: Option<&str>,
        media_cache: &MediaCache,
        pill_radius: LogicalPx,
    ) {
        let entry = avatar_url.and_then(|u| media_cache.get(u));
        let ready = match entry {
            Some(MediaEntry::Ready { resource_id, image }) => {
                Some((*resource_id, Arc::clone(image)))
            }
            _ => None,
        };
        let next_rid = ready.as_ref().map(|(rid, _)| *rid);
        let url_same = self.cache.wire_avatar_url.as_deref() == avatar_url;
        if url_same && self.cache.wire_avatar_ready == next_rid {
            return;
        }
        if !url_same {
            self.cache.wire_avatar_url = avatar_url.map(SmolStr::new);
        }
        self.cache.wire_avatar_ready = next_rid;
        if let Some((rid, img)) = ready {
            let content = ImageContent::new(rid, img).with_fit(ImageFit::Cover);
            window.set_image(self.wire_avatar_img, content);
            let _ = window.set_visual_style(
                self.wire_avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(1.0),
            );
            let _ = window.set_visual_style(
                self.wire_avatar_initials,
                VisualStyle::default().with_opacity(0.0),
            );
        } else {
            let ph = placeholder_content(ImageFit::Cover);
            window.set_image(self.wire_avatar_img, ph);
            let _ = window.set_visual_style(
                self.wire_avatar_img,
                VisualStyle::default()
                    .with_radius(pill_radius)
                    .with_opacity(0.0),
            );
            let _ = window.set_visual_style(
                self.wire_avatar_initials,
                VisualStyle::default().with_opacity(1.0),
            );
        }
    }

    fn sync_translation(
        &mut self,
        window: &mut Window,
        entry: Option<&crate::translate::TranslationEntry>,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let p = theme.palette;
        let sp = theme.spacing;
        let Some(entry) = entry else {
            let _ = window.set_layout_style(self.translation_box, ls().display_none());
            let _ = window.set_layout_style(self.quote_translation_text, ls().display_none());
            return;
        };

        let _ = window.set_layout_style(
            self.translation_box,
            col_g(sp.xxs.0)
                .width_percent(1.0)
                .padding(LogicalEdges::xy(sp.sm, sp.xs)),
        );
        match &entry.status {
            TranslationStatus::Loading => {
                let _ = window.set_layout_style(self.translation_toggle_slot, ls().display_none());
                let _ = window.set_layout_style(self.translation_retry_slot, ls().display_none());
                let _ = window.set_layout_style(self.translation_text, ls().width_percent(1.0));
                let _ = window.set_text(
                    self.translation_text,
                    lang.text("widget.x_feed.translating"),
                );
                window.set_text_color(self.translation_text, p.text_muted);
                let _ = window.set_layout_style(self.quote_translation_text, ls().display_none());
            }
            TranslationStatus::Failed(err) => {
                let _ = window.set_layout_style(self.translation_toggle_slot, ls().display_none());
                let _ = window.set_layout_style(self.translation_retry_slot, ls().flex_shrink(0.0));
                let _ = self
                    .translation_retry_btn
                    .set_label(window, lang.text("common.retry"));
                let _ = window.set_layout_style(self.translation_text, ls().width_percent(1.0));
                let _ = window.set_text(self.translation_text, err.clone());
                window.set_text_color(self.translation_text, p.danger);
                let _ = window.set_layout_style(self.quote_translation_text, ls().display_none());
            }
            TranslationStatus::Ready { main, quote } => {
                let _ =
                    window.set_layout_style(self.translation_toggle_slot, ls().flex_shrink(0.0));
                let _ = window.set_layout_style(self.translation_retry_slot, ls().display_none());
                let toggle_lbl = if entry.collapsed {
                    lang.text("widget.x_feed.show_translation")
                } else {
                    lang.text("widget.x_feed.show_original")
                };
                let _ = self.translation_toggle_btn.set_label(window, toggle_lbl);
                if entry.collapsed {
                    let _ = window.set_layout_style(self.translation_text, ls().display_none());
                    let _ =
                        window.set_layout_style(self.quote_translation_text, ls().display_none());
                } else {
                    let _ = window.set_layout_style(self.translation_text, ls().width_percent(1.0));
                    let _ = window.set_text(self.translation_text, main.clone());
                    window.set_text_color(self.translation_text, p.text_secondary);
                    if let Some(qt) = quote
                        && !qt.is_empty()
                    {
                        let _ = window
                            .set_layout_style(self.quote_translation_text, ls().width_percent(1.0));
                        let _ = window.set_text(self.quote_translation_text, qt.clone());
                    } else {
                        let _ = window
                            .set_layout_style(self.quote_translation_text, ls().display_none());
                    }
                }
            }
        }
    }

    fn sync_card_media(
        &mut self,
        window: &mut Window,
        media: &[TweetMediaItem],
        flags: (MediaDisplayMode, bool),
        media_cache: &MediaCache,
        lang: &LanguageState,
        theme: &Theme,
    ) {
        let (media_display, card_dirty) = flags;
        let locale = lang.current();
        let count = media.len().min(4);
        let count_changed = card_dirty
            || self.cache.media_count != count
            || self.cache.media_display != media_display;

        if count == 0 {
            if count_changed {
                self.cache.media_count = 0;
                self.cache.media_display = media_display;
                let _ = window.set_layout_style(self.media_collapsed_btn_slot, ls().display_none());
                let _ = window.set_layout_style(self.media_grid_root, ls().display_none());
                for idx in 0..4 {
                    self.cache.media_urls[idx] = None;
                    self.cache.media_kinds[idx] = None;
                    self.cache.media_states[idx] = MediaTileState::Hidden;
                }
            }
            return;
        }

        if media_display == MediaDisplayMode::Collapsed {
            if count_changed || self.cache.card_locale != locale {
                let badge_txt = collapsed_media_label(media, lang);
                self.cache.media_count = count;
                self.cache.media_display = media_display;
                let _ =
                    window.set_layout_style(self.media_collapsed_btn_slot, ls().flex_shrink(0.0));
                let _ = self.media_collapsed_btn.set_label(window, badge_txt);
                let _ = window.set_layout_style(self.media_grid_root, ls().display_none());
            }
            return;
        }

        self.cache.media_count = count;
        self.cache.media_display = media_display;
        if count_changed {
            let _ = window.set_layout_style(self.media_collapsed_btn_slot, ls().display_none());
            let _ = window.set_layout_style(
                self.media_grid_root,
                col_g(6.0)
                    .width_percent(1.0)
                    .max_size(px(420.0), px(f32::INFINITY)),
            );
            let bottom_lay = if count > 2 {
                row_c(6.0).width_percent(1.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(self.media_row_bottom, bottom_lay);
        }

        let base_h: f32 = 156.0;
        let tile_h = match count {
            1 => base_h,
            2 => (base_h * 0.85).max(96.0),
            _ => (base_h * 0.62).max(84.0),
        };

        for idx in 0..4 {
            let tile = &mut self.media_tiles[idx];
            let Some(item) = media.get(idx) else {
                if self.cache.media_states[idx] != MediaTileState::Hidden {
                    self.cache.media_states[idx] = MediaTileState::Hidden;
                    self.cache.media_urls[idx] = None;
                    self.cache.media_kinds[idx] = None;
                    let _ = window.set_layout_style(tile.box_node, ls().display_none());
                }
                continue;
            };
            let url_str = item.preview_url.as_str();
            let has_url = !url_str.is_empty();
            let cached = has_url.then(|| media_cache.get(url_str)).flatten();
            let next_state = match cached {
                Some(MediaEntry::Ready { resource_id, .. }) => MediaTileState::Ready(*resource_id),
                Some(MediaEntry::Failed) => MediaTileState::Failed,
                _ => MediaTileState::Loading,
            };

            if count_changed || self.cache.media_states[idx] == MediaTileState::Hidden {
                let _ = window.set_layout_style(
                    tile.box_node,
                    ls().flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height(px(tile_h))
                        .overflow_hidden(),
                );
            }

            if self.cache.media_kinds[idx] != Some(item.kind) || self.cache.card_locale != locale {
                self.cache.media_kinds[idx] = Some(item.kind);
                match item.kind {
                    TweetMediaKind::Image => {
                        let _ = window.set_layout_style(tile.kind_badge_slot, ls().display_none());
                    }
                    TweetMediaKind::Video => {
                        let _ = window.set_layout_style(
                            tile.kind_badge_slot,
                            ls().absolute().inset_xy(px(6.0), px(6.0)),
                        );
                        tile.kind_badge.set_content(
                            window,
                            lang.text("widget.x_feed.media_video_badge"),
                            BadgeTone::Neutral,
                            theme,
                        );
                    }
                    TweetMediaKind::Gif => {
                        let _ = window.set_layout_style(
                            tile.kind_badge_slot,
                            ls().absolute().inset_xy(px(6.0), px(6.0)),
                        );
                        tile.kind_badge.set_content(
                            window,
                            lang.text("widget.x_feed.media_gif_badge"),
                            BadgeTone::Neutral,
                            theme,
                        );
                    }
                }
            }

            let url_owned = has_url.then(|| item.preview_url.clone());
            if self.cache.media_urls[idx] != url_owned || self.cache.media_states[idx] != next_state
            {
                self.cache.media_urls[idx] = url_owned;
                self.cache.media_states[idx] = next_state;
                match cached {
                    Some(MediaEntry::Ready { resource_id, image }) => {
                        let content = ImageContent::new(*resource_id, Arc::clone(image))
                            .with_fit(ImageFit::Cover);
                        window.set_image(tile.image_node, content);
                        let _ = window.set_visual_style(
                            tile.image_node,
                            VisualStyle::default()
                                .with_radius(theme.radius.base)
                                .with_opacity(1.0),
                        );
                        let _ = window.set_layout_style(tile.retry_slot, ls().display_none());
                    }
                    Some(MediaEntry::Failed) => {
                        window.set_image(tile.image_node, placeholder_content(ImageFit::Cover));
                        let _ = window.set_visual_style(
                            tile.image_node,
                            VisualStyle::default()
                                .with_radius(theme.radius.base)
                                .with_opacity(0.0),
                        );
                        let _ = window.set_layout_style(
                            tile.retry_slot,
                            ls().width_percent(1.0)
                                .height_percent(1.0)
                                .align_center()
                                .justify_center(),
                        );
                        let _ = tile.retry_btn.set_label(window, lang.text("common.retry"));
                    }
                    _ => {
                        window.set_image(tile.image_node, placeholder_content(ImageFit::Cover));
                        let _ = window.set_visual_style(
                            tile.image_node,
                            VisualStyle::default()
                                .with_radius(theme.radius.base)
                                .with_opacity(0.0),
                        );
                        let _ = window.set_layout_style(tile.retry_slot, ls().display_none());
                    }
                }
            }
        }
    }

    fn sync_quote(
        &mut self,
        window: &mut Window,
        quote: (Option<&TweetItem>, Option<&AuthorProfile>, bool),
        filter: &CompiledFilter,
        quote_highlight_sig: u64,
        media_cache: &MediaCache,
        theme: &Theme,
        revs: (u32, u32),
        span_cache: &mut RichSpanCache,
    ) {
        let (content_rev, translation_rev) = revs;
        let (quoted, quote_author, tweet_changed) = quote;
        let p = theme.palette;
        let sp = theme.spacing;
        let Some(q) = quoted else {
            if tweet_changed || self.cache.quote_present {
                self.cache.quote_present = false;
                self.cache.quote_avatar_url = None;
                self.cache.quote_avatar_ready = None;
                let _ = window.set_layout_style(self.quote_card, ls().display_none());
            }
            return;
        };

        if tweet_changed || !self.cache.quote_present {
            self.cache.quote_present = true;
            let _ = window.set_layout_style(
                self.quote_card,
                col_g(sp.xxs.0)
                    .width_percent(1.0)
                    .padding(LogicalEdges::all(sp.sm)),
            );
        }

        let q_name = quote_author.map(author_label).unwrap_or("");
        let q_handle_str = quote_author.map(|a| a.username.as_str()).unwrap_or("");
        let q_verified = quote_author.is_some_and(|a| a.verified);
        let q_avatar_url = quote_author
            .filter(|a| !a.avatar_url.is_empty())
            .map(|a| a.avatar_url.clone());

        if tweet_changed || self.cache.quote_author.as_str() != q_name {
            self.cache.quote_author = q_name.into();
            let _ = window.set_text(self.quote_author, q_name);
            let _ = window.set_text(self.quote_avatar_initials, author_initials(q_name));
        }
        let q_handle = format_smolstr!("@{q_handle_str}");
        if tweet_changed || self.cache.quote_handle != q_handle {
            self.cache.quote_handle = q_handle.clone();
            let _ = window.set_text(self.quote_handle, q_handle);
        }
        if tweet_changed || self.cache.quote_verified != q_verified {
            self.cache.quote_verified = q_verified;
            let lay = if q_verified {
                ls().flex_shrink(0.0)
            } else {
                ls().flex_shrink(0.0).display_none()
            };
            let _ = window.set_layout_style(self.quote_verified_slot, lay);
        }

        let q_ready = q_avatar_url
            .as_deref()
            .and_then(|u| media_cache.get(u))
            .and_then(|e| match e {
                MediaEntry::Ready { resource_id, image } => Some((*resource_id, Arc::clone(image))),
                _ => None,
            });
        let q_rid = q_ready.as_ref().map(|(r, _)| *r);
        if self.cache.quote_avatar_url != q_avatar_url || self.cache.quote_avatar_ready != q_rid {
            self.cache.quote_avatar_url = q_avatar_url;
            self.cache.quote_avatar_ready = q_rid;
            if let Some((rid, img)) = q_ready {
                window.set_image(
                    self.quote_avatar_img,
                    ImageContent::new(rid, img).with_fit(ImageFit::Cover),
                );
                let _ = window.set_visual_style(
                    self.quote_avatar_img,
                    VisualStyle::default()
                        .with_radius(theme.radius.pill)
                        .with_opacity(1.0),
                );
                let _ = window.set_visual_style(
                    self.quote_avatar_initials,
                    VisualStyle::default().with_opacity(0.0),
                );
            } else {
                window.set_image(self.quote_avatar_img, placeholder_content(ImageFit::Cover));
                let _ = window.set_visual_style(
                    self.quote_avatar_img,
                    VisualStyle::default()
                        .with_radius(theme.radius.pill)
                        .with_opacity(0.0),
                );
                let _ = window.set_visual_style(
                    self.quote_avatar_initials,
                    VisualStyle::default().with_opacity(1.0),
                );
            }
        }

        if tweet_changed
            || self.cache.quote_text != q.text.text
            || self.cache.quote_highlight_sig != quote_highlight_sig
        {
            self.cache.quote_text = q.text.text.clone();
            self.cache.quote_highlight_sig = quote_highlight_sig;
            let mut q_style = theme.text_style(TextRole::Body, p.text_primary);
            q_style.wrap = TextWrap::Word;
            let mut content = TextContent::styled(q.text.text.clone(), q_style);
            content.spans = span_cache.get_or_build(
                q.tweet_id,
                true,
                content_rev,
                translation_rev,
                q.text.text.as_str(),
                &q.text.links,
                filter,
                quote_highlight_sig,
                theme,
            );
            window.set_text_content(self.quote_body, content);
        }
    }
}

pub struct SlotPool {
    slots: Vec<TweetSlotDom>,
    bound_ids: Vec<Option<u64>>,
    prev_ids: Vec<Option<u64>>,
    span_cache: RichSpanCache,
    actions: Rc<RefCell<Vec<SlotAction>>>,
}

impl SlotPool {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        rows_layer: NodeId,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<SlotAction>>>,
    ) -> Self {
        counters::bump_slot_pool_rebuild();
        let mut slots = Vec::with_capacity(POOL_CAPACITY);
        for i in 0..POOL_CAPACITY {
            slots.push(TweetSlotDom::mount(ctx, rows_layer, i, lang, &actions));
        }
        Self {
            slots,
            bound_ids: vec![None; POOL_CAPACITY],
            prev_ids: vec![None; POOL_CAPACITY],
            span_cache: RichSpanCache::new(),
            actions,
        }
    }

    pub fn slots(&self) -> &[TweetSlotDom] {
        &self.slots
    }

    pub fn slots_mut(&mut self) -> &mut [TweetSlotDom] {
        &mut self.slots
    }

    pub fn bind_slot(
        &mut self,
        slot_idx: usize,
        window: &mut Window,
        top_y: f32,
        args: SlotBindArgs<'_>,
    ) {
        if let Some(slot) = self.slots.get_mut(slot_idx) {
            slot.set_top_y(window, top_y);
            slot.bind(window, args, &mut self.span_cache);
        }
    }

    pub fn park_slot(&mut self, slot_idx: usize, window: &mut Window) {
        if let Some(slot) = self.slots.get_mut(slot_idx) {
            slot.park(window);
        }
        if let Some(id_slot) = self.bound_ids.get_mut(slot_idx) {
            *id_slot = None;
        }
    }

    pub fn bound_tweet_ids(&self) -> &[Option<u64>] {
        &self.bound_ids
    }

    pub fn prev_tweet_ids(&self) -> &[Option<u64>] {
        &self.prev_ids
    }

    pub fn snapshot_prev_ids(&mut self) {
        self.prev_ids.copy_from_slice(&self.bound_ids);
    }

    pub fn set_bound_id(&mut self, slot_idx: usize, tweet_id: Option<u64>) {
        if let Some(slot) = self.bound_ids.get_mut(slot_idx) {
            *slot = tweet_id;
        }
    }

    pub fn rekey_bound_tweet_id(&mut self, prev_id: u64, next_id: u64) {
        if prev_id == next_id {
            return;
        }
        for (idx, slot_id) in self.bound_ids.iter_mut().enumerate() {
            if *slot_id == Some(prev_id) {
                *slot_id = Some(next_id);
                if let Some(slot) = self.slots.get_mut(idx) {
                    slot.rekey_bound_tweet_id(prev_id, next_id);
                }
            }
        }
    }

    pub fn apply_flash_actions(
        &self,
        window: &mut Window,
        actions: &[XFeedSlotFlashAction],
        theme: &Theme,
    ) {
        let p = theme.palette;
        for (slot_index, action) in actions.iter().enumerate() {
            let Some(slot) = self.slots.get(slot_index) else {
                continue;
            };
            match *action {
                XFeedSlotFlashAction::TriggerFresh {
                    tier,
                    peak_opacity,
                    duration_s,
                } => {
                    let peak = match tier {
                        FlashTier::Priority => p.warning.with_opacity(peak_opacity),
                        FlashTier::Normal => p.accent.with_opacity(peak_opacity),
                    };
                    window.animate_color(
                        Some(slot.flash_bg()),
                        PropertyKind::Fill,
                        peak,
                        Color::TRANSPARENT,
                        duration_s,
                        Easing::EaseOut,
                        RepeatMode::Once,
                        0.0,
                    );
                }
                XFeedSlotFlashAction::TransferRemaining {
                    tier,
                    from_opacity,
                    remaining_s,
                } => {
                    let from = match tier {
                        FlashTier::Priority => p.warning.with_opacity(from_opacity),
                        FlashTier::Normal => p.accent.with_opacity(from_opacity),
                    };
                    window.animate_color(
                        Some(slot.flash_bg()),
                        PropertyKind::Fill,
                        from,
                        Color::TRANSPARENT,
                        remaining_s,
                        Easing::EaseOut,
                        RepeatMode::Once,
                        0.0,
                    );
                }
                XFeedSlotFlashAction::KeepRunning => {}
                XFeedSlotFlashAction::EnsureOff => {
                    window.cancel_node_animations(slot.flash_bg());
                    window.clear_motion_property(slot.flash_bg(), PropertyKind::Fill);
                }
            }
        }
    }

    pub fn hide_from(&mut self, window: &mut Window, start_slot: usize) {
        for idx in start_slot..self.slots.len() {
            self.slots[idx].hide(window);
            self.bound_ids[idx] = None;
        }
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

    pub fn drain_actions(&self) -> Vec<SlotAction> {
        std::mem::take(&mut *self.actions.borrow_mut())
    }
}

fn mount_media_tile(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    slot_index: usize,
    media_index: usize,
    lang: &LanguageState,
    actions: &Rc<RefCell<Vec<SlotAction>>>,
) -> MediaTileDom {
    let p = ctx.theme.palette;
    let rad = ctx.theme.radius;
    let box_node = ctx.mount_box(parent, ls().display_none(), bg_vis(p.input_well, rad.base));
    let image_node = ctx.mount_image(
        box_node,
        placeholder_content(ImageFit::Cover),
        ls().absolute().inset_all(px(0.0)),
        rad.base,
    );
    let _ = ctx.window.set_visual_style(
        image_node,
        VisualStyle::default()
            .with_radius(rad.base)
            .with_opacity(0.0),
    );
    set_pointer_transparent(ctx, image_node);

    let kind_badge_slot = mount_box_plain(ctx, box_node, ls().display_none());
    let kind_badge = Badge::new("")
        .tone(BadgeTone::Neutral)
        .mount(ctx, kind_badge_slot);
    set_pointer_transparent(ctx, kind_badge_slot);

    let retry_slot = mount_box_plain(ctx, box_node, ls().display_none());
    let act_retry = Rc::clone(actions);
    let retry_btn = Button::new(lang.text("common.retry"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Default)
        .mount_with(ctx, retry_slot, move || {
            act_retry
                .borrow_mut()
                .push(SlotAction::RetryMedia(slot_index, media_index));
        });

    MediaTileDom {
        box_node,
        image_node,
        kind_badge_slot,
        kind_badge,
        retry_slot,
        retry_btn,
    }
}

pub fn author_label(author: &AuthorProfile) -> &str {
    if author.display_name.is_empty() {
        author.username.as_str()
    } else {
        author.display_name.as_str()
    }
}

fn author_initials(name: &str) -> SmolStr {
    let mut chars = name.trim().chars();
    let mut out = String::with_capacity(4);
    if let Some(c1) = chars.next() {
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

fn collapsed_media_label(media: &[TweetMediaItem], lang: &LanguageState) -> SmolStr {
    if media.len() == 1 {
        match media[0].kind {
            TweetMediaKind::Video => lang.text("widget.x_feed.media_video_badge"),
            TweetMediaKind::Gif => lang.text("widget.x_feed.media_gif_badge"),
            TweetMediaKind::Image => {
                t!(
                    lang.translate(),
                    "widget.x_feed.media_photos_badge",
                    count = 1
                )
            }
        }
    } else {
        t!(
            lang.translate(),
            "widget.x_feed.media_photos_badge",
            count = media.len()
        )
    }
}

pub(crate) fn filter_highlight_signature(filter: &CompiledFilter) -> u64 {
    let mut h: u64 = 0x517c_c1b7_2722_0a95;
    for kw in &filter.highlight_needles {
        for b in kw.as_bytes() {
            h = h.wrapping_mul(0x1000_0000_01b3) ^ u64::from(*b);
        }
        h = h.wrapping_add(1);
    }
    h
}

fn translation_signature(entry: Option<&crate::translate::TranslationEntry>) -> u64 {
    let Some(e) = entry else {
        return 0;
    };
    let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
    h ^= u64::from(e.collapsed);
    match &e.status {
        TranslationStatus::Loading => h.wrapping_mul(31) ^ 1,
        TranslationStatus::Failed(err) => {
            h = h.wrapping_mul(31) ^ 2;
            for b in err.as_bytes() {
                h = h.wrapping_mul(131) ^ u64::from(*b);
            }
            h
        }
        TranslationStatus::Ready { main, quote } => {
            h = h.wrapping_mul(31) ^ 3;
            for b in main.as_bytes() {
                h = h.wrapping_mul(131) ^ u64::from(*b);
            }
            if let Some(q) = quote {
                for b in q.as_bytes() {
                    h = h.wrapping_mul(131) ^ u64::from(*b);
                }
            }
            h
        }
    }
}

fn build_rich_spans(
    text: &str,
    links: &[TweetTextLink],
    filter: &CompiledFilter,
    theme: &Theme,
) -> Vec<TextSpan> {
    let p = theme.palette;
    let highlights = find_highlight_ranges(text, &filter.highlight_needles);
    let merged = merge_links_and_highlights(text, links, &highlights);
    merged
        .into_iter()
        .map(|r| match r.kind {
            SpanKind::Link => TextSpan {
                start: r.start,
                end: r.end,
                color: Some(p.accent),
                font_weight: None,
                font_slant: None,
                underline: Some(true),
            },
            SpanKind::Highlight => TextSpan {
                start: r.start,
                end: r.end,
                color: Some(p.warning),
                font_weight: Some(600),
                font_slant: None,
                underline: None,
            },
            SpanKind::LinkAndHighlight => TextSpan {
                start: r.start,
                end: r.end,
                color: Some(p.warning),
                font_weight: Some(600),
                font_slant: None,
                underline: Some(true),
            },
        })
        .collect()
}

pub fn hit_test_text_link<'a>(
    text_node: NodeId,
    pt: ui::math::LogicalPoint,
    links: &'a [TweetTextLink],
    window: &Window,
    shaper: &mut ui::text::shaper::TextShaper,
) -> Option<&'a str> {
    if links.is_empty() {
        return None;
    }
    let rect = window.node_screen_rect(text_node);
    if rect.size.width.0 <= 0.0
        || rect.size.height.0 <= 0.0
        || pt.x.0 < rect.origin.x.0
        || pt.x.0 > rect.origin.x.0 + rect.size.width.0
        || pt.y.0 < rect.origin.y.0
        || pt.y.0 > rect.origin.y.0 + rect.size.height.0
    {
        return None;
    }
    let byte_idx = window.text_byte_index_at(text_node, pt, shaper)?;
    links
        .iter()
        .find(|l| byte_idx >= l.range.start && byte_idx < l.range.end)
        .map(|l| l.url.as_str())
}
