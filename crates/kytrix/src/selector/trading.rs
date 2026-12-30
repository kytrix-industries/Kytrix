use std::{
    cell::{Cell, RefCell},
    ops::Index,
    rc::Rc,
    sync::Arc,
};

use ahash::{AHashMap, AHashSet};
use config::schema::NetworkSettings;
use i18n::{locale::Locale, translate::Translate};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{
        CatalogSnapshot, InstrumentKind, InstrumentSelection, ListingInfo, ListingStatus,
    },
    ports::VenueDirectory,
    venue::{ScopeDescriptor, VenueId, VenueRoute, venue_descriptor},
};
use nucleo::{
    Config as MatcherConfig, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    context::UiContext,
    controls::{
        button::{Button, ButtonHandle, ButtonTone},
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::{Icon, IconName},
        input::{SearchInput, SearchInputHandle},
        overlay::{ModalHandle, ModalPreset, ModalShell},
        surface::{EmptyState, Separator, StatusBeacon},
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            ListOverlayState, RowBindMeta, RowClickKind, RowExtent, RowSlot, RowSlotHost,
            VirtualList, VirtualListConfig, VirtualListHandle,
        },
    },
    event::KeyCode,
    interaction::{EventPhase, PopupId, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalSize, clamp_f32, px},
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::{TextContent, TextOverflow, TextWrap},
    theme::{ControlSize, IconSize, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    pane::chrome::venue_brand_icon,
    services::{InstrumentPickedCallback, InstrumentPickerRequest},
};

use crate::{
    app::services::venue_display_name,
    selector::venue_connect::{
        SelectorShellRequest, mount_venue_connect_panel, venue_status_beacon,
    },
};

