use std::{cell::RefCell, rc::Rc};

use data_core::address::{EvmAddress, EvmTxHash};
use market_model::instrument::ListingKey;
use smol_str::SmolStr;
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        feedback::BadgeTone,
        overlay::{HoverCard, PersistentHoverCardHandle},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        virtual_list::KeyedSlotPool,
    },
    event::{Modifiers, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::Separator,
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, NodeStateStyle, StateStyleTarget, VisualStyle},
    text::shaper::TextAlign,
    theme::{SurfaceRole, TextRole, Theme},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    config::{SortDirection, SortSpec, TableKind},
    engine::{ProjectionScratch, SortKey, ascii_contains_ignore_case},
    flash::{SlotFlashAction, TickFlashTracker},
    model::RowKey,
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        overview::apply_flash_action,
        shell::single_line_ts,
        text_sync::{
            FixedBoxText, compute_visible_pool_count, configure_interactive, effective_row_height,
            is_activate, mount_box_plain, mount_icon_px, set_pointer_transparent,
        },
    },
    viewport::WidthTier,
};

pub const MAX_TABLE_COLS: usize = 9;
pub const MAX_HOVER_FIELDS: usize = 6;
const HEADER_H_PX: f32 = 28.0;
const WIDE_ROW_H_PX: f32 = 32.0;
const NARROW_CARD_H_PX: f32 = 48.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CellTone {
    #[default]
    Primary,
    Secondary,
    Muted,
    Up,
    Down,
    Warning,
    Danger,
    Info,
    Accent,
}

impl CellTone {
    pub const fn color(self, theme: &Theme) -> Color {
        let p = theme.palette;
        match self {
            Self::Primary => p.text_primary,
            Self::Secondary => p.text_secondary,
            Self::Muted => p.text_muted,
            Self::Up => p.market_up,
            Self::Down => p.market_down,
            Self::Warning => p.warning,
            Self::Danger => p.danger,
            Self::Info => p.info,
            Self::Accent => p.accent,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TableColDef {
    pub label_key: &'static str,
    pub min_w: f32,
    pub right_aligned: bool,
    pub show_medium: bool,
    pub sortable: bool,
    pub is_numeric: bool,
}

#[derive(Clone, Debug)]
pub struct TableRowData {
    pub key: RowKey,
    pub wallet: EvmAddress,
    pub listing: Option<ListingKey>,
    pub coin: Option<SmolStr>,
    pub tx_hash: Option<EvmTxHash>,
    pub search_haystack: SmolStr,
    pub cells: [SmolStr; MAX_TABLE_COLS],
    pub tones: [CellTone; MAX_TABLE_COLS],
    pub badge_text: Option<SmolStr>,
    pub badge_tone: BadgeTone,
    pub narrow_primary: SmolStr,
    pub narrow_secondary: SmolStr,
    pub narrow_right_top: SmolStr,
    pub narrow_right_bot: SmolStr,
    pub narrow_right_tone: CellTone,
    pub hover_title: SmolStr,
    pub hover_fields: [(SmolStr, SmolStr); MAX_HOVER_FIELDS],
    pub sort_keys: [SortKey; MAX_TABLE_COLS],
}

#[derive(Clone, Debug, Default)]
pub struct StakingSummaryData {
    pub visible: bool,
    pub staked_hype: SmolStr,
    pub pending_unstake: SmolStr,
    pub delegations_count: SmolStr,
    pub rewards_usd: SmolStr,
}

struct HeaderCellDom {
    root: NodeId,
    label: FixedBoxText,
    sort_icon: NodeId,
    last_w: f32,
    last_visible: bool,
    last_right_aligned: Option<bool>,
    last_sort: Option<SortDirection>,
}

struct TableRowSlot {
    root: NodeId,
    flash_bar: NodeId,
    wide_row: NodeId,
    col0_box: NodeId,
    wide_badge_root: NodeId,
    wide_badge_text: FixedBoxText,
    wide_cells: [FixedBoxText; MAX_TABLE_COLS],
    narrow_row: NodeId,
    narrow_badge_root: NodeId,
    narrow_badge_text: FixedBoxText,
    narrow_primary: FixedBoxText,
    narrow_secondary: FixedBoxText,
    narrow_right_top: FixedBoxText,
    narrow_right_bot: FixedBoxText,
    bound_key: Rc<RefCell<Option<RowKey>>>,
    visible: bool,
    last_y: f32,
    last_narrow: bool,
    last_key: Option<RowKey>,
    last_col_widths: [f32; MAX_TABLE_COLS],
    last_col_vis: [bool; MAX_TABLE_COLS],
    last_kind_has_badge: Option<bool>,
    last_wide_badge_vis: bool,
    last_wide_badge_tone: Option<BadgeTone>,
    last_narrow_badge_vis: bool,
    last_narrow_badge_tone: Option<BadgeTone>,
}

struct HoverCardFieldSlot {
    row: NodeId,
    label: FixedBoxText,
    value: FixedBoxText,
    visible: bool,
}

pub struct TableView {
    staking_strip: NodeId,
    staking_staked_lbl: FixedBoxText,
    staking_staked_val: FixedBoxText,
    staking_pending_lbl: FixedBoxText,
    staking_pending_val: FixedBoxText,
    staking_rewards_lbl: FixedBoxText,
    staking_rewards_val: FixedBoxText,
    staking_visible: bool,
    header_clip: NodeId,
    header_track: NodeId,
    header_divider: NodeId,
    header_cells: [HeaderCellDom; MAX_TABLE_COLS],
    viewport: NodeId,
    empty_label: FixedBoxText,
    empty_visible: bool,
    slots: Vec<TableRowSlot>,
    pool: KeyedSlotPool<RowKey>,
    v_scrollbar: OverlayScrollbarHandle,
    h_scrollbar: OverlayScrollbarHandle,
    hover_card: PersistentHoverCardHandle,
    hc_title: FixedBoxText,
    hc_fields: [HoverCardFieldSlot; MAX_HOVER_FIELDS],
    last_hovered_key: Option<RowKey>,
    rows: Vec<TableRowData>,
    projected_indices: Vec<u32>,
    active_cols: Vec<TableColDef>,
    active_kind: Option<TableKind>,
    active_sort: Option<SortSpec>,
    col_widths: [f32; MAX_TABLE_COLS],
    col_visible: [bool; MAX_TABLE_COLS],
    total_track_w: f32,
    scroll_y: f32,
    scroll_x: f32,
    viewport_w: f32,
    viewport_h: f32,
    content_h: f32,
    last_width_tier: Option<WidthTier>,
    last_header_narrow: Option<bool>,
    last_layout_sig: u64,
    prev_flash_keys: Vec<Option<RowKey>>,
    vis_flash_keys: Vec<Option<RowKey>>,
    flash_actions: Vec<SlotFlashAction>,
    actions: ActionSink,
    dispatcher: Dispatcher,
}

impl TableView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: ActionSink,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let (p, sp) = (theme.palette, theme.spacing);

        let staking_strip = ctx.mount_surface(
            parent,
            SurfaceRole::SectionCard,
            LayoutStyle::default().display_none(),
        );
        let meta_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Start);
        let num_ts = single_line_ts(
            &theme,
            TextRole::NumericCompact,
            p.text_primary,
            TextAlign::Start,
        );
        let (staking_staked_lbl, staking_staked_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.staked_hype"),
            &meta_ts,
            &num_ts,
        );
        let (staking_pending_lbl, staking_pending_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.pending_unstake"),
            &meta_ts,
            &num_ts,
        );
        let (staking_rewards_lbl, staking_rewards_val) = mount_staking_chip(
            ctx,
            staking_strip,
            lang.text("widget.hyperliquid_wallet.positions.delegation_rewards"),
            &meta_ts,
            &num_ts,
        );

        let header_clip = mount_box_plain(
            ctx,
            parent,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(HEADER_H_PX))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        let header_track = mount_box_plain(
            ctx,
            header_clip,
            LayoutStyle::default()
                .row()
                .height(px(HEADER_H_PX))
                .align_center()
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.xs, px(0.0)),
        );
        let header_cells: [HeaderCellDom; MAX_TABLE_COLS] = std::array::from_fn(|col_idx| {
            let cell = mount_box_plain(ctx, header_track, LayoutStyle::default().display_none());
            ctx.set_cursor(cell, Cursor::Pointer);
            let a = Rc::clone(&actions);
            let d = dispatcher.clone();
            ctx.window.on_event(cell, EventPhase::Target, move |ev, _| {
                if is_activate(&ev.event) {
                    push_action(&a, &d, ViewAction::TableSortColumn(col_idx as u8));
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
            let lbl_n = ctx.mount_text_styled(
                cell,
                SmolStr::new_static(""),
                meta_ts.clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            set_pointer_transparent(ctx, lbl_n);
            let sort_icon = mount_icon_px(ctx, cell, IconName::SortDesc, px(10.0).0, p.accent);
            set_pointer_transparent(ctx, sort_icon);
            ctx.set_layout_style(
                sort_icon,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(9.0))
                    .size(px(10.0), px(10.0)),
            );
            ctx.window
                .set_motion_scalar(sort_icon, PropertyKind::Opacity, 0.0);
            HeaderCellDom {
                root: cell,
                label: FixedBoxText::new(lbl_n, SmolStr::new_static(""), &meta_ts),
                sort_icon,
                last_w: 0.0,
                last_visible: false,
                last_right_aligned: None,
                last_sort: None,
            }
        });
        let header_divider = Separator::horizontal().mount(ctx, parent);

        let viewport = mount_box_plain(
            ctx,
            parent,
            LayoutStyle::default()
                .relative()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
        );
        let a_vr = Rc::clone(&actions);
        let d_vr = dispatcher.clone();
        ctx.window.on_layout_change(viewport, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                push_action(
                    &a_vr,
                    &d_vr,
                    ViewAction::TableViewportResized {
                        width: w,
                        height: h,
                    },
                );
            }
        });

        for phase in [EventPhase::Target, EventPhase::Bubble] {
            let a_wh = Rc::clone(&actions);
            let d_wh = dispatcher.clone();
            ctx.window.on_event(viewport, phase, move |ev, _| {
                if let RoutedEvent::Scroll {
                    delta_x,
                    delta_y,
                    modifiers,
                    ..
                } = ev.event
                    && (delta_x != 0.0 || delta_y != 0.0)
                {
                    push_action(
                        &a_wh,
                        &d_wh,
                        ViewAction::TableScrollDelta {
                            delta_x,
                            delta_y,
                            shift: modifiers.contains(Modifiers::SHIFT),
                        },
                    );
                    return Propagation::Stop;
                }
                Propagation::Continue
            });
        }

        let a_lv = Rc::clone(&actions);
        let d_lv = dispatcher.clone();
        ctx.window
            .on_event(viewport, EventPhase::Target, move |ev, _| {
                match ev.event {
                    RoutedEvent::PointerEnter { .. } => {
                        push_action(
                            &a_lv,
                            &d_lv,
                            ViewAction::TableHoverState {
                                key: None,
                                point: None,
                                inside_table: true,
                            },
                        );
                    }
                    RoutedEvent::PointerLeave => {
                        push_action(
                            &a_lv,
                            &d_lv,
                            ViewAction::TableHoverState {
                                key: None,
                                point: None,
                                inside_table: false,
                            },
                        );
                    }
                    _ => {}
                }
                Propagation::Continue
            });

        let empty_ts = single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center);
        let empty_n = ctx.mount_text_styled(
            viewport,
            SmolStr::new_static(" "),
            empty_ts.clone(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(12.0))
                .width_percent(1.0)
                .height(px(28.0))
                .padding(LogicalEdges::xy(sp.lg, px(0.0))),
        );
        set_pointer_transparent(ctx, empty_n);
        ctx.window
            .set_motion_scalar(empty_n, PropertyKind::Opacity, 0.0);
        let empty_label = FixedBoxText::new(empty_n, SmolStr::new_static(" "), &empty_ts);

