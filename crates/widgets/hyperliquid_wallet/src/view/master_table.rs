use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use data_core::address::EvmAddress;
use i18n::locale::Locale;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    app::{LocalLayer, Window},
    color::Color,
    context::UiContext,
    controls::{
        icon::{Icon, IconName},
        row_flash::RowFlashHandle,
        table::{
            action_cells::{IconActionCell, IconActionCellHandle},
            grid::{Table, TableConfig, TableHandle},
            spec::{
                ColumnAlign, ColumnSpec, SortCycle, SortDirection as TableSortDirection,
                TableSortState, apply_column_layout,
            },
            text_cells::{NumericCell, NumericCellHandle},
        },
        text::{RetainedText, RetainedTextHandle, RetainedTextMode},
        virtual_list::{
            HoverOverlay, ListOverlayState, RowBindMeta, RowClickKind, RowSlot, RowSlotHost,
        },
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, Propagation, RoutedEvent},
    math::{LogicalEdges, LogicalPoint, clamp_f32, px, scale_logical_length},
    runtime::types::Dispatcher,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextWrap},
    theme::{IconSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    address_book::{AddressBookDocument, BundleId, ReorderPlacement},
    config::SortDirection,
    engine::{MasterCategory, MasterProjection, MasterRowRef, WalletEngine},
    flash::{SlotFlashAction, apply_row_flash_action},
    format::{format_compact_usd, format_pct, format_short_address, format_signed_compact_usd},
    model::{DetailTarget, MasterSortColumn, RowKey, WalletStreamStatus},
    view::{
        actions::{ActionSink, ViewAction, bump_counter, push_action},
        badge_sync::{META_BADGE_W_PX, StreamBadge, WalletMetaBadges, resolve_account_meta_badges},
    },
    viewport::{MASTER_TABLE_NARROW_BREAKPOINT_PX, MASTER_TABLE_WIDE_BREAKPOINT_PX, WidthTier},
};

pub const MASTER_TABLE_ROW_H_PX: f32 = 40.0;
const HEADER_H_PX: f32 = 28.0;
const ROW_PAD_X_PX: f32 = 8.0;
const COL_GAP_PX: f32 = 6.0;
const PIN_COL_W_PX: f32 = 24.0;
const EQUITY_COL_W_PX: f32 = 88.0;
const UPNL_COL_W_PX: f32 = 84.0;
const STREAM_COL_W_PX: f32 = 56.0;
const MARGIN_COL_W_PX: f32 = 78.0;
const POSITIONS_COL_W_PX: f32 = 56.0;
const CARRY_COL_W_PX: f32 = 80.0;
const SUB_INDENT_X_PX: f32 = 14.0;
const DRAG_THRESHOLD_PX: f32 = 5.0;
const DRAG_INDICATOR_H_PX: f32 = 2.0;

const COL_ID_PIN: &str = "pin";
const COL_ID_NAME: &str = "name";
const COL_ID_EQUITY: &str = "equity";
const COL_ID_UPNL: &str = "upnl";
const COL_ID_STREAM: &str = "stream";
const COL_ID_MARGIN: &str = "margin";
const COL_ID_POSITIONS: &str = "positions";
const COL_ID_CARRY: &str = "carry";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
enum MasterTableCol {
    Pin = 0,
    Name = 1,
    Equity = 2,
    Upnl = 3,
    Stream = 4,
    MarginRisk = 5,
    Positions = 6,
    Carry24h = 7,
}

impl MasterTableCol {
    const ALL: [Self; 8] = [
        Self::Pin,
        Self::Name,
        Self::Equity,
        Self::Upnl,
        Self::Stream,
        Self::MarginRisk,
        Self::Positions,
        Self::Carry24h,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    const fn visible_in_tier(self, tier: WidthTier) -> bool {
        match self {
            Self::Pin | Self::Name | Self::Equity | Self::Upnl => true,
            Self::Stream | Self::MarginRisk | Self::Positions => {
                matches!(tier, WidthTier::Medium | WidthTier::Wide)
            }
            Self::Carry24h => matches!(tier, WidthTier::Wide),
        }
    }

    fn sort_column_from_id(id: &str) -> Option<MasterSortColumn> {
        match id {
            COL_ID_NAME => Some(MasterSortColumn::Name),
            COL_ID_EQUITY => Some(MasterSortColumn::Equity),
            COL_ID_UPNL => Some(MasterSortColumn::Upnl),
            COL_ID_MARGIN => Some(MasterSortColumn::MarginUsage),
            COL_ID_POSITIONS => Some(MasterSortColumn::Positions),
            COL_ID_CARRY => Some(MasterSortColumn::Carry24h),
            _ => None,
        }
    }

    const fn id_for_sort_column(col: MasterSortColumn) -> &'static str {
        match col {
            MasterSortColumn::Name => COL_ID_NAME,
            MasterSortColumn::Equity => COL_ID_EQUITY,
            MasterSortColumn::Upnl => COL_ID_UPNL,
            MasterSortColumn::MarginUsage => COL_ID_MARGIN,
            MasterSortColumn::Positions => COL_ID_POSITIONS,
            MasterSortColumn::Carry24h => COL_ID_CARRY,
        }
    }
}