const MODAL_WIDTH: f32 = 760.0;
const MODAL_HEIGHT: f32 = 520.0;
const LEFT_PANE_WIDTH: f32 = 188.0;
const ROW_HEIGHT: f32 = 26.0;
const VISIBLE_ROWS: usize = 14;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActiveTarget {
    Scope(VenueRoute),
    UnloadedVenue(VenueId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum LeftItem {
    VenueHeader(VenueId),
    Scope(ScopeDescriptor),
    UnloadedVenue(VenueId),
}

impl LeftItem {
    fn key(&self) -> LeftItemKey {
        match self {
            Self::VenueHeader(v) => LeftItemKey::VenueHeader(*v),
            Self::Scope(s) => LeftItemKey::Scope(s.route.clone()),
            Self::UnloadedVenue(v) => LeftItemKey::UnloadedVenue(*v),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum LeftItemKey {
    VenueHeader(VenueId),
    Scope(VenueRoute),
    UnloadedVenue(VenueId),
}

#[derive(Clone, Debug)]
enum TradingAction {
    SelectScope(VenueRoute),
    SelectUnloadedVenue(VenueId),
    QueryChanged(SmolStr),
    SelectIndex(usize),
    ConfirmIndex(usize),
    MoveSelection(isize),
    ScopeScrolled,
    ListScrolled,
    ScopeViewportResized,
    ListViewportResized,
    ShellRequest(SelectorShellRequest),
    Confirm,
    Cancel,
}

struct RouteIndex {
    catalog_gen: u64,
    by_route: AHashMap<VenueRoute, Vec<usize>>,
    has_any_by_route: AHashSet<VenueRoute>,
}

impl RouteIndex {
    fn build(catalog: &CatalogSnapshot, capability: InstrumentCapabilitySpec) -> Self {
        let listings = catalog.listings();
        let mut by_route: AHashMap<VenueRoute, Vec<usize>> = AHashMap::new();
        let mut has_any_by_route: AHashSet<VenueRoute> = AHashSet::new();
        for (idx, listing) in listings.iter().enumerate() {
            if !has_any_by_route.contains(&listing.key.route) {
                has_any_by_route.insert(listing.key.route.clone());
            }
            if listing.status == ListingStatus::Trading
                && listing
                    .capabilities
                    .contains(capability.required_capability)
                && capability.kind_filter.matches(listing.kind())
            {
                if let Some(bucket) = by_route.get_mut(&listing.key.route) {
                    bucket.push(idx);
                } else {
                    by_route.insert(listing.key.route.clone(), vec![idx]);
                }
            }
        }
        for bucket in by_route.values_mut() {
            bucket.sort_by(|&a, &b| {
                listings[a]
                    .key
                    .symbol
                    .cmp(&listings[b].key.symbol)
                    .then_with(|| listings[a].key.route.cmp(&listings[b].key.route))
            });
        }
        Self {
            catalog_gen: catalog.generation(),
            by_route,
            has_any_by_route,
        }
    }

    fn tradable_indices(&self, route: &VenueRoute) -> &[usize] {
        self.by_route.get(route).map_or(&[], Vec::as_slice)
    }

    fn tradable_count(&self, route: &VenueRoute) -> usize {
        self.by_route.get(route).map_or(0, Vec::len)
    }

    fn has_any_in_route(&self, route: &VenueRoute) -> bool {
        self.has_any_by_route.contains(route)
    }
}

pub struct FilteredListings<'a> {
    listings: &'a [ListingInfo],
    indices: &'a [usize],
}

impl<'a> FilteredListings<'a> {
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&'a ListingInfo> {
        self.indices
            .get(index)
            .and_then(|&idx| self.listings.get(idx))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a ListingInfo> + '_ {
        self.indices.iter().map(|&idx| &self.listings[idx])
    }
}

impl Index<usize> for FilteredListings<'_> {
    type Output = ListingInfo;

    fn index(&self, index: usize) -> &Self::Output {
        &self.listings[self.indices[index]]
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ScopeRowMode {
    VenueHeader,
    Scope,
    UnloadedVenue,
}

struct ScopeBindCtx<'a> {
    active_target: Option<&'a ActiveTarget>,
    venue_snapshot: &'a [(VenueLoadState, bool); VenueId::ALL.len()],
    route_index: &'a RouteIndex,
    tr: &'a Translate,
}

struct ScopeListRowSlot {
    row_node: NodeId,
    inner: NodeId,
    brand_icon: NodeId,
    label_text: RetainedTextHandle,
    lock_icon: NodeId,
    beacon: NodeId,
    count_text: RetainedTextHandle,
    last_mode: Option<ScopeRowMode>,
    last_venue: Option<VenueId>,
    last_active: Option<bool>,
    last_show_lock: Option<bool>,
    last_beacon: Option<(Color, bool)>,
    last_label_fg: Option<Color>,
}

impl RowSlot for ScopeListRowSlot {
    type Item<'a> = &'a LeftItem;
    type Context<'a> = ScopeBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row_node = host.row_node;
        ctx.set_visual_style(
            row_node,
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );

        let inner = ctx.mount_box(
            row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let brand_icon = Icon::new(IconName::BrandBinance)
            .icon_size(IconSize::Xs)
            .color(p.text_secondary)
            .mount(ctx, inner);
        ctx.window.set_pointer_transparent(brand_icon, true);
        ctx.set_layout_style(brand_icon, LayoutStyle::default().display_none());

        let label_text =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Body, p.text_primary)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)))
                .mount(ctx, inner, "");

        let lock_icon = Icon::new(IconName::Lock)
            .icon_size(IconSize::Xs)
            .color(p.warning)
            .mount(ctx, inner);
        ctx.window.set_pointer_transparent(lock_icon, true);
        ctx.set_layout_style(lock_icon, LayoutStyle::default().display_none());

        let beacon = StatusBeacon::new(p.text_muted)
            .diameter(px(8.0))
            .radius(2.5)
            .glow_scale(0.0)
            .mount(ctx, inner);
        ctx.window.set_pointer_transparent(beacon, true);
        ctx.set_layout_style(beacon, LayoutStyle::default().display_none());

        let count_text = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::NumericCompact,
            p.text_muted,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Clip)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().display_none())
        .mount(ctx, inner, "");

        Self {
            row_node,
            inner,
            brand_icon,
            label_text,
            lock_icon,
            beacon,
            count_text,
            last_mode: None,
            last_venue: None,
            last_active: None,
            last_show_lock: None,
            last_beacon: None,
            last_label_fg: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let theme = Arc::clone(&ctx.theme);
        let p = theme.palette;
        let sp = theme.spacing;

        match item {
            LeftItem::VenueHeader(venue) => {
                let mode = ScopeRowMode::VenueHeader;
                let mode_changed = self.last_mode != Some(mode);
                if mode_changed {
                    self.last_mode = Some(mode);
                    self.last_active = Some(false);
                    self.last_show_lock = Some(false);
                    ctx.set_cursor(self.row_node, Cursor::Default);
                    ctx.set_visual_style(
                        self.row_node,
                        VisualStyle::default().with_radius(theme.radius.base),
                    );
                    ctx.window
                        .set_state_style(self.row_node, NodeStateStyle::default());
                    ctx.set_a11y_selected(self.row_node, None);
                    ctx.set_layout_style(self.inner, scope_inner_layout(sp, false));
                    ctx.set_layout_style(
                        self.brand_icon,
                        LayoutStyle::default()
                            .size(IconSize::Xs.px(), IconSize::Xs.px())
                            .flex_shrink(0.0),
                    );
                    ctx.set_layout_style(self.lock_icon, LayoutStyle::default().display_none());
                    ctx.set_layout_style(
                        self.beacon,
                        LayoutStyle::default()
                            .size(px(8.0), px(8.0))
                            .flex_shrink(0.0),
                    );
                    ctx.set_layout_style(
                        self.count_text.node(),
                        LayoutStyle::default().display_none(),
                    );
                }

                let venue_changed = self.last_venue != Some(*venue);
                if mode_changed || venue_changed {
                    self.last_venue = Some(*venue);
                    Icon::new(venue_brand_icon(*venue))
                        .icon_size(IconSize::Xs)
                        .color(p.text_secondary)
                        .update_node(ctx.window, self.brand_icon, p.text_secondary);
                }

                let label = venue_display_name(*venue, user.tr);
                let mut st = theme.text_style(TextRole::ControlLabel, p.text_secondary);
                st.wrap = TextWrap::NoWrap;
                st.overflow = TextOverflow::Ellipsis;
                st.max_lines = Some(1);
                if mode_changed || self.last_label_fg != Some(p.text_secondary) {
                    self.last_label_fg = Some(p.text_secondary);
                    self.label_text
                        .set_text_content(ctx.window, TextContent::styled(label.clone(), st));
                } else {
                    self.label_text.set_text(ctx.window, label.as_str());
                }
                ctx.window
                    .set_a11y(self.row_node, accesskit::Role::Heading, label, None);

                let (state, needs_creds) = &user.venue_snapshot[*venue as usize];
                let (dot_color, glow) = venue_status_beacon(state, *needs_creds, &theme);
                if self.last_beacon != Some((dot_color, glow)) {
                    self.last_beacon = Some((dot_color, glow));
                    StatusBeacon::new(dot_color)
                        .diameter(px(8.0))
                        .radius(2.5)
                        .glow_scale(if glow { 0.65 } else { 0.0 })
                        .update_node(ctx.window, &theme, self.beacon);
                }
            }
            LeftItem::Scope(scope) => {
                let mode = ScopeRowMode::Scope;
                let mode_changed = self.last_mode != Some(mode);
                let is_active = matches!(
                    user.active_target,
                    Some(ActiveTarget::Scope(cur)) if cur == &scope.route
                );
                let active_changed = self.last_active != Some(is_active);

                if mode_changed {
                    self.last_mode = Some(mode);
                    self.last_venue = None;
                    self.last_show_lock = Some(false);
                    ctx.set_cursor(self.row_node, Cursor::Pointer);
                    ctx.set_layout_style(self.inner, scope_inner_layout(sp, true));
                    ctx.set_layout_style(self.brand_icon, LayoutStyle::default().display_none());
                    ctx.set_layout_style(self.lock_icon, LayoutStyle::default().display_none());
                    ctx.set_layout_style(self.beacon, LayoutStyle::default().display_none());
                    ctx.set_layout_style(
                        self.count_text.node(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                }

                if mode_changed || active_changed {
                    self.last_active = Some(is_active);
                    let bg = if is_active {
                        p.accent_soft
                    } else {
                        Color::TRANSPARENT
                    };
                    ctx.set_visual_style(
                        self.row_node,
                        VisualStyle::default()
                            .with_background(bg)
                            .with_radius(theme.radius.base),
                    );
                    ctx.window.set_state_style(
                        self.row_node,
                        interactive_row_state_style(&theme, is_active),
                    );
                    ctx.set_a11y_selected(self.row_node, Some(is_active));
                }

                let label = scope_display_label(&scope.route, user.tr);
                let fg = if is_active { p.accent } else { p.text_primary };
                if mode_changed || self.last_label_fg != Some(fg) {
                    self.last_label_fg = Some(fg);
                    let mut st = theme.text_style(TextRole::Body, fg);
                    st.wrap = TextWrap::NoWrap;
                    st.overflow = TextOverflow::Ellipsis;
                    st.max_lines = Some(1);
                    self.label_text
                        .set_text_content(ctx.window, TextContent::styled(label.clone(), st));
                } else {
                    self.label_text.set_text(ctx.window, label.as_str());
                }
                ctx.window
                    .set_a11y(self.row_node, accesskit::Role::Button, label, None);
                ctx.set_a11y_selected(self.row_node, Some(is_active));

                let count = user.route_index.tradable_count(&scope.route);
                let count_str = format_smolstr!("{count}");
                self.count_text.set_text(ctx.window, count_str.as_str());
            }
            LeftItem::UnloadedVenue(venue) => {
                let mode = ScopeRowMode::UnloadedVenue;
                let mode_changed = self.last_mode != Some(mode);
                let is_active = user.active_target == Some(&ActiveTarget::UnloadedVenue(*venue));
                let active_changed = self.last_active != Some(is_active);
                let (state, needs_creds) = &user.venue_snapshot[*venue as usize];
                let show_lock = !matches!(state, VenueLoadState::Loaded | VenueLoadState::Loading)
                    && (*needs_creds
                        || matches!(
                            state,
                            VenueLoadState::Failed(MarketError::CredentialsRequired(_))
                        ));

                if mode_changed {
                    self.last_mode = Some(mode);
                    ctx.set_cursor(self.row_node, Cursor::Pointer);
                    ctx.set_layout_style(self.inner, scope_inner_layout(sp, false));
                    ctx.set_layout_style(
                        self.brand_icon,
                        LayoutStyle::default()
                            .size(IconSize::Xs.px(), IconSize::Xs.px())
                            .flex_shrink(0.0),
                    );
                    ctx.set_layout_style(
                        self.beacon,
                        LayoutStyle::default()
                            .size(px(8.0), px(8.0))
                            .flex_shrink(0.0),
                    );
                    ctx.set_layout_style(
                        self.count_text.node(),
                        LayoutStyle::default().display_none(),
                    );
                }

                if mode_changed || active_changed {
                    self.last_active = Some(is_active);
                    let bg = if is_active {
                        p.accent_soft
                    } else {
                        Color::TRANSPARENT
                    };
                    ctx.set_visual_style(
                        self.row_node,
                        VisualStyle::default()
                            .with_background(bg)
                            .with_radius(theme.radius.base),
                    );
                    ctx.window.set_state_style(
                        self.row_node,
                        interactive_row_state_style(&theme, is_active),
                    );
                    ctx.set_a11y_selected(self.row_node, Some(is_active));
                }

                let venue_changed = self.last_venue != Some(*venue);
                if mode_changed || venue_changed || active_changed {
                    self.last_venue = Some(*venue);
                    let icon_fg = if is_active {
                        p.accent
                    } else {
                        p.text_secondary
                    };
                    Icon::new(venue_brand_icon(*venue))
                        .icon_size(IconSize::Xs)
                        .color(icon_fg)
                        .update_node(ctx.window, self.brand_icon, icon_fg);
                }

                if mode_changed || self.last_show_lock != Some(show_lock) {
                    self.last_show_lock = Some(show_lock);
                    ctx.set_layout_style(
                        self.lock_icon,
                        if show_lock {
                            LayoutStyle::default()
                                .size(IconSize::Xs.px(), IconSize::Xs.px())
                                .flex_shrink(0.0)
                        } else {
                            LayoutStyle::default().display_none()
                        },
                    );
                }

                let label = venue_display_name(*venue, user.tr);
                let fg = if is_active { p.accent } else { p.text_primary };
                if mode_changed || self.last_label_fg != Some(fg) {
                    self.last_label_fg = Some(fg);
                    let mut st = theme.text_style(TextRole::Body, fg);
                    st.wrap = TextWrap::NoWrap;
                    st.overflow = TextOverflow::Ellipsis;
                    st.max_lines = Some(1);
                    self.label_text
                        .set_text_content(ctx.window, TextContent::styled(label.clone(), st));
                } else {
                    self.label_text.set_text(ctx.window, label.as_str());
                }
                ctx.window
                    .set_a11y(self.row_node, accesskit::Role::Button, label, None);
                ctx.set_a11y_selected(self.row_node, Some(is_active));

                let (dot_color, glow) = venue_status_beacon(state, *needs_creds, &theme);
                if self.last_beacon != Some((dot_color, glow)) {
                    self.last_beacon = Some((dot_color, glow));
                    StatusBeacon::new(dot_color)
                        .diameter(px(8.0))
                        .radius(2.5)
                        .glow_scale(if glow { 0.65 } else { 0.0 })
                        .update_node(ctx.window, &theme, self.beacon);
                }
            }
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.last_mode = None;
        self.last_active = None;
        self.last_beacon = None;
        self.last_label_fg = None;
        self.label_text.sync_theme(window, theme, p.text_primary);
        self.count_text.sync_theme(window, theme, p.text_muted);
        Icon::new(IconName::Lock)
            .icon_size(IconSize::Xs)
            .color(p.warning)
            .update_node(window, self.lock_icon, p.warning);
    }
}

struct ListingBindCtx {
    selected_index: Option<usize>,
}

struct ListingRowSlot {
    row_node: NodeId,
    symbol_text: RetainedTextHandle,
    desc_text: RetainedTextHandle,
    kind_badge: BadgeHandle,
    selected: Option<bool>,
    has_desc: bool,
    last_kind: Option<InstrumentKind>,
}

impl RowSlot for ListingRowSlot {
    type Item<'a> = &'a ListingInfo;
    type Context<'a> = ListingBindCtx;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let row_node = host.row_node;
        ctx.set_cursor(row_node, Cursor::Pointer);
        ctx.set_visual_style(
            row_node,
            VisualStyle::default().with_radius(ctx.theme.radius.base),
        );
        ctx.window
            .set_state_style(row_node, interactive_row_state_style(&ctx.theme, false));

        let inner = ctx.mount_box(
            row_node,
            LayoutStyle::default()
                .row()
                .fill()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .justify_between()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(inner, true);

        let left = ctx.mount_box(
            inner,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .min_width(px(0.0))
                .align_center()
                .gap(sp.sm, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(left, true);

        let symbol_text = RetainedText::new(
            RetainedTextMode::IntrinsicTabularSans,
            TextRole::ControlLabel,
            p.text_primary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(symbol_text_layout(false))
        .mount(ctx, left, "");

        let desc_text = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Ellipsis)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(desc_text_layout(false))
            .mount(ctx, left, "");

        let right = ctx.mount_box(
            inner,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(right, true);

        let kind_badge = Badge::new(instrument_kind_label(InstrumentKind::Spot))
            .tone(BadgeTone::Neutral)
            .mount(ctx, right);
        ctx.window.set_pointer_transparent(kind_badge.root(), true);

        Self {
            row_node,
            symbol_text,
            desc_text,
            kind_badge,
            selected: None,
            has_desc: false,
            last_kind: None,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        meta: &RowBindMeta,
        listing: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        let theme = Arc::clone(&ctx.theme);
        let p = theme.palette;
        let is_selected = user.selected_index == Some(meta.row_index);
        let sel_changed = self.selected != Some(is_selected);

        if sel_changed {
            self.selected = Some(is_selected);
            let bg = if is_selected {
                p.accent_soft
            } else {
                Color::TRANSPARENT
            };
            ctx.set_visual_style(
                self.row_node,
                VisualStyle::default()
                    .with_background(bg)
                    .with_radius(theme.radius.base),
            );
            ctx.window.set_state_style(
                self.row_node,
                interactive_row_state_style(&theme, is_selected),
            );
            ctx.set_a11y_selected(self.row_node, Some(is_selected));
            self.symbol_text.set_color(
                ctx.window,
                if is_selected {
                    p.accent
                } else {
                    p.text_primary
                },
            );
        }

        self.symbol_text
            .set_text(ctx.window, listing.key.symbol.as_str());

        let has_desc = listing.description.is_some();
        if self.has_desc != has_desc {
            self.has_desc = has_desc;
            ctx.set_layout_style(self.symbol_text.node(), symbol_text_layout(has_desc));
            ctx.set_layout_style(self.desc_text.node(), desc_text_layout(has_desc));
        }
        if let Some(desc) = &listing.description {
            self.desc_text.set_text(ctx.window, desc.as_str());
        } else if !self.desc_text.last_text().is_empty() {
            self.desc_text.set_text(ctx.window, "");
        }

        let kind = listing.kind();
        if self.last_kind != Some(kind) || sel_changed {
            self.last_kind = Some(kind);
            self.kind_badge.set_content(
                ctx.window,
                instrument_kind_label(kind),
                if is_selected {
                    BadgeTone::Accent
                } else {
                    BadgeTone::Neutral
                },
                &theme,
            );
        }
    }

    fn deactivate_slot(&mut self, _window: &mut Window) {}

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        let p = theme.palette;
        self.selected = None;
        self.last_kind = None;
        self.symbol_text.sync_theme(window, theme, p.text_primary);
        self.desc_text.sync_theme(window, theme, p.text_muted);
    }
}

struct TradingFooterHandles {
    summary_node: NodeId,
    confirm_btn: ButtonHandle,
    last_summary: SmolStr,
    last_confirm_disabled: bool,
}

struct MountedRightPane {
    search_slot: NodeId,
    search_input: SearchInputHandle,
    list_host: NodeId,
    listing_list: VirtualListHandle<usize, ListingRowSlot>,
    connect_host: NodeId,
}

type TradingActionQueue = Rc<RefCell<Vec<TradingAction>>>;

pub struct TradingSelector {
    request: InstrumentPickerRequest,
    catalog: Arc<CatalogSnapshot>,
    route_index: RouteIndex,
    venue_directory: Arc<dyn VenueDirectory>,
    network: NetworkSettings,
    translate: Translate,
    left_items: Vec<LeftItem>,
    left_keys: Vec<LeftItemKey>,
    offered_scopes: Vec<ScopeDescriptor>,
    active_target: Option<ActiveTarget>,
    query: SmolStr,
    matcher: Matcher,
    filtered: Vec<usize>,
    last_filter_route: Option<VenueRoute>,
    last_filter_catalog_gen: u64,
    last_filter_trimmed: SmolStr,
    scored_scratch: Vec<(u32, usize)>,
    utf32_scratch: Vec<char>,
    selected_index: Option<usize>,
    pending_reset_scroll: bool,
    pending_reveal_selected: bool,
    on_pick: Option<InstrumentPickedCallback>,
    closed: bool,
    left_dirty: bool,
    search_dirty: bool,
    list_dirty: bool,
    connect_dirty: bool,
    footer_dirty: bool,
    last_scope_active: bool,
    pending_focus_search: bool,
    mounted_modal: Option<ModalHandle>,
    left_pane: Option<NodeId>,
    scope_list: Option<VirtualListHandle<LeftItemKey, ScopeListRowSlot>>,
    search_slot: Option<NodeId>,
    search_input: Option<SearchInputHandle>,
    list_host: Option<NodeId>,
    listing_list: Option<VirtualListHandle<usize, ListingRowSlot>>,
    connect_host: Option<NodeId>,
    footer_handles: Option<TradingFooterHandles>,
    last_theme_config: Option<ThemeConfig>,
    last_locale: Option<Locale>,
    last_viewport: LogicalSize,
    last_venue_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
    has_mounted_once: bool,
    actions: TradingActionQueue,
    shell_requests: Vec<SelectorShellRequest>,
}

impl TradingSelector {
    pub fn new(
        request: InstrumentPickerRequest,
        catalog: Arc<CatalogSnapshot>,
        venue_directory: Arc<dyn VenueDirectory>,
        network: NetworkSettings,
        tr: Translate,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let last_venue_snapshot = snapshot_venue_states(venue_directory.as_ref());
        Self::new_with_states(
            request,
            catalog,
            venue_directory,
            last_venue_snapshot,
            network,
            tr,
            on_pick,
        )
    }

    pub fn new_with_states(
        request: InstrumentPickerRequest,
        catalog: Arc<CatalogSnapshot>,
        venue_directory: Arc<dyn VenueDirectory>,
        venue_states: [(VenueLoadState, bool); VenueId::ALL.len()],
        network: NetworkSettings,
        tr: Translate,
        on_pick: InstrumentPickedCallback,
    ) -> Self {
        let route_index = RouteIndex::build(&catalog, request.capability);
        let (left_items, offered_scopes) =
            compute_left_items(&catalog, &route_index, &venue_states, request.capability);
        let left_keys = left_items.iter().map(LeftItem::key).collect();
        let active_target = resolve_initial_target(&request, &offered_scopes, &left_items);
        let is_scope_active = matches!(active_target, Some(ActiveTarget::Scope(_)));

        let mut selector = Self {
            request,
            catalog,
            route_index,
            venue_directory,
            network,
            translate: tr,
            left_items,
            left_keys,
            offered_scopes,
            active_target,
            query: SmolStr::new_static(""),
            matcher: Matcher::new(MatcherConfig::DEFAULT),
            filtered: Vec::new(),
            last_filter_route: None,
            last_filter_catalog_gen: 0,
            last_filter_trimmed: SmolStr::new_static(""),
            scored_scratch: Vec::new(),
            utf32_scratch: Vec::with_capacity(64),
            selected_index: None,
            pending_reset_scroll: true,
            pending_reveal_selected: true,
            on_pick: Some(on_pick),
            closed: false,
            left_dirty: true,
            search_dirty: true,
            list_dirty: true,
            connect_dirty: true,
            footer_dirty: true,
            last_scope_active: is_scope_active,
            pending_focus_search: false,
            mounted_modal: None,
            left_pane: None,
            scope_list: None,
            search_slot: None,
            search_input: None,
            list_host: None,
            listing_list: None,
            connect_host: None,
            footer_handles: None,
            last_theme_config: None,
            last_locale: None,
            last_viewport: LogicalSize::ZERO,
            last_venue_snapshot: venue_states,
            has_mounted_once: false,
            actions: Rc::new(RefCell::new(Vec::with_capacity(8))),
            shell_requests: Vec::new(),
        };
        selector.recompute_filtered(true);
        selector
    }

    pub fn set_query(&mut self, q: SmolStr) {
        if self.query == q {
            return;
        }
        self.query = q;
        self.pending_reset_scroll = true;
        self.recompute_filtered(false);
        self.search_dirty = true;
        self.list_dirty = true;
        self.footer_dirty = true;
    }

    pub fn select_scope(&mut self, route: VenueRoute) {
        if matches!(&self.active_target, Some(ActiveTarget::Scope(cur)) if cur == &route) {
            return;
        }
        if !self.offered_scopes.iter().any(|scope| scope.route == route) {
            return;
        }
        let was_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        self.active_target = Some(ActiveTarget::Scope(route));
        self.pending_reset_scroll = true;
        let preserve_current = self.query.trim().is_empty();
        self.recompute_filtered(preserve_current);
        self.left_dirty = true;
        self.search_dirty = !was_scope_active;
        self.list_dirty = true;
        if !was_scope_active {
            self.connect_dirty = true;
        }
        self.footer_dirty = true;
    }

    pub fn select_unloaded_venue(&mut self, venue: VenueId) {
        if self.active_target.as_ref() == Some(&ActiveTarget::UnloadedVenue(venue)) {
            return;
        }
        if !self
            .left_items
            .iter()
            .any(|item| matches!(item, LeftItem::UnloadedVenue(v) if *v == venue))
        {
            return;
        }
        self.active_target = Some(ActiveTarget::UnloadedVenue(venue));
        self.pending_focus_search = false;
        self.pending_reset_scroll = true;
        self.filtered.clear();
        self.last_filter_route = None;
        self.last_filter_trimmed = SmolStr::new_static("");
        self.selected_index = None;
        self.left_dirty = true;
        self.search_dirty = true;
        self.list_dirty = true;
        self.connect_dirty = true;
        self.footer_dirty = true;
    }

    pub fn move_selection(&mut self, delta: isize) {
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            self.selected_index = None;
            return;
        }
        if self.filtered.is_empty() {
            self.selected_index = None;
            return;
        }
        let max_idx = self.filtered.len() - 1;
        let next = match self.selected_index {
            Some(cur) => {
                if delta >= 0 {
                    cur.saturating_add(delta as usize).min(max_idx)
                } else {
                    cur.saturating_sub(delta.unsigned_abs())
                }
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    max_idx
                }
            }
        };
        if self.selected_index != Some(next) {
            self.selected_index = Some(next);
            self.pending_reveal_selected = true;
            self.list_dirty = true;
            self.footer_dirty = true;
        }
    }

    pub fn filtered_listings(&self) -> FilteredListings<'_> {
        FilteredListings {
            listings: self.catalog.listings(),
            indices: &self.filtered,
        }
    }

    pub fn selected_listing(&self) -> Option<&ListingInfo> {
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            return None;
        }
        let &cat_idx = self.selected_index.and_then(|idx| self.filtered.get(idx))?;
        self.catalog.listings().get(cat_idx)
    }

    pub fn confirm(&mut self) -> Option<InstrumentSelection> {
        if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
            return None;
        }
        let listing = self.selected_listing()?;
        let selection = InstrumentSelection::new(listing.key.clone());
        self.closed = true;
        self.list_dirty = true;
        if let Some(callback) = self.on_pick.take() {
            callback(selection.clone());
        }
        Some(selection)
    }

    pub fn cancel(&mut self) {
        self.on_pick.take();
        self.closed = true;
        self.list_dirty = true;
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn is_dirty(&self) -> bool {
        self.left_dirty
            || self.search_dirty
            || self.list_dirty
            || self.connect_dirty
            || self.footer_dirty
            || (self.pending_focus_search
                && matches!(self.active_target, Some(ActiveTarget::Scope(_))))
    }

    pub fn query(&self) -> &SmolStr {
        &self.query
    }

    pub fn active_target(&self) -> Option<&ActiveTarget> {
        self.active_target.as_ref()
    }

    pub fn active_scope(&self) -> Option<&VenueRoute> {
        match &self.active_target {
            Some(ActiveTarget::Scope(route)) => Some(route),
            _ => None,
        }
    }

    pub fn offered_scopes(&self) -> &[ScopeDescriptor] {
        &self.offered_scopes
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    pub fn selection_summary(&self) -> SmolStr {
        match &self.active_target {
            Some(ActiveTarget::UnloadedVenue(venue)) => {
                let name = venue_display_name(*venue, &self.translate);
                self.translate
                    .format("shell.selector.disconnected_hint", &[("venue", &name)])
            }
            Some(ActiveTarget::Scope(_)) => {
                if let Some(listing) = self.selected_listing() {
                    let venue_name = venue_display_name(listing.key.route.venue, &self.translate);
                    let scope_name = scope_display_label(&listing.key.route, &self.translate);
                    format_smolstr!("{} · {venue_name} / {scope_name}", listing.key.symbol)
                } else {
                    self.translate.text("shell.selector.no_instruments")
                }
            }
            None => self.translate.text("shell.selector.all_disconnected_title"),
        }
    }

    pub fn mounted_node(&self) -> Option<NodeId> {
        self.mounted_modal.as_ref().map(ModalHandle::scrim)
    }

    pub fn mounted_modal(&self) -> Option<NodeId> {
        self.mounted_modal.as_ref().map(ModalHandle::panel)
    }

    pub fn mounted_overlay(&self) -> Option<PopupId> {
        self.mounted_modal.as_ref().map(ModalHandle::id)
    }

    pub fn scroll_offset(&self) -> usize {
        self.listing_list.as_ref().map_or(0, |vl| {
            let h = vl.effective_row_height().max(1.0);
            (vl.scroll_y() / h).round().max(0.0) as usize
        })
    }

    pub fn scope_scroll_offset(&self) -> usize {
        self.scope_list.as_ref().map_or(0, |vl| {
            let h = vl.effective_row_height().max(1.0);
            (vl.scroll_y() / h).round().max(0.0) as usize
        })
    }

    pub fn is_scope_scrollbar_visible(&self) -> bool {
        self.scope_list
            .as_ref()
            .is_some_and(VirtualListHandle::is_scrollbar_visible)
    }

    pub fn is_list_scrollbar_visible(&self) -> bool {
        self.listing_list
            .as_ref()
            .is_some_and(VirtualListHandle::is_scrollbar_visible)
    }

    pub fn scope_vp(&self) -> Option<NodeId> {
        self.scope_list.as_ref().map(VirtualListHandle::root)
    }

    pub fn list_host(&self) -> Option<NodeId> {
        self.list_host
    }

    pub fn list_viewport(&self) -> Option<NodeId> {
        self.listing_list.as_ref().map(VirtualListHandle::root)
    }

    pub fn list_rows_layer(&self) -> Option<NodeId> {
        self.listing_list
            .as_ref()
            .map(VirtualListHandle::rows_layer)
    }

    pub fn drain_shell_requests(&mut self) -> Vec<SelectorShellRequest> {
        std::mem::take(&mut self.shell_requests)
    }

    pub fn set_network_settings(&mut self, network: NetworkSettings) {
        if self.network != network {
            self.network = network;
            if !matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
                self.connect_dirty = true;
            }
        }
    }

    pub fn sync_theme(&mut self, window: &mut Window, theme: &Arc<Theme>) {
        if let Some(list) = &mut self.scope_list {
            list.sync_theme(window, theme);
        }
        if let Some(list) = &mut self.listing_list {
            list.sync_theme(window, theme);
        }
    }

    pub fn update_catalog(&mut self, catalog: Arc<CatalogSnapshot>) {
        let network = self.network.clone();
        self.sync_venue_states(catalog, network);
    }

    pub fn sync_venue_states(&mut self, catalog: Arc<CatalogSnapshot>, network: NetworkSettings) {
        let next_snapshot = snapshot_venue_states(self.venue_directory.as_ref());
        self.sync_venue_states_with_snapshot(catalog, next_snapshot, network);
    }

    pub fn sync_venue_states_with_snapshot(
        &mut self,
        catalog: Arc<CatalogSnapshot>,
        next_snapshot: [(VenueLoadState, bool); VenueId::ALL.len()],
        network: NetworkSettings,
    ) {
        let catalog_changed = self.catalog.generation() != catalog.generation();
        let states_changed = next_snapshot != self.last_venue_snapshot;
        let network_changed = self.network != network;
        if !catalog_changed && !states_changed && !network_changed {
            return;
        }

        let previous_key = self.selected_listing().map(|l| l.key.clone());
        let previous_target = self.active_target.clone();
        self.catalog = catalog;
        if catalog_changed || self.route_index.catalog_gen != self.catalog.generation() {
            self.route_index = RouteIndex::build(&self.catalog, self.request.capability);
        }
        self.network = network;
        self.last_venue_snapshot = next_snapshot;

        let (next_items, next_scopes) = compute_left_items(
            &self.catalog,
            &self.route_index,
            &self.last_venue_snapshot,
            self.request.capability,
        );
        self.left_keys = next_items.iter().map(LeftItem::key).collect();
        self.left_items = next_items;
        self.offered_scopes = next_scopes;

        self.active_target = match previous_target {
            Some(ActiveTarget::Scope(route)) => {
                if self.offered_scopes.iter().any(|s| s.route == route) {
                    Some(ActiveTarget::Scope(route))
                } else if self
                    .left_items
                    .iter()
                    .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == route.venue))
                {
                    self.pending_focus_search = false;
                    Some(ActiveTarget::UnloadedVenue(route.venue))
                } else {
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items)
                }
            }
            Some(ActiveTarget::UnloadedVenue(venue)) => {
                if matches!(
                    self.last_venue_snapshot[venue as usize].0,
                    VenueLoadState::Loaded
                ) {
                    let preferred = self
                        .request
                        .current
                        .as_ref()
                        .map(|sel| &sel.listing.route)
                        .filter(|r| {
                            r.venue == venue && self.offered_scopes.iter().any(|s| &s.route == *r)
                        })
                        .cloned()
                        .or_else(|| {
                            self.offered_scopes
                                .iter()
                                .find(|s| s.route.venue == venue)
                                .map(|s| s.route.clone())
                        });
                    if let Some(scope_route) = preferred {
                        self.pending_focus_search = true;
                        Some(ActiveTarget::Scope(scope_route))
                    } else if self
                        .left_items
                        .iter()
                        .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == venue))
                    {
                        self.pending_focus_search = false;
                        Some(ActiveTarget::UnloadedVenue(venue))
                    } else {
                        resolve_initial_target(
                            &self.request,
                            &self.offered_scopes,
                            &self.left_items,
                        )
                    }
                } else if self
                    .left_items
                    .iter()
                    .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == venue))
                {
                    self.pending_focus_search = false;
                    Some(ActiveTarget::UnloadedVenue(venue))
                } else {
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items)
                }
            }
            None => {
                let next =
                    resolve_initial_target(&self.request, &self.offered_scopes, &self.left_items);
                if matches!(next, Some(ActiveTarget::Scope(_))) {
                    self.pending_focus_search = true;
                }
                next
            }
        };

        self.recompute_filtered(self.query.trim().is_empty());
        if let Some(key) = previous_key {
            let listings = self.catalog.listings();
            if let Some(pos) = self
                .filtered
                .iter()
                .position(|&idx| listings[idx].key == key)
            {
                self.selected_index = Some(pos);
                self.pending_reveal_selected = true;
            }
        }
        if catalog_changed || states_changed {
            self.left_dirty = true;
            self.search_dirty = true;
            self.list_dirty = true;
            self.footer_dirty = true;
        }
        self.connect_dirty = true;
    }

    pub fn handle_key(&mut self, code: KeyCode) -> bool {
        if self.closed {
            return false;
        }
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        match code {
            KeyCode::ArrowDown if is_scope_active => {
                self.move_selection(1);
                true
            }
            KeyCode::ArrowUp if is_scope_active => {
                self.move_selection(-1);
                true
            }
            KeyCode::PageDown if is_scope_active => {
                self.move_selection(self.effective_row_cap() as isize);
                true
            }
            KeyCode::PageUp if is_scope_active => {
                self.move_selection(-(self.effective_row_cap() as isize));
                true
            }
            KeyCode::Enter => {
                if is_scope_active {
                    let _ = self.confirm();
                }
                true
            }
            KeyCode::Escape => {
                self.cancel();
                true
            }
            _ => false,
        }
    }

    pub fn drain_ui_actions(&mut self) -> bool {
        let pending: Vec<TradingAction> = self.actions.borrow_mut().drain(..).collect();
        if pending.is_empty() {
            return false;
        }
        for action in pending {
            if self.closed {
                break;
            }
            match action {
                TradingAction::SelectScope(route) => {
                    self.select_scope(route);
                }
                TradingAction::SelectUnloadedVenue(venue) => {
                    self.select_unloaded_venue(venue);
                }
                TradingAction::QueryChanged(next) => {
                    self.set_query(next);
                }
                TradingAction::SelectIndex(idx) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_)))
                        && idx < self.filtered.len()
                        && self.selected_index != Some(idx)
                    {
                        self.selected_index = Some(idx);
                        self.pending_reveal_selected = true;
                        self.list_dirty = true;
                        self.footer_dirty = true;
                    }
                }
                TradingAction::ConfirmIndex(idx) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_)))
                        && idx < self.filtered.len()
                    {
                        self.selected_index = Some(idx);
                        let _ = self.confirm();
                    }
                }
                TradingAction::MoveSelection(delta) => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
                        self.move_selection(delta);
                    }
                }
                TradingAction::ScopeScrolled | TradingAction::ScopeViewportResized => {
                    self.left_dirty = true;
                }
                TradingAction::ListScrolled | TradingAction::ListViewportResized => {
                    self.list_dirty = true;
                }
                TradingAction::ShellRequest(req) => {
                    self.shell_requests.push(req);
                }
                TradingAction::Confirm => {
                    if matches!(self.active_target, Some(ActiveTarget::Scope(_))) {
                        let _ = self.confirm();
                    }
                }
                TradingAction::Cancel => {
                    self.cancel();
                }
            }
        }
        true
    }

    pub fn unmount(&mut self, window: &mut Window) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = window.close_overlay_immediately(handle.id());
        }
        self.left_pane = None;
        self.scope_list = None;
        self.search_slot = None;
        self.search_input = None;
        self.list_host = None;
        self.listing_list = None;
        self.connect_host = None;
        self.footer_handles = None;
    }

    pub fn unmount_animated(&mut self, window: &mut Window, _theme: &Theme) {
        if let Some(handle) = self.mounted_modal.take() {
            let _ = handle.dismiss(window);
        }
        self.left_pane = None;
        self.scope_list = None;
        self.search_slot = None;
        self.search_input = None;
        self.list_host = None;
        self.listing_list = None;
        self.connect_host = None;
        self.footer_handles = None;
    }

    pub fn rebuild(&mut self, window: &mut Window, theme: &Arc<Theme>, tr: &Translate) {
        self.translate = tr.clone();
        if self.closed {
            self.unmount(window);
            self.clear_dirty_flags();
            return;
        }

        let viewport = window.viewport();
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        let can_patch_in_place = self
            .mounted_modal
            .as_ref()
            .is_some_and(|handle| window.is_alive(handle.panel()))
            && self.left_pane.is_some_and(|node| window.is_alive(node))
            && self
                .scope_list
                .as_ref()
                .is_some_and(|list| window.is_alive(list.root()))
            && self.search_slot.is_some_and(|node| window.is_alive(node))
            && self.list_host.is_some_and(|node| window.is_alive(node))
            && self
                .listing_list
                .as_ref()
                .is_some_and(|list| window.is_alive(list.root()))
            && self.connect_host.is_some_and(|node| window.is_alive(node))
            && self.footer_handles.as_ref().is_some_and(|fh| {
                window.is_alive(fh.summary_node) && window.is_alive(fh.confirm_btn.root())
            })
            && self.last_theme_config == Some(theme.config)
            && self.last_locale == Some(tr.locale())
            && self.last_viewport == viewport;

        if can_patch_in_place {
            if !self.any_content_dirty() {
                if is_scope_active
                    && self.pending_focus_search
                    && let Some(search) = &self.search_input
                    && window.focus_node(search.text_node(), false)
                {
                    self.pending_focus_search = false;
                }
                return;
            }

            let scope_mode_changed = self.last_scope_active != is_scope_active;
            if self.search_dirty || scope_mode_changed {
                if scope_mode_changed && let Some(search_slot) = self.search_slot {
                    let _ =
                        window.set_layout_style(search_slot, search_slot_layout(is_scope_active));
                }
                if let Some(search) = &mut self.search_input {
                    search.set_disabled(window, !is_scope_active, theme);
                    if is_scope_active && search.value(window) != self.query.as_str() {
                        search.set_value(window, self.query.as_str(), false);
                    }
                    if is_scope_active && self.pending_focus_search {
                        if window.focus_node(search.text_node(), false) {
                            self.pending_focus_search = false;
                        }
                    } else if !is_scope_active
                        && window.focused_node() == Some(search.text_node())
                        && let Some(modal) = self.mounted_modal()
                    {
                        let _ = window.focus_node(modal, false);
                    }
                }
                self.search_dirty = false;
            }

            if self.left_dirty {
                let mut ctx = UiContext::new(window, Arc::clone(theme));
                self.sync_scope_list(&mut ctx, tr);
                self.left_dirty = false;
            }

            if let (Some(list_host), Some(connect_host)) = (self.list_host, self.connect_host) {
                if is_scope_active {
                    if scope_mode_changed {
                        let _ = window.set_layout_style(list_host, list_host_layout(true));
                        let _ = window.set_layout_style(connect_host, connect_host_layout(false));
                        window.clear_children(connect_host);
                    }
                    if self.list_dirty || scope_mode_changed {
                        let mut ctx = UiContext::new(window, Arc::clone(theme));
                        self.sync_listing_list(&mut ctx, tr);
                        self.list_dirty = false;
                    }
                    self.connect_dirty = false;
                } else {
                    if scope_mode_changed {
                        let _ = window.set_layout_style(list_host, list_host_layout(false));
                        let _ = window.set_layout_style(connect_host, connect_host_layout(true));
                        if let Some(list) = &mut self.listing_list {
                            list.clear_content(window);
                        }
                    }
                    if self.connect_dirty || scope_mode_changed {
                        window.clear_children(connect_host);
                        let mut ctx = UiContext::new(window, Arc::clone(theme));
                        self.mount_unloaded_connect(&mut ctx, connect_host, tr);
                        self.connect_dirty = false;
                    }
                    self.list_dirty = false;
                }
            }

            self.last_scope_active = is_scope_active;

            if self.footer_dirty {
                self.patch_footer(window, theme);
                self.footer_dirty = false;
            }
            return;
        }

        let was_search_focused = self
            .search_input
            .as_ref()
            .is_some_and(|s| window.focused_node() == Some(s.text_node()));
        let should_focus_search = is_scope_active
            && (!self.has_mounted_once || was_search_focused || self.pending_focus_search);
        self.pending_focus_search = false;
        self.unmount(window);

        let vw = viewport.width.value();
        let vh = viewport.height.value();
        let modal_w = if vw.is_finite() && vw > 0.0 {
            clamp_f32(vw - 24.0, MODAL_WIDTH, 960.0)
        } else {
            MODAL_WIDTH
        };
        let modal_h = if vh.is_finite() && vh > 0.0 {
            clamp_f32(vh - 24.0, 300.0, MODAL_HEIGHT)
        } else {
            MODAL_HEIGHT
        };

        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let dismiss_q = Rc::clone(&self.actions);
        let modal_handle = ModalShell::new(tr.text("shell.selector.trading_title"))
            .preset(ModalPreset::SplitPicker)
            .width(px(modal_w))
            .max_height(px(modal_h))
            .show_footer(true)
            .animate_enter(!self.has_mounted_once)
            .mount(
                &mut ctx,
                Some(Box::new(move |_, _| {
                    dismiss_q.borrow_mut().push(TradingAction::Cancel);
                })),
            );
        let modal = modal_handle.panel();
        let body = modal_handle.body();
        let footer = modal_handle
            .footer()
            .expect("trading selector modal has footer");

        let _ = ctx.window.set_layout_style(
            modal,
            LayoutStyle::default()
                .column()
                .size(px(modal_w), px(modal_h))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let _ = ctx.window.set_layout_style(
            footer,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ctx.theme.chrome.modal_footer)
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(ctx.theme.spacing.lg, px(0.0)))
                .align_center()
                .justify_between()
                .gap(ctx.theme.spacing.md, px(0.0)),
        );

        let key_actions = Rc::clone(&self.actions);
        ctx.window
            .on_event(modal, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown { key, .. } = ev.event {
                    match key {
                        KeyCode::ArrowDown => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(1));
                            return Propagation::Stop;
                        }
                        KeyCode::ArrowUp => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(-1));
                            return Propagation::Stop;
                        }
                        KeyCode::PageDown => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(VISIBLE_ROWS as isize));
                            return Propagation::Stop;
                        }
                        KeyCode::PageUp => {
                            key_actions
                                .borrow_mut()
                                .push(TradingAction::MoveSelection(-(VISIBLE_ROWS as isize)));
                            return Propagation::Stop;
                        }
                        KeyCode::Enter => {
                            key_actions.borrow_mut().push(TradingAction::Confirm);
                            return Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                Propagation::Continue
            });

        let (left_pane, scope_list) = self.mount_left_pane(&mut ctx, body, tr);
        Separator::vertical().mount(&mut ctx, body);
        let right_pane = self.mount_right_pane(&mut ctx, body, should_focus_search, tr);
        let footer_handles = self.mount_footer(&mut ctx, footer, tr);

        let search_node = right_pane.search_input.text_node();
        self.mounted_modal = Some(modal_handle);
        self.left_pane = Some(left_pane);
        self.scope_list = Some(scope_list);
        self.search_slot = Some(right_pane.search_slot);
        self.search_input = Some(right_pane.search_input);
        self.list_host = Some(right_pane.list_host);
        self.listing_list = Some(right_pane.listing_list);
        self.connect_host = Some(right_pane.connect_host);
        self.footer_handles = Some(footer_handles);
        self.last_theme_config = Some(theme.config);
        self.last_locale = Some(tr.locale());
        self.last_viewport = viewport;
        self.last_scope_active = is_scope_active;
        self.has_mounted_once = true;
        self.clear_dirty_flags();

        self.sync_scope_list(&mut ctx, tr);
        if is_scope_active {
            self.sync_listing_list(&mut ctx, tr);
        }

        if should_focus_search {
            self.pending_focus_search = !ctx.window.focus_node(search_node, false);
        } else {
            self.pending_focus_search = false;
        }
    }

    fn any_content_dirty(&self) -> bool {
        self.left_dirty
            || self.search_dirty
            || self.list_dirty
            || self.connect_dirty
            || self.footer_dirty
    }

    fn clear_dirty_flags(&mut self) {
        self.left_dirty = false;
        self.search_dirty = false;
        self.list_dirty = false;
        self.connect_dirty = false;
        self.footer_dirty = false;
    }

    fn mount_left_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        tr: &Translate,
    ) -> (NodeId, VirtualListHandle<LeftItemKey, ScopeListRowSlot>) {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let left_pane = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width(px(LEFT_PANE_WIDTH))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(sp.sm))
                .gap(px(0.0), sp.xs)
                .overflow_hidden(),
            VisualStyle::default().with_background(palette.section_card),
        );

        ctx.mount_text(
            left_pane,
            tr.text("shell.selector.scopes"),
            TextRole::Meta,
            palette.text_muted,
            LayoutStyle::default()
                .padding(LogicalEdges::xy(sp.sm, sp.xxs))
                .flex_shrink(0.0),
        );

        let click_q = Rc::clone(&self.actions);
        let scroll_q = Rc::clone(&self.actions);
        let scope_list = VirtualList::<LeftItemKey, ScopeListRowSlot>::mount(
            ctx,
            left_pane,
            VirtualListConfig::new(tr.text("shell.selector.scopes"))
                .extent(RowExtent::Uniform(ROW_HEIGHT))
                .overscan(2)
                .on_click(move |key, _, kind| {
                    if kind == RowClickKind::Primary {
                        match key {
                            LeftItemKey::Scope(route) => {
                                click_q
                                    .borrow_mut()
                                    .push(TradingAction::SelectScope(route.clone()));
                            }
                            LeftItemKey::UnloadedVenue(venue) => {
                                click_q
                                    .borrow_mut()
                                    .push(TradingAction::SelectUnloadedVenue(*venue));
                            }
                            LeftItemKey::VenueHeader(_) => {}
                        }
                    }
                })
                .on_scroll(move |_| {
                    scroll_q.borrow_mut().push(TradingAction::ScopeScrolled);
                }),
        );

        let last_h = Rc::new(Cell::new(0.0f32));
        let lay_q = Rc::clone(&self.actions);
        ctx.window
            .on_layout_change(scope_list.root(), move |geom, _| {
                let h = geom.local_rect.size.height.0;
                if h.is_finite() && h > 0.5 && (h - last_h.get()).abs() > 0.5 {
                    last_h.set(h);
                    lay_q.borrow_mut().push(TradingAction::ScopeViewportResized);
                }
            });

        (left_pane, scope_list)
    }

    fn sync_scope_list(&mut self, ctx: &mut UiContext<'_>, tr: &Translate) {
        let Some(scope_list) = self.scope_list.as_mut() else {
            return;
        };
        if self.left_items.is_empty() {
            scope_list.clear_content(ctx.window);
            scope_list.set_overlay_state(
                ctx.window,
                ListOverlayState::Empty {
                    title: tr.text("shell.selector.all_disconnected_title"),
                    detail: SmolStr::new_static(""),
                },
            );
            return;
        }
        scope_list.set_overlay_state(ctx.window, ListOverlayState::Ready);
        let items = &self.left_items;
        let mut user = ScopeBindCtx {
            active_target: self.active_target.as_ref(),
            venue_snapshot: &self.last_venue_snapshot,
            route_index: &self.route_index,
            tr,
        };
        scope_list.sync_uniform(ctx, &self.left_keys, |idx| &items[idx], &mut user);
    }

    fn mount_right_pane(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        search_focused: bool,
        tr: &Translate,
    ) -> MountedRightPane {
        let sp = ctx.theme.spacing;
        let is_scope_active = matches!(self.active_target, Some(ActiveTarget::Scope(_)));
        let right_pane = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm)
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let search_slot = ctx.mount_box(
            right_pane,
            search_slot_layout(is_scope_active),
            VisualStyle::default(),
        );

        let placeholder = tr
            .try_text("shell.selector.filter_placeholder")
            .unwrap_or_else(|| SmolStr::new_static("Filter symbols..."));
        let change_q = Rc::clone(&self.actions);
        let submit_q = Rc::clone(&self.actions);
        let search_handle = SearchInput::new(self.query.clone())
            .placeholder(placeholder.clone())
            .size(ControlSize::Sm)
            .disabled(!is_scope_active)
            .focused(search_focused)
            .a11y_label(placeholder)
            .mount_with(
                ctx,
                search_slot,
                move |next| {
                    change_q
                        .borrow_mut()
                        .push(TradingAction::QueryChanged(next));
                },
                move |_| {
                    submit_q.borrow_mut().push(TradingAction::Confirm);
                },
            );

        let list_host = ctx.mount_box(
            right_pane,
            list_host_layout(is_scope_active),
            VisualStyle::default(),
        );

        let click_q = Rc::clone(&self.actions);
        let scroll_q = Rc::clone(&self.actions);
        let listing_list = VirtualList::<usize, ListingRowSlot>::mount(
            ctx,
            list_host,
            VirtualListConfig::new(tr.text("shell.selector.trading_title"))
                .extent(RowExtent::Uniform(ROW_HEIGHT))
                .overscan(2)
                .on_click(move |_, row_index, kind| match kind {
                    RowClickKind::DoubleClick => {
                        click_q
                            .borrow_mut()
                            .push(TradingAction::ConfirmIndex(row_index));
                    }
                    RowClickKind::Primary => {
                        click_q
                            .borrow_mut()
                            .push(TradingAction::SelectIndex(row_index));
                    }
                    RowClickKind::CtrlPrimary | RowClickKind::Middle => {}
                })
                .on_scroll(move |_| {
                    scroll_q.borrow_mut().push(TradingAction::ListScrolled);
                }),
        );

        let last_h = Rc::new(Cell::new(0.0f32));
        let lay_q = Rc::clone(&self.actions);
        ctx.window
            .on_layout_change(listing_list.root(), move |geom, _| {
                let h = geom.local_rect.size.height.0;
                if h.is_finite() && h > 0.5 && (h - last_h.get()).abs() > 0.5 {
                    last_h.set(h);
                    lay_q.borrow_mut().push(TradingAction::ListViewportResized);
                }
            });

        let connect_host = ctx.mount_box(
            right_pane,
            connect_host_layout(!is_scope_active),
            VisualStyle::default(),
        );

        if !is_scope_active {
            self.mount_unloaded_connect(ctx, connect_host, tr);
        }

        MountedRightPane {
            search_slot,
            search_input: search_handle,
            list_host,
            listing_list,
            connect_host,
        }
    }

    fn mount_unloaded_connect(&self, ctx: &mut UiContext<'_>, parent: NodeId, tr: &Translate) {
        if let Some(ActiveTarget::UnloadedVenue(venue)) = self.active_target {
            let (state, needs_creds) = &self.last_venue_snapshot[venue as usize];
            let q = Rc::clone(&self.actions);
            mount_venue_connect_panel(
                ctx,
                parent,
                venue,
                state,
                *needs_creds,
                &self.network,
                tr,
                move |req| {
                    q.borrow_mut().push(TradingAction::ShellRequest(req));
                },
            );
        } else {
            EmptyState::new(tr.text("shell.selector.all_disconnected_title"))
                .description(tr.text("shell.selector.all_disconnected_hint"))
                .icon(Some(IconName::WifiSlash))
                .mount(ctx, parent);
        }
    }

    fn sync_listing_list(&mut self, ctx: &mut UiContext<'_>, tr: &Translate) {
        let Some(listing_list) = self.listing_list.as_mut() else {
            return;
        };
        if self.pending_reset_scroll {
            self.pending_reset_scroll = false;
            listing_list.set_scroll_y(ctx.window, 0.0);
        }
        if self.filtered.is_empty() {
            listing_list.clear_content(ctx.window);
            listing_list.set_overlay_state(
                ctx.window,
                ListOverlayState::Empty {
                    title: tr.text("shell.selector.no_instruments"),
                    detail: SmolStr::new_static(""),
                },
            );
            self.pending_reveal_selected = false;
            return;
        }
        listing_list.set_overlay_state(ctx.window, ListOverlayState::Ready);
        let listings = self.catalog.listings();
        let filtered = &self.filtered;
        let mut user = ListingBindCtx {
            selected_index: self.selected_index,
        };
        listing_list.sync_uniform(ctx, filtered, |idx| &listings[filtered[idx]], &mut user);

        if self.pending_reveal_selected {
            self.pending_reveal_selected = false;
            if let Some(sel_idx) = self.selected_index
                && listing_list.scroll_to_index(ctx.window, sel_idx)
            {
                listing_list.sync_uniform(ctx, filtered, |idx| &listings[filtered[idx]], &mut user);
            }
        }
    }

    fn mount_footer(
        &self,
        ctx: &mut UiContext<'_>,
        footer: NodeId,
        tr: &Translate,
    ) -> TradingFooterHandles {
        let palette = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        let summary = self.selection_summary();

        let mut summary_style = ctx.theme.text_style(TextRole::Meta, palette.text_secondary);
        summary_style.wrap = TextWrap::NoWrap;
        summary_style.overflow = TextOverflow::Ellipsis;
        summary_style.max_lines = Some(1);
        let summary_node = ctx.mount_text_styled(
            footer,
            summary.clone(),
            summary_style,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );

        let buttons = ctx.mount_box(
            footer,
            LayoutStyle::default()
                .row()
                .flex_shrink(0.0)
                .align_center()
                .gap(sp.sm, px(0.0)),
            VisualStyle::default(),
        );

        let cancel_q = Rc::clone(&self.actions);
        Button::new(tr.text("common.cancel"))
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(ctx, buttons, move || {
                cancel_q.borrow_mut().push(TradingAction::Cancel);
            });

        let confirm_disabled = self.selected_listing().is_none();
        let ok_q = Rc::clone(&self.actions);
        let confirm_btn = Button::new(tr.text("common.confirm"))
            .tone(ButtonTone::Primary)
            .size(ControlSize::Sm)
            .disabled(confirm_disabled)
            .mount_with(ctx, buttons, move || {
                ok_q.borrow_mut().push(TradingAction::Confirm);
            });

        TradingFooterHandles {
            summary_node,
            confirm_btn,
            last_summary: summary,
            last_confirm_disabled: confirm_disabled,
        }
    }

    fn patch_footer(&mut self, window: &mut Window, theme: &Theme) {
        let summary = self.selection_summary();
        let confirm_disabled = self.selected_listing().is_none();
        let Some(handles) = &mut self.footer_handles else {
            return;
        };
        if handles.last_summary != summary {
            let _ = window.set_text(handles.summary_node, summary.clone());
            handles.last_summary = summary;
        }
        if handles.last_confirm_disabled != confirm_disabled {
            handles
                .confirm_btn
                .set_disabled(window, confirm_disabled, theme);
            handles.last_confirm_disabled = confirm_disabled;
        }
    }

    fn recompute_filtered(&mut self, prefer_current: bool) {
        let Some(ActiveTarget::Scope(route)) = self.active_target.clone() else {
            self.filtered.clear();
            self.last_filter_route = None;
            self.last_filter_trimmed = SmolStr::new_static("");
            self.selected_index = None;
            self.pending_reset_scroll = true;
            return;
        };

        let catalog_gen = self.catalog.generation();
        if self.route_index.catalog_gen != catalog_gen {
            self.route_index = RouteIndex::build(&self.catalog, self.request.capability);
        }

        let route_indices = self.route_index.tradable_indices(&route);
        let trimmed = self.query.trim();

        if trimmed.is_empty() {
            self.filtered.clear();
            self.filtered.extend_from_slice(route_indices);
            self.last_filter_route = Some(route);
            self.last_filter_catalog_gen = catalog_gen;
            self.last_filter_trimmed = SmolStr::new_static("");
        } else {
            let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
            let listings = self.catalog.listings();
            let use_incremental = self.last_filter_route.as_ref() == Some(&route)
                && self.last_filter_catalog_gen == catalog_gen
                && is_incremental_query_extension(self.last_filter_trimmed.as_str(), trimmed);

            self.scored_scratch.clear();
            let candidates: &[usize] = if use_incremental {
                &self.filtered
            } else {
                route_indices
            };
            for &idx in candidates {
                let listing = &listings[idx];
                let mut best: Option<u32> = None;
                for field in [
                    Some(listing.key.symbol.as_str()),
                    Some(listing.native_symbol.as_str()),
                    Some(listing.base()),
                    Some(listing.quote()),
                    listing.description.as_deref(),
                ]
                .into_iter()
                .flatten()
                {
                    if field.is_empty() {
                        continue;
                    }
                    let hay = Utf32Str::new(field, &mut self.utf32_scratch);
                    if let Some(score) = pattern.score(hay, &mut self.matcher) {
                        best = Some(best.map_or(score, |prev| prev.max(score)));
                    }
                }
                if let Some(score) = best {
                    self.scored_scratch.push((score, idx));
                }
            }

            self.scored_scratch.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| listings[a.1].key.symbol.cmp(&listings[b.1].key.symbol))
                    .then_with(|| listings[a.1].key.route.cmp(&listings[b.1].key.route))
            });

            self.filtered.clear();
            self.filtered
                .extend(self.scored_scratch.iter().map(|&(_, idx)| idx));
            self.last_filter_route = Some(route);
            self.last_filter_catalog_gen = catalog_gen;
            self.last_filter_trimmed = SmolStr::new(trimmed);
        }

        if self.filtered.is_empty() {
            self.selected_index = None;
            self.pending_reset_scroll = true;
            return;
        }

        if prefer_current && let Some(current) = &self.request.current {
            let listings = self.catalog.listings();
            if let Some(pos) = self
                .filtered
                .iter()
                .position(|&idx| listings[idx].key == current.listing)
            {
                self.selected_index = Some(pos);
                self.pending_reveal_selected = true;
                return;
            }
        }

        self.selected_index = Some(0);
        self.pending_reset_scroll = true;
    }

    fn effective_row_cap(&self) -> usize {
        let slot_h = self
            .listing_list
            .as_ref()
            .map_or(0.0, VirtualListHandle::viewport_height);
        if slot_h.is_finite() && slot_h > 0.5 {
            ((slot_h / ROW_HEIGHT).floor() as usize).clamp(1, VISIBLE_ROWS)
        } else {
            VISIBLE_ROWS
        }
    }
}

