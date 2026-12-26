use std::{
    cell::{Cell, RefCell},
    hash::{Hash, Hasher},
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use ahash::AHasher;
use bytes::Bytes;
use data_core::time::UnixMillis;
use i18n::{locale::Locale, t, translate::Translate};
use kytrix_model::domains::XMedia;
use market_model::instrument::ListingKey;
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    chart::ChartContent,
    color::Color,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalPoint, LogicalPx, LogicalSize, clamp_f32, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::{
        Cursor, InheritValue, InheritedPatch, LayoutStyle, NodeStateStyle, StateStyleTarget,
        VisualStyle,
    },
    text::shaper::{TextAlign, TextContent, TextOverflow, TextShaper, TextStyle, TextWrap},
    theme::{ControlSize, MarketColorScheme, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};

use crate::{
    clock::{LocalDate, format_day_header, format_day_mon_date, format_hms_parts, local_today},
    config::XFeedConfig,
    engine::{
        DisplayRow, IndexedPost, RowSlotKey, StickyDayHeaderState, XFeedEngine, exact_height_key,
        quantize_width_px,
    },
    entities::{MAX_ROW_CHIPS, PostEntity},
    flash::{XFeedFlashTracker, XFeedSlotFlashAction},
    market::{MarketFeedController, format_change_pct, format_spot_price},
    media::{
        MediaController, MediaTier, avatar_palette_index, initials_monogram, is_blocked_media_url,
    },
    sparkline::{SparklineCache, SparklineSlot},
    text::{
        AUTHOR_ROW_HEIGHT_PX, CHIPS_ROW_HEIGHT_PX, DAY_HEADER_HEIGHT_PX, DOCK_DIVIDER_PX,
        GUTTER_BADGE_GAP_PX, GUTTER_BADGE_H_PX, GUTTER_BADGES_TOP_GAP_PX, MAX_BODY_LINES,
        MAX_GUTTER_KEYWORD_BADGES, MAX_QUOTE_LINES, MIN_CENTER_WIDTH_PX, OVERSCAN_ROWS,
        QUOTE_AUTHOR_HEIGHT_PX, QUOTE_CARD_PAD_X_PX, QUOTE_CARD_PAD_Y_PX, REPOST_BANNER_HEIGHT_PX,
        ROW_DIVIDER_PX, ROW_H_GAP_PX, ROW_PAD_X_PX, ROW_PAD_Y_PX, ROW_V_GAP_PX, RichTextPalette,
        RowMeasureInput, RowShapeFlags, RowShapeKey, SPARKLINE_CHART_H_PX, SPARKLINE_CHART_W_PX,
        SPARKLINE_RAIL_W_PX, THUMBNAIL_HEIGHT_PX, THUMBNAIL_MAX_WIDTH_PX, TIMESTAMP_GUTTER_W_PX,
        build_rich_text_spans, compute_dock_width, compute_row_columns, measure_row_height_exact,
        post_display_parts, post_effective_media,
    },
    translation::XFeedTranslationController,
    ui_types::{EmptyViewKind, InspectorPresentation, XFeedUiAction},
};

pub const MAX_SLOT_POOL: usize = 40;
const PARK_OFFSCREEN_Y: f32 = -10_000.0;
const AVATAR_SIZE_PX: f32 = 20.0;
const SPARKLINE_RAIL_PAD_X_PX: f32 = 4.0;
const SPARKLINE_HEADER_H_PX: f32 = 16.0;
const SPARKLINE_HEADER_GAP_PX: f32 = 2.0;
const SPARKLINE_PLOT_REL_Y_PX: f32 = ROW_PAD_Y_PX + SPARKLINE_HEADER_H_PX + SPARKLINE_HEADER_GAP_PX;
const PLACEHOLDER_IMAGE_RESOURCE_ID: u32 = 0xFC3F_FFFF;
const MIN_ROW_POOL_ESTIMATE_H_PX: f32 = 63.0;
const JUMP_PILL_TOP_INSET_PX: f32 = DAY_HEADER_HEIGHT_PX + 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XFeedRenderCounters {
    pub toolbar_rebuilds: u64,
    pub slot_pool_rebuilds: u64,
    pub slot_layout_mutations: u64,
    pub slot_content_updates: u64,
    pub sticky_header_rebuilds: u64,
    pub inspector_rebuilds: u64,
    pub popover_rebuilds: u64,
    pub sparkline_rebuilds: u64,
    pub motion_only_frames: u64,
    pub shaper_cache_hits: u64,
    pub shaper_cache_misses: u64,
}

thread_local! {
    static X_FEED_COUNTERS: Cell<XFeedRenderCounters> = const {
        Cell::new(XFeedRenderCounters {
            toolbar_rebuilds: 0,
            slot_pool_rebuilds: 0,
            slot_layout_mutations: 0,
            slot_content_updates: 0,
            sticky_header_rebuilds: 0,
            inspector_rebuilds: 0,
            popover_rebuilds: 0,
            sparkline_rebuilds: 0,
            motion_only_frames: 0,
            shaper_cache_hits: 0,
            shaper_cache_misses: 0,
        })
    };
}

pub(crate) fn bump_counter(f: impl FnOnce(&mut XFeedRenderCounters)) {
    X_FEED_COUNTERS.with(|cell| {
        let mut c = cell.get();
        f(&mut c);
        cell.set(c);
    });
}

pub fn x_feed_render_counters() -> XFeedRenderCounters {
    X_FEED_COUNTERS.with(Cell::get)
}

pub fn reset_x_feed_render_counters() {
    X_FEED_COUNTERS.with(|cell| cell.set(XFeedRenderCounters::default()));
}

pub struct FeedSyncArgs<'a> {
    pub theme: &'a Arc<Theme>,
    pub locale: Locale,
    pub tr: &'a Translate,
    pub engine: &'a XFeedEngine,
    pub config: &'a XFeedConfig,
    pub market: &'a MarketFeedController,
    pub media: &'a MediaController,
    pub translation: &'a XFeedTranslationController,
    pub selected_post_id: Option<u64>,
    pub search_needle_lower: &'a str,
    pub scroll_y: f32,
    pub feed_w: f32,
    pub vp_h: f32,
    pub now_ms: UnixMillis,
    pub tz_offset: UtcOffset,
    pub empty_kind: Option<EmptyViewKind>,
    pub unseen_above_count: usize,
    pub unseen_starred_count: usize,
}

pub struct ShapeReconcileArgs<'a> {
    pub config: &'a XFeedConfig,
    pub translation: &'a XFeedTranslationController,
    pub theme: &'a Theme,
    pub locale: Locale,
    pub feed_w: f32,
    pub vp_h: f32,
    pub scale: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitoredContextAccount {
    pub user_id: u64,
    pub handle: SmolStr,
    pub is_focused: bool,
    pub is_starred: bool,
    pub is_muted: bool,
}

pub struct ContextMenuArgs {
    pub post_id: u64,
    pub monitored_account: Option<MonitoredContextAccount>,
    pub pos: LogicalPoint,
}

fn highlight_keywords_signature(keywords: &[SmolStr]) -> u64 {
    let mut hasher = AHasher::default();
    keywords.len().hash(&mut hasher);
    for kw in keywords {
        kw.as_str().hash(&mut hasher);
    }
    hasher.finish()
}

fn join_keywords_tooltip(keywords: &[&str]) -> SmolStr {
    let cap: usize = keywords.iter().map(|k| k.len() + 2).sum();
    let mut out = String::with_capacity(cap);
    for (idx, kw) in keywords.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(kw);
    }
    SmolStr::new(out)
}

fn transparent_placeholder_image() -> ImageContent {
    static PLACEHOLDER: OnceLock<Arc<DecodedImage>> = OnceLock::new();
    let img = PLACEHOLDER.get_or_init(|| {
        Arc::new(DecodedImage::from_linear_premul_srgba8(
            1,
            1,
            Bytes::from_static(&[0, 0, 0, 0]),
        ))
    });
    ImageContent::new(
        ResourceId {
            0: PLACEHOLDER_IMAGE_RESOURCE_ID,
        },
        Arc::clone(img),
    )
    .with_fit(ImageFit::Cover)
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

fn bg_vis(bg: Color, r: LogicalPx) -> VisualStyle {
    VisualStyle::default().with_background(bg).with_radius(r)
}

fn mount_box_plain(ui: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ui.mount_box(parent, layout, VisualStyle::default())
}

fn set_pointer_transparent(window: &mut Window, node: NodeId, transparent: bool) {
    window.set_pointer_transparent(node, transparent);
}

fn set_cursor(window: &mut Window, node: NodeId, cursor: Cursor) {
    let _ = window.merge_inherited_patch(
        node,
        InheritedPatch {
            cursor: InheritValue::Value(cursor),
            ..Default::default()
        },
    );
}

fn is_activate(ev: &RoutedEvent) -> bool {
    matches!(
        ev,
        RoutedEvent::Click {
            button: PointerButton::Primary,
            ..
        } | RoutedEvent::KeyDown {
            key: KeyCode::Enter | KeyCode::Space,
            ..
        }
    )
}

fn same_tabular_shape(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.is_ascii()
        && b.is_ascii()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| (x.is_ascii_digit() && y.is_ascii_digit()) || x == y)
}

fn set_paint_text_style_and_text(
    window: &mut Window,
    node: NodeId,
    text: SmolStr,
    style: TextStyle,
) {
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.text = text;
    content.spans.clear();
    content.style_override = Some(style);
    content.version = content.version.wrapping_add(1);
    window.set_text_content_paint_only(node, content);
}

fn set_layout_text_style_and_text(
    window: &mut Window,
    node: NodeId,
    text: SmolStr,
    style: TextStyle,
) {
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.text = text;
    content.spans.clear();
    content.style_override = Some(style);
    content.version = content.version.wrapping_add(1);
    window.set_text_content(node, content);
}

fn set_text_smart_plain(window: &mut Window, node: NodeId, prev_text: &str, next_text: SmolStr) {
    if !prev_text.is_empty() && same_tabular_shape(prev_text, next_text.as_str()) {
        window.set_text_paint_only(node, next_text);
    } else {
        window.set_text(node, next_text);
    }
}

struct RichTextRenderSpec<'a> {
    search_needle_lower: &'a str,
    highlight_keywords: &'a [SmolStr],
    colors: RichTextPalette,
    style: TextStyle,
}

fn set_rich_text_paint_only(
    window: &mut Window,
    node: NodeId,
    text: SmolStr,
    spec: &RichTextRenderSpec<'_>,
) {
    let spans = build_rich_text_spans(
        text.as_str(),
        spec.search_needle_lower,
        spec.highlight_keywords,
        spec.colors,
    );
    let content = TextContent {
        text,
        spans,
        style_override: Some(spec.style.clone()),
        version: window
            .text_content(node)
            .map_or(1, |c| c.version.wrapping_add(1)),
    };
    window.set_text_content_paint_only(node, content);
}

fn set_chip_text_smart(
    window: &mut Window,
    node: NodeId,
    prev_text: &str,
    next_text: SmolStr,
    style: TextStyle,
    style_changed: bool,
) {
    if !style_changed && same_tabular_shape(prev_text, next_text.as_str()) {
        window.set_text_paint_only(node, next_text);
        return;
    }
    let content = TextContent {
        text: next_text,
        spans: Vec::new(),
        style_override: Some(style),
        version: window
            .text_content(node)
            .map_or(1, |c| c.version.wrapping_add(1)),
    };
    if same_tabular_shape(prev_text, content.text.as_str()) {
        window.set_text_content_paint_only(node, content);
    } else {
        window.set_text_content(node, content);
    }
}

fn row_item_state_style(theme: &Theme, selected: bool) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    if selected {
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(p.control))
            .with_hover(StateStyleTarget::default().with_fill(p.control_hover))
            .with_pressed(StateStyleTarget::default().with_fill(p.control_press))
            .with_focused(StateStyleTarget::default().with_fill(p.control))
            .with_durations(m.hover_duration_s, m.press_duration_s)
    } else {
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
            .with_focused(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_durations(m.hover_duration_s, m.press_duration_s)
    }
}

fn interactive_chip_state_style(theme: &Theme, rest_bg: Color) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest_bg))
        .with_hover(StateStyleTarget::default().with_fill(p.control_hover))
        .with_pressed(StateStyleTarget::default().with_fill(p.control_press))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn sparkline_hit_state_style(theme: &Theme) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
        .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
        .with_pressed(StateStyleTarget::default().with_fill(p.active_veil))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn display_row_matches_key(row: &DisplayRow, key: RowSlotKey) -> bool {
    row.slot_key() == key
}

fn quote_polarity_colors(theme: &Theme, change_pct: Option<f64>) -> (Color, Color) {
    let p = theme.palette;
    match change_pct {
        Some(v) if v.is_finite() && v > 0.005 => (p.market_up, p.market_up_soft),
        Some(v) if v.is_finite() && v < -0.005 => (p.market_down, p.market_down_soft),
        _ => (p.accent, p.accent_soft),
    }
}

fn spark_pct_color(theme: &Theme, change_pct: Option<f64>) -> Color {
    let p = theme.palette;
    match change_pct {
        Some(v) if v.is_finite() && v > 0.005 => p.market_up,
        Some(v) if v.is_finite() && v < -0.005 => p.market_down,
        _ => p.text_muted,
    }
}