fn build_columns(lang: &LanguageState) -> Vec<ColumnSpec> {
    let tr = lang.translate();
    vec![
        ColumnSpec::fixed(COL_ID_PIN, "", PIN_COL_W_PX).align(ColumnAlign::Center),
        ColumnSpec::flex(
            COL_ID_NAME,
            tr.text("widget.hyperliquid_wallet.overview.sort_name"),
            2.0,
        )
        .align(ColumnAlign::Start)
        .sortable(true),
        ColumnSpec::fixed(
            COL_ID_EQUITY,
            tr.text("widget.hyperliquid_wallet.overview.col_equity"),
            EQUITY_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            COL_ID_UPNL,
            tr.text("widget.hyperliquid_wallet.overview.col_upnl"),
            UPNL_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true),
        ColumnSpec::fixed(
            COL_ID_STREAM,
            tr.text("widget.hyperliquid_wallet.overview.col_stream"),
            STREAM_COL_W_PX,
        )
        .align(ColumnAlign::Center)
        .min_table_width(MASTER_TABLE_NARROW_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_MARGIN,
            tr.text("widget.hyperliquid_wallet.overview.col_margin_risk"),
            MARGIN_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(MASTER_TABLE_NARROW_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_POSITIONS,
            tr.text("widget.hyperliquid_wallet.overview.col_positions"),
            POSITIONS_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(MASTER_TABLE_NARROW_BREAKPOINT_PX),
        ColumnSpec::fixed(
            COL_ID_CARRY,
            tr.text("widget.hyperliquid_wallet.positions.funding_carry"),
            CARRY_COL_W_PX,
        )
        .align(ColumnAlign::End)
        .sortable(true)
        .min_table_width(MASTER_TABLE_WIDE_BREAKPOINT_PX),
    ]
}

fn col_spec(col: MasterTableCol) -> ColumnSpec {
    match col {
        MasterTableCol::Pin => {
            ColumnSpec::fixed(COL_ID_PIN, "", PIN_COL_W_PX).align(ColumnAlign::Center)
        }
        MasterTableCol::Name => ColumnSpec::flex(COL_ID_NAME, "", 2.0).align(ColumnAlign::Start),
        MasterTableCol::Equity => {
            ColumnSpec::fixed(COL_ID_EQUITY, "", EQUITY_COL_W_PX).align(ColumnAlign::End)
        }
        MasterTableCol::Upnl => {
            ColumnSpec::fixed(COL_ID_UPNL, "", UPNL_COL_W_PX).align(ColumnAlign::End)
        }
        MasterTableCol::Stream => {
            ColumnSpec::fixed(COL_ID_STREAM, "", STREAM_COL_W_PX).align(ColumnAlign::Center)
        }
        MasterTableCol::MarginRisk => {
            ColumnSpec::fixed(COL_ID_MARGIN, "", MARGIN_COL_W_PX).align(ColumnAlign::End)
        }
        MasterTableCol::Positions => {
            ColumnSpec::fixed(COL_ID_POSITIONS, "", POSITIONS_COL_W_PX).align(ColumnAlign::End)
        }
        MasterTableCol::Carry24h => {
            ColumnSpec::fixed(COL_ID_CARRY, "", CARRY_COL_W_PX).align(ColumnAlign::End)
        }
    }
}

fn cell_layout(col: MasterTableCol, tier: WidthTier) -> LayoutStyle {
    if !col.visible_in_tier(tier) {
        return LayoutStyle::default().display_none();
    }
    let mut base = LayoutStyle::default()
        .row()
        .height_percent(1.0)
        .align_center();
    if col == MasterTableCol::Name {
        base = base.overflow_hidden();
    } else if col == MasterTableCol::Stream || col == MasterTableCol::Pin {
        base = base.justify_center();
    }
    apply_column_layout(&col_spec(col), base)
}

fn to_sort_state(col: Option<MasterSortColumn>, dir: SortDirection) -> Option<TableSortState> {
    let col = col?;
    Some(TableSortState {
        column_id: MasterTableCol::id_for_sort_column(col),
        direction: match dir {
            SortDirection::Asc => TableSortDirection::Asc,
            SortDirection::Desc => TableSortDirection::Desc,
        },
    })
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum MasterTableRowKey {
    Section(MasterCategory),
    Bundle(RowKey),
    Wallet(EvmAddress),
    SubAccount { parent: EvmAddress, sub: EvmAddress },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlotLayerMode {
    Unset,
    Section,
    Data,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PinBinding {
    None,
    Bundle(RowKey),
    Wallet(EvmAddress),
}

struct MasterTableBindCtx<'a> {
    book: &'a AddressBookDocument,
    engine: &'a WalletEngine,
    stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    now_ms: i64,
    tier: WidthTier,
    data_rev: u64,
    lang: &'a LanguageState,
    actions: &'a ActionSink,
    dispatcher: &'a Dispatcher,
    bundle_ids: &'a Rc<RefCell<AHashMap<RowKey, BundleId>>>,
}

const fn tier_rank(tier: WidthTier) -> u8 {
    match tier {
        WidthTier::Narrow => 0,
        WidthTier::Medium => 1,
        WidthTier::Wide => 2,
    }
}

struct MasterTableRowSlot {
    row_node: NodeId,
    flash: RowFlashHandle,
    section_layer: NodeId,
    sec_chevron: NodeId,
    sec_title: RetainedTextHandle,
    sec_count: RetainedTextHandle,
    data_layer: NodeId,
    cells: [NodeId; 8],
    pin_action: IconActionCellHandle,
    name_wrap: NodeId,
    color_dot: NodeId,
    name_lbl: RetainedTextHandle,
    expand_btn: IconActionCellHandle,
    meta_badges: WalletMetaBadges,
    secondary_lbl: RetainedTextHandle,
    equity_cell: NumericCellHandle,
    upnl_cell: NumericCellHandle,
    stream_badge: StreamBadge,
    margin_cell: NumericCellHandle,
    positions_cell: NumericCellHandle,
    carry_cell: NumericCellHandle,
    layer_mode: SlotLayerMode,
    last_tier: WidthTier,
    last_item: Option<MasterRowRef>,
    last_data_rev: u64,
    hydrated_tier: u8,
    bound_flash_key: Option<RowKey>,
    prev_flash_key: Option<RowKey>,
    bound_pin: Rc<Cell<PinBinding>>,
    bound_expand: Rc<Cell<Option<EvmAddress>>>,
    action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>>,
    bundle_ids_ref: Rc<RefCell<Option<Rc<RefCell<AHashMap<RowKey, BundleId>>>>>>,
    last_sec_collapsed: Option<bool>,
    last_sec_title: SmolStr,
    last_sec_count: usize,
    last_pin_visible: bool,
    last_pinned: Option<bool>,
    last_pin_locale: Option<Locale>,
    last_dot_visible: bool,
    last_dot_color: Option<Color>,
    last_expand_visible: bool,
    last_expanded: Option<bool>,
    last_expand_locale: Option<Locale>,
    last_indent_x: f32,
    last_sec_offset_x: f32,
    last_a11y_label: SmolStr,
}

impl MasterTableRowSlot {
    fn set_layer_mode(&mut self, window: &mut Window, mode: SlotLayerMode) {
        if self.layer_mode == mode {
            return;
        }
        self.layer_mode = mode;
        let is_sec = mode == SlotLayerMode::Section;
        let is_data = mode == SlotLayerMode::Data;
        let _ =
            window.set_node_opacity_paint_only(self.section_layer, if is_sec { 1.0 } else { 0.0 });
        window.set_pointer_transparent(self.section_layer, !is_sec);
        window.set_a11y_hidden(self.section_layer, !is_sec);
        let _ =
            window.set_node_opacity_paint_only(self.data_layer, if is_data { 1.0 } else { 0.0 });
        window.set_pointer_transparent(self.data_layer, !is_data);
        window.set_a11y_hidden(self.data_layer, !is_data);
    }

    fn set_pin_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_pin_visible == visible {
            return;
        }
        self.last_pin_visible = visible;
        let root = self.pin_action.root();
        let _ = window.set_node_opacity_paint_only(root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(root, !visible);
        window.set_a11y_hidden(root, !visible);
    }

    fn set_expand_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_expand_visible == visible {
            return;
        }
        self.last_expand_visible = visible;
        let root = self.expand_btn.root();
        let _ = window.set_node_opacity_paint_only(root, if visible { 1.0 } else { 0.0 });
        window.set_pointer_transparent(root, !visible);
        window.set_a11y_hidden(root, !visible);
    }

    fn set_dot_visible(&mut self, window: &mut Window, visible: bool) {
        if self.last_dot_visible == visible {
            return;
        }
        self.last_dot_visible = visible;
        let _ = window.set_node_opacity_paint_only(self.color_dot, if visible { 1.0 } else { 0.0 });
    }

    fn set_indent(&mut self, window: &mut Window, x: f32) {
        if (self.last_indent_x - x).abs() > 0.05 {
            self.last_indent_x = x;
            window.set_motion_scalar(self.name_wrap, PropertyKind::TranslateX, x);
        }
    }

    fn set_secondary_offset(&mut self, window: &mut Window, badge_count: usize) {
        let gap = 4.0f32;
        let target_x = match badge_count {
            0 => 0.0,
            1 => META_BADGE_W_PX + gap,
            _ => (META_BADGE_W_PX + gap) * 2.0,
        };
        if (self.last_sec_offset_x - target_x).abs() > 0.05 {
            self.last_sec_offset_x = target_x;
            window.set_motion_scalar(
                self.secondary_lbl.node(),
                PropertyKind::TranslateX,
                target_x,
            );
        }
    }

    fn sync_pin_visual(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        pinned: bool,
        locale: Locale,
        tr: &i18n::translate::Translate,
    ) {
        if self.last_pinned == Some(pinned) && self.last_pin_locale == Some(locale) {
            return;
        }
        self.last_pinned = Some(pinned);
        self.last_pin_locale = Some(locale);
        let p = theme.palette;
        let icon = if pinned {
            IconName::PinFill
        } else {
            IconName::Pin
        };
        self.pin_action.set_icon(window, icon, theme);
        self.pin_action.set_active(window, pinned, theme);
        let custom = (!pinned).then(|| p.text_dim.with_opacity(0.35));
        self.pin_action.set_color(window, custom, theme);
        let tip = tr.text(if pinned {
            "widget.hyperliquid_wallet.context.unpin_wallet"
        } else {
            "widget.hyperliquid_wallet.context.pin_wallet"
        });
        window.set_tooltip(self.pin_action.root(), Some(tip.clone()));
        window.set_a11y_label(self.pin_action.root(), tip);
    }

    fn sync_expand_visual(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        expanded: bool,
        locale: Locale,
        tr: &i18n::translate::Translate,
    ) {
        if self.last_expanded == Some(expanded) && self.last_expand_locale == Some(locale) {
            return;
        }
        self.last_expanded = Some(expanded);
        self.last_expand_locale = Some(locale);
        let icon = if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        self.expand_btn.set_icon(window, icon, theme);
        let tip = tr.text(if expanded {
            "widget.hyperliquid_wallet.overview.collapse_subs"
        } else {
            "widget.hyperliquid_wallet.overview.expand_subs"
        });
        window.set_tooltip(self.expand_btn.root(), Some(tip.clone()));
        window.set_a11y_label(self.expand_btn.root(), tip);
    }
}

impl RowSlot for MasterTableRowSlot {
    type Item<'a> = MasterRowRef;
    type Context<'a> = MasterTableBindCtx<'a>;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        bump_counter(|c| c.master_table_rebuilds += 1);
        let p = ctx.theme.palette;
        let sp = ctx.theme.spacing;
        ctx.set_cursor(host.row_node, Cursor::Pointer);

        let flash =
            RowFlashHandle::mount_overlay(ctx, host.backdrop_slot.flash_host, Color::TRANSPARENT);

        let section_layer = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
                .align_center()
                .gap(px(COL_GAP_PX), px(0.0)),
            VisualStyle::default().with_background(p.section_card),
        );
        let _ = ctx.window.set_node_opacity_paint_only(section_layer, 0.0);
        ctx.window.set_pointer_transparent(section_layer, true);
        ctx.set_a11y_hidden(section_layer, true);

        let sec_chevron = Icon::new(IconName::ChevronDown)
            .icon_size(IconSize::Xs)
            .color(p.text_muted)
            .mount(ctx, section_layer);
        ctx.window.set_pointer_transparent(sec_chevron, true);

        let sec_title = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::SectionTitle,
            p.text_secondary,
        )
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(LayoutStyle::default().flex_shrink(1.0).min_width(px(0.0)))
        .mount(ctx, section_layer, "");

        let sec_count = RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
            .tabular(true)
            .wrap(TextWrap::NoWrap)
            .overflow(TextOverflow::Clip)
            .max_lines(Some(1))
            .pointer_transparent(true)
            .layout(LayoutStyle::default().flex_shrink(0.0))
            .mount(ctx, section_layer, "");

        let data_layer = ctx.mount_box(
            host.row_node,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_all(px(0.0))
                .padding(LogicalEdges::xy(px(ROW_PAD_X_PX), px(0.0)))
                .align_center()
                .gap(px(COL_GAP_PX), px(0.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(data_layer, true);

        let initial_tier = WidthTier::Wide;
        let cells = std::array::from_fn(|i| {
            let col = MasterTableCol::ALL[i];
            let cell = ctx.mount_box(
                data_layer,
                cell_layout(col, initial_tier),
                VisualStyle::default(),
            );
            ctx.window.set_pointer_transparent(cell, true);
            cell
        });

        let bound_pin = Rc::new(Cell::new(PinBinding::None));
        let bound_expand: Rc<Cell<Option<EvmAddress>>> = Rc::new(Cell::new(None));
        let action_ctx: Rc<RefCell<Option<(ActionSink, Dispatcher)>>> = Rc::new(RefCell::new(None));
        let bundle_ids_ref: Rc<RefCell<Option<Rc<RefCell<AHashMap<RowKey, BundleId>>>>>> =
            Rc::new(RefCell::new(None));

        let bp_cb = Rc::clone(&bound_pin);
        let ac_cb = Rc::clone(&action_ctx);
        let bi_cb = Rc::clone(&bundle_ids_ref);
        let pin_action = IconActionCell::new(IconName::Pin, "Pin")
            .icon_size(IconSize::Xs)
            .size(px(22.0))
            .mount_with(ctx, cells[MasterTableCol::Pin.index()], move || {
                let Some((actions, dispatcher)) = ac_cb.borrow().as_ref().cloned() else {
                    return;
                };
                match bp_cb.get() {
                    PinBinding::None => {}
                    PinBinding::Wallet(addr) => {
                        push_action(&actions, &dispatcher, ViewAction::TogglePinWallet(addr));
                    }
                    PinBinding::Bundle(rk) => {
                        if let Some(map_rc) = bi_cb.borrow().as_ref()
                            && let Some(bid) = map_rc.borrow().get(&rk).cloned()
                        {
                            push_action(&actions, &dispatcher, ViewAction::TogglePinBundle(bid));
                        }
                    }
                }
            });

        let name_wrap = ctx.mount_box(
            cells[MasterTableCol::Name.index()],
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .height_percent(1.0)
                .justify_center()
                .gap(px(0.0), px(2.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_wrap, true);

        let name_line1 = ctx.mount_box(
            name_wrap,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(18.0))
                .align_center()
                .gap(sp.xs, px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_line1, true);

        let color_dot = ctx.mount_box(
            name_line1,
            LayoutStyle::default()
                .size(px(6.0), px(6.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.accent)
                .with_radius(ctx.theme.radius.pill),
        );
        ctx.window.set_pointer_transparent(color_dot, true);
        ctx.set_a11y_hidden(color_dot, true);

        let name_lbl = RetainedText::new(
            RetainedTextMode::FixedBox,
            TextRole::ControlLabel,
            p.text_primary,
        )
        .align(TextAlign::Start)
        .wrap(TextWrap::NoWrap)
        .overflow(TextOverflow::Ellipsis)
        .max_lines(Some(1))
        .pointer_transparent(true)
        .layout(
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_width(px(0.0)),
        )
        .mount(ctx, name_line1, "");

        let be_cb = Rc::clone(&bound_expand);
        let ae_cb = Rc::clone(&action_ctx);
        let expand_btn = IconActionCell::new(IconName::ChevronRight, "Expand")
            .icon_size(IconSize::Xs)
            .size(px(18.0))
            .mount_with(ctx, name_line1, move || {
                if let Some(addr) = be_cb.get()
                    && let Some((actions, dispatcher)) = ae_cb.borrow().as_ref()
                {
                    push_action(actions, dispatcher, ViewAction::ToggleSubExpand(addr));
                }
            });
        let _ = ctx
            .window
            .set_node_opacity_paint_only(expand_btn.root(), 0.0);
        ctx.window.set_pointer_transparent(expand_btn.root(), true);
        ctx.set_a11y_hidden(expand_btn.root(), true);

        let name_line2 = ctx.mount_box(
            name_wrap,
            LayoutStyle::default()
                .relative()
                .row()
                .width_percent(1.0)
                .height(px(16.0))
                .align_center()
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(name_line2, true);

        let meta_host = ctx.mount_box(
            name_line2,
            LayoutStyle::default()
                .row()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .height(px(16.0))
                .align_center(),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(meta_host, true);
        let meta_badges = WalletMetaBadges::mount(ctx, meta_host);

        let secondary_lbl =
            RetainedText::new(RetainedTextMode::FixedBox, TextRole::Meta, p.text_muted)
                .tabular(true)
                .align(TextAlign::Start)
                .wrap(TextWrap::NoWrap)
                .overflow(TextOverflow::Ellipsis)
                .max_lines(Some(1))
                .pointer_transparent(true)
                .layout(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .width_percent(1.0)
                        .height(px(16.0)),
                )
                .mount(ctx, name_line2, "");

        let equity_cell = NumericCell::new(p.text_primary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[MasterTableCol::Equity.index()], "—");

        let upnl_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::Numeric)
            .align(TextAlign::End)
            .mount(ctx, cells[MasterTableCol::Upnl.index()], "—");

        let stream_badge = StreamBadge::mount(ctx, cells[MasterTableCol::Stream.index()]);

        let margin_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .mount(ctx, cells[MasterTableCol::MarginRisk.index()], "—");

        let positions_cell = NumericCell::new(p.text_secondary)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .mount(ctx, cells[MasterTableCol::Positions.index()], "0");

        let carry_cell = NumericCell::new(p.text_muted)
            .role(TextRole::NumericCompact)
            .align(TextAlign::End)
            .mount(ctx, cells[MasterTableCol::Carry24h.index()], "—");

        Self {
            row_node: host.row_node,
            flash,
            section_layer,
            sec_chevron,
            sec_title,
            sec_count,
            data_layer,
            cells,
            pin_action,
            name_wrap,
            color_dot,
            name_lbl,
            expand_btn,
            meta_badges,
            secondary_lbl,
            equity_cell,
            upnl_cell,
            stream_badge,
            margin_cell,
            positions_cell,
            carry_cell,
            layer_mode: SlotLayerMode::Unset,
            last_tier: initial_tier,
            last_item: None,
            last_data_rev: 0,
            hydrated_tier: 0,
            bound_flash_key: None,
            prev_flash_key: None,
            bound_pin,
            bound_expand,
            action_ctx,
            bundle_ids_ref,
            last_sec_collapsed: None,
            last_sec_title: SmolStr::default(),
            last_sec_count: usize::MAX,
            last_pin_visible: true,
            last_pinned: None,
            last_pin_locale: None,
            last_dot_visible: true,
            last_dot_color: None,
            last_expand_visible: false,
            last_expanded: None,
            last_expand_locale: None,
            last_indent_x: 0.0,
            last_sec_offset_x: 0.0,
            last_a11y_label: SmolStr::default(),
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        if self.action_ctx.borrow().is_none() {
            *self.action_ctx.borrow_mut() =
                Some((Rc::clone(user.actions), user.dispatcher.clone()));
            *self.bundle_ids_ref.borrow_mut() = Some(Rc::clone(user.bundle_ids));
        }

        let theme_arc = Arc::clone(&ctx.theme);
        let theme: &Theme = &theme_arc;
        let p = theme.palette;
        let tr = user.lang.translate();
        let locale = user.lang.current();

        if self.last_tier != user.tier {
            let prev = self.last_tier;
            self.last_tier = user.tier;
            for col in MasterTableCol::ALL {
                if col.visible_in_tier(prev) != col.visible_in_tier(user.tier) {
                    let _ = ctx
                        .window
                        .set_layout_style(self.cells[col.index()], cell_layout(col, user.tier));
                }
            }
        }

        let need_rank = tier_rank(user.tier);
        if self.last_item == Some(item)
            && self.last_data_rev == user.data_rev
            && self.hydrated_tier >= need_rank
        {
            return;
        }
        let same_row_same_rev = self.last_item == Some(item) && self.last_data_rev == user.data_rev;
        self.last_item = Some(item);
        self.last_data_rev = user.data_rev;
        self.hydrated_tier = if same_row_same_rev {
            self.hydrated_tier.max(need_rank)
        } else {
            need_rank
        };

        match item {
            MasterRowRef::SectionHeader {
                category,
                count,
                collapsed,
            } => {
                self.bound_flash_key = None;
                self.bound_pin.set(PinBinding::None);
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, SlotLayerMode::Section);
                if self.last_sec_collapsed != Some(collapsed) {
                    self.last_sec_collapsed = Some(collapsed);
                    let icon = if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    };
                    Icon::new(icon)
                        .icon_size(IconSize::Xs)
                        .color(p.text_muted)
                        .update_node(ctx.window, self.sec_chevron, p.text_muted);
                }
                let title = tr.text(match category {
                    MasterCategory::Bundles => "widget.hyperliquid_wallet.overview.section_bundles",
                    MasterCategory::Wallets => "widget.hyperliquid_wallet.overview.section_wallets",
                });
                if self.last_sec_title != title || self.last_sec_count != count {
                    self.last_sec_title = title.clone();
                    self.last_sec_count = count;
                    self.sec_title.set_text(ctx.window, title.as_str());
                    let cnt = format_smolstr!("({count})");
                    self.sec_count.set_text(ctx.window, cnt.as_str());
                    let a11y = format_smolstr!("{title} ({count})");
                    if self.last_a11y_label != a11y {
                        self.last_a11y_label = a11y.clone();
                        ctx.window
                            .set_a11y(self.row_node, accesskit::Role::Button, a11y, None);
                    }
                }
                ctx.window
                    .set_a11y_expanded(self.row_node, Some(!collapsed));
            }
            MasterRowRef::Bundle { bundle_idx, pinned } => {
                let Some(bundle) = user.book.bundles.get(bundle_idx) else {
                    return;
                };
                let rk = RowKey::bundle(bundle.id.as_str());
                self.bound_flash_key = Some(rk);
                self.bound_pin.set(PinBinding::Bundle(rk));
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, SlotLayerMode::Data);
                self.set_pin_visible(ctx.window, true);
                self.sync_pin_visual(ctx.window, theme, pinned, locale, tr);
                self.set_expand_visible(ctx.window, false);
                self.set_indent(ctx.window, 0.0);
                self.set_dot_visible(ctx.window, true);
                let dot_col =
                    p.follow_groups[(bundle.color_slot as usize) % p.follow_groups.len()].dot;
                if self.last_dot_color != Some(dot_col) {
                    self.last_dot_color = Some(dot_col);
                    let _ = ctx.window.set_visual_style(
                        self.color_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }

                self.name_lbl.set_text(ctx.window, bundle.name.as_str());
                self.meta_badges.hide(ctx.window, theme, tr);
                self.set_secondary_offset(ctx.window, 0);
                let member_n = bundle.members.len();
                let sec_txt = if member_n == 1 {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count_one",
                        &[("count", &member_n)],
                    )
                } else {
                    tr.format(
                        "widget.hyperliquid_wallet.overview.wallets_count",
                        &[("count", &member_n)],
                    )
                };
                self.secondary_lbl.set_text(ctx.window, sec_txt.as_str());

                let agg = user.engine.bundle_aggregate(&bundle.id).unwrap_or_default();
                let eq_txt = format_compact_usd(agg.total_equity);
                let upnl_txt = format_signed_compact_usd(agg.total_upnl);
                let upnl_col = signed_color(agg.total_upnl, theme, p.text_secondary);
                self.equity_cell
                    .set_text_and_color(ctx.window, eq_txt.as_str(), p.text_primary);
                self.upnl_cell
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);
                self.stream_badge.set_visible(ctx.window, false);

                if user.tier != WidthTier::Narrow {
                    let margin_txt = format_pct(agg.margin_usage_pct);
                    let margin_col = margin_risk_color(agg.margin_usage_pct, theme);
                    self.margin_cell.set_text_and_color(
                        ctx.window,
                        margin_txt.as_str(),
                        margin_col,
                    );
                    let pos_txt = format_smolstr!("{}", agg.position_count);
                    self.positions_cell.set_text_and_color(
                        ctx.window,
                        pos_txt.as_str(),
                        p.text_secondary,
                    );
                }
                if user.tier == WidthTier::Wide {
                    let carry_txt = format_signed_compact_usd(agg.carry_24h_usd);
                    let carry_col = signed_color(agg.carry_24h_usd, theme, p.text_muted);
                    self.carry_cell
                        .set_text_and_color(ctx.window, carry_txt.as_str(), carry_col);
                }

                if self.last_a11y_label != bundle.name {
                    self.last_a11y_label = bundle.name.clone();
                    ctx.window.set_a11y(
                        self.row_node,
                        accesskit::Role::Row,
                        bundle.name.clone(),
                        None,
                    );
                }
                ctx.window.set_a11y_expanded(self.row_node, None);
            }
            MasterRowRef::Wallet {
                wallet_idx,
                pinned,
                sub_count,
                expanded,
                ..
            } => {
                let Some(entry) = user.book.wallets.get(wallet_idx) else {
                    return;
                };
                let rk = RowKey::wallet(entry.address);
                self.bound_flash_key = Some(rk);
                self.bound_pin.set(PinBinding::Wallet(entry.address));
                self.bound_expand
                    .set((sub_count > 0).then_some(entry.address));
                self.set_layer_mode(ctx.window, SlotLayerMode::Data);
                self.set_pin_visible(ctx.window, true);
                self.sync_pin_visual(ctx.window, theme, pinned, locale, tr);
                self.set_expand_visible(ctx.window, sub_count > 0);
                if sub_count > 0 {
                    self.sync_expand_visual(ctx.window, theme, expanded, locale, tr);
                }
                self.set_indent(ctx.window, 0.0);
                self.set_dot_visible(ctx.window, true);
                let dot_col =
                    p.follow_groups[(entry.color_slot as usize) % p.follow_groups.len()].dot;
                if self.last_dot_color != Some(dot_col) {
                    self.last_dot_color = Some(dot_col);
                    let _ = ctx.window.set_visual_style(
                        self.color_dot,
                        VisualStyle::default()
                            .with_background(dot_col)
                            .with_radius(theme.radius.pill),
                    );
                }

                let name = entry.display_name();
                self.name_lbl.set_text(ctx.window, name.as_str());
                let st_opt = user.engine.state(entry.address);
                let (b0, b1) = resolve_account_meta_badges(st_opt, false);
                let badge_cnt = usize::from(b0.is_some()) + usize::from(b1.is_some());
                self.meta_badges.sync(ctx.window, theme, st_opt, false, tr);
                self.set_secondary_offset(ctx.window, badge_cnt);
                let short_addr = format_short_address(entry.address);
                self.secondary_lbl.set_text(ctx.window, short_addr.as_str());

                let m = user
                    .engine
                    .account_metrics(entry.address)
                    .unwrap_or_default();
                let eq_txt = format_compact_usd(m.total_equity);
                let upnl_txt = format_signed_compact_usd(m.total_upnl);
                let upnl_col = signed_color(m.total_upnl, theme, p.text_secondary);
                self.equity_cell
                    .set_text_and_color(ctx.window, eq_txt.as_str(), p.text_primary);
                self.upnl_cell
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);

                if user.tier != WidthTier::Narrow {
                    let stream = (user.stream_lookup)(entry.address);
                    self.stream_badge
                        .sync(ctx.window, theme, &stream, user.now_ms, tr);
                    let margin_txt = format_pct(m.margin_usage_pct);
                    let margin_col = margin_risk_color(m.margin_usage_pct, theme);
                    self.margin_cell.set_text_and_color(
                        ctx.window,
                        margin_txt.as_str(),
                        margin_col,
                    );
                    let pos_txt = format_smolstr!("{}", m.position_count);
                    self.positions_cell.set_text_and_color(
                        ctx.window,
                        pos_txt.as_str(),
                        p.text_secondary,
                    );
                }
                if user.tier == WidthTier::Wide {
                    let carry_txt = format_signed_compact_usd(m.carry_24h_usd);
                    let carry_col = signed_color(m.carry_24h_usd, theme, p.text_muted);
                    self.carry_cell
                        .set_text_and_color(ctx.window, carry_txt.as_str(), carry_col);
                }

                if self.last_a11y_label != name {
                    self.last_a11y_label = name.clone();
                    ctx.window
                        .set_a11y(self.row_node, accesskit::Role::Row, name, None);
                }
                ctx.window.set_a11y_expanded(
                    self.row_node,
                    if sub_count > 0 { Some(expanded) } else { None },
                );
            }
            MasterRowRef::SubAccount {
                parent,
                sub_idx,
                sub,
                ..
            } => {
                let rk = RowKey::sub_account(parent, sub);
                self.bound_flash_key = Some(rk);
                self.bound_pin.set(PinBinding::None);
                self.bound_expand.set(None);
                self.set_layer_mode(ctx.window, SlotLayerMode::Data);
                self.set_pin_visible(ctx.window, false);
                self.set_expand_visible(ctx.window, false);
                self.set_dot_visible(ctx.window, false);
                self.set_indent(ctx.window, SUB_INDENT_X_PX);

                let sub_name = user
                    .engine
                    .state(parent)
                    .and_then(|st| st.sub_accounts.get(sub_idx))
                    .map(|s| s.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format_short_address(sub));
                let display_name = format_smolstr!("↳ {sub_name}");
                self.name_lbl.set_text(ctx.window, display_name.as_str());

                let st_opt = user.engine.state(sub);
                let (b0, b1) = resolve_account_meta_badges(st_opt, true);
                let badge_cnt = usize::from(b0.is_some()) + usize::from(b1.is_some());
                self.meta_badges.sync(ctx.window, theme, st_opt, true, tr);
                self.set_secondary_offset(ctx.window, badge_cnt);
                let short_addr = format_short_address(sub);
                self.secondary_lbl.set_text(ctx.window, short_addr.as_str());

                let m = user.engine.account_metrics(sub).unwrap_or_default();
                let eq_txt = format_compact_usd(m.total_equity);
                let upnl_txt = format_signed_compact_usd(m.total_upnl);
                let upnl_col = signed_color(m.total_upnl, theme, p.text_secondary);
                self.equity_cell
                    .set_text_and_color(ctx.window, eq_txt.as_str(), p.text_primary);
                self.upnl_cell
                    .set_text_and_color(ctx.window, upnl_txt.as_str(), upnl_col);

                if user.tier != WidthTier::Narrow {
                    let stream = (user.stream_lookup)(sub);
                    self.stream_badge
                        .sync(ctx.window, theme, &stream, user.now_ms, tr);
                    let margin_txt = format_pct(m.margin_usage_pct);
                    let margin_col = margin_risk_color(m.margin_usage_pct, theme);
                    self.margin_cell.set_text_and_color(
                        ctx.window,
                        margin_txt.as_str(),
                        margin_col,
                    );
                    let pos_txt = format_smolstr!("{}", m.position_count);
                    self.positions_cell.set_text_and_color(
                        ctx.window,
                        pos_txt.as_str(),
                        p.text_secondary,
                    );
                }
                if user.tier == WidthTier::Wide {
                    let carry_txt = format_signed_compact_usd(m.carry_24h_usd);
                    let carry_col = signed_color(m.carry_24h_usd, theme, p.text_muted);
                    self.carry_cell
                        .set_text_and_color(ctx.window, carry_txt.as_str(), carry_col);
                }

                if self.last_a11y_label != sub_name {
                    self.last_a11y_label = sub_name.clone();
                    ctx.window
                        .set_a11y(self.row_node, accesskit::Role::Row, sub_name, None);
                }
                ctx.window.set_a11y_expanded(self.row_node, None);
            }
        }
    }

    fn deactivate_slot(&mut self, window: &mut Window) {
        self.last_item = None;
        self.hydrated_tier = 0;
        self.bound_flash_key = None;
        self.prev_flash_key = None;
        self.bound_pin.set(PinBinding::None);
        self.bound_expand.set(None);
        self.flash.reset(window, 0.0);
    }

    fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
        self.last_item = None;
        self.hydrated_tier = 0;
        let p = theme.palette;
        let _ = window.set_visual_style(
            self.section_layer,
            VisualStyle::default().with_background(p.section_card),
        );
        self.sec_title.sync_theme(window, theme, p.text_secondary);
        self.sec_count.sync_theme(window, theme, p.text_muted);
        self.pin_action.sync_theme(window, theme);
        self.name_lbl.sync_theme(window, theme, p.text_primary);
        self.expand_btn.sync_theme(window, theme);
        self.meta_badges.sync_theme(window, theme);
        self.secondary_lbl.sync_theme(window, theme, p.text_muted);
        self.equity_cell.sync_theme(window, theme, p.text_primary);
        self.upnl_cell.sync_theme(window, theme, p.text_secondary);
        self.stream_badge.sync_theme(window, theme);
        self.margin_cell.sync_theme(window, theme, p.text_secondary);
        self.positions_cell
            .sync_theme(window, theme, p.text_secondary);
        self.carry_cell.sync_theme(window, theme, p.text_muted);
        self.last_dot_color = None;
        self.last_pinned = None;
        self.last_expanded = None;
        self.last_sec_collapsed = None;
    }
}

#[derive(Clone, Debug)]
struct DraggableRowMeta {
    row_index: usize,
    band_id: u8,
    target: DetailTarget,
    block_end_row: usize,
}

#[derive(Clone, Debug)]
struct PendingTableDrag {
    source_meta_idx: usize,
    start_pos: LogicalPoint,
}

#[derive(Clone, Debug)]
struct ActiveTableDrag {
    source_meta_idx: usize,
    band_id: u8,
    target_meta_idx: usize,
    placement: ReorderPlacement,
}

struct MasterTableShared {
    rows: Vec<MasterRowRef>,
    targets: Vec<Option<DetailTarget>>,
    draggable_items: Vec<DraggableRowMeta>,
    row_to_draggable: Vec<Option<usize>>,
    band_counts: [usize; 4],
    can_drag_manual: bool,
    eff_row_h: f32,
    scroll_y: f32,
    viewport_h: f32,
    pending: Option<PendingTableDrag>,
    active_drag: Option<ActiveTableDrag>,
    suppress_next_click: bool,
    bundle_ids: Rc<RefCell<AHashMap<RowKey, BundleId>>>,
}

impl Default for MasterTableShared {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            targets: Vec::new(),
            draggable_items: Vec::new(),
            row_to_draggable: Vec::new(),
            band_counts: [0; 4],
            can_drag_manual: true,
            eff_row_h: MASTER_TABLE_ROW_H_PX,
            scroll_y: 0.0,
            viewport_h: 0.0,
            pending: None,
            active_drag: None,
            suppress_next_click: false,
            bundle_ids: Rc::new(RefCell::new(AHashMap::new())),
        }
    }
}

