use std::rc::Rc;

use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        input::{SearchInput, SearchInputHandle},
        navigation::ScrollArea,
    },
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::wire_click_handler,
        surface::EmptyState,
    },
    math::{LogicalEdges, LogicalPoint, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    theme::{ControlSize, IconSize, SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};

use crate::{
    descriptor::{InstrumentKindFilter, InstrumentRole, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    pane::gallery::state::{GalleryAction, GalleryActionQueue},
    registry::WidgetRegistry,
    services::LanguageState,
    status::clear_children,
};

const TWO_COLUMN_BREAKPOINT_PX: f32 = 680.0;

pub(crate) struct GalleryRenderInput<'a> {
    pub registry: &'a WidgetRegistry,
    pub lang: &'a LanguageState,
    pub current_widget: Option<&'a WidgetId>,
    pub query: &'a str,
    pub category_filter: Option<WidgetCategory>,
    pub available_width: f32,
}

pub(crate) fn category_accent(theme: &Theme, category: WidgetCategory) -> (Color, Color) {
    let p = &theme.palette;
    let soft_alpha = 0.08;
    match category {
        WidgetCategory::Market => (p.success, p.success_soft),
        WidgetCategory::Derivatives => (p.info, p.info_soft),
        WidgetCategory::Macro => (p.warning, p.warning_soft),
        WidgetCategory::Wallets => (
            p.chart_series[2],
            p.chart_series[2].with_opacity(soft_alpha),
        ),
        WidgetCategory::Intelligence => (
            p.chart_series[3],
            p.chart_series[3].with_opacity(soft_alpha),
        ),
    }
}

struct FilterPillSlot {
    pill: NodeId,
    label: NodeId,
    target_category: Option<WidgetCategory>,
    active: bool,
}

struct CardSlot {
    card_node: NodeId,
    haystack_lower: String,
}

struct SectionRowSlot {
    row: NodeId,
    spacer: NodeId,
    visible: bool,
    spacer_visible: bool,
}

struct SectionSlot {
    category: WidgetCategory,
    divider: Option<NodeId>,
    divider_visible: bool,
    section_root: NodeId,
    visible: bool,
    count_text: NodeId,
    last_count: usize,
    grid: NodeId,
    cards: Vec<CardSlot>,
    rows: Vec<SectionRowSlot>,
}

pub(crate) struct GalleryView {
    header_slot: NodeId,
    filter_slot: NodeId,
    body_viewport: NodeId,
    body_content: NodeId,
    card_park: NodeId,
    empty_host: Option<NodeId>,
    empty_visible: bool,
    count_text: Option<NodeId>,
    search_handle: Option<SearchInputHandle>,
    pub search_text_node: Option<NodeId>,
    pub search_placeholder_active: bool,
    pub visible_count: usize,
    pub total_count: usize,
    last_layout_cols: usize,
    last_editor_version: u64,
    filter_pills: Vec<FilterPillSlot>,
    sections: Vec<SectionSlot>,
    last_matched: Vec<(usize, usize)>,
    filter_initialized: bool,
}

impl GalleryView {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) -> Self {
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        let header_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let filter_slot = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let body_viewport = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_size(px(0.0), px(0.0)),
            )
            .mount(ctx, root)
            .viewport();
        ctx.set_a11y(
            body_viewport,
            accesskit::Role::ScrollView,
            input.lang.text("widget_gallery.title"),
            None,
        );
        let body_content = ctx.mount_box(
            body_viewport,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(20.0), px(16.0)))
                .gap(px(0.0), px(18.0)),
            VisualStyle::default(),
        );
        let card_park = ctx.mount_box(
            root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let mut view = Self {
            header_slot,
            filter_slot,
            body_viewport,
            body_content,
            card_park,
            empty_host: None,
            empty_visible: false,
            count_text: None,
            search_handle: None,
            search_text_node: None,
            search_placeholder_active: input.query.is_empty(),
            visible_count: 0,
            total_count: input.registry.len(),
            last_layout_cols: cols_for_width(input.available_width),
            last_editor_version: 0,
            filter_pills: Vec::with_capacity(WidgetCategory::ALL.len() + 1),
            sections: Vec::with_capacity(WidgetCategory::ALL.len()),
            last_matched: Vec::new(),
            filter_initialized: false,
        };
        view.rebuild_all(ctx, input, actions);
        view
    }

    pub fn rebuild_all(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        self.total_count = input.registry.len();
        self.filter_pills.clear();
        self.sections.clear();
        self.last_matched.clear();
        self.filter_initialized = false;
        self.empty_host = None;
        self.empty_visible = false;
        self.mount_body_catalog(ctx, input, Rc::clone(&actions));
        self.rebuild_header(ctx, input, Rc::clone(&actions));
        self.rebuild_filter_bar(ctx, input, actions);
        self.apply_filter(ctx, input);
    }

    pub fn sync_search_editor(&mut self, ctx: &mut UiContext<'_>, query: &str) -> Option<SmolStr> {
        let text_node = self.search_text_node?;
        let ed = ctx.window.editor(text_node)?;
        if ed.version == self.last_editor_version {
            return None;
        }
        self.last_editor_version = ed.version;
        let live = ed.buffer.as_str();
        self.search_placeholder_active = live.is_empty();
        (live != query).then(|| SmolStr::new(live))
    }

    pub fn mark_editor_synced(&mut self, window: &Window, query: &str) {
        if let Some(text_node) = self.search_text_node
            && let Some(ed) = window.editor(text_node)
        {
            self.last_editor_version = ed.version;
        }
        self.search_placeholder_active = query.is_empty();
    }

    pub fn update_header_counts(&self, ctx: &mut UiContext<'_>) {
        if let Some(count_node) = self.count_text {
            let label = format_smolstr!("{} / {}", self.visible_count, self.total_count);
            let _ = ctx.window.set_text(count_node, label);
        }
    }

    pub fn maybe_update_columns_for_width(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
    ) {
        let cols = cols_for_width(input.available_width);
        if cols != self.last_layout_cols {
            self.apply_filter(ctx, input);
        }
    }

    pub fn sync_filter_bar(
        &mut self,
        ctx: &mut UiContext<'_>,
        category_filter: Option<WidgetCategory>,
    ) {
        let p = ctx.theme.palette;
        for slot in &mut self.filter_pills {
            let next_active = slot.target_category == category_filter;
            if slot.active == next_active {
                continue;
            }
            slot.active = next_active;
            ctx.set_visual_style(slot.pill, filter_pill_visual(&ctx.theme, next_active));
            ctx.window
                .set_state_style(slot.pill, filter_pill_state_style(&ctx.theme, next_active));
            ctx.window.set_text_color(
                slot.label,
                if next_active {
                    p.text_primary
                } else {
                    p.text_secondary
                },
            );
        }
    }

    fn rebuild_header(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.header_slot);
        let p = ctx.theme.palette;
        let lang = input.lang;

        let header = ctx.mount_box(
            self.header_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(16.0), px(10.0)))
                .align_center()
                .justify_between()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );

        let left = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(10.0), px(0.0))
                .flex_grow(1.0)
                .min_width(px(0.0)),
            VisualStyle::default(),
        );

        let icon_well = ctx.mount_box(
            left,
            LayoutStyle::default()
                .size(px(28.0), px(28.0))
                .flex_shrink(0.0)
                .align_center()
                .justify_center(),
            VisualStyle::default()
                .with_background(p.accent_soft)
                .with_radius(ctx.theme.radius.base),
        );
        Icon::new(IconName::Grid)
            .size(IconSize::Sm.px())
            .color(p.text_primary)
            .mount(ctx, icon_well);

        let title_col = ctx.mount_box(
            left,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );

        let title_row = ctx.mount_box(
            title_col,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.mount_text(
            title_row,
            lang.text("widget_gallery.title"),
            TextRole::ModalTitle,
            p.text_primary,
            LayoutStyle::default().flex_shrink(0.0),
        );

        let count_pill = ctx.mount_box(
            title_row,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(6.0), px(1.0)))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(ctx.theme.radius.base),
        );
        let count_text = ctx.mount_text(
            count_pill,
            format_smolstr!("{} / {}", self.visible_count, self.total_count),
            TextRole::NumericCompact,
            p.text_muted,
            LayoutStyle::default(),
        );
        self.count_text = Some(count_text);

        let current_name = input
            .current_widget
            .and_then(|id| input.registry.get(id))
            .map(|r| lang.text(r.descriptor().display_name_key))
            .unwrap_or_else(|| lang.text("widget.empty.title"));
        let subtitle = format_smolstr!(
            "{} · {}{}",
            lang.text("widget_gallery.subtitle"),
            lang.text("widget_gallery.current_prefix"),
            current_name
        );
        ctx.mount_text(
            title_col,
            subtitle,
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default().width_percent(1.0),
        );

        let right = ctx.mount_box(
            header,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let placeholder = lang.text("widget_gallery.search_placeholder");
        let q_change = Rc::clone(&actions);
        let search_handle = SearchInput::new(input.query)
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .width(px(250.0))
            .a11y_label(placeholder)
            .mount_with(
                ctx,
                right,
                move |next| {
                    q_change
                        .borrow_mut()
                        .push(GalleryAction::SearchChanged(next));
                },
                |_| {},
            );
        let text_node = search_handle.text_node();
        self.search_text_node = Some(text_node);
        self.last_editor_version = ctx.window.editor(text_node).map_or(0, |e| e.version);
        self.search_handle = Some(search_handle);
        self.search_placeholder_active = input.query.is_empty();

        let q_cancel = Rc::clone(&actions);
        Button::new(lang.text("widget_gallery.return_to_pane"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .leading_icon(IconName::Close)
            .mount_with(ctx, right, move || {
                q_cancel.borrow_mut().push(GalleryAction::Cancel);
            });

        ctx.mount_box(
            self.header_slot,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
    }

    fn rebuild_filter_bar(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.filter_slot);
        self.filter_pills.clear();
        let p = ctx.theme.palette;

        let bar = ctx.mount_box(
            self.filter_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(16.0), px(7.0)))
                .gap(px(6.0), px(0.0))
                .align_center()
                .overflow_hidden(),
            VisualStyle::default().with_background(p.section_card),
        );
        ctx.enable_scroll(bar, ScrollAxes::Horizontal);

        let all_label = format_smolstr!(
            "{} ({})",
            input.lang.text("widget_gallery.all_sections"),
            input.registry.len()
        );
        let all_slot = mount_filter_pill(
            ctx,
            bar,
            FilterPillSpec {
                dot_color: None,
                label: all_label,
                active: input.category_filter.is_none(),
                target_category: None,
            },
            Rc::clone(&actions),
        );
        self.filter_pills.push(all_slot);

        for cat in WidgetCategory::ALL {
            let count = input.registry.by_category(cat).len();
            if count == 0 {
                continue;
            }
            let (accent, _) = category_accent(&ctx.theme, cat);
            let active = input.category_filter == Some(cat);
            let label = format_smolstr!("{} ({})", input.lang.text(cat.label_key()), count);
            let slot = mount_filter_pill(
                ctx,
                bar,
                FilterPillSpec {
                    dot_color: Some(accent),
                    label,
                    active,
                    target_category: Some(cat),
                },
                Rc::clone(&actions),
            );
            self.filter_pills.push(slot);
        }

        ctx.mount_box(
            self.filter_slot,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );
    }

    fn mount_body_catalog(
        &mut self,
        ctx: &mut UiContext<'_>,
        input: &GalleryRenderInput<'_>,
        actions: GalleryActionQueue,
    ) {
        clear_children(ctx, self.body_content);
        clear_children(ctx, self.card_park);
        let p = ctx.theme.palette;

        let empty_host = ctx.mount_box(
            self.body_content,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );
        let empty_box = EmptyState::new(input.lang.text("widget_gallery.no_matches"))
            .description(input.lang.text("widget_gallery.no_matches_hint"))
            .icon(Some(IconName::Search))
            .mount(ctx, empty_host);
        let q_reset = Rc::clone(&actions);
        Button::new(input.lang.text("widget_gallery.clear_filters"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, empty_box, move || {
                q_reset.borrow_mut().push(GalleryAction::ClearSearch);
                q_reset
                    .borrow_mut()
                    .push(GalleryAction::SelectCategory(None));
            });
        self.empty_host = Some(empty_host);
        self.empty_visible = false;

        for (sec_idx, cat) in WidgetCategory::ALL.into_iter().enumerate() {
            let descriptors = input.registry.by_category(cat);
            if descriptors.is_empty() {
                continue;
            }
            let cat_title = input.lang.text(cat.label_key());
            let cat_title_lower = cat_title.to_lowercase();

            let divider = if sec_idx > 0 {
                Some(ctx.mount_box(
                    self.body_content,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default().with_background(p.divider),
                ))
            } else {
                None
            };

            let section_root = ctx.mount_box(
                self.body_content,
                LayoutStyle::default().display_none(),
                VisualStyle::default(),
            );

            let (accent, accent_soft) = category_accent(&ctx.theme, cat);
            let heading_col = ctx.mount_box(
                section_root,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(3.0)),
                VisualStyle::default(),
            );
            let heading_row = ctx.mount_box(
                heading_col,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.mount_box(
                heading_row,
                LayoutStyle::default()
                    .size(px(8.0), px(8.0))
                    .flex_shrink(0.0),
                VisualStyle::default()
                    .with_background(accent)
                    .with_radius(ctx.theme.radius.pill),
            );
            ctx.mount_text(
                heading_row,
                cat_title,
                TextRole::PanelTitle,
                p.text_primary,
                LayoutStyle::default().flex_shrink(0.0),
            );
            let count_text = ctx.mount_text(
                heading_row,
                format_smolstr!("{}", descriptors.len()),
                TextRole::Numeric,
                p.text_muted,
                LayoutStyle::default().flex_shrink(0.0),
            );
            ctx.mount_text(
                heading_col,
                input.lang.text(cat.description_key()),
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default().width_percent(1.0),
            );

            let grid = ctx.mount_box(
                section_root,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(10.0)),
                VisualStyle::default(),
            );

            let mut cards = Vec::with_capacity(descriptors.len());
            for desc in descriptors {
                let is_current = input.current_widget.is_some_and(|cid| cid == &desc.id);
                let card_node = mount_widget_card(
                    ctx,
                    self.card_park,
                    WidgetCardSpec {
                        desc,
                        lang: input.lang,
                        is_current,
                        accent,
                        accent_soft,
                    },
                    Rc::clone(&actions),
                );
                let name_lower = input.lang.text(desc.display_name_key).to_lowercase();
                let desc_lower = desc
                    .description_key
                    .map(|k| input.lang.text(k).to_lowercase())
                    .unwrap_or_default();
                let id_lower = desc.id.as_str().to_lowercase();
                let mut haystack_lower = String::with_capacity(
                    name_lower.len()
                        + desc_lower.len()
                        + id_lower.len()
                        + cat_title_lower.len()
                        + 3,
                );
                haystack_lower.push_str(&name_lower);
                haystack_lower.push('\0');
                haystack_lower.push_str(&desc_lower);
                haystack_lower.push('\0');
                haystack_lower.push_str(&id_lower);
                haystack_lower.push('\0');
                haystack_lower.push_str(&cat_title_lower);
                cards.push(CardSlot {
                    card_node,
                    haystack_lower,
                });
            }

            self.sections.push(SectionSlot {
                category: cat,
                divider,
                divider_visible: false,
                section_root,
                visible: false,
                count_text,
                last_count: cards.len(),
                grid,
                cards,
                rows: Vec::new(),
            });
        }
    }

    pub fn apply_filter(&mut self, ctx: &mut UiContext<'_>, input: &GalleryRenderInput<'_>) {
        let trimmed = input.query.trim();
        let q = if trimmed.is_empty() {
            String::new()
        } else {
            trimmed.to_lowercase()
        };
        let cols = cols_for_width(input.available_width);

        let mut next_matched: Vec<(usize, usize)> = Vec::with_capacity(self.total_count);
        for (sec_idx, section) in self.sections.iter().enumerate() {
            if input
                .category_filter
                .is_some_and(|filter| filter != section.category)
            {
                continue;
            }
            for (card_idx, card) in section.cards.iter().enumerate() {
                if q.is_empty() || card.haystack_lower.contains(&q) {
                    next_matched.push((sec_idx, card_idx));
                }
            }
        }

        if self.filter_initialized
            && cols == self.last_layout_cols
            && next_matched == self.last_matched
        {
            return;
        }
        self.filter_initialized = true;
        self.last_layout_cols = cols;
        self.last_matched = next_matched;
        ctx.window
            .restore_scroll_offset(self.body_viewport, LogicalPoint::ZERO);

        let mut visible_total = 0usize;
        let mut first_visible_section = true;
        let mut sec_cards: Vec<usize> = Vec::with_capacity(8);

        for (sec_idx, section) in self.sections.iter_mut().enumerate() {
            sec_cards.clear();
            for &(s, c) in &self.last_matched {
                if s == sec_idx {
                    sec_cards.push(c);
                }
            }

            if sec_cards.is_empty() {
                if let Some(div) = section.divider
                    && section.divider_visible
                {
                    ctx.set_layout_style(div, LayoutStyle::default().display_none());
                    section.divider_visible = false;
                }
                if section.visible {
                    ctx.set_layout_style(
                        section.section_root,
                        LayoutStyle::default().display_none(),
                    );
                    section.visible = false;
                }
                for card in &section.cards {
                    if ctx.window.parent(card.card_node) != Some(self.card_park) {
                        let _ = ctx.window.reparent(card.card_node, self.card_park);
                    }
                }
                for row_slot in &mut section.rows {
                    if row_slot.visible {
                        ctx.set_layout_style(row_slot.row, LayoutStyle::default().display_none());
                        row_slot.visible = false;
                    }
                }
                continue;
            }

            visible_total += sec_cards.len();
            let want_divider = !first_visible_section;
            first_visible_section = false;
            if let Some(div) = section.divider
                && section.divider_visible != want_divider
            {
                ctx.set_layout_style(
                    div,
                    if want_divider {
                        section_divider_layout()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
                section.divider_visible = want_divider;
            }
            if !section.visible {
                ctx.set_layout_style(section.section_root, section_root_layout());
                section.visible = true;
            }
            if section.last_count != sec_cards.len() {
                section.last_count = sec_cards.len();
                let _ = ctx.window.set_text(
                    section.count_text,
                    format_smolstr!("{}", section.last_count),
                );
            }

            for (card_idx, card) in section.cards.iter().enumerate() {
                if !sec_cards.contains(&card_idx)
                    && ctx.window.parent(card.card_node) != Some(self.card_park)
                {
                    let _ = ctx.window.reparent(card.card_node, self.card_park);
                }
            }

            let needed_rows = sec_cards.len().div_ceil(cols);
            while section.rows.len() < needed_rows {
                let row = ctx.mount_box(section.grid, card_row_layout(), VisualStyle::default());
                let spacer = ctx.mount_box(
                    row,
                    LayoutStyle::default().display_none(),
                    VisualStyle::default(),
                );
                section.rows.push(SectionRowSlot {
                    row,
                    spacer,
                    visible: true,
                    spacer_visible: false,
                });
            }

            for (row_idx, row_slot) in section.rows.iter_mut().enumerate() {
                if row_idx < needed_rows {
                    if !row_slot.visible {
                        ctx.set_layout_style(row_slot.row, card_row_layout());
                        row_slot.visible = true;
                    }
                    let start = row_idx * cols;
                    let end = (start + cols).min(sec_cards.len());
                    let chunk = &sec_cards[start..end];
                    for (pos, &card_idx) in chunk.iter().enumerate() {
                        let card_node = section.cards[card_idx].card_node;
                        if ctx.window.parent(card_node) != Some(row_slot.row) {
                            let _ = ctx.window.reparent(card_node, row_slot.row);
                        }
                        let _ = ctx.window.reorder_child(row_slot.row, card_node, pos);
                    }
                    let want_spacer = chunk.len() < cols;
                    if row_slot.spacer_visible != want_spacer {
                        ctx.set_layout_style(
                            row_slot.spacer,
                            if want_spacer {
                                card_spacer_layout()
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                        row_slot.spacer_visible = want_spacer;
                    }
                    let _ = ctx
                        .window
                        .reorder_child(row_slot.row, row_slot.spacer, chunk.len());
                } else if row_slot.visible {
                    ctx.set_layout_style(row_slot.row, LayoutStyle::default().display_none());
                    row_slot.visible = false;
                }
            }
        }

        let want_empty = visible_total == 0;
        if let Some(empty_host) = self.empty_host
            && self.empty_visible != want_empty
        {
            ctx.set_layout_style(
                empty_host,
                if want_empty {
                    empty_host_layout()
                } else {
                    LayoutStyle::default().display_none()
                },
            );
            self.empty_visible = want_empty;
        }

        self.visible_count = visible_total;
        self.update_header_counts(ctx);
    }

    pub fn clear_search_in_place(&mut self, ctx: &mut UiContext<'_>) {
        if let Some(handle) = self.search_handle.as_mut() {
            handle.set_value(ctx.window, "", false);
        } else if let Some(text_node) = self.search_text_node {
            ctx.window.set_editor_text(text_node, "");
        }
        self.mark_editor_synced(ctx.window, "");
    }
}

struct FilterPillSpec {
    dot_color: Option<Color>,
    label: SmolStr,
    active: bool,
    target_category: Option<WidgetCategory>,
}

struct WidgetCardSpec<'a> {
    desc: &'a WidgetDescriptor,
    lang: &'a LanguageState,
    is_current: bool,
    accent: Color,
    accent_soft: Color,
}

fn filter_pill_visual(theme: &Theme, active: bool) -> VisualStyle {
    if active {
        VisualStyle::default()
            .with_background(theme.palette.accent_soft)
            .with_radius(theme.radius.base)
    } else {
        VisualStyle::default().with_radius(theme.radius.base)
    }
}

fn filter_pill_state_style(theme: &Theme, active: bool) -> NodeStateStyle {
    let p = theme.palette;
    let (rest, hover, pressed) = if active {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (Color::TRANSPARENT, p.hover_veil, p.active_veil)
    };
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(pressed))
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s)
}