fn first_media_preview_url(media: &XMedia) -> &str {
    match media {
        XMedia::Image { image_url, .. } => image_url.as_str(),
        XMedia::Video { thumbnail_url, .. } => thumbnail_url.as_str(),
        XMedia::Gif { image_url, .. } => image_url.as_str(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ThumbBadgeMode {
    Hidden,
    MoreCount(usize, bool),
    Video,
    Gif,
}

fn resolve_thumb_badge(media: &[XMedia]) -> ThumbBadgeMode {
    let Some(first) = media.first() else {
        return ThumbBadgeMode::Hidden;
    };
    let is_video = matches!(first, XMedia::Video { .. });
    if media.len() > 1 {
        return ThumbBadgeMode::MoreCount(media.len() - 1, is_video);
    }
    match first {
        XMedia::Video { .. } => ThumbBadgeMode::Video,
        XMedia::Gif { .. } => ThumbBadgeMode::Gif,
        XMedia::Image { .. } => ThumbBadgeMode::Hidden,
    }
}

struct ChipSlot {
    root: NodeId,
    symbol_label: NodeId,
    quote_label: NodeId,
    bound_target: Rc<RefCell<Option<(ListingKey, SmolStr)>>>,
    visible: bool,
    interactive: bool,
    last_symbol: SmolStr,
    last_quote: SmolStr,
    last_fg: Option<Color>,
    last_bg: Option<Color>,
    last_quote_visible: bool,
}

impl ChipSlot {
    fn mount(ui: &mut UiContext<'_>, parent: NodeId, emit: &Rc<dyn Fn(XFeedUiAction)>) -> Self {
        let p = ui.theme.palette;
        let bound_target: Rc<RefCell<Option<(ListingKey, SmolStr)>>> = Rc::new(RefCell::new(None));

        let root = ui.mount_box(
            parent,
            ls().display_none(),
            bg_vis(p.control, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, root, true);

        let sym_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_secondary)
            .with_weight(600)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let symbol_label = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            sym_style,
            ls().flex_shrink(0.0),
        );
        set_pointer_transparent(ui.window, symbol_label, true);

        let q_style = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_secondary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let quote_label =
            ui.mount_text_styled(root, SmolStr::new_static(""), q_style, ls().display_none());
        set_pointer_transparent(ui.window, quote_label, true);

        let target_cb = Rc::clone(&bound_target);
        let emit_cb = Rc::clone(emit);
        let handler = Rc::new(move |ev: &RoutedEvent| -> Propagation {
            if is_activate(ev) {
                if let Some((listing, symbol)) = target_cb.borrow().clone() {
                    emit_cb(XFeedUiAction::PublishSpotTicker { listing, symbol });
                }
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let h_t = Rc::clone(&handler);
        ui.window
            .on_event(root, EventPhase::Target, move |ev, _| h_t(&ev.event));
        ui.window
            .on_event(root, EventPhase::Bubble, move |ev, _| handler(&ev.event));

        Self {
            root,
            symbol_label,
            quote_label,
            bound_target,
            visible: false,
            interactive: false,
            last_symbol: SmolStr::new_static(""),
            last_quote: SmolStr::new_static(""),
            last_fg: None,
            last_bg: None,
            last_quote_visible: false,
        }
    }

    fn hide(&mut self, window: &mut Window) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.interactive = false;
        *self.bound_target.borrow_mut() = None;
        let _ = window.set_layout_style(self.root, ls().display_none());
        set_pointer_transparent(window, self.root, true);
        window.set_state_style(self.root, NodeStateStyle::default());
    }

    fn bind_entity(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        entity: &PostEntity,
        market: &MarketFeedController,
        theme_changed: bool,
    ) {
        let p = theme.palette;
        if !self.visible {
            self.visible = true;
            let _ = window.set_layout_style(
                self.root,
                row_c(4.0)
                    .height(px(20.0))
                    .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                    .flex_shrink(0.0),
            );
            set_pointer_transparent(window, self.root, false);
        }

        match entity {
            PostEntity::SpotTicker(ticker) => {
                let quote = market.quote_for(&ticker.listing_key);
                let (fg, bg) = quote_polarity_colors(theme, quote.map(|q| q.change_pct));
                let quote_text = match quote {
                    Some(q) => {
                        let price_s = format_spot_price(q.last, Some(ticker.price_decimals));
                        let pct_s = format_change_pct(q.change_pct);
                        format_smolstr!("{price_s} {pct_s}")
                    }
                    None => SmolStr::new_static(""),
                };

                *self.bound_target.borrow_mut() =
                    Some((ticker.listing_key.clone(), ticker.symbol.clone()));

                if !self.interactive || theme_changed || self.last_bg != Some(bg) {
                    self.interactive = true;
                    set_cursor(window, self.root, Cursor::Pointer);
                    let _ = window.set_visual_style(self.root, bg_vis(bg, theme.radius.base));
                    window.set_state_style(self.root, interactive_chip_state_style(theme, bg));
                    self.last_bg = Some(bg);
                }

                let fg_changed = theme_changed || self.last_fg != Some(fg);
                if fg_changed || self.last_symbol != ticker.symbol {
                    let style = theme
                        .text_style(TextRole::CompactLabel, fg)
                        .with_weight(600)
                        .with_wrap(TextWrap::NoWrap)
                        .with_overflow(TextOverflow::Clip)
                        .with_max_lines(Some(1));
                    set_chip_text_smart(
                        window,
                        self.symbol_label,
                        self.last_symbol.as_str(),
                        ticker.symbol.clone(),
                        style,
                        fg_changed,
                    );
                    self.last_symbol = ticker.symbol.clone();
                }

                let show_quote = !quote_text.is_empty();
                if show_quote != self.last_quote_visible {
                    self.last_quote_visible = show_quote;
                    let lay = if show_quote {
                        ls().flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(self.quote_label, lay);
                }
                if show_quote && (fg_changed || self.last_quote != quote_text) {
                    let q_style = theme
                        .text_style(TextRole::NumericCompact, fg)
                        .tabular()
                        .with_wrap(TextWrap::NoWrap)
                        .with_overflow(TextOverflow::Clip)
                        .with_max_lines(Some(1));
                    set_chip_text_smart(
                        window,
                        self.quote_label,
                        self.last_quote.as_str(),
                        quote_text.clone(),
                        q_style,
                        fg_changed,
                    );
                    self.last_quote = quote_text;
                } else if !show_quote && !self.last_quote.is_empty() {
                    window.set_text_paint_only(self.quote_label, SmolStr::new_static(""));
                    self.last_quote = SmolStr::new_static("");
                }
                self.last_fg = Some(fg);
            }
            PostEntity::Cashtag(sym) | PostEntity::Hashtag(sym) => {
                let label = match entity {
                    PostEntity::Cashtag(_) => format_smolstr!("${sym}"),
                    PostEntity::Hashtag(_) => format_smolstr!("#{sym}"),
                    PostEntity::SpotTicker(_) => SmolStr::new_static(""),
                };
                let (fg, bg) = (p.text_secondary, p.control);
                *self.bound_target.borrow_mut() = None;

                if self.interactive || theme_changed || self.last_bg != Some(bg) {
                    self.interactive = false;
                    set_cursor(window, self.root, Cursor::Default);
                    let _ = window.set_visual_style(self.root, bg_vis(bg, theme.radius.base));
                    window.set_state_style(self.root, NodeStateStyle::default());
                    self.last_bg = Some(bg);
                }

                let fg_changed = theme_changed || self.last_fg != Some(fg);
                if fg_changed || self.last_symbol != label {
                    let style = theme
                        .text_style(TextRole::CompactLabel, fg)
                        .with_wrap(TextWrap::NoWrap)
                        .with_overflow(TextOverflow::Clip)
                        .with_max_lines(Some(1));
                    set_chip_text_smart(
                        window,
                        self.symbol_label,
                        self.last_symbol.as_str(),
                        label.clone(),
                        style,
                        fg_changed,
                    );
                    self.last_symbol = label;
                }

                if self.last_quote_visible {
                    self.last_quote_visible = false;
                    let _ = window.set_layout_style(self.quote_label, ls().display_none());
                    window.set_text_paint_only(self.quote_label, SmolStr::new_static(""));
                    self.last_quote = SmolStr::new_static("");
                }
                self.last_fg = Some(fg);
            }
        }
    }
}

struct KeywordBadgeSlot {
    row_wrap: NodeId,
    root: NodeId,
    label: NodeId,
    visible: bool,
    last_text: SmolStr,
    last_tooltip: SmolStr,
}

impl KeywordBadgeSlot {
    fn mount(ui: &mut UiContext<'_>, parent: NodeId) -> Self {
        let p = ui.theme.palette;
        let row_wrap = mount_box_plain(ui, parent, ls().display_none());
        set_pointer_transparent(ui.window, row_wrap, true);

        let root = ui.mount_box(
            row_wrap,
            row_c(0.0)
                .height(px(GUTTER_BADGE_H_PX))
                .min_width(px(0.0))
                .max_size(px(TIMESTAMP_GUTTER_W_PX), px(GUTTER_BADGE_H_PX))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .flex_shrink(1.0),
            bg_vis(p.accent_soft, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, root, true);

        let style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.accent)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let label = ui.mount_text_styled(
            root,
            SmolStr::new_static(""),
            style,
            ls().min_width(px(0.0)).flex_shrink(1.0),
        );
        set_pointer_transparent(ui.window, label, true);

        Self {
            row_wrap,
            root,
            label,
            visible: false,
            last_text: SmolStr::new_static(""),
            last_tooltip: SmolStr::new_static(""),
        }
    }

    fn set_visible(&mut self, window: &mut Window, show: bool) {
        if self.visible == show {
            return;
        }
        self.visible = show;
        if show {
            let _ = window.set_layout_style(
                self.row_wrap,
                ls().row()
                    .align_center()
                    .width_percent(1.0)
                    .height(px(GUTTER_BADGE_H_PX))
                    .flex_shrink(0.0),
            );
            set_pointer_transparent(window, self.root, false);
        } else {
            let _ = window.set_layout_style(self.row_wrap, ls().display_none());
            set_pointer_transparent(window, self.root, true);
            if !self.last_tooltip.is_empty() {
                self.last_tooltip = SmolStr::new_static("");
                window.set_tooltip(self.root, None);
            }
        }
    }

    fn bind_text_and_tooltip(
        &mut self,
        window: &mut Window,
        text: SmolStr,
        tooltip: SmolStr,
    ) -> bool {
        let mut changed = false;
        if self.last_text != text {
            window.set_text(self.label, text.clone());
            self.last_text = text;
            changed = true;
        }
        if self.last_tooltip != tooltip {
            let tip = (!tooltip.is_empty()).then(|| tooltip.clone());
            window.set_tooltip(self.root, tip);
            self.last_tooltip = tooltip;
        }
        changed
    }

    fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ = window.set_visual_style(self.root, bg_vis(p.accent_soft, theme.radius.base));
        let style = theme
            .text_style(TextRole::CompactLabel, p.accent)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window.text_content(self.label).map(|c| c.text.clone()) {
            set_paint_text_style_and_text(window, self.label, prev, style);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SlotBinding {
    post_id: Option<u64>,
    selected: bool,
    is_starred: bool,
    gutter_keyword_badges: u8,
    highlight_keywords_sig: u64,
    verified: bool,
    is_thread: bool,
    is_edited: bool,
    tr_rev: u64,
    quotes_ver: u64,
    media_gen: u64,
    entities_gen: u64,
    search_needle: SmolStr,
    day_text: SmolStr,
    hms_text: SmolStr,
    date_text: SmolStr,
    repost_text: SmolStr,
    author_name: SmolStr,
    author_handle: SmolStr,
    monogram: SmolStr,
    avatar_res_id: Option<u32>,
    body_text: SmolStr,
    quote_author: SmolStr,
    quote_body: SmolStr,
    thumb_res_id: Option<u32>,
    thumb_badge: ThumbBadgeMode,
    spark_symbol: SmolStr,
    spark_pct: SmolStr,
    spark_pct_color: Option<Color>,
    active_chips: usize,
    overflow_count: u16,
    center_width_px: u16,
    theme_rev: u64,
    locale: Locale,
}

pub struct FeedRowSlot {
    root: NodeId,
    flash_overlay: NodeId,
    day_header_wrap: NodeId,
    day_header_text: NodeId,
    row_divider: NodeId,
    item_wrap: NodeId,
    gutter_col: NodeId,
    gutter_hms: NodeId,
    gutter_date: NodeId,
    gutter_kw_col: NodeId,
    gutter_kw_badges: [KeywordBadgeSlot; MAX_GUTTER_KEYWORD_BADGES],
    center_col: NodeId,
    repost_banner: NodeId,
    repost_icon: NodeId,
    repost_label: NodeId,
    author_row: NodeId,
    avatar_wrap: NodeId,
    avatar_monogram: NodeId,
    avatar_img: NodeId,
    author_name: NodeId,
    verified_icon: NodeId,
    author_handle: NodeId,
    starred_badge: NodeId,
    starred_badge_label: NodeId,
    thread_badge: NodeId,
    thread_badge_label: NodeId,
    edited_badge: NodeId,
    edited_badge_label: NodeId,
    compact_spacer: NodeId,
    compact_time: NodeId,
    body_label: NodeId,
    quote_card: NodeId,
    quote_accent_bar: NodeId,
    quote_author: NodeId,
    quote_body: NodeId,
    thumb_wrap: NodeId,
    thumb_img: NodeId,
    thumb_badge: NodeId,
    thumb_badge_icon: NodeId,
    thumb_badge_label: NodeId,
    chips_row: NodeId,
    chips: Vec<ChipSlot>,
    chips_overflow: NodeId,
    chips_overflow_label: NodeId,
    sparkline_hit: NodeId,
    spark_symbol_label: NodeId,
    spark_pct_label: NodeId,
    spark_plot_box: NodeId,
    current_shape: Option<RowShapeKey>,
    last_mode_day: Option<bool>,
    last_state_selected: Option<bool>,
    last_state_theme_rev: u64,
    last_verified_vis: bool,
    last_starred_vis: bool,
    last_thread_vis: bool,
    last_edited_vis: bool,
    last_overflow_vis: bool,
    last_avatar_img_vis: bool,
    last_thumb_img_vis: bool,
    last_thumb_badge_vis: bool,
    last_thumb_play_vis: bool,
    active_row_key: Option<RowSlotKey>,
    binding: Option<SlotBinding>,
    bound_post_id: Rc<Cell<Option<u64>>>,
    bound_spark_target: Rc<RefCell<Option<(ListingKey, SmolStr)>>>,
    last_top_y: f32,
    last_root_h: f32,
    parked: bool,
}

impl FeedRowSlot {
    fn mount(ui: &mut UiContext<'_>, parent: NodeId, emit: &Rc<dyn Fn(XFeedUiAction)>) -> Self {
        let p = ui.theme.palette;
        let bound_post_id = Rc::new(Cell::new(None));
        let bound_spark_target: Rc<RefCell<Option<(ListingKey, SmolStr)>>> =
            Rc::new(RefCell::new(None));

        let root = ui.mount_box(
            parent,
            ls().display_none(),
            VisualStyle::default().with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, root, true);

        let flash_overlay = ui.mount_box(
            root,
            ls().absolute().inset_all(px(0.0)),
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, flash_overlay, true);
        ui.window
            .set_motion_scalar(flash_overlay, PropertyKind::Opacity, 0.0);

        let day_header_wrap = ui.mount_box(
            root,
            ls().display_none(),
            VisualStyle::default().with_background(p.section_card),
        );
        set_pointer_transparent(ui.window, day_header_wrap, true);

        let dh_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let day_header_text = ui.mount_text_styled(
            day_header_wrap,
            SmolStr::new_static(""),
            dh_style,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, day_header_text, true);

        let row_divider = ui.mount_box(
            root,
            ls().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        set_pointer_transparent(ui.window, row_divider, true);

        let item_wrap = ui.mount_box(root, ls().display_none(), VisualStyle::default());
        set_pointer_transparent(ui.window, item_wrap, true);

        let gutter_col = mount_box_plain(
            ui,
            item_wrap,
            ls().column()
                .width(px(TIMESTAMP_GUTTER_W_PX))
                .flex_shrink(0.0)
                .gap(px(0.0), px(2.0)),
        );
        set_pointer_transparent(ui.window, gutter_col, true);

        let hms_style = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_secondary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let gutter_hms = ui.mount_text_styled(gutter_col, SmolStr::new_static(""), hms_style, ls());
        set_pointer_transparent(ui.window, gutter_hms, true);

        let date_style = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_dim)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let gutter_date =
            ui.mount_text_styled(gutter_col, SmolStr::new_static(""), date_style, ls());
        set_pointer_transparent(ui.window, gutter_date, true);

        let gutter_kw_col = mount_box_plain(ui, gutter_col, ls().display_none());
        set_pointer_transparent(ui.window, gutter_kw_col, true);
        let gutter_kw_badges = std::array::from_fn(|_| KeywordBadgeSlot::mount(ui, gutter_kw_col));

        let center_col = mount_box_plain(
            ui,
            item_wrap,
            ls().column()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), px(ROW_V_GAP_PX)),
        );
        set_pointer_transparent(ui.window, center_col, true);

        let repost_banner = mount_box_plain(ui, center_col, ls().display_none());
        set_pointer_transparent(ui.window, repost_banner, true);
        let repost_icon = Icon::new(IconName::Repeat)
            .size(px(12.0))
            .color(p.text_muted)
            .mount(ui, repost_banner);
        set_pointer_transparent(ui.window, repost_icon, true);
        let rep_style = ui
            .theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let repost_label = ui.mount_text_styled(
            repost_banner,
            SmolStr::new_static(""),
            rep_style,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, repost_label, true);

        let author_row = mount_box_plain(
            ui,
            center_col,
            row_c(6.0)
                .width_percent(1.0)
                .height(px(AUTHOR_ROW_HEIGHT_PX))
                .flex_shrink(0.0),
        );
        set_pointer_transparent(ui.window, author_row, true);

        let avatar_wrap = ui.mount_box(
            author_row,
            ls().relative()
                .size(px(AVATAR_SIZE_PX), px(AVATAR_SIZE_PX))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            bg_vis(p.follow_groups[0].background, ui.theme.radius.pill),
        );
        set_pointer_transparent(ui.window, avatar_wrap, true);

        let mono_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.follow_groups[0].foreground)
            .with_weight(600)
            .with_align(TextAlign::Center)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let avatar_monogram = ui.mount_text_styled(
            avatar_wrap,
            SmolStr::new_static(""),
            mono_style,
            ls().width_percent(1.0),
        );
        set_pointer_transparent(ui.window, avatar_monogram, true);

        let avatar_img = ui.mount_image(
            avatar_wrap,
            transparent_placeholder_image(),
            ls().absolute()
                .inset_all(px(0.0))
                .size(px(AVATAR_SIZE_PX), px(AVATAR_SIZE_PX)),
            ui.theme.radius.pill,
        );
        let _ = ui.window.set_visual_style(
            avatar_img,
            VisualStyle::default()
                .with_radius(ui.theme.radius.pill)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, avatar_img, true);

        let name_style = ui
            .theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_weight(600)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let author_name = ui.mount_text_styled(
            author_row,
            SmolStr::new_static(""),
            name_style,
            ls().flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, author_name, true);

        let verified_icon = Icon::new(IconName::CheckCircle)
            .size(px(12.0))
            .color(p.info)
            .mount(ui, author_row);
        let _ = ui
            .window
            .set_layout_style(verified_icon, ls().display_none());
        set_pointer_transparent(ui.window, verified_icon, true);

        let handle_style = ui
            .theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let author_handle = ui.mount_text_styled(
            author_row,
            SmolStr::new_static(""),
            handle_style,
            ls().flex_shrink(2.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, author_handle, true);

        let starred_badge = ui.mount_box(
            author_row,
            ls().display_none(),
            bg_vis(p.warning_soft, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, starred_badge, true);
        let star_b_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.warning)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let starred_badge_label =
            ui.mount_text_styled(starred_badge, SmolStr::new_static(""), star_b_style, ls());
        set_pointer_transparent(ui.window, starred_badge_label, true);

        let thread_badge = ui.mount_box(
            author_row,
            ls().display_none(),
            bg_vis(p.control, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, thread_badge, true);
        let thr_b_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_secondary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let thread_badge_label = ui.mount_text_styled(
            thread_badge,
            SmolStr::new_static(""),
            thr_b_style.clone(),
            ls(),
        );
        set_pointer_transparent(ui.window, thread_badge_label, true);

        let edited_badge = ui.mount_box(
            author_row,
            ls().display_none(),
            bg_vis(p.control, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, edited_badge, true);
        let edited_badge_label =
            ui.mount_text_styled(edited_badge, SmolStr::new_static(""), thr_b_style, ls());
        set_pointer_transparent(ui.window, edited_badge_label, true);

        let compact_spacer = mount_box_plain(ui, author_row, ls().display_none());
        set_pointer_transparent(ui.window, compact_spacer, true);

        let compact_time_style = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_muted)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let compact_time = ui.mount_text_styled(
            author_row,
            SmolStr::new_static(""),
            compact_time_style,
            ls().display_none(),
        );
        set_pointer_transparent(ui.window, compact_time, true);

        let body_style = ui
            .theme
            .text_style(TextRole::Body, p.text_primary)
            .with_wrap(TextWrap::Word)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(MAX_BODY_LINES));
        let body_label = ui.mount_text_styled(
            center_col,
            SmolStr::new_static(""),
            body_style,
            ls().display_none(),
        );
        set_pointer_transparent(ui.window, body_label, true);

        let quote_card = ui.mount_box(
            center_col,
            ls().display_none(),
            bg_vis(p.section_card, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, quote_card, true);

        let quote_accent_bar = ui.mount_box(
            quote_card,
            ls().width(px(3.0)).height_percent(1.0).flex_shrink(0.0),
            VisualStyle::default().with_background(p.accent_border),
        );
        set_pointer_transparent(ui.window, quote_accent_bar, true);

        let quote_inner = mount_box_plain(
            ui,
            quote_card,
            ls().column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .padding(LogicalEdges::xy(
                    px(QUOTE_CARD_PAD_X_PX),
                    px(QUOTE_CARD_PAD_Y_PX),
                ))
                .gap(px(0.0), px(ROW_V_GAP_PX)),
        );
        set_pointer_transparent(ui.window, quote_inner, true);

        let qa_style = ui
            .theme
            .text_style(TextRole::Meta, p.text_secondary)
            .with_weight(500)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let quote_author = ui.mount_text_styled(
            quote_inner,
            SmolStr::new_static(""),
            qa_style,
            ls().width_percent(1.0)
                .min_width(px(0.0))
                .height(px(QUOTE_AUTHOR_HEIGHT_PX)),
        );
        set_pointer_transparent(ui.window, quote_author, true);

        let qb_style = ui
            .theme
            .text_style(TextRole::Meta, p.text_secondary)
            .with_wrap(TextWrap::Word)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(MAX_QUOTE_LINES));
        let quote_body = ui.mount_text_styled(
            quote_inner,
            SmolStr::new_static(""),
            qb_style,
            ls().width_percent(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, quote_body, true);

        let thumb_wrap = ui.mount_box(
            center_col,
            ls().display_none(),
            bg_vis(p.input_well, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, thumb_wrap, true);
        set_cursor(ui.window, thumb_wrap, Cursor::Pointer);

        let thumb_img = ui.mount_image(
            thumb_wrap,
            transparent_placeholder_image(),
            ls().absolute().inset_all(px(0.0)).fill(),
            ui.theme.radius.base,
        );
        let _ = ui.window.set_visual_style(
            thumb_img,
            VisualStyle::default()
                .with_radius(ui.theme.radius.base)
                .with_opacity(0.0),
        );
        set_pointer_transparent(ui.window, thumb_img, true);

        let thumb_badge = ui.mount_box(
            thumb_wrap,
            ls().display_none(),
            VisualStyle::default()
                .with_background(p.media_badge_bg)
                .with_border(px(1.0), p.media_badge_border)
                .with_radius(ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, thumb_badge, true);

        let thumb_badge_icon = Icon::new(IconName::Play)
            .size(px(10.0))
            .color(p.text_primary)
            .mount(ui, thumb_badge);
        let _ = ui
            .window
            .set_layout_style(thumb_badge_icon, ls().display_none());
        set_pointer_transparent(ui.window, thumb_badge_icon, true);

        let tb_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let thumb_badge_label =
            ui.mount_text_styled(thumb_badge, SmolStr::new_static(""), tb_style, ls());
        set_pointer_transparent(ui.window, thumb_badge_label, true);

        let chips_row = mount_box_plain(ui, center_col, ls().display_none());
        set_pointer_transparent(ui.window, chips_row, true);

        let mut chips = Vec::with_capacity(MAX_ROW_CHIPS);
        for _ in 0..MAX_ROW_CHIPS {
            chips.push(ChipSlot::mount(ui, chips_row, emit));
        }

        let chips_overflow = ui.mount_box(
            chips_row,
            ls().display_none(),
            bg_vis(p.control, ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, chips_overflow, true);
        let ov_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_muted)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let chips_overflow_label =
            ui.mount_text_styled(chips_overflow, SmolStr::new_static(""), ov_style, ls());
        set_pointer_transparent(ui.window, chips_overflow_label, true);

        let sparkline_hit = ui.mount_box(
            item_wrap,
            ls().display_none(),
            VisualStyle::default().with_radius(ui.theme.radius.base),
        );
        set_pointer_transparent(ui.window, sparkline_hit, true);
        set_cursor(ui.window, sparkline_hit, Cursor::Pointer);

        let spark_header_row = mount_box_plain(
            ui,
            sparkline_hit,
            row_c(4.0)
                .justify_between()
                .width_percent(1.0)
                .height(px(SPARKLINE_HEADER_H_PX))
                .flex_shrink(0.0),
        );
        set_pointer_transparent(ui.window, spark_header_row, true);

        let sp_sym_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .with_weight(600)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let spark_symbol_label = ui.mount_text_styled(
            spark_header_row,
            SmolStr::new_static(""),
            sp_sym_style,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, spark_symbol_label, true);

        let sp_pct_style = ui
            .theme
            .text_style(TextRole::NumericCompact, p.text_muted)
            .tabular()
            .with_align(TextAlign::End)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        let spark_pct_label = ui.mount_text_styled(
            spark_header_row,
            SmolStr::new_static(""),
            sp_pct_style,
            ls().width(px(54.0)).flex_shrink(0.0),
        );
        set_pointer_transparent(ui.window, spark_pct_label, true);

        let spark_plot_box = mount_box_plain(
            ui,
            sparkline_hit,
            ls().width(px(SPARKLINE_CHART_W_PX))
                .height(px(SPARKLINE_CHART_H_PX))
                .flex_shrink(0.0),
        );
        set_pointer_transparent(ui.window, spark_plot_box, true);

        let pid_root = Rc::clone(&bound_post_id);
        let emit_root = Rc::clone(emit);
        let root_handler = Rc::new(move |event: &RoutedEvent| -> Propagation {
            let Some(post_id) = pid_root.get() else {
                return Propagation::Continue;
            };
            if is_activate(event) {
                emit_root(XFeedUiAction::OpenPostDetail(post_id));
                return Propagation::Stop;
            }
            if let RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } = *event
            {
                emit_root(XFeedUiAction::ContextMenu {
                    post_id,
                    pos: position,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let rh_t = Rc::clone(&root_handler);
        ui.window
            .on_event(root, EventPhase::Target, move |ev, _| rh_t(&ev.event));
        ui.window.on_event(root, EventPhase::Bubble, move |ev, _| {
            root_handler(&ev.event)
        });

        let pid_thumb = Rc::clone(&bound_post_id);
        let emit_thumb = Rc::clone(emit);
        let thumb_handler = Rc::new(move |event: &RoutedEvent| -> Propagation {
            if is_activate(event)
                && let Some(post_id) = pid_thumb.get()
            {
                emit_thumb(XFeedUiAction::OpenLightbox {
                    post_id,
                    media_index: 0,
                });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let th_t = Rc::clone(&thumb_handler);
        ui.window
            .on_event(thumb_wrap, EventPhase::Target, move |ev, _| th_t(&ev.event));
        ui.window
            .on_event(thumb_wrap, EventPhase::Bubble, move |ev, _| {
                thumb_handler(&ev.event)
            });

        let spark_target_cb = Rc::clone(&bound_spark_target);
        let emit_spark = Rc::clone(emit);
        let spark_handler = Rc::new(move |event: &RoutedEvent| -> Propagation {
            if is_activate(event)
                && let Some((listing, symbol)) = spark_target_cb.borrow().clone()
            {
                emit_spark(XFeedUiAction::PublishSpotTicker { listing, symbol });
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let sh_t = Rc::clone(&spark_handler);
        ui.window
            .on_event(sparkline_hit, EventPhase::Target, move |ev, _| {
                sh_t(&ev.event)
            });
        ui.window
            .on_event(sparkline_hit, EventPhase::Bubble, move |ev, _| {
                spark_handler(&ev.event)
            });

        Self {
            root,
            flash_overlay,
            day_header_wrap,
            day_header_text,
            row_divider,
            item_wrap,
            gutter_col,
            gutter_hms,
            gutter_date,
            gutter_kw_col,
            gutter_kw_badges,
            center_col,
            repost_banner,
            repost_icon,
            repost_label,
            author_row,
            avatar_wrap,
            avatar_monogram,
            avatar_img,
            author_name,
            verified_icon,
            author_handle,
            starred_badge,
            starred_badge_label,
            thread_badge,
            thread_badge_label,
            edited_badge,
            edited_badge_label,
            compact_spacer,
            compact_time,
            body_label,
            quote_card,
            quote_accent_bar,
            quote_author,
            quote_body,
            thumb_wrap,
            thumb_img,
            thumb_badge,
            thumb_badge_icon,
            thumb_badge_label,
            chips_row,
            chips,
            chips_overflow,
            chips_overflow_label,
            sparkline_hit,
            spark_symbol_label,
            spark_pct_label,
            spark_plot_box,
            current_shape: None,
            last_mode_day: None,
            last_state_selected: None,
            last_state_theme_rev: 0,
            last_verified_vis: false,
            last_starred_vis: false,
            last_thread_vis: false,
            last_edited_vis: false,
            last_overflow_vis: false,
            last_avatar_img_vis: false,
            last_thumb_img_vis: false,
            last_thumb_badge_vis: false,
            last_thumb_play_vis: false,
            active_row_key: None,
            binding: None,
            bound_post_id,
            bound_spark_target,
            last_top_y: PARK_OFFSCREEN_Y,
            last_root_h: -1.0,
            parked: true,
        }
    }

    fn park(&mut self, window: &mut Window) {
        if self.parked {
            return;
        }
        self.parked = true;
        self.active_row_key = None;
        self.bound_post_id.set(None);
        *self.bound_spark_target.borrow_mut() = None;
        self.last_top_y = PARK_OFFSCREEN_Y;
        self.last_root_h = -1.0;
        let _ = window.set_layout_style(self.root, ls().display_none());
        window.set_motion_scalar(self.flash_overlay, PropertyKind::Opacity, 0.0);
        let _ = window.set_visual_style(self.root, VisualStyle::default().with_opacity(0.0));
        set_pointer_transparent(window, self.root, true);
        set_pointer_transparent(window, self.thumb_wrap, true);
        set_pointer_transparent(window, self.sparkline_hit, true);
        for chip in &mut self.chips {
            chip.hide(window);
        }
    }

    fn set_layout_position(
        &mut self,
        window: &mut Window,
        top_y: f32,
        total_h: f32,
        was_parked: bool,
    ) {
        if was_parked
            || (self.last_top_y - top_y).abs() > 0.05
            || (self.last_root_h - total_h).abs() > 0.05
        {
            self.last_top_y = top_y;
            self.last_root_h = total_h;
            let _ = window.set_layout_style(
                self.root,
                ls().column_reverse()
                    .absolute()
                    .inset_xy(px(0.0), px(top_y))
                    .width_percent(1.0)
                    .height(px(total_h)),
            );
        }
    }

    fn apply_shape(&mut self, window: &mut Window, shape: RowShapeKey, theme: &Theme) {
        let prev = self.current_shape;
        if prev == Some(shape) {
            return;
        }
        bump_counter(|c| c.slot_layout_mutations += 1);
        self.current_shape = Some(shape);
        match shape {
            RowShapeKey::DayHeader => {
                if !matches!(prev, Some(RowShapeKey::DayHeader)) {
                    let _ = window.set_layout_style(
                        self.day_header_wrap,
                        ls().absolute()
                            .inset_all(px(0.0))
                            .row()
                            .align_center()
                            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
                    );
                    let _ = window.set_layout_style(self.item_wrap, ls().display_none());
                    let _ = window.set_layout_style(self.row_divider, ls().display_none());
                }
            }
            RowShapeKey::Post {
                has_repost,
                has_quote,
                has_thumbnail,
                has_chips,
                show_sparkline_rail,
                compact_gutter,
                gutter_keyword_badges,
                body_h_px,
                quote_h_px,
            } => {
                #[derive(Clone, Copy)]
                struct PrevPostShape {
                    has_repost: bool,
                    has_quote: bool,
                    has_thumbnail: bool,
                    has_chips: bool,
                    show_sparkline_rail: bool,
                    compact_gutter: bool,
                    gutter_keyword_badges: u8,
                    body_h_px: u16,
                    quote_h_px: u16,
                }
                let prev_post = match prev {
                    Some(RowShapeKey::Post {
                        has_repost: pr,
                        has_quote: pq,
                        has_thumbnail: pt,
                        has_chips: pc,
                        show_sparkline_rail: ps,
                        compact_gutter: pg,
                        gutter_keyword_badges: pkb,
                        body_h_px: pb,
                        quote_h_px: pqh,
                    }) => Some(PrevPostShape {
                        has_repost: pr,
                        has_quote: pq,
                        has_thumbnail: pt,
                        has_chips: pc,
                        show_sparkline_rail: ps,
                        compact_gutter: pg,
                        gutter_keyword_badges: pkb,
                        body_h_px: pb,
                        quote_h_px: pqh,
                    }),
                    _ => None,
                };

                if prev_post.is_none() {
                    let _ = window.set_layout_style(self.day_header_wrap, ls().display_none());
                    let _ = window.set_layout_style(
                        self.item_wrap,
                        ls().row()
                            .width_percent(1.0)
                            .flex_grow(1.0)
                            .min_height(px(0.0))
                            .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(ROW_PAD_Y_PX)))
                            .gap(px(ROW_H_GAP_PX), px(0.0)),
                    );
                    let _ = window.set_layout_style(
                        self.row_divider,
                        ls().width_percent(1.0)
                            .height(px(ROW_DIVIDER_PX))
                            .flex_shrink(0.0),
                    );
                }

                if prev_post.is_none_or(|p| p.compact_gutter != compact_gutter) {
                    if compact_gutter {
                        let _ = window.set_layout_style(self.gutter_col, ls().display_none());
                        let _ = window.set_layout_style(
                            self.compact_spacer,
                            ls().flex_grow(1.0).min_width(px(0.0)),
                        );
                        let _ = window.set_layout_style(self.compact_time, ls().flex_shrink(0.0));
                    } else {
                        let _ = window.set_layout_style(
                            self.gutter_col,
                            ls().column()
                                .width(px(TIMESTAMP_GUTTER_W_PX))
                                .flex_shrink(0.0)
                                .gap(px(0.0), px(2.0)),
                        );
                        let _ = window.set_layout_style(self.compact_spacer, ls().display_none());
                        let _ = window.set_layout_style(self.compact_time, ls().display_none());
                    }
                }

                if prev_post.is_none_or(|p| {
                    p.compact_gutter != compact_gutter
                        || p.gutter_keyword_badges != gutter_keyword_badges
                }) {
                    let eff_badges = if compact_gutter {
                        0
                    } else {
                        usize::from(gutter_keyword_badges).min(MAX_GUTTER_KEYWORD_BADGES)
                    };
                    let kw_col_lay = if eff_badges > 0 {
                        ls().column()
                            .width_percent(1.0)
                            .gap(px(0.0), px(GUTTER_BADGE_GAP_PX))
                            .margin(LogicalEdges::new(
                                px(0.0),
                                px(GUTTER_BADGES_TOP_GAP_PX),
                                px(0.0),
                                px(0.0),
                            ))
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(self.gutter_kw_col, kw_col_lay);
                    for (idx, badge) in self.gutter_kw_badges.iter_mut().enumerate() {
                        badge.set_visible(window, idx < eff_badges);
                    }
                }

                if prev_post.is_none_or(|p| p.has_repost != has_repost) {
                    let lay = if has_repost {
                        row_c(4.0)
                            .width_percent(1.0)
                            .height(px(REPOST_BANNER_HEIGHT_PX))
                            .flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(self.repost_banner, lay);
                }

                if prev_post.is_none_or(|p| p.body_h_px != body_h_px) {
                    let lay = if body_h_px > 0 {
                        ls().width_percent(1.0)
                            .min_width(px(0.0))
                            .height(px(body_h_px as f32))
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(self.body_label, lay);
                }

                if prev_post.is_none_or(|p| p.has_quote != has_quote || p.quote_h_px != quote_h_px)
                {
                    if has_quote {
                        let card_h = 2.0 * QUOTE_CARD_PAD_Y_PX
                            + QUOTE_AUTHOR_HEIGHT_PX
                            + ROW_V_GAP_PX
                            + (quote_h_px as f32);
                        let _ = window.set_layout_style(
                            self.quote_card,
                            ls().row()
                                .width_percent(1.0)
                                .height(px(card_h))
                                .flex_shrink(0.0),
                        );
                        let _ = window.set_layout_style(
                            self.quote_body,
                            ls().width_percent(1.0)
                                .min_width(px(0.0))
                                .height(px(quote_h_px as f32)),
                        );
                    } else {
                        let _ = window.set_layout_style(self.quote_card, ls().display_none());
                    }
                }

                if prev_post.is_none_or(|p| p.has_thumbnail != has_thumbnail) {
                    if has_thumbnail {
                        let _ = window.set_layout_style(
                            self.thumb_wrap,
                            ls().relative()
                                .width_percent(1.0)
                                .max_size(px(THUMBNAIL_MAX_WIDTH_PX), px(THUMBNAIL_HEIGHT_PX))
                                .height(px(THUMBNAIL_HEIGHT_PX))
                                .flex_shrink(0.0),
                        );
                        set_pointer_transparent(window, self.thumb_wrap, false);
                    } else {
                        let _ = window.set_layout_style(self.thumb_wrap, ls().display_none());
                        set_pointer_transparent(window, self.thumb_wrap, true);
                    }
                }

                if prev_post.is_none_or(|p| p.has_chips != has_chips) {
                    let lay = if has_chips {
                        row_c(4.0)
                            .width_percent(1.0)
                            .height(px(CHIPS_ROW_HEIGHT_PX))
                            .flex_shrink(0.0)
                    } else {
                        ls().display_none()
                    };
                    let _ = window.set_layout_style(self.chips_row, lay);
                }

                if prev_post.is_none_or(|p| p.show_sparkline_rail != show_sparkline_rail) {
                    if show_sparkline_rail {
                        let _ = window.set_layout_style(
                            self.sparkline_hit,
                            ls().column()
                                .width(px(SPARKLINE_RAIL_W_PX))
                                .height(px(SPARKLINE_HEADER_H_PX
                                    + SPARKLINE_HEADER_GAP_PX
                                    + SPARKLINE_CHART_H_PX))
                                .padding(LogicalEdges::xy(px(SPARKLINE_RAIL_PAD_X_PX), px(0.0)))
                                .gap(px(0.0), px(SPARKLINE_HEADER_GAP_PX))
                                .flex_shrink(0.0),
                        );
                        set_pointer_transparent(window, self.sparkline_hit, false);
                        window
                            .set_state_style(self.sparkline_hit, sparkline_hit_state_style(theme));
                    } else {
                        let _ = window.set_layout_style(self.sparkline_hit, ls().display_none());
                        set_pointer_transparent(window, self.sparkline_hit, true);
                        window.set_state_style(self.sparkline_hit, NodeStateStyle::default());
                    }
                }
            }
        }
    }

    fn sync_theme_styles(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.flash_overlay,
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_opacity(0.0),
        );
        let _ = window.set_visual_style(self.quote_card, bg_vis(p.section_card, theme.radius.base));
        let _ = window.set_visual_style(
            self.quote_accent_bar,
            VisualStyle::default().with_background(p.accent_border),
        );
        let _ = window.set_visual_style(self.thumb_wrap, bg_vis(p.input_well, theme.radius.base));
        let _ = window.set_visual_style(
            self.thumb_badge,
            VisualStyle::default()
                .with_background(p.media_badge_bg)
                .with_border(px(1.0), p.media_badge_border)
                .with_radius(theme.radius.base),
        );
        let _ = window.set_visual_style(
            self.starred_badge,
            bg_vis(p.warning_soft, theme.radius.base),
        );
        let _ = window.set_visual_style(self.thread_badge, bg_vis(p.control, theme.radius.base));
        let _ = window.set_visual_style(self.edited_badge, bg_vis(p.control, theme.radius.base));
        let _ = window.set_visual_style(self.chips_overflow, bg_vis(p.control, theme.radius.base));
        for badge in &self.gutter_kw_badges {
            badge.sync_theme(window, theme);
        }
        Icon::new(IconName::Repeat)
            .size(px(12.0))
            .color(p.text_muted)
            .update_node(window, self.repost_icon, p.text_muted);
        Icon::new(IconName::CheckCircle)
            .size(px(12.0))
            .color(p.info)
            .update_node(window, self.verified_icon, p.info);
        Icon::new(IconName::Play)
            .size(px(10.0))
            .color(p.text_primary)
            .update_node(window, self.thumb_badge_icon, p.text_primary);

        let dh_style = theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.day_header_text)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.day_header_text, prev, dh_style);
        }

        let hms_style = theme
            .text_style(TextRole::NumericCompact, p.text_secondary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window.text_content(self.gutter_hms).map(|c| c.text.clone()) {
            set_paint_text_style_and_text(window, self.gutter_hms, prev, hms_style);
        }

        let date_style = theme
            .text_style(TextRole::NumericCompact, p.text_dim)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.gutter_date)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.gutter_date, prev, date_style);
        }

        let ct_style = theme
            .text_style(TextRole::NumericCompact, p.text_muted)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.compact_time)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.compact_time, prev, ct_style);
        }

        let name_style = theme
            .text_style(TextRole::ControlLabel, p.text_primary)
            .with_weight(600)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.author_name)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.author_name, prev, name_style);
        }

        let handle_style = theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.author_handle)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.author_handle, prev, handle_style);
        }

        let sp_sym_style = theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .with_weight(600)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.spark_symbol_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.spark_symbol_label, prev, sp_sym_style);
        }

        let rep_style = theme
            .text_style(TextRole::Meta, p.text_muted)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.repost_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.repost_label, prev, rep_style);
        }

        let star_b_style = theme
            .text_style(TextRole::CompactLabel, p.warning)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.starred_badge_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.starred_badge_label, prev, star_b_style);
        }

        let meta_b_style = theme
            .text_style(TextRole::CompactLabel, p.text_secondary)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.thread_badge_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(
                window,
                self.thread_badge_label,
                prev,
                meta_b_style.clone(),
            );
        }
        if let Some(prev) = window
            .text_content(self.edited_badge_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.edited_badge_label, prev, meta_b_style);
        }

        let qa_style = theme
            .text_style(TextRole::Meta, p.text_secondary)
            .with_weight(500)
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.quote_author)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.quote_author, prev, qa_style);
        }

        let tb_style = theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.thumb_badge_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.thumb_badge_label, prev, tb_style);
        }

        let ov_style = theme
            .text_style(TextRole::CompactLabel, p.text_muted)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Clip)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.chips_overflow_label)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.chips_overflow_label, prev, ov_style);
        }

        if matches!(
            self.current_shape,
            Some(RowShapeKey::Post {
                show_sparkline_rail: true,
                ..
            })
        ) {
            window.set_state_style(self.sparkline_hit, sparkline_hit_state_style(theme));
        }

        let _ = (self.center_col, self.author_row, self.spark_plot_box);
    }

    fn active_chip_nodes(&self) -> Vec<NodeId> {
        if self.parked || self.last_mode_day == Some(true) {
            return Vec::new();
        }
        self.chips
            .iter()
            .filter(|c| c.visible)
            .map(|c| c.root)
            .collect()
    }

    fn active_keyword_badge_nodes(&self) -> Vec<NodeId> {
        if self.parked || self.last_mode_day == Some(true) {
            return Vec::new();
        }
        self.gutter_kw_badges
            .iter()
            .filter(|b| b.visible)
            .map(|b| b.root)
            .collect()
    }
}