fn scope_inner_layout(sp: ui::theme::SpacingTokens, indented: bool) -> LayoutStyle {
    let pad = if indented {
        LogicalEdges::new(sp.lg, px(0.0), sp.sm, px(0.0))
    } else {
        LogicalEdges::xy(sp.sm, px(0.0))
    };
    LayoutStyle::default()
        .row()
        .fill()
        .padding(pad)
        .align_center()
        .justify_between()
        .gap(sp.xs, px(0.0))
        .overflow_hidden()
}

fn interactive_row_state_style(theme: &Theme, active: bool) -> NodeStateStyle {
    let p = theme.palette;
    let m = theme.motion;
    let (rest, hover, press) = if active {
        (p.accent_soft, p.accent_soft_hover, p.accent_soft_press)
    } else {
        (Color::TRANSPARENT, p.hover_veil, p.active_veil)
    };
    NodeStateStyle::default()
        .with_rest(StateStyleTarget::default().with_fill(rest))
        .with_hover(StateStyleTarget::default().with_fill(hover))
        .with_pressed(StateStyleTarget::default().with_fill(press))
        .with_durations(m.hover_duration_s, m.press_duration_s)
}

fn is_simple_ascii_query(q: &str) -> bool {
    !q.is_empty()
        && q.bytes()
            .all(|b| b.is_ascii() && !matches!(b, b'|' | b'!' | b'^' | b'$' | b'\'' | b'\\'))
}