fn card_state_style(theme: &Theme, is_current: bool) -> NodeStateStyle {
    let p = theme.palette;
    let (rest, hover, pressed) = if is_current {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (p.section_card, p.control, p.control_press)
    };
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(pressed))
        .with_durations(theme.motion.hover_duration_s, theme.motion.press_duration_s)
}

fn section_divider_layout() -> LayoutStyle {
    LayoutStyle::default()
        .width_percent(1.0)
        .height(px(1.0))
        .flex_shrink(0.0)
}

fn section_root_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .gap(px(0.0), px(10.0))
}

fn card_row_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .gap(px(10.0), px(0.0))
}

fn card_spacer_layout() -> LayoutStyle {
    LayoutStyle::default()
        .flex_grow(1.0)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
}

fn empty_host_layout() -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(260.0))
        .align_center()
        .justify_center()
}

fn mount_filter_pill(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: FilterPillSpec,
    actions: GalleryActionQueue,
) -> FilterPillSlot {
    let p = ctx.theme.palette;
    let pill = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .flex_shrink(0.0)
            .height(ControlSize::Xs.height())
            .padding(LogicalEdges::xy(px(10.0), px(0.0)))
            .align_center()
            .gap(px(6.0), px(0.0)),
        filter_pill_visual(&ctx.theme, spec.active),
    );
    ctx.set_cursor(pill, Cursor::Pointer);
    ctx.set_focusable(pill, FocusPolicy::TabStop);
    ctx.set_a11y(pill, accesskit::Role::Button, spec.label.clone(), None);
    ctx.window
        .set_state_style(pill, filter_pill_state_style(&ctx.theme, spec.active));

    if let Some(color) = spec.dot_color {
        ctx.mount_box(
            pill,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(color)
                .with_radius(ctx.theme.radius.pill),
        );
    }

    let label = ctx.mount_text(
        pill,
        spec.label,
        TextRole::Meta,
        if spec.active {
            p.text_primary
        } else {
            p.text_secondary
        },
        LayoutStyle::default().flex_shrink(0.0),
    );

    let target = spec.target_category;
    wire_click_handler(ctx, pill, false, move || {
        let action = match target {
            Some(cat) => GalleryAction::ToggleCategory(cat),
            None => GalleryAction::SelectCategory(None),
        };
        actions.borrow_mut().push(action);
    });

    FilterPillSlot {
        pill,
        label,
        target_category: target,
        active: spec.active,
    }
}