        let a_vsb = Rc::clone(&actions);
        let d_vsb = dispatcher.clone();
        let v_scrollbar =
            OverlayScrollbar::vertical()
                .corner_clearance(6.0)
                .mount(ctx, viewport, move |off| {
                    push_action(&a_vsb, &d_vsb, ViewAction::TableScrollYTo(off));
                });

        let a_hsb = Rc::clone(&actions);
        let d_hsb = dispatcher.clone();
        let h_scrollbar =
            OverlayScrollbar::horizontal()
                .corner_clearance(6.0)
                .mount(ctx, viewport, move |off| {
                    push_action(&a_hsb, &d_hsb, ViewAction::TableScrollXTo(off));
                });

        let mut slots = Vec::with_capacity(28);
        for _ in 0..28 {
            slots.push(mount_table_row_slot(ctx, viewport, &actions, &dispatcher));
        }

        let hc_title_cell: Rc<RefCell<Option<FixedBoxText>>> = Rc::new(RefCell::new(None));
        let hc_fields_cell: Rc<RefCell<Option<[HoverCardFieldSlot; MAX_HOVER_FIELDS]>>> =
            Rc::new(RefCell::new(None));
        let hct_ref = Rc::clone(&hc_title_cell);
        let hcf_ref = Rc::clone(&hc_fields_cell);
        let hover_card = HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .width(px(236.0))
            .animate_enter(false)
            .mount_persistent(ctx, move |c, root| {
                let t_ts = single_line_ts(
                    &c.theme,
                    TextRole::ControlLabel,
                    c.theme.palette.text_primary,
                    TextAlign::Start,
                );
                let tn = c.mount_text_styled(
                    root,
                    SmolStr::new_static(""),
                    t_ts.clone(),
                    LayoutStyle::default().width_percent(1.0),
                );
                set_pointer_transparent(c, tn);
                *hct_ref.borrow_mut() = Some(FixedBoxText::new(tn, SmolStr::new_static(""), &t_ts));
                let l_ts = single_line_ts(
                    &c.theme,
                    TextRole::Meta,
                    c.theme.palette.text_muted,
                    TextAlign::Start,
                );
                let v_ts = single_line_ts(
                    &c.theme,
                    TextRole::NumericCompact,
                    c.theme.palette.text_primary,
                    TextAlign::End,
                );
                let fields: [HoverCardFieldSlot; MAX_HOVER_FIELDS] = std::array::from_fn(|_| {
                    let r = mount_box_plain(
                        c,
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .justify_between()
                            .gap(c.theme.spacing.sm, px(0.0)),
                    );
                    set_pointer_transparent(c, r);
                    let ln = c.mount_text_styled(
                        r,
                        SmolStr::new_static(""),
                        l_ts.clone(),
                        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                    );
                    set_pointer_transparent(c, ln);
                    let vn = c.mount_text_styled(
                        r,
                        SmolStr::new_static(""),
                        v_ts.clone(),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    set_pointer_transparent(c, vn);
                    HoverCardFieldSlot {
                        row: r,
                        label: FixedBoxText::new(ln, SmolStr::new_static(""), &l_ts),
                        value: FixedBoxText::new(vn, SmolStr::new_static(""), &v_ts),
                        visible: true,
                    }
                });
                *hcf_ref.borrow_mut() = Some(fields);
            });
        let hc_title = hc_title_cell
            .borrow_mut()
            .take()
            .expect("table hover title");
        let hc_fields = hc_fields_cell
            .borrow_mut()
            .take()
            .expect("table hover fields");

        Self {
            staking_strip,
            staking_staked_lbl,
            staking_staked_val,
            staking_pending_lbl,
            staking_pending_val,
            staking_rewards_lbl,
            staking_rewards_val,
            staking_visible: false,
            header_clip,
            header_track,
            header_divider,
            header_cells,
            viewport,
            empty_label,
            empty_visible: false,
            slots,
            pool: KeyedSlotPool::with_capacity(28),
            v_scrollbar,
            h_scrollbar,
            hover_card,
            hc_title,
            hc_fields,
            last_hovered_key: None,
            rows: Vec::new(),
            projected_indices: Vec::new(),
            active_cols: Vec::new(),
            active_kind: None,
            active_sort: None,
            col_widths: [0.0; MAX_TABLE_COLS],
            col_visible: [false; MAX_TABLE_COLS],
            total_track_w: 0.0,
            scroll_y: 0.0,
            scroll_x: 0.0,
            viewport_w: 640.0,
            viewport_h: 360.0,
            content_h: 0.0,
            last_width_tier: None,
            last_header_narrow: None,
            last_layout_sig: 0,
            prev_flash_keys: Vec::with_capacity(32),
            vis_flash_keys: Vec::with_capacity(32),
            flash_actions: Vec::with_capacity(32),
            actions,
            dispatcher,
        }
    }

