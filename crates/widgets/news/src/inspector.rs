use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use data_core::download::LocalTranslationStatus;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{NewsKind, NewsSource};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    controls::{
        button::{IconButton, IconButtonHandle, IconButtonStyle},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, Spinner},
        navigation::ScrollArea,
        overlay::{ModalHandle, ModalPreset, ModalShell},
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::Separator,
    },
    math::{CornerRadii, LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextSpan, TextStyle},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    clock::format_full_timestamp,
    engine::{DedupCluster, IndexedNewsItem},
    text::{MAX_EXTRACTED_URLS, build_highlight_spans},
    translation::TranslationEntryState,
};

pub const INSPECTOR_DOCK_BREAKPOINT_PX: f32 = 760.0;
const MODAL_INSPECTOR_WIDTH_PX: f32 = 560.0;
const MAX_CLUSTER_SOURCE_ROWS: usize = 8;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InspectorAction {
    Prev,
    Next,
    ToggleBookmark(SmolStr),
    TranslateOrToggle(SmolStr),
    Copy(SmolStr),
    OpenUrl(SmolStr),
    Close,
}

pub struct InspectorRenderData<'a> {
    pub item: &'a IndexedNewsItem,
    pub is_priority: bool,
    pub cluster: Option<&'a DedupCluster>,
    pub is_bookmarked: bool,
    pub has_prev: bool,
    pub has_next: bool,
    pub translation_state: TranslationEntryState,
    pub show_original: bool,
    pub translation_status: LocalTranslationStatus,
    pub manual_translation_requested: bool,
    pub search_query_lower: &'a str,
    pub watch_keywords: &'a [SmolStr],
    pub zone: UtcOffset,
    pub locale: Locale,
    pub tr: &'a Translate,
}

struct SharedInspectorBindings {
    current_wire_id: RefCell<Option<SmolStr>>,
    urls: RefCell<[SmolStr; MAX_EXTRACTED_URLS]>,
    has_prev: Cell<bool>,
    has_next: Cell<bool>,
}

struct UrlRowSlot {
    row: NodeId,
    label: NodeId,
}

struct ClusterSourceSlot {
    row: NodeId,
    delta_label: NodeId,
    source_label: NodeId,
    text_label: NodeId,
}

pub struct NewsInspectorBodyDom {
    pub root: NodeId,
    prev_btn: IconButtonHandle,
    next_btn: IconButtonHandle,
    bookmark_btn: IconButtonHandle,
    translate_btn: IconButtonHandle,
    copy_btn: IconButtonHandle,
    close_btn: IconButtonHandle,
    badge_general: NodeId,
    badge_crypto: NodeId,
    badge_political: NodeId,
    badge_priority: NodeId,
    badge_breaking: NodeId,
    meta_source: NodeId,
    meta_time: NodeId,
    title_text: NodeId,
    body_text: NodeId,
    translation_card: NodeId,
    translation_header_label: NodeId,
    translation_spinner: NodeId,
    translated_text: NodeId,
    translation_error_text: NodeId,
    original_header_label: NodeId,
    original_text: NodeId,
    model_missing_banner: NodeId,
    urls_section: NodeId,
    urls_heading: NodeId,
    url_slots: Vec<UrlRowSlot>,
    cluster_section: NodeId,
    cluster_heading: NodeId,
    cluster_slots: Vec<ClusterSourceSlot>,
    bindings: Rc<SharedInspectorBindings>,
}