fn mount_widget_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    spec: WidgetCardSpec<'_>,
    actions: GalleryActionQueue,
) -> NodeId {
    let desc = spec.desc;
    let lang = spec.lang;
    let is_current = spec.is_current;
    let accent = spec.accent;
    let accent_soft = spec.accent_soft;
    let p = ctx.theme.palette;
    let base_visual = if is_current {
        VisualStyle::default()
            .with_background(p.accent_soft)
            .with_radius(ctx.theme.radius.base)
    } else {
        ctx.theme.surface_visual(SurfaceRole::SectionCard)
    };

    let card = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_size(px(0.0), px(74.0))
            .padding(LogicalEdges::all(px(12.0)))
            .gap(px(12.0), px(0.0))
            .overflow_hidden(),
        base_visual,
    );
    let name = lang.text(desc.display_name_key);
    let description = desc
        .description_key
        .map(|k| lang.text(k))
        .unwrap_or_default();

    ctx.set_cursor(card, Cursor::Pointer);
    ctx.set_focusable(card, FocusPolicy::TabStop);
    ctx.set_a11y(
        card,
        accesskit::Role::Button,
        name.clone(),
        (!description.is_empty()).then_some(description.clone()),
    );
    ctx.window
        .set_state_style(card, card_state_style(&ctx.theme, is_current));

    let icon_well = ctx.mount_box(
        card,
        LayoutStyle::default()
            .size(px(36.0), px(36.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_center(),
        VisualStyle::default()
            .with_background(accent_soft)
            .with_radius(ctx.theme.radius.base),
    );
    Icon::new(desc.icon)
        .size(IconSize::Sm.px())
        .color(accent)
        .mount(ctx, icon_well);

    let text_col = ctx.mount_box(
        card,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .gap(px(0.0), px(4.0)),
        VisualStyle::default(),
    );

    let top_row = ctx.mount_box(
        text_col,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(6.0), px(0.0)),
        VisualStyle::default(),
    );
    let badges_row = ctx.mount_box(
        top_row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .min_width(px(0.0))
            .align_center()
            .gap(px(6.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.mount_text(
        badges_row,
        name,
        TextRole::PanelTitle,
        p.text_primary,
        LayoutStyle::default().flex_shrink(0.0),
    );

    if is_current {
        let pill = ctx.mount_box(
            badges_row,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(px(6.0), px(1.0)))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(ctx.theme.radius.base),
        );
        ctx.mount_text(
            pill,
            lang.text("widget_gallery.in_use"),
            TextRole::CompactLabel,
            p.on_accent,
            LayoutStyle::default(),
        );
    }

    match desc.instrument_role {
        InstrumentRole::Follow(spec) => {
            let (text, bg, fg) = if matches!(spec.kind_filter, InstrumentKindFilter::PerpetualOnly)
            {
                (lang.text("widget_gallery.role_perp"), p.info_soft, p.info)
            } else {
                (
                    lang.text("widget_gallery.role_tabbed"),
                    p.control,
                    p.text_muted,
                )
            };
            mount_role_badge(ctx, badges_row, text, bg, fg);
        }
        InstrumentRole::PublishOnly(_) => {
            mount_role_badge(
                ctx,
                badges_row,
                lang.text("widget_gallery.role_publish"),
                p.success_soft,
                p.success,
            );
        }
        InstrumentRole::None => {}
    }

    Icon::new(IconName::ChevronRight)
        .size(IconSize::Xs.px())
        .color(p.text_muted)
        .mount(ctx, top_row);

    if !description.is_empty() {
        ctx.mount_text(
            text_col,
            description,
            TextRole::Meta,
            p.text_secondary,
            LayoutStyle::default().width_percent(1.0),
        );
    }

    let wid = desc.id.clone();
    wire_click_handler(ctx, card, false, move || {
        actions
            .borrow_mut()
            .push(GalleryAction::PickWidget(wid.clone()));
    });
    card
}

fn cols_for_width(width: f32) -> usize {
    if width < TWO_COLUMN_BREAKPOINT_PX {
        1
    } else {
        2
    }
}

fn mount_role_badge(ctx: &mut UiContext<'_>, parent: NodeId, label: SmolStr, bg: Color, fg: Color) {
    let badge = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .padding(LogicalEdges::xy(px(5.0), px(1.0)))
            .align_center()
            .justify_center()
            .flex_shrink(0.0),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(ctx.theme.radius.base),
    );
    ctx.mount_text(
        badge,
        label,
        TextRole::CompactLabel,
        fg,
        LayoutStyle::default(),
    );
}