fn is_incremental_query_extension(prev: &str, next: &str) -> bool {
    is_simple_ascii_query(prev)
        && is_simple_ascii_query(next)
        && next.len() >= prev.len()
        && next.as_bytes()[..prev.len()].eq_ignore_ascii_case(prev.as_bytes())
}

fn symbol_text_layout(has_desc: bool) -> LayoutStyle {
    if has_desc {
        LayoutStyle::default().flex_shrink(0.0)
    } else {
        LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0)
    }
}

fn desc_text_layout(visible: bool) -> LayoutStyle {
    let base = LayoutStyle::default().min_width(px(0.0)).flex_shrink(1.0);
    if visible { base } else { base.display_none() }
}

fn instrument_kind_label(kind: InstrumentKind) -> SmolStr {
    match kind {
        InstrumentKind::Spot => SmolStr::new_static("SPOT"),
        InstrumentKind::Perpetual => SmolStr::new_static("PERP"),
        InstrumentKind::Future => SmolStr::new_static("FUT"),
        InstrumentKind::Option => SmolStr::new_static("OPT"),
        InstrumentKind::Outcome => SmolStr::new_static("OUTCOME"),
    }
}

fn search_slot_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
    } else {
        LayoutStyle::default().display_none()
    }
}

fn list_host_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .relative()
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