pub struct MasterTableSyncInput<'a> {
    pub book: &'a AddressBookDocument,
    pub engine: &'a mut WalletEngine,
    pub projection: &'a MasterProjection,
    pub proj_rev: u64,
    pub data_rev: u64,
    pub sort_col: Option<MasterSortColumn>,
    pub sort_dir: SortDirection,
    pub tier: WidthTier,
    pub stream_lookup: &'a dyn Fn(EvmAddress) -> WalletStreamStatus,
    pub now_ms: i64,
    pub now_s: f64,
    pub reduce_motion: bool,
    pub scroll_y: f32,
    pub lang: &'a LanguageState,
}

pub struct MasterTableView {
    root: NodeId,
    table: TableHandle<MasterTableRowKey, MasterTableRowSlot>,
    drag_scrim: NodeId,
    drag_indicator: NodeId,
    keys_scratch: Vec<MasterTableRowKey>,
    visible_keys_scratch: Vec<Option<RowKey>>,
    prev_keys_scratch: Vec<Option<RowKey>>,
    flash_actions_scratch: Vec<SlotFlashAction>,
    shared: Rc<RefCell<MasterTableShared>>,
    actions: ActionSink,
    dispatcher: Dispatcher,
    last_locale: Option<Locale>,
    last_dpr: f32,
    last_synced_proj_rev: u64,
    visible: bool,
}