struct DayHeaderBindContext<'a> {
    theme: &'a Theme,
    tr: &'a Translate,
    date: LocalDate,
    count: u32,
    today: LocalDate,
    theme_rev: u64,
    locale: Locale,
    was_parked: bool,
}

struct PostBindContext<'a> {
    theme: &'a Theme,
    tr: &'a Translate,
    locale: Locale,
    engine: &'a XFeedEngine,
    config: &'a XFeedConfig,
    market: &'a MarketFeedController,
    media: &'a MediaController,
    translation: &'a XFeedTranslationController,
    selected_post_id: Option<u64>,
    search_needle_lower: &'a str,
    highlight_keywords_sig: u64,
    theme_rev: u64,
    is_starred: bool,
    gutter_keyword_badges: u8,
    compact_gutter: bool,
    was_parked: bool,
    show_sparkline_rail: bool,
    has_thumbnail_flag: bool,
    center_width_px: f32,
}

fn bind_day_header_slot(
    slot: &mut FeedRowSlot,
    window: &mut Window,
    ctx: &DayHeaderBindContext<'_>,
) {
    let p = ctx.theme.palette;
    let day_text = format_day_header(ctx.date, ctx.today, ctx.count as usize, ctx.tr);
    let mode_changed = slot.last_mode_day != Some(true);
    let theme_changed = slot
        .binding
        .as_ref()
        .is_none_or(|b| b.theme_rev != ctx.theme_rev);
    slot.last_mode_day = Some(true);

    if ctx.was_parked || mode_changed || theme_changed {
        let _ = window.set_visual_style(slot.root, VisualStyle::default().with_opacity(1.0));
        set_pointer_transparent(window, slot.root, true);
        set_pointer_transparent(window, slot.thumb_wrap, true);
        set_pointer_transparent(window, slot.sparkline_hit, true);
    }
    if mode_changed || theme_changed {
        slot.bound_post_id.set(None);
        *slot.bound_spark_target.borrow_mut() = None;
        set_cursor(window, slot.root, Cursor::Default);
        window.set_state_style(slot.root, NodeStateStyle::default());
        slot.last_state_selected = None;
        slot.last_state_theme_rev = ctx.theme_rev;
        let _ = window.set_visual_style(
            slot.day_header_wrap,
            VisualStyle::default().with_background(p.section_card),
        );
        for chip in &mut slot.chips {
            chip.hide(window);
        }
    }
    let prev_day = slot.binding.as_ref().map_or("", |b| b.day_text.as_str());
    let text_changed = prev_day != day_text.as_str();
    if text_changed {
        bump_counter(|c| c.slot_content_updates += 1);
        if prev_day.is_empty() {
            window.set_text(slot.day_header_text, day_text.clone());
        } else {
            window.set_text_paint_only(slot.day_header_text, day_text.clone());
        }
    }
    slot.binding = Some(SlotBinding {
        post_id: None,
        selected: false,
        is_starred: false,
        gutter_keyword_badges: 0,
        highlight_keywords_sig: 0,
        verified: false,
        is_thread: false,
        is_edited: false,
        tr_rev: 0,
        quotes_ver: 0,
        media_gen: 0,
        entities_gen: 0,
        search_needle: SmolStr::new_static(""),
        day_text,
        hms_text: SmolStr::new_static(""),
        date_text: SmolStr::new_static(""),
        repost_text: SmolStr::new_static(""),
        author_name: SmolStr::new_static(""),
        author_handle: SmolStr::new_static(""),
        monogram: SmolStr::new_static(""),
        avatar_res_id: None,
        body_text: SmolStr::new_static(""),
        quote_author: SmolStr::new_static(""),
        quote_body: SmolStr::new_static(""),
        thumb_res_id: None,
        thumb_badge: ThumbBadgeMode::Hidden,
        spark_symbol: SmolStr::new_static(""),
        spark_pct: SmolStr::new_static(""),
        spark_pct_color: None,
        active_chips: 0,
        overflow_count: 0,
        center_width_px: 0,
        theme_rev: ctx.theme_rev,
        locale: ctx.locale,
    });
}