impl NewsInspectorBodyDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
        on_action: Rc<dyn Fn(InspectorAction)>,
    ) -> Self {
        let bindings = Rc::new(SharedInspectorBindings {
            current_wire_id: RefCell::new(None),
            urls: RefCell::new(std::array::from_fn(|_| SmolStr::default())),
            has_prev: Cell::new(false),
            has_next: Cell::new(false),
        });

        let root = ui.mount_surface(
            parent,
            SurfaceRole::Canvas,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );

        let header = ui.mount_surface(
            root,
            SurfaceRole::GlassPanel,
            LayoutStyle::default()
                .row()
                .align_center()
                .justify_between()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(ui.theme.spacing.sm, ui.theme.spacing.xs))
                .flex_shrink(0.0),
        );
        let _header_sep = Separator::horizontal().mount(ui, root);

        let left_nav = ui.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs),
            VisualStyle::default(),
        );
        let right_actions = ui.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs),
            VisualStyle::default(),
        );

        let prev_bindings = Rc::clone(&bindings);
        let prev_cb = Rc::clone(&on_action);
        let prev_label = tr.text("widget.news.prev_item");
        let prev_btn = IconButton::new(IconName::ChevronUp, prev_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(prev_label)
            .mount_with(ui, left_nav, move || {
                if prev_bindings.has_prev.get() {
                    prev_cb(InspectorAction::Prev);
                }
            });

        let next_bindings = Rc::clone(&bindings);
        let next_cb = Rc::clone(&on_action);
        let next_label = tr.text("widget.news.next_item");
        let next_btn = IconButton::new(IconName::ChevronDown, next_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(next_label)
            .mount_with(ui, left_nav, move || {
                if next_bindings.has_next.get() {
                    next_cb(InspectorAction::Next);
                }
            });

        let bm_bindings = Rc::clone(&bindings);
        let bm_cb = Rc::clone(&on_action);
        let bm_label = tr.text("widget.news.bookmark_add");
        let bookmark_btn = IconButton::new(IconName::Star, bm_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(bm_label)
            .mount_with(ui, right_actions, move || {
                if let Some(wire_id) = bm_bindings.current_wire_id.borrow().clone() {
                    bm_cb(InspectorAction::ToggleBookmark(wire_id));
                }
            });

        let tr_bindings = Rc::clone(&bindings);
        let tr_cb = Rc::clone(&on_action);
        let tr_label = tr.text("widget.news.translate_action");
        let translate_btn = IconButton::new(IconName::Translate, tr_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(tr_label)
            .mount_with(ui, right_actions, move || {
                if let Some(wire_id) = tr_bindings.current_wire_id.borrow().clone() {
                    tr_cb(InspectorAction::TranslateOrToggle(wire_id));
                }
            });

        let cp_bindings = Rc::clone(&bindings);
        let cp_cb = Rc::clone(&on_action);
        let cp_label = tr.text("widget.news.copy_content");
        let copy_btn = IconButton::new(IconName::Copy, cp_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(cp_label)
            .mount_with(ui, right_actions, move || {
                if let Some(wire_id) = cp_bindings.current_wire_id.borrow().clone() {
                    cp_cb(InspectorAction::Copy(wire_id));
                }
            });

        let close_cb = Rc::clone(&on_action);
        let close_label = tr.text("widget.news.close");
        let close_btn = IconButton::new(IconName::Close, close_label.clone())
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tooltip(close_label)
            .mount_with(ui, right_actions, move || {
                close_cb(InspectorAction::Close);
            });

        let scroll_handle = ScrollArea::new()
            .axes(ScrollAxes::Vertical)
            .layout(
                LayoutStyle::default()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_height(px(0.0)),
            )
            .mount(ui, root);

        let content_col = ui.mount_box(
            scroll_handle.viewport(),
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(ui.theme.spacing.md))
                .gap(ui.theme.spacing.sm, ui.theme.spacing.sm),
            VisualStyle::default(),
        );

        let meta_row = ui.mount_box(
            content_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .justify_between()
                .width_percent(1.0)
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
            VisualStyle::default(),
        );

        let badges_row = ui.mount_box(
            meta_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let badge_general = Badge::new(tr.text("widget.news.general"))
            .tone(BadgeTone::Neutral)
            .mount(ui, badges_row)
            .root();
        let badge_crypto = Badge::new(tr.text("widget.news.crypto"))
            .tone(BadgeTone::Accent)
            .mount(ui, badges_row)
            .root();
        let badge_political = Badge::new(tr.text("widget.news.political"))
            .tone(BadgeTone::Info)
            .mount(ui, badges_row)
            .root();
        let badge_priority = Badge::new(tr.text("widget.news.priority_badge"))
            .tone(BadgeTone::Warning)
            .mount(ui, badges_row)
            .root();
        let badge_breaking = Badge::new(tr.text("widget.news.breaking_badge"))
            .tone(BadgeTone::Danger)
            .mount(ui, badges_row)
            .root();

        let meta_time = ui.mount_text_styled(
            meta_row,
            "",
            ui.theme
                .text_style(TextRole::Meta, ui.theme.palette.text_muted)
                .tabular(),
            LayoutStyle::default(),
        );
        let meta_source = ui.mount_text(
            content_col,
            "",
            TextRole::Meta,
            ui.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        let title_text = ui.mount_text(
            content_col,
            "",
            TextRole::SectionTitle,
            ui.theme.palette.text_primary,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let body_text = ui.mount_text(
            content_col,
            "",
            TextRole::Body,
            ui.theme.palette.text_primary,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );

        let translation_card = ui.mount_surface(
            content_col,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .display_none()
                .width_percent(1.0)
                .padding(LogicalEdges::all(ui.theme.spacing.sm))
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
        );

        let translation_header_row = ui.mount_box(
            translation_card,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
            VisualStyle::default(),
        );
        let translation_header_label = ui.mount_text(
            translation_header_row,
            tr.text("widget.news.translate_bilingual_translated"),
            TextRole::ControlLabel,
            ui.theme.palette.accent,
            LayoutStyle::default(),
        );
        let translation_spinner = Spinner::new(IconSize::Xs.px()).mount(ui, translation_header_row);

        let translated_text = ui.mount_text(
            translation_card,
            "",
            TextRole::Body,
            ui.theme.palette.text_primary,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        let translation_error_text = ui.mount_text(
            translation_card,
            "",
            TextRole::Meta,
            ui.theme.palette.danger,
            LayoutStyle::default(),
        );
        let original_header_label = ui.mount_text(
            translation_card,
            tr.text("widget.news.translate_bilingual_original"),
            TextRole::ControlLabel,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        let original_text = ui.mount_text(
            translation_card,
            "",
            TextRole::Body,
            ui.theme.palette.text_secondary,
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );

        let model_missing_banner = AlertBanner::new(
            tr.text("widget.news.translate_model_missing_title"),
            AlertTone::Warning,
        )
        .detail(tr.text("widget.news.translate_model_missing_hint"))
        .mount(ui, translation_card)
        .root();

        let urls_section = ui.mount_box(
            content_col,
            LayoutStyle::default()
                .column()
                .display_none()
                .width_percent(1.0)
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
            VisualStyle::default(),
        );
        let urls_heading = ui.mount_text(
            urls_section,
            tr.text("widget.news.links_section"),
            TextRole::ControlLabel,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let mut url_slots = Vec::with_capacity(MAX_EXTRACTED_URLS);
        for idx in 0..MAX_EXTRACTED_URLS {
            let row = ui.mount_box(
                urls_section,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .display_none()
                    .width_percent(1.0)
                    .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
                VisualStyle::default(),
            );
            let _ = Icon::new(IconName::ExternalLink)
                .size(IconSize::Xs.px())
                .color(ui.theme.palette.accent)
                .mount(ui, row);
            let label = ui.mount_text(
                row,
                "",
                TextRole::Meta,
                ui.theme.palette.accent,
                LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
            );
            let row_bindings = Rc::clone(&bindings);
            let row_cb = Rc::clone(&on_action);
            wire_click_handler(ui, row, false, move || {
                let url = row_bindings.urls.borrow()[idx].clone();
                if !url.is_empty() {
                    row_cb(InspectorAction::OpenUrl(url));
                }
            });
            url_slots.push(UrlRowSlot { row, label });
        }

        let cluster_section = ui.mount_surface(
            content_col,
            SurfaceRole::SectionCard,
            LayoutStyle::default()
                .column()
                .display_none()
                .width_percent(1.0)
                .padding(LogicalEdges::all(ui.theme.spacing.sm))
                .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
        );
        let cluster_heading = ui.mount_text(
            cluster_section,
            tr.text("widget.news.cluster_sources_title"),
            TextRole::ControlLabel,
            ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );

        let mut cluster_slots = Vec::with_capacity(MAX_CLUSTER_SOURCE_ROWS);
        for _ in 0..MAX_CLUSTER_SOURCE_ROWS {
            let row = ui.mount_box(
                cluster_section,
                LayoutStyle::default()
                    .column()
                    .display_none()
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(px(0.0), ui.theme.spacing.xxs))
                    .gap(ui.theme.spacing.xxs, ui.theme.spacing.xxs),
                VisualStyle {
                    corner_radius: CornerRadii::all(ui.theme.radius.base),
                    ..VisualStyle::default()
                },
            );
            let _sep = Separator::horizontal().mount(ui, row);
            let top = ui.mount_box(
                row,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_between()
                    .width_percent(1.0)
                    .gap(ui.theme.spacing.xs, ui.theme.spacing.xs),
                VisualStyle::default(),
            );
            let source_label = ui.mount_text(
                top,
                "",
                TextRole::ControlLabel,
                ui.theme.palette.text_secondary,
                LayoutStyle::default(),
            );
            let delta_label = ui.mount_text_styled(
                top,
                "",
                ui.theme
                    .text_style(TextRole::Meta, ui.theme.palette.accent)
                    .tabular(),
                LayoutStyle::default(),
            );
            let text_label = ui.mount_text(
                row,
                "",
                TextRole::Meta,
                ui.theme.palette.text_muted,
                LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
            );
            cluster_slots.push(ClusterSourceSlot {
                row,
                delta_label,
                source_label,
                text_label,
            });
        }

        Self {
            root,
            prev_btn,
            next_btn,
            bookmark_btn,
            translate_btn,
            copy_btn,
            close_btn,
            badge_general,
            badge_crypto,
            badge_political,
            badge_priority,
            badge_breaking,
            meta_source,
            meta_time,
            title_text,
            body_text,
            translation_card,
            translation_header_label,
            translation_spinner,
            translated_text,
            translation_error_text,
            original_header_label,
            original_text,
            model_missing_banner,
            urls_section,
            urls_heading,
            url_slots,
            cluster_section,
            cluster_heading,
            cluster_slots,
            bindings,
        }
    }

    pub fn sync(&mut self, ui: &mut UiContext<'_>, data: &InspectorRenderData<'_>) {
        let item = data.item;
        let tr = data.tr;

        *self.bindings.current_wire_id.borrow_mut() = Some(item.wire_id.clone());
        self.bindings.has_prev.set(data.has_prev);
        self.bindings.has_next.set(data.has_next);

        self.prev_btn
            .set_disabled(ui.window, !data.has_prev, &ui.theme);
        self.next_btn
            .set_disabled(ui.window, !data.has_next, &ui.theme);
        self.bookmark_btn
            .set_active(ui.window, data.is_bookmarked, &ui.theme);
        ui.window.set_tooltip(
            self.bookmark_btn.root(),
            Some(if data.is_bookmarked {
                tr.text("widget.news.bookmark_remove")
            } else {
                tr.text("widget.news.bookmark_add")
            }),
        );
        ui.window.set_tooltip(
            self.translate_btn.root(),
            Some(match &data.translation_state {
                TranslationEntryState::Ready(_) if data.show_original => {
                    tr.text("widget.news.translate_show_translated")
                }
                TranslationEntryState::Ready(_) => tr.text("widget.news.translate_show_original"),
                _ => tr.text("widget.news.translate_action"),
            }),
        );
        ui.window.set_tooltip(
            self.copy_btn.root(),
            Some(tr.text("widget.news.copy_content")),
        );
        ui.window
            .set_tooltip(self.close_btn.root(), Some(tr.text("widget.news.close")));

        set_node_visible(ui, self.badge_general, item.raw.kind == NewsKind::General);
        set_node_visible(ui, self.badge_crypto, item.raw.kind == NewsKind::Crypto);
        set_node_visible(
            ui,
            self.badge_political,
            item.raw.kind == NewsKind::Political,
        );
        set_node_visible(ui, self.badge_priority, data.is_priority);
        set_node_visible(ui, self.badge_breaking, item.is_breaking);

        let full_time = format_full_timestamp(item.raw.published_at_ms, data.zone);
        ui.window.set_text_paint_only(self.meta_time, full_time);

        let src_label = format_source_channel(item.raw.source, item.raw.channel.as_deref(), tr);
        ui.window.set_text_paint_only(self.meta_source, src_label);

        let search_color = ui.theme.palette.accent;
        let watch_color = ui.theme.palette.warning;

        if let Some(title) = &item.raw.title {
            set_node_visible(ui, self.title_text, true);
            let spans = build_highlight_spans(
                title.as_str(),
                data.search_query_lower,
                data.watch_keywords,
                search_color,
                watch_color,
            );
            let style = ui
                .theme
                .text_style(TextRole::SectionTitle, ui.theme.palette.text_primary);
            apply_highlighted_text(ui, self.title_text, title.as_str(), spans, style);
        } else {
            set_node_visible(ui, self.title_text, false);
        }

        let body_spans = build_highlight_spans(
            item.raw.content.as_str(),
            data.search_query_lower,
            data.watch_keywords,
            search_color,
            watch_color,
        );
        let body_style = ui
            .theme
            .text_style(TextRole::Body, ui.theme.palette.text_primary);
        apply_highlighted_text(
            ui,
            self.body_text,
            item.raw.content.as_str(),
            body_spans,
            body_style,
        );

        let show_missing_banner = data.manual_translation_requested
            && matches!(
                data.translation_status,
                LocalTranslationStatus::ModelNotLoaded | LocalTranslationStatus::Unavailable
            );
        let show_translation_card =
            show_missing_banner || !matches!(data.translation_state, TranslationEntryState::Idle);
        set_node_visible(ui, self.translation_card, show_translation_card);

        if show_translation_card {
            ui.window.set_text_paint_only(
                self.translation_header_label,
                tr.text("widget.news.translate_bilingual_translated"),
            );
            ui.window.set_text_paint_only(
                self.original_header_label,
                tr.text("widget.news.translate_bilingual_original"),
            );

            let orig_combined =
                combine_title_and_body(item.raw.title.as_deref(), item.raw.content.as_str());
            ui.window
                .set_text_paint_only(self.original_text, orig_combined);

            match &data.translation_state {
                TranslationEntryState::Pending => {
                    set_node_visible(ui, self.translation_spinner, true);
                    set_node_visible(ui, self.translated_text, true);
                    set_node_visible(ui, self.translation_error_text, false);
                    ui.window.set_text_paint_only(
                        self.translated_text,
                        tr.text("widget.news.translate_pending"),
                    );
                }
                TranslationEntryState::Ready(translated) => {
                    set_node_visible(ui, self.translation_spinner, false);
                    set_node_visible(ui, self.translated_text, true);
                    set_node_visible(ui, self.translation_error_text, false);
                    let tr_combined = combine_title_and_body(
                        translated.title.as_deref(),
                        translated.content.as_str(),
                    );
                    ui.window
                        .set_text_paint_only(self.translated_text, tr_combined);
                }
                TranslationEntryState::Failed(err) => {
                    set_node_visible(ui, self.translation_spinner, false);
                    set_node_visible(ui, self.translated_text, false);
                    set_node_visible(ui, self.translation_error_text, true);
                    ui.window.set_text_paint_only(
                        self.translation_error_text,
                        format!("{}: {err}", tr.text("widget.news.translate_failed")),
                    );
                }
                TranslationEntryState::Idle => {
                    set_node_visible(ui, self.translation_spinner, false);
                    set_node_visible(ui, self.translated_text, false);
                    set_node_visible(ui, self.translation_error_text, false);
                }
            }

            set_node_visible(ui, self.model_missing_banner, show_missing_banner);
        }

        ui.window
            .set_text_paint_only(self.urls_heading, tr.text("widget.news.links_section"));
        {
            let mut stored_urls = self.bindings.urls.borrow_mut();
            for (idx, slot) in self.url_slots.iter().enumerate() {
                if let Some(url) = item.urls.get(idx) {
                    stored_urls[idx] = url.clone();
                    set_node_visible(ui, slot.row, true);
                    ui.window.set_text_paint_only(slot.label, url.as_str());
                } else {
                    stored_urls[idx] = SmolStr::default();
                    set_node_visible(ui, slot.row, false);
                }
            }
        }
        set_node_visible(ui, self.urls_section, !item.urls.is_empty());

        let show_cluster = data.cluster.is_some_and(|c| c.sources.len() > 1);
        set_node_visible(ui, self.cluster_section, show_cluster);
        if let Some(cluster) = data.cluster.filter(|c| c.sources.len() > 1) {
            ui.window.set_text_paint_only(
                self.cluster_heading,
                tr.text("widget.news.cluster_sources_title"),
            );
            for (idx, slot) in self.cluster_slots.iter().enumerate() {
                if let Some(src) = cluster.sources.get(idx) {
                    set_node_visible(ui, slot.row, true);
                    let src_name = format_source_channel(src.source, src.channel.as_deref(), tr);
                    ui.window.set_text_paint_only(slot.source_label, src_name);
                    let delta = if src.delta_ms <= 0 {
                        tr.text("widget.news.cluster_first_source").to_string()
                    } else {
                        let sec = format!("{:.1}", src.delta_ms as f64 / 1000.0);
                        tr.format("widget.news.cluster_delta_ms", &[("sec", &sec)])
                            .to_string()
                    };
                    ui.window.set_text_paint_only(slot.delta_label, delta);
                    ui.window
                        .set_text_paint_only(slot.text_label, src.original_text.as_str());
                } else {
                    set_node_visible(ui, slot.row, false);
                }
            }
        }
    }
}

pub struct NewsModalInspectorDom {
    pub modal_host: ModalHandle,
    pub body: NewsInspectorBodyDom,
    dismissed: Rc<Cell<bool>>,
    ignore_dismiss: Rc<Cell<bool>>,
}

impl NewsModalInspectorDom {
    pub fn open(
        ui: &mut UiContext<'_>,
        tr: &Translate,
        on_action: Rc<dyn Fn(InspectorAction)>,
        on_dismiss: Rc<dyn Fn()>,
    ) -> Self {
        let dismissed = Rc::new(Cell::new(false));
        let ignore_dismiss = Rc::new(Cell::new(false));
        let d_flag = Rc::clone(&dismissed);
        let i_flag = Rc::clone(&ignore_dismiss);
        let close_on_dismiss = Rc::clone(&on_dismiss);
        let max_h = (ui.window.viewport().height.0 - 48.0).max(320.0);
        let modal_host = ModalShell::new(tr.text("widget.news.inspector_title"))
            .preset(ModalPreset::Form)
            .width(px(MODAL_INSPECTOR_WIDTH_PX))
            .max_height(px(max_h))
            .dismissible(true)
            .mount(
                ui,
                Some(Box::new(move |_, _| {
                    d_flag.set(true);
                    if !i_flag.get() {
                        close_on_dismiss();
                    }
                })),
            );

        let body = NewsInspectorBodyDom::mount(ui, modal_host.body(), tr, on_action);
        Self {
            modal_host,
            body,
            dismissed,
            ignore_dismiss,
        }
    }

    pub fn is_externally_dismissed(&self, ui: &UiContext<'_>) -> bool {
        self.dismissed.get() || !ui.window.is_alive(self.modal_host.scrim())
    }

    pub fn sync(&mut self, ui: &mut UiContext<'_>, data: &InspectorRenderData<'_>) {
        self.body.sync(ui, data);
    }

    pub fn close(self, ui: &mut UiContext<'_>) {
        self.ignore_dismiss.set(true);
        ui.window.close_overlay_immediately(self.modal_host.id());
        ui.window.mark_scene_dirty();
    }
}

pub fn format_source_channel(source: NewsSource, channel: Option<&str>, tr: &Translate) -> String {
    let source_name = match source {
        NewsSource::Telegram => tr.text("widget.news.source_telegram"),
        NewsSource::FinancialJuice => tr.text("widget.news.source_financial_juice"),
    };
    match channel {
        Some(ch) if !ch.trim().is_empty() => format!("{source_name} · {ch}"),
        _ => source_name.to_string(),
    }
}

pub fn format_copy_payload(item: &IndexedNewsItem, tr: &Translate) -> String {
    let source_line = format_source_channel(item.raw.source, item.raw.channel.as_deref(), tr);
    match &item.raw.title {
        Some(title) if !title.trim().is_empty() => {
            format!(
                "[{source_line}] {}\n{}",
                title.as_str(),
                item.raw.content.as_str()
            )
        }
        _ => format!("[{source_line}] {}", item.raw.content.as_str()),
    }
}

fn combine_title_and_body(title: Option<&str>, body: &str) -> SmolStr {
    match title {
        Some(t) if !t.trim().is_empty() => format_smolstr!("{t}\n{body}"),
        _ => SmolStr::new(body),
    }
}

fn apply_highlighted_text(
    ui: &mut UiContext<'_>,
    node: NodeId,
    text: &str,
    spans: Vec<TextSpan>,
    style: TextStyle,
) {
    if spans.is_empty() {
        ui.window.set_text_paint_only(node, text);
    } else {
        let mut content = TextContent::styled(text, style);
        content.spans = spans;
        ui.window.set_text_content_paint_only(node, content);
    }
}

fn set_node_visible(ui: &mut UiContext<'_>, node: NodeId, visible: bool) {
    let mut style = ui.window.layout_style(node).unwrap_or_default();
    if style.is_display_none() == visible {
        if visible {
            style.taffy.display = LayoutStyle::default().taffy.display;
        } else {
            style = style.display_none();
        }
        let _ = ui.window.set_layout_style(node, style);
    }
}