    pub const fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    pub const fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    pub fn projected_len(&self) -> usize {
        self.projected_indices.len()
    }

    pub fn current_projected_keys(&self) -> Vec<RowKey> {
        self.projected_indices
            .iter()
            .filter_map(|&idx| self.rows.get(idx as usize).map(|r| r.key))
            .collect()
    }

    pub fn find_row(&self, key: RowKey) -> Option<&TableRowData> {
        self.rows.iter().find(|r| r.key == key)
    }

    pub fn projected_rows_for_csv(&self) -> (&[TableColDef], Vec<&TableRowData>) {
        let rows: Vec<&TableRowData> = self
            .projected_indices
            .iter()
            .filter_map(|&idx| self.rows.get(idx as usize))
            .collect();
        (&self.active_cols, rows)
    }

    pub fn set_viewport(&mut self, width: f32, height: f32) {
        if width.is_finite() && width > 1.0 {
            if (self.viewport_w - width).abs() > 0.5 {
                self.last_layout_sig = 0;
            }
            self.viewport_w = width;
        }
        if height.is_finite() && height > 1.0 {
            self.viewport_h = height;
        }
    }

    pub fn set_scroll_y(&mut self, y: f32) {
        let max_y = (self.content_h - self.viewport_h).max(0.0);
        self.scroll_y = clamp_f32(y, 0.0, max_y);
    }

    pub fn set_scroll_x(&mut self, x: f32) {
        let max_x = (self.total_track_w - self.viewport_w).max(0.0);
        self.scroll_x = clamp_f32(x, 0.0, max_x);
    }

    pub fn scroll_by(&mut self, delta_x: f32, delta_y: f32, shift: bool) {
        if shift {
            if delta_y.is_finite() {
                self.set_scroll_x(self.scroll_x + delta_y);
            }
        } else {
            if delta_y.is_finite() {
                self.set_scroll_y(self.scroll_y + delta_y);
            }
            if delta_x.is_finite() && delta_x.abs() > 0.01 {
                self.set_scroll_x(self.scroll_x + delta_x);
            }
        }
    }

    pub fn set_data_and_project(
        &mut self,
        kind: TableKind,
        cols: Vec<TableColDef>,
        rows: Vec<TableRowData>,
        sort: SortSpec,
        query: &str,
        scratch: &mut ProjectionScratch,
    ) {
        let kind_changed = self.active_kind != Some(kind);
        self.active_kind = Some(kind);
        self.active_cols = cols;
        self.rows = rows;
        self.active_sort = Some(sort);
        if kind_changed {
            self.scroll_y = 0.0;
            self.scroll_x = 0.0;
        }
        self.reproject_only(sort, query, scratch);
    }

    pub fn update_values_preserving_order(
        &mut self,
        rows: Vec<TableRowData>,
        sort: SortSpec,
        query: &str,
        allow_resort: bool,
        scratch: &mut ProjectionScratch,
    ) {
        let same_keys = self.rows.len() == rows.len()
            && self
                .rows
                .iter()
                .zip(rows.iter())
                .all(|(a, b)| a.key == b.key);
        self.rows = rows;
        if !same_keys || (allow_resort && !scratch.hover_frozen) {
            self.reproject_only(sort, query, scratch);
        }
    }

    pub fn prepend_live_feed_rows(
        &mut self,
        mut new_rows: Vec<TableRowData>,
        cap: usize,
        sort: SortSpec,
        query: &str,
        scratch: &mut ProjectionScratch,
    ) {
        if new_rows.is_empty() {
            return;
        }
        let keep_old = cap.saturating_sub(new_rows.len());
        let old = std::mem::take(&mut self.rows);
        if keep_old > 0 {
            new_rows.reserve(old.len().min(keep_old));
            new_rows.extend(old.into_iter().take(keep_old));
        }
        if new_rows.len() > cap {
            new_rows.truncate(cap);
        }
        self.rows = new_rows;
        self.reproject_only(sort, query, scratch);
    }