impl MasterTableView {
    pub fn mount(
        parent: NodeId,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        actions: &ActionSink,
        dispatcher: &Dispatcher,
    ) -> Self {
        let p = ctx.theme.palette;
        let dpr = current_dpr(ctx.window);
        let eff_row_h = snap_row_h(MASTER_TABLE_ROW_H_PX, dpr);
        let shared = Rc::new(RefCell::new(MasterTableShared {
            eff_row_h,
            ..MasterTableShared::default()
        }));

        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let a_sort = Rc::clone(actions);
        let d_sort = dispatcher.clone();
        let sh_click = Rc::clone(&shared);
        let a_click = Rc::clone(actions);
        let d_click = dispatcher.clone();
        let sh_act = Rc::clone(&shared);
        let a_act = Rc::clone(actions);
        let d_act = dispatcher.clone();
        let sh_ctx = Rc::clone(&shared);
        let a_ctx = Rc::clone(actions);
        let d_ctx = dispatcher.clone();
        let sh_hov = Rc::clone(&shared);
        let a_hov = Rc::clone(actions);
        let d_hov = dispatcher.clone();
        let sh_hm = Rc::clone(&shared);
        let a_hm = Rc::clone(actions);
        let d_hm = dispatcher.clone();
        let sh_sc = Rc::clone(&shared);
        let a_sc = Rc::clone(actions);
        let d_sc = dispatcher.clone();

        let table_cfg = TableConfig::<MasterTableRowKey>::new(
            lang.text("widget.hyperliquid_wallet.overview.section_wallets"),
            build_columns(lang),
        )
        .header_height(HEADER_H_PX)
        .row_height(MASTER_TABLE_ROW_H_PX)
        .padding_x(ROW_PAD_X_PX)
        .col_gap(COL_GAP_PX)
        .overscan(2)
        .sort_cycle(SortCycle::TriStateWithReset)
        .hover_overlay(HoverOverlay::SingleRow)
        .on_sort(move |col_id, _| {
            if let Some(sc) = MasterTableCol::sort_column_from_id(col_id) {
                push_action(&a_sort, &d_sort, ViewAction::CycleMasterSort(sc));
            }
        })
        .on_click(move |key, row_idx, kind| {
            if !matches!(kind, RowClickKind::Primary | RowClickKind::DoubleClick) {
                return;
            }
            let target = {
                let mut st = sh_click.borrow_mut();
                if st.suppress_next_click {
                    st.suppress_next_click = false;
                    return;
                }
                if let MasterTableRowKey::Section(cat) = *key {
                    drop(st);
                    push_action(
                        &a_click,
                        &d_click,
                        ViewAction::ToggleMasterCategoryCollapsed(cat),
                    );
                    return;
                }
                st.targets.get(row_idx).cloned().flatten()
            };
            if let Some(target) = target {
                push_action(&a_click, &d_click, ViewAction::OpenDetail(target));
            }
        })
        .on_activate(move |key, row_idx| {
            if let MasterTableRowKey::Section(cat) = *key {
                push_action(
                    &a_act,
                    &d_act,
                    ViewAction::ToggleMasterCategoryCollapsed(cat),
                );
                return;
            }
            let target = sh_act.borrow().targets.get(row_idx).cloned().flatten();
            if let Some(target) = target {
                push_action(&a_act, &d_act, ViewAction::OpenDetail(target));
            }
        })
        .on_context_menu(move |_, row_idx, pos| {
            let target = sh_ctx.borrow().targets.get(row_idx).cloned().flatten();
            if let Some(target) = target {
                push_action(&a_ctx, &d_ctx, ViewAction::OpenContextMenu { target, pos });
            }
        })
        .on_hover(move |hit| {
            let st = sh_hov.borrow();
            if st.active_drag.is_some() {
                return;
            }
            let (target, point) = match hit {
                Some(ev) => (
                    st.targets.get(ev.row_index).cloned().flatten(),
                    Some(ev.cursor),
                ),
                None => (None, None),
            };
            drop(st);
            push_action(
                &a_hov,
                &d_hov,
                ViewAction::MasterHoverChange { target, point },
            );
        })
        .on_hover_move(move |ev| {
            let st = sh_hm.borrow();
            if st.active_drag.is_some() {
                return;
            }
            let target = st.targets.get(ev.row_index).cloned().flatten();
            drop(st);
            if let Some(target) = target {
                push_action(
                    &a_hm,
                    &d_hm,
                    ViewAction::MasterHoverMove {
                        target,
                        point: ev.cursor,
                    },
                );
            }
        })
        .on_scroll(move |off| {
            sh_sc.borrow_mut().scroll_y = off;
            push_action(&a_sc, &d_sc, ViewAction::MasterScrollTo(off));
        });

        let table = Table::<MasterTableRowKey, MasterTableRowSlot>::mount(ctx, root, table_cfg);
        let list_root = table.list_root();

        let drag_scrim = ctx.mount_box(
            list_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(eff_row_h)),
            VisualStyle::default().with_background(p.scrim),
        );
        ctx.set_local_layer(drag_scrim, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(drag_scrim, true);
        ctx.set_a11y_hidden(drag_scrim, true);
        ctx.window
            .set_motion_scalar(drag_scrim, PropertyKind::Opacity, 0.0);

        let drag_indicator = ctx.mount_box(
            list_root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .width_percent(1.0)
                .height(px(DRAG_INDICATOR_H_PX)),
            VisualStyle::default().with_background(p.accent),
        );
        ctx.set_local_layer(drag_indicator, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(drag_indicator, true);
        ctx.set_a11y_hidden(drag_indicator, true);
        ctx.window
            .set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);

        wire_table_drag(
            ctx,
            list_root,
            drag_scrim,
            drag_indicator,
            Rc::clone(&shared),
            actions,
            dispatcher,
        );

        let last_sz = Rc::new(Cell::new((0.0f32, 0.0f32)));
        let lsz = Rc::clone(&last_sz);
        let sh_sz = Rc::clone(&shared);
        let a_sz = Rc::clone(actions);
        let d_sz = dispatcher.clone();
        ctx.window.on_layout_change(list_root, move |geom, _| {
            let w = geom.world_rect.size.width.0;
            let h = geom.world_rect.size.height.0;
            if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
                sh_sz.borrow_mut().viewport_h = h;
                let (lw, lh) = lsz.get();
                if (w - lw).abs() > 0.5 || (h - lh).abs() > 0.5 {
                    lsz.set((w, h));
                    push_action(&a_sz, &d_sz, ViewAction::MasterTableViewportResized);
                }
            }
        });