fn connect_host_layout(visible: bool) -> LayoutStyle {
    if visible {
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .min_size(px(0.0), px(0.0))
            .overflow_hidden()
    } else {
        LayoutStyle::default().display_none()
    }
}

pub fn snapshot_venue_states(
    venue_directory: &dyn VenueDirectory,
) -> [(VenueLoadState, bool); VenueId::ALL.len()] {
    std::array::from_fn(|idx| {
        let venue = VenueId::ALL[idx];
        (
            venue_directory.venue_state(venue),
            venue_directory.needs_credentials(venue),
        )
    })
}

fn static_scope_matches_kind(scope: &str, filter: InstrumentKindFilter) -> bool {
    match filter {
        InstrumentKindFilter::All => true,
        InstrumentKindFilter::SpotOnly => matches!(scope, "spot" | "core-spot" | "us"),
        InstrumentKindFilter::PerpetualOnly | InstrumentKindFilter::DerivativesOnly => {
            matches!(scope, "usd-m-perp" | "swap" | "core-perp")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Spot) => {
            matches!(scope, "spot" | "core-spot" | "us")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Perpetual) => {
            matches!(scope, "usd-m-perp" | "swap" | "core-perp")
        }
        InstrumentKindFilter::Kind(InstrumentKind::Future | InstrumentKind::Option) => {
            scope == "swap"
        }
        InstrumentKindFilter::Kind(InstrumentKind::Outcome) => {
            matches!(scope, "predict" | "outcome-core")
        }
    }
}

