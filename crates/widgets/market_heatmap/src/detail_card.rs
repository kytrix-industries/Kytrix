use market_model::venue::VenueId;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::overlay::{HoverCard, PersistentHoverCardHandle},
    interaction::{PopupAlign, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalPoint, LogicalSize, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextStyle, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::model::{
    EquityTileData, HeatmapTile, PerpTileData, SpotTileData, TilePayload, venue_brand_icon,
    venue_display_name,
};

const CARD_WIDTH_PX: f32 = 264.0;
const HEADER_HEIGHT_PX: f32 = 20.0;
const SUBTITLE_HEIGHT_PX: f32 = 16.0;
const HEADER_BADGE_WIDTH_PX: f32 = 84.0;
const SUMMARY_ROW_HEIGHT_PX: f32 = 16.0;
const SUMMARY_LABEL_WIDTH_PX: f32 = 108.0;
const VENUE_HEADER_HEIGHT_PX: f32 = 18.0;
const QUOTE_ROW_HEIGHT_PX: f32 = 16.0;
const QUOTE_LABEL_WIDTH_PX: f32 = 64.0;
const SECTION_GAP_PX: f32 = 2.0;
const SECTION_HEIGHT_PX: f32 = 1.0
    + SECTION_GAP_PX
    + VENUE_HEADER_HEIGHT_PX
    + SECTION_GAP_PX
    + QUOTE_ROW_HEIGHT_PX
    + SECTION_GAP_PX
    + QUOTE_ROW_HEIGHT_PX;
const MAX_SUMMARY_ROWS: usize = 5;
const MAX_CARD_VENUES: usize = VenueId::ALL.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValueTone {
    Primary,
    Secondary,
    Up,
    Down,
    FundingPos,
    FundingNeg,
}

impl ValueTone {
    fn color(self, theme: &Theme) -> Color {
        let p = theme.palette;
        match self {
            Self::Primary => p.text_primary,
            Self::Secondary => p.text_secondary,
            Self::Up => p.market_up,
            Self::Down => p.market_down,
            Self::FundingPos => p.chart_series[0],
            Self::FundingNeg => p.chart_series[3],
        }
    }
}

fn delta_tone(delta: Option<f64>) -> ValueTone {
    match delta {
        Some(v) if v.is_finite() && v > 1e-4 => ValueTone::Up,
        Some(v) if v.is_finite() && v < -1e-4 => ValueTone::Down,
        _ => ValueTone::Secondary,
    }
}

fn funding_tone(apr: Option<f64>) -> ValueTone {
    match apr {
        Some(v) if v.is_finite() && v > 1e-4 => ValueTone::FundingPos,
        Some(v) if v.is_finite() && v < -1e-4 => ValueTone::FundingNeg,
        _ => ValueTone::Secondary,
    }
}

fn card_text_style(theme: &Theme, role: TextRole, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(role, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts.max_lines = Some(1);
    ts
}

fn summary_row_layout(visible: bool, gap_x: f32) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(SUMMARY_ROW_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(px(gap_x), px(0.0))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn subtitle_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(SUBTITLE_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn section_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .gap(px(0.0), px(SECTION_GAP_PX))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

struct SummaryRowNodes {
    root: NodeId,
    label_node: NodeId,
    value_node: NodeId,
    visible: bool,
    last_label: SmolStr,
    last_value: SmolStr,
    last_tone: ValueTone,
}

#[derive(Clone, Copy)]
struct DetailRowNodes {
    label_node: NodeId,
    value_node: NodeId,
    empty_icon_node: NodeId,
}

struct VenueSectionNodes {
    root: NodeId,
    sep: NodeId,
    venue_icon: NodeId,
    venue_name: NodeId,
    row_a: DetailRowNodes,
    row_b: DetailRowNodes,
    visible: bool,
    venue_id: Option<VenueId>,
    row_a_label: SmolStr,
    row_b_label: SmolStr,
    row_a_text: Option<SmolStr>,
    row_b_text: Option<SmolStr>,
    row_a_empty: Option<bool>,
    row_b_empty: Option<bool>,
}

pub struct HeatmapDetailCard {
    handle: PersistentHoverCardHandle,
    title_node: NodeId,
    badge_node: NodeId,
    subtitle_wrap: NodeId,
    subtitle_node: NodeId,
    subtitle_visible: bool,
    summary_rows: [SummaryRowNodes; MAX_SUMMARY_ROWS],
    sections: [VenueSectionNodes; MAX_CARD_VENUES],
    last_title: SmolStr,
    last_badge: SmolStr,
    last_badge_tone: ValueTone,
    last_subtitle: SmolStr,
    active_summary_count: usize,
    active_section_count: usize,
}

fn mount_summary_row(ctx: &mut UiContext<'_>, parent: NodeId) -> SummaryRowNodes {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let root = ctx.mount_box(
        parent,
        summary_row_layout(false, sp.sm.0),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(root, true);
    ctx.set_a11y_hidden(root, true);

    let label_node = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        card_text_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        LayoutStyle::default()
            .width(px(SUMMARY_LABEL_WIDTH_PX))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(label_node, true);
    ctx.set_a11y_hidden(label_node, true);

    let value_node = ctx.mount_text_styled(
        root,
        SmolStr::new_static(""),
        card_text_style(
            &ctx.theme,
            TextRole::Numeric,
            p.text_primary,
            TextAlign::End,
        ),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(value_node, true);
    ctx.set_a11y_hidden(value_node, true);

    SummaryRowNodes {
        root,
        label_node,
        value_node,
        visible: false,
        last_label: SmolStr::new_static(""),
        last_value: SmolStr::new_static(""),
        last_tone: ValueTone::Primary,
    }
}

fn mount_detail_row(ctx: &mut UiContext<'_>, parent: NodeId) -> DetailRowNodes {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(QUOTE_ROW_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(row, true);
    ctx.set_a11y_hidden(row, true);

    let label_node = ctx.mount_text_styled(
        row,
        SmolStr::new_static(""),
        card_text_style(&ctx.theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        LayoutStyle::default()
            .width(px(QUOTE_LABEL_WIDTH_PX))
            .flex_shrink(0.0)
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(label_node, true);
    ctx.set_a11y_hidden(label_node, true);

    let cell = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .height(px(QUOTE_ROW_HEIGHT_PX))
            .relative()
            .align_center()
            .justify_end()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(cell, true);
    ctx.set_a11y_hidden(cell, true);

    let value_node = ctx.mount_text_styled(
        cell,
        SmolStr::new_static(""),
        card_text_style(
            &ctx.theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::End,
        ),
        LayoutStyle::default().width_percent(1.0).overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(value_node, true);
    ctx.set_a11y_hidden(value_node, true);

    let empty_icon_node = Icon::new(IconName::Empty)
        .icon_size(IconSize::Xs)
        .color(p.text_dim)
        .mount(ctx, cell);
    let icon_sz = IconSize::Xs.px();
    let top_inset = ((QUOTE_ROW_HEIGHT_PX - icon_sz.0) * 0.5).max(0.0);
    ctx.set_layout_style(
        empty_icon_node,
        LayoutStyle::default()
            .absolute()
            .inset_right_top(px(0.0), px(top_inset))
            .size(icon_sz, icon_sz),
    );
    ctx.set_visual_style(empty_icon_node, VisualStyle::default().with_opacity(0.0));
    ctx.window.set_pointer_transparent(empty_icon_node, true);
    ctx.set_a11y_hidden(empty_icon_node, true);

    DetailRowNodes {
        label_node,
        value_node,
        empty_icon_node,
    }
}

fn mount_venue_section(ctx: &mut UiContext<'_>, parent: NodeId) -> VenueSectionNodes {
    let p = ctx.theme.palette;
    let sp = ctx.theme.spacing;

    let root = ctx.mount_box(parent, section_layout(false), VisualStyle::default());
    ctx.window.set_pointer_transparent(root, true);
    ctx.set_a11y_hidden(root, true);

    let sep = Separator::horizontal().mount(ctx, root);
    ctx.window.set_pointer_transparent(sep, true);
    ctx.set_a11y_hidden(sep, true);

    let venue_header = ctx.mount_box(
        root,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(VENUE_HEADER_HEIGHT_PX))
            .flex_shrink(0.0)
            .align_center()
            .gap(sp.xs, px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ctx.window.set_pointer_transparent(venue_header, true);
    ctx.set_a11y_hidden(venue_header, true);

    let venue_icon = Icon::new(IconName::BrandBinance)
        .icon_size(IconSize::Xs)
        .color(p.text_secondary)
        .mount(ctx, venue_header);
    ctx.window.set_pointer_transparent(venue_icon, true);
    ctx.set_a11y_hidden(venue_icon, true);

    let venue_name = ctx.mount_text_styled(
        venue_header,
        SmolStr::new_static(""),
        card_text_style(
            &ctx.theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        ),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(venue_name, true);
    ctx.set_a11y_hidden(venue_name, true);

    let row_a = mount_detail_row(ctx, root);
    let row_b = mount_detail_row(ctx, root);

    VenueSectionNodes {
        root,
        sep,
        venue_icon,
        venue_name,
        row_a,
        row_b,
        visible: false,
        venue_id: None,
        row_a_label: SmolStr::new_static(""),
        row_b_label: SmolStr::new_static(""),
        row_a_text: None,
        row_b_text: None,
        row_a_empty: None,
        row_b_empty: None,
    }
}

fn sync_detail_row(
    window: &mut Window,
    nodes: DetailRowNodes,
    label: &SmolStr,
    cached_label: &mut SmolStr,
    value: Option<&SmolStr>,
    cached_text: &mut Option<SmolStr>,
    cached_empty: &mut Option<bool>,
) {
    if cached_label != label {
        window.set_text_paint_only(nodes.label_node, label.clone());
        *cached_label = label.clone();
    }
    match value {
        Some(text) => {
            if cached_text.as_ref() != Some(text) {
                window.set_text_paint_only(nodes.value_node, text.clone());
                *cached_text = Some(text.clone());
            }
            if *cached_empty != Some(false) {
                let _ = window
                    .set_visual_style(nodes.value_node, VisualStyle::default().with_opacity(1.0));
                let _ = window.set_visual_style(
                    nodes.empty_icon_node,
                    VisualStyle::default().with_opacity(0.0),
                );
                *cached_empty = Some(false);
            }
        }
        None => {
            if cached_text.is_some() {
                window.set_text_paint_only(nodes.value_node, "");
                *cached_text = None;
            }
            if *cached_empty != Some(true) {
                let _ = window
                    .set_visual_style(nodes.value_node, VisualStyle::default().with_opacity(0.0));
                let _ = window.set_visual_style(
                    nodes.empty_icon_node,
                    VisualStyle::default().with_opacity(1.0),
                );
                *cached_empty = Some(true);
            }
        }
    }
}

impl HeatmapDetailCard {
    pub fn mount(ctx: &mut UiContext<'_>) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let mut built = None;

        let handle = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(CARD_WIDTH_PX))
            .mount_persistent(ctx, |c, root| {
                let header_row = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(HEADER_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .align_center()
                        .justify_between()
                        .gap(sp.sm, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(header_row, true);
                c.set_a11y_hidden(header_row, true);

                let title_node = c.mount_text_styled(
                    header_row,
                    SmolStr::new_static(""),
                    card_text_style(
                        &theme,
                        TextRole::PanelTitle,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(title_node, true);
                c.set_a11y_hidden(title_node, true);

                let badge_node = c.mount_text_styled(
                    header_row,
                    SmolStr::new_static(""),
                    card_text_style(&theme, TextRole::Numeric, p.text_secondary, TextAlign::End),
                    LayoutStyle::default()
                        .width(px(HEADER_BADGE_WIDTH_PX))
                        .flex_shrink(0.0)
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(badge_node, true);
                c.set_a11y_hidden(badge_node, true);

                let subtitle_wrap =
                    c.mount_box(root, subtitle_layout(false), VisualStyle::default());
                c.window.set_pointer_transparent(subtitle_wrap, true);
                c.set_a11y_hidden(subtitle_wrap, true);

                let mut sub_ts =
                    card_text_style(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
                sub_ts.overflow = TextOverflow::Ellipsis;
                let subtitle_node = c.mount_text_styled(
                    subtitle_wrap,
                    SmolStr::new_static(""),
                    sub_ts,
                    LayoutStyle::default().width_percent(1.0).overflow_hidden(),
                );
                c.window.set_pointer_transparent(subtitle_node, true);
                c.set_a11y_hidden(subtitle_node, true);

                let summary_rows = std::array::from_fn(|_| mount_summary_row(c, root));
                let sections = std::array::from_fn(|_| mount_venue_section(c, root));

                built = Some((
                    title_node,
                    badge_node,
                    subtitle_wrap,
                    subtitle_node,
                    summary_rows,
                    sections,
                ));
            });

        let (title_node, badge_node, subtitle_wrap, subtitle_node, summary_rows, sections) =
            built.expect("detail card nodes built");

        Self {
            handle,
            title_node,
            badge_node,
            subtitle_wrap,
            subtitle_node,
            subtitle_visible: false,
            summary_rows,
            sections,
            last_title: SmolStr::new_static(""),
            last_badge: SmolStr::new_static(""),
            last_badge_tone: ValueTone::Secondary,
            last_subtitle: SmolStr::new_static(""),
            active_summary_count: 0,
            active_section_count: 0,
        }
    }

    pub const fn root(&self) -> Option<NodeId> {
        if self.handle.is_visible() {
            Some(self.handle.root())
        } else {
            None
        }
    }

    fn exact_size_for(
        &self,
        theme: &Theme,
        has_subtitle: bool,
        summary_count: usize,
        section_count: usize,
    ) -> LogicalSize {
        let pad_y = theme.spacing.sm.0 * 2.0;
        let gap_y = theme.spacing.xs.0;
        let mut h = pad_y + HEADER_HEIGHT_PX;
        if has_subtitle {
            h += gap_y + SUBTITLE_HEIGHT_PX;
        }
        if summary_count > 0 {
            h += (summary_count as f32) * (SUMMARY_ROW_HEIGHT_PX + gap_y);
        }
        if section_count > 0 {
            h += (section_count as f32) * (SECTION_HEIGHT_PX + gap_y);
        }
        LogicalSize::new(px(CARD_WIDTH_PX), px(h))
    }

    fn sync_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        title: &SmolStr,
        badge: &SmolStr,
        badge_tone: ValueTone,
        subtitle: Option<&SmolStr>,
    ) {
        if &self.last_title != title {
            window.set_text_paint_only(self.title_node, title.clone());
            self.last_title = title.clone();
        }
        if &self.last_badge != badge {
            window.set_text_paint_only(self.badge_node, badge.clone());
            self.last_badge = badge.clone();
        }
        if self.last_badge_tone != badge_tone {
            window.set_text_color(self.badge_node, badge_tone.color(theme));
            self.last_badge_tone = badge_tone;
        }
        match subtitle {
            Some(sub) => {
                if !self.subtitle_visible {
                    let _ = window.set_layout_style(self.subtitle_wrap, subtitle_layout(true));
                    self.subtitle_visible = true;
                }
                if &self.last_subtitle != sub {
                    window.set_text_paint_only(self.subtitle_node, sub.clone());
                    self.last_subtitle = sub.clone();
                }
            }
            None => {
                if self.subtitle_visible {
                    let _ = window.set_layout_style(self.subtitle_wrap, subtitle_layout(false));
                    self.subtitle_visible = false;
                }
                if !self.last_subtitle.is_empty() {
                    window.set_text_paint_only(self.subtitle_node, "");
                    self.last_subtitle = SmolStr::new_static("");
                }
            }
        }
    }

    fn sync_summary_rows(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        rows: &[(SmolStr, SmolStr, ValueTone)],
    ) {
        let count = rows.len().min(MAX_SUMMARY_ROWS);
        self.active_summary_count = count;
        let gap_x = theme.spacing.sm.0;
        for (idx, slot) in self.summary_rows.iter_mut().enumerate() {
            if let Some((label, value, tone)) = rows.get(idx) {
                if !slot.visible {
                    let _ = window.set_layout_style(slot.root, summary_row_layout(true, gap_x));
                    slot.visible = true;
                }
                if &slot.last_label != label {
                    window.set_text_paint_only(slot.label_node, label.clone());
                    slot.last_label = label.clone();
                }
                if &slot.last_value != value {
                    window.set_text_paint_only(slot.value_node, value.clone());
                    slot.last_value = value.clone();
                }
                if slot.last_tone != *tone {
                    window.set_text_color(slot.value_node, tone.color(theme));
                    slot.last_tone = *tone;
                }
            } else if slot.visible {
                let _ = window.set_layout_style(slot.root, summary_row_layout(false, gap_x));
                slot.visible = false;
            }
        }
    }

    fn sync_spot_sections(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        spot: &SpotTileData,
        lang: &LanguageState,
    ) -> usize {
        let p = theme.palette;
        let active_count = spot.venues.len().min(MAX_CARD_VENUES);
        self.active_section_count = active_count;
        let usdt_lbl = SmolStr::new_static("USDT");
        let usdc_lbl = SmolStr::new_static("USDC");

        for (idx, sec) in self.sections.iter_mut().enumerate() {
            if idx < active_count {
                let vb = &spot.venues[idx];
                if !sec.visible {
                    let _ = window.set_layout_style(sec.root, section_layout(true));
                    sec.visible = true;
                }
                if sec.venue_id != Some(vb.venue) {
                    Icon::new(venue_brand_icon(vb.venue))
                        .icon_size(IconSize::Xs)
                        .color(p.text_secondary)
                        .update_node(window, sec.venue_icon, p.text_secondary);
                    window.set_text_paint_only(sec.venue_name, venue_display_name(vb.venue, lang));
                    sec.venue_id = Some(vb.venue);
                }
                sync_detail_row(
                    window,
                    sec.row_a,
                    &usdt_lbl,
                    &mut sec.row_a_label,
                    vb.usdt_label.as_ref(),
                    &mut sec.row_a_text,
                    &mut sec.row_a_empty,
                );
                sync_detail_row(
                    window,
                    sec.row_b,
                    &usdc_lbl,
                    &mut sec.row_b_label,
                    vb.usdc_label.as_ref(),
                    &mut sec.row_b_text,
                    &mut sec.row_b_empty,
                );
            } else if sec.visible {
                let _ = window.set_layout_style(sec.root, section_layout(false));
                sec.visible = false;
                sec.venue_id = None;
            }
        }
        active_count
    }

    fn sync_perp_sections(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        perp: &PerpTileData,
        lang: &LanguageState,
    ) -> usize {
        let p = theme.palette;
        let active_count = perp.venues.len().min(MAX_CARD_VENUES);
        self.active_section_count = active_count;
        let vol_oi_lbl = lang.text("widget.market_heatmap.card_vol_oi");
        let funding_lbl = lang.text("widget.market_heatmap.card_funding");

        for (idx, sec) in self.sections.iter_mut().enumerate() {
            if idx < active_count {
                let vb = &perp.venues[idx];
                if !sec.visible {
                    let _ = window.set_layout_style(sec.root, section_layout(true));
                    sec.visible = true;
                }
                if sec.venue_id != Some(vb.venue) {
                    Icon::new(venue_brand_icon(vb.venue))
                        .icon_size(IconSize::Xs)
                        .color(p.text_secondary)
                        .update_node(window, sec.venue_icon, p.text_secondary);
                    window.set_text_paint_only(sec.venue_name, venue_display_name(vb.venue, lang));
                    sec.venue_id = Some(vb.venue);
                }
                sync_detail_row(
                    window,
                    sec.row_a,
                    &vol_oi_lbl,
                    &mut sec.row_a_label,
                    vb.vol_oi_label.as_ref(),
                    &mut sec.row_a_text,
                    &mut sec.row_a_empty,
                );
                sync_detail_row(
                    window,
                    sec.row_b,
                    &funding_lbl,
                    &mut sec.row_b_label,
                    vb.funding_label.as_ref(),
                    &mut sec.row_b_text,
                    &mut sec.row_b_empty,
                );
            } else if sec.visible {
                let _ = window.set_layout_style(sec.root, section_layout(false));
                sec.visible = false;
                sec.venue_id = None;
            }
        }
        active_count
    }

    fn hide_all_sections(&mut self, window: &mut Window) {
        self.active_section_count = 0;
        for sec in &mut self.sections {
            if sec.visible {
                let _ = window.set_layout_style(sec.root, section_layout(false));
                sec.visible = false;
                sec.venue_id = None;
            }
        }
    }

    fn show_spot(
        &mut self,
        ctx: &mut UiContext<'_>,
        spot: &SpotTileData,
        pointer_world: LogicalPoint,
        lang: &LanguageState,
    ) {
        let theme = &ctx.theme;
        self.sync_header(
            ctx.window,
            theme,
            &spot.base,
            &spot.change_label,
            delta_tone(spot.change_24h_pct),
            None,
        );
        let rows = [
            (
                lang.text("widget.market_heatmap.card_volume_24h"),
                spot.notional_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_last_price"),
                spot.last_price_label.clone(),
                ValueTone::Primary,
            ),
        ];
        self.sync_summary_rows(ctx.window, theme, &rows);
        let sec_count = self.sync_spot_sections(ctx.window, theme, spot, lang);
        let exact_size = self.exact_size_for(theme, false, rows.len(), sec_count);
        self.handle
            .show_at_point(ctx.window, pointer_world, Some(exact_size), theme);
    }

    fn show_perp(
        &mut self,
        ctx: &mut UiContext<'_>,
        perp: &PerpTileData,
        pointer_world: LogicalPoint,
        lang: &LanguageState,
    ) {
        let theme = &ctx.theme;
        self.sync_header(
            ctx.window,
            theme,
            &perp.base,
            &perp.change_label,
            delta_tone(perp.change_24h_pct),
            None,
        );
        let rows = [
            (
                lang.text("widget.market_heatmap.card_volume_24h"),
                perp.volume_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_open_interest"),
                perp.oi_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_funding_apr"),
                perp.funding_apr_label.clone(),
                funding_tone(perp.funding_apr_pct),
            ),
            (
                lang.text("widget.market_heatmap.card_mark_price"),
                perp.mark_price_label.clone(),
                ValueTone::Primary,
            ),
        ];
        self.sync_summary_rows(ctx.window, theme, &rows);
        let sec_count = self.sync_perp_sections(ctx.window, theme, perp, lang);
        let exact_size = self.exact_size_for(theme, false, rows.len(), sec_count);
        self.handle
            .show_at_point(ctx.window, pointer_world, Some(exact_size), theme);
    }

    fn show_equity(
        &mut self,
        ctx: &mut UiContext<'_>,
        eq: &EquityTileData,
        pointer_world: LogicalPoint,
        lang: &LanguageState,
    ) {
        let theme = &ctx.theme;
        let group_name = lang.text(eq.group.i18n_key());
        let subtitle = format_smolstr!("{} · {}", eq.company_name, group_name);
        self.sync_header(
            ctx.window,
            theme,
            &eq.symbol,
            &eq.change_1d_label,
            delta_tone(eq.change_1d_pct),
            Some(&subtitle),
        );
        let rows = [
            (
                lang.text("widget.market_heatmap.card_last_price"),
                eq.last_price_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_extended"),
                eq.extended_label.clone(),
                delta_tone(eq.extended_pct),
            ),
            (
                lang.text("widget.market_heatmap.card_turnover"),
                eq.turnover_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_market_cap"),
                eq.market_cap_label.clone(),
                ValueTone::Primary,
            ),
            (
                lang.text("widget.market_heatmap.card_rvol"),
                eq.rvol_label.clone(),
                ValueTone::Primary,
            ),
        ];
        self.sync_summary_rows(ctx.window, theme, &rows);
        self.hide_all_sections(ctx.window);
        let exact_size = self.exact_size_for(theme, true, rows.len(), 0);
        self.handle
            .show_at_point(ctx.window, pointer_world, Some(exact_size), theme);
    }

    pub fn show(
        &mut self,
        ctx: &mut UiContext<'_>,
        tile: &HeatmapTile,
        pointer_world: LogicalPoint,
        lang: &LanguageState,
    ) {
        match &tile.payload {
            TilePayload::Spot(spot) => self.show_spot(ctx, spot, pointer_world, lang),
            TilePayload::Perp(perp) => self.show_perp(ctx, perp, pointer_world, lang),
            TilePayload::Equity(eq) => self.show_equity(ctx, eq, pointer_world, lang),
        }
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
    }

    pub fn apply_theme_or_locale(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
    ) {
        if !window.is_alive(self.handle.root()) {
            return;
        }
        self.handle.apply_theme(window, theme);
        let p = theme.palette;

        window.set_text_content_paint_only(
            self.title_node,
            TextContent::styled(
                self.last_title.clone(),
                card_text_style(
                    theme,
                    TextRole::PanelTitle,
                    p.text_primary,
                    TextAlign::Start,
                ),
            ),
        );
        window.set_text_content_paint_only(
            self.badge_node,
            TextContent::styled(
                self.last_badge.clone(),
                card_text_style(
                    theme,
                    TextRole::Numeric,
                    self.last_badge_tone.color(theme),
                    TextAlign::End,
                ),
            ),
        );
        let mut sub_ts = card_text_style(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        sub_ts.overflow = TextOverflow::Ellipsis;
        window.set_text_content_paint_only(
            self.subtitle_node,
            TextContent::styled(self.last_subtitle.clone(), sub_ts),
        );

        let label_ts = card_text_style(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let val_ts = card_text_style(theme, TextRole::Numeric, p.text_primary, TextAlign::End);
        let compact_val_ts = card_text_style(
            theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::End,
        );
        let name_ts = card_text_style(
            theme,
            TextRole::CompactLabel,
            p.text_secondary,
            TextAlign::Start,
        );

        for row in &mut self.summary_rows {
            window.set_text_content_paint_only(
                row.label_node,
                TextContent::styled(row.last_label.clone(), label_ts.clone()),
            );
            let mut rv_ts = val_ts.clone();
            rv_ts.color = row.last_tone.color(theme);
            window.set_text_content_paint_only(
                row.value_node,
                TextContent::styled(row.last_value.clone(), rv_ts),
            );
        }

        for sec in &mut self.sections {
            let _ =
                window.set_visual_style(sec.sep, VisualStyle::default().with_background(p.divider));
            let icon = sec
                .venue_id
                .map_or(IconName::BrandBinance, venue_brand_icon);
            Icon::new(icon)
                .icon_size(IconSize::Xs)
                .color(p.text_secondary)
                .update_node(window, sec.venue_icon, p.text_secondary);
            let venue_text = sec
                .venue_id
                .map_or_else(|| SmolStr::new_static(""), |v| venue_display_name(v, lang));
            window.set_text_content_paint_only(
                sec.venue_name,
                TextContent::styled(venue_text, name_ts.clone()),
            );
            window.set_text_content_paint_only(
                sec.row_a.label_node,
                TextContent::styled(sec.row_a_label.clone(), label_ts.clone()),
            );
            window.set_text_content_paint_only(
                sec.row_b.label_node,
                TextContent::styled(sec.row_b_label.clone(), label_ts.clone()),
            );
            window.set_text_content_paint_only(
                sec.row_a.value_node,
                TextContent::styled(
                    sec.row_a_text
                        .clone()
                        .unwrap_or_else(|| SmolStr::new_static("")),
                    compact_val_ts.clone(),
                ),
            );
            window.set_text_content_paint_only(
                sec.row_b.value_node,
                TextContent::styled(
                    sec.row_b_text
                        .clone()
                        .unwrap_or_else(|| SmolStr::new_static("")),
                    compact_val_ts.clone(),
                ),
            );
            Icon::new(IconName::Empty)
                .icon_size(IconSize::Xs)
                .color(p.text_dim)
                .update_node(window, sec.row_a.empty_icon_node, p.text_dim);
            Icon::new(IconName::Empty)
                .icon_size(IconSize::Xs)
                .color(p.text_dim)
                .update_node(window, sec.row_b.empty_icon_node, p.text_dim);
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
    }
}