        Self {
            root,
            table,
            drag_scrim,
            drag_indicator,
            keys_scratch: Vec::with_capacity(96),
            visible_keys_scratch: Vec::with_capacity(32),
            prev_keys_scratch: Vec::with_capacity(32),
            flash_actions_scratch: Vec::with_capacity(32),
            shared,
            actions: Rc::clone(actions),
            dispatcher: dispatcher.clone(),
            last_locale: Some(lang.current()),
            last_dpr: dpr,
            last_synced_proj_rev: u64::MAX,
            visible: true,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn list_root(&self) -> NodeId {
        self.table.list_root()
    }

    pub const fn drag_indicator_node(&self) -> NodeId {
        self.drag_indicator
    }

    pub fn scroll_y(&self) -> f32 {
        self.table.scroll_y()
    }

    pub fn max_scroll_y(&self) -> f32 {
        self.table.max_scroll_y()
    }

    pub fn set_scroll_y(&mut self, window: &mut Window, y: f32) {
        self.table.set_scroll_y(window, y);
        self.shared.borrow_mut().scroll_y = self.table.scroll_y();
    }

    pub fn visible_row_count(&self) -> usize {
        let range = self.table.visible_range();
        range.end.saturating_sub(range.start)
    }

    pub fn first_row_stream_badge_node(&self) -> Option<NodeId> {
        let count = self.visible_row_count();
        for idx in 0..count {
            if let Some(slot) = self.table.slot_for_visible(idx)
                && slot.layer_mode == SlotLayerMode::Data
            {
                return Some(slot.stream_badge.root());
            }
        }
        None
    }

    pub fn set_visible(&mut self, window: &mut Window, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.cancel_drag(window);
        }
    }