fn estimate_entity_chip_width(entity: &PostEntity, market: &MarketFeedController) -> f32 {
    match entity {
        PostEntity::SpotTicker(ticker) => {
            let sym_w = ticker.symbol.len() as f32 * 7.2;
            let quote_w = match market.quote_for(&ticker.listing_key) {
                Some(q) => {
                    let price_s = format_spot_price(q.last, Some(ticker.price_decimals));
                    let pct_s = format_change_pct(q.change_pct);
                    4.0 + (price_s.len() + 1 + pct_s.len()) as f32 * 6.8
                }
                None => 0.0,
            };
            14.0 + sym_w + quote_w
        }
        PostEntity::Cashtag(sym) | PostEntity::Hashtag(sym) => {
            14.0 + (sym.chars().count() + 1) as f32 * 7.2
        }
    }
}

fn bind_post_slot(
    slot: &mut FeedRowSlot,
    window: &mut Window,
    post: &IndexedPost,
    ctx: &PostBindContext<'_>,
    media_requests: &mut Vec<(MediaTier, SmolStr)>,
) {
    let p = ctx.theme.palette;
    let selected = ctx.selected_post_id == Some(post.canonical_id);
    let tr_rev = ctx.translation.revision();
    let quotes_ver = ctx.market.quotes_version();
    let media_gen = ctx.media.media_gen();
    let entities_gen = post.entities_gen;
    let parts = post_display_parts(&post.raw);
    let author_profile = ctx.engine.profile(post.author_user_id);
    let verified = author_profile.is_some_and(|prof| prof.verified);
    let is_thread = post.raw.is_self_thread;
    let is_edited = post.raw.is_edited();
    let is_starred = ctx.is_starred;
    let gutter_keyword_badges = if ctx.compact_gutter {
        0
    } else {
        ctx.gutter_keyword_badges
    };
    let was_parked = ctx.was_parked;
    let center_w_q = quantize_width_px(ctx.center_width_px);

    if !was_parked
        && slot.last_mode_day == Some(false)
        && let Some(b) = slot.binding.as_ref()
        && b.post_id == Some(post.canonical_id)
        && b.theme_rev == ctx.theme_rev
        && b.locale == ctx.locale
        && b.selected == selected
        && b.is_starred == is_starred
        && b.gutter_keyword_badges == gutter_keyword_badges
        && b.highlight_keywords_sig == ctx.highlight_keywords_sig
        && b.verified == verified
        && b.is_thread == is_thread
        && b.is_edited == is_edited
        && b.tr_rev == tr_rev
        && b.quotes_ver == quotes_ver
        && b.media_gen == media_gen
        && b.entities_gen == entities_gen
        && b.center_width_px == center_w_q
        && b.search_needle.as_str() == ctx.search_needle_lower
    {
        return;
    }

    let prev = slot.binding.as_ref();
    let mode_changed = slot.last_mode_day != Some(false);
    let theme_changed = prev.is_none_or(|b| b.theme_rev != ctx.theme_rev);
    let locale_changed = prev.is_none_or(|b| b.locale != ctx.locale);
    let state_style_changed =
        slot.last_state_theme_rev != ctx.theme_rev || slot.last_state_selected != Some(selected);

    slot.last_mode_day = Some(false);

    if was_parked || mode_changed || theme_changed {
        let _ = window.set_visual_style(slot.root, VisualStyle::default().with_opacity(1.0));
        set_pointer_transparent(window, slot.root, false);
    }
    if mode_changed {
        set_cursor(window, slot.root, Cursor::Pointer);
    }
    if mode_changed || state_style_changed {
        slot.last_state_selected = Some(selected);
        slot.last_state_theme_rev = ctx.theme_rev;
        window.set_state_style(slot.root, row_item_state_style(ctx.theme, selected));
    }
    if mode_changed || theme_changed {
        if prev.is_none_or(|b| !b.day_text.is_empty()) {
            window.set_text_paint_only(slot.day_header_text, SmolStr::new_static(""));
        }
        let _ = window.set_visual_style(
            slot.row_divider,
            VisualStyle::default().with_background(p.divider),
        );
    }

    slot.bound_post_id.set(Some(post.canonical_id));

    let mut content_updated = false;

    let hms_text = format_hms_parts(post.hms.0, post.hms.1, post.hms.2);
    let date_text = format_day_mon_date(post.local_date, ctx.tr);
    let prev_hms = prev.map_or("", |b| b.hms_text.as_str());
    if mode_changed || prev_hms != hms_text.as_str() {
        set_text_smart_plain(window, slot.gutter_hms, prev_hms, hms_text.clone());
        set_text_smart_plain(window, slot.compact_time, prev_hms, hms_text.clone());
        content_updated = true;
    }
    if mode_changed || locale_changed || prev.is_none_or(|b| b.date_text != date_text) {
        window.set_text(slot.gutter_date, date_text.clone());
        content_updated = true;
    }

    if gutter_keyword_badges > 0 {
        let mut matched: SmallVec<[&str; 4]> = SmallVec::new();
        ctx.engine
            .collect_matched_highlight_keywords(post, ctx.config, &mut matched);
        let total_matched = matched.len();
        let show_count = total_matched.min(MAX_GUTTER_KEYWORD_BADGES);
        for (idx, badge) in slot.gutter_kw_badges.iter_mut().enumerate() {
            if idx < show_count {
                badge.set_visible(window, true);
                let (text, tooltip) = if total_matched > MAX_GUTTER_KEYWORD_BADGES
                    && idx + 1 == MAX_GUTTER_KEYWORD_BADGES
                {
                    let extra = total_matched - (MAX_GUTTER_KEYWORD_BADGES - 1);
                    let tip = join_keywords_tooltip(&matched[MAX_GUTTER_KEYWORD_BADGES - 1..]);
                    (format_smolstr!("+{extra}"), tip)
                } else {
                    let kw = SmolStr::new(matched[idx]);
                    (kw.clone(), kw)
                };
                if badge.bind_text_and_tooltip(window, text, tooltip) {
                    content_updated = true;
                }
            } else {
                badge.set_visible(window, false);
            }
        }
    }

    let repost_text = if let Some(rep_uid) = post.reposter_user_id {
        let rep_name = ctx
            .engine
            .author_display_name(rep_uid)
            .map(SmolStr::new)
            .unwrap_or_else(|| format_smolstr!("#{rep_uid}"));
        t!(
            ctx.tr,
            "widget.x_feed.reposted_by",
            name = rep_name.as_str()
        )
    } else {
        SmolStr::new_static("")
    };
    let prev_rep = prev.map_or("", |b| b.repost_text.as_str());
    if mode_changed || theme_changed || prev_rep != repost_text.as_str() {
        if prev_rep.is_empty() && !repost_text.is_empty() {
            window.set_text(slot.repost_label, repost_text.clone());
        } else {
            window.set_text_paint_only(slot.repost_label, repost_text.clone());
        }
    }

    let raw_username = author_profile
        .map(|prof| prof.username.trim_start_matches('@'))
        .unwrap_or("");
    let raw_display = author_profile
        .map(|prof| prof.display_name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_username);
    let author_name = if raw_display.is_empty() {
        format_smolstr!("#{}", post.author_user_id)
    } else {
        SmolStr::new(raw_display)
    };
    let author_handle = if raw_username.is_empty() {
        SmolStr::new_static("")
    } else {
        format_smolstr!("@{raw_username}")
    };

    if mode_changed || prev.is_none_or(|b| b.author_name != author_name) {
        window.set_text(slot.author_name, author_name.clone());
        content_updated = true;
    }
    if mode_changed || prev.is_none_or(|b| b.author_handle != author_handle) {
        window.set_text(slot.author_handle, author_handle.clone());
        content_updated = true;
    }

    if slot.last_verified_vis != verified {
        slot.last_verified_vis = verified;
        let lay = if verified {
            ls().size(px(12.0), px(12.0)).flex_shrink(0.0)
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(slot.verified_icon, lay);
    }

    if slot.last_starred_vis != is_starred {
        slot.last_starred_vis = is_starred;
        let lay = if is_starred {
            row_c(0.0)
                .justify_center()
                .height(px(16.0))
                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(slot.starred_badge, lay);
    }
    if is_starred && (mode_changed || locale_changed || prev.is_none_or(|b| !b.is_starred)) {
        window.set_text(
            slot.starred_badge_label,
            ctx.tr.text("widget.x_feed.starred_badge"),
        );
    }

    if slot.last_thread_vis != is_thread {
        slot.last_thread_vis = is_thread;
        let lay = if is_thread {
            row_c(0.0)
                .justify_center()
                .height(px(16.0))
                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(slot.thread_badge, lay);
    }
    if is_thread && (mode_changed || locale_changed || prev.is_none_or(|b| !b.is_thread)) {
        window.set_text(
            slot.thread_badge_label,
            ctx.tr.text("widget.x_feed.thread_badge"),
        );
    }

    if slot.last_edited_vis != is_edited {
        slot.last_edited_vis = is_edited;
        let lay = if is_edited {
            row_c(0.0)
                .justify_center()
                .height(px(16.0))
                .padding(LogicalEdges::xy(px(5.0), px(0.0)))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(slot.edited_badge, lay);
    }
    if is_edited && (mode_changed || locale_changed || prev.is_none_or(|b| !b.is_edited)) {
        window.set_text(
            slot.edited_badge_label,
            ctx.tr.text("widget.x_feed.edited_label"),
        );
    }

    let monogram = initials_monogram(raw_display, raw_username);
    let pal_idx = avatar_palette_index(post.author_user_id, raw_username);
    let fg_pal = p.follow_groups[pal_idx % p.follow_groups.len()];
    let avatar_url = author_profile
        .map(|prof| prof.avatar_url.as_str().trim())
        .filter(|u| !u.is_empty() && !is_blocked_media_url(u));

    let cached_avatar = avatar_url.and_then(|url| {
        if let Some(hit) = ctx.media.peek(MediaTier::Avatar, url) {
            Some(hit)
        } else {
            if !ctx.media.is_failed(url) && !ctx.media.is_in_flight(MediaTier::Avatar, url) {
                media_requests.push((MediaTier::Avatar, SmolStr::new(url)));
            }
            None
        }
    });
    let avatar_res_id = cached_avatar.as_ref().map(|c| c.resource_id.0);

    if let Some(img) = cached_avatar {
        if prev.is_none_or(|b| b.avatar_res_id != Some(img.resource_id.0))
            || !slot.last_avatar_img_vis
        {
            window.set_image(
                slot.avatar_img,
                ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Cover),
            );
            let _ = window.set_visual_style(
                slot.avatar_wrap,
                VisualStyle::default().with_radius(ctx.theme.radius.pill),
            );
            let _ = window.set_visual_style(
                slot.avatar_img,
                VisualStyle::default()
                    .with_radius(ctx.theme.radius.pill)
                    .with_opacity(1.0),
            );
            let _ = window.set_visual_style(
                slot.avatar_monogram,
                VisualStyle::default().with_opacity(0.0),
            );
            slot.last_avatar_img_vis = true;
        }
    } else {
        let avatar_was_img = slot.last_avatar_img_vis;
        if avatar_was_img || mode_changed || theme_changed {
            let _ = window.set_visual_style(
                slot.avatar_img,
                VisualStyle::default()
                    .with_radius(ctx.theme.radius.pill)
                    .with_opacity(0.0),
            );
            let _ = window.set_visual_style(
                slot.avatar_monogram,
                VisualStyle::default().with_opacity(1.0),
            );
            slot.last_avatar_img_vis = false;
        }
        if avatar_was_img
            || mode_changed
            || theme_changed
            || prev.is_none_or(|b| b.monogram != monogram || b.post_id != Some(post.canonical_id))
        {
            let _ = window.set_visual_style(
                slot.avatar_wrap,
                bg_vis(fg_pal.background, ctx.theme.radius.pill),
            );
            let mono_style = ctx
                .theme
                .text_style(TextRole::CompactLabel, fg_pal.foreground)
                .with_weight(600)
                .with_align(TextAlign::Center)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Clip)
                .with_max_lines(Some(1));
            if prev.is_none_or(|b| b.monogram.is_empty()) {
                set_layout_text_style_and_text(
                    window,
                    slot.avatar_monogram,
                    monogram.clone(),
                    mono_style,
                );
            } else {
                set_paint_text_style_and_text(
                    window,
                    slot.avatar_monogram,
                    monogram.clone(),
                    mono_style,
                );
            }
        }
    }

    let show_tr = !ctx.translation.is_showing_original(post.canonical_id);
    let tr_post = show_tr
        .then(|| {
            ctx.translation
                .peek_translated(post.canonical_id, ctx.locale)
        })
        .flatten();
    let body_text = tr_post
        .map(|t| t.body.clone())
        .unwrap_or_else(|| post.body_text.clone());
    let quote_body = tr_post
        .and_then(|t| t.quote_body.clone())
        .or_else(|| post.quote_text.clone())
        .unwrap_or_else(|| SmolStr::new_static(""));
    let quote_author = parts
        .quoted_content
        .map(|q| {
            let q_handle = ctx
                .engine
                .author_handle(q.x_user_id)
                .map(|h| format_smolstr!("@{}", h.trim_start_matches('@')))
                .unwrap_or_else(|| format_smolstr!("#{}", q.x_user_id));
            if let Some(q_name) = ctx.engine.author_display_name(q.x_user_id)
                && !q_name.eq_ignore_ascii_case(q_handle.trim_start_matches('@'))
            {
                format_smolstr!("{q_name} {q_handle}")
            } else {
                q_handle
            }
        })
        .unwrap_or_else(|| SmolStr::new_static(""));

    let rich_palette = RichTextPalette::from_theme(ctx.theme);
    let search_changed = prev.is_none_or(|b| b.search_needle.as_str() != ctx.search_needle_lower);
    let highlight_changed =
        prev.is_none_or(|b| b.highlight_keywords_sig != ctx.highlight_keywords_sig);
    if mode_changed
        || theme_changed
        || search_changed
        || highlight_changed
        || prev.is_none_or(|b| b.body_text != body_text)
    {
        let body_style = ctx
            .theme
            .text_style(TextRole::Body, p.text_primary)
            .with_wrap(TextWrap::Word)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(MAX_BODY_LINES));
        let body_spec = RichTextRenderSpec {
            search_needle_lower: ctx.search_needle_lower,
            highlight_keywords: &ctx.config.filter.highlight_keywords,
            colors: rich_palette,
            style: body_style,
        };
        set_rich_text_paint_only(window, slot.body_label, body_text.clone(), &body_spec);
        content_updated = true;
    }

    if post.has_quote {
        if mode_changed || prev.is_none_or(|b| b.quote_author != quote_author) {
            window.set_text_paint_only(slot.quote_author, quote_author.clone());
        }
        if mode_changed
            || theme_changed
            || search_changed
            || highlight_changed
            || prev.is_none_or(|b| b.quote_body != quote_body)
        {
            let qb_style = ctx
                .theme
                .text_style(TextRole::Meta, p.text_secondary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Ellipsis)
                .with_max_lines(Some(MAX_QUOTE_LINES));
            let qb_spec = RichTextRenderSpec {
                search_needle_lower: ctx.search_needle_lower,
                highlight_keywords: &ctx.config.filter.highlight_keywords,
                colors: rich_palette,
                style: qb_style,
            };
            set_rich_text_paint_only(window, slot.quote_body, quote_body.clone(), &qb_spec);
            content_updated = true;
        }
    }

    let eff_media = post_effective_media(&post.raw);
    let mut thumb_res_id = None;
    let mut thumb_badge = ThumbBadgeMode::Hidden;
    if ctx.has_thumbnail_flag && !eff_media.is_empty() {
        thumb_badge = resolve_thumb_badge(eff_media);
        let preview_url = first_media_preview_url(&eff_media[0]).trim();
        let cached_thumb = if !preview_url.is_empty() && !is_blocked_media_url(preview_url) {
            if let Some(hit) = ctx.media.peek(MediaTier::Thumbnail, preview_url) {
                Some(hit)
            } else {
                if !ctx.media.is_failed(preview_url)
                    && !ctx.media.is_in_flight(MediaTier::Thumbnail, preview_url)
                {
                    media_requests.push((MediaTier::Thumbnail, SmolStr::new(preview_url)));
                }
                None
            }
        } else {
            None
        };
        thumb_res_id = cached_thumb.as_ref().map(|c| c.resource_id.0);

        if let Some(img) = cached_thumb {
            if prev.is_none_or(|b| b.thumb_res_id != Some(img.resource_id.0))
                || !slot.last_thumb_img_vis
            {
                window.set_image(
                    slot.thumb_img,
                    ImageContent::new(img.resource_id, img.image).with_fit(ImageFit::Cover),
                );
                let _ = window.set_visual_style(
                    slot.thumb_img,
                    VisualStyle::default()
                        .with_radius(ctx.theme.radius.base)
                        .with_opacity(1.0),
                );
                slot.last_thumb_img_vis = true;
            }
        } else if slot.last_thumb_img_vis {
            let _ = window.set_visual_style(
                slot.thumb_img,
                VisualStyle::default()
                    .with_radius(ctx.theme.radius.base)
                    .with_opacity(0.0),
            );
            slot.last_thumb_img_vis = false;
        }

        let badge_vis = !matches!(thumb_badge, ThumbBadgeMode::Hidden);
        if slot.last_thumb_badge_vis != badge_vis {
            slot.last_thumb_badge_vis = badge_vis;
            let lay = if badge_vis {
                row_c(4.0)
                    .absolute()
                    .inset_right_top(px(6.0), px(6.0))
                    .padding(LogicalEdges::xy(px(6.0), px(2.0)))
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(slot.thumb_badge, lay);
        }
        let play_vis = matches!(
            thumb_badge,
            ThumbBadgeMode::Video | ThumbBadgeMode::MoreCount(_, true)
        );
        if slot.last_thumb_play_vis != play_vis {
            slot.last_thumb_play_vis = play_vis;
            let lay = if play_vis {
                ls().size(px(10.0), px(10.0)).flex_shrink(0.0)
            } else {
                ls().display_none()
            };
            let _ = window.set_layout_style(slot.thumb_badge_icon, lay);
        }
        if badge_vis
            && (mode_changed || locale_changed || prev.is_none_or(|b| b.thumb_badge != thumb_badge))
        {
            let lbl = match thumb_badge {
                ThumbBadgeMode::MoreCount(more, _) => {
                    t!(ctx.tr, "widget.x_feed.media_more_count", count = more)
                }
                ThumbBadgeMode::Video => ctx.tr.text("widget.x_feed.media_video"),
                ThumbBadgeMode::Gif => ctx.tr.text("widget.x_feed.media_gif"),
                ThumbBadgeMode::Hidden => SmolStr::new_static(""),
            };
            window.set_text(slot.thumb_badge_label, lbl);
        }
    } else {
        if slot.last_thumb_img_vis {
            let _ = window.set_visual_style(
                slot.thumb_img,
                VisualStyle::default()
                    .with_radius(ctx.theme.radius.base)
                    .with_opacity(0.0),
            );
            slot.last_thumb_img_vis = false;
        }
        if slot.last_thumb_badge_vis {
            slot.last_thumb_badge_vis = false;
            let _ = window.set_layout_style(slot.thumb_badge, ls().display_none());
        }
    }

    let total_chips = post.entities.chips.len().min(MAX_ROW_CHIPS);
    let max_chips_w = ctx.center_width_px.max(MIN_CENTER_WIDTH_PX);
    let mut visible_chips = 0usize;
    let mut used_chips_w = 0.0_f32;
    for idx in 0..total_chips {
        let est_w = estimate_entity_chip_width(&post.entities.chips[idx], ctx.market);
        let gap_w = if idx > 0 { 4.0 } else { 0.0 };
        let has_more = idx + 1 < total_chips || post.entities.overflow_count > 0;
        let overflow_reserve = if has_more { 36.0 } else { 0.0 };
        if idx > 0 && used_chips_w + gap_w + est_w + overflow_reserve > max_chips_w {
            break;
        }
        used_chips_w += gap_w + est_w;
        visible_chips += 1;
    }

    for (idx, chip_slot) in slot.chips.iter_mut().enumerate() {
        if idx < visible_chips {
            chip_slot.bind_entity(
                window,
                ctx.theme,
                &post.entities.chips[idx],
                ctx.market,
                theme_changed,
            );
        } else {
            chip_slot.hide(window);
        }
    }

    let overflow_count = post
        .entities
        .overflow_count
        .saturating_add((total_chips - visible_chips) as u16);
    let show_overflow = visible_chips > 0 && overflow_count > 0;
    if slot.last_overflow_vis != show_overflow {
        slot.last_overflow_vis = show_overflow;
        let lay = if show_overflow {
            row_c(0.0)
                .justify_center()
                .height(px(20.0))
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .flex_shrink(0.0)
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(slot.chips_overflow, lay);
    }
    if show_overflow && (mode_changed || prev.is_none_or(|b| b.overflow_count != overflow_count)) {
        window.set_text(
            slot.chips_overflow_label,
            format_smolstr!("+{overflow_count}"),
        );
    }

    let mut spark_symbol = SmolStr::new_static("");
    let mut spark_pct = SmolStr::new_static("");
    let mut spark_color = None;
    if ctx.show_sparkline_rail
        && let Some(primary) = &post.entities.primary_ticker
    {
        spark_symbol = primary.symbol.clone();
        let quote = ctx.market.quote_for(&primary.listing_key);
        spark_pct = quote
            .map(|q| format_change_pct(q.change_pct))
            .unwrap_or_else(|| SmolStr::new_static("--"));
        let pct_col = spark_pct_color(ctx.theme, quote.map(|q| q.change_pct));
        spark_color = Some(pct_col);
        *slot.bound_spark_target.borrow_mut() =
            Some((primary.listing_key.clone(), primary.symbol.clone()));

        let prev_sym = prev.map_or("", |b| b.spark_symbol.as_str());
        if mode_changed || prev_sym != spark_symbol.as_str() {
            if prev_sym.is_empty() {
                window.set_text(slot.spark_symbol_label, spark_symbol.clone());
            } else {
                window.set_text_paint_only(slot.spark_symbol_label, spark_symbol.clone());
            }
            let tip = t!(
                ctx.tr,
                "widget.x_feed.sparkline_24h_label",
                symbol = primary.symbol.as_str()
            );
            window.set_tooltip(slot.sparkline_hit, Some(tip));
            content_updated = true;
        }
        let col_changed = theme_changed || prev.is_none_or(|b| b.spark_pct_color != Some(pct_col));
        let prev_pct = prev.map_or("", |b| b.spark_pct.as_str());
        let pct_changed = prev_pct != spark_pct.as_str();
        if mode_changed || col_changed || pct_changed {
            let pct_style = ctx
                .theme
                .text_style(TextRole::NumericCompact, pct_col)
                .tabular()
                .with_align(TextAlign::End)
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Clip)
                .with_max_lines(Some(1));
            if prev_pct.is_empty() {
                set_layout_text_style_and_text(
                    window,
                    slot.spark_pct_label,
                    spark_pct.clone(),
                    pct_style,
                );
            } else {
                set_paint_text_style_and_text(
                    window,
                    slot.spark_pct_label,
                    spark_pct.clone(),
                    pct_style,
                );
            }
            content_updated = true;
        }
    } else {
        *slot.bound_spark_target.borrow_mut() = None;
    }

    if content_updated {
        bump_counter(|c| c.slot_content_updates += 1);
    }

    slot.binding = Some(SlotBinding {
        post_id: Some(post.canonical_id),
        selected,
        is_starred,
        gutter_keyword_badges,
        highlight_keywords_sig: ctx.highlight_keywords_sig,
        verified,
        is_thread,
        is_edited,
        tr_rev,
        quotes_ver,
        media_gen,
        entities_gen,
        search_needle: SmolStr::new(ctx.search_needle_lower),
        day_text: SmolStr::new_static(""),
        hms_text,
        date_text,
        repost_text,
        author_name,
        author_handle,
        monogram,
        avatar_res_id,
        body_text,
        quote_author,
        quote_body,
        thumb_res_id,
        thumb_badge,
        spark_symbol,
        spark_pct,
        spark_pct_color: spark_color,
        active_chips: visible_chips,
        overflow_count,
        center_width_px: center_w_q,
        theme_rev: ctx.theme_rev,
        locale: ctx.locale,
    });
}

pub struct XFeedViewDom {
    body_root: NodeId,
    toolbar_slot: NodeId,
    main_split: NodeId,
    feed_column: NodeId,
    rows_viewport: NodeId,
    rows_clip_host: NodeId,
    rows_layer: NodeId,
    sparkline_canvas: NodeId,
    sticky_root: NodeId,
    sticky_text: NodeId,
    scrollbar: OverlayScrollbarHandle,
    jump_pill_wrap: NodeId,
    jump_pill: ButtonHandle,
    empty_state_wrap: NodeId,
    empty_state_root: Option<NodeId>,
    dock_divider: NodeId,
    dock_slot: NodeId,
    context_menu: Option<MenuHandle>,
    slots: Vec<FeedRowSlot>,
    slot_post_ids: Vec<Option<u64>>,
    prev_slot_post_ids: Vec<Option<u64>>,
    flash_actions: Vec<XFeedSlotFlashAction>,
    active_pairs_scratch: Vec<(usize, usize)>,
    rendered_pairs: Vec<(usize, usize)>,
    sparkline_slots_scratch: Vec<SparklineSlot>,
    visible_listings_scratch: Vec<ListingKey>,
    media_requests_scratch: Vec<(MediaTier, SmolStr)>,
    rendered_range: Range<usize>,
    rendered_start_y: f32,
    rendered_end_y: f32,
    baked_rows_scroll_y: f32,
    last_rows_clip_y: f32,
    last_sparkline_sig: u64,
    sparkline_has_content: bool,
    window_dirty: bool,
    had_active_flashes: bool,
    last_rendered_vp_h: f32,
    last_rendered_feed_w_px: u16,
    last_rendered_show_sparklines: bool,
    last_rendered_show_thumbnails: bool,
    last_rendered_selected: Option<u64>,
    last_rendered_search: SmolStr,
    last_rendered_highlight_sig: u64,
    last_rendered_quotes_ver: u64,
    last_rendered_sparklines_ver: u64,
    last_rendered_media_gen: u64,
    last_rendered_tr_rev: u64,
    last_rendered_today: Option<LocalDate>,
    last_rendered_theme_rev: u64,
    last_rendered_locale: Locale,
    last_rendered_scheme: MarketColorScheme,
    shaper: TextShaper,
    theme_rev: u64,
    last_sticky_visible: bool,
    last_sticky_text: Option<SmolStr>,
    last_sticky_key: Option<(LocalDate, LocalDate, u32, Locale)>,
    last_sticky_push_y: f32,
    last_empty_kind: Option<EmptyViewKind>,
    empty_state_dirty: bool,
    last_jump_counts: (usize, usize),
    jump_pill_dirty: bool,
    last_presentation: InspectorPresentation,
    last_dock_w: f32,
    last_locale: Locale,
    emit: Rc<dyn Fn(XFeedUiAction)>,
}

impl XFeedViewDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        body_slot: NodeId,
        locale: Locale,
        emit: impl Fn(XFeedUiAction) + 'static,
    ) -> Self {
        let emit: Rc<dyn Fn(XFeedUiAction)> = Rc::new(emit);
        let p = ui.theme.palette;

        let body_root = mount_box_plain(
            ui,
            body_slot,
            ls().column().width_percent(1.0).height_percent(1.0),
        );
        ui.window.set_focus_policy(body_root, FocusPolicy::TabStop);

        let toolbar_h = ui.theme.chrome.pane_toolbar + px(1.0);
        let toolbar_slot = mount_box_plain(
            ui,
            body_root,
            ls().column()
                .width_percent(1.0)
                .height(toolbar_h)
                .flex_shrink(0.0),
        );

        let main_split = mount_box_plain(
            ui,
            body_root,
            ls().row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let feed_column = mount_box_plain(
            ui,
            main_split,
            ls().column()
                .relative()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0))
                .height_percent(1.0)
                .overflow_hidden(),
        );

        let rows_viewport = mount_box_plain(
            ui,
            feed_column,
            ls().relative()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .overflow_hidden(),
        );

        let rows_clip_host = mount_box_plain(
            ui,
            rows_viewport,
            ls().absolute().inset_all(px(0.0)).overflow_hidden(),
        );
        set_pointer_transparent(ui.window, rows_clip_host, true);
        ui.window
            .set_motion_scalar(rows_clip_host, PropertyKind::TranslateY, 0.0);

        let rows_layer = mount_box_plain(
            ui,
            rows_clip_host,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(0.0)),
        );
        set_pointer_transparent(ui.window, rows_layer, true);
        ui.window
            .set_motion_scalar(rows_layer, PropertyKind::TranslateY, 0.0);

        let sparkline_canvas = ui.mount_chart(
            rows_clip_host,
            ChartContent::new(),
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0),
        );
        set_pointer_transparent(ui.window, sparkline_canvas, true);
        ui.window
            .set_motion_scalar(sparkline_canvas, PropertyKind::TranslateY, 0.0);

        let sticky_root = ui.mount_box(
            rows_viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(DAY_HEADER_HEIGHT_PX))
                .row()
                .align_center()
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0))),
            VisualStyle::default().with_background(p.section_card),
        );
        ui.window.set_local_layer(sticky_root, LocalLayer::Raised);
        set_pointer_transparent(ui.window, sticky_root, false);
        set_cursor(ui.window, sticky_root, Cursor::Default);
        ui.window
            .set_motion_scalar(sticky_root, PropertyKind::TranslateY, -DAY_HEADER_HEIGHT_PX);
        let swallow_sticky = |ev: &RoutedEvent| -> Propagation {
            if matches!(
                ev,
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary | PointerButton::Secondary,
                    ..
                } | RoutedEvent::PointerUp {
                    button: PointerButton::Primary | PointerButton::Secondary,
                    ..
                } | RoutedEvent::Click {
                    button: PointerButton::Primary | PointerButton::Secondary,
                    ..
                }
            ) {
                Propagation::Stop
            } else {
                Propagation::Continue
            }
        };
        ui.window
            .on_event(sticky_root, EventPhase::Target, move |ev, _| {
                swallow_sticky(&ev.event)
            });
        ui.window
            .on_event(sticky_root, EventPhase::Bubble, move |ev, _| {
                swallow_sticky(&ev.event)
            });

        let sticky_style = ui
            .theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        let sticky_text = ui.mount_text_styled(
            sticky_root,
            SmolStr::new_static(""),
            sticky_style,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        set_pointer_transparent(ui.window, sticky_text, true);

        let emit_sb = Rc::clone(&emit);
        let scrollbar = OverlayScrollbar::vertical().mount(ui, rows_viewport, move |offset| {
            emit_sb(XFeedUiAction::ScrollTo(offset));
        });

        let jump_pill_wrap = mount_box_plain(
            ui,
            rows_viewport,
            ls().absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height_percent(1.0)
                .column()
                .align_center()
                .padding(LogicalEdges::xy(px(0.0), px(JUMP_PILL_TOP_INSET_PX)))
                .display_none(),
        );
        ui.window
            .set_local_layer(jump_pill_wrap, LocalLayer::Overlay);
        set_pointer_transparent(ui.window, jump_pill_wrap, true);

        let emit_jmp = Rc::clone(&emit);
        let jump_pill = Button::new("")
            .tone(ButtonTone::Primary)
            .size(ControlSize::Xs)
            .leading_icon(IconName::ArrowUp)
            .mount_with(ui, jump_pill_wrap, move || {
                emit_jmp(XFeedUiAction::JumpToNew);
            });

        let empty_state_wrap = mount_box_plain(
            ui,
            feed_column,
            col_w(0.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .align_center()
                .justify_center()
                .display_none(),
        );

        let dock_divider = ui.mount_box(
            main_split,
            ls().display_none(),
            VisualStyle::default().with_background(p.divider),
        );
        let dock_slot = mount_box_plain(ui, main_split, ls().display_none());

        let emit_scroll = Rc::clone(&emit);
        ui.window
            .on_event(rows_viewport, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event
                    && delta_y.is_finite()
                    && delta_y.abs() > 0.0
                {
                    emit_scroll(XFeedUiAction::ScrollDelta(delta_y));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let emit_key = Rc::clone(&emit);
            ui.window.on_event(body_root, phase, move |ev, win| {
                if let RoutedEvent::KeyDown { key, modifiers, .. } = ev.event {
                    let editing = win.focused_editor_ime_snapshot().is_some();
                    match key {
                        KeyCode::ArrowUp if !editing => {
                            emit_key(XFeedUiAction::KeyArrowUp);
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowDown if !editing => {
                            emit_key(XFeedUiAction::KeyArrowDown);
                            return Propagation::Stop;
                        }
                        KeyCode::Enter if !editing => {
                            emit_key(XFeedUiAction::KeyEnter);
                            return Propagation::Stop;
                        }
                        KeyCode::Escape => {
                            emit_key(XFeedUiAction::KeyEscape);
                            return Propagation::Stop;
                        }
                        KeyCode::Slash if modifiers.is_empty() && !editing => {
                            emit_key(XFeedUiAction::FocusSearch);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });
        }

        let mut shaper = TextShaper::new();
        shaper.set_locale(Some(locale.as_str()));

        Self {
            body_root,
            toolbar_slot,
            main_split,
            feed_column,
            rows_viewport,
            rows_clip_host,
            rows_layer,
            sparkline_canvas,
            sticky_root,
            sticky_text,
            scrollbar,
            jump_pill_wrap,
            jump_pill,
            empty_state_wrap,
            empty_state_root: None,
            dock_divider,
            dock_slot,
            context_menu: None,
            slots: Vec::new(),
            slot_post_ids: Vec::new(),
            prev_slot_post_ids: Vec::new(),
            flash_actions: Vec::new(),
            active_pairs_scratch: Vec::new(),
            rendered_pairs: Vec::new(),
            sparkline_slots_scratch: Vec::new(),
            visible_listings_scratch: Vec::new(),
            media_requests_scratch: Vec::new(),
            rendered_range: 0..0,
            rendered_start_y: 0.0,
            rendered_end_y: 0.0,
            baked_rows_scroll_y: 0.0,
            last_rows_clip_y: 0.0,
            last_sparkline_sig: 0,
            sparkline_has_content: false,
            window_dirty: true,
            had_active_flashes: false,
            last_rendered_vp_h: -1.0,
            last_rendered_feed_w_px: 0,
            last_rendered_show_sparklines: true,
            last_rendered_show_thumbnails: true,
            last_rendered_selected: None,
            last_rendered_search: SmolStr::new_static(""),
            last_rendered_highlight_sig: 0,
            last_rendered_quotes_ver: 0,
            last_rendered_sparklines_ver: 0,
            last_rendered_media_gen: 0,
            last_rendered_tr_rev: 0,
            last_rendered_today: None,
            last_rendered_theme_rev: 0,
            last_rendered_locale: locale,
            last_rendered_scheme: ui.theme.config.market_scheme,
            shaper,
            theme_rev: 1,
            last_sticky_visible: false,
            last_sticky_text: None,
            last_sticky_key: None,
            last_sticky_push_y: -DAY_HEADER_HEIGHT_PX,
            last_empty_kind: None,
            empty_state_dirty: false,
            last_jump_counts: (0, 0),
            jump_pill_dirty: false,
            last_presentation: InspectorPresentation::Closed,
            last_dock_w: 0.0,
            last_locale: locale,
            emit,
        }
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn toolbar_slot(&self) -> NodeId {
        self.toolbar_slot
    }

    pub const fn main_split_node(&self) -> NodeId {
        self.main_split
    }

    pub const fn feed_column_node(&self) -> NodeId {
        self.feed_column
    }

    pub const fn rows_viewport(&self) -> NodeId {
        self.rows_viewport
    }

    pub const fn rows_clip_host(&self) -> NodeId {
        self.rows_clip_host
    }

    pub const fn rows_layer(&self) -> NodeId {
        self.rows_layer
    }

    pub const fn sparkline_canvas(&self) -> NodeId {
        self.sparkline_canvas
    }

    pub const fn sticky_header_node(&self) -> NodeId {
        self.sticky_root
    }

    pub const fn jump_pill_node(&self) -> NodeId {
        self.jump_pill.root()
    }

    pub const fn dock_divider_node(&self) -> NodeId {
        self.dock_divider
    }

    pub const fn dock_slot_node(&self) -> NodeId {
        self.dock_slot
    }

    pub const fn empty_state_kind(&self) -> Option<EmptyViewKind> {
        self.last_empty_kind
    }

    pub fn active_context_menu_node(&self) -> Option<NodeId> {
        self.context_menu.as_ref().map(MenuHandle::panel)
    }

    pub fn row_slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn row_slot_root(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.root)
    }

    pub fn row_slot_key(&self, idx: usize) -> Option<RowSlotKey> {
        self.slots.get(idx).and_then(|s| s.active_row_key)
    }

    pub fn row_slot_post_id(&self, idx: usize) -> Option<u64> {
        self.slots.get(idx).and_then(|s| {
            if s.parked {
                None
            } else {
                s.binding.as_ref().and_then(|b| b.post_id)
            }
        })
    }

    pub fn row_slot_sparkline_hit(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.sparkline_hit)
    }

    pub fn row_slot_thumbnail_node(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.thumb_wrap)
    }

    pub fn row_slot_chip_nodes(&self, idx: usize) -> Vec<NodeId> {
        self.slots
            .get(idx)
            .map_or_else(Vec::new, FeedRowSlot::active_chip_nodes)
    }

    pub fn row_slot_keyword_badge_nodes(&self, idx: usize) -> Vec<NodeId> {
        self.slots
            .get(idx)
            .map_or_else(Vec::new, FeedRowSlot::active_keyword_badge_nodes)
    }

    pub fn row_slot_gutter_node(&self, idx: usize) -> Option<NodeId> {
        self.slots.get(idx).map(|s| s.gutter_col)
    }

    pub fn visible_listings(&self) -> &[ListingKey] {
        &self.visible_listings_scratch
    }

    pub fn drain_media_requests(&mut self) -> std::vec::Drain<'_, (MediaTier, SmolStr)> {
        self.media_requests_scratch.drain(..)
    }

    pub fn compute_expected_feed_w(
        &self,
        panel_w: f32,
        presentation: InspectorPresentation,
    ) -> f32 {
        if !panel_w.is_finite() {
            return 0.0;
        }
        match presentation {
            InspectorPresentation::Docked => {
                let dock_w = compute_dock_width(panel_w);
                (panel_w - dock_w - DOCK_DIVIDER_PX).max(0.0)
            }
            InspectorPresentation::Closed | InspectorPresentation::Modal => panel_w.max(0.0),
        }
    }

    pub fn panel_width(&self, window: &Window) -> f32 {
        window.node_screen_rect(self.body_root).size.width.0
    }

    pub fn rows_viewport_size(&self, window: &Window) -> (f32, f32) {
        let sz = window.node_screen_rect(self.rows_viewport).size;
        (sz.width.0, sz.height.0)
    }

    pub fn focus_body(&self, window: &mut Window) -> bool {
        window.focus_node(self.body_root, false)
    }

    pub fn mark_window_dirty(&mut self) {
        self.window_dirty = true;
    }

    pub fn invalidate_slot_bindings(&mut self) {
        for slot in &mut self.slots {
            slot.active_row_key = None;
            slot.binding = None;
            slot.last_mode_day = None;
            slot.last_state_selected = None;
        }
        self.window_dirty = true;
        self.last_sparkline_sig = 0;
        self.last_sticky_text = None;
        self.last_sticky_key = None;
        self.empty_state_dirty = true;
        self.jump_pill_dirty = true;
    }

    pub fn sync_dock_layout(
        &mut self,
        window: &mut Window,
        presentation: InspectorPresentation,
        panel_w: f32,
    ) {
        let dock_w = compute_dock_width(panel_w);
        if self.last_presentation == presentation
            && (presentation != InspectorPresentation::Docked
                || (self.last_dock_w - dock_w).abs() <= 0.5)
        {
            return;
        }
        self.last_presentation = presentation;
        self.last_dock_w = dock_w;
        match presentation {
            InspectorPresentation::Docked => {
                let _ = window.set_layout_style(
                    self.dock_divider,
                    ls().width(px(DOCK_DIVIDER_PX))
                        .height_percent(1.0)
                        .flex_shrink(0.0),
                );
                let _ = window.set_layout_style(
                    self.dock_slot,
                    ls().width(px(dock_w))
                        .height_percent(1.0)
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
            }
            InspectorPresentation::Closed | InspectorPresentation::Modal => {
                let _ = window.set_layout_style(self.dock_divider, ls().display_none());
                let _ = window.set_layout_style(self.dock_slot, ls().display_none());
            }
        }
    }

    pub fn refresh_theme_and_locale(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        locale: Locale,
    ) -> bool {
        let locale_changed = self.last_locale != locale;
        self.last_locale = locale;
        self.theme_rev = self.theme_rev.wrapping_add(1).max(1);
        self.shaper.set_locale(Some(locale.as_str()));

        let p = theme.palette;
        let _ = window.set_visual_style(
            self.sticky_root,
            VisualStyle::default().with_background(p.section_card),
        );
        let sticky_style = theme
            .text_style(TextRole::CompactLabel, p.text_primary)
            .tabular()
            .with_wrap(TextWrap::NoWrap)
            .with_overflow(TextOverflow::Ellipsis)
            .with_max_lines(Some(1));
        if let Some(prev) = window
            .text_content(self.sticky_text)
            .map(|c| c.text.clone())
        {
            set_paint_text_style_and_text(window, self.sticky_text, prev, sticky_style);
        }
        let _ = window.set_visual_style(
            self.dock_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.scrollbar.sync_theme(window, theme);
        self.jump_pill.sync_theme(window, theme);

        for slot in &mut self.slots {
            slot.sync_theme_styles(window, theme);
        }

        self.empty_state_dirty = true;
        self.jump_pill_dirty = true;
        self.last_sticky_key = None;
        self.last_sparkline_sig = 0;
        self.window_dirty = true;
        locale_changed
    }

    pub fn open_context_menu(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        args: ContextMenuArgs,
    ) {
        self.close_context_menu(window);
        let mut entries = Vec::with_capacity(7);
        let monitored_action_meta = args.monitored_account.as_ref().map(|acc| {
            let handle = acc.handle.trim_start_matches('@');
            let (focus_label, focus_icon) = if acc.is_focused {
                (
                    t!(tr, "widget.x_feed.ctx_clear_focus_account", handle = handle),
                    IconName::FilterOff,
                )
            } else {
                (
                    t!(tr, "widget.x_feed.ctx_focus_account", handle = handle),
                    IconName::Filter,
                )
            };
            let (star_label, star_icon) = if acc.is_starred {
                (
                    t!(tr, "widget.x_feed.ctx_unstar_account", handle = handle),
                    IconName::StarFill,
                )
            } else {
                (
                    t!(tr, "widget.x_feed.ctx_star_account", handle = handle),
                    IconName::Star,
                )
            };
            let (mute_label, mute_icon) = if acc.is_muted {
                (
                    t!(tr, "widget.x_feed.ctx_unmute_account", handle = handle),
                    IconName::Eye,
                )
            } else {
                (
                    t!(tr, "widget.x_feed.ctx_mute_account", handle = handle),
                    IconName::EyeOff,
                )
            };
            entries.push(MenuEntry::Item(
                MenuItem::new("focus", focus_label).icon(focus_icon),
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new("star", star_label).icon(star_icon),
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new("mute", mute_label).icon(mute_icon),
            ));
            entries.push(MenuEntry::Divider);
            (acc.user_id, acc.is_focused)
        });

        entries.push(MenuEntry::Item(
            MenuItem::new("copy_text", tr.text("widget.x_feed.copy_text")).icon(IconName::Copy),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new("copy_link", tr.text("widget.x_feed.copy_link")).icon(IconName::Link),
        ));
        entries.push(MenuEntry::Item(
            MenuItem::new("open_on_x", tr.text("widget.x_feed.open_on_x"))
                .icon(IconName::ExternalLink),
        ));

        let post_id = args.post_id;
        let emit = Rc::clone(&self.emit);
        let menu_pid: Rc<Cell<Option<PopupId>>> = Rc::new(Cell::new(None));
        let menu_pid_cb = Rc::clone(&menu_pid);
        let mut ui = UiContext::new(window, Arc::clone(theme));
        let menu = ContextMenu::new(entries).open_at(&mut ui, args.pos, move |id| {
            match id.as_str() {
                "focus" => {
                    if let Some((user_id, is_focused)) = monitored_action_meta {
                        if is_focused {
                            emit(XFeedUiAction::ClearAuthorFocus);
                        } else {
                            emit(XFeedUiAction::FocusAuthor(user_id));
                        }
                    }
                }
                "star" => {
                    if let Some((user_id, _)) = monitored_action_meta {
                        emit(XFeedUiAction::ToggleStarredAuthor(user_id));
                    }
                }
                "mute" => {
                    if let Some((user_id, _)) = monitored_action_meta {
                        emit(XFeedUiAction::ToggleMuteAuthor(user_id));
                    }
                }
                "copy_text" => emit(XFeedUiAction::CopyPostText(post_id)),
                "copy_link" => emit(XFeedUiAction::CopyPostLink(post_id)),
                "open_on_x" => emit(XFeedUiAction::OpenPostOnX(post_id)),
                _ => {}
            }
            if let Some(pid) = menu_pid_cb.get() {
                emit(XFeedUiAction::ContextMenuClosed(u64::from(pid.0)));
            }
        });
        menu_pid.set(Some(menu.id()));
        self.context_menu = Some(menu);
    }

    pub fn close_context_menu(&mut self, window: &mut Window) {
        if let Some(menu) = self.context_menu.take()
            && window.is_alive(menu.panel())
        {
            menu.close(window);
        }
    }

    pub fn on_context_menu_closed(&mut self, pid: u64) {
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| u64::from(m.id().0) == pid)
        {
            self.context_menu = None;
        }
    }

    pub fn prune_closed_context_menu(&mut self, window: &Window) {
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| !window.is_alive(m.panel()))
        {
            self.context_menu = None;
        }
    }

    pub fn shape_visible_and_reconcile(
        &mut self,
        engine: &mut XFeedEngine,
        args: &ShapeReconcileArgs<'_>,
        scroll_y: &mut f32,
    ) {
        let vp_h = if args.vp_h.is_finite() && args.vp_h > 0.0 {
            args.vp_h
        } else {
            0.0
        };
        if !(args.feed_w.is_finite() && args.feed_w > 0.0) || engine.rows.is_empty() {
            let max_scroll = (engine.total_height - vp_h).max(0.0);
            *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
            return;
        }

        let approx_range = engine.visible_window(*scroll_y, vp_h, OVERSCAN_ROWS);
        if approx_range.is_empty() {
            let max_scroll = (engine.total_height - vp_h).max(0.0);
            *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
            return;
        }

        let clean_scale = if args.scale.is_finite() {
            args.scale.max(1.0)
        } else {
            1.0
        };
        let dpi_slack = if (clean_scale - 1.0).abs() > 0.01 {
            (2.0 / clean_scale).max(1.0)
        } else {
            0.5
        };

        let cols = compute_row_columns(args.feed_w, args.config.market.show_sparklines);
        let center_w = (cols.center_width_px - dpi_slack).max(MIN_CENTER_WIDTH_PX);
        let quote_w = (cols.quote_text_width_px - dpi_slack).max(MIN_CENTER_WIDTH_PX * 0.5);
        let tr_rev = args.translation.revision();
        let first_vis_idx = engine
            .visible_window(*scroll_y, vp_h, 0)
            .start
            .min(engine.rows.len());

        let mut cache_hits = 0u64;
        let mut cache_misses = 0u64;
        let mut scroll_delta = 0.0_f32;
        let mut touched_rendered = false;

        for row_idx in approx_range {
            let DisplayRow::Post {
                post_id,
                gutter_keyword_badges,
                ..
            } = engine.rows[row_idx]
            else {
                continue;
            };
            let Some(post) = engine.get_by_id(post_id) else {
                continue;
            };
            let flags = RowShapeFlags {
                has_repost: post.is_repost,
                has_quote: post.has_quote,
                has_thumbnail: args.config.filter.show_thumbnails && post.has_media,
                has_chips: !post.entities.chips.is_empty(),
                show_sparkline_rail: cols.show_sparkline_rail
                    && post.entities.primary_ticker.is_some(),
                compact_gutter: cols.compact_gutter,
                gutter_keyword_badges: if cols.compact_gutter {
                    0
                } else {
                    gutter_keyword_badges
                },
            };
            let key = exact_height_key(post_id, args.feed_w, tr_rev, args.locale, flags);
            let metrics = if let Some(&cached) = engine.exact_heights.get(&key) {
                cache_hits += 1;
                if engine.row_shapes.get(row_idx) == Some(&cached.shape)
                    && (engine.row_heights[row_idx] - cached.total_h).abs() <= 0.01
                {
                    continue;
                }
                cached
            } else {
                cache_misses += 1;
                let show_tr = !args.translation.is_showing_original(post_id);
                let tr_post = show_tr
                    .then(|| args.translation.peek_translated(post_id, args.locale))
                    .flatten();
                let body_str = tr_post
                    .map(|t| t.body.as_str())
                    .unwrap_or(post.body_text.as_str());
                let quote_str = tr_post
                    .and_then(|t| t.quote_body.as_deref())
                    .or(post.quote_text.as_deref());
                let input = RowMeasureInput {
                    body_text: body_str,
                    quote_text: quote_str,
                    flags,
                    center_width_px: center_w,
                    quote_text_width_px: quote_w,
                };
                measure_row_height_exact(&mut self.shaper, &input, args.theme)
            };

            let prev_shape = engine.row_shapes[row_idx];
            let d = engine.reconcile_exact_height(row_idx, key, metrics, first_vis_idx);
            scroll_delta += d;
            if (d.abs() > 0.001 || prev_shape != metrics.shape)
                && row_idx >= self.rendered_range.start
                && row_idx < self.rendered_range.end
            {
                touched_rendered = true;
            }
        }

        if cache_hits > 0 || cache_misses > 0 {
            bump_counter(|c| {
                c.shaper_cache_hits += cache_hits;
                c.shaper_cache_misses += cache_misses;
            });
        }

        if scroll_delta.abs() > 0.001 {
            *scroll_y += scroll_delta;
            self.rendered_start_y = (self.rendered_start_y + scroll_delta).max(0.0);
            if self.rendered_end_y < f32::MAX {
                self.rendered_end_y += scroll_delta;
            }
            self.window_dirty = true;
        } else if touched_rendered {
            self.window_dirty = true;
        }

        let max_scroll = (engine.total_height - vp_h).max(0.0);
        *scroll_y = clamp_f32(*scroll_y, 0.0, max_scroll);
    }

    pub fn needs_window_recompute(&self, args: &FeedSyncArgs<'_>) -> bool {
        let today = local_today(args.now_ms, args.tz_offset);
        let feed_w_px = quantize_width_px(args.feed_w);
        let scheme = args.theme.config.market_scheme;
        let highlight_sig = highlight_keywords_signature(&args.config.filter.highlight_keywords);
        self.window_dirty
            || (args.engine.rows.is_empty() != self.rendered_range.is_empty())
            || self.rendered_range.end > args.engine.rows.len()
            || (self.last_rendered_vp_h - args.vp_h).abs() > 0.5
            || self.last_rendered_feed_w_px != feed_w_px
            || self.last_rendered_show_sparklines != args.config.market.show_sparklines
            || self.last_rendered_show_thumbnails != args.config.filter.show_thumbnails
            || self.last_rendered_theme_rev != self.theme_rev
            || self.last_rendered_locale != args.locale
            || self.last_rendered_scheme != scheme
            || self.last_rendered_selected != args.selected_post_id
            || self.last_rendered_search.as_str() != args.search_needle_lower
            || self.last_rendered_highlight_sig != highlight_sig
            || self.last_rendered_quotes_ver != args.market.quotes_version()
            || self.last_rendered_sparklines_ver != args.market.sparklines_version()
            || self.last_rendered_media_gen != args.media.media_gen()
            || self.last_rendered_tr_rev != args.translation.revision()
            || self.last_rendered_today != Some(today)
            || (self.rendered_range.start > 0 && args.scroll_y < self.rendered_start_y)
            || (self.rendered_range.end < args.engine.rows.len()
                && args.scroll_y + args.vp_h > self.rendered_end_y)
    }

    pub fn sync_feed_view(
        &mut self,
        window: &mut Window,
        args: &FeedSyncArgs<'_>,
        flashes: &mut XFeedFlashTracker,
        sparkline_cache: &mut SparklineCache,
    ) {
        self.sync_empty_state(window, args.theme, args.tr, args.empty_kind);
        self.sync_jump_pill(
            window,
            args.tr,
            args.unseen_above_count,
            args.unseen_starred_count,
        );

        let today = local_today(args.now_ms, args.tz_offset);
        let vp_h = if args.vp_h.is_finite() && args.vp_h > 0.0 {
            args.vp_h
        } else {
            0.0
        };
        let scroll_y = if args.scroll_y.is_finite() && args.scroll_y > 0.0 {
            args.scroll_y
        } else {
            0.0
        };

        self.scrollbar
            .sync(window, vp_h, args.engine.total_height.max(0.0), scroll_y);
        let sticky = if args.empty_kind.is_some() {
            None
        } else {
            args.engine.sticky_day_header(scroll_y)
        };
        let sticky_bottom = sticky.map_or(0.0, |s| {
            let push_y = if s.push_y.is_finite() { s.push_y } else { 0.0 };
            (DAY_HEADER_HEIGHT_PX + push_y).max(0.0)
        });
        self.sync_sticky_header(window, args.tr, sticky, today);
        if (self.last_rows_clip_y - sticky_bottom).abs() > 0.05 {
            self.last_rows_clip_y = sticky_bottom;
            window.set_motion_scalar(self.rows_clip_host, PropertyKind::TranslateY, sticky_bottom);
        }

        if args.empty_kind.is_some() || args.engine.rows.is_empty() {
            for slot in &mut self.slots {
                slot.park(window);
            }
            self.rendered_pairs.clear();
            self.rendered_range = 0..0;
            self.visible_listings_scratch.clear();
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, 0.0);
            self.clear_sparkline_canvas(window, sparkline_cache, scroll_y, 0.0);
            self.window_dirty = false;
            return;
        }

        let needed_pool = ((vp_h.max(200.0) / MIN_ROW_POOL_ESTIMATE_H_PX).ceil() as usize
            + OVERSCAN_ROWS * 2
            + 4)
        .clamp(16, MAX_SLOT_POOL);
        while self.slots.len() < needed_pool {
            bump_counter(|c| c.slot_pool_rebuilds += 1);
            let mut ui = UiContext::new(window, Arc::clone(args.theme));
            let slot = FeedRowSlot::mount(&mut ui, self.rows_layer, &self.emit);
            self.slots.push(slot);
        }

        if !self.needs_window_recompute(args) {
            let rows_dy = -(scroll_y - self.baked_rows_scroll_y) - sticky_bottom;
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, rows_dy);
            let spark_dy = -(scroll_y - sparkline_cache.baked_scroll_y()) - sticky_bottom;
            window.set_motion_scalar(self.sparkline_canvas, PropertyKind::TranslateY, spark_dy);
            if !self.slots.is_empty() {
                bump_counter(|c| c.motion_only_frames += 1);
            }
            self.sync_flashes_if_needed(window, args.theme, flashes);
            return;
        }

        let prev_counters = x_feed_render_counters();
        let feed_w_px = quantize_width_px(args.feed_w);
        let cols = compute_row_columns(args.feed_w, args.config.market.show_sparklines);
        let highlight_sig = highlight_keywords_signature(&args.config.filter.highlight_keywords);

        self.window_dirty = false;
        self.last_rendered_vp_h = vp_h;
        self.last_rendered_feed_w_px = feed_w_px;
        self.last_rendered_show_sparklines = args.config.market.show_sparklines;
        self.last_rendered_show_thumbnails = args.config.filter.show_thumbnails;
        self.last_rendered_selected = args.selected_post_id;
        if self.last_rendered_search.as_str() != args.search_needle_lower {
            self.last_rendered_search = SmolStr::new(args.search_needle_lower);
        }
        self.last_rendered_highlight_sig = highlight_sig;
        self.last_rendered_quotes_ver = args.market.quotes_version();
        self.last_rendered_sparklines_ver = args.market.sparklines_version();
        self.last_rendered_media_gen = args.media.media_gen();
        self.last_rendered_tr_rev = args.translation.revision();
        self.last_rendered_today = Some(today);
        self.last_rendered_theme_rev = self.theme_rev;
        self.last_rendered_locale = args.locale;
        self.last_rendered_scheme = args.theme.config.market_scheme;

        let vis_range = args.engine.visible_window(scroll_y, vp_h, OVERSCAN_ROWS);
        let vis_len = vis_range.len().min(self.slots.len()).min(MAX_SLOT_POOL);
        let actual_end = vis_range.start + vis_len;
        self.rendered_range = vis_range.start..actual_end;
        self.rendered_start_y = if vis_range.start == 0 || vis_len == 0 {
            0.0
        } else {
            args.engine.row_offsets[vis_range.start]
        };
        self.rendered_end_y = if actual_end >= args.engine.rows.len() || vis_len == 0 {
            f32::MAX
        } else {
            args.engine.row_offsets[actual_end - 1] + args.engine.row_heights[actual_end - 1]
        };

        let mut row_to_slot: [Option<usize>; MAX_SLOT_POOL] = [None; MAX_SLOT_POOL];
        let mut slot_taken: [bool; MAX_SLOT_POOL] = [false; MAX_SLOT_POOL];

        for (rel_idx, row_idx) in vis_range.clone().take(vis_len).enumerate() {
            let row = &args.engine.rows[row_idx];
            if let Some((slot_idx, _)) = self.slots.iter().enumerate().find(|(s_idx, s)| {
                !slot_taken[*s_idx]
                    && s.active_row_key
                        .is_some_and(|key| display_row_matches_key(row, key))
            }) {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (rel_idx, row_idx) in vis_range.clone().take(vis_len).enumerate() {
            if row_to_slot[rel_idx].is_some() {
                continue;
            }
            let target_shape = args.engine.row_shapes[row_idx];
            if let Some((slot_idx, _)) = self
                .slots
                .iter()
                .enumerate()
                .find(|(s_idx, s)| !slot_taken[*s_idx] && s.current_shape == Some(target_shape))
            {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (rel_idx, _) in vis_range.clone().take(vis_len).enumerate() {
            if row_to_slot[rel_idx].is_some() {
                continue;
            }
            if let Some(slot_idx) = slot_taken[..self.slots.len()]
                .iter()
                .position(|&taken| !taken)
            {
                row_to_slot[rel_idx] = Some(slot_idx);
                slot_taken[slot_idx] = true;
            }
        }

        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            if !slot_taken[slot_idx] {
                slot.park(window);
            }
        }

        let mut active_pairs = std::mem::take(&mut self.active_pairs_scratch);
        active_pairs.clear();
        for (rel_idx, row_idx) in vis_range.take(vis_len).enumerate() {
            if let Some(slot_idx) = row_to_slot[rel_idx] {
                active_pairs.push((row_idx, slot_idx));
            }
        }

        self.baked_rows_scroll_y = scroll_y;
        window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, -sticky_bottom);
        self.visible_listings_scratch.clear();
        let mut media_requests = std::mem::take(&mut self.media_requests_scratch);

        for &(row_idx, slot_idx) in &active_pairs {
            let top_y = args.engine.row_offsets[row_idx] - scroll_y;
            let row = args.engine.rows[row_idx];
            let shape = args.engine.row_shapes[row_idx];
            let total_h = args.engine.row_heights[row_idx];

            let slot = &mut self.slots[slot_idx];
            let was_parked = slot.parked;
            slot.parked = false;
            if !slot
                .active_row_key
                .is_some_and(|key| display_row_matches_key(&row, key))
            {
                slot.active_row_key = Some(row.slot_key());
            }
            slot.set_layout_position(window, top_y, total_h, was_parked);
            slot.apply_shape(window, shape, args.theme);

            match row {
                DisplayRow::DayHeader { date, count } => {
                    let dh_ctx = DayHeaderBindContext {
                        theme: args.theme,
                        tr: args.tr,
                        date,
                        count,
                        today,
                        theme_rev: self.theme_rev,
                        locale: args.locale,
                        was_parked,
                    };
                    bind_day_header_slot(slot, window, &dh_ctx);
                }
                DisplayRow::Post {
                    post_id,
                    is_starred,
                    gutter_keyword_badges,
                } => {
                    let Some(post) = args.engine.get_by_id(post_id) else {
                        continue;
                    };
                    if let Some(primary) = &post.entities.primary_ticker
                        && !self.visible_listings_scratch.contains(&primary.listing_key)
                    {
                        self.visible_listings_scratch
                            .push(primary.listing_key.clone());
                    }
                    for entity in &post.entities.chips {
                        if let PostEntity::SpotTicker(ticker) = entity
                            && !self.visible_listings_scratch.contains(&ticker.listing_key)
                        {
                            self.visible_listings_scratch
                                .push(ticker.listing_key.clone());
                        }
                    }

                    let bind_ctx = PostBindContext {
                        theme: args.theme,
                        tr: args.tr,
                        locale: args.locale,
                        engine: args.engine,
                        config: args.config,
                        market: args.market,
                        media: args.media,
                        translation: args.translation,
                        selected_post_id: args.selected_post_id,
                        search_needle_lower: args.search_needle_lower,
                        highlight_keywords_sig: highlight_sig,
                        theme_rev: self.theme_rev,
                        is_starred,
                        gutter_keyword_badges,
                        compact_gutter: cols.compact_gutter,
                        was_parked,
                        show_sparkline_rail: cols.show_sparkline_rail
                            && post.entities.primary_ticker.is_some(),
                        has_thumbnail_flag: args.config.filter.show_thumbnails && post.has_media,
                        center_width_px: cols.center_width_px,
                    };
                    bind_post_slot(slot, window, post, &bind_ctx, &mut media_requests);
                }
            }
        }

        self.media_requests_scratch = media_requests;
        self.rendered_pairs.clear();
        self.rendered_pairs.extend_from_slice(&active_pairs);
        active_pairs.clear();
        self.active_pairs_scratch = active_pairs;

        self.sync_sparkline_canvas(
            window,
            args,
            cols.show_sparkline_rail,
            scroll_y,
            sticky_bottom,
            sparkline_cache,
        );

        let after_counters = x_feed_render_counters();
        if after_counters.slot_pool_rebuilds == prev_counters.slot_pool_rebuilds
            && after_counters.slot_layout_mutations == prev_counters.slot_layout_mutations
            && after_counters.slot_content_updates == prev_counters.slot_content_updates
            && after_counters.sparkline_rebuilds == prev_counters.sparkline_rebuilds
            && !self.slots.is_empty()
        {
            bump_counter(|c| c.motion_only_frames += 1);
        }

        self.sync_flashes_if_needed(window, args.theme, flashes);
    }

    fn clear_sparkline_canvas(
        &mut self,
        window: &mut Window,
        sparkline_cache: &mut SparklineCache,
        scroll_y: f32,
        sticky_bottom: f32,
    ) {
        self.last_sparkline_sig = 0;
        sparkline_cache.set_baked_scroll_y(scroll_y);
        window.set_motion_scalar(
            self.sparkline_canvas,
            PropertyKind::TranslateY,
            -sticky_bottom,
        );
        if self.sparkline_has_content {
            window.set_chart(self.sparkline_canvas, ChartContent::new());
            self.sparkline_has_content = false;
        }
    }

    fn sync_sparkline_canvas(
        &mut self,
        window: &mut Window,
        args: &FeedSyncArgs<'_>,
        show_sparkline_rail: bool,
        scroll_y: f32,
        sticky_bottom: f32,
        sparkline_cache: &mut SparklineCache,
    ) {
        if !show_sparkline_rail || !(args.feed_w.is_finite() && args.feed_w > 0.0) {
            self.clear_sparkline_canvas(window, sparkline_cache, scroll_y, sticky_bottom);
            return;
        }

        let scheme = args.theme.config.market_scheme;
        let feed_w_px = quantize_width_px(args.feed_w);
        let spark_x =
            (args.feed_w - ROW_PAD_X_PX - SPARKLINE_RAIL_W_PX + SPARKLINE_RAIL_PAD_X_PX).max(0.0);

        let mut hasher = AHasher::default();
        feed_w_px.hash(&mut hasher);
        self.theme_rev.hash(&mut hasher);
        scheme.hash(&mut hasher);
        let mut slot_count = 0usize;

        for &(row_idx, _) in &self.rendered_pairs {
            let DisplayRow::Post { post_id, .. } = args.engine.rows[row_idx] else {
                continue;
            };
            let Some(post) = args.engine.get_by_id(post_id) else {
                continue;
            };
            let Some(primary) = &post.entities.primary_ticker else {
                continue;
            };
            let series_ver = args
                .market
                .sparkline_for(&primary.listing_key)
                .map_or(0, |s| s.version);
            let quote_ver = args
                .market
                .quote_for(&primary.listing_key)
                .map_or(0, |q| q.version);
            if series_ver == 0 && quote_ver == 0 {
                continue;
            }
            slot_count += 1;
            post_id.hash(&mut hasher);
            args.engine.row_offsets[row_idx].to_bits().hash(&mut hasher);
            primary.listing_key.hash(&mut hasher);
            series_ver.hash(&mut hasher);
            quote_ver.hash(&mut hasher);
            post.raw.content.timestamp_ms.as_i64().hash(&mut hasher);
        }

        if slot_count == 0 {
            self.clear_sparkline_canvas(window, sparkline_cache, scroll_y, sticky_bottom);
            return;
        }

        let sig = hasher.finish().max(1);
        if sig == self.last_sparkline_sig && self.sparkline_has_content {
            let spark_dy = -(scroll_y - sparkline_cache.baked_scroll_y()) - sticky_bottom;
            window.set_motion_scalar(self.sparkline_canvas, PropertyKind::TranslateY, spark_dy);
            return;
        }

        self.sparkline_slots_scratch.clear();
        for &(row_idx, _) in &self.rendered_pairs {
            let DisplayRow::Post { post_id, .. } = args.engine.rows[row_idx] else {
                continue;
            };
            let Some(post) = args.engine.get_by_id(post_id) else {
                continue;
            };
            let Some(primary) = &post.entities.primary_ticker else {
                continue;
            };
            if args.market.sparkline_for(&primary.listing_key).is_none()
                && args.market.quote_for(&primary.listing_key).is_none()
            {
                continue;
            }
            let oy = (args.engine.row_offsets[row_idx] - scroll_y) + SPARKLINE_PLOT_REL_Y_PX;
            self.sparkline_slots_scratch.push(SparklineSlot {
                listing_key: primary.listing_key.clone(),
                post_timestamp_ms: post.raw.content.timestamp_ms.as_i64(),
                chart_origin: LogicalPoint::new(px(spark_x), px(oy)),
                chart_size: LogicalSize::new(px(SPARKLINE_CHART_W_PX), px(SPARKLINE_CHART_H_PX)),
            });
        }

        let mut content = ChartContent::new();
        sparkline_cache.build_viewport_batch_into(
            &self.sparkline_slots_scratch,
            |k| args.market.sparkline_for(k),
            |k| args.market.quote_for(k),
            &args.theme.palette,
            scheme,
            &mut content,
        );
        sparkline_cache.set_baked_scroll_y(scroll_y);
        window.set_chart(self.sparkline_canvas, content);
        window.set_motion_scalar(
            self.sparkline_canvas,
            PropertyKind::TranslateY,
            -sticky_bottom,
        );
        self.last_sparkline_sig = sig;
        self.sparkline_has_content = true;
        bump_counter(|c| c.sparkline_rebuilds += 1);
    }

    fn sync_flashes_if_needed(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        flashes: &mut XFeedFlashTracker,
    ) {
        let now_s = window.clock_s();
        let reduce_motion = theme.config.reduce_motion || window.reduce_motion();
        let flash_active = flashes.has_active(now_s, reduce_motion);
        if !self.had_active_flashes && !flash_active {
            return;
        }
        self.had_active_flashes = flash_active;

        self.slot_post_ids.clear();
        self.slot_post_ids.extend(self.slots.iter().map(|slot| {
            if slot.parked {
                None
            } else {
                slot.binding.as_ref().and_then(|b| b.post_id)
            }
        }));
        if self.prev_slot_post_ids.len() < self.slot_post_ids.len() {
            self.prev_slot_post_ids
                .resize(self.slot_post_ids.len(), None);
        }

        let n_slots = self.slot_post_ids.len().min(MAX_SLOT_POOL);
        flashes.reconcile_slots(
            &self.slot_post_ids[..n_slots],
            &self.prev_slot_post_ids[..n_slots],
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );

        for (slot_idx, action) in self.flash_actions.iter().copied().enumerate() {
            let Some(slot) = self.slots.get(slot_idx) else {
                continue;
            };
            match action {
                XFeedSlotFlashAction::TriggerFresh {
                    peak_opacity,
                    duration_s,
                } => {
                    window.animate_scalar(
                        Some(slot.flash_overlay),
                        PropertyKind::Opacity,
                        peak_opacity,
                        0.0,
                        TransitionCurve::Timed {
                            duration_s,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
                XFeedSlotFlashAction::KeepRunning => {}
                XFeedSlotFlashAction::TransferRemaining {
                    from_opacity,
                    remaining_s,
                } => {
                    window.animate_scalar(
                        Some(slot.flash_overlay),
                        PropertyKind::Opacity,
                        from_opacity,
                        0.0,
                        TransitionCurve::Timed {
                            duration_s: remaining_s,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                }
                XFeedSlotFlashAction::EnsureOff => {
                    window.set_motion_scalar(slot.flash_overlay, PropertyKind::Opacity, 0.0);
                }
            }
        }

        self.prev_slot_post_ids.clear();
        self.prev_slot_post_ids
            .extend(self.slot_post_ids.iter().copied());
    }

    fn sync_sticky_header(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        sticky: Option<StickyDayHeaderState>,
        today: LocalDate,
    ) {
        let Some(sticky) = sticky else {
            if self.last_sticky_visible
                || (self.last_sticky_push_y + DAY_HEADER_HEIGHT_PX).abs() > 0.05
            {
                self.last_sticky_visible = false;
                self.last_sticky_key = None;
                self.last_sticky_push_y = -DAY_HEADER_HEIGHT_PX;
                window.set_motion_scalar(
                    self.sticky_root,
                    PropertyKind::TranslateY,
                    -DAY_HEADER_HEIGHT_PX,
                );
            }
            return;
        };

        self.last_sticky_visible = true;
        let push_y = if sticky.push_y.is_finite() {
            sticky.push_y
        } else {
            0.0
        };
        if (self.last_sticky_push_y - push_y).abs() > 0.05 {
            self.last_sticky_push_y = push_y;
            window.set_motion_scalar(self.sticky_root, PropertyKind::TranslateY, push_y);
        }
        let sticky_key = (sticky.date, today, sticky.count, self.last_locale);
        if self.last_sticky_key != Some(sticky_key) || self.last_sticky_text.is_none() {
            self.last_sticky_key = Some(sticky_key);
            let text = format_day_header(sticky.date, today, sticky.count as usize, tr);
            if self.last_sticky_text.as_ref() != Some(&text) {
                bump_counter(|c| c.sticky_header_rebuilds += 1);
                let first_bind = self.last_sticky_text.is_none();
                self.last_sticky_text = Some(text.clone());
                if first_bind {
                    window.set_text(self.sticky_text, text);
                } else {
                    window.set_text_paint_only(self.sticky_text, text);
                }
            }
        }
    }

    fn sync_jump_pill(
        &mut self,
        window: &mut Window,
        tr: &Translate,
        unseen_above: usize,
        unseen_starred: usize,
    ) {
        let next = (unseen_above, unseen_starred);
        if !self.jump_pill_dirty && self.last_jump_counts == next {
            return;
        }
        self.jump_pill_dirty = false;
        self.last_jump_counts = next;
        if unseen_above == 0 {
            let _ = window.set_layout_style(self.jump_pill_wrap, ls().display_none());
        } else {
            let _ = window.set_layout_style(
                self.jump_pill_wrap,
                ls().absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height_percent(1.0)
                    .column()
                    .align_center()
                    .padding(LogicalEdges::xy(px(0.0), px(JUMP_PILL_TOP_INSET_PX))),
            );
            let label = if unseen_starred > 0 {
                t!(
                    tr,
                    "widget.x_feed.jump_new_posts_starred",
                    count = unseen_above,
                    starred = unseen_starred
                )
            } else {
                t!(tr, "widget.x_feed.jump_new_posts", count = unseen_above)
            };
            self.jump_pill.set_label(window, label);
        }
    }

    fn sync_empty_state(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        empty_kind: Option<EmptyViewKind>,
    ) {
        if !self.empty_state_dirty && self.last_empty_kind == empty_kind {
            return;
        }
        self.empty_state_dirty = false;
        self.last_empty_kind = empty_kind;
        let Some(kind) = empty_kind else {
            let _ = window.set_layout_style(self.empty_state_wrap, ls().display_none());
            let _ = window.set_layout_style(
                self.rows_viewport,
                ls().relative()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0))
                    .overflow_hidden(),
            );
            return;
        };

        let _ = window.set_layout_style(self.rows_viewport, ls().display_none());
        let _ = window.set_layout_style(
            self.empty_state_wrap,
            col_w(0.0)
                .width_percent(1.0)
                .flex_grow(1.0)
                .align_center()
                .justify_center(),
        );
        if self.empty_state_root.take().is_some() {
            window.clear_children(self.empty_state_wrap);
        }

        let mut ui = UiContext::new(window, Arc::clone(theme));
        let sp = ui.theme.spacing;
        let root = match kind {
            EmptyViewKind::LoggedOut => EmptyState::new(tr.text("widget.x_feed.logged_out"))
                .description(tr.text("widget.x_feed.logged_out_hint"))
                .icon(Some(IconName::Lock))
                .mount(&mut ui, self.empty_state_wrap),
            EmptyViewKind::Unentitled => {
                let col = mount_box_plain(
                    &mut ui,
                    self.empty_state_wrap,
                    col_w(sp.sm.0)
                        .width_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg)),
                );
                let es = EmptyState::new(tr.text("widget.x_feed.unentitled_title"))
                    .description(tr.text("widget.x_feed.unentitled_hint"))
                    .icon(Some(IconName::Lock))
                    .mount(&mut ui, col);
                let _ = ui
                    .window
                    .set_layout_style(es, col_w(sp.sm.0).align_center().justify_center());
                let emit = Rc::clone(&self.emit);
                let _ = Button::new(tr.text("widget.x_feed.upgrade_plans"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ui, col, move || {
                        emit(XFeedUiAction::UpgradePlans);
                    });
                col
            }
            EmptyViewKind::Loading => EmptyState::new(tr.text("widget.x_feed.loading"))
                .icon(Some(IconName::Refresh))
                .mount(&mut ui, self.empty_state_wrap),
            EmptyViewKind::NoAccounts => {
                let col = mount_box_plain(
                    &mut ui,
                    self.empty_state_wrap,
                    col_w(sp.sm.0)
                        .width_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg)),
                );
                let es = EmptyState::new(tr.text("widget.x_feed.empty_accounts_title"))
                    .description(tr.text("widget.x_feed.empty_accounts_hint"))
                    .icon(Some(IconName::UserCircleGear))
                    .mount(&mut ui, col);
                let _ = ui
                    .window
                    .set_layout_style(es, col_w(sp.sm.0).align_center().justify_center());
                let emit = Rc::clone(&self.emit);
                let _ = Button::new(tr.text("widget.x_feed.accounts_button"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .leading_icon(IconName::UserCircleGear)
                    .mount_with(&mut ui, col, move || {
                        emit(XFeedUiAction::OpenAccountsModal);
                    });
                col
            }
            EmptyViewKind::WaitingForPosts => {
                EmptyState::new(tr.text("widget.x_feed.empty_feed_title"))
                    .description(tr.text("widget.x_feed.empty_feed_hint"))
                    .icon(Some(IconName::Empty))
                    .mount(&mut ui, self.empty_state_wrap)
            }
            EmptyViewKind::NoFilteredMatches => {
                let col = mount_box_plain(
                    &mut ui,
                    self.empty_state_wrap,
                    col_w(sp.sm.0)
                        .width_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg)),
                );
                let es = EmptyState::new(tr.text("widget.x_feed.empty_filtered_title"))
                    .description(tr.text("widget.x_feed.empty_filtered_hint"))
                    .icon(Some(IconName::FilterOff))
                    .mount(&mut ui, col);
                let _ = ui
                    .window
                    .set_layout_style(es, col_w(sp.sm.0).align_center().justify_center());
                let emit = Rc::clone(&self.emit);
                let _ = Button::new(tr.text("widget.x_feed.filter_reset"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ui, col, move || {
                        emit(XFeedUiAction::ResetFilters);
                    });
                col
            }
            EmptyViewKind::Error => {
                let col = mount_box_plain(
                    &mut ui,
                    self.empty_state_wrap,
                    col_w(sp.sm.0)
                        .width_percent(1.0)
                        .align_center()
                        .justify_center()
                        .padding(LogicalEdges::all(sp.lg)),
                );
                let es = EmptyState::new(tr.text("widget.x_feed.load_failed"))
                    .icon(Some(IconName::AlertTriangle))
                    .mount(&mut ui, col);
                let _ = ui
                    .window
                    .set_layout_style(es, col_w(sp.sm.0).align_center().justify_center());
                let emit = Rc::clone(&self.emit);
                let _ = Button::new(tr.text("widget.x_feed.retry"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .mount_with(&mut ui, col, move || {
                        emit(XFeedUiAction::Retry);
                    });
                col
            }
        };
        self.empty_state_root = Some(root);
    }
}