fn loaded_scope_matches_kind(
    route_index: &RouteIndex,
    scope: &ScopeDescriptor,
    capability: InstrumentCapabilitySpec,
) -> bool {
    if capability.kind_filter == InstrumentKindFilter::All {
        return true;
    }
    if route_index.tradable_count(&scope.route) > 0 {
        return true;
    }
    if route_index.has_any_in_route(&scope.route) {
        false
    } else {
        static_scope_matches_kind(scope.route.scope.as_str(), capability.kind_filter)
    }
}

fn compute_left_items(
    catalog: &CatalogSnapshot,
    route_index: &RouteIndex,
    venue_states: &[(VenueLoadState, bool); VenueId::ALL.len()],
    capability: InstrumentCapabilitySpec,
) -> (Vec<LeftItem>, Vec<ScopeDescriptor>) {
    let mut left_items = Vec::new();
    let mut offered_scopes = Vec::new();

    for venue in VenueId::ALL {
        if !capability.accepts_venue(venue) {
            continue;
        }
        if matches!(venue_states[venue as usize].0, VenueLoadState::Loaded) {
            let mut scopes: Vec<ScopeDescriptor> = catalog
                .scopes()
                .iter()
                .filter(|scope| {
                    scope.route.venue == venue
                        && scope.has_catalog
                        && scope.capabilities.contains(capability.required_capability)
                        && loaded_scope_matches_kind(route_index, scope, capability)
                })
                .cloned()
                .collect();
            scopes.sort_by(|a, b| a.route.scope.cmp(&b.route.scope));
            if !scopes.is_empty() {
                left_items.push(LeftItem::VenueHeader(venue));
                for scope in scopes {
                    left_items.push(LeftItem::Scope(scope.clone()));
                    offered_scopes.push(scope);
                }
            }
        } else {
            let desc = venue_descriptor(venue);
            let supports = desc.scopes.iter().any(|spec| {
                spec.has_catalog
                    && spec.capabilities.contains(capability.required_capability)
                    && static_scope_matches_kind(spec.scope, capability.kind_filter)
            });
            if supports {
                left_items.push(LeftItem::UnloadedVenue(venue));
            }
        }
    }

    (left_items, offered_scopes)
}