    pub fn reproject_only(&mut self, sort: SortSpec, query: &str, scratch: &mut ProjectionScratch) {
        if !scratch.hover_frozen {
            bump_counter(|c| c.sort_recomputes += 1);
        }
        self.active_sort = Some(sort);
        let col = (sort.column as usize).min(MAX_TABLE_COLS - 1);
        let needle = scratch.prepare_needle(query).to_vec();
        let indices = scratch.project_indices(
            &self.rows,
            |r| {
                needle.is_empty() || ascii_contains_ignore_case(r.search_haystack.as_str(), &needle)
            },
            |r| r.key,
            |r| r.sort_keys[col],
            sort.direction,
        );
        self.projected_indices.clear();
        self.projected_indices.extend_from_slice(indices);
    }

    pub fn sync_staking_summary(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        data: &StakingSummaryData,
    ) {
        if self.staking_visible != data.visible {
            self.staking_visible = data.visible;
            let sp = theme.spacing;
            let _ = window.set_layout_style(
                self.staking_strip,
                if data.visible {
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(sp.lg, px(0.0))
                        .padding(LogicalEdges::xy(sp.sm, sp.xs))
                        .margin(LogicalEdges::xy(sp.sm, sp.xs))
                        .flex_shrink(0.0)
                } else {
                    LayoutStyle::default().display_none()
                },
            );
        }
        if data.visible {
            self.staking_staked_val
                .sync_text(window, data.staked_hype.clone());
            self.staking_pending_val
                .sync_text(window, data.pending_unstake.clone());
            self.staking_rewards_val
                .sync_text(window, data.rewards_usd.clone());
        }
    }