    pub fn attach_escape_handler(&self, window: &mut Window, body_root: NodeId) {
        let shared = Rc::clone(&self.shared);
        let list_root = self.table.list_root();
        let drag_scrim = self.drag_scrim;
        let drag_indicator = self.drag_indicator;
        window.on_event(body_root, EventPhase::Capture, move |ev, win| {
            if let RoutedEvent::KeyDown {
                key: KeyCode::Escape,
                ..
            } = ev.event
            {
                let mut st = shared.borrow_mut();
                if st.active_drag.is_some() || st.pending.is_some() {
                    let was_active = st.active_drag.is_some();
                    st.active_drag = None;
                    st.pending = None;
                    st.suppress_next_click = was_active;
                    drop(st);
                    if was_active {
                        win.release_pointer(list_root);
                        win.set_motion_scalar(drag_scrim, PropertyKind::Opacity, 0.0);
                        win.set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);
                        return Propagation::Stop;
                    }
                }
            }
            Propagation::Continue
        });
    }

    pub fn cancel_drag(&mut self, window: &mut Window) {
        let was_active = {
            let mut st = self.shared.borrow_mut();
            let active = st.active_drag.is_some();
            st.active_drag = None;
            st.pending = None;
            st.suppress_next_click = false;
            active
        };
        if was_active {
            window.release_pointer(self.table.list_root());
        }
        window.set_motion_scalar(self.drag_scrim, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(self.drag_indicator, PropertyKind::Opacity, 0.0);
    }

    pub fn sync(&mut self, ctx: &mut UiContext<'_>, input: MasterTableSyncInput<'_>) {
        if !self.visible {
            return;
        }

        let dpr = current_dpr(ctx.window);
        if (dpr - self.last_dpr).abs() > 1e-4 {
            self.last_dpr = dpr;
            let eff = snap_row_h(MASTER_TABLE_ROW_H_PX, dpr);
            self.shared.borrow_mut().eff_row_h = eff;
            let _ = ctx.window.set_layout_style(
                self.drag_scrim,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .width_percent(1.0)
                    .height(px(eff)),
            );
        }

        if self.last_locale != Some(input.lang.current()) {
            self.last_locale = Some(input.lang.current());
            self.table.set_columns(ctx, build_columns(input.lang), 0);
        }
        self.table
            .set_sort(ctx, to_sort_state(input.sort_col, input.sort_dir));

        if self.last_synced_proj_rev != input.proj_rev {
            self.last_synced_proj_rev = input.proj_rev;
            self.keys_scratch.clear();
            {
                let mut st = self.shared.borrow_mut();
                st.rows.clear();
                st.targets.clear();
                st.draggable_items.clear();
                st.row_to_draggable.clear();
                st.band_counts = [0; 4];
                st.can_drag_manual = input.sort_col.is_none();
                let bundle_ids_rc = Rc::clone(&st.bundle_ids);
                let mut bmap = bundle_ids_rc.borrow_mut();
                bmap.clear();

                for (row_idx, &rref) in input.projection.rows.iter().enumerate() {
                    st.rows.push(rref);
                    match rref {
                        MasterRowRef::SectionHeader { category, .. } => {
                            self.keys_scratch.push(MasterTableRowKey::Section(category));
                            st.targets.push(None);
                            st.row_to_draggable.push(None);
                        }
                        MasterRowRef::Bundle { bundle_idx, pinned } => {
                            let Some(bundle) = input.book.bundles.get(bundle_idx) else {
                                self.keys_scratch
                                    .push(MasterTableRowKey::Bundle(RowKey(bundle_idx as u64)));
                                st.targets.push(None);
                                st.row_to_draggable.push(None);
                                continue;
                            };
                            let rk = RowKey::bundle(bundle.id.as_str());
                            bmap.insert(rk, bundle.id.clone());
                            let target = DetailTarget::Bundle(bundle.id.clone());
                            let band_id = if pinned { 0u8 } else { 1u8 };
                            st.band_counts[band_id as usize] += 1;
                            let meta_idx = st.draggable_items.len();
                            st.draggable_items.push(DraggableRowMeta {
                                row_index: row_idx,
                                band_id,
                                target: target.clone(),
                                block_end_row: row_idx,
                            });
                            self.keys_scratch.push(MasterTableRowKey::Bundle(rk));
                            st.targets.push(Some(target));
                            st.row_to_draggable.push(Some(meta_idx));
                        }
                        MasterRowRef::Wallet {
                            wallet_idx, pinned, ..
                        } => {
                            let Some(entry) = input.book.wallets.get(wallet_idx) else {
                                self.keys_scratch.push(MasterTableRowKey::Wallet(
                                    EvmAddress::from_bytes([0u8; 20]),
                                ));
                                st.targets.push(None);
                                st.row_to_draggable.push(None);
                                continue;
                            };
                            let target = DetailTarget::Wallet {
                                address: entry.address,
                            };
                            let band_id = if pinned { 2u8 } else { 3u8 };
                            st.band_counts[band_id as usize] += 1;
                            let meta_idx = st.draggable_items.len();
                            st.draggable_items.push(DraggableRowMeta {
                                row_index: row_idx,
                                band_id,
                                target: target.clone(),
                                block_end_row: row_idx,
                            });
                            self.keys_scratch
                                .push(MasterTableRowKey::Wallet(entry.address));
                            st.targets.push(Some(target));
                            st.row_to_draggable.push(Some(meta_idx));
                        }
                        MasterRowRef::SubAccount { parent, sub, .. } => {
                            if let Some(last_drag) = st.draggable_items.last_mut()
                                && matches!(last_drag.target, DetailTarget::Wallet { address } if address == parent)
                            {
                                last_drag.block_end_row = row_idx;
                            }
                            self.keys_scratch
                                .push(MasterTableRowKey::SubAccount { parent, sub });
                            st.targets
                                .push(Some(DetailTarget::SubAccount { parent, sub }));
                            st.row_to_draggable.push(None);
                        }
                    }
                }
            }

            if self.keys_scratch.is_empty() {
                self.table.set_overlay_state(
                    ctx.window,
                    ListOverlayState::Empty {
                        title: input
                            .lang
                            .text("widget.hyperliquid_wallet.overview.empty_search"),
                        detail: SmolStr::default(),
                    },
                );
            } else {
                self.table
                    .set_overlay_state(ctx.window, ListOverlayState::Ready);
            }
        }

        if (self.table.scroll_y() - input.scroll_y).abs() > 0.01 {
            self.table.set_scroll_y(ctx.window, input.scroll_y);
        }

        let bundle_ids_rc = Rc::clone(&self.shared.borrow().bundle_ids);
        let mut bind_ctx = MasterTableBindCtx {
            book: input.book,
            engine: &*input.engine,
            stream_lookup: input.stream_lookup,
            now_ms: input.now_ms,
            tier: input.tier,
            data_rev: input.data_rev,
            lang: input.lang,
            actions: &self.actions,
            dispatcher: &self.dispatcher,
            bundle_ids: &bundle_ids_rc,
        };

        let proj_rows = &input.projection.rows;
        self.table.sync_rows(
            ctx,
            &self.keys_scratch,
            |row_idx| proj_rows[row_idx],
            &mut bind_ctx,
        );

        let actual_y = self.table.scroll_y();
        self.shared.borrow_mut().scroll_y = actual_y;

        self.visible_keys_scratch.clear();
        self.prev_keys_scratch.clear();
        let vis = &mut self.visible_keys_scratch;
        let prev = &mut self.prev_keys_scratch;
        self.table.for_each_visible_slot_mut(|_, slot| {
            vis.push(slot.bound_flash_key);
            prev.push(slot.prev_flash_key);
        });
        input.engine.flash_mut().reconcile_slots(
            &self.visible_keys_scratch,
            &self.prev_keys_scratch,
            input.now_s,
            input.reduce_motion,
            &mut self.flash_actions_scratch,
        );
        let actions_slice = &self.flash_actions_scratch;
        let mut slot_i = 0usize;
        self.table.for_each_visible_slot_mut(|_, slot| {
            let act = actions_slice
                .get(slot_i)
                .copied()
                .unwrap_or(SlotFlashAction::EnsureOff);
            slot_i += 1;
            apply_row_flash_action(ctx.window, &mut slot.flash, &ctx.theme, act);
            slot.prev_flash_key = slot.bound_flash_key;
        });
    }

    pub fn on_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let p = ctx.theme.palette;
        self.table.set_columns(ctx, build_columns(lang), 0);
        self.table.sync_theme(ctx.window, &ctx.theme);
        self.last_locale = Some(lang.current());
        let _ = ctx.window.set_visual_style(
            self.drag_scrim,
            VisualStyle::default().with_background(p.scrim),
        );
        let _ = ctx.window.set_visual_style(
            self.drag_indicator,
            VisualStyle::default().with_background(p.accent),
        );
    }
}

