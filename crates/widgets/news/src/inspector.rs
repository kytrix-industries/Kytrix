use std::{
    cell::Cell,
    rc::{Rc, Weak},
    sync::Arc,
};

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::NewsKind;
use smol_str::SmolStr;
use ui::{
    app::Window,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonStyle, ButtonTone},
        card::SectionCard,
        feedback::{
            AlertBanner, AlertBannerHandle, AlertTone, Badge, BadgeHandle, BadgeTone, Spinner,
        },
        icon::IconName,
        overlay::{ModalHandle, ModalPreset, ModalShell},
        scroll_area::{ScrollArea, ScrollAreaHandle},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{NodeId, ScrollAxes},
};

use crate::{
    engine::IndexedNewsItem,
    text::build_search_highlight_spans,
    translation::{TranslatedNews, TranslationEntryRef, TranslationEntryState},
};

pub const INSPECTOR_DOCK_BREAKPOINT_PX: f32 = 560.0;
pub const DOCK_FEED_MIN_WIDTH_PX: f32 = 320.0;
pub const DOCK_INSPECTOR_MIN_WIDTH_PX: f32 = 240.0;
pub const DOCK_INSPECTOR_MAX_WIDTH_PX: f32 = 440.0;
pub const DOCK_DIVIDER_PX: f32 = 1.0;

pub fn compute_dock_width(panel_w: f32) -> f32 {
    if !panel_w.is_finite() {
        return DOCK_INSPECTOR_MIN_WIDTH_PX;
    }
    let upper =
        (panel_w - DOCK_FEED_MIN_WIDTH_PX - DOCK_DIVIDER_PX).max(DOCK_INSPECTOR_MIN_WIDTH_PX);
    clamp_f32(
        (panel_w * 0.38).round(),
        DOCK_INSPECTOR_MIN_WIDTH_PX,
        DOCK_INSPECTOR_MAX_WIDTH_PX,
    )
    .min(upper)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorPresentation {
    #[default]
    Closed,
    Docked,
    Modal,
}

#[derive(Clone, Debug)]
pub enum InspectorAction {
    TranslateOrToggle(SmolStr),
    Copy(SmolStr),
    Close,
}

pub struct InspectorRenderData<'a> {
    pub item: &'a IndexedNewsItem,
    pub time_label: SmolStr,
    pub tr_state: TranslationEntryRef<'a>,
    pub show_translated: bool,
    pub is_modal: bool,
    pub search_needle_lower: &'a str,
    pub model_missing: bool,
    pub locale: Locale,
}

pub fn format_copy_payload(title: Option<&str>, content: &str) -> String {
    match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{t}\n\n{content}"),
        None => content.to_owned(),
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

fn kind_badge_spec(kind: NewsKind, tr: &Translate) -> (SmolStr, BadgeTone) {
    match kind {
        NewsKind::General => (tr.text("widget.news.general"), BadgeTone::Neutral),
        NewsKind::Crypto => (tr.text("widget.news.crypto"), BadgeTone::Accent),
        NewsKind::Political => (tr.text("widget.news.political"), BadgeTone::Info),
    }
}

fn set_highlighted_text(
    window: &mut Window,
    node: NodeId,
    text: &str,
    needle_lower: &str,
    highlight_color: ui::color::Color,
) {
    let mut content = window
        .text_content(node)
        .cloned()
        .unwrap_or_else(|| TextContent::plain(SmolStr::new_static("")));
    content.text = SmolStr::new(text);
    content.spans = build_search_highlight_spans(text, needle_lower, highlight_color);
    content.version = content.version.wrapping_add(1);
    window.set_text_content(node, content);
}

fn set_node_visible(window: &mut Window, node: NodeId, visible: bool, layout: fn() -> LayoutStyle) {
    let next = if visible {
        layout()
    } else {
        ls().display_none()
    };
    let _ = window.set_layout_style(node, next);
}

fn tr_header_layout() -> LayoutStyle {
    row_c(4.0).width_percent(1.0).justify_between()
}

fn tr_spinner_layout() -> LayoutStyle {
    row_c(0.0).flex_shrink(0.0)
}

fn tr_body_layout() -> LayoutStyle {
    ls().width_percent(1.0).min_width(px(0.0))
}

fn tr_sep_layout() -> LayoutStyle {
    ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0)
}