    pub fn sync_layout_and_header(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        width_tier: WidthTier,
        lang: &LanguageState,
    ) {
        let vp_rect = window.node_screen_rect(self.viewport);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            self.viewport_w.max(200.0)
        };
        let mut sig = ((vp_w.round() as u64) & 0xFFFF)
            ^ ((width_tier as u64) << 16)
            ^ (self.active_kind.map_or(0xFFu64, |k| k as u64) << 20)
            ^ ((self.active_cols.len() as u64) << 28)
            ^ (u64::from(lang.current() as u8) << 36)
            ^ ((theme.config.market_scheme as u64) << 44)
            ^ ((self.slots.len() as u64) << 48);
        if let Some(s) = self.active_sort {
            sig ^= (u64::from(s.column) << 56) ^ ((s.direction as u64) << 62);
        }
        for (i, c) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
            sig = sig.rotate_left(3)
                ^ (c.min_w.to_bits() as u64)
                ^ ((c.label_key.len() as u64) << (i * 2))
                ^ (u64::from(c.is_numeric) << 1)
                ^ u64::from(c.right_aligned);
            if let Some(&b) = c.label_key.as_bytes().last() {
                sig ^= u64::from(b);
            }
        }
        if sig != 0 && self.last_layout_sig == sig {
            return;
        }
        self.last_layout_sig = sig;

        let is_narrow = width_tier == WidthTier::Narrow;
        if self.last_header_narrow != Some(is_narrow) {
            self.last_header_narrow = Some(is_narrow);
            let _ = window.set_layout_style(
                self.header_clip,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .relative()
                        .width_percent(1.0)
                        .height(px(HEADER_H_PX))
                        .flex_shrink(0.0)
                        .overflow_hidden()
                },
            );
            let _ = window.set_layout_style(
                self.header_divider,
                if is_narrow {
                    LayoutStyle::default().display_none()
                } else {
                    LayoutStyle::default()
                        .width_percent(1.0)
                        .height(px(1.0))
                        .flex_shrink(0.0)
                },
            );
        }

        let sp = theme.spacing;
        let usable_w = (vp_w - sp.sm.0 * 2.0).max(160.0);

        self.col_widths = [0.0; MAX_TABLE_COLS];
        self.col_visible = [false; MAX_TABLE_COLS];

        if !is_narrow {
            let mut active_min_sum = 0.0f32;
            let mut vis_count = 0usize;
            for (i, def) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
                let show = match width_tier {
                    WidthTier::Wide => true,
                    WidthTier::Medium => def.show_medium,
                    WidthTier::Narrow => false,
                };
                self.col_visible[i] = show;
                if show {
                    active_min_sum += def.min_w;
                    vis_count += 1;
                }
            }
            let gap_total = sp.xs.0 * (vis_count.saturating_sub(1) as f32);
            let target_w = if width_tier == WidthTier::Wide {
                (active_min_sum + gap_total).max(usable_w)
            } else {
                usable_w
            };
            let extra = (target_w - active_min_sum - gap_total).max(0.0);
            let scale = if width_tier == WidthTier::Medium && active_min_sum + gap_total > usable_w
            {
                ((usable_w - gap_total).max(80.0) / active_min_sum.max(1.0)).min(1.0)
            } else {
                1.0
            };
            let extra_per_col = if vis_count > 0 {
                extra / (vis_count as f32)
            } else {
                0.0
            };
            let mut sum_w = sp.sm.0 * 2.0 + gap_total;
            for (i, def) in self.active_cols.iter().take(MAX_TABLE_COLS).enumerate() {
                if self.col_visible[i] {
                    let w = (def.min_w * scale + extra_per_col).max(40.0);
                    self.col_widths[i] = w;
                    sum_w += w;
                }
            }
            self.total_track_w = if width_tier == WidthTier::Wide {
                sum_w.max(vp_w)
            } else {
                vp_w
            };
        } else {
            self.total_track_w = vp_w;
            self.scroll_x = 0.0;
        }

        let tr = lang.translate();
        let p = theme.palette;
        for (idx, cell) in self.header_cells.iter_mut().enumerate() {
            let show = self.col_visible[idx];
            let w = self.col_widths[idx];
            if cell.last_visible != show || (show && (cell.last_w - w).abs() > 0.5) {
                cell.last_visible = show;
                cell.last_w = w;
                let _ = window.set_layout_style(
                    cell.root,
                    if show {
                        LayoutStyle::default()
                            .relative()
                            .row()
                            .width(px(w))
                            .height(px(HEADER_H_PX))
                            .align_center()
                            .flex_shrink(0.0)
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
            if show && let Some(def) = self.active_cols.get(idx) {
                if cell.last_right_aligned != Some(def.right_aligned) {
                    cell.last_right_aligned = Some(def.right_aligned);
                    let icon_lay = if def.right_aligned {
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(0.0), px(9.0))
                            .size(px(10.0), px(10.0))
                    } else {
                        LayoutStyle::default()
                            .absolute()
                            .inset_right_top(px(0.0), px(9.0))
                            .size(px(10.0), px(10.0))
                    };
                    let _ = window.set_layout_style(cell.sort_icon, icon_lay);
                }
                let align = if def.right_aligned {
                    TextAlign::End
                } else {
                    TextAlign::Start
                };
                let is_sorted = self
                    .active_sort
                    .filter(|s| s.column as usize == idx)
                    .map(|s| s.direction);
                let col = if is_sorted.is_some() {
                    p.accent
                } else {
                    p.text_muted
                };
                cell.label.sync_styled(
                    window,
                    tr.text(def.label_key),
                    single_line_ts(theme, TextRole::Meta, col, align),
                );
                if cell.last_sort != is_sorted {
                    cell.last_sort = is_sorted;
                    match is_sorted {
                        Some(dir) => {
                            let ic = match dir {
                                SortDirection::Asc => IconName::SortAsc,
                                SortDirection::Desc => IconName::SortDesc,
                            };
                            Icon::new(ic).size(px(10.0)).color(p.accent).update_node(
                                window,
                                cell.sort_icon,
                                p.accent,
                            );
                            window.set_motion_scalar(cell.sort_icon, PropertyKind::Opacity, 1.0);
                        }
                        None => {
                            window.set_motion_scalar(cell.sort_icon, PropertyKind::Opacity, 0.0);
                        }
                    }
                }
            }
        }
        self.last_width_tier = Some(width_tier);
        if !is_narrow {
            let kind_has_badge = matches!(
                self.active_kind,
                Some(
                    TableKind::Perps
                        | TableKind::OpenOrders
                        | TableKind::Twap
                        | TableKind::HistoricalOrders
                        | TableKind::Fills
                )
            );
            for slot in &mut self.slots {
                sync_slot_wide_column_layouts(
                    window,
                    theme,
                    slot,
                    &self.active_cols,
                    &self.col_visible,
                    &self.col_widths,
                    kind_has_badge,
                    sp.xs,
                );
            }
        }
    }

    pub fn sync_viewport_and_rows(
        &mut self,
        ctx: &mut UiContext<'_>,
        flash: &mut TickFlashTracker,
        width_tier: WidthTier,
        empty_key: &str,
        now_s: f64,
        lang: &LanguageState,
    ) {
        let is_narrow = width_tier == WidthTier::Narrow;
        let dpr = ctx.window.scale().value();
        let row_h = effective_row_height(
            if is_narrow {
                NARROW_CARD_H_PX
            } else {
                WIDE_ROW_H_PX
            },
            dpr,
        );
        let vp_rect = ctx.window.node_screen_rect(self.viewport);
        let vp_w = if vp_rect.size.width.0 > 1.0 {
            vp_rect.size.width.0
        } else {
            self.viewport_w.max(200.0)
        };
        let vp_h = if vp_rect.size.height.0 > 1.0 {
            vp_rect.size.height.0
        } else {
            self.viewport_h.max(120.0)
        };

        let total_rows = self.projected_indices.len();
        self.content_h = (total_rows as f32) * row_h;
        let max_y = (self.content_h - vp_h).max(0.0);
        self.scroll_y = clamp_f32(self.scroll_y, 0.0, max_y);
        let max_x = (self.total_track_w - vp_w).max(0.0);
        self.scroll_x = clamp_f32(self.scroll_x, 0.0, max_x);

        self.v_scrollbar
            .sync(ctx.window, vp_h, self.content_h, self.scroll_y);
        self.h_scrollbar
            .sync(ctx.window, vp_w, self.total_track_w, self.scroll_x);
        ctx.window
            .set_motion_scalar(self.header_track, PropertyKind::TranslateX, -self.scroll_x);

        let needed = compute_visible_pool_count(vp_h, row_h, 2, 28);
        if self.slots.len() < needed {
            bump_counter(|c| c.table_rebuilds += 1);
            while self.slots.len() < needed {
                self.slots.push(mount_table_row_slot(
                    ctx,
                    self.viewport,
                    &self.actions,
                    &self.dispatcher,
                ));
            }
            self.pool.ensure_capacity(self.slots.len());
        }

        let show_empty = total_rows == 0;
        if self.empty_visible != show_empty {
            self.empty_visible = show_empty;
            ctx.window.set_motion_scalar(
                self.empty_label.node(),
                PropertyKind::Opacity,
                if show_empty { 1.0 } else { 0.0 },
            );
        }
        if show_empty {
            self.empty_label.sync_text(ctx.window, lang.text(empty_key));
            self.pool.clear();
            for slot in &mut self.slots {
                hide_table_slot(ctx.window, slot);
            }
            return;
        }

        let first =
            ((self.scroll_y / row_h).floor().max(0.0) as usize).min(total_rows.saturating_sub(1));
        let vis_count = ((vp_h / row_h).ceil() as usize + 2).min(self.slots.len());
        let end = (first + vis_count).min(total_rows);

        self.prev_flash_keys.clear();
        for slot in &self.slots {
            self.prev_flash_keys.push(slot.last_key);
        }

        self.pool.reconcile(
            self.projected_indices[first..end]
                .iter()
                .map(|&idx| self.rows[idx as usize].key),
        );

        for &vac in self.pool.vacated() {
            hide_table_slot(ctx.window, &mut self.slots[vac]);
        }

        let theme_arc = std::sync::Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let sp = theme.spacing;
        let p = theme.palette;

        for binding in self.pool.bindings() {
            let row_idx = self.projected_indices[first + binding.visible_index] as usize;
            let row = &self.rows[row_idx];
            let slot = &mut self.slots[binding.slot];
            let y = ((first + binding.visible_index) as f32) * row_h - self.scroll_y;

            if !slot.visible || (slot.last_y - y).abs() > 0.05 {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::TranslateY, y);
                slot.last_y = y;
            }
            if !slot.visible {
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_pointer_transparent(slot.root, false);
                ctx.window.set_a11y_hidden(slot.root, false);
                ctx.window.set_focus_policy(slot.root, FocusPolicy::TabStop);
                slot.visible = true;
            }

            if slot.last_narrow != is_narrow {
                slot.last_narrow = is_narrow;
                let _ = ctx.window.set_layout_style(
                    slot.root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .row()
                        .width_percent(1.0)
                        .height(px(if is_narrow {
                            NARROW_CARD_H_PX
                        } else {
                            WIDE_ROW_H_PX
                        }))
                        .align_center()
                        .overflow_hidden(),
                );
                let _ = ctx.window.set_layout_style(
                    slot.wide_row,
                    if is_narrow {
                        LayoutStyle::default().display_none()
                    } else {
                        LayoutStyle::default()
                            .row()
                            .height_percent(1.0)
                            .align_center()
                            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                            .gap(sp.xs, px(0.0))
                    },
                );
                let _ = ctx.window.set_layout_style(
                    slot.narrow_row,
                    if is_narrow {
                        LayoutStyle::default()
                            .row()
                            .fill()
                            .align_center()
                            .justify_between()
                            .padding(LogicalEdges::xy(sp.sm, sp.xs))
                            .gap(sp.sm, px(0.0))
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }

            *slot.bound_key.borrow_mut() = Some(row.key);
            slot.last_key = Some(row.key);

            let kind_has_badge = matches!(
                self.active_kind,
                Some(
                    TableKind::Perps
                        | TableKind::OpenOrders
                        | TableKind::Twap
                        | TableKind::HistoricalOrders
                        | TableKind::Fills
                )
            );

            if is_narrow {
                if let Some(bt) = &row.badge_text {
                    if !slot.last_narrow_badge_vis {
                        slot.last_narrow_badge_vis = true;
                        ctx.window.set_motion_scalar(
                            slot.narrow_badge_root,
                            PropertyKind::Opacity,
                            1.0,
                        );
                    }
                    sync_pill_badge(
                        ctx.window,
                        theme,
                        slot.narrow_badge_root,
                        &mut slot.narrow_badge_text,
                        &mut slot.last_narrow_badge_tone,
                        bt.clone(),
                        row.badge_tone,
                    );
                } else if slot.last_narrow_badge_vis {
                    slot.last_narrow_badge_vis = false;
                    ctx.window.set_motion_scalar(
                        slot.narrow_badge_root,
                        PropertyKind::Opacity,
                        0.0,
                    );
                }
                slot.narrow_primary.sync_styled(
                    ctx.window,
                    row.narrow_primary.clone(),
                    single_line_ts(
                        theme,
                        TextRole::ControlLabel,
                        p.text_primary,
                        TextAlign::Start,
                    ),
                );
                slot.narrow_secondary.sync_styled(
                    ctx.window,
                    row.narrow_secondary.clone(),
                    single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
                );
                slot.narrow_right_top.sync_styled(
                    ctx.window,
                    row.narrow_right_top.clone(),
                    single_line_ts(
                        theme,
                        TextRole::NumericCompact,
                        row.narrow_right_tone.color(theme),
                        TextAlign::End,
                    ),
                );
                slot.narrow_right_bot.sync_styled(
                    ctx.window,
                    row.narrow_right_bot.clone(),
                    single_line_ts(
                        theme,
                        TextRole::NumericCompact,
                        p.text_muted,
                        TextAlign::End,
                    ),
                );
            } else {
                ctx.window.set_motion_scalar(
                    slot.wide_row,
                    PropertyKind::TranslateX,
                    -self.scroll_x,
                );
                sync_slot_wide_column_layouts(
                    ctx.window,
                    theme,
                    slot,
                    &self.active_cols,
                    &self.col_visible,
                    &self.col_widths,
                    kind_has_badge,
                    sp.xs,
                );
                if kind_has_badge {
                    if let Some(bt) = &row.badge_text {
                        if !slot.last_wide_badge_vis {
                            slot.last_wide_badge_vis = true;
                            ctx.window.set_motion_scalar(
                                slot.wide_badge_root,
                                PropertyKind::Opacity,
                                1.0,
                            );
                        }
                        sync_pill_badge(
                            ctx.window,
                            theme,
                            slot.wide_badge_root,
                            &mut slot.wide_badge_text,
                            &mut slot.last_wide_badge_tone,
                            bt.clone(),
                            row.badge_tone,
                        );
                    } else if slot.last_wide_badge_vis {
                        slot.last_wide_badge_vis = false;
                        ctx.window.set_motion_scalar(
                            slot.wide_badge_root,
                            PropertyKind::Opacity,
                            0.0,
                        );
                    }
                }
                for col_idx in 0..MAX_TABLE_COLS {
                    let vis = self.col_visible[col_idx];
                    if vis {
                        let def = self.active_cols.get(col_idx);
                        let role = if def.is_some_and(|d| d.is_numeric) {
                            TextRole::NumericCompact
                        } else {
                            TextRole::CompactLabel
                        };
                        let align = if def.is_some_and(|d| d.right_aligned) {
                            TextAlign::End
                        } else {
                            TextAlign::Start
                        };
                        let col = row.tones[col_idx].color(theme);
                        slot.wide_cells[col_idx].sync_styled(
                            ctx.window,
                            row.cells[col_idx].clone(),
                            single_line_ts(theme, role, col, align),
                        );
                    }
                }
            }
        }

        self.vis_flash_keys.clear();
        for slot in &self.slots {
            self.vis_flash_keys.push(slot.last_key);
        }
        let reduce_motion = ctx.window.reduce_motion() || theme.config.reduce_motion;
        flash.reconcile_slots(
            &self.vis_flash_keys,
            &self.prev_flash_keys,
            now_s,
            reduce_motion,
            &mut self.flash_actions,
        );
        for (slot, &action) in self.slots.iter().zip(self.flash_actions.iter()) {
            apply_flash_action(ctx.window, slot.flash_bar, theme, action);
        }
    }

    pub fn sync_hover_card(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        key: Option<RowKey>,
        point: Option<LogicalPoint>,
    ) {
        let Some(rk) = key else {
            self.last_hovered_key = None;
            self.hover_card.hide(window, theme);
            return;
        };
        let Some(pos) = point else {
            self.last_hovered_key = None;
            self.hover_card.hide(window, theme);
            return;
        };
        if self.last_hovered_key != Some(rk) {
            if let Some(row) = self.rows.iter().find(|r| r.key == rk) {
                self.last_hovered_key = Some(rk);
                self.hc_title.sync_text(window, row.hover_title.clone());
                for (slot, (lbl, val)) in self.hc_fields.iter_mut().zip(row.hover_fields.iter()) {
                    let show = !lbl.is_empty();
                    if slot.visible != show {
                        slot.visible = show;
                        let _ = window.set_layout_style(
                            slot.row,
                            if show {
                                LayoutStyle::default()
                                    .row()
                                    .width_percent(1.0)
                                    .justify_between()
                                    .gap(theme.spacing.sm, px(0.0))
                            } else {
                                LayoutStyle::default().display_none()
                            },
                        );
                    }
                    if show {
                        slot.label.sync_text(window, lbl.clone());
                        slot.value.sync_text(window, val.clone());
                    }
                }
            } else {
                self.last_hovered_key = None;
                self.hover_card.hide(window, theme);
                return;
            }
        }
        self.hover_card.show_at_point(window, pos, None, theme);
    }

    pub fn on_theme_or_locale(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.last_layout_sig = 0;
        let p = theme.palette;
        let tr = lang.translate();
        self.staking_staked_lbl.sync_styled(
            window,
            tr.text("widget.hyperliquid_wallet.positions.staked_hype"),
            single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        );
        self.staking_pending_lbl.sync_styled(
            window,
            tr.text("widget.hyperliquid_wallet.positions.pending_unstake"),
            single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        );
        self.staking_rewards_lbl.sync_styled(
            window,
            tr.text("widget.hyperliquid_wallet.positions.delegation_rewards"),
            single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start),
        );
        let _ = window.set_visual_style(
            self.header_divider,
            VisualStyle::default().with_background(p.divider),
        );
        self.v_scrollbar.sync_theme(window, theme);
        self.h_scrollbar.sync_theme(window, theme);
        self.hover_card.apply_theme(window, theme);
        self.hc_title.invalidate_style();
        for f in &mut self.hc_fields {
            f.label.invalidate_style();
            f.value.invalidate_style();
        }
        for slot in &mut self.slots {
            slot.wide_badge_text.invalidate_style();
            slot.last_wide_badge_tone = None;
            slot.narrow_badge_text.invalidate_style();
            slot.last_narrow_badge_tone = None;
            for c in &mut slot.wide_cells {
                c.invalidate_style();
            }
            slot.narrow_primary.invalidate_style();
            slot.narrow_secondary.invalidate_style();
            slot.narrow_right_top.invalidate_style();
            slot.narrow_right_bot.invalidate_style();
        }
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.hover_card.unmount(window);
    }
}