fn wire_table_drag(
    ctx: &mut UiContext<'_>,
    list_root: NodeId,
    drag_scrim: NodeId,
    drag_indicator: NodeId,
    shared: Rc<RefCell<MasterTableShared>>,
    actions: &ActionSink,
    dispatcher: &Dispatcher,
) {
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let sh = Rc::clone(&shared);
        let act = Rc::clone(actions);
        let disp = dispatcher.clone();
        ctx.window.on_event(list_root, phase, move |ev, win| {
            match ev.event {
                RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    position,
                    ..
                } => {
                    let mut st = sh.borrow_mut();
                    st.suppress_next_click = false;
                    if !st.can_drag_manual || st.active_drag.is_some() {
                        return Propagation::Continue;
                    }
                    let list_rect = win.node_screen_rect(list_root);
                    let rel_y = position.y.0 - list_rect.origin.y.0 + st.scroll_y;
                    if !(rel_y.is_finite() && rel_y >= 0.0 && st.eff_row_h > 0.0) {
                        return Propagation::Continue;
                    }
                    let row_idx = (rel_y / st.eff_row_h).floor() as usize;
                    if let Some(Some(meta_idx)) = st.row_to_draggable.get(row_idx).copied() {
                        let band_id = st.draggable_items[meta_idx].band_id;
                        if st.band_counts[band_id as usize] >= 2 {
                            st.pending = Some(PendingTableDrag {
                                source_meta_idx: meta_idx,
                                start_pos: position,
                            });
                        }
                    }
                }
                RoutedEvent::PointerMove { position, .. } => {
                    let mut st = sh.borrow_mut();
                    if st.active_drag.is_none()
                        && let Some(pend) = st.pending.clone()
                    {
                        let dx = position.x.0 - pend.start_pos.x.0;
                        let dy = position.y.0 - pend.start_pos.y.0;
                        if dx.hypot(dy) >= DRAG_THRESHOLD_PX {
                            let Some(src_meta) = st.draggable_items.get(pend.source_meta_idx)
                            else {
                                st.pending = None;
                                return Propagation::Continue;
                            };
                            let band_id = src_meta.band_id;
                            let src_row_y = src_meta.row_index as f32 * st.eff_row_h - st.scroll_y;
                            st.pending = None;
                            st.active_drag = Some(ActiveTableDrag {
                                source_meta_idx: pend.source_meta_idx,
                                band_id,
                                target_meta_idx: pend.source_meta_idx,
                                placement: ReorderPlacement::Before,
                            });
                            st.suppress_next_click = true;
                            drop(st);
                            win.capture_pointer_with_cursor(list_root, Cursor::Grabbing);
                            win.set_motion_scalar(drag_scrim, PropertyKind::TranslateY, src_row_y);
                            win.set_motion_scalar(drag_scrim, PropertyKind::Opacity, 1.0);
                            push_action(
                                &act,
                                &disp,
                                ViewAction::MasterHoverChange {
                                    target: None,
                                    point: None,
                                },
                            );
                            st = sh.borrow_mut();
                        } else {
                            return Propagation::Continue;
                        }
                    }
                    if let Some(mut active) = st.active_drag.clone() {
                        let list_rect = win.node_screen_rect(list_root);
                        let rel_y = position.y.0 - list_rect.origin.y.0 + st.scroll_y;
                        if let Some((tgt_idx, placement, line_y)) =
                            resolve_drop_target(&st, active.band_id, active.source_meta_idx, rel_y)
                        {
                            active.target_meta_idx = tgt_idx;
                            active.placement = placement;
                            st.active_drag = Some(active);
                            let clamped_y = clamp_f32(
                                line_y - st.scroll_y - DRAG_INDICATOR_H_PX * 0.5,
                                0.0,
                                (st.viewport_h - DRAG_INDICATOR_H_PX).max(0.0),
                            );
                            drop(st);
                            win.set_motion_scalar(
                                drag_indicator,
                                PropertyKind::TranslateY,
                                clamped_y,
                            );
                            win.set_motion_scalar(drag_indicator, PropertyKind::Opacity, 1.0);
                        }
                        return Propagation::Stop;
                    }
                }
                RoutedEvent::PointerUp {
                    button: PointerButton::Primary,
                    ..
                } => {
                    let mut st = sh.borrow_mut();
                    st.pending = None;
                    if let Some(active) = st.active_drag.take() {
                        let commit = if active.target_meta_idx != active.source_meta_idx {
                            let src = st.draggable_items.get(active.source_meta_idx);
                            let tgt = st.draggable_items.get(active.target_meta_idx);
                            match (src, tgt) {
                                (Some(s), Some(t)) => {
                                    Some((s.target.clone(), t.target.clone(), active.placement))
                                }
                                _ => None,
                            }
                        } else {
                            None
                        };
                        drop(st);
                        win.release_pointer(list_root);
                        win.set_motion_scalar(drag_scrim, PropertyKind::Opacity, 0.0);
                        win.set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);
                        if let Some((target, anchor, placement)) = commit {
                            push_action(
                                &act,
                                &disp,
                                ViewAction::ReorderInBand {
                                    target,
                                    anchor,
                                    placement,
                                },
                            );
                        }
                        return Propagation::Stop;
                    }
                }
                RoutedEvent::PointerCancel => {
                    let mut st = sh.borrow_mut();
                    st.pending = None;
                    let was_active = st.active_drag.take().is_some();
                    st.suppress_next_click = false;
                    drop(st);
                    if was_active {
                        win.release_pointer(list_root);
                        win.set_motion_scalar(drag_scrim, PropertyKind::Opacity, 0.0);
                        win.set_motion_scalar(drag_indicator, PropertyKind::Opacity, 0.0);
                        return Propagation::Stop;
                    }
                }
                _ => {}
            }
            Propagation::Continue
        });
    }
}

