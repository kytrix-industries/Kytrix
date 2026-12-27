use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use i18n::t;
use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletSelection, WalletTxKind};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::{LocalLayer, Window},
    color::Color,
    controls::{
        button::{
            Button, ButtonHandle, ButtonTone, SegmentedControl, SegmentedControlHandle,
            SegmentedOption,
        },
        forms::SettingRow,
        input::{NumberInput, NumberInputHandle, SearchInput, SearchInputHandle},
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        overlay::{HoverCard, PersistentHoverCardHandle, Popover, PopoverHandle},
        pane::{PaneFooter, PaneToolbar},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
        select::{MultiSelect, MultiSelectHandle, Select, SelectHandle, SelectOption},
        toggle::{Switch, SwitchHandle},
        virtual_list::KeyedSlotPool,
    },
    event::{KeyCode, PointerButton},
    interaction::{EventPhase, PopupAlign, PopupId, PopupSide, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        interactive::{attach_button_motion, wire_click_handler},
    },
    math::{
        LogicalEdges, LogicalPoint, LogicalRect, clamp_f32, px, scale_logical_length,
        snap_hairline_px,
    },
    style::{Cursor, GradientKind, GradientStyle, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextContent, TextOverflow, TextSpan, TextStyle, TextWrap},
    theme::{ControlSize, TextRole, Theme, blend_over},
    tree::{FocusPolicy, NodeId},
};
use widget::services::LanguageState;

use crate::{
    address::{WalletKey, format_short_address},
    config::{
        AssetKindMask, ChainFilter, CryptoWalletsConfig, DirectionFilter, EthExplorer,
        MinUsdFilter, SolExplorer, SummaryWindow, TxKindMask,
    },
    engine::{
        TokenTable, TransferDirection, TransferMeta, TransferTier, WalletEngine, WindowSummary,
    },
    explorer::{token_explorer_label_key, tx_explorer_label_key},
    flash::{FlashCandidate, FlashReconcileFlags, FlashTone, SlotFlashAction, WalletFlashTracker},
    format::{
        asset_kind_label_key, format_compact_usd, format_signed_compact_usd, format_time_hms,
        format_transfer_a11y, tx_kind_label_key,
    },
};

pub const WIDE_BREAKPOINT_PX: f32 = 560.0;
pub const WIDE_ROW_HEIGHT_PX: f32 = 28.0;
pub const COMPACT_ROW_HEIGHT_PX: f32 = 48.0;
pub const SUMMARY_BAR_HEIGHT_PX: f32 = 32.0;
pub const TOOLBAR_HEIGHT_PX: f32 = 32.0;
pub const HOVER_CARD_WIDTH_PX: f32 = 360.0;
pub const TOOLBAR_HYSTERESIS_PX: f32 = 8.0;
pub const TOOLBAR_SEARCH_MIN_WIDTH_PX: f32 = 40.0;
pub const TOOLBAR_GAP_PX: f32 = 4.0;
pub const TOOLBAR_PAD_X_PX: f32 = 4.0;
pub const DEFAULT_DIR_SEG_FALLBACK_W: f32 = 172.0;
pub const DEFAULT_CHAIN_FALLBACK_W: f32 = 64.0;