fn mount_staking_chip(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    lbl_ts: &ui::text::shaper::TextStyle,
    val_ts: &ui::text::shaper::TextStyle,
) -> (FixedBoxText, FixedBoxText) {
    let col = mount_box_plain(
        ctx,
        parent,
        LayoutStyle::default().column().gap(px(0.0), px(1.0)),
    );
    let ln = ctx.mount_text_styled(col, label.clone(), lbl_ts.clone(), LayoutStyle::default());
    let vn = ctx.mount_text_styled(
        col,
        SmolStr::new_static("—"),
        val_ts.clone(),
        LayoutStyle::default(),
    );
    (
        FixedBoxText::new(ln, label, lbl_ts),
        FixedBoxText::new(vn, SmolStr::new_static("—"), val_ts),
    )
}

fn mount_table_row_slot(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) -> TableRowSlot {
    let theme_arc = std::sync::Arc::clone(&ctx.theme);
    let theme: &Theme = &theme_arc;
    let (p, sp) = (theme.palette, theme.spacing);

    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .row()
            .width_percent(1.0)
            .height(px(WIDE_ROW_H_PX))
            .align_center()
            .overflow_hidden(),
        VisualStyle::default().with_radius(theme.radius.base),
    );
    configure_interactive(
        ctx,
        root,
        accesskit::Role::Row,
        SmolStr::new_static(""),
        None,
        false,
        Cursor::Pointer,
    );
    ctx.window.set_state_style(
        root,
        NodeStateStyle::default()
            .with_rest(StateStyleTarget::default().with_fill(Color::TRANSPARENT))
            .with_hover(StateStyleTarget::default().with_fill(p.hover_veil))
            .with_pressed(StateStyleTarget::default().with_fill(p.active_veil)),
    );
    set_pointer_transparent(ctx, root);
    ctx.set_a11y_hidden(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::TranslateY, -10_000.0);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

    let flash_bar = ctx.mount_box(
        root,
        LayoutStyle::default().absolute().inset_all(px(0.0)).fill(),
        VisualStyle::default()
            .with_background(p.market_up)
            .with_radius(theme.radius.base),
    );
    ctx.set_local_layer(flash_bar, LocalLayer::Base);
    set_pointer_transparent(ctx, flash_bar);
    ctx.set_a11y_hidden(flash_bar, true);
    ctx.window
        .set_motion_scalar(flash_bar, PropertyKind::Opacity, 0.0);

    let wide_row = mount_box_plain(
        ctx,
        root,
        LayoutStyle::default()
            .row()
            .height_percent(1.0)
            .align_center()
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .gap(sp.xs, px(0.0)),
    );
    set_pointer_transparent(ctx, wide_row);

    let col0_box = mount_box_plain(ctx, wide_row, LayoutStyle::default().display_none());
    set_pointer_transparent(ctx, col0_box);

    let cell_ts = single_line_ts(
        theme,
        TextRole::CompactLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let col0_text_n = ctx.mount_text_styled(
        col0_box,
        SmolStr::new_static(" "),
        cell_ts.clone(),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .height(px(16.0)),
    );
    set_pointer_transparent(ctx, col0_text_n);

    let (wide_badge_root, wide_badge_text) = mount_pill_badge(ctx, col0_box, theme);
    ctx.set_layout_style(wide_badge_root, LayoutStyle::default().display_none());

    let mut cell_opt: [Option<FixedBoxText>; MAX_TABLE_COLS] = [const { None }; MAX_TABLE_COLS];
    cell_opt[0] = Some(FixedBoxText::new(
        col0_text_n,
        SmolStr::new_static(" "),
        &cell_ts,
    ));
    for slot_cell in &mut cell_opt[1..MAX_TABLE_COLS] {
        let n = ctx.mount_text_styled(
            wide_row,
            SmolStr::new_static(" "),
            cell_ts.clone(),
            LayoutStyle::default().display_none(),
        );
        set_pointer_transparent(ctx, n);
        *slot_cell = Some(FixedBoxText::new(n, SmolStr::new_static(" "), &cell_ts));
    }
    let wide_cells: [FixedBoxText; MAX_TABLE_COLS] = cell_opt.map(|o| o.expect("table cell"));

    let narrow_row = mount_box_plain(ctx, root, LayoutStyle::default().display_none());
    set_pointer_transparent(ctx, narrow_row);

    let n_left = mount_box_plain(
        ctx,
        narrow_row,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_width(px(0.0))
            .gap(px(0.0), px(2.0)),
    );
    let n_left_top = mount_box_plain(
        ctx,
        n_left,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(sp.xs, px(0.0))
            .min_width(px(0.0)),
    );
    let (narrow_badge_root, narrow_badge_text) = mount_pill_badge(ctx, n_left_top, theme);
    let np_ts = single_line_ts(
        theme,
        TextRole::ControlLabel,
        p.text_primary,
        TextAlign::Start,
    );
    let np_n = ctx.mount_text_styled(
        n_left_top,
        SmolStr::new_static(""),
        np_ts.clone(),
        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
    );
    let ns_ts = single_line_ts(theme, TextRole::Meta, p.text_muted, TextAlign::Start);
    let ns_n = ctx.mount_text_styled(
        n_left,
        SmolStr::new_static(""),
        ns_ts.clone(),
        LayoutStyle::default().width_percent(1.0),
    );

    let n_right = mount_box_plain(
        ctx,
        narrow_row,
        LayoutStyle::default()
            .column()
            .width(px(116.0))
            .flex_shrink(0.0)
            .gap(px(0.0), px(2.0)),
    );
    let nrt_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_primary,
        TextAlign::End,
    );
    let nrt_n = ctx.mount_text_styled(
        n_right,
        SmolStr::new_static(""),
        nrt_ts.clone(),
        LayoutStyle::default().width(px(116.0)),
    );
    let nrb_ts = single_line_ts(
        theme,
        TextRole::NumericCompact,
        p.text_muted,
        TextAlign::End,
    );
    let nrb_n = ctx.mount_text_styled(
        n_right,
        SmolStr::new_static(""),
        nrb_ts.clone(),
        LayoutStyle::default().width(px(116.0)),
    );

    let bound_key: Rc<RefCell<Option<RowKey>>> = Rc::new(RefCell::new(None));
    let bk_ev = Rc::clone(&bound_key);
    let a_ev = Rc::clone(actions);
    let d_ev = dispatcher.clone();
    ctx.window.on_event(root, EventPhase::Target, move |ev, _| {
        match ev.event {
            RoutedEvent::PointerEnter { position } | RoutedEvent::PointerMove { position, .. } => {
                if let Some(key) = *bk_ev.borrow() {
                    push_action(
                        &a_ev,
                        &d_ev,
                        ViewAction::TableHoverState {
                            key: Some(key),
                            point: Some(position),
                            inside_table: true,
                        },
                    );
                }
            }
            RoutedEvent::PointerDown {
                button: PointerButton::Secondary,
                position,
                ..
            } => {
                if let Some(key) = *bk_ev.borrow() {
                    push_action(
                        &a_ev,
                        &d_ev,
                        ViewAction::TableRowContextMenu { key, pos: position },
                    );
                    return Propagation::Stop;
                }
            }
            _ if is_activate(&ev.event) => {
                if let Some(key) = *bk_ev.borrow() {
                    push_action(&a_ev, &d_ev, ViewAction::TableRowClick(key));
                    return Propagation::Stop;
                }
            }
            _ => {}
        }
        Propagation::Continue
    });

    TableRowSlot {
        root,
        flash_bar,
        wide_row,
        col0_box,
        wide_badge_root,
        wide_badge_text,
        wide_cells,
        narrow_row,
        narrow_badge_root,
        narrow_badge_text,
        narrow_primary: FixedBoxText::new(np_n, SmolStr::new_static(""), &np_ts),
        narrow_secondary: FixedBoxText::new(ns_n, SmolStr::new_static(""), &ns_ts),
        narrow_right_top: FixedBoxText::new(nrt_n, SmolStr::new_static(""), &nrt_ts),
        narrow_right_bot: FixedBoxText::new(nrb_n, SmolStr::new_static(""), &nrb_ts),
        bound_key,
        visible: false,
        last_y: -10_000.0,
        last_narrow: false,
        last_key: None,
        last_col_widths: [0.0; MAX_TABLE_COLS],
        last_col_vis: [false; MAX_TABLE_COLS],
        last_kind_has_badge: None,
        last_wide_badge_vis: false,
        last_wide_badge_tone: None,
        last_narrow_badge_vis: false,
        last_narrow_badge_tone: None,
    }
}