fn resolve_drop_target(
    st: &MasterTableShared,
    band_id: u8,
    source_meta_idx: usize,
    rel_y: f32,
) -> Option<(usize, ReorderPlacement, f32)> {
    let eff = st.eff_row_h;
    let mut best: Option<(usize, f32, f32)> = None;
    for (idx, meta) in st.draggable_items.iter().enumerate() {
        if meta.band_id != band_id {
            continue;
        }
        let center_y = meta.row_index as f32 * eff + eff * 0.5;
        let dist = (rel_y - center_y).abs();
        if best.is_none_or(|(_, best_d, _)| dist < best_d) {
            best = Some((idx, dist, center_y));
        }
    }
    let (tgt_idx, _, _) = best?;
    let tgt_meta = &st.draggable_items[tgt_idx];
    let (placement, line_y) = if tgt_idx > source_meta_idx {
        (
            ReorderPlacement::After,
            (tgt_meta.block_end_row + 1) as f32 * eff,
        )
    } else {
        (ReorderPlacement::Before, tgt_meta.row_index as f32 * eff)
    };
    Some((tgt_idx, placement, line_y))
}

fn signed_color(val: f64, theme: &Theme, neutral: Color) -> Color {
    if val > 0.0 {
        theme.palette.market_up
    } else if val < 0.0 {
        theme.palette.market_down
    } else {
        neutral
    }
}

fn margin_risk_color(pct: f64, theme: &Theme) -> Color {
    if !pct.is_finite() {
        theme.palette.text_muted
    } else if pct >= 80.0 {
        theme.palette.danger
    } else if pct >= 50.0 {
        theme.palette.warning
    } else {
        theme.palette.text_secondary
    }
}

fn current_dpr(window: &Window) -> f32 {
    let s = window.scale().value();
    if s.is_finite() { s.max(1.0) } else { 1.0 }
}

fn snap_row_h(logical_h: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    scale_logical_length(logical_h, scale).max(1.0) / scale
}