const FILTER_POPOVER_WIDTH_PX: f32 = 360.0;
const FILTER_CONTROL_WIDTH_PX: f32 = 176.0;
const REMINDER_POPOVER_WIDTH_PX: f32 = 360.0;
const REMINDER_INPUT_WIDTH_PX: f32 = 140.0;
const LARGE_ACCENT_WIDTH_PX: f32 = 2.0;
const WHALE_ACCENT_WIDTH_PX: f32 = 3.0;
const DOMINANCE_BAR_HEIGHT_PX: f32 = 6.0;
const DOMINANCE_GAP_PX: f32 = 1.5;
const DOMINANCE_SPRING_STIFFNESS: f64 = 300.0;
const HOVER_ROW_OPACITY: f32 = 0.036;
const HOVER_EDGE_LINE_OPACITY: f32 = 0.45;
const BANNER_ALLOWANCE_PX: f32 = 40.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolbarOverflowStage {
    #[default]
    Full,
    HideSearch,
    HideSearchAndDir,
    CompactIconsOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolbarWidthMetrics {
    pub manage_w: f32,
    pub dir_seg_w: f32,
    pub chain_w: f32,
    pub filter_w: f32,
    pub reminder_w: f32,
}

impl ToolbarOverflowStage {
    pub const fn shows_search(self) -> bool {
        matches!(self, Self::Full)
    }

    pub const fn shows_dir(self) -> bool {
        matches!(self, Self::Full | Self::HideSearch)
    }

    pub const fn shows_chain(self) -> bool {
        matches!(self, Self::Full | Self::HideSearch | Self::HideSearchAndDir)
    }

    pub fn resolve(prev: Self, avail_w: f32, metrics: ToolbarWidthMetrics) -> Self {
        let avail = if avail_w.is_finite() && avail_w > 0.0 {
            avail_w
        } else {
            0.0
        };
        let manage_w = if metrics.manage_w.is_finite() && metrics.manage_w > 0.0 {
            metrics.manage_w
        } else {
            24.0
        };
        let dir_w = if metrics.dir_seg_w.is_finite() && metrics.dir_seg_w > 0.0 {
            metrics.dir_seg_w
        } else {
            DEFAULT_DIR_SEG_FALLBACK_W
        };
        let chain_w = if metrics.chain_w.is_finite() && metrics.chain_w > 0.0 {
            metrics.chain_w
        } else {
            DEFAULT_CHAIN_FALLBACK_W
        };
        let filter_w = if metrics.filter_w.is_finite() && metrics.filter_w > 0.0 {
            metrics.filter_w
        } else {
            24.0
        };
        let reminder_w = if metrics.reminder_w.is_finite() && metrics.reminder_w > 0.0 {
            metrics.reminder_w
        } else {
            24.0
        };

        let t_full = manage_w
            + dir_w
            + chain_w
            + TOOLBAR_SEARCH_MIN_WIDTH_PX
            + filter_w
            + reminder_w
            + 5.0 * TOOLBAR_GAP_PX;
        let t_no_search = manage_w + dir_w + chain_w + filter_w + reminder_w + 4.0 * TOOLBAR_GAP_PX;
        let t_no_dir = manage_w + chain_w + filter_w + reminder_w + 3.0 * TOOLBAR_GAP_PX;

        let min_full = if prev == Self::Full {
            t_full
        } else {
            t_full + TOOLBAR_HYSTERESIS_PX
        };
        let min_no_search = if matches!(prev, Self::Full | Self::HideSearch) {
            t_no_search
        } else {
            t_no_search + TOOLBAR_HYSTERESIS_PX
        };
        let min_no_dir = if prev == Self::CompactIconsOnly {
            t_no_dir + TOOLBAR_HYSTERESIS_PX
        } else {
            t_no_dir
        };

        if avail >= min_full {
            Self::Full
        } else if avail >= min_no_search {
            Self::HideSearch
        } else if avail >= min_no_dir {
            Self::HideSearchAndDir
        } else {
            Self::CompactIconsOnly
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResponsiveTier {
    Wide,
    Compact,
}

impl ResponsiveTier {
    pub fn from_width(width: f32) -> Self {
        if width >= WIDE_BREAKPOINT_PX {
            Self::Wide
        } else {
            Self::Compact
        }
    }

    pub const fn row_height(self) -> f32 {
        match self {
            Self::Wide => WIDE_ROW_HEIGHT_PX,
            Self::Compact => COMPACT_ROW_HEIGHT_PX,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverTarget {
    pub index: usize,
    pub visible_slot: usize,
    pub transfer_id: u64,
}

#[derive(Clone, Debug)]
pub struct RowContextMenuParams {
    pub position: LogicalPoint,
    pub chain: WalletChain,
    pub from_address: Option<SmolStr>,
    pub to_address: Option<SmolStr>,
    pub tx_hash: SmolStr,
    pub token_symbol: SmolStr,
    pub token_address: Option<SmolStr>,
    pub counterparty: Option<WalletKey>,
    pub filter_address: Option<WalletKey>,
    pub alias_target: Option<WalletKey>,
    pub has_active_filters: bool,
}

#[derive(Clone, Debug)]
pub enum ViewAction {
    OpenManageDialog,
    SelectDirection(DirectionFilter),
    SelectChain(ChainFilter),
    SearchChanged(SmolStr),
    ToggleFilterPopover,
    ToggleReminderPopover,
    SetSelectedWallets(Vec<WalletKey>),
    SelectToken(Option<SmolStr>),
    SetAssetKindMask(AssetKindMask),
    SetTxKindMask(TxKindMask),
    SelectMinUsd(MinUsdFilter),
    ToggleHideDustSpam(bool),
    SelectEthExplorer(EthExplorer),
    SelectSolExplorer(SolExplorer),
    ToggleSoundEnabled(bool),
    SetMinAudioUsd(f64),
    ToggleToastEnabled(bool),
    SetMinToastUsd(f64),
    ResetPopoverFilters,
    SelectSummaryWindow(SummaryWindow),
    Scroll(f32),
    SetScrollOffset(usize),
    JumpToLatest,
    HoverMove(LogicalPoint),
    HoverLeave,
    ClickRow(LogicalPoint),
    OpenRowContextMenu(LogicalPoint),
    ContextCopy(SmolStr),
    ContextOpenTx(WalletChain, SmolStr),
    ContextOpenToken(WalletChain, SmolStr),
    ContextFilterAddress(WalletKey),
    ContextFilterToken(SmolStr),
    ContextClearFilters,
    ContextAddCounterparty(WalletKey),
    ContextSetAlias(WalletKey),
    EscapePressed,
    PopupDismissed(PopupId),
}

#[derive(Clone, Copy, Debug)]
pub struct SyncPoolParams {
    pub scroll_offset: usize,
    pub missed_live_count: usize,
    pub cap: usize,
    pub tz_offset: UtcOffset,
    pub allow_flash: bool,
    pub force_styles: bool,
}

struct RowSlotDom {
    volume_bar: NodeId,
    flash_bar: NodeId,
    tier_accent: NodeId,
    row_node: NodeId,
    chain_badge_box: NodeId,
    chain_badge_text: NodeId,
    dir_badge_box: NodeId,
    dir_badge_text: NodeId,
    kind_badge_box: NodeId,
    kind_badge_text: NodeId,
    amount_node: NodeId,
    usd_node: NodeId,
    wide_parties_node: NodeId,
    time_node: NodeId,
    bottom_line: NodeId,
    compact_parties_node: NodeId,
    compact_kind_node: NodeId,
    active: bool,
    bound_id: Option<u64>,
    last_tier_mode: Option<ResponsiveTier>,
    last_meta_rev: u64,
    last_chain: Option<WalletChain>,
    last_dir: Option<TransferDirection>,
    last_tx_kind: Option<WalletTxKind>,
    last_tier: TransferTier,
    last_amount_text: SmolStr,
    last_usd_text: SmolStr,
    last_parties_text: SmolStr,
    last_kind_text: SmolStr,
    last_compact_kind_text: SmolStr,
    last_ts: Option<i64>,
    last_tz_secs: i32,
    last_bar_tone: Option<FlashTone>,
    last_bar_tier: TransferTier,
    last_flash_tone: Option<FlashTone>,
    flash_active: bool,
    accent_width: f32,
    bar_initialized: bool,
    has_translate_y: bool,
    last_translate_y: f32,
    last_y: f32,
    last_h: f32,
    last_flash_x: f32,
    last_flash_w: f32,
    last_flash_y: f32,
    last_flash_h: f32,
    last_accent_x: f32,
    last_accent_y: f32,
    last_accent_h: f32,
    last_bar_x: f32,
    last_bar_w: f32,
    a11y_dirty: bool,
}

struct HoverOverlayPair {
    row_veil: NodeId,
    edge_line: NodeId,
    visible: bool,
    last_tone: Option<FlashTone>,
}

struct JumpPillDom {
    button: NodeId,
    label: NodeId,
    visible: bool,
    last_text: SmolStr,
}

struct StreamPool {
    slot: NodeId,
    bars_layer: NodeId,
    hover: HoverOverlayPair,
    hover_slot: Option<usize>,
    rows_layer: NodeId,
    jump_pill: JumpPillDom,
    scrollbar: OverlayScrollbarHandle,
    row_h_cell: Rc<Cell<f32>>,
    rows: Vec<RowSlotDom>,
    keyed: KeyedSlotPool<u64>,
    keyed_cap: usize,
    visible_count: usize,
    last_rect: LogicalRect,
    last_tier: ResponsiveTier,
    last_eff_row_h: f32,
    prev_ids_scratch: Vec<Option<u64>>,
    visible_scratch: Vec<TransferMeta>,
    flash_scratch: Vec<SlotFlashAction>,
}

struct FilterPopoverDom {
    reset_btn: ButtonHandle,
    wallets_pool: Vec<WalletKey>,
    wallets_shared: Rc<RefCell<Vec<WalletKey>>>,
    wallet_select: MultiSelectHandle,
    tokens_pool: Vec<SmolStr>,
    tokens_shared: Rc<RefCell<Vec<SmolStr>>>,
    token_select: SelectHandle,
    last_tokens_rev: u64,
    tokens_refresh_pending: bool,
    asset_select: MultiSelectHandle,
    tx_select: MultiSelectHandle,
    min_usd_select: SelectHandle,
    dust_switch: SwitchHandle,
    dust_state: Rc<Cell<bool>>,
    eth_exp_select: SelectHandle,
    sol_exp_select: SelectHandle,
}

struct ReminderPopoverDom {
    sound_switch: SwitchHandle,
    sound_state: Rc<Cell<bool>>,
    sound_min_input: NumberInputHandle,
    toast_switch: SwitchHandle,
    toast_state: Rc<Cell<bool>>,
    toast_min_input: NumberInputHandle,
}

enum ActivePopup {
    FilterPopover {
        handle: PopoverHandle,
        dom: Box<FilterPopoverDom>,
    },
    ReminderPopover {
        handle: PopoverHandle,
        dom: Box<ReminderPopoverDom>,
    },
    ContextMenu {
        handle: MenuHandle,
    },
}

struct ToolbarOverflowState {
    stage: ToolbarOverflowStage,
    toolbar_row: NodeId,
    manage_btn: NodeId,
    dir_seg_slot: NodeId,
    chain_select_slot: NodeId,
    search_wrap: NodeId,
    filter_btn: NodeId,
    reminder_btn: NodeId,
    search_text_node: NodeId,
    dir_seg: SegmentedControlHandle,
    chain_select: SelectHandle,
    dir_seg_w: f32,
    chain_w: f32,
    last_avail_w: f32,
    last_filter_w: f32,
}

impl ToolbarOverflowState {
    fn reconcile(&mut self, win: &mut Window) -> bool {
        let row_w = node_width(win, self.toolbar_row);
        if !(row_w.is_finite() && row_w > 1.0) {
            return false;
        }
        let avail_w = (row_w - 2.0 * TOOLBAR_PAD_X_PX).max(0.0);
        let manage_w = node_width(win, self.manage_btn);
        let filter_w = node_width(win, self.filter_btn);
        let reminder_w = node_width(win, self.reminder_btn);
        if self.stage.shows_dir() {
            let dir_w_now = node_width(win, self.dir_seg_slot);
            if dir_w_now.is_finite() && dir_w_now > 0.5 {
                self.dir_seg_w = dir_w_now;
            }
        }
        if self.stage.shows_chain() {
            let chain_w_now = node_width(win, self.chain_select_slot);
            if chain_w_now.is_finite() && chain_w_now > 0.5 {
                self.chain_w = chain_w_now;
            }
        }

        let metrics = ToolbarWidthMetrics {
            manage_w,
            dir_seg_w: self.dir_seg_w,
            chain_w: self.chain_w,
            filter_w,
            reminder_w,
        };
        let next_stage = ToolbarOverflowStage::resolve(self.stage, avail_w, metrics);
        self.last_avail_w = avail_w;
        self.last_filter_w = filter_w;
        if next_stage == self.stage {
            return false;
        }

        let prev_stage = self.stage;
        self.stage = next_stage;

        if prev_stage.shows_search() != next_stage.shows_search() {
            if !next_stage.shows_search()
                && (win.focused_node() == Some(self.search_text_node)
                    || win
                        .focused_node()
                        .is_some_and(|f| win.is_same_or_ancestor(self.search_wrap, f)))
            {
                win.blur_focus();
            }
            apply_stage_visibility(
                win,
                self.search_wrap,
                next_stage.shows_search(),
                search_wrap_layout(),
            );
        }

        if prev_stage.shows_dir() != next_stage.shows_dir() {
            if !next_stage.shows_dir()
                && win.focused_node().is_some_and(|f| {
                    win.is_same_or_ancestor(self.dir_seg_slot, f)
                        || win.is_same_or_ancestor(self.dir_seg.root(), f)
                })
            {
                win.blur_focus();
            }
            apply_stage_visibility(
                win,
                self.dir_seg_slot,
                next_stage.shows_dir(),
                toolbar_slot_layout(),
            );
        }

        if prev_stage.shows_chain() != next_stage.shows_chain() {
            if !next_stage.shows_chain() {
                let _ = self.chain_select.close(win);
                if win
                    .focused_node()
                    .is_some_and(|f| win.is_same_or_ancestor(self.chain_select_slot, f))
                {
                    win.blur_focus();
                }
            }
            apply_stage_visibility(
                win,
                self.chain_select_slot,
                next_stage.shows_chain(),
                toolbar_slot_layout(),
            );
        }

        true
    }

    fn reset_after_rebuild(
        &mut self,
        win: &mut Window,
        dir_seg: SegmentedControlHandle,
        chain_select: SelectHandle,
    ) {
        self.dir_seg = dir_seg;
        self.chain_select = chain_select;
        self.dir_seg_w = 0.0;
        self.chain_w = 0.0;
        self.last_avail_w = f32::NAN;
        self.last_filter_w = f32::NAN;
        apply_stage_visibility(
            win,
            self.search_wrap,
            self.stage.shows_search(),
            search_wrap_layout(),
        );
        apply_stage_visibility(
            win,
            self.dir_seg_slot,
            self.stage.shows_dir(),
            toolbar_slot_layout(),
        );
        apply_stage_visibility(
            win,
            self.chain_select_slot,
            self.stage.shows_chain(),
            toolbar_slot_layout(),
        );
    }
}

type ToolbarOverflowController = Rc<RefCell<ToolbarOverflowState>>;

struct SummaryTextSlot {
    last_text: SmolStr,
    capacity_text: SmolStr,
    capacity_w: f32,
    pending_clock_s: f64,
    needs_measure_w: bool,
}

impl SummaryTextSlot {
    fn new(initial: &'static str) -> Self {
        let text = SmolStr::new_static(initial);
        Self {
            last_text: text.clone(),
            capacity_text: text,
            capacity_w: f32::NAN,
            pending_clock_s: f64::NAN,
            needs_measure_w: true,
        }
    }

    fn sync(
        &mut self,
        window: &mut Window,
        node: NodeId,
        text: SmolStr,
        make_style: impl FnOnce() -> TextStyle,
        force: bool,
        now_s: f64,
    ) {
        if !force && self.last_text == text {
            return;
        }
        let style = make_style();
        if self.last_text == text {
            window.set_text_content_paint_only(node, TextContent::styled(text, style));
            return;
        }
        let cur_w = window.node_screen_rect(node).size.width.0;
        let cur_valid = cur_w.is_finite() && cur_w > 0.5;
        if self.needs_measure_w
            && cur_valid
            && (!self.pending_clock_s.is_finite() || now_s != self.pending_clock_s)
        {
            self.capacity_w = cur_w;
            self.needs_measure_w = false;
        }
        let paint_only = if !self.needs_measure_w && cur_valid {
            if self.capacity_w.is_finite() && (cur_w - self.capacity_w).abs() <= 0.5 {
                !self.capacity_text.is_empty()
                    && fits_tabular_width_shape(text.as_str(), self.capacity_text.as_str())
            } else {
                self.capacity_text = self.last_text.clone();
                self.capacity_w = cur_w;
                !self.capacity_text.is_empty()
                    && fits_tabular_width_shape(text.as_str(), self.capacity_text.as_str())
            }
        } else {
            false
        };
        self.last_text = text.clone();
        if paint_only {
            window.set_text_content_paint_only(node, TextContent::styled(text, style));
        } else {
            self.capacity_text = text.clone();
            self.capacity_w = f32::NAN;
            self.pending_clock_s = now_s;
            self.needs_measure_w = true;
            window.set_text_content(node, TextContent::styled(text, style));
        }
    }
}

pub struct CryptoWalletsView {
    header_slot: NodeId,
    body_root: NodeId,
    toolbar_row: NodeId,
    manage_btn: ButtonHandle,
    dir_seg_slot: NodeId,
    dir_seg: SegmentedControlHandle,
    chain_select_slot: NodeId,
    chain_select: SelectHandle,
    search_wrap: NodeId,
    search_input: SearchInputHandle,
    filter_btn: ButtonHandle,
    reminder_btn: ButtonHandle,
    overflow: ToolbarOverflowController,
    partial_banner_wrap: NodeId,
    partial_banner: Option<ui::controls::feedback::AlertBannerHandle>,
    pool: StreamPool,
    empty_notice_wrap: NodeId,
    empty_notice_text: NodeId,
    empty_notice_visible: bool,
    last_empty_notice: SmolStr,
    summary_bar: NodeId,
    window_select_slot: NodeId,
    window_select: SelectHandle,
    in_metric_node: NodeId,
    dominance_track: NodeId,
    dominance_in_bar: NodeId,
    dominance_out_bar: NodeId,
    out_metric_node: NodeId,
    net_metric_node: NodeId,
    counts_metric_node: NodeId,
    responsive_tier: ResponsiveTier,
    alerts_active: bool,
    last_filter_count: usize,
    in_text_slot: SummaryTextSlot,
    out_text_slot: SummaryTextSlot,
    net_text_slot: SummaryTextSlot,
    counts_text_slot: SummaryTextSlot,
    last_dominance_rect: LogicalRect,
    dominance_initialized: bool,
    dominance_in_w: f32,
    dominance_out_x: f32,
    dominance_out_w: f32,
    active_popup: Option<ActivePopup>,
    actions: Rc<RefCell<Vec<ViewAction>>>,
}

impl CryptoWalletsView {
    pub fn mount(
        body_slot: NodeId,
        header_slot: NodeId,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
    ) -> Self {
        let theme = ui.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;
        let actions = Rc::new(RefCell::new(Vec::with_capacity(24)));

        let body_root = ui.mount_box(
            body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.set_a11y(
            body_root,
            accesskit::Role::Grid,
            lang.text("widget.names.crypto_wallets"),
            None,
        );

        let (_, toolbar_row) = PaneToolbar::new()
            .justify_between(true)
            .mount(ui, body_root);

        let toolbar_left = ui.mount_box(
            toolbar_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        let manage_tip = lang.text("widget.crypto_wallets.manage_wallets");
        let q_manage = Rc::clone(&actions);
        let manage_btn = Button::icon(IconName::Wallet, manage_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .disabled(true)
            .tooltip(manage_tip)
            .mount_with(ui, toolbar_left, move || {
                q_manage.borrow_mut().push(ViewAction::OpenManageDialog);
            });

        let dir_seg_slot =
            ui.mount_box(toolbar_left, toolbar_slot_layout(), VisualStyle::default());
        let dir_seg = mount_direction_segmented(
            ui,
            dir_seg_slot,
            lang,
            config.direction_filter,
            Rc::clone(&actions),
        );

        let chain_select_slot =
            ui.mount_box(toolbar_left, toolbar_slot_layout(), VisualStyle::default());
        let chain_select = mount_chain_select(
            ui,
            chain_select_slot,
            lang,
            config.chain_filter,
            Rc::clone(&actions),
        );

        let search_wrap = ui.mount_box(toolbar_row, search_wrap_layout(), VisualStyle::default());
        let q_search = Rc::clone(&actions);
        let search_input = SearchInput::new("")
            .placeholder(lang.text("widget.crypto_wallets.search_placeholder"))
            .size(ControlSize::Xs)
            .a11y_label(lang.text("widget.crypto_wallets.search_placeholder"))
            .mount_with(
                ui,
                search_wrap,
                move |q| {
                    q_search.borrow_mut().push(ViewAction::SearchChanged(q));
                },
                |_| {},
            );

        let toolbar_right = ui.mount_box(
            toolbar_row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let init_filter_count = config.active_filter_count();
        let filter_tip = filter_button_a11y_text(lang, init_filter_count);
        let filter_count_label =
            (init_filter_count > 0).then(|| format_smolstr!("{init_filter_count}"));
        let q_filter = Rc::clone(&actions);
        let filter_btn = Button::icon(IconName::Filter, filter_tip.clone())
            .inline_label(filter_count_label)
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .tabular(true)
            .active(init_filter_count > 0)
            .tooltip(filter_tip)
            .mount_with(ui, toolbar_right, move || {
                q_filter.borrow_mut().push(ViewAction::ToggleFilterPopover);
            });
        ui.set_a11y_expanded(filter_btn.root(), Some(false));

        let alerts_active = config.sound_enabled || config.toast_enabled;
        let alert_tip = lang.text("widget.crypto_wallets.alerts_button");
        let q_reminder = Rc::clone(&actions);
        let reminder_btn = Button::icon(reminder_icon(alerts_active), alert_tip.clone())
            .tone(ButtonTone::Default)
            .size(ControlSize::Xs)
            .active(false)
            .tooltip(alert_tip)
            .mount_with(ui, toolbar_right, move || {
                q_reminder
                    .borrow_mut()
                    .push(ViewAction::ToggleReminderPopover);
            });
        ui.set_a11y_expanded(reminder_btn.root(), Some(false));
        ui.set_a11y_toggled(
            reminder_btn.root(),
            Some(if alerts_active {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            }),
        );

        let overflow = Rc::new(RefCell::new(ToolbarOverflowState {
            stage: ToolbarOverflowStage::Full,
            toolbar_row,
            manage_btn: manage_btn.root(),
            dir_seg_slot,
            chain_select_slot,
            search_wrap,
            filter_btn: filter_btn.root(),
            reminder_btn: reminder_btn.root(),
            search_text_node: search_input.text_node(),
            dir_seg: dir_seg.clone(),
            chain_select: chain_select.clone(),
            dir_seg_w: 0.0,
            chain_w: 0.0,
            last_avail_w: f32::NAN,
            last_filter_w: f32::NAN,
        }));
        for observed in [
            toolbar_row,
            dir_seg_slot,
            chain_select_slot,
            filter_btn.root(),
        ] {
            let obs_ctrl = Rc::clone(&overflow);
            ui.window.on_layout_change(observed, move |_, win| {
                if let Ok(mut ctrl) = obs_ctrl.try_borrow_mut() {
                    ctrl.reconcile(win);
                }
            });
        }

        let partial_banner_wrap = ui.mount_box(
            body_root,
            LayoutStyle::default().display_none(),
            VisualStyle::default(),
        );

        let init_w = ui.window.viewport().width.value();
        let responsive_tier = ResponsiveTier::from_width(init_w);

        let body_stage = ui.mount_box(
            body_root,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_height(px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let pool = mount_stream_pool(ui, body_stage, responsive_tier, lang, Rc::clone(&actions));

        let empty_notice_wrap = ui.mount_box(
            body_stage,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .column()
                .align_center()
                .justify_center()
                .padding(LogicalEdges::xy(sp.lg, sp.sm))
                .overflow_hidden(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.set_local_layer(empty_notice_wrap, LocalLayer::Overlay);
        ui.window.set_pointer_transparent(empty_notice_wrap, true);
        ui.set_a11y_hidden(empty_notice_wrap, true);

        let empty_notice_text = ui.mount_text_styled(
            empty_notice_wrap,
            SmolStr::new_static(""),
            single_line_meta_style(&ui.theme, p.text_muted, TextAlign::Center),
            LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
        );
        ui.window.set_pointer_transparent(empty_notice_text, true);
        ui.set_a11y_hidden(empty_notice_text, true);

        let (summary_bar, summary_left, summary_right) = PaneFooter::new().mount(ui, body_root);
        ui.set_a11y(
            summary_bar,
            accesskit::Role::Meter,
            lang.text("widget.crypto_wallets.dominance_meter"),
            Some(SmolStr::new_static("50% / 50%")),
        );

        let window_select_slot = ui.mount_box(
            summary_left,
            LayoutStyle::default().row().align_center().flex_shrink(0.0),
            VisualStyle::default(),
        );
        let window_select = mount_window_select(
            ui,
            window_select_slot,
            lang,
            config.summary_window,
            Rc::clone(&actions),
        );

        let in_metric_node = ui.mount_text_styled(
            summary_left,
            SmolStr::new_static("IN $0"),
            summary_text_style(&ui.theme, ui.theme.market_color(true), TextAlign::Start),
            LayoutStyle::default().flex_shrink(0.0),
        );

        let dominance_track = ui.mount_box(
            summary_left,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .flex_basis(px(24.0))
                .min_width(px(20.0))
                .height(px(DOMINANCE_BAR_HEIGHT_PX))
                .relative()
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.divider)
                .with_radius(ui.theme.radius.base),
        );
        ui.window.set_pointer_transparent(dominance_track, true);
        let dominance_in_bar = mount_motion_quad(
            ui,
            dominance_track,
            VisualStyle::default()
                .with_background(ui.theme.market_color(true))
                .with_radius(ui.theme.radius.base),
        );
        let dominance_out_bar = mount_motion_quad(
            ui,
            dominance_track,
            VisualStyle::default()
                .with_background(ui.theme.market_color(false))
                .with_radius(ui.theme.radius.base),
        );

        let out_metric_node = ui.mount_text_styled(
            summary_right,
            SmolStr::new_static("OUT $0"),
            summary_text_style(&ui.theme, ui.theme.market_color(false), TextAlign::End),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let net_metric_node = ui.mount_text_styled(
            summary_right,
            SmolStr::new_static("NET $0"),
            summary_text_style(&ui.theme, p.text_secondary, TextAlign::End),
            LayoutStyle::default().flex_shrink(0.0),
        );
        let counts_metric_node = ui.mount_text_styled(
            summary_right,
            SmolStr::new_static("0 txs"),
            summary_text_style(&ui.theme, p.text_muted, TextAlign::End),
            summary_counts_layout(responsive_tier),
        );

        let q_key = Rc::clone(&actions);
        ui.window
            .on_event(body_root, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } = ev.event
                {
                    q_key.borrow_mut().push(ViewAction::EscapePressed);
                }
                Propagation::Continue
            });

        Self {
            header_slot,
            body_root,
            toolbar_row,
            manage_btn,
            dir_seg_slot,
            dir_seg,
            chain_select_slot,
            chain_select,
            search_wrap,
            search_input,
            filter_btn,
            reminder_btn,
            overflow,
            partial_banner_wrap,
            partial_banner: None,
            pool,
            empty_notice_wrap,
            empty_notice_text,
            empty_notice_visible: false,
            last_empty_notice: SmolStr::new_static(""),
            summary_bar,
            window_select_slot,
            window_select,
            in_metric_node,
            dominance_track,
            dominance_in_bar,
            dominance_out_bar,
            out_metric_node,
            net_metric_node,
            counts_metric_node,
            responsive_tier,
            alerts_active,
            last_filter_count: init_filter_count,
            in_text_slot: SummaryTextSlot::new("IN $0"),
            out_text_slot: SummaryTextSlot::new("OUT $0"),
            net_text_slot: SummaryTextSlot::new("NET $0"),
            counts_text_slot: SummaryTextSlot::new("0 txs"),
            last_dominance_rect: LogicalRect::ZERO,
            dominance_initialized: false,
            dominance_in_w: 0.0,
            dominance_out_x: 0.0,
            dominance_out_w: 0.0,
            active_popup: None,
            actions,
        }
    }

    pub fn drain_actions(&self, out: &mut Vec<ViewAction>) {
        out.extend(self.actions.borrow_mut().drain(..));
    }

    pub const fn body_root(&self) -> NodeId {
        self.body_root
    }

    pub const fn header_slot_node(&self) -> NodeId {
        self.header_slot
    }

    pub const fn toolbar_row_node(&self) -> NodeId {
        self.toolbar_row
    }

    pub fn toolbar_overflow_stage(&self) -> ToolbarOverflowStage {
        self.overflow.borrow().stage
    }

    pub const fn search_wrap_node(&self) -> NodeId {
        self.search_wrap
    }

    pub const fn dir_seg_slot_node(&self) -> NodeId {
        self.dir_seg_slot
    }

    pub const fn chain_select_slot_node(&self) -> NodeId {
        self.chain_select_slot
    }

    pub fn manage_btn_node(&self) -> NodeId {
        self.manage_btn.root()
    }

    pub const fn dir_segmented_node(&self) -> NodeId {
        self.dir_seg.root()
    }

    pub fn dir_button_node(&self, filter: DirectionFilter) -> NodeId {
        let buttons = self.dir_seg.buttons();
        buttons[direction_index(filter).min(buttons.len().saturating_sub(1))]
    }

    pub fn chain_select_node(&self) -> NodeId {
        self.chain_select.root()
    }

    pub fn search_input_node(&self) -> NodeId {
        self.search_input.text_node()
    }

    pub fn clear_search_input(&mut self, window: &mut Window) {
        self.search_input.set_value(window, "", false);
    }

    pub fn chain_select_handle(&self) -> SelectHandle {
        self.chain_select.clone()
    }

    pub fn window_select_handle(&self) -> SelectHandle {
        self.window_select.clone()
    }

    pub fn filter_btn_node(&self) -> NodeId {
        self.filter_btn.root()
    }

    pub fn reminder_btn_node(&self) -> NodeId {
        self.reminder_btn.root()
    }

    pub const fn filter_count_node(&self) -> NodeId {
        self.filter_btn.label_node().expect("filter count label")
    }

    pub const fn stream_slot_node(&self) -> NodeId {
        self.pool.slot
    }

    pub const fn jump_pill_node(&self) -> NodeId {
        self.pool.jump_pill.button
    }

    pub fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.pool.scrollbar
    }

    pub fn row_node(&self, slot: usize) -> Option<NodeId> {
        self.pool.rows.get(slot).map(|r| r.row_node)
    }

    pub fn row_tier_accent_node(&self, slot: usize) -> Option<NodeId> {
        self.pool.rows.get(slot).map(|r| r.tier_accent)
    }

    pub fn row_flash_node(&self, slot: usize) -> Option<NodeId> {
        self.pool.rows.get(slot).map(|r| r.flash_bar)
    }

    pub fn row_volume_bar_node(&self, slot: usize) -> Option<NodeId> {
        self.pool.rows.get(slot).map(|r| r.volume_bar)
    }

    pub const fn dominance_bars(&self) -> (NodeId, NodeId) {
        (self.dominance_in_bar, self.dominance_out_bar)
    }

    pub const fn summary_bar_node(&self) -> NodeId {
        self.summary_bar
    }

    pub fn window_select_node(&self) -> NodeId {
        self.window_select.root()
    }

    pub const fn responsive_tier(&self) -> ResponsiveTier {
        self.responsive_tier
    }

    pub fn active_popup_root(&self) -> Option<NodeId> {
        self.active_popup.as_ref().map(|p| match p {
            ActivePopup::FilterPopover { handle, .. }
            | ActivePopup::ReminderPopover { handle, .. } => handle.panel(),
            ActivePopup::ContextMenu { handle } => handle.panel(),
        })
    }

    pub fn is_filter_popup_open(&self) -> bool {
        matches!(self.active_popup, Some(ActivePopup::FilterPopover { .. }))
    }

    pub fn is_reminder_popup_open(&self) -> bool {
        matches!(self.active_popup, Some(ActivePopup::ReminderPopover { .. }))
    }

    pub fn is_context_menu_open(&self) -> bool {
        matches!(self.active_popup, Some(ActivePopup::ContextMenu { .. }))
    }

    pub fn filter_popover_reset_btn(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.reset_btn.root()),
            _ => None,
        }
    }

    pub fn filter_popover_min_usd_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.min_usd_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_dust_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.dust_switch.root()),
            _ => None,
        }
    }

    pub fn reminder_popover_sound_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopup::ReminderPopover { dom, .. }) => Some(dom.sound_switch.root()),
            _ => None,
        }
    }

    pub fn reminder_popover_sound_min_input(&self) -> Option<NumberInputHandle> {
        match &self.active_popup {
            Some(ActivePopup::ReminderPopover { dom, .. }) => Some(dom.sound_min_input.clone()),
            _ => None,
        }
    }

    pub fn reminder_popover_toast_switch(&self) -> Option<NodeId> {
        match &self.active_popup {
            Some(ActivePopup::ReminderPopover { dom, .. }) => Some(dom.toast_switch.root()),
            _ => None,
        }
    }

    pub fn reminder_popover_toast_min_input(&self) -> Option<NumberInputHandle> {
        match &self.active_popup {
            Some(ActivePopup::ReminderPopover { dom, .. }) => Some(dom.toast_min_input.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_wallet_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.wallet_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_token_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.token_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_asset_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.asset_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_tx_select(&self) -> Option<MultiSelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.tx_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_eth_exp_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.eth_exp_select.clone()),
            _ => None,
        }
    }

    pub fn filter_popover_sol_exp_select(&self) -> Option<SelectHandle> {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { dom, .. }) => Some(dom.sol_exp_select.clone()),
            _ => None,
        }
    }

    pub fn sync_partial_banner(&mut self, ui: &mut UiContext<'_>, message: Option<SmolStr>) {
        if let Some(msg) = message {
            let _ = ui.window.set_layout_style(
                self.partial_banner_wrap,
                LayoutStyle::default()
                    .width_percent(1.0)
                    .padding(LogicalEdges::xy(ui.theme.spacing.sm, ui.theme.spacing.xxs))
                    .flex_shrink(0.0),
            );
            if let Some(banner) = &mut self.partial_banner {
                banner.set_content(
                    ui.window,
                    ui::controls::feedback::AlertTone::Warning,
                    msg,
                    None,
                    &ui.theme,
                );
            } else {
                let b = ui::controls::feedback::AlertBanner::new(
                    msg,
                    ui::controls::feedback::AlertTone::Warning,
                )
                .mount(ui, self.partial_banner_wrap);
                self.partial_banner = Some(b);
            }
        } else {
            let _ = ui.window.set_layout_style(
                self.partial_banner_wrap,
                LayoutStyle::default().display_none(),
            );
        }
    }

    pub fn sync_toolbar_overflow(&mut self, window: &mut Window) -> bool {
        let mut ctrl = self.overflow.borrow_mut();
        let row_w = node_width(window, ctrl.toolbar_row);
        if !(row_w.is_finite() && row_w > 1.0) {
            return false;
        }
        let avail_w = (row_w - 2.0 * TOOLBAR_PAD_X_PX).max(0.0);
        let cur_filter_w = node_width(window, ctrl.filter_btn);
        let need_dir_measure =
            ctrl.stage.shows_dir() && !(ctrl.dir_seg_w.is_finite() && ctrl.dir_seg_w > 0.5);
        let need_chain_measure =
            ctrl.stage.shows_chain() && !(ctrl.chain_w.is_finite() && ctrl.chain_w > 0.5);
        if ctrl.last_avail_w.is_finite()
            && (avail_w - ctrl.last_avail_w).abs() <= 0.25
            && ctrl.last_filter_w.is_finite()
            && cur_filter_w.is_finite()
            && (cur_filter_w - ctrl.last_filter_w).abs() <= 0.25
            && !need_dir_measure
            && !need_chain_measure
        {
            return false;
        }
        ctrl.reconcile(window)
    }

    pub fn sync_toolbar_controls(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        signed_in: bool,
        force: bool,
    ) {
        if force {
            self.manage_btn.sync_theme(window, theme);
            let manage_tip = lang.text("widget.crypto_wallets.manage_wallets");
            window.set_tooltip(self.manage_btn.root(), Some(manage_tip.clone()));
            window.set_a11y_label(self.manage_btn.root(), manage_tip);
        }
        let _ = self.manage_btn.set_disabled(window, !signed_in, theme);

        let dir_idx = direction_index(config.direction_filter);
        let _ = self.dir_seg.set_selected(window, dir_idx, theme);

        let chain_idx = chain_index(config.chain_filter);
        let _ = self
            .chain_select
            .set_selected(window, Some(chain_idx), theme);

        let win_idx = summary_window_index(config.summary_window);
        let _ = self
            .window_select
            .set_selected(window, Some(win_idx), theme);

        let count = config.active_filter_count();
        if force {
            self.filter_btn.sync_theme(window, theme);
        }
        if force || self.last_filter_count != count {
            self.last_filter_count = count;
            let count_label = (count > 0).then(|| format_smolstr!("{count}"));
            let _ = self.filter_btn.set_inline_label(window, count_label, theme);
            let _ = self.filter_btn.set_active(window, count > 0, theme);
            let tip = filter_button_a11y_text(lang, count);
            window.set_a11y_label(self.filter_btn.root(), tip.clone());
            window.set_tooltip(self.filter_btn.root(), Some(tip));
        }

        let alerts_active = config.sound_enabled || config.toast_enabled;
        if force {
            self.reminder_btn.sync_theme(window, theme);
            let alert_tip = lang.text("widget.crypto_wallets.alerts_button");
            window.set_tooltip(self.reminder_btn.root(), Some(alert_tip.clone()));
            window.set_a11y_label(self.reminder_btn.root(), alert_tip);
            window.set_a11y_expanded(
                self.reminder_btn.root(),
                Some(self.is_reminder_popup_open()),
            );
        }
        if force || self.alerts_active != alerts_active {
            self.alerts_active = alerts_active;
            let _ = self
                .reminder_btn
                .set_icon(window, reminder_icon(alerts_active), theme);
            window.set_a11y_toggled(
                self.reminder_btn.root(),
                Some(if alerts_active {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                }),
            );
        }
    }

    pub fn sync_responsive_layout(&mut self, window: &mut Window, _theme: &Theme) -> bool {
        let w = window.node_screen_rect(self.body_root).size.width.value();
        let eff_w = if w > 1.0 {
            w
        } else {
            window.viewport().width.value()
        };
        let next_tier = ResponsiveTier::from_width(eff_w);
        if next_tier == self.responsive_tier {
            return false;
        }
        self.responsive_tier = next_tier;
        self.pool.last_tier = next_tier;

        let row_lay = data_row_layout(next_tier);
        let wide_parties_lay = wide_parties_layout(next_tier);
        let bottom_lay = compact_bottom_line_layout(next_tier);
        for slot in &self.pool.rows {
            let _ = window.set_layout_style(slot.row_node, row_lay.clone());
            let _ = window.set_layout_style(slot.wide_parties_node, wide_parties_lay.clone());
            let _ = window.set_layout_style(slot.bottom_line, bottom_lay.clone());
        }
        let _ = window.set_layout_style(self.counts_metric_node, summary_counts_layout(next_tier));
        true
    }

    pub fn compute_lane_capacity(&self, window: &Window, theme: &Theme, has_banner: bool) -> usize {
        let logical_h = self.responsive_tier.row_height();
        let dpr = window.scale().value().max(1.0);
        let row_phys_h = scale_logical_length(logical_h, dpr).max(1.0);
        let eff_row_h = row_phys_h / dpr;
        let slot_h = window.node_screen_rect(self.pool.slot).size.height.value();
        if slot_h > 1.0 {
            let phys_h = (slot_h * dpr).round();
            return ((phys_h / row_phys_h).floor() as usize).max(1);
        }
        let vp = window.viewport();
        let banner_pad = if has_banner { BANNER_ALLOWANCE_PX } else { 0.0 };
        let pane_header = theme.chrome.pane_header.value() + 1.0;
        let fixed_chrome = TOOLBAR_HEIGHT_PX + 2.0 + SUMMARY_BAR_HEIGHT_PX;
        let est_body = (vp.height.value() - pane_header - fixed_chrome - banner_pad).max(eff_row_h);
        ((est_body / eff_row_h).floor() as usize).max(1)
    }

    pub fn geometry_changed(&self, window: &Window) -> bool {
        let eff_row_h = effective_row_height(window, self.responsive_tier);
        let rect = window.node_screen_rect(self.pool.slot);
        let dom_rect = window.node_screen_rect(self.dominance_track);
        !rects_close(rect, self.pool.last_rect)
            || (eff_row_h - self.pool.last_eff_row_h).abs() > 0.05
            || !rects_close(dom_rect, self.last_dominance_rect)
    }

    pub fn sync_stream(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        engine: &WalletEngine,
        params: SyncPoolParams,
        flash: &mut WalletFlashTracker,
        candidates: &[FlashCandidate],
    ) {
        let SyncPoolParams {
            scroll_offset,
            missed_live_count,
            cap,
            tz_offset,
            allow_flash,
            force_styles,
        } = params;

        let theme = ui.theme.clone();
        let now_s = ui.window.clock_s();
        let reduce_motion = theme.config.reduce_motion || ui.window.reduce_motion();
        let tier_mode = self.responsive_tier;
        let logical_h = tier_mode.row_height();
        let eff_row_h = effective_row_height(ui.window, tier_mode);
        let bar_inset = row_inset_logical(ui.window);

        self.pool.row_h_cell.set(eff_row_h);
        ensure_pool_capacity(ui, &theme, &mut self.pool, cap, tier_mode);

        let slot_rect = ui.window.node_screen_rect(self.pool.slot);
        self.pool.last_rect = slot_rect;
        self.pool.last_eff_row_h = eff_row_h;

        let total_rows = engine.filtered_len();
        let visible_end = scroll_offset.saturating_add(cap).min(total_rows);
        self.pool.visible_scratch.clear();
        for f_idx in scroll_offset..visible_end {
            if let Some(&meta) = engine.filtered_meta(f_idx) {
                self.pool.visible_scratch.push(meta);
            }
        }

        self.pool
            .keyed
            .reconcile(self.pool.visible_scratch.iter().map(|m| m.id));
        for &vac_slot in self.pool.keyed.vacated() {
            deactivate_row_slot(ui.window, &mut self.pool.rows[vac_slot]);
        }

        self.pool.prev_ids_scratch.clear();
        for binding in self.pool.keyed.bindings() {
            self.pool
                .prev_ids_scratch
                .push(self.pool.rows[binding.slot].bound_id);
        }

        flash.reconcile(
            &self.pool.visible_scratch,
            &self.pool.prev_ids_scratch,
            candidates,
            FlashReconcileFlags {
                now_s,
                allow_trigger: allow_flash && scroll_offset == 0,
                reduce_motion,
            },
            &mut self.pool.flash_scratch,
        );

        let has_rect = slot_rect.size.width.value() > 1.0 && slot_rect.size.height.value() > 1.0;
        let left_edge = slot_rect.origin.x.value();
        let slot_w = slot_rect.size.width.value();
        let right_edge = left_edge + slot_w;
        let tz_secs = tz_offset.whole_seconds();
        let a11y_active = ui.window.is_a11y_active();
        let meta_rev = engine.meta_rev();
        let p = theme.palette;

        let mut eth_lbl_cache: Option<SmolStr> = None;
        let mut sol_lbl_cache: Option<SmolStr> = None;
        let kind_badge_ts = badge_text_style(&theme, p.text_secondary);
        let compact_kind_ts = single_line_meta_style(&theme, p.text_muted, TextAlign::End);
        let amount_ts = amount_text_style(&theme, p.text_primary);
        let usd_normal_ts = numeric_text_style(&theme, p.text_primary, TextAlign::End);
        let parties_ts = parties_text_style(&theme, p.text_secondary);
        let time_ts = summary_text_style(&theme, p.text_muted, TextAlign::End);

        self.pool.visible_count = self.pool.visible_scratch.len();
        for &binding in self.pool.keyed.bindings() {
            let vis_idx = binding.visible_index;
            let slot_idx = binding.slot;
            let meta = &self.pool.visible_scratch[vis_idx];
            let slot = &mut self.pool.rows[slot_idx];
            let flash_tone = FlashTone::from_direction(meta.direction());
            let tone_col = tone_color(&theme, flash_tone);
            let tier = meta.tier();
            let vol_ratio = engine.format_volume_ratio(meta);

            let content_changed = !binding.reused
                || force_styles
                || slot.bound_id != Some(meta.id)
                || slot.last_tier_mode != Some(tier_mode)
                || slot.last_meta_rev != meta_rev;
            let tz_changed = slot.last_tz_secs != tz_secs;

            if !slot.active {
                slot.active = true;
                let _ = ui
                    .window
                    .set_visual_style(slot.row_node, VisualStyle::default());
                ui.window.set_a11y_hidden(slot.row_node, false);
            }

            if content_changed {
                let chain = meta.chain();
                if force_styles || slot.last_chain != Some(chain) {
                    slot.last_chain = Some(chain);
                    let (c_lbl, c_fg, c_bg) = match chain {
                        WalletChain::Ethereum => (
                            eth_lbl_cache
                                .get_or_insert_with(|| lang.text("widget.crypto_wallets.chain_eth"))
                                .clone(),
                            p.info,
                            p.info_soft,
                        ),
                        WalletChain::Solana => (
                            sol_lbl_cache
                                .get_or_insert_with(|| lang.text("widget.crypto_wallets.chain_sol"))
                                .clone(),
                            p.accent,
                            p.accent_soft,
                        ),
                    };
                    let _ = ui.window.set_visual_style(
                        slot.chain_badge_box,
                        VisualStyle::default()
                            .with_background(c_bg)
                            .with_radius(theme.radius.base),
                    );
                    ui.window.set_text_content_paint_only(
                        slot.chain_badge_text,
                        TextContent::styled(c_lbl, badge_text_style(&theme, c_fg)),
                    );
                }

                let dir = meta.direction();
                if force_styles || slot.last_dir != Some(dir) {
                    slot.last_dir = Some(dir);
                    let (d_fg, d_bg) = direction_badge_colors(&theme, dir);
                    let _ = ui.window.set_visual_style(
                        slot.dir_badge_box,
                        VisualStyle::default()
                            .with_background(d_bg)
                            .with_radius(theme.radius.base),
                    );
                    ui.window.set_text_content_paint_only(
                        slot.dir_badge_text,
                        TextContent::styled(
                            SmolStr::new_static(dir.badge_label()),
                            badge_text_style(&theme, d_fg),
                        ),
                    );
                }

                let tx_kind = meta.tx_kind();
                if force_styles || slot.last_tx_kind != Some(tx_kind) {
                    slot.last_tx_kind = Some(tx_kind);
                    let kind_text = lang.text(tx_kind_label_key(tx_kind));
                    if force_styles || slot.last_kind_text != kind_text {
                        let same_shape = !slot.last_kind_text.is_empty()
                            && same_tabular_width_shape(
                                slot.last_kind_text.as_str(),
                                kind_text.as_str(),
                            );
                        slot.last_kind_text = kind_text.clone();
                        set_text_content_checked(
                            ui.window,
                            slot.kind_badge_text,
                            TextContent::styled(kind_text, kind_badge_ts.clone()),
                            same_shape,
                        );
                    }
                }

                if tier_mode == ResponsiveTier::Compact {
                    let asset_kind = meta.asset_kind();
                    let full_kind = format_smolstr!(
                        "{} · {}",
                        lang.text(asset_kind_label_key(asset_kind)),
                        slot.last_kind_text
                    );
                    if force_styles
                        || slot.last_tier_mode != Some(tier_mode)
                        || slot.last_compact_kind_text != full_kind
                    {
                        let same_shape = !slot.last_compact_kind_text.is_empty()
                            && same_tabular_width_shape(
                                slot.last_compact_kind_text.as_str(),
                                full_kind.as_str(),
                            );
                        slot.last_compact_kind_text = full_kind.clone();
                        set_text_content_checked(
                            ui.window,
                            slot.compact_kind_node,
                            TextContent::styled(full_kind, compact_kind_ts.clone()),
                            same_shape,
                        );
                    }
                }

                let sym = engine
                    .tokens()
                    .get(meta.token_id)
                    .map_or("", |t| t.symbol.as_str());
                let amt = engine
                    .payload(meta)
                    .map_or("--", |pl| pl.amount_display.as_str());
                let amt_text = format_smolstr!("{amt} {sym}");
                if force_styles || slot.last_amount_text != amt_text {
                    slot.last_amount_text = amt_text.clone();
                    ui.window.set_text_content_paint_only(
                        slot.amount_node,
                        TextContent::styled(amt_text, amount_ts.clone()),
                    );
                }

                let usd_text = if meta.has_usd() {
                    format_compact_usd(meta.usd_value)
                } else {
                    SmolStr::new_static("--")
                };
                if force_styles || slot.last_usd_text != usd_text || slot.last_tier != tier {
                    slot.last_usd_text = usd_text.clone();
                    let usd_ts = match tier {
                        TransferTier::Normal => usd_normal_ts.clone(),
                        TransferTier::Large | TransferTier::Whale => {
                            numeric_text_style(&theme, tone_col, TextAlign::End)
                        }
                    };
                    ui.window.set_text_content_paint_only(
                        slot.usd_node,
                        TextContent::styled(usd_text, usd_ts),
                    );
                }

                let from_disp = engine.addresses().display_name(meta.from_addr);
                let to_disp = engine.addresses().display_name(meta.to_addr);
                let parties_text = format_smolstr!("{from_disp} → {to_disp}");
                if force_styles
                    || slot.last_tier_mode != Some(tier_mode)
                    || slot.last_parties_text != parties_text
                {
                    slot.last_parties_text = parties_text.clone();
                    match tier_mode {
                        ResponsiveTier::Wide => {
                            ui.window.set_text_content_paint_only(
                                slot.wide_parties_node,
                                TextContent::styled(parties_text, parties_ts.clone()),
                            );
                        }
                        ResponsiveTier::Compact => {
                            ui.window.set_text_content_paint_only(
                                slot.compact_parties_node,
                                TextContent::styled(parties_text, parties_ts.clone()),
                            );
                        }
                    }
                }

                slot.last_tier_mode = Some(tier_mode);
                slot.last_meta_rev = meta_rev;
                slot.bound_id = Some(meta.id);
                slot.last_tier = tier;
                slot.a11y_dirty = true;
            }

            let ts_changed = force_styles || slot.last_ts != Some(meta.timestamp_ms) || tz_changed;
            let need_a11y = a11y_active && (content_changed || slot.a11y_dirty);
            if ts_changed || need_a11y {
                let time_text = format_time_hms(meta.timestamp_ms, tz_offset);
                if need_a11y {
                    let sym = engine
                        .tokens()
                        .get(meta.token_id)
                        .map_or("", |t| t.symbol.as_str());
                    let amt = engine
                        .payload(meta)
                        .map_or("--", |pl| pl.amount_display.as_str());
                    let a11y = format_transfer_a11y(lang, amt, sym, time_text.as_str());
                    ui.window
                        .set_a11y(slot.row_node, accesskit::Role::Row, a11y, None);
                    slot.a11y_dirty = false;
                }
                if ts_changed {
                    ui.window.set_text_content_paint_only(
                        slot.time_node,
                        TextContent::styled(time_text, time_ts.clone()),
                    );
                    slot.last_ts = Some(meta.timestamp_ms);
                    slot.last_tz_secs = tz_secs;
                }
            }

            if has_rect {
                let (base_y, row_actual_h) = row_node_vertical_span(
                    ui.window,
                    Some(slot.row_node),
                    slot_rect,
                    eff_row_h,
                    slot_idx,
                );
                let target_y = slot_rect.origin.y.value() + (vis_idx as f32) * eff_row_h;
                let translate_y = target_y - base_y;
                if !slot.bar_initialized || (slot.last_translate_y - translate_y).abs() > 0.05 {
                    if translate_y.abs() <= 0.05 {
                        slot.last_translate_y = 0.0;
                        if slot.has_translate_y {
                            slot.has_translate_y = false;
                            ui.window
                                .clear_motion_property(slot.row_node, PropertyKind::TranslateY);
                        }
                    } else {
                        slot.last_translate_y = translate_y;
                        slot.has_translate_y = true;
                        ui.window.set_motion_scalar(
                            slot.row_node,
                            PropertyKind::TranslateY,
                            translate_y,
                        );
                    }
                }

                let bar_y = target_y + bar_inset;
                let bar_h = (row_actual_h - bar_inset * 2.0).max(2.0);
                let target_w = if vol_ratio > 0.002 {
                    (slot_w * clamp_f32(vol_ratio, 0.0, 1.0)).max(2.0)
                } else {
                    0.0
                };
                let target_x = right_edge - target_w;

                if force_styles
                    || slot.last_bar_tone != Some(flash_tone)
                    || slot.last_bar_tier != tier
                {
                    let _ = ui
                        .window
                        .set_visual_style(slot.volume_bar, volume_bar_visual(tone_col, tier));
                    let _ = ui.window.set_visual_style(
                        slot.tier_accent,
                        VisualStyle::default().with_background(tone_col),
                    );
                    slot.last_bar_tone = Some(flash_tone);
                    slot.last_bar_tier = tier;
                }

                if target_w > 0.0 {
                    if (slot.last_y - bar_y).abs() > 0.05 || !slot.bar_initialized {
                        ui.window
                            .set_motion_scalar(slot.volume_bar, PropertyKind::RectY, bar_y);
                        slot.last_y = bar_y;
                    }
                    if (slot.last_h - bar_h).abs() > 0.05 || !slot.bar_initialized {
                        ui.window
                            .set_motion_scalar(slot.volume_bar, PropertyKind::RectH, bar_h);
                        slot.last_h = bar_h;
                    }
                }

                if !slot.bar_initialized
                    || (slot.last_bar_x - target_x).abs() > 0.25
                    || (slot.last_bar_w - target_w).abs() > 0.25
                {
                    ui.window
                        .set_motion_scalar(slot.volume_bar, PropertyKind::RectX, target_x);
                    ui.window
                        .set_motion_scalar(slot.volume_bar, PropertyKind::RectW, target_w);
                    ui.window.set_motion_scalar(
                        slot.volume_bar,
                        PropertyKind::Opacity,
                        if target_w > 0.0 { 1.0 } else { 0.0 },
                    );
                    slot.last_bar_x = target_x;
                    slot.last_bar_w = target_w;
                }

                let want_accent_w = match tier {
                    TransferTier::Normal => 0.0,
                    TransferTier::Large => LARGE_ACCENT_WIDTH_PX,
                    TransferTier::Whale => WHALE_ACCENT_WIDTH_PX,
                };
                if want_accent_w > 0.0 {
                    if !slot.last_accent_y.is_finite() || (slot.last_accent_y - bar_y).abs() > 0.05
                    {
                        ui.window
                            .set_motion_scalar(slot.tier_accent, PropertyKind::RectY, bar_y);
                        slot.last_accent_y = bar_y;
                    }
                    if !slot.last_accent_h.is_finite() || (slot.last_accent_h - bar_h).abs() > 0.05
                    {
                        ui.window
                            .set_motion_scalar(slot.tier_accent, PropertyKind::RectH, bar_h);
                        slot.last_accent_h = bar_h;
                    }
                    let accent_x_changed = !slot.last_accent_x.is_finite()
                        || (slot.last_accent_x - left_edge).abs() > 0.25;
                    if accent_x_changed
                        || (slot.accent_width - want_accent_w).abs() > 0.05
                        || !slot.bar_initialized
                    {
                        ui.window.set_motion_scalar(
                            slot.tier_accent,
                            PropertyKind::RectX,
                            left_edge,
                        );
                        ui.window.set_motion_scalar(
                            slot.tier_accent,
                            PropertyKind::RectW,
                            want_accent_w,
                        );
                        ui.window
                            .set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 1.0);
                        slot.last_accent_x = left_edge;
                        slot.accent_width = want_accent_w;
                    }
                } else if slot.accent_width > 0.0 || !slot.bar_initialized {
                    ui.window
                        .set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 0.0);
                    ui.window
                        .set_motion_scalar(slot.tier_accent, PropertyKind::RectW, 0.0);
                    slot.accent_width = 0.0;
                }

                let flash_action = self
                    .pool
                    .flash_scratch
                    .get(vis_idx)
                    .copied()
                    .unwrap_or(SlotFlashAction::EnsureOff);
                let flash_visible =
                    !matches!(flash_action, SlotFlashAction::EnsureOff) || slot.flash_active;
                if flash_visible {
                    if !slot.last_flash_y.is_finite() || (slot.last_flash_y - bar_y).abs() > 0.05 {
                        ui.window
                            .set_motion_scalar(slot.flash_bar, PropertyKind::RectY, bar_y);
                        slot.last_flash_y = bar_y;
                    }
                    if !slot.last_flash_h.is_finite() || (slot.last_flash_h - bar_h).abs() > 0.05 {
                        ui.window
                            .set_motion_scalar(slot.flash_bar, PropertyKind::RectH, bar_h);
                        slot.last_flash_h = bar_h;
                    }
                    if !slot.last_flash_x.is_finite()
                        || !slot.last_flash_w.is_finite()
                        || (slot.last_flash_x - left_edge).abs() > 0.25
                        || (slot.last_flash_w - slot_w).abs() > 0.25
                    {
                        ui.window
                            .set_motion_scalar(slot.flash_bar, PropertyKind::RectX, left_edge);
                        ui.window
                            .set_motion_scalar(slot.flash_bar, PropertyKind::RectW, slot_w);
                        slot.last_flash_x = left_edge;
                        slot.last_flash_w = slot_w;
                    }
                }
                apply_slot_flash(ui.window, &theme, slot, flash_action, force_styles);
                slot.bar_initialized = true;
            }
        }

        sync_jump_pill(
            ui.window,
            &theme,
            lang,
            &mut self.pool.jump_pill,
            scroll_offset > 0 && total_rows > 0,
            missed_live_count,
            force_styles,
        );

        let slot_h = slot_rect.size.height.value();
        if slot_h <= 0.5 {
            self.pool.scrollbar.sync(ui.window, 0.0, 0.0, 0.0);
        } else {
            let effective_vp_len = if cap > 0 {
                cap as f32 * eff_row_h
            } else {
                slot_h
            };
            self.pool.scrollbar.sync(
                ui.window,
                effective_vp_len,
                total_rows as f32 * eff_row_h,
                scroll_offset as f32 * eff_row_h,
            );
        }
        let _ = logical_h;
    }

    pub fn sync_summary_bar(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        summary: WindowSummary,
        snap: bool,
        force: bool,
    ) {
        let in_usd_s = format_compact_usd(summary.in_usd);
        let out_usd_s = format_compact_usd(summary.out_usd);
        let net_usd_s = format_signed_compact_usd(summary.net_usd);
        let in_text = t!(
            lang.translate(),
            "widget.crypto_wallets.summary_in",
            value = in_usd_s
        );
        let out_text = t!(
            lang.translate(),
            "widget.crypto_wallets.summary_out",
            value = out_usd_s
        );
        let net_text = t!(
            lang.translate(),
            "widget.crypto_wallets.summary_net",
            value = net_usd_s
        );
        let txs_s = t!(
            lang.translate(),
            "widget.crypto_wallets.summary_txs",
            count = summary.tx_count
        );
        let whales_s = t!(
            lang.translate(),
            "widget.crypto_wallets.summary_whales",
            count = summary.whale_count
        );
        let counts_text = if summary.whale_count > 0 {
            format_smolstr!("{txs_s} · {whales_s}")
        } else {
            txs_s
        };

        let now_s = window.clock_s();

        self.in_text_slot.sync(
            window,
            self.in_metric_node,
            in_text,
            || summary_text_style(theme, theme.market_color(true), TextAlign::Start),
            force,
            now_s,
        );
        self.out_text_slot.sync(
            window,
            self.out_metric_node,
            out_text,
            || summary_text_style(theme, theme.market_color(false), TextAlign::End),
            force,
            now_s,
        );
        let net_col = if summary.net_usd > 0.5 {
            theme.market_color(true)
        } else if summary.net_usd < -0.5 {
            theme.market_color(false)
        } else {
            theme.palette.text_secondary
        };
        self.net_text_slot.sync(
            window,
            self.net_metric_node,
            net_text,
            || summary_text_style(theme, net_col, TextAlign::End),
            force,
            now_s,
        );
        self.counts_text_slot.sync(
            window,
            self.counts_metric_node,
            counts_text,
            || summary_text_style(theme, theme.palette.text_muted, TextAlign::End),
            force,
            now_s,
        );

        let track_rect = window.node_screen_rect(self.dominance_track);
        let rect_changed = !rects_close(track_rect, self.last_dominance_rect);
        self.last_dominance_rect = track_rect;
        let tw = track_rect.size.width.value();
        let th = track_rect.size.height.value();
        if tw <= 1.0 || th <= 1.0 {
            window.set_motion_scalar(self.dominance_in_bar, PropertyKind::Opacity, 0.0);
            window.set_motion_scalar(self.dominance_out_bar, PropertyKind::Opacity, 0.0);
            self.dominance_initialized = false;
            return;
        }

        let r = clamp_f32(summary.ratio_up, 0.0, 1.0);
        let gap = if r > 0.002 && r < 0.998 && tw > 4.0 {
            DOMINANCE_GAP_PX
        } else {
            0.0
        };
        let avail = (tw - gap).max(0.0);
        let in_w = avail * r;
        let out_w = (avail - in_w).max(0.0);
        let tx = track_rect.origin.x.value();
        let ty = track_rect.origin.y.value();
        let out_x = tx + in_w + gap;

        window.set_motion_scalar(self.dominance_in_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_in_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_out_bar, PropertyKind::RectY, ty);
        window.set_motion_scalar(self.dominance_out_bar, PropertyKind::RectH, th);
        window.set_motion_scalar(self.dominance_in_bar, PropertyKind::Opacity, 1.0);
        window.set_motion_scalar(self.dominance_out_bar, PropertyKind::Opacity, 1.0);

        if snap || rect_changed || !self.dominance_initialized {
            window.set_motion_scalar(self.dominance_in_bar, PropertyKind::RectX, tx);
            window.set_motion_scalar(self.dominance_in_bar, PropertyKind::RectW, in_w);
            window.set_motion_scalar(self.dominance_out_bar, PropertyKind::RectX, out_x);
            window.set_motion_scalar(self.dominance_out_bar, PropertyKind::RectW, out_w);
            self.dominance_initialized = true;
            self.dominance_in_w = in_w;
            self.dominance_out_x = out_x;
            self.dominance_out_w = out_w;
        } else if (self.dominance_in_w - in_w).abs() > 0.2
            || (self.dominance_out_x - out_x).abs() > 0.2
            || (self.dominance_out_w - out_w).abs() > 0.2
        {
            let curve = pixel_spring(DOMINANCE_SPRING_STIFFNESS);
            window.set_motion_scalar(self.dominance_in_bar, PropertyKind::RectX, tx);
            window.animate_scalar(
                Some(self.dominance_in_bar),
                PropertyKind::RectW,
                self.dominance_in_w,
                in_w,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_out_bar),
                PropertyKind::RectX,
                self.dominance_out_x,
                out_x,
                curve,
                0.0,
            );
            window.animate_scalar(
                Some(self.dominance_out_bar),
                PropertyKind::RectW,
                self.dominance_out_w,
                out_w,
                curve,
                0.0,
            );
            self.dominance_in_w = in_w;
            self.dominance_out_x = out_x;
            self.dominance_out_w = out_w;
        }
    }

    pub fn sync_empty_notice(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        message: Option<SmolStr>,
        force: bool,
    ) {
        let visible = message.is_some();
        let next_text = message.unwrap_or_else(|| SmolStr::new_static(""));
        if force || self.empty_notice_visible != visible {
            self.empty_notice_visible = visible;
            let _ = window.set_visual_style(
                self.empty_notice_wrap,
                VisualStyle::default().with_opacity(if visible { 1.0 } else { 0.0 }),
            );
            window.set_a11y_hidden(self.empty_notice_wrap, !visible);
        }
        if force || self.last_empty_notice != next_text {
            self.last_empty_notice = next_text.clone();
            window.set_text_content_paint_only(
                self.empty_notice_text,
                TextContent::styled(
                    next_text,
                    single_line_meta_style(theme, theme.palette.text_muted, TextAlign::Center),
                ),
            );
        }
    }

    pub fn clear_content(&mut self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        self.pool.last_rect = window.node_screen_rect(self.pool.slot);
        self.pool.last_eff_row_h = effective_row_height(window, self.responsive_tier);
        self.pool.visible_count = 0;
        self.pool.keyed.clear();
        for slot in &mut self.pool.rows {
            deactivate_row_slot(window, slot);
        }
        hide_overlay_pair(window, &mut self.pool.hover);
        self.pool.hover_slot = None;
        hide_jump_pill(window, theme, &mut self.pool.jump_pill);
        self.pool.scrollbar.sync(window, 0.0, 0.0, 0.0);
        self.sync_summary_bar(window, theme, lang, WindowSummary::default(), true, true);
    }

    pub fn hit_test_row(
        &self,
        window: &Window,
        position: LogicalPoint,
        scroll_offset: usize,
        engine: &WalletEngine,
    ) -> Option<HoverTarget> {
        if self.pool.visible_count == 0 {
            return None;
        }
        let rect = window.node_screen_rect(self.pool.slot);
        if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
            return None;
        }
        let px_x = position.x.value();
        let px_y = position.y.value();
        if px_x < rect.origin.x.value()
            || px_x > rect.origin.x.value() + rect.size.width.value()
            || px_y < rect.origin.y.value()
            || px_y > rect.origin.y.value() + rect.size.height.value()
        {
            return None;
        }
        let eff_row_h = effective_row_height(window, self.responsive_tier);
        let slot_f = (px_y - rect.origin.y.value()) / eff_row_h;
        if !(slot_f.is_finite() && slot_f >= 0.0) {
            return None;
        }
        let visible_slot = slot_f.floor() as usize;
        if visible_slot >= self.pool.visible_count {
            return None;
        }
        let index = scroll_offset + visible_slot;
        let meta = engine.filtered_meta(index)?;
        Some(HoverTarget {
            index,
            visible_slot,
            transfer_id: meta.id,
        })
    }

    pub fn sync_hover_overlay(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        target: Option<(HoverTarget, TransferDirection)>,
    ) {
        let Some((t, dir)) = target else {
            hide_overlay_pair(window, &mut self.pool.hover);
            self.pool.hover_slot = None;
            return;
        };
        if self.pool.visible_count == 0 || t.visible_slot >= self.pool.visible_count {
            hide_overlay_pair(window, &mut self.pool.hover);
            self.pool.hover_slot = None;
            return;
        }
        let rect = window.node_screen_rect(self.pool.slot);
        if rect.size.width.value() <= 1.0 || rect.size.height.value() <= 1.0 {
            hide_overlay_pair(window, &mut self.pool.hover);
            self.pool.hover_slot = None;
            return;
        }
        let eff_row_h = effective_row_height(window, self.responsive_tier);
        let hairline = row_inset_logical(window);
        let (row_y, row_h) = row_node_vertical_span(
            window,
            self.pool.rows.get(t.visible_slot).map(|s| s.row_node),
            rect,
            eff_row_h,
            t.visible_slot,
        );
        let tone = FlashTone::from_direction(dir);
        if self.pool.hover.last_tone != Some(tone) {
            let col = tone_color(theme, tone);
            let _ = window.set_visual_style(
                self.pool.hover.edge_line,
                VisualStyle::default().with_background(col.with_opacity(HOVER_EDGE_LINE_OPACITY)),
            );
            self.pool.hover.last_tone = Some(tone);
        }
        set_motion_rect(
            window,
            self.pool.hover.row_veil,
            rect.origin.x.value(),
            row_y,
            rect.size.width.value(),
            row_h,
        );
        window.set_motion_scalar(self.pool.hover.row_veil, PropertyKind::Opacity, 1.0);
        set_motion_rect(
            window,
            self.pool.hover.edge_line,
            rect.origin.x.value(),
            row_y + row_h - hairline,
            rect.size.width.value(),
            hairline,
        );
        window.set_motion_scalar(self.pool.hover.edge_line, PropertyKind::Opacity, 1.0);
        self.pool.hover.visible = true;
        self.pool.hover_slot = Some(t.visible_slot);
    }

    pub fn open_filter_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        eth_selections: &[WalletSelection],
        sol_selections: &[WalletSelection],
        tokens_table: &TokenTable,
    ) {
        self.close_popup(ui.window);
        let distinct_tokens = tokens_table.distinct_symbols();
        let initial_tokens_rev = tokens_table.distinct_symbols_rev();
        let wallets_pool =
            build_wallets_pool(eth_selections, sol_selections, &config.selected_wallets);
        let wallets_shared = Rc::new(RefCell::new(wallets_pool.clone()));
        let wallet_options: Vec<SelectOption> = wallets_pool
            .iter()
            .map(|k| {
                SelectOption::new(
                    k.encoded_key(),
                    format_wallet_filter_label(k, &config.aliases),
                )
            })
            .collect();
        let selected_wallet_idx: Vec<usize> = config
            .selected_wallets
            .iter()
            .filter_map(|k| wallets_pool.iter().position(|p| p == k))
            .collect();

        let tokens_pool: Vec<SmolStr> = distinct_tokens;
        let tokens_shared = Rc::new(RefCell::new(tokens_pool.clone()));
        let mut token_options = Vec::with_capacity(tokens_pool.len() + 1);
        token_options.push(SelectOption::new(
            "__all__",
            lang.text("widget.crypto_wallets.min_usd_all"),
        ));
        for sym in &tokens_pool {
            token_options.push(SelectOption::new(sym.clone(), sym.clone()));
        }
        let token_selected_idx = config
            .selected_token
            .as_ref()
            .and_then(|t| {
                tokens_pool
                    .iter()
                    .position(|s| s.eq_ignore_ascii_case(t.as_str()))
            })
            .map_or(0, |i| i + 1);

        let asset_options: Vec<SelectOption> = WalletAssetKind::ALL
            .iter()
            .map(|&k| {
                SelectOption::new(
                    lang.text(asset_kind_label_key(k)),
                    lang.text(asset_kind_label_key(k)),
                )
            })
            .collect();
        let asset_indices = config.asset_kind_mask.to_indices();

        let tx_options: Vec<SelectOption> = WalletTxKind::ALL
            .iter()
            .map(|&k| {
                SelectOption::new(
                    lang.text(tx_kind_label_key(k)),
                    lang.text(tx_kind_label_key(k)),
                )
            })
            .collect();
        let tx_indices = config.tx_kind_mask.to_indices();

        let min_usd_options: Vec<SelectOption> = MinUsdFilter::ALL
            .iter()
            .map(|&m| SelectOption::new(lang.text(m.label_key()), lang.text(m.label_key())))
            .collect();
        let min_usd_idx = MinUsdFilter::ALL
            .iter()
            .position(|&m| m == config.min_usd)
            .unwrap_or(0);

        let eth_exp_options: Vec<SelectOption> = EthExplorer::ALL
            .iter()
            .map(|&e| SelectOption::new(lang.text(e.label_key()), lang.text(e.label_key())))
            .collect();
        let eth_exp_idx = EthExplorer::ALL
            .iter()
            .position(|&e| e == config.eth_explorer)
            .unwrap_or(0);

        let sol_exp_options: Vec<SelectOption> = SolExplorer::ALL
            .iter()
            .map(|&e| SelectOption::new(lang.text(e.label_key()), lang.text(e.label_key())))
            .collect();
        let sol_exp_idx = SolExplorer::ALL
            .iter()
            .position(|&e| e == config.sol_explorer)
            .unwrap_or(0);

        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let captured: Rc<RefCell<Option<FilterPopoverDom>>> = Rc::new(RefCell::new(None));
        let captured_out = Rc::clone(&captured);
        let children_dismiss: Rc<
            RefCell<
                Option<(
                    MultiSelectHandle,
                    SelectHandle,
                    MultiSelectHandle,
                    MultiSelectHandle,
                    SelectHandle,
                    SelectHandle,
                    SelectHandle,
                )>,
            >,
        > = Rc::new(RefCell::new(None));
        let children_build = Rc::clone(&children_dismiss);

        let title_text = lang.text("widget.crypto_wallets.filter_button");
        let reset_text = lang.text("widget.crypto_wallets.reset_filters");
        let lbl_wallet = lang.text("widget.crypto_wallets.wallet_filter_label");
        let lbl_token = lang.text("widget.crypto_wallets.token_filter_label");
        let lbl_asset = lang.text("widget.crypto_wallets.asset_kind_label");
        let lbl_tx = lang.text("widget.crypto_wallets.tx_kind_label");
        let lbl_min_usd = lang.text("widget.crypto_wallets.min_usd_label");
        let lbl_dust = lang.text("widget.crypto_wallets.hide_dust_spam");
        let lbl_eth_exp = lang.text("widget.crypto_wallets.eth_explorer");
        let lbl_sol_exp = lang.text("widget.crypto_wallets.sol_explorer");
        let all_placeholder = lang.text("widget.crypto_wallets.min_usd_all");
        let active_count = config.active_filter_count();
        let hide_dust = config.hide_dust_spam;
        let wallets_cb = Rc::clone(&wallets_shared);
        let tokens_cb = Rc::clone(&tokens_shared);
        let sm_gap = ui.theme.spacing.sm;

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(FILTER_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(title_text.clone())
            .open_anchored(
                ui,
                self.filter_btn.root(),
                move |c, root| {
                    let theme = c.theme.clone();
                    let p = theme.palette;
                    let sp = theme.spacing;

                    let header_row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .align_center()
                            .justify_between()
                            .gap(sp.xs, px(0.0)),
                        VisualStyle::default(),
                    );
                    let mut hdr_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
                    hdr_ts.wrap = TextWrap::NoWrap;
                    hdr_ts.overflow = TextOverflow::Ellipsis;
                    hdr_ts.max_lines = Some(1);
                    c.mount_text_styled(
                        header_row,
                        title_text,
                        hdr_ts,
                        LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
                    );
                    let q_reset = Rc::clone(&actions);
                    let reset_btn = Button::new(reset_text)
                        .tone(ButtonTone::Ghost)
                        .size(ControlSize::Xs)
                        .disabled(active_count == 0)
                        .mount_with(c, header_row, move || {
                            q_reset.borrow_mut().push(ViewAction::ResetPopoverFilters);
                        });

                    let q_wal = Rc::clone(&actions);
                    let ph_wallets = all_placeholder.clone();
                    let (_, wallet_select) = SettingRow::new(lbl_wallet)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiSelect::new(wallet_options, selected_wallet_idx)
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .clearable(true)
                                .placeholder(ph_wallets)
                                .mount_with(cc, slot, move |indices| {
                                    let pool_guard = wallets_cb.borrow();
                                    let chosen: Vec<WalletKey> = indices
                                        .iter()
                                        .filter_map(|&i| pool_guard.get(i).cloned())
                                        .collect();
                                    q_wal
                                        .borrow_mut()
                                        .push(ViewAction::SetSelectedWallets(chosen));
                                })
                        });

                    let q_tok = Rc::clone(&actions);
                    let (_, token_select) = SettingRow::new(lbl_token)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(token_options, Some(token_selected_idx))
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .mount_with(cc, slot, move |idx| {
                                    let tok = if idx == 0 {
                                        None
                                    } else {
                                        tokens_cb.borrow().get(idx - 1).cloned()
                                    };
                                    q_tok.borrow_mut().push(ViewAction::SelectToken(tok));
                                })
                        });

                    let q_asset = Rc::clone(&actions);
                    let ph_asset = all_placeholder.clone();
                    let (_, asset_select) = SettingRow::new(lbl_asset)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiSelect::new(asset_options, asset_indices)
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .clearable(true)
                                .placeholder(ph_asset)
                                .mount_with(cc, slot, move |indices| {
                                    q_asset.borrow_mut().push(ViewAction::SetAssetKindMask(
                                        AssetKindMask::from_indices(indices),
                                    ));
                                })
                        });

                    let q_tx = Rc::clone(&actions);
                    let (_, tx_select) = SettingRow::new(lbl_tx)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            MultiSelect::new(tx_options, tx_indices)
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .clearable(true)
                                .placeholder(all_placeholder)
                                .mount_with(cc, slot, move |indices| {
                                    q_tx.borrow_mut().push(ViewAction::SetTxKindMask(
                                        TxKindMask::from_indices(indices),
                                    ));
                                })
                        });

                    let q_usd = Rc::clone(&actions);
                    let (_, min_usd_select) = SettingRow::new(lbl_min_usd)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(min_usd_options, Some(min_usd_idx))
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .mount_with(cc, slot, move |idx| {
                                    if let Some(&opt) = MinUsdFilter::ALL.get(idx) {
                                        q_usd.borrow_mut().push(ViewAction::SelectMinUsd(opt));
                                    }
                                })
                        });

                    let q_dust = Rc::clone(&actions);
                    let dust_state = Rc::new(Cell::new(hide_dust));
                    let dust_cb_state = Rc::clone(&dust_state);
                    let (_, dust_switch) =
                        SettingRow::new(lbl_dust).mount_with(c, root, move |cc, slot| {
                            Switch::new(hide_dust).size(ControlSize::Xs).mount_with(
                                cc,
                                slot,
                                move || {
                                    let next = !dust_cb_state.get();
                                    dust_cb_state.set(next);
                                    q_dust
                                        .borrow_mut()
                                        .push(ViewAction::ToggleHideDustSpam(next));
                                },
                            )
                        });

                    let q_eexp = Rc::clone(&actions);
                    let (_, eth_exp_select) = SettingRow::new(lbl_eth_exp)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(eth_exp_options, Some(eth_exp_idx))
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .mount_with(cc, slot, move |idx| {
                                    if let Some(&opt) = EthExplorer::ALL.get(idx) {
                                        q_eexp
                                            .borrow_mut()
                                            .push(ViewAction::SelectEthExplorer(opt));
                                    }
                                })
                        });

                    let q_sexp = actions;
                    let (_, sol_exp_select) = SettingRow::new(lbl_sol_exp)
                        .control_width(px(FILTER_CONTROL_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            Select::new(sol_exp_options, Some(sol_exp_idx))
                                .size(ControlSize::Xs)
                                .width(px(FILTER_CONTROL_WIDTH_PX))
                                .mount_with(cc, slot, move |idx| {
                                    if let Some(&opt) = SolExplorer::ALL.get(idx) {
                                        q_sexp
                                            .borrow_mut()
                                            .push(ViewAction::SelectSolExplorer(opt));
                                    }
                                })
                        });

                    *children_build.borrow_mut() = Some((
                        wallet_select.clone(),
                        token_select.clone(),
                        asset_select.clone(),
                        tx_select.clone(),
                        min_usd_select.clone(),
                        eth_exp_select.clone(),
                        sol_exp_select.clone(),
                    ));
                    *captured_out.borrow_mut() = Some(FilterPopoverDom {
                        reset_btn,
                        wallets_pool,
                        wallets_shared,
                        wallet_select,
                        tokens_pool,
                        tokens_shared,
                        token_select,
                        last_tokens_rev: initial_tokens_rev,
                        tokens_refresh_pending: false,
                        asset_select,
                        tx_select,
                        min_usd_select,
                        dust_switch,
                        dust_state,
                        eth_exp_select,
                        sol_exp_select,
                    });
                },
                Some(Box::new(move |pid, win| {
                    if let Some((mut ws, mut ts, mut aks, mut tks, mut mus, mut ees, mut ses)) =
                        children_dismiss.borrow_mut().take()
                    {
                        let _ = ws.close(win);
                        let _ = ts.close(win);
                        let _ = aks.close(win);
                        let _ = tks.close(win);
                        let _ = mus.close(win);
                        let _ = ees.close(win);
                        let _ = ses.close(win);
                    }
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some(dom) = captured.borrow_mut().take() {
            ui.window
                .set_a11y_expanded(self.filter_btn.root(), Some(true));
            self.active_popup = Some(ActivePopup::FilterPopover {
                handle,
                dom: Box::new(dom),
            });
        }
    }

    pub fn needs_deferred_token_refresh(&self) -> bool {
        matches!(
            &self.active_popup,
            Some(ActivePopup::FilterPopover { dom, .. })
                if dom.tokens_refresh_pending && !dom.token_select.is_open()
        )
    }

    pub fn sync_open_filter_popover_tokens(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        tokens_table: &TokenTable,
    ) {
        let Some(ActivePopup::FilterPopover { dom, .. }) = &mut self.active_popup else {
            return;
        };
        let rev = tokens_table.distinct_symbols_rev();
        if dom.last_tokens_rev == rev && !dom.tokens_refresh_pending {
            return;
        }
        if dom.token_select.is_open() {
            dom.tokens_refresh_pending = true;
            return;
        }
        dom.last_tokens_rev = rev;
        dom.tokens_refresh_pending = false;
        let next_tokens = tokens_table.distinct_symbols();
        if dom.tokens_pool != next_tokens {
            let token_idx = config
                .selected_token
                .as_ref()
                .and_then(|t| {
                    next_tokens
                        .iter()
                        .position(|s| s.eq_ignore_ascii_case(t.as_str()))
                })
                .map_or(0, |i| i + 1);
            dom.tokens_pool = next_tokens.clone();
            *dom.tokens_shared.borrow_mut() = next_tokens.clone();
            let mut opts = Vec::with_capacity(next_tokens.len() + 1);
            opts.push(SelectOption::new(
                "__all__",
                lang.text("widget.crypto_wallets.min_usd_all"),
            ));
            for sym in &next_tokens {
                opts.push(SelectOption::new(sym.clone(), sym.clone()));
            }
            dom.token_select
                .set_options(window, opts, Some(token_idx), theme);
        }
    }

    pub fn sync_open_filter_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        eth_selections: &[WalletSelection],
        sol_selections: &[WalletSelection],
        tokens_table: &TokenTable,
    ) {
        let Some(ActivePopup::FilterPopover { dom, .. }) = &mut self.active_popup else {
            return;
        };
        let _ = dom
            .reset_btn
            .set_disabled(window, config.active_filter_count() == 0, theme);

        let next_wallets =
            build_wallets_pool(eth_selections, sol_selections, &config.selected_wallets);
        let wallet_indices: Vec<usize> = config
            .selected_wallets
            .iter()
            .filter_map(|k| next_wallets.iter().position(|p| p == k))
            .collect();
        if dom.wallets_pool != next_wallets {
            dom.wallets_pool = next_wallets.clone();
            *dom.wallets_shared.borrow_mut() = next_wallets.clone();
            let opts: Vec<SelectOption> = next_wallets
                .iter()
                .map(|k| {
                    SelectOption::new(
                        k.encoded_key(),
                        format_wallet_filter_label(k, &config.aliases),
                    )
                })
                .collect();
            dom.wallet_select
                .set_options(window, opts, wallet_indices, theme);
        } else {
            let _ = dom
                .wallet_select
                .set_selected(window, wallet_indices, theme);
        }

        let rev = tokens_table.distinct_symbols_rev();
        if dom.last_tokens_rev != rev || dom.tokens_refresh_pending {
            if dom.token_select.is_open() {
                dom.tokens_refresh_pending = true;
            } else {
                dom.last_tokens_rev = rev;
                dom.tokens_refresh_pending = false;
                let next_tokens = tokens_table.distinct_symbols();
                if dom.tokens_pool != next_tokens {
                    let token_idx = config
                        .selected_token
                        .as_ref()
                        .and_then(|t| {
                            next_tokens
                                .iter()
                                .position(|s| s.eq_ignore_ascii_case(t.as_str()))
                        })
                        .map_or(0, |i| i + 1);
                    dom.tokens_pool = next_tokens.clone();
                    *dom.tokens_shared.borrow_mut() = next_tokens.clone();
                    let mut opts = Vec::with_capacity(next_tokens.len() + 1);
                    opts.push(SelectOption::new(
                        "__all__",
                        lang.text("widget.crypto_wallets.min_usd_all"),
                    ));
                    for sym in &next_tokens {
                        opts.push(SelectOption::new(sym.clone(), sym.clone()));
                    }
                    dom.token_select
                        .set_options(window, opts, Some(token_idx), theme);
                } else {
                    let token_idx = config
                        .selected_token
                        .as_ref()
                        .and_then(|t| {
                            dom.tokens_pool
                                .iter()
                                .position(|s| s.eq_ignore_ascii_case(t.as_str()))
                        })
                        .map_or(0, |i| i + 1);
                    let _ = dom
                        .token_select
                        .set_selected(window, Some(token_idx), theme);
                }
            }
        } else {
            let token_idx = config
                .selected_token
                .as_ref()
                .and_then(|t| {
                    dom.tokens_pool
                        .iter()
                        .position(|s| s.eq_ignore_ascii_case(t.as_str()))
                })
                .map_or(0, |i| i + 1);
            let _ = dom
                .token_select
                .set_selected(window, Some(token_idx), theme);
        }

        let _ = dom
            .asset_select
            .set_selected(window, config.asset_kind_mask.to_indices(), theme);
        let _ = dom
            .tx_select
            .set_selected(window, config.tx_kind_mask.to_indices(), theme);
        let min_usd_idx = MinUsdFilter::ALL
            .iter()
            .position(|&m| m == config.min_usd)
            .unwrap_or(0);
        let _ = dom
            .min_usd_select
            .set_selected(window, Some(min_usd_idx), theme);
        dom.dust_state.set(config.hide_dust_spam);
        let _ = dom
            .dust_switch
            .set_checked(window, config.hide_dust_spam, theme);
        let eth_idx = EthExplorer::ALL
            .iter()
            .position(|&e| e == config.eth_explorer)
            .unwrap_or(0);
        let _ = dom
            .eth_exp_select
            .set_selected(window, Some(eth_idx), theme);
        let sol_idx = SolExplorer::ALL
            .iter()
            .position(|&e| e == config.sol_explorer)
            .unwrap_or(0);
        let _ = dom
            .sol_exp_select
            .set_selected(window, Some(sol_idx), theme);
    }

    pub fn open_reminder_popover(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
    ) {
        self.close_popup(ui.window);
        let title_text = lang.text("widget.crypto_wallets.alerts_button");
        let lbl_sound = lang.text("widget.crypto_wallets.sound_alerts");
        let lbl_min_audio = lang.text("widget.crypto_wallets.min_audio_usd");
        let lbl_toast = lang.text("widget.crypto_wallets.toast_alerts");
        let lbl_min_toast = lang.text("widget.crypto_wallets.min_toast_usd");
        let sound_on = config.sound_enabled;
        let min_audio = config.min_audio_usd;
        let toast_on = config.toast_enabled;
        let min_toast = config.min_toast_usd;
        let sm_gap = ui.theme.spacing.sm;
        let actions = Rc::clone(&self.actions);
        let q_dismiss = Rc::clone(&self.actions);
        let captured: Rc<RefCell<Option<ReminderPopoverDom>>> = Rc::new(RefCell::new(None));
        let captured_out = Rc::clone(&captured);

        let handle = Popover::new()
            .side(PopupSide::Bottom)
            .align(PopupAlign::End)
            .offset(4.0)
            .margin(6.0)
            .width(px(REMINDER_POPOVER_WIDTH_PX))
            .padding(LogicalEdges::all(sm_gap))
            .a11y_label(title_text.clone())
            .open_anchored(
                ui,
                self.reminder_btn.root(),
                move |c, root| {
                    let theme = c.theme.clone();
                    let p = theme.palette;

                    let mut hdr_ts = theme.text_style(TextRole::SectionTitle, p.text_primary);
                    hdr_ts.wrap = TextWrap::NoWrap;
                    hdr_ts.overflow = TextOverflow::Ellipsis;
                    hdr_ts.max_lines = Some(1);
                    c.mount_text_styled(
                        root,
                        title_text,
                        hdr_ts,
                        LayoutStyle::default().width_percent(1.0).min_width(px(0.0)),
                    );

                    let q_snd = Rc::clone(&actions);
                    let sound_state = Rc::new(Cell::new(sound_on));
                    let snd_cb_state = Rc::clone(&sound_state);
                    let lbl_sound_a11y = lbl_sound.clone();
                    let (_, sound_switch) =
                        SettingRow::new(lbl_sound).mount_with(c, root, move |cc, slot| {
                            let sw = Switch::new(sound_on).size(ControlSize::Xs).mount_with(
                                cc,
                                slot,
                                move || {
                                    let next = !snd_cb_state.get();
                                    snd_cb_state.set(next);
                                    q_snd
                                        .borrow_mut()
                                        .push(ViewAction::ToggleSoundEnabled(next));
                                },
                            );
                            cc.window.set_a11y_label(sw.root(), lbl_sound_a11y);
                            sw
                        });

                    let q_ma = Rc::clone(&actions);
                    let lbl_min_audio_a11y = lbl_min_audio.clone();
                    let (_, sound_min_input) = SettingRow::new(lbl_min_audio)
                        .control_width(px(REMINDER_INPUT_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            NumberInput::new(min_audio)
                                .min(0.0)
                                .step(1_000.0)
                                .precision(0)
                                .unit("USD")
                                .size(ControlSize::Xs)
                                .width(px(REMINDER_INPUT_WIDTH_PX))
                                .disabled(!sound_on)
                                .a11y_label(lbl_min_audio_a11y)
                                .mount_with(
                                    cc,
                                    slot,
                                    move |val| {
                                        if let Some(v) = val {
                                            q_ma.borrow_mut().push(ViewAction::SetMinAudioUsd(v));
                                        }
                                    },
                                    |_| {},
                                )
                        });

                    let q_tst = Rc::clone(&actions);
                    let toast_state = Rc::new(Cell::new(toast_on));
                    let tst_cb_state = Rc::clone(&toast_state);
                    let lbl_toast_a11y = lbl_toast.clone();
                    let (_, toast_switch) =
                        SettingRow::new(lbl_toast).mount_with(c, root, move |cc, slot| {
                            let sw = Switch::new(toast_on).size(ControlSize::Xs).mount_with(
                                cc,
                                slot,
                                move || {
                                    let next = !tst_cb_state.get();
                                    tst_cb_state.set(next);
                                    q_tst
                                        .borrow_mut()
                                        .push(ViewAction::ToggleToastEnabled(next));
                                },
                            );
                            cc.window.set_a11y_label(sw.root(), lbl_toast_a11y);
                            sw
                        });

                    let q_mt = actions;
                    let lbl_min_toast_a11y = lbl_min_toast.clone();
                    let (_, toast_min_input) = SettingRow::new(lbl_min_toast)
                        .control_width(px(REMINDER_INPUT_WIDTH_PX))
                        .mount_with(c, root, move |cc, slot| {
                            NumberInput::new(min_toast)
                                .min(0.0)
                                .step(10_000.0)
                                .precision(0)
                                .unit("USD")
                                .size(ControlSize::Xs)
                                .width(px(REMINDER_INPUT_WIDTH_PX))
                                .disabled(!toast_on)
                                .a11y_label(lbl_min_toast_a11y)
                                .mount_with(
                                    cc,
                                    slot,
                                    move |val| {
                                        if let Some(v) = val {
                                            q_mt.borrow_mut().push(ViewAction::SetMinToastUsd(v));
                                        }
                                    },
                                    |_| {},
                                )
                        });

                    *captured_out.borrow_mut() = Some(ReminderPopoverDom {
                        sound_switch,
                        sound_state,
                        sound_min_input,
                        toast_switch,
                        toast_state,
                        toast_min_input,
                    });
                },
                Some(Box::new(move |pid, _| {
                    q_dismiss.borrow_mut().push(ViewAction::PopupDismissed(pid));
                })),
            );

        if let Some(dom) = captured.borrow_mut().take() {
            ui.window
                .set_a11y_expanded(self.reminder_btn.root(), Some(true));
            self.active_popup = Some(ActivePopup::ReminderPopover {
                handle,
                dom: Box::new(dom),
            });
        }
    }

    pub fn sync_open_reminder_popover(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        config: &CryptoWalletsConfig,
    ) {
        let Some(ActivePopup::ReminderPopover { dom, .. }) = &mut self.active_popup else {
            return;
        };
        dom.sound_state.set(config.sound_enabled);
        let _ = dom
            .sound_switch
            .set_checked(window, config.sound_enabled, theme);
        if !config.sound_enabled
            && window
                .focused_node()
                .is_some_and(|f| window.is_same_or_ancestor(dom.sound_min_input.root(), f))
        {
            window.blur_focus();
        }
        let _ = dom
            .sound_min_input
            .set_disabled(window, !config.sound_enabled, theme);

        dom.toast_state.set(config.toast_enabled);
        let _ = dom
            .toast_switch
            .set_checked(window, config.toast_enabled, theme);
        if !config.toast_enabled
            && window
                .focused_node()
                .is_some_and(|f| window.is_same_or_ancestor(dom.toast_min_input.root(), f))
        {
            window.blur_focus();
        }
        let _ = dom
            .toast_min_input
            .set_disabled(window, !config.toast_enabled, theme);
    }

    pub fn open_row_context_menu(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        params: RowContextMenuParams,
    ) {
        self.close_popup(ui.window);
        let mut entries = Vec::with_capacity(14);
        if params.from_address.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "copy_from",
                    lang.text("widget.crypto_wallets.ctx_copy_from"),
                )
                .icon(IconName::Copy),
            ));
        }
        if params.to_address.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new("copy_to", lang.text("widget.crypto_wallets.ctx_copy_to"))
                    .icon(IconName::Copy),
            ));
        }
        if !params.tx_hash.is_empty() {
            entries.push(MenuEntry::Item(
                MenuItem::new("copy_tx", lang.text("widget.crypto_wallets.ctx_copy_tx"))
                    .icon(IconName::Copy),
            ));
        }
        if params.token_address.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "copy_token",
                    lang.text("widget.crypto_wallets.ctx_copy_token"),
                )
                .icon(IconName::Copy),
            ));
        }
        entries.push(MenuEntry::Divider);

        let tx_exp_name = lang.text(tx_explorer_label_key(
            config.eth_explorer,
            config.sol_explorer,
            params.chain,
        ));
        if !params.tx_hash.is_empty() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "open_tx",
                    t!(
                        lang.translate(),
                        "widget.crypto_wallets.ctx_open_tx",
                        explorer = tx_exp_name
                    ),
                )
                .icon(IconName::ExternalLink),
            ));
        }
        if params.token_address.is_some() {
            let tok_exp_name = lang.text(token_explorer_label_key(
                config.eth_explorer,
                config.sol_explorer,
                params.chain,
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "open_token",
                    t!(
                        lang.translate(),
                        "widget.crypto_wallets.ctx_open_token",
                        explorer = tok_exp_name
                    ),
                )
                .icon(IconName::ExternalLink),
            ));
        }

        entries.push(MenuEntry::Divider);
        if params.filter_address.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "filter_address",
                    lang.text("widget.crypto_wallets.ctx_filter_address"),
                )
                .icon(IconName::Filter),
            ));
        }
        if !params.token_symbol.is_empty() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "filter_token",
                    t!(
                        lang.translate(),
                        "widget.crypto_wallets.ctx_filter_token",
                        symbol = params.token_symbol
                    ),
                )
                .icon(IconName::Coins),
            ));
        }
        if params.has_active_filters {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "clear_filters",
                    lang.text("widget.crypto_wallets.ctx_clear_filters"),
                )
                .icon(IconName::FilterOff),
            ));
        }
        if params.counterparty.is_some() || params.alias_target.is_some() {
            entries.push(MenuEntry::Divider);
        }
        if params.counterparty.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "add_counterparty",
                    lang.text("widget.crypto_wallets.ctx_add_counterparty"),
                )
                .icon(IconName::Plus),
            ));
        }
        if params.alias_target.is_some() {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "set_alias",
                    lang.text("widget.crypto_wallets.ctx_set_alias"),
                )
                .icon(IconName::PencilSimpleLine),
            ));
        }

        let q = Rc::clone(&self.actions);
        let handle = ContextMenu::new(entries).min_width(px(220.0)).open_at(
            ui,
            params.position,
            move |id| {
                let act = match id.as_str() {
                    "copy_from" => params.from_address.clone().map(ViewAction::ContextCopy),
                    "copy_to" => params.to_address.clone().map(ViewAction::ContextCopy),
                    "copy_tx" => Some(ViewAction::ContextCopy(params.tx_hash.clone())),
                    "copy_token" => params.token_address.clone().map(ViewAction::ContextCopy),
                    "open_tx" => Some(ViewAction::ContextOpenTx(
                        params.chain,
                        params.tx_hash.clone(),
                    )),
                    "open_token" => params
                        .token_address
                        .clone()
                        .map(|addr| ViewAction::ContextOpenToken(params.chain, addr)),
                    "filter_address" => params
                        .filter_address
                        .clone()
                        .map(ViewAction::ContextFilterAddress),
                    "filter_token" => {
                        Some(ViewAction::ContextFilterToken(params.token_symbol.clone()))
                    }
                    "clear_filters" => Some(ViewAction::ContextClearFilters),
                    "add_counterparty" => params
                        .counterparty
                        .clone()
                        .map(ViewAction::ContextAddCounterparty),
                    "set_alias" => params.alias_target.clone().map(ViewAction::ContextSetAlias),
                    _ => None,
                };
                if let Some(action) = act {
                    q.borrow_mut().push(action);
                }
            },
        );
        self.active_popup = Some(ActivePopup::ContextMenu { handle });
    }

    pub fn close_popup(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopup::FilterPopover { handle, mut dom } => {
                    window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                    let _ = dom.wallet_select.close(window);
                    let _ = dom.token_select.close(window);
                    let _ = dom.asset_select.close(window);
                    let _ = dom.tx_select.close(window);
                    let _ = dom.min_usd_select.close(window);
                    let _ = dom.eth_exp_select.close(window);
                    let _ = dom.sol_exp_select.close(window);
                    let _ = handle.dismiss(window);
                }
                ActivePopup::ReminderPopover { handle, .. } => {
                    window.set_a11y_expanded(self.reminder_btn.root(), Some(false));
                    let _ = handle.dismiss(window);
                }
                ActivePopup::ContextMenu { handle } => {
                    let _ = handle.close(window);
                }
            }
        }
    }

    pub fn close_popup_immediately(&mut self, window: &mut Window) {
        if let Some(pop) = self.active_popup.take() {
            match pop {
                ActivePopup::FilterPopover { handle, .. } => {
                    window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                    let _ = window.close_overlay_immediately(handle.id());
                }
                ActivePopup::ReminderPopover { handle, .. } => {
                    window.set_a11y_expanded(self.reminder_btn.root(), Some(false));
                    let _ = window.close_overlay_immediately(handle.id());
                }
                ActivePopup::ContextMenu { handle } => {
                    let _ = window.close_overlay_immediately(handle.id());
                }
            }
        }
    }

    pub fn handle_popup_dismissed(&mut self, window: &mut Window, pid: PopupId) {
        match &self.active_popup {
            Some(ActivePopup::FilterPopover { handle, .. }) if handle.id() == pid => {
                window.set_a11y_expanded(self.filter_btn.root(), Some(false));
                self.active_popup = None;
            }
            Some(ActivePopup::ReminderPopover { handle, .. }) if handle.id() == pid => {
                window.set_a11y_expanded(self.reminder_btn.root(), Some(false));
                self.active_popup = None;
            }
            _ => {}
        }
    }

    pub fn sync_popup_dismissed(&mut self, window: &Window) -> bool {
        if matches!(self.active_popup, Some(ActivePopup::ContextMenu { .. }))
            && !window.has_open_popups()
        {
            self.active_popup = None;
            return true;
        }
        false
    }

    pub fn apply_theme_and_locale(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        config: &CryptoWalletsConfig,
        signed_in: bool,
    ) {
        self.close_popup_immediately(ui.window);
        let theme = ui.theme.clone();
        let div = theme.palette.divider;

        ui.set_a11y(
            self.body_root,
            accesskit::Role::Grid,
            lang.text("widget.names.crypto_wallets"),
            None,
        );

        let _ = self.chain_select.close(ui.window);
        let _ = self.window_select.close(ui.window);

        ui.clear_children(self.dir_seg_slot);
        self.dir_seg = mount_direction_segmented(
            ui,
            self.dir_seg_slot,
            lang,
            config.direction_filter,
            Rc::clone(&self.actions),
        );

        ui.clear_children(self.chain_select_slot);
        self.chain_select = mount_chain_select(
            ui,
            self.chain_select_slot,
            lang,
            config.chain_filter,
            Rc::clone(&self.actions),
        );

        ui.clear_children(self.window_select_slot);
        self.window_select = mount_window_select(
            ui,
            self.window_select_slot,
            lang,
            config.summary_window,
            Rc::clone(&self.actions),
        );

        let _ = self.search_input.set_placeholder(
            ui.window,
            lang.text("widget.crypto_wallets.search_placeholder"),
            &theme,
        );

        self.overflow.borrow_mut().reset_after_rebuild(
            ui.window,
            self.dir_seg.clone(),
            self.chain_select.clone(),
        );

        ui.set_visual_style(
            self.dominance_track,
            VisualStyle::default()
                .with_background(div)
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_in_bar,
            VisualStyle::default()
                .with_background(theme.market_color(true))
                .with_radius(theme.radius.base),
        );
        ui.set_visual_style(
            self.dominance_out_bar,
            VisualStyle::default()
                .with_background(theme.market_color(false))
                .with_radius(theme.radius.base),
        );

        self.pool.scrollbar.sync_theme(ui.window, &theme);
        self.sync_toolbar_controls(ui.window, &theme, lang, config, signed_in, true);
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.close_popup_immediately(window);
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct WalletHoverPayload {
    pub symbol: SmolStr,
    pub chain: WalletChain,
    pub direction: TransferDirection,
    pub tier: TransferTier,
    pub tx_hash: SmolStr,
    pub from_text: SmolStr,
    pub to_text: SmolStr,
    pub token_text: SmolStr,
    pub amount_text: SmolStr,
    pub usd_text: SmolStr,
    pub unit_price_text: SmolStr,
    pub tx_kind_text: SmolStr,
    pub asset_kind_text: SmolStr,
    pub time_text: SmolStr,
}

pub struct WalletHoverCard {
    handle: PersistentHoverCardHandle,
    header_title: NodeId,
    header_meta: NodeId,
    label_nodes: [NodeId; 9],
    value_nodes: [NodeId; 9],
    last_payload: Option<WalletHoverPayload>,
    surface_painted: bool,
}

impl WalletHoverCard {
    pub fn mount(ui: &mut UiContext<'_>, lang: &LanguageState) -> Self {
        let captured = Rc::new(Cell::new(None));
        let captured_out = Rc::clone(&captured);
        let labels = [
            lang.text("widget.crypto_wallets.tx_hash"),
            lang.text("widget.crypto_wallets.from"),
            lang.text("widget.crypto_wallets.to"),
            lang.text("widget.crypto_wallets.token"),
            lang.text("widget.crypto_wallets.tx_kind_label"),
            lang.text("widget.crypto_wallets.usd_value"),
            lang.text("widget.crypto_wallets.unit_price"),
            lang.text("widget.crypto_wallets.asset_kind_label"),
            lang.text("common.time"),
        ];
        let sp = ui.theme.spacing;

        let handle = HoverCard::new()
            .side(PopupSide::Left)
            .align(PopupAlign::Center)
            .offset(8.0)
            .margin(6.0)
            .width(px(HOVER_CARD_WIDTH_PX))
            .padding(LogicalEdges::all(sp.sm))
            .mount_persistent(ui, move |c, root| {
                let theme = c.theme.clone();
                let p = theme.palette;

                let hdr = c.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(20.0))
                        .align_center()
                        .justify_between()
                        .gap(theme.spacing.xs, px(0.0))
                        .overflow_hidden(),
                    VisualStyle::default(),
                );
                c.window.set_pointer_transparent(hdr, true);
                c.set_a11y_hidden(hdr, true);

                let header_title = c.mount_text_styled(
                    hdr,
                    SmolStr::new_static(""),
                    hover_header_title_style(&theme),
                    LayoutStyle::default()
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .overflow_hidden(),
                );
                c.window.set_pointer_transparent(header_title, true);

                let header_meta = c.mount_text_styled(
                    hdr,
                    SmolStr::new_static(""),
                    single_line_meta_style(&theme, p.accent, TextAlign::End),
                    LayoutStyle::default().flex_shrink(0.0),
                );
                c.window.set_pointer_transparent(header_meta, true);

                let _ = mount_divider(c, root, p.divider);

                let mut lbl_vec = Vec::with_capacity(9);
                let mut val_vec = Vec::with_capacity(9);
                for lbl_text in labels {
                    let row = c.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(18.0))
                            .align_center()
                            .justify_between()
                            .gap(theme.spacing.sm, px(0.0))
                            .overflow_hidden(),
                        VisualStyle::default(),
                    );
                    c.window.set_pointer_transparent(row, true);
                    let lbl = c.mount_text_styled(
                        row,
                        lbl_text,
                        single_line_meta_style(&theme, p.text_muted, TextAlign::Start),
                        LayoutStyle::default().flex_shrink(0.0),
                    );
                    c.window.set_pointer_transparent(lbl, true);
                    let val = c.mount_text_styled(
                        row,
                        SmolStr::new_static(""),
                        hover_value_style(&theme, p.text_primary),
                        LayoutStyle::default()
                            .flex_grow(1.0)
                            .flex_basis(px(0.0))
                            .min_width(px(0.0))
                            .overflow_hidden(),
                    );
                    c.window.set_pointer_transparent(val, true);
                    lbl_vec.push(lbl);
                    val_vec.push(val);
                }

                captured_out.set(Some((
                    header_title,
                    header_meta,
                    [
                        lbl_vec[0], lbl_vec[1], lbl_vec[2], lbl_vec[3], lbl_vec[4], lbl_vec[5],
                        lbl_vec[6], lbl_vec[7], lbl_vec[8],
                    ],
                    [
                        val_vec[0], val_vec[1], val_vec[2], val_vec[3], val_vec[4], val_vec[5],
                        val_vec[6], val_vec[7], val_vec[8],
                    ],
                )));
            });

        let _ = ui
            .window
            .set_visual_style(handle.root(), VisualStyle::default().with_opacity(0.0));
        let (header_title, header_meta, label_nodes, value_nodes) =
            captured.get().expect("wallet hover card nodes");

        Self {
            handle,
            header_title,
            header_meta,
            label_nodes,
            value_nodes,
            last_payload: None,
            surface_painted: false,
        }
    }

    pub fn root(&self) -> Option<NodeId> {
        self.handle.is_visible().then_some(self.handle.root())
    }

    pub const fn is_visible(&self) -> bool {
        self.handle.is_visible()
    }

    pub const fn value_nodes(&self) -> &[NodeId; 9] {
        &self.value_nodes
    }

    pub fn show(
        &mut self,
        ui: &mut UiContext<'_>,
        lang: &LanguageState,
        anchor: NodeId,
        payload: WalletHoverPayload,
    ) {
        let theme = ui.theme.clone();
        if (!self.surface_painted || !self.handle.is_visible())
            && ui.window.is_alive(self.handle.root())
        {
            self.surface_painted = true;
            self.handle.apply_theme(ui.window, &theme);
        }
        self.apply_payload(ui.window, &theme, lang, payload);
        self.handle.show_anchored(ui.window, anchor, &theme);
    }

    pub fn hide(&mut self, window: &mut Window, theme: &Theme) {
        self.handle.hide(window, theme);
        if window.is_alive(self.handle.root()) {
            let _ = window
                .set_visual_style(self.handle.root(), VisualStyle::default().with_opacity(0.0));
        }
        self.surface_painted = false;
    }

    pub fn unmount(&mut self, window: &mut Window) {
        self.handle.unmount(window);
        self.last_payload = None;
        self.surface_painted = false;
    }

    pub fn apply_locale(&self, window: &mut Window, theme: &Theme, lang: &LanguageState) {
        let keys = [
            "widget.crypto_wallets.tx_hash",
            "widget.crypto_wallets.from",
            "widget.crypto_wallets.to",
            "widget.crypto_wallets.token",
            "widget.crypto_wallets.tx_kind_label",
            "widget.crypto_wallets.usd_value",
            "widget.crypto_wallets.unit_price",
            "widget.crypto_wallets.asset_kind_label",
            "common.time",
        ];
        for (idx, key) in keys.iter().enumerate() {
            window.set_text_content_paint_only(
                self.label_nodes[idx],
                TextContent::styled(
                    lang.text(key),
                    single_line_meta_style(theme, theme.palette.text_muted, TextAlign::Start),
                ),
            );
        }
    }

    fn apply_payload(
        &mut self,
        window: &mut Window,
        theme: &Theme,
        lang: &LanguageState,
        payload: WalletHoverPayload,
    ) {
        if self.last_payload.as_ref() == Some(&payload) {
            return;
        }
        let chain_lbl = match payload.chain {
            WalletChain::Ethereum => lang.text("widget.crypto_wallets.chain_eth"),
            WalletChain::Solana => lang.text("widget.crypto_wallets.chain_sol"),
        };
        let tier_suffix = match payload.tier {
            TransferTier::Normal => SmolStr::new_static(""),
            TransferTier::Large => {
                format_smolstr!(" · {}", lang.text("widget.crypto_wallets.badge_large"))
            }
            TransferTier::Whale => {
                format_smolstr!(" · {}", lang.text("widget.crypto_wallets.badge_whale"))
            }
        };
        let hdr_title = format_smolstr!("{} · {chain_lbl}", payload.amount_text);
        let hdr_meta = format_smolstr!("{}{tier_suffix}", payload.direction.badge_label());

        window.set_text_content_paint_only(
            self.header_title,
            TextContent::styled(hdr_title, hover_header_title_style(theme)),
        );
        let meta_col = tone_color(theme, FlashTone::from_direction(payload.direction));
        window.set_text_content_paint_only(
            self.header_meta,
            TextContent::styled(
                hdr_meta,
                single_line_meta_style(theme, meta_col, TextAlign::End),
            ),
        );

        let values = [
            &payload.tx_hash,
            &payload.from_text,
            &payload.to_text,
            &payload.token_text,
            &payload.tx_kind_text,
            &payload.usd_text,
            &payload.unit_price_text,
            &payload.asset_kind_text,
            &payload.time_text,
        ];
        for (idx, val) in values.iter().enumerate() {
            window.set_text_content_paint_only(
                self.value_nodes[idx],
                TextContent::styled(
                    (*val).clone(),
                    hover_value_style(theme, theme.palette.text_primary),
                ),
            );
        }
        self.last_payload = Some(payload);
    }
}