fn pill_badge_colors(theme: &Theme, tone: BadgeTone) -> (Color, Color) {
    let p = theme.palette;
    match tone {
        BadgeTone::Neutral => (p.text_secondary, p.control),
        BadgeTone::Accent => (p.accent, p.accent_soft),
        BadgeTone::Success => (p.success, p.success_soft),
        BadgeTone::Up => (p.market_up, p.market_up_soft),
        BadgeTone::Down => (p.market_down, p.market_down_soft),
        BadgeTone::Warning => (p.warning, p.warning_soft),
        BadgeTone::Danger => (p.danger, p.danger_soft),
        BadgeTone::Info => (p.info, p.info_soft),
    }
}

fn mount_pill_badge(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    theme: &Theme,
) -> (NodeId, FixedBoxText) {
    let (fg, bg) = pill_badge_colors(theme, BadgeTone::Neutral);
    let root = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width(px(40.0))
            .height(px(16.0))
            .align_center()
            .justify_center()
            .flex_shrink(0.0)
            .overflow_hidden(),
        VisualStyle::default()
            .with_background(bg)
            .with_radius(theme.radius.base),
    );
    set_pointer_transparent(ctx, root);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
    let ts = single_line_ts(theme, TextRole::CompactLabel, fg, TextAlign::Center);
    let tn = ctx.mount_text_styled(
        root,
        SmolStr::new_static(" "),
        ts.clone(),
        LayoutStyle::default()
            .width(px(36.0))
            .height(px(14.0))
            .flex_shrink(0.0),
    );
    set_pointer_transparent(ctx, tn);
    (root, FixedBoxText::new(tn, SmolStr::new_static(" "), &ts))
}