fn resolve_initial_target(
    request: &InstrumentPickerRequest,
    offered_scopes: &[ScopeDescriptor],
    left_items: &[LeftItem],
) -> Option<ActiveTarget> {
    if let Some(current) = &request.current {
        let route = &current.listing.route;
        if offered_scopes.iter().any(|s| &s.route == route) {
            return Some(ActiveTarget::Scope(route.clone()));
        }
        if left_items
            .iter()
            .any(|it| matches!(it, LeftItem::UnloadedVenue(v) if *v == route.venue))
        {
            return Some(ActiveTarget::UnloadedVenue(route.venue));
        }
    }
    if let Some(first_scope) = offered_scopes.first() {
        return Some(ActiveTarget::Scope(first_scope.route.clone()));
    }
    left_items.iter().find_map(|it| match it {
        LeftItem::UnloadedVenue(v) => Some(ActiveTarget::UnloadedVenue(*v)),
        LeftItem::VenueHeader(_) | LeftItem::Scope(_) => None,
    })
}

fn scope_display_label(route: &VenueRoute, tr: &Translate) -> SmolStr {
    match route.scope.as_str() {
        "spot" | "core-spot" => tr.text("instrument_selector.spot"),
        "usd-m-perp" => tr.text("settings_ui.market_participants.binance_usd_m_perp"),
        "swap" => SmolStr::new_static("SWAP"),
        "core-perp" => SmolStr::new_static("PERP"),
        "us" => SmolStr::new_static("US"),
        other => SmolStr::from_iter(other.chars().flat_map(char::to_uppercase)),
    }
}