fn tr_meta_layout() -> LayoutStyle {
    ls().width_percent(1.0).min_width(px(0.0))
}

fn tr_banner_layout() -> LayoutStyle {
    row_c(8.0)
        .width_percent(1.0)
        .padding(LogicalEdges::xy(px(12.0), px(8.0)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InspectorBodySig {
    wire_id: SmolStr,
    time_label: SmolStr,
    search_needle_lower: SmolStr,
    locale: Locale,
    accent_rgba: [u8; 4],
    is_modal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InspectorTrSig {
    wire_id: SmolStr,
    tr_state: TranslationEntryState,
    show_translated: bool,
    model_missing: bool,
    locale: Locale,
}

pub struct NewsInspectorBodyDom {
    root: NodeId,
    scroll_area: ScrollAreaHandle,
    title_text: NodeId,
    translate_btn: ButtonHandle,
    copy_btn: ButtonHandle,
    close_btn: ButtonHandle,
    category_badge: BadgeHandle,
    time_text: NodeId,
    body_text: NodeId,
    translation_card: NodeId,
    tr_header_row: NodeId,
    tr_status_label: NodeId,
    tr_spinner_slot: NodeId,
    tr_text: NodeId,
    tr_sep: NodeId,
    tr_orig_label: NodeId,
    tr_orig_text: NodeId,
    model_banner: AlertBannerHandle,
    rendered_wire_id: Option<SmolStr>,
    last_body_sig: Option<InspectorBodySig>,
    last_tr_sig: Option<InspectorTrSig>,
    active_wire_id: Rc<std::cell::RefCell<SmolStr>>,
}

impl NewsInspectorBodyDom {
    pub fn mount(
        ui: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
        is_modal: bool,
        emit: &Rc<dyn Fn(InspectorAction)>,
    ) -> Self {
        let p = ui.theme.palette;
        let sp = ui.theme.spacing;
        let active_wire_id = Rc::new(std::cell::RefCell::new(SmolStr::new_static("")));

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

        let hdr_top = mount_box_plain(ui, content_col, row_w(sp.sm.0).justify_between());
        let mut title_tc = TextContent::plain(SmolStr::new_static(""));
        title_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::SectionTitle, p.text_primary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let title_text = mount_text_content(
            ui,
            hdr_top,
            title_tc,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );

        let actions_row = mount_box_plain(ui, hdr_top, row_c(sp.xxs.0).flex_shrink(0.0));
        let wid_tr = Rc::clone(&active_wire_id);
        let emit_tr = Rc::clone(emit);
        let tr_lbl = tr.text("widget.news.translate_action");
        let translate_btn = Button::icon(IconName::Translate, tr_lbl.clone())
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(tr_lbl)
            .mount_with(ui, actions_row, move || {
                let wid = wid_tr.borrow().clone();
                if !wid.is_empty() {
                    emit_tr(InspectorAction::TranslateOrToggle(wid));
                }
            });

        let wid_cp = Rc::clone(&active_wire_id);
        let emit_cp = Rc::clone(emit);
        let cp_lbl = tr.text("widget.news.copy_content");
        let copy_btn = Button::icon(IconName::Copy, cp_lbl.clone())
            .style(ButtonStyle::Surface)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(cp_lbl)
            .mount_with(ui, actions_row, move || {
                let wid = wid_cp.borrow().clone();
                if !wid.is_empty() {
                    emit_cp(InspectorAction::Copy(wid));
                }
            });

        let emit_cl = Rc::clone(emit);
        let close_lbl = tr.text("widget.news.close");
        let close_btn = Button::icon(IconName::Close, close_lbl.clone())
            .style(ButtonStyle::TintOnly)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tooltip(close_lbl)
            .mount_with(ui, actions_row, move || {
                emit_cl(InspectorAction::Close);
            });
        if is_modal {
            let _ = ui
                .window
                .set_layout_style(close_btn.root(), ls().display_none());
        }

        let meta_row = mount_box_plain(
            ui,
            content_col,
            row_c(sp.sm.0).width_percent(1.0).overflow_hidden(),
        );
        let category_badge = Badge::new(tr.text("widget.news.general"))
            .tone(BadgeTone::Neutral)
            .mount(ui, meta_row);
        let mut time_tc = TextContent::plain(SmolStr::new_static(""));
        time_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::NumericCompact, p.text_secondary)
                .tabular()
                .with_wrap(TextWrap::NoWrap)
                .with_overflow(TextOverflow::Ellipsis),
        );
        let time_text = mount_text_content(
            ui,
            meta_row,
            time_tc,
            ls().flex_grow(1.0).flex_shrink(1.0).min_width(px(0.0)),
        );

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
        let body_text = mount_text_content(ui, body_card, body_tc, tr_body_layout());

        let translation_card = SectionCard::new()
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(ui, content_col);
        let tr_header_row = mount_box_plain(ui, translation_card, tr_header_layout());
        let tr_status_label = ui.mount_text(
            tr_header_row,
            "",
            TextRole::Meta,
            p.text_secondary,
            ls().flex_grow(1.0).min_width(px(0.0)),
        );
        let tr_spinner_slot = mount_box_plain(ui, tr_header_row, ls().display_none());
        let _ = Spinner::new(px(12.0)).mount(ui, tr_spinner_slot);

        let mut tr_tc = TextContent::plain(SmolStr::new_static(""));
        tr_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Body, p.text_primary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let tr_text = mount_text_content(ui, translation_card, tr_tc, tr_body_layout());
        let tr_sep = Separator::horizontal().mount(ui, translation_card);
        let tr_orig_label = ui.mount_text(
            translation_card,
            tr.text("widget.news.translate_bilingual_original"),
            TextRole::Meta,
            p.text_muted,
            tr_meta_layout(),
        );
        let mut orig_tc = TextContent::plain(SmolStr::new_static(""));
        orig_tc.style_override = Some(
            ui.theme
                .text_style(TextRole::Body, p.text_secondary)
                .with_wrap(TextWrap::Word)
                .with_overflow(TextOverflow::Clip),
        );
        let tr_orig_text = mount_text_content(ui, translation_card, orig_tc, tr_body_layout());
        let model_banner = AlertBanner::new(
            tr.text("widget.news.translate_model_missing_title"),
            AlertTone::Warning,
        )
        .detail(tr.text("widget.news.translate_model_missing_hint"))
        .mount(ui, translation_card);
        let _ = ui
            .window
            .set_layout_style(translation_card, ls().display_none());

        Self {
            root,
            scroll_area,
            title_text,
            translate_btn,
            copy_btn,
            close_btn,
            category_badge,
            time_text,
            body_text,
            translation_card,
            tr_header_row,
            tr_status_label,
            tr_spinner_slot,
            tr_text,
            tr_sep,
            tr_orig_label,
            tr_orig_text,
            model_banner,
            rendered_wire_id: None,
            last_body_sig: None,
            last_tr_sig: None,
            active_wire_id,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn sync_theme(&self, window: &mut Window, theme: &Theme) {
        self.scroll_area.sync_theme(window, theme);
    }

    pub fn sync(
        &mut self,
        window: &mut Window,
        theme: &Arc<Theme>,
        tr: &Translate,
        data: &InspectorRenderData<'_>,
    ) {
        let wid = &data.item.wire_id;
        if self.rendered_wire_id.as_ref() != Some(wid) {
            self.rendered_wire_id = Some(wid.clone());
            *self.active_wire_id.borrow_mut() = wid.clone();
            window.set_scroll_offset(self.scroll_area.viewport(), LogicalPoint::ZERO);
        }

        let p = theme.palette;
        let sp = theme.spacing;
        let accent_rgba = p.accent.to_srgb_u8();

        let body_unchanged = self.last_body_sig.as_ref().is_some_and(|sig| {
            sig.wire_id == *wid
                && sig.time_label == data.time_label
                && sig.search_needle_lower.as_str() == data.search_needle_lower
                && sig.locale == data.locale
                && sig.accent_rgba == accent_rgba
                && sig.is_modal == data.is_modal
        });

        let tr_unchanged = self.last_tr_sig.as_ref().is_some_and(|sig| {
            sig.wire_id == *wid
                && sig.show_translated == data.show_translated
                && sig.model_missing == data.model_missing
                && sig.locale == data.locale
                && tr_state_matches_ref(&sig.tr_state, data.tr_state)
        });

        if body_unchanged && tr_unchanged {
            return;
        }

        if !body_unchanged {
            let title_str = data.item.raw.title.as_deref().unwrap_or("");
            set_highlighted_text(
                window,
                self.title_text,
                title_str,
                data.search_needle_lower,
                p.accent,
            );

            let (cat_label, cat_tone) = kind_badge_spec(data.item.raw.kind, tr);
            self.category_badge
                .set_content(window, cat_label, cat_tone, theme);
            let _ = window.set_text(self.time_text, data.time_label.clone());

            set_highlighted_text(
                window,
                self.body_text,
                &data.item.raw.content,
                data.search_needle_lower,
                p.accent,
            );

            let copy_lbl = tr.text("widget.news.copy_content");
            window.set_a11y_label(self.copy_btn.root(), copy_lbl.clone());
            window.set_tooltip(self.copy_btn.root(), Some(copy_lbl));
            if !data.is_modal {
                let close_lbl = tr.text("widget.news.close");
                window.set_a11y_label(self.close_btn.root(), close_lbl.clone());
                window.set_tooltip(self.close_btn.root(), Some(close_lbl));
            }

            self.last_body_sig = Some(InspectorBodySig {
                wire_id: wid.clone(),
                time_label: data.time_label.clone(),
                search_needle_lower: SmolStr::new(data.search_needle_lower),
                locale: data.locale,
                accent_rgba,
                is_modal: data.is_modal,
            });
        }

        if tr_unchanged {
            return;
        }

        self.last_tr_sig = Some(InspectorTrSig {
            wire_id: wid.clone(),
            tr_state: data.tr_state.to_owned_state(),
            show_translated: data.show_translated,
            model_missing: data.model_missing,
            locale: data.locale,
        });

        match data.tr_state {
            TranslationEntryRef::Ready(_) => {
                self.translate_btn.set_loading(window, false, theme);
                self.translate_btn
                    .set_active(window, data.show_translated, theme);
                let lbl = if data.show_translated {
                    tr.text("widget.news.translate_show_original")
                } else {
                    tr.text("widget.news.translate_show_translated")
                };
                window.set_a11y_label(self.translate_btn.root(), lbl.clone());
                window.set_tooltip(self.translate_btn.root(), Some(lbl));
            }
            TranslationEntryRef::Pending => {
                self.translate_btn.set_active(window, false, theme);
                self.translate_btn.set_loading(window, true, theme);
                let lbl = tr.text("widget.news.translate_pending");
                window.set_a11y_label(self.translate_btn.root(), lbl.clone());
                window.set_tooltip(self.translate_btn.root(), Some(lbl));
            }
            TranslationEntryRef::Idle | TranslationEntryRef::Failed(_) => {
                self.translate_btn.set_loading(window, false, theme);
                self.translate_btn.set_active(window, false, theme);
                let lbl = tr.text("widget.news.translate_action");
                window.set_a11y_label(self.translate_btn.root(), lbl.clone());
                window.set_tooltip(self.translate_btn.root(), Some(lbl));
            }
        }

        let show_tr_card =
            !matches!(data.tr_state, TranslationEntryRef::Idle) || data.model_missing;
        if !show_tr_card {
            let _ = window.set_layout_style(self.translation_card, ls().display_none());
            return;
        }

        let _ = window.set_layout_style(
            self.translation_card,
            col_w(sp.xs.0).padding(LogicalEdges::all(sp.sm)),
        );

        match data.tr_state {
            TranslationEntryRef::Ready(TranslatedNews { title, content }) => {
                set_node_visible(window, self.tr_header_row, true, tr_header_layout);
                set_node_visible(window, self.tr_spinner_slot, false, tr_spinner_layout);
                let _ = window.set_text(
                    self.tr_status_label,
                    tr.text("widget.news.translate_bilingual_translated"),
                );

                let translated_full = format_copy_payload(title.as_deref(), content);
                set_node_visible(window, self.tr_text, true, tr_body_layout);
                let _ = window.set_text(self.tr_text, translated_full);

                set_node_visible(window, self.tr_sep, true, tr_sep_layout);
                set_node_visible(window, self.tr_orig_label, true, tr_meta_layout);
                let _ = window.set_text(
                    self.tr_orig_label,
                    tr.text("widget.news.translate_bilingual_original"),
                );
                let orig_full =
                    format_copy_payload(data.item.raw.title.as_deref(), &data.item.raw.content);
                set_node_visible(window, self.tr_orig_text, true, tr_body_layout);
                let _ = window.set_text(self.tr_orig_text, orig_full);
            }
            TranslationEntryRef::Pending => {
                set_node_visible(window, self.tr_header_row, true, tr_header_layout);
                set_node_visible(window, self.tr_spinner_slot, true, tr_spinner_layout);
                let _ = window.set_text(
                    self.tr_status_label,
                    tr.text("widget.news.translate_pending"),
                );
                set_node_visible(window, self.tr_text, false, tr_body_layout);
                set_node_visible(window, self.tr_sep, false, tr_sep_layout);
                set_node_visible(window, self.tr_orig_label, false, tr_meta_layout);
                set_node_visible(window, self.tr_orig_text, false, tr_body_layout);
            }
            TranslationEntryRef::Failed(_) => {
                set_node_visible(window, self.tr_header_row, true, tr_header_layout);
                set_node_visible(window, self.tr_spinner_slot, false, tr_spinner_layout);
                let _ = window.set_text(
                    self.tr_status_label,
                    tr.text("widget.news.translate_failed"),
                );
                set_node_visible(window, self.tr_text, false, tr_body_layout);
                set_node_visible(window, self.tr_sep, false, tr_sep_layout);
                set_node_visible(window, self.tr_orig_label, false, tr_meta_layout);
                set_node_visible(window, self.tr_orig_text, false, tr_body_layout);
            }
            TranslationEntryRef::Idle => {
                set_node_visible(window, self.tr_header_row, false, tr_header_layout);
                set_node_visible(window, self.tr_spinner_slot, false, tr_spinner_layout);
                set_node_visible(window, self.tr_text, false, tr_body_layout);
                set_node_visible(window, self.tr_sep, false, tr_sep_layout);
                set_node_visible(window, self.tr_orig_label, false, tr_meta_layout);
                set_node_visible(window, self.tr_orig_text, false, tr_body_layout);
            }
        }

        if data.model_missing {
            set_node_visible(window, self.model_banner.root(), true, tr_banner_layout);
            self.model_banner.set_content(
                window,
                AlertTone::Warning,
                tr.text("widget.news.translate_model_missing_title"),
                Some(tr.text("widget.news.translate_model_missing_hint")),
                theme,
            );
        } else {
            set_node_visible(window, self.model_banner.root(), false, tr_banner_layout);
        }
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

pub struct NewsModalInspectorDom {
    modal: ModalHandle,
    body: NewsInspectorBodyDom,
    dismissed: Rc<Cell<bool>>,
    suppress_close: Rc<Cell<bool>>,
}

impl NewsModalInspectorDom {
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
        let modal = ModalShell::new(tr.text("widget.news.inspector_title"))
            .preset(ModalPreset::Form)
            .width(px(560.0))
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
        let body = NewsInspectorBodyDom::mount(ui, modal.body(), tr, true, emit);
        let dom = Self {
            modal,
            body,
            dismissed,
            suppress_close,
        };
        dom.sync_viewport_bounds(ui.window);
        dom
    }

    pub fn panel(&self) -> NodeId {
        self.modal.panel()
    }

    pub fn is_externally_dismissed(&self, window: &Window) -> bool {
        self.dismissed.get() || !window.is_alive(self.modal.panel())
    }

    pub fn sync_viewport_bounds(&self, window: &mut Window) {
        if !window.is_alive(self.modal.panel()) {
            return;
        }
        let vp = window.viewport();
        let max_w = (vp.width.0 - 24.0).max(160.0);
        let max_h = (vp.height.0 - 48.0).max(160.0);
        let w = clamp_f32(560.0, 160.0, max_w);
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
    ) {
        self.sync_viewport_bounds(window);
        self.body.sync(window, theme, tr, data);
    }

    pub fn close(self, window: &mut Window) {
        self.suppress_close.set(true);
        if !self.dismissed.get() {
            self.dismissed.set(true);
            window.close_overlay_immediately(self.modal.id());
        }
    }
}