fn sync_slot_wide_column_layouts(
    window: &mut Window,
    theme: &Theme,
    slot: &mut TableRowSlot,
    active_cols: &[TableColDef],
    col_visible: &[bool; MAX_TABLE_COLS],
    col_widths: &[f32; MAX_TABLE_COLS],
    kind_has_badge: bool,
    gap_xs: ui::math::LogicalPx,
) {
    if slot.last_kind_has_badge != Some(kind_has_badge) {
        slot.last_kind_has_badge = Some(kind_has_badge);
        let _ = window.set_layout_style(
            slot.wide_badge_root,
            if kind_has_badge {
                LayoutStyle::default()
                    .row()
                    .width(px(40.0))
                    .height(px(16.0))
                    .align_center()
                    .justify_center()
                    .flex_shrink(0.0)
                    .overflow_hidden()
            } else {
                LayoutStyle::default().display_none()
            },
        );
    }
    for col_idx in 0..MAX_TABLE_COLS {
        let vis = col_visible[col_idx];
        let w = col_widths[col_idx];
        if slot.last_col_vis[col_idx] != vis
            || (vis && (slot.last_col_widths[col_idx] - w).abs() > 0.5)
        {
            slot.last_col_vis[col_idx] = vis;
            slot.last_col_widths[col_idx] = w;
            if col_idx == 0 {
                let _ = window.set_layout_style(
                    slot.col0_box,
                    if vis {
                        LayoutStyle::default()
                            .row()
                            .width(px(w))
                            .height(px(18.0))
                            .align_center()
                            .gap(gap_xs, px(0.0))
                            .flex_shrink(0.0)
                            .overflow_hidden()
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            } else {
                let cell_node = slot.wide_cells[col_idx].node();
                let _ = window.set_layout_style(
                    cell_node,
                    if vis {
                        LayoutStyle::default()
                            .width(px(w))
                            .height(px(16.0))
                            .flex_shrink(0.0)
                    } else {
                        LayoutStyle::default().display_none()
                    },
                );
            }
        }
        if vis {
            let def = active_cols.get(col_idx);
            let role = if def.is_some_and(|d| d.is_numeric) {
                TextRole::NumericCompact
            } else {
                TextRole::CompactLabel
            };
            let align = if def.is_some_and(|d| d.right_aligned) {
                TextAlign::End
            } else {
                TextAlign::Start
            };
            slot.wide_cells[col_idx].prime_style(
                window,
                single_line_ts(theme, role, theme.palette.text_primary, align),
            );
        }
    }
}

fn sync_pill_badge(
    window: &mut Window,
    theme: &Theme,
    root: NodeId,
    text: &mut FixedBoxText,
    last_tone: &mut Option<BadgeTone>,
    label: SmolStr,
    tone: BadgeTone,
) {
    let (fg, bg) = pill_badge_colors(theme, tone);
    if *last_tone != Some(tone) {
        *last_tone = Some(tone);
        let _ = window.set_visual_style(
            root,
            VisualStyle::default()
                .with_background(bg)
                .with_radius(theme.radius.base),
        );
    }
    let ts = single_line_ts(theme, TextRole::CompactLabel, fg, TextAlign::Center);
    text.sync_styled(window, label, ts);
}

fn hide_table_slot(window: &mut Window, slot: &mut TableRowSlot) {
    if !slot.visible {
        return;
    }
    slot.visible = false;
    slot.last_y = -10_000.0;
    slot.last_key = None;
    *slot.bound_key.borrow_mut() = None;
    window.set_motion_scalar(slot.root, PropertyKind::TranslateY, -10_000.0);
    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
    window.set_pointer_transparent(slot.root, true);
    window.set_a11y_hidden(slot.root, true);
    window.set_focus_policy(slot.root, FocusPolicy::None);
}