const fn reminder_icon(active: bool) -> IconName {
    if active {
        IconName::Bell
    } else {
        IconName::BellSlash
    }
}

fn node_width(win: &Window, node: NodeId) -> f32 {
    win.node_geometry(node)
        .map_or(0.0, |g| g.local_rect.size.width.value())
}

fn toolbar_slot_layout() -> LayoutStyle {
    LayoutStyle::default().row().align_center().flex_shrink(0.0)
}

fn search_wrap_layout() -> LayoutStyle {
    LayoutStyle::default()
        .row()
        .flex_grow(1.0)
        .flex_basis(px(TOOLBAR_SEARCH_MIN_WIDTH_PX))
        .min_width(px(TOOLBAR_SEARCH_MIN_WIDTH_PX))
        .overflow_hidden()
}

fn apply_stage_visibility(
    win: &mut Window,
    node: NodeId,
    visible: bool,
    visible_layout: LayoutStyle,
) {
    let lay = if visible {
        visible_layout
    } else {
        LayoutStyle::default().display_none()
    };
    let _ = win.set_layout_style(node, lay);
    win.set_a11y_hidden(node, !visible);
}

fn mount_direction_segmented(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: DirectionFilter,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SegmentedControlHandle {
    let options: Vec<SegmentedOption> = DirectionFilter::ALL
        .iter()
        .map(|&d| {
            let lbl = lang.text(d.label_key());
            SegmentedOption::new(d.label_key(), lbl.clone()).tooltip(lbl)
        })
        .collect();
    SegmentedControl::new(options, direction_index(active))
        .size(ControlSize::Xs)
        .a11y_label(lang.text("widget.crypto_wallets.dir_all"))
        .mount_with(ui, parent, move |idx| {
            if let Some(&dir) = DirectionFilter::ALL.get(idx) {
                actions.borrow_mut().push(ViewAction::SelectDirection(dir));
            }
        })
}

fn mount_chain_select(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: ChainFilter,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SelectHandle {
    let options: Vec<SelectOption> = ChainFilter::ALL
        .iter()
        .map(|&c| {
            let lbl = lang.text(c.label_key());
            SelectOption::new(lbl.clone(), lbl)
        })
        .collect();
    Select::new(options, Some(chain_index(active)))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(84.0))
        .mount_with(ui, parent, move |idx| {
            if let Some(&chain) = ChainFilter::ALL.get(idx) {
                actions.borrow_mut().push(ViewAction::SelectChain(chain));
            }
        })
}

fn mount_window_select(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    active: SummaryWindow,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> SelectHandle {
    let options: Vec<SelectOption> = SummaryWindow::ALL
        .iter()
        .map(|&w| {
            let lbl = lang.text(w.label_key());
            SelectOption::new(lbl.clone(), lbl)
        })
        .collect();
    Select::new(options, Some(summary_window_index(active)))
        .size(ControlSize::Xs)
        .fit_content(true)
        .popup_min_width(px(76.0))
        .popup_side(PopupSide::Top)
        .popup_align(PopupAlign::Start)
        .mount_with(ui, parent, move |idx| {
            if let Some(&w) = SummaryWindow::ALL.get(idx) {
                actions
                    .borrow_mut()
                    .push(ViewAction::SelectSummaryWindow(w));
            }
        })
}

fn mount_stream_pool(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    tier: ResponsiveTier,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> StreamPool {
    let slot = ui.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_height(px(0.0))
            .relative()
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.set_a11y(
        slot,
        accesskit::Role::List,
        lang.text("widget.names.crypto_wallets"),
        None,
    );

    let act_target = Rc::clone(&actions);
    ui.window
        .on_event(slot, EventPhase::Target, move |ev, _| match ev.event {
            RoutedEvent::PointerMove { position, .. }
            | RoutedEvent::PointerEnter { position, .. } => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::HoverMove(position));
                Propagation::Continue
            }
            RoutedEvent::PointerLeave => {
                act_target.borrow_mut().push(ViewAction::HoverLeave);
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Primary,
                ..
            } => {
                act_target.borrow_mut().push(ViewAction::ClickRow(position));
                Propagation::Continue
            }
            RoutedEvent::PointerDown {
                position,
                button: PointerButton::Secondary,
                ..
            } => {
                act_target
                    .borrow_mut()
                    .push(ViewAction::OpenRowContextMenu(position));
                Propagation::Stop
            }
            RoutedEvent::Scroll { delta_y, .. } if delta_y.is_finite() && delta_y != 0.0 => {
                act_target.borrow_mut().push(ViewAction::Scroll(delta_y));
                Propagation::Stop
            }
            _ => Propagation::Continue,
        });

    let act_bubble = Rc::clone(&actions);
    ui.window.on_event(slot, EventPhase::Bubble, move |ev, _| {
        if let RoutedEvent::Scroll { delta_y, .. } = ev.event
            && delta_y.is_finite()
            && delta_y != 0.0
        {
            act_bubble.borrow_mut().push(ViewAction::Scroll(delta_y));
            return Propagation::Stop;
        }
        Propagation::Continue
    });

    let bars_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(bars_layer, true);
    ui.set_a11y_hidden(bars_layer, true);

    let overlay_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(overlay_layer, true);
    ui.set_a11y_hidden(overlay_layer, true);

    let hover = HoverOverlayPair {
        row_veil: mount_motion_quad(
            ui,
            overlay_layer,
            VisualStyle::default().with_background(Color::WHITE.with_opacity(HOVER_ROW_OPACITY)),
        ),
        edge_line: mount_motion_quad(
            ui,
            overlay_layer,
            VisualStyle::default().with_background(
                ui.theme
                    .market_color(true)
                    .with_opacity(HOVER_EDGE_LINE_OPACITY),
            ),
        ),
        visible: false,
        last_tone: None,
    };

    let rows_layer = ui.mount_box(
        slot,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.window.set_pointer_transparent(rows_layer, true);

    let jump_pill = mount_jump_pill(ui, slot, lang, Rc::clone(&actions));

    let eff_row_h = effective_row_height(ui.window, tier);
    let row_h_cell = Rc::new(Cell::new(eff_row_h));
    let row_h_cb = Rc::clone(&row_h_cell);
    let act_scroll = actions;
    let scrollbar = OverlayScrollbar::vertical().mount(ui, slot, move |next_off| {
        let row_h = row_h_cb.get().max(1.0);
        let row_idx = (next_off / row_h).round().max(0.0) as usize;
        act_scroll
            .borrow_mut()
            .push(ViewAction::SetScrollOffset(row_idx));
    });

    StreamPool {
        slot,
        bars_layer,
        hover,
        hover_slot: None,
        rows_layer,
        jump_pill,
        scrollbar,
        row_h_cell,
        rows: Vec::with_capacity(32),
        keyed: KeyedSlotPool::with_capacity(0),
        keyed_cap: 0,
        visible_count: 0,
        last_rect: LogicalRect::ZERO,
        last_tier: tier,
        last_eff_row_h: eff_row_h,
        prev_ids_scratch: Vec::with_capacity(32),
        visible_scratch: Vec::with_capacity(32),
        flash_scratch: Vec::with_capacity(32),
    }
}

fn ensure_pool_capacity(
    ui: &mut UiContext<'_>,
    theme: &Theme,
    pool: &mut StreamPool,
    required: usize,
    tier: ResponsiveTier,
) {
    if required > pool.keyed_cap {
        pool.keyed.ensure_capacity(required);
        pool.keyed_cap = required;
    }
    if pool.rows.len() >= required {
        return;
    }
    let p = theme.palette;
    let pos_col = theme.market_color(true);
    let bar_vis = volume_bar_visual(pos_col, TransferTier::Normal);
    let flash_vis = VisualStyle::default().with_background(pos_col);
    let accent_vis = VisualStyle::default().with_background(pos_col);
    let row_lay = data_row_layout(tier);
    let wide_parties_lay = wide_parties_layout(tier);
    let bottom_lay = compact_bottom_line_layout(tier);

    while pool.rows.len() < required {
        let volume_bar = mount_motion_quad(ui, pool.bars_layer, bar_vis.clone());
        let flash_bar = mount_motion_quad(ui, pool.bars_layer, flash_vis.clone());
        let tier_accent = mount_motion_quad(ui, pool.bars_layer, accent_vis.clone());

        let row_node = ui.mount_box(
            pool.rows_layer,
            row_lay.clone(),
            VisualStyle::default().with_opacity(0.0),
        );
        ui.window.set_pointer_transparent(row_node, true);
        ui.set_a11y_hidden(row_node, true);

        let top_line = ui.mount_box(
            row_node,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(22.0))
                .align_center()
                .gap(theme.spacing.xs, px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ui.window.set_pointer_transparent(top_line, true);

        let chain_badge_box = ui.mount_box(
            top_line,
            LayoutStyle::default()
                .row()
                .width(px(28.0))
                .height(px(16.0))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.info_soft)
                .with_radius(theme.radius.base),
        );
        ui.window.set_pointer_transparent(chain_badge_box, true);
        let chain_badge_text = ui.mount_text_styled(
            chain_badge_box,
            SmolStr::new_static(""),
            badge_text_style(theme, p.info),
            LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(chain_badge_text, true);

        let dir_badge_box = ui.mount_box(
            top_line,
            LayoutStyle::default()
                .row()
                .width(px(34.0))
                .height(px(16.0))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.base),
        );
        ui.window.set_pointer_transparent(dir_badge_box, true);
        let dir_badge_text = ui.mount_text_styled(
            dir_badge_box,
            SmolStr::new_static(""),
            badge_text_style(theme, p.text_secondary),
            LayoutStyle::default().width_percent(1.0).flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(dir_badge_text, true);

        let kind_badge_box = ui.mount_box(
            top_line,
            LayoutStyle::default()
                .row()
                .height(px(16.0))
                .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                .align_center()
                .justify_center()
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(p.control)
                .with_radius(theme.radius.base),
        );
        ui.window.set_pointer_transparent(kind_badge_box, true);
        let kind_badge_text = ui.mount_text_styled(
            kind_badge_box,
            SmolStr::new_static(""),
            badge_text_style(theme, p.text_secondary),
            LayoutStyle::default().flex_shrink(0.0),
        );
        ui.window.set_pointer_transparent(kind_badge_text, true);

        let amount_node = ui.mount_text_styled(
            top_line,
            SmolStr::new_static(""),
            amount_text_style(theme, p.text_primary),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(amount_node, true);

        let usd_node = ui.mount_text_styled(
            top_line,
            SmolStr::new_static(""),
            numeric_text_style(theme, p.text_primary, TextAlign::End),
            LayoutStyle::default()
                .width(px(68.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(usd_node, true);

        let wide_parties_node = ui.mount_text_styled(
            top_line,
            SmolStr::new_static(""),
            parties_text_style(theme, p.text_secondary),
            wide_parties_lay.clone(),
        );
        ui.window.set_pointer_transparent(wide_parties_node, true);

        let time_node = ui.mount_text_styled(
            top_line,
            SmolStr::new_static(""),
            summary_text_style(theme, p.text_muted, TextAlign::End),
            LayoutStyle::default()
                .width(px(58.0))
                .flex_shrink(0.0)
                .overflow_hidden(),
        );
        ui.window.set_pointer_transparent(time_node, true);

        let bottom_line = ui.mount_box(row_node, bottom_lay.clone(), VisualStyle::default());
        ui.window.set_pointer_transparent(bottom_line, true);

        let compact_parties_node = ui.mount_text_styled(
            bottom_line,
            SmolStr::new_static(""),
            parties_text_style(theme, p.text_secondary),
            LayoutStyle::default()
                .flex_grow(1.0)
                .flex_basis(px(0.0))
                .min_width(px(0.0))
                .overflow_hidden(),
        );
        ui.window
            .set_pointer_transparent(compact_parties_node, true);

        let compact_kind_node = ui.mount_text_styled(
            bottom_line,
            SmolStr::new_static(""),
            single_line_meta_style(theme, p.text_muted, TextAlign::End),
            LayoutStyle::default().flex_shrink(0.0).overflow_hidden(),
        );
        ui.window.set_pointer_transparent(compact_kind_node, true);

        pool.rows.push(RowSlotDom {
            volume_bar,
            flash_bar,
            tier_accent,
            row_node,
            chain_badge_box,
            chain_badge_text,
            dir_badge_box,
            dir_badge_text,
            kind_badge_box,
            kind_badge_text,
            amount_node,
            usd_node,
            wide_parties_node,
            time_node,
            bottom_line,
            compact_parties_node,
            compact_kind_node,
            active: false,
            bound_id: None,
            last_tier_mode: None,
            last_meta_rev: u64::MAX,
            last_chain: None,
            last_dir: None,
            last_tx_kind: None,
            last_tier: TransferTier::Normal,
            last_amount_text: SmolStr::new_static(""),
            last_usd_text: SmolStr::new_static(""),
            last_parties_text: SmolStr::new_static(""),
            last_kind_text: SmolStr::new_static(""),
            last_compact_kind_text: SmolStr::new_static(""),
            last_ts: None,
            last_tz_secs: i32::MIN,
            last_bar_tone: None,
            last_bar_tier: TransferTier::Normal,
            last_flash_tone: None,
            flash_active: false,
            accent_width: 0.0,
            bar_initialized: false,
            has_translate_y: false,
            last_translate_y: 0.0,
            last_y: f32::NAN,
            last_h: f32::NAN,
            last_flash_x: f32::NAN,
            last_flash_w: f32::NAN,
            last_flash_y: f32::NAN,
            last_flash_h: f32::NAN,
            last_accent_x: f32::NAN,
            last_accent_y: f32::NAN,
            last_accent_h: f32::NAN,
            last_bar_x: 0.0,
            last_bar_w: 0.0,
            a11y_dirty: false,
        });
    }
    let _ = kind_badge_box_unused_check(&pool.rows);
}

fn kind_badge_box_unused_check(rows: &[RowSlotDom]) -> Option<NodeId> {
    rows.first().map(|r| r.kind_badge_box)
}

fn mount_jump_pill(
    ui: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<ViewAction>>>,
) -> JumpPillDom {
    let wrap = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .column()
            .align_center()
            .padding(LogicalEdges::xy(px(0.0), px(6.0)))
            .overflow_hidden(),
        VisualStyle::default(),
    );
    ui.set_local_layer(wrap, LocalLayer::Hud);
    ui.window.set_pointer_transparent(wrap, true);
    ui.set_a11y_hidden(wrap, true);

    let button = ui.mount_box(
        wrap,
        LayoutStyle::default()
            .row()
            .width(px(124.0))
            .height(px(22.0))
            .flex_shrink(0.0)
            .align_center()
            .justify_center()
            .gap(px(4.0), px(0.0))
            .padding(LogicalEdges::xy(px(8.0), px(0.0)))
            .overflow_hidden(),
        jump_pill_visual(&ui.theme, false),
    );
    ui.set_local_layer(button, LocalLayer::Hud);
    ui.set_cursor(button, Cursor::Pointer);
    ui.set_focusable(button, FocusPolicy::TabStop);
    ui.window.set_pointer_transparent(button, true);
    ui.set_a11y(
        button,
        accesskit::Role::Button,
        t!(
            lang.translate(),
            "widget.crypto_wallets.jump_to_latest",
            count = 0
        ),
        None,
    );
    ui.set_a11y_hidden(button, true);
    wire_click_handler(ui, button, false, move || {
        actions.borrow_mut().push(ViewAction::JumpToLatest);
    });

    let icon = Icon::new(IconName::ArrowLineUp)
        .size(px(11.0))
        .color(ui.theme.palette.accent)
        .mount(ui, button);
    ui.window.set_pointer_transparent(icon, true);
    ui.set_a11y_hidden(icon, true);

    let label = ui.mount_text_styled(
        button,
        SmolStr::new_static(""),
        single_line_meta_style(&ui.theme, ui.theme.palette.text_primary, TextAlign::Center),
        LayoutStyle::default()
            .flex_grow(1.0)
            .flex_basis(px(0.0))
            .min_width(px(0.0))
            .overflow_hidden(),
    );
    ui.window.set_pointer_transparent(label, true);
    ui.set_a11y_hidden(label, true);

    let _ = icon;
    JumpPillDom {
        button,
        label,
        visible: false,
        last_text: SmolStr::new_static(""),
    }
}

fn sync_jump_pill(
    window: &mut Window,
    theme: &Theme,
    lang: &LanguageState,
    pill: &mut JumpPillDom,
    visible: bool,
    missed_live_count: usize,
    force: bool,
) {
    if !visible {
        hide_jump_pill(window, theme, pill);
        return;
    }
    let text = t!(
        lang.translate(),
        "widget.crypto_wallets.jump_to_latest",
        count = missed_live_count
    );
    if !pill.visible || force {
        pill.visible = true;
        let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, true));
        window.set_pointer_transparent(pill.button, false);
        window.set_a11y_hidden(pill.button, false);
    }
    if force || pill.last_text != text {
        pill.last_text = text.clone();
        window.set_text_content_paint_only(
            pill.label,
            TextContent::styled(
                text.clone(),
                single_line_meta_style(theme, theme.palette.text_primary, TextAlign::Center),
            ),
        );
        window.set_a11y(pill.button, accesskit::Role::Button, text, None);
    }
}

fn hide_jump_pill(window: &mut Window, theme: &Theme, pill: &mut JumpPillDom) {
    if !pill.visible {
        return;
    }
    pill.visible = false;
    let _ = window.set_visual_style(pill.button, jump_pill_visual(theme, false));
    window.set_pointer_transparent(pill.button, true);
    window.set_a11y_hidden(pill.button, true);
}

fn apply_slot_flash(
    window: &mut Window,
    theme: &Theme,
    slot: &mut RowSlotDom,
    action: SlotFlashAction,
    force_styles: bool,
) {
    match action {
        SlotFlashAction::TriggerFresh {
            tone,
            peak_opacity,
            duration_s,
        } => {
            if force_styles || slot.last_flash_tone != Some(tone) {
                let col = tone_color(theme, tone);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_tone = Some(tone);
            }
            window.clear_motion_property(slot.flash_bar, PropertyKind::Opacity);
            window.animate_scalar(
                Some(slot.flash_bar),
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
            slot.flash_active = true;
        }
        SlotFlashAction::KeepRunning => {}
        SlotFlashAction::TransferRemaining {
            tone,
            from_opacity,
            remaining_s,
        } => {
            if force_styles || slot.last_flash_tone != Some(tone) {
                let col = tone_color(theme, tone);
                let _ = window
                    .set_visual_style(slot.flash_bar, VisualStyle::default().with_background(col));
                slot.last_flash_tone = Some(tone);
            }
            if from_opacity > 0.004 && remaining_s > 0.01 {
                window.clear_motion_property(slot.flash_bar, PropertyKind::Opacity);
                window.animate_scalar(
                    Some(slot.flash_bar),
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
                slot.flash_active = true;
            } else if slot.flash_active {
                window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
                slot.flash_active = false;
            }
        }
        SlotFlashAction::EnsureOff => {
            if slot.flash_active || !slot.bar_initialized {
                window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
                slot.flash_active = false;
            }
        }
    }
}

fn deactivate_row_slot(window: &mut Window, slot: &mut RowSlotDom) {
    if slot.active {
        slot.active = false;
        let _ = window.set_visual_style(slot.row_node, VisualStyle::default().with_opacity(0.0));
        window.set_a11y_hidden(slot.row_node, true);
    }
    if slot.has_translate_y {
        window.clear_motion_property(slot.row_node, PropertyKind::TranslateY);
        slot.has_translate_y = false;
    }
    slot.last_translate_y = 0.0;
    if slot.bar_initialized || slot.last_bar_w > 0.0 || slot.flash_active || slot.accent_width > 0.0
    {
        window.set_motion_scalar(slot.volume_bar, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.volume_bar, PropertyKind::RectW, 0.0);
        window.set_motion_scalar(slot.flash_bar, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.tier_accent, PropertyKind::Opacity, 0.0);
        window.set_motion_scalar(slot.tier_accent, PropertyKind::RectW, 0.0);
        slot.last_bar_w = 0.0;
        slot.last_y = f32::NAN;
        slot.last_h = f32::NAN;
        slot.last_flash_x = f32::NAN;
        slot.last_flash_w = f32::NAN;
        slot.last_flash_y = f32::NAN;
        slot.last_flash_h = f32::NAN;
        slot.last_accent_x = f32::NAN;
        slot.last_accent_y = f32::NAN;
        slot.last_accent_h = f32::NAN;
        slot.flash_active = false;
        slot.accent_width = 0.0;
        slot.bar_initialized = false;
    }
    slot.bound_id = None;
    slot.last_tier_mode = None;
    slot.a11y_dirty = false;
}

fn hide_overlay_pair(window: &mut Window, pair: &mut HoverOverlayPair) {
    if !pair.visible {
        return;
    }
    pair.visible = false;
    window.set_motion_scalar(pair.row_veil, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(pair.row_veil, PropertyKind::RectW, 0.0);
    window.set_motion_scalar(pair.edge_line, PropertyKind::Opacity, 0.0);
    window.set_motion_scalar(pair.edge_line, PropertyKind::RectW, 0.0);
}

fn mount_motion_quad(ui: &mut UiContext<'_>, parent: NodeId, vis: VisualStyle) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .absolute()
            .inset_xy(px(0.0), px(0.0))
            .size(px(1.0), px(1.0)),
        vis,
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    set_motion_rect(ui.window, node, 0.0, 0.0, 0.0, 0.0);
    ui.window
        .set_motion_scalar(node, PropertyKind::Opacity, 0.0);
    node
}

fn set_motion_rect(window: &mut Window, node: NodeId, x: f32, y: f32, w: f32, h: f32) {
    window.set_motion_scalar(node, PropertyKind::RectX, x);
    window.set_motion_scalar(node, PropertyKind::RectY, y);
    window.set_motion_scalar(node, PropertyKind::RectW, w);
    window.set_motion_scalar(node, PropertyKind::RectH, h);
}

fn mount_divider(ui: &mut UiContext<'_>, parent: NodeId, color: Color) -> NodeId {
    let node = ui.mount_box(
        parent,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(color),
    );
    ui.window.set_pointer_transparent(node, true);
    ui.set_a11y_hidden(node, true);
    node
}

fn format_wallet_filter_label(
    key: &WalletKey,
    aliases: &std::collections::BTreeMap<WalletKey, SmolStr>,
) -> SmolStr {
    let chain_tag = match key.chain {
        WalletChain::Ethereum => "ETH",
        WalletChain::Solana => "SOL",
    };
    match aliases.get(key) {
        Some(alias) if !alias.is_empty() => format_smolstr!(
            "[{chain_tag}] {alias} ({})",
            format_short_address(key.address.as_str())
        ),
        _ => format_smolstr!(
            "[{chain_tag}] {}",
            format_short_address(key.address.as_str())
        ),
    }
}

fn build_wallets_pool(
    eth: &[WalletSelection],
    sol: &[WalletSelection],
    selected: &[WalletKey],
) -> Vec<WalletKey> {
    let mut out = Vec::with_capacity(eth.len() + sol.len() + selected.len());
    for s in eth {
        out.push(WalletKey::new(
            WalletChain::Ethereum,
            s.address.to_smol_str(),
        ));
    }
    for s in sol {
        out.push(WalletKey::new(WalletChain::Solana, s.address.to_smol_str()));
    }
    for k in selected {
        if !out.contains(k) {
            out.push(k.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn pixel_spring(stiffness: f64) -> TransitionCurve {
    let mut cfg = SpringConfig::critical(stiffness, 1.0);
    cfg.rest_displacement = 0.35;
    cfg.rest_velocity = 4.0;
    TransitionCurve::Spring(cfg)
}

fn data_row_layout(tier: ResponsiveTier) -> LayoutStyle {
    LayoutStyle::default()
        .column()
        .width_percent(1.0)
        .height(px(tier.row_height()))
        .flex_shrink(0.0)
        .padding(LogicalEdges::xy(px(8.0), px(2.0)))
        .justify_center()
        .gap(px(0.0), px(2.0))
        .overflow_hidden()
}

fn wide_parties_layout(tier: ResponsiveTier) -> LayoutStyle {
    let base = LayoutStyle::default()
        .flex_grow(1.1)
        .flex_basis(px(0.0))
        .min_width(px(0.0))
        .overflow_hidden();
    match tier {
        ResponsiveTier::Wide => base,
        ResponsiveTier::Compact => base.display_none(),
    }
}

fn compact_bottom_line_layout(tier: ResponsiveTier) -> LayoutStyle {
    let base = LayoutStyle::default()
        .row()
        .width_percent(1.0)
        .height(px(18.0))
        .align_center()
        .gap(px(6.0), px(0.0))
        .min_width(px(0.0))
        .overflow_hidden();
    match tier {
        ResponsiveTier::Wide => base.display_none(),
        ResponsiveTier::Compact => base,
    }
}

fn summary_counts_layout(tier: ResponsiveTier) -> LayoutStyle {
    let base = LayoutStyle::default().flex_shrink(0.0).overflow_hidden();
    match tier {
        ResponsiveTier::Wide => base,
        ResponsiveTier::Compact => base.display_none(),
    }
}

fn jump_pill_visual(theme: &Theme, visible: bool) -> VisualStyle {
    let p = theme.palette;
    VisualStyle::default()
        .with_background(blend_over(p.glass_floating, p.canvas))
        .with_radius(theme.radius.base)
        .with_shadow(p.shadow_floating)
        .with_opacity(if visible { 1.0 } else { 0.0 })
}

fn volume_bar_visual(col: Color, tier: TransferTier) -> VisualStyle {
    let (a0, a1) = match tier {
        TransferTier::Normal => (0.04, 0.14),
        TransferTier::Large => (0.09, 0.22),
        TransferTier::Whale => (0.14, 0.30),
    };
    VisualStyle::default().with_gradient(GradientStyle {
        kind: GradientKind::Horizontal,
        start: col.with_opacity(a0),
        end: col.with_opacity(a1),
    })
}

fn tone_color(theme: &Theme, tone: FlashTone) -> Color {
    match tone {
        FlashTone::Positive => theme.market_color(true),
        FlashTone::Negative => theme.market_color(false),
        FlashTone::Neutral => theme.palette.accent,
    }
}

fn direction_badge_colors(theme: &Theme, dir: TransferDirection) -> (Color, Color) {
    let p = theme.palette;
    match dir {
        TransferDirection::Incoming => {
            let c = theme.market_color(true);
            (c, c.with_opacity(0.14))
        }
        TransferDirection::Outgoing => {
            let c = theme.market_color(false);
            (c, c.with_opacity(0.14))
        }
        TransferDirection::SelfTransfer => (p.info, p.info_soft),
        TransferDirection::Observed => (p.text_secondary, p.control),
    }
}

fn filter_button_a11y_text(lang: &LanguageState, count: usize) -> SmolStr {
    if count > 0 {
        t!(
            lang.translate(),
            "widget.crypto_wallets.active_filters_badge",
            count = count
        )
    } else {
        lang.text("widget.crypto_wallets.filter_button")
    }
}

fn badge_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::CompactLabel, color);
    ts.align = TextAlign::Center;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn fits_tabular_width_shape(candidate: &str, capacity: &str) -> bool {
    if candidate.len() > capacity.len() {
        return false;
    }
    let mut cap_chars = capacity.chars();
    for ca in candidate.chars() {
        let found = cap_chars.by_ref().any(|cb| match (ca, cb) {
            ('0'..='9', '0'..='9') => true,
            ('+' | '-', '+' | '-') => true,
            _ => ca == cb,
        });
        if !found {
            return false;
        }
    }
    true
}

fn same_tabular_width_shape(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut ia = a.chars();
    let mut ib = b.chars();
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) => {
                let matches = match (ca, cb) {
                    ('0'..='9', '0'..='9') => true,
                    ('+' | '-', '+' | '-') => true,
                    _ => ca == cb,
                };
                if !matches {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn set_text_content_checked(
    window: &mut Window,
    node: NodeId,
    content: TextContent,
    paint_only: bool,
) {
    if paint_only {
        window.set_text_content_paint_only(node, content);
    } else {
        window.set_text_content(node, content);
    }
}

fn amount_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color).with_weight(600);
    ts.align = TextAlign::Start;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn numeric_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Numeric, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn parties_text_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Code, color);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn summary_text_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = align;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Clip;
    ts
}

fn single_line_meta_style(theme: &Theme, color: Color, align: TextAlign) -> TextStyle {
    let mut ts = theme.text_style(TextRole::Meta, color);
    ts.align = align;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hover_header_title_style(theme: &Theme) -> TextStyle {
    let mut ts = theme
        .text_style(TextRole::ControlLabel, theme.palette.text_primary)
        .with_weight(600);
    ts.align = TextAlign::Start;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

fn hover_value_style(theme: &Theme, color: Color) -> TextStyle {
    let mut ts = theme.text_style(TextRole::NumericCompact, color);
    ts.align = TextAlign::End;
    ts.tabular_nums = true;
    ts.wrap = TextWrap::NoWrap;
    ts.overflow = TextOverflow::Ellipsis;
    ts.max_lines = Some(1);
    ts
}

pub fn effective_row_height(window: &Window, tier: ResponsiveTier) -> f32 {
    let dpr = window.scale().value().max(1.0);
    let phys = scale_logical_length(tier.row_height(), dpr).max(1.0);
    phys / dpr
}

fn row_inset_logical(window: &Window) -> f32 {
    let dpr = window.scale().value().max(1.0);
    snap_hairline_px(1.0, dpr) / dpr
}

fn row_node_vertical_span(
    window: &Window,
    row_node: Option<NodeId>,
    slot_rect: LogicalRect,
    eff_row_h: f32,
    idx: usize,
) -> (f32, f32) {
    if let Some(node) = row_node {
        let r = window.node_screen_rect(node);
        if r.size.height.value() > 1.0 {
            return (r.origin.y.value(), r.size.height.value());
        }
    }
    (
        slot_rect.origin.y.value() + (idx as f32) * eff_row_h,
        eff_row_h,
    )
}

fn rects_close(a: LogicalRect, b: LogicalRect) -> bool {
    (a.origin.x.value() - b.origin.x.value()).abs() <= 0.25
        && (a.origin.y.value() - b.origin.y.value()).abs() <= 0.25
        && (a.size.width.value() - b.size.width.value()).abs() <= 0.25
        && (a.size.height.value() - b.size.height.value()).abs() <= 0.25
}

const fn direction_index(filter: DirectionFilter) -> usize {
    match filter {
        DirectionFilter::All => 0,
        DirectionFilter::Incoming => 1,
        DirectionFilter::Outgoing => 2,
        DirectionFilter::SelfTransfer => 3,
    }
}

const fn chain_index(filter: ChainFilter) -> usize {
    match filter {
        ChainFilter::All => 0,
        ChainFilter::Ethereum => 1,
        ChainFilter::Solana => 2,
    }
}

const fn summary_window_index(window: SummaryWindow) -> usize {
    match window {
        SummaryWindow::M15 => 0,
        SummaryWindow::H1 => 1,
        SummaryWindow::H4 => 2,
        SummaryWindow::H24 => 3,
    }
}

pub fn unused_symbol_suppression_check() -> (Option<TextSpan>, Option<fn()>) {
    let _ = attach_button_motion as fn(&mut UiContext<'_>, NodeId, Color, Option<Color>, bool);
    (None, None)
}
