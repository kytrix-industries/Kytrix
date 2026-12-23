use std::{cell::RefCell, rc::Rc};

use data_core::{address::EvmAddress, decimal::Decimal};
use i18n::t;
use market_model::{
    hyperliquid::{HyperliquidMarginMode, HyperliquidOrderKind},
    market::{PositionSide, TradeSide},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    animation::PropertyKind,
    app::Window,
    color::Color,
    controls::{
        menu::{ContextMenu, MenuEntry, MenuHandle, MenuItem},
        scrollbar::{OverlayScrollbar, OverlayScrollbarHandle},
    },
    event::PointerButton,
    interaction::{EventPhase, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, clamp_f32, px},
    runtime::types::Dispatcher,
    style::{Cursor, VisualStyle},
    text::shaper::TextAlign,
    theme::{IconSize, SurfaceRole, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::{
    alerts::{fill_direction_label_key, ledger_kind_label_key},
    config::{ExplorerProvider, HyperliquidWalletConfig, SortDirection},
    engine::{
        LiveFeedEntry, LiveFeedKind, TableKind, TableQuery, TableSortColumn, WalletAccountState,
    },
    format::{
        DisplayPrecision, PRIVACY_MASK, PrivacyMask, decimal_to_f64, explorer_address_url,
        explorer_tx_url, format_clock_time, format_liq_distance, format_pct, format_relative_age,
        format_signed_pct, format_vault_lockup,
    },
    view::types::{
        LayoutMode, TABLE_HEADER_HEIGHT_PX, TABLE_ROW_HEIGHT_PX, ViewAction, bump_slot_update,
        bump_table_rebuild, ls, row_c, row_w, single_line_ts, update_text_diff,
    },
};

pub const MAX_TABLE_COLS: usize = 12;
const INITIAL_POOL_SLOTS: usize = 32;
const OVERSCAN_SLOTS: usize = 2;

#[derive(Clone, Copy)]
struct ColSpec {
    label_key: &'static str,
    sort_col: Option<TableSortColumn>,
    grow: f32,
    align: TextAlign,
    mono: bool,
}

const fn col(
    label_key: &'static str,
    sort_col: Option<TableSortColumn>,
    grow: f32,
    align: TextAlign,
    mono: bool,
) -> ColSpec {
    ColSpec {
        label_key,
        sort_col,
        grow,
        align,
        mono,
    }
}

const fn schema_cols(kind: TableKind, mode: LayoutMode) -> &'static [ColSpec] {
    let wide = matches!(mode, LayoutMode::SplitWide);
    match (kind, wide) {
        (TableKind::PerpPositions, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        1.15,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.dex",
                        None,
                        0.70,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        Some(TableSortColumn::Side),
                        0.65,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.position_value",
                        Some(TableSortColumn::Value),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.leverage",
                        Some(TableSortColumn::Leverage),
                        0.85,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.unrealized_pnl",
                        Some(TableSortColumn::Pnl),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.roe",
                        Some(TableSortColumn::Roe),
                        0.80,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.entry",
                        None,
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.mark",
                        Some(TableSortColumn::Price),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.liq_distance",
                        Some(TableSortColumn::LiqDistance),
                        1.25,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.funding_since_open",
                        Some(TableSortColumn::Funding),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::PerpPositions, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        1.10,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        Some(TableSortColumn::Side),
                        0.75,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.position_value",
                        Some(TableSortColumn::Value),
                        1.10,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.unrealized_pnl",
                        Some(TableSortColumn::Pnl),
                        1.10,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.liq_distance",
                        Some(TableSortColumn::LiqDistance),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::SpotBalances, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.asset",
                        Some(TableSortColumn::Coin),
                        1.00,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.asset_share",
                        Some(TableSortColumn::Share),
                        0.80,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.total",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.available",
                        None,
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.hold",
                        None,
                        0.85,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.avg_entry",
                        Some(TableSortColumn::AvgEntry),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.spot_upnl",
                        Some(TableSortColumn::Pnl),
                        1.25,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::SpotBalances, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.asset",
                        Some(TableSortColumn::Coin),
                        1.00,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.total",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.avg_entry",
                        Some(TableSortColumn::AvgEntry),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.spot_upnl",
                        Some(TableSortColumn::Pnl),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::VaultEquities, _) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.vault",
                        None,
                        1.60,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.vault_equity",
                        Some(TableSortColumn::Value),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.locked_until",
                        Some(TableSortColumn::Time),
                        1.10,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::OpenOrders, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.15,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.95,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.dex",
                        None,
                        0.70,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.65,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.order_type",
                        None,
                        0.90,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.trigger_price",
                        None,
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.reduce_only",
                        None,
                        0.75,
                        TextAlign::End,
                        false,
                    ),
                ]
            }
        }
        (TableKind::OpenOrders, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        1.05,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.70,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::HistoricalOrders, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.20,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.95,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.70,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.order_type",
                        None,
                        0.90,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.status",
                        Some(TableSortColumn::Status),
                        1.00,
                        TextAlign::End,
                        false,
                    ),
                ]
            }
        }
        (TableKind::HistoricalOrders, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        1.00,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.70,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.status",
                        Some(TableSortColumn::Status),
                        1.00,
                        TextAlign::End,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::TwapFills, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.20,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.twap_id",
                        None,
                        0.80,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.95,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.75,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.closed_pnl",
                        Some(TableSortColumn::Pnl),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::TwapFills, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        1.00,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.side",
                        None,
                        0.75,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.closed_pnl",
                        Some(TableSortColumn::Pnl),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::Fills, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.20,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.90,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.direction",
                        None,
                        1.15,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.price",
                        Some(TableSortColumn::Price),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.start_position",
                        None,
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.closed_pnl",
                        Some(TableSortColumn::Pnl),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.fee",
                        Some(TableSortColumn::Fee),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::Fills, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.95,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.direction",
                        None,
                        1.15,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.closed_pnl",
                        Some(TableSortColumn::Pnl),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        0.95,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::LedgerTransfers, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.20,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.kind",
                        None,
                        1.20,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.asset",
                        Some(TableSortColumn::Coin),
                        0.80,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.hash",
                        None,
                        1.10,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::LedgerTransfers, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.kind",
                        None,
                        1.15,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.quantity",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::FundingHistory, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.20,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.90,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.size",
                        Some(TableSortColumn::Size),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.funding_rate",
                        Some(TableSortColumn::Rate),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.funding",
                        Some(TableSortColumn::Funding),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.hash",
                        None,
                        1.10,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::FundingHistory, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.95,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.funding_rate",
                        Some(TableSortColumn::Rate),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.funding",
                        Some(TableSortColumn::Funding),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::LiveFeed, true) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        0.95,
                        TextAlign::Start,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.wallet",
                        None,
                        1.25,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.coin",
                        Some(TableSortColumn::Coin),
                        0.85,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.kind",
                        None,
                        1.30,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.hash",
                        None,
                        1.05,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
        (TableKind::LiveFeed, false) => {
            const {
                &[
                    col(
                        "widget.hyperliquid_wallet.wallet",
                        None,
                        1.15,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.kind",
                        None,
                        1.25,
                        TextAlign::Start,
                        false,
                    ),
                    col(
                        "widget.hyperliquid_wallet.usd_value",
                        Some(TableSortColumn::Value),
                        1.00,
                        TextAlign::End,
                        true,
                    ),
                    col(
                        "widget.hyperliquid_wallet.time",
                        Some(TableSortColumn::Time),
                        0.90,
                        TextAlign::End,
                        true,
                    ),
                ]
            }
        }
    }
}

struct HeaderCellDom {
    root: NodeId,
    label: NodeId,
    sort_icon: NodeId,
    sort_col: Option<TableSortColumn>,
    sort_col_ref: Rc<std::cell::Cell<Option<TableSortColumn>>>,
    active_dir: Option<SortDirection>,
    visible: bool,
}

struct TableRowSlotDom {
    root: NodeId,
    cells: [NodeId; MAX_TABLE_COLS],
    cache: [(SmolStr, Color); MAX_TABLE_COLS],
    active: bool,
    visible_cols: usize,
}

pub struct TableSyncContext<'a> {
    pub theme: &'a Theme,
    pub lang: &'a LanguageState,
    pub time_zone: UtcOffset,
    pub now_ms: i64,
    pub precision: &'a DisplayPrecision,
    pub privacy_mode: bool,
    pub explorer: ExplorerProvider,
    pub kind: TableKind,
    pub mode: LayoutMode,
    pub sort_col: TableSortColumn,
    pub sort_dir: SortDirection,
    pub scroll_y: f32,
}

#[derive(Clone, Debug)]
pub struct TableRowContextData {
    pub coin: Option<SmolStr>,
    pub address: Option<data_core::address::EvmAddress>,
    pub tx_hash: Option<SmolStr>,
}

pub struct TablePool {
    root: NodeId,
    headers: Vec<HeaderCellDom>,
    viewport: NodeId,
    rows_layer: NodeId,
    slots: Vec<TableRowSlotDom>,
    empty_notice: NodeId,
    empty_visible: bool,
    last_empty_text: SmolStr,
    scrollbar: OverlayScrollbarHandle,
    active_kind: Option<TableKind>,
    active_mode: Option<LayoutMode>,
    active_locale: Option<i18n::locale::Locale>,
    last_translate_y: f32,
    last_sb_state: (f32, f32, f32),
    last_viewport_h: f32,
    last_wallet_first_row: Option<usize>,
    last_wallet_sync_sig: Option<(
        EvmAddress,
        TableKind,
        u64,
        LayoutMode,
        TableSortColumn,
        SortDirection,
        bool,
        i32,
        i18n::locale::Locale,
        usize,
        usize,
        i64,
    )>,
    last_wallet_query: Option<TableQuery>,
    last_live_first_row: Option<usize>,
    scroll_y_ref: Rc<std::cell::Cell<f32>>,
    row_count_ref: Rc<std::cell::Cell<usize>>,
    context_menu: Option<MenuHandle>,
}

impl TablePool {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
    ) -> Self {
        let theme = ctx.theme.clone();
        let p = theme.palette;
        let sp = theme.spacing;

        let root = ctx.mount_box(
            parent,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let header_row = ctx.mount_surface(
            root,
            SurfaceRole::FlatRow,
            row_w(sp.xs.0)
                .height(px(TABLE_HEADER_HEIGHT_PX))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .align_center()
                .overflow_hidden(),
        );
        ctx.set_a11y(header_row, accesskit::Role::Row, "table header", None);

        let mut headers = Vec::with_capacity(MAX_TABLE_COLS);
        for _ in 0..MAX_TABLE_COLS {
            let cell = ctx.mount_box(header_row, ls().display_none(), VisualStyle::default());
            let label = ctx.mount_text_styled(
                cell,
                SmolStr::new_static(""),
                single_line_ts(
                    &theme,
                    TextRole::CompactLabel,
                    p.text_muted,
                    TextAlign::Start,
                ),
                ls().flex_shrink(1.0).min_width(px(0.0)),
            );
            ctx.window.set_pointer_transparent(label, true);
            let sort_icon = Icon::new(IconName::SortDesc)
                .size(IconSize::Xs.px())
                .color(p.accent)
                .mount(ctx, cell);
            ctx.window.set_pointer_transparent(sort_icon, true);
            ctx.set_layout_style(sort_icon, ls().display_none());
            let sort_col_ref = Rc::new(std::cell::Cell::new(None));
            let sc_cb = Rc::clone(&sort_col_ref);
            let q_hdr = Rc::clone(&actions);
            let w_hdr = dispatcher.clone();
            ctx.window.on_event(cell, EventPhase::Target, move |ev, _| {
                if matches!(
                    ev.event,
                    RoutedEvent::PointerDown {
                        button: PointerButton::Primary,
                        ..
                    }
                ) {
                    if let Some(sc) = sc_cb.get() {
                        q_hdr.borrow_mut().push(ViewAction::ToggleTableSort(sc));
                        w_hdr.wake();
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                } else {
                    Propagation::Continue
                }
            });
            headers.push(HeaderCellDom {
                root: cell,
                label,
                sort_icon,
                sort_col: None,
                sort_col_ref,
                active_dir: None,
                visible: false,
            });
        }

        ctx.mount_box(
            root,
            ls().width_percent(1.0).height(px(1.0)).flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let viewport = ctx.mount_box(
            root,
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .relative()
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let rows_layer = ctx.mount_box(
            viewport,
            ls().column().width_percent(1.0).flex_shrink(0.0),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(rows_layer, true);

        let mut slots = Vec::with_capacity(INITIAL_POOL_SLOTS);
        for _ in 0..INITIAL_POOL_SLOTS {
            slots.push(mount_row_slot(ctx, rows_layer, &theme));
        }

        let empty_notice = ctx.mount_text_styled(
            viewport,
            SmolStr::new_static(""),
            single_line_ts(&theme, TextRole::Meta, p.text_muted, TextAlign::Center),
            ls().absolute()
                .inset_xy(px(16.0), px(40.0))
                .width_percent(0.9),
        );
        ctx.window.set_pointer_transparent(empty_notice, true);
        ctx.window
            .set_motion_scalar(empty_notice, PropertyKind::Opacity, 0.0);

        let scroll_y_ref = Rc::new(std::cell::Cell::new(0.0f32));
        let row_count_ref = Rc::new(std::cell::Cell::new(0usize));

        let q_wheel = Rc::clone(&actions);
        let w_wheel = dispatcher.clone();
        let q_wheel_bubble = Rc::clone(&actions);
        let w_wheel_bubble = dispatcher.clone();
        let q_click = Rc::clone(&actions);
        let w_click = dispatcher.clone();
        let sy_ref = Rc::clone(&scroll_y_ref);
        let rc_ref = Rc::clone(&row_count_ref);

        ctx.window
            .on_event(viewport, EventPhase::Target, move |ev, _| match ev.event {
                RoutedEvent::Scroll { delta_y, .. } => {
                    let dy = -delta_y;
                    if dy.abs() > 0.1 {
                        q_wheel.borrow_mut().push(ViewAction::ScrollTable(dy));
                        w_wheel.wake();
                    }
                    Propagation::Stop
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Primary,
                    ..
                } => {
                    let local_y = position.y.0 - ev.current_rect.origin.y.0;
                    if local_y >= 0.0 {
                        let idx = ((local_y + sy_ref.get()) / TABLE_ROW_HEIGHT_PX).floor() as usize;
                        if idx < rc_ref.get() {
                            q_click.borrow_mut().push(ViewAction::TableRowClick(idx));
                            w_click.wake();
                        }
                    }
                    Propagation::Stop
                }
                RoutedEvent::PointerDown {
                    position,
                    button: PointerButton::Secondary,
                    ..
                } => {
                    let local_y = position.y.0 - ev.current_rect.origin.y.0;
                    if local_y >= 0.0 {
                        let idx = ((local_y + sy_ref.get()) / TABLE_ROW_HEIGHT_PX).floor() as usize;
                        if idx < rc_ref.get() {
                            q_click.borrow_mut().push(ViewAction::TableRightClick {
                                row_index: idx,
                                position,
                            });
                            w_click.wake();
                        }
                    }
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });

        ctx.window
            .on_event(viewport, EventPhase::Bubble, move |ev, _| {
                if let RoutedEvent::Scroll { delta_y, .. } = ev.event {
                    let dy = -delta_y;
                    if dy.abs() > 0.1 {
                        q_wheel_bubble
                            .borrow_mut()
                            .push(ViewAction::ScrollTable(dy));
                        w_wheel_bubble.wake();
                    }
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let q_sb = Rc::clone(&actions);
        let w_sb = dispatcher;
        let scrollbar = OverlayScrollbar::vertical().mount(ctx, viewport, move |next_y| {
            q_sb.borrow_mut().push(ViewAction::SetTableScroll(next_y));
            w_sb.wake();
        });

        Self {
            root,
            headers,
            viewport,
            rows_layer,
            slots,
            empty_notice,
            empty_visible: false,
            last_empty_text: SmolStr::new_static(""),
            scrollbar,
            active_kind: None,
            active_mode: None,
            active_locale: None,
            last_translate_y: 0.0,
            last_sb_state: (0.0, 0.0, 0.0),
            last_viewport_h: 320.0,
            last_wallet_first_row: None,
            last_wallet_sync_sig: None,
            last_wallet_query: None,
            last_live_first_row: None,
            scroll_y_ref,
            row_count_ref,
            context_menu: None,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn viewport_node(&self) -> NodeId {
        self.viewport
    }

    pub fn scroll_y(&self) -> f32 {
        self.scroll_y_ref.get()
    }

    pub const fn scrollbar(&self) -> &OverlayScrollbarHandle {
        &self.scrollbar
    }

    pub fn set_visible(&self, window: &mut Window, visible: bool) {
        let style = if visible {
            ls().column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden()
        } else {
            ls().display_none()
        };
        let _ = window.set_layout_style(self.root, style);
    }

    pub fn measured_viewport_height(&mut self, window: &Window) -> f32 {
        if let Some(geom) = window.node_geometry(self.viewport) {
            let h = geom.world_rect.size.height.value();
            if h > 16.0 {
                self.last_viewport_h = h;
                return h;
            }
        }
        self.last_viewport_h
    }

    pub fn close_context_menu(&mut self, window: &mut Window) {
        if let Some(menu) = self.context_menu.take() {
            menu.close(window);
        }
    }

    pub fn open_row_context_menu(
        &mut self,
        ctx: &mut UiContext<'_>,
        position: LogicalPoint,
        row_data: &TableRowContextData,
        has_coin_filter: bool,
        explorer: ExplorerProvider,
        actions: Rc<RefCell<Vec<ViewAction>>>,
        dispatcher: Dispatcher,
        lang: &LanguageState,
    ) {
        self.close_context_menu(ctx.window);
        let tr = lang.translate();
        let explorer_name = lang.text(explorer.label_key());
        let mut entries: Vec<MenuEntry> = Vec::new();

        if let Some(coin) = &row_data.coin {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("copy_coin:{coin}"),
                    t!(tr, "widget.hyperliquid_wallet.ctx_copy_coin", coin = coin),
                )
                .icon(IconName::Copy),
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("filter_coin:{coin}"),
                    t!(tr, "widget.hyperliquid_wallet.ctx_filter_coin", coin = coin),
                )
                .icon(IconName::Filter),
            ));
        }
        if has_coin_filter {
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    "clear_coin",
                    lang.text("widget.hyperliquid_wallet.ctx_clear_coin_filter"),
                )
                .icon(IconName::FilterOff),
            ));
        }
        if let Some(addr) = row_data.address {
            entries.push(MenuEntry::Divider);
            let hex = addr.to_hex();
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("copy_addr:{hex}"),
                    lang.text("widget.hyperliquid_wallet.ctx_copy_address"),
                )
                .icon(IconName::Copy),
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("open_addr:{hex}"),
                    t!(
                        tr,
                        "widget.hyperliquid_wallet.ctx_open_address",
                        explorer = explorer_name
                    ),
                )
                .icon(IconName::ExternalLink),
            ));
        }
        if let Some(tx) = &row_data.tx_hash
            && !tx.is_empty()
        {
            entries.push(MenuEntry::Divider);
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("copy_tx:{tx}"),
                    lang.text("widget.hyperliquid_wallet.ctx_copy_tx"),
                )
                .icon(IconName::Copy),
            ));
            entries.push(MenuEntry::Item(
                MenuItem::new(
                    format_smolstr!("open_tx:{tx}"),
                    t!(
                        tr,
                        "widget.hyperliquid_wallet.ctx_open_tx",
                        explorer = explorer_name
                    ),
                )
                .icon(IconName::ExternalLink),
            ));
        }
        if entries.is_empty() {
            return;
        }

        let handle = ContextMenu::new(entries).open_at(ctx, position, move |id| {
            let mut q = actions.borrow_mut();
            if let Some(coin) = id.strip_prefix("copy_coin:") {
                q.push(ViewAction::CopyText(SmolStr::new(coin)));
            } else if let Some(coin) = id.strip_prefix("filter_coin:") {
                q.push(ViewAction::FilterByCoin(SmolStr::new(coin)));
            } else if id == "clear_coin" {
                q.push(ViewAction::ClearCoinFilter);
            } else if let Some(addr) = id.strip_prefix("copy_addr:") {
                q.push(ViewAction::CopyText(SmolStr::new(addr)));
            } else if let Some(addr_hex) = id.strip_prefix("open_addr:")
                && let Ok(addr) = crate::config::normalize_wallet_address(addr_hex)
            {
                q.push(ViewAction::OpenUrl(explorer_address_url(explorer, addr)));
            } else if let Some(tx) = id.strip_prefix("copy_tx:") {
                q.push(ViewAction::CopyText(SmolStr::new(tx)));
            } else if let Some(tx) = id.strip_prefix("open_tx:") {
                q.push(ViewAction::OpenUrl(explorer_tx_url(explorer, tx)));
            }
            dispatcher.wake();
        });
        self.context_menu = Some(handle);
    }

    fn ensure_schema(
        &mut self,
        ctx: &mut UiContext<'_>,
        kind: TableKind,
        mode: LayoutMode,
        sort_col: TableSortColumn,
        sort_dir: SortDirection,
        lang: &LanguageState,
    ) {
        let locale = lang.current();
        let schema_changed = self.active_kind != Some(kind)
            || self.active_mode != Some(mode)
            || self.active_locale != Some(locale);

        if schema_changed {
            self.active_kind = Some(kind);
            self.active_mode = Some(mode);
            self.active_locale = Some(locale);
            self.last_wallet_sync_sig = None;
            bump_table_rebuild();

            let specs = schema_cols(kind, mode);
            let theme = ctx.theme.clone();
            let p = theme.palette;

            for (col_idx, hdr) in self.headers.iter_mut().enumerate() {
                if let Some(spec) = specs.get(col_idx) {
                    hdr.visible = true;
                    hdr.sort_col = spec.sort_col;
                    hdr.sort_col_ref.set(spec.sort_col);
                    hdr.active_dir = None;

                    let mut cell_lay = row_c(4.0)
                        .flex_grow(spec.grow)
                        .flex_basis(px(0.0))
                        .min_width(px(0.0))
                        .height_percent(1.0)
                        .overflow_hidden();
                    if matches!(spec.align, TextAlign::End) {
                        cell_lay = cell_lay.justify_end();
                    }
                    let _ = ctx.window.set_layout_style(hdr.root, cell_lay);
                    ctx.set_cursor(
                        hdr.root,
                        if spec.sort_col.is_some() {
                            Cursor::Pointer
                        } else {
                            Cursor::Default
                        },
                    );
                    let lbl_text = lang.text(spec.label_key);
                    let _ = ctx.window.set_text_content_paint_only(
                        hdr.label,
                        ui::text::shaper::TextContent::styled(
                            lbl_text,
                            single_line_ts(
                                &theme,
                                TextRole::CompactLabel,
                                p.text_muted,
                                spec.align,
                            ),
                        ),
                    );
                } else {
                    hdr.visible = false;
                    hdr.sort_col = None;
                    hdr.sort_col_ref.set(None);
                    let _ = ctx.window.set_layout_style(hdr.root, ls().display_none());
                }
            }

            let sp = theme.spacing;
            for slot in &mut self.slots {
                slot.visible_cols = specs.len();
                let _ = ctx.window.set_layout_style(
                    slot.root,
                    row_w(sp.xs.0)
                        .height(px(TABLE_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                        .align_center()
                        .overflow_hidden(),
                );
                for (col_idx, &cell_node) in slot.cells.iter().enumerate() {
                    if let Some(spec) = specs.get(col_idx) {
                        let role = if spec.mono {
                            TextRole::NumericCompact
                        } else {
                            TextRole::CompactLabel
                        };
                        let _ = ctx.window.set_layout_style(
                            cell_node,
                            ls().flex_grow(spec.grow)
                                .flex_basis(px(0.0))
                                .min_width(px(0.0)),
                        );
                        let _ = ctx.window.set_text_content_paint_only(
                            cell_node,
                            ui::text::shaper::TextContent::styled(
                                SmolStr::new_static(""),
                                single_line_ts(&theme, role, p.text_primary, spec.align),
                            ),
                        );
                        slot.cache[col_idx] = (SmolStr::new_static(""), p.text_primary);
                    } else {
                        let _ = ctx.window.set_layout_style(cell_node, ls().display_none());
                    }
                }
            }
        }

        let theme = &ctx.theme;
        let p = theme.palette;
        for hdr in &mut self.headers {
            if !hdr.visible {
                continue;
            }
            let is_active = hdr.sort_col.is_some_and(|c| c == sort_col);
            let next_dir = is_active.then_some(sort_dir);
            if hdr.active_dir != next_dir {
                hdr.active_dir = next_dir;
                match next_dir {
                    Some(dir) => {
                        let icon = match dir {
                            SortDirection::Asc => IconName::SortAsc,
                            SortDirection::Desc => IconName::SortDesc,
                        };
                        let sz = IconSize::Xs.px();
                        let _ = ctx
                            .window
                            .set_layout_style(hdr.sort_icon, ls().size(sz, sz).flex_shrink(0.0));
                        Icon::new(icon).size(sz).color(p.accent).update_node(
                            ctx.window,
                            hdr.sort_icon,
                            p.accent,
                        );
                        ctx.window.set_text_color(hdr.label, p.accent);
                    }
                    None => {
                        let _ = ctx
                            .window
                            .set_layout_style(hdr.sort_icon, ls().display_none());
                        ctx.window.set_text_color(hdr.label, p.text_muted);
                    }
                }
            }
        }
    }

    fn ensure_slot_capacity(
        &mut self,
        ctx: &mut UiContext<'_>,
        kind: TableKind,
        mode: LayoutMode,
        vp_h: f32,
    ) {
        let needed_slots = ((vp_h / TABLE_ROW_HEIGHT_PX).ceil() as usize + OVERSCAN_SLOTS).max(1);
        if needed_slots > self.slots.len() {
            self.last_wallet_sync_sig = None;
            let theme = ctx.theme.clone();
            let specs = schema_cols(kind, mode);
            let sp = theme.spacing;
            let p = theme.palette;
            while self.slots.len() < needed_slots {
                let mut slot = mount_row_slot(ctx, self.rows_layer, &theme);
                slot.visible_cols = specs.len();
                let _ = ctx.window.set_layout_style(
                    slot.root,
                    row_w(sp.xs.0)
                        .height(px(TABLE_ROW_HEIGHT_PX))
                        .flex_shrink(0.0)
                        .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                        .align_center()
                        .overflow_hidden(),
                );
                for (col_idx, &cell_node) in slot.cells.iter().enumerate() {
                    if let Some(spec) = specs.get(col_idx) {
                        let role = if spec.mono {
                            TextRole::NumericCompact
                        } else {
                            TextRole::CompactLabel
                        };
                        let _ = ctx.window.set_layout_style(
                            cell_node,
                            ls().flex_grow(spec.grow)
                                .flex_basis(px(0.0))
                                .min_width(px(0.0)),
                        );
                        let _ = ctx.window.set_text_content_paint_only(
                            cell_node,
                            ui::text::shaper::TextContent::styled(
                                SmolStr::new_static(""),
                                single_line_ts(&theme, role, p.text_primary, spec.align),
                            ),
                        );
                        slot.cache[col_idx] = (SmolStr::new_static(""), p.text_primary);
                    } else {
                        let _ = ctx.window.set_layout_style(cell_node, ls().display_none());
                    }
                }
                self.slots.push(slot);
            }
        }
    }

    pub fn sync_wallet_table(
        &mut self,
        ctx: &mut UiContext<'_>,
        sync: &TableSyncContext<'_>,
        wallet: &mut WalletAccountState,
        oracle: &crate::engine::FastPriceBook,
        query: &TableQuery,
        indices: &[usize],
    ) {
        self.ensure_schema(
            ctx,
            sync.kind,
            sync.mode,
            sync.sort_col,
            sync.sort_dir,
            sync.lang,
        );

        let vp_h = self.measured_viewport_height(ctx.window);
        self.ensure_slot_capacity(ctx, sync.kind, sync.mode, vp_h);

        let total_rows = indices.len();
        self.row_count_ref.set(total_rows);
        let content_h = total_rows as f32 * TABLE_ROW_HEIGHT_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        let scroll_y = clamp_f32(sync.scroll_y, 0.0, max_scroll);
        self.scroll_y_ref.set(scroll_y);

        let first_row = if total_rows == 0 {
            0
        } else {
            ((scroll_y / TABLE_ROW_HEIGHT_PX).floor() as usize).min(total_rows - 1)
        };
        let frac = if total_rows == 0 {
            0.0
        } else {
            scroll_y - first_row as f32 * TABLE_ROW_HEIGHT_PX
        };
        let next_ty = -frac;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            self.last_translate_y = next_ty;
            ctx.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_ty);
        }

        let data_rev = match sync.kind {
            TableKind::PerpPositions | TableKind::SpotBalances => {
                wallet.core_rev ^ wallet.price_rev.rotate_left(17)
            }
            TableKind::VaultEquities => wallet.vaults_rev,
            TableKind::OpenOrders | TableKind::HistoricalOrders => wallet.orders_rev,
            TableKind::TwapFills => wallet.twap_rev,
            TableKind::Fills => wallet.fills_rev,
            TableKind::LedgerTransfers => wallet.ledger_rev,
            TableKind::FundingHistory => wallet.fundings_rev,
            TableKind::LiveFeed => 0,
        };
        let time_bucket = if matches!(sync.kind, TableKind::VaultEquities) {
            sync.now_ms / 60_000
        } else {
            0
        };
        let sync_sig = (
            wallet.address,
            sync.kind,
            data_rev,
            sync.mode,
            sync.sort_col,
            sync.sort_dir,
            sync.privacy_mode,
            sync.time_zone.whole_seconds(),
            sync.lang.current(),
            first_row,
            total_rows,
            time_bucket,
        );
        if self.last_wallet_sync_sig == Some(sync_sig)
            && self.last_wallet_query.as_ref() == Some(query)
        {
            self.sync_scrollbar(ctx.window, vp_h, content_h, scroll_y);
            return;
        }
        self.last_wallet_sync_sig = Some(sync_sig);
        if self.last_wallet_query.as_ref() != Some(query) {
            self.last_wallet_query = Some(query.clone());
        }

        let empty_key = empty_key_for_kind(sync.kind, !query.search_coin.trim().is_empty());
        self.sync_empty_state(ctx.window, sync.lang.text(empty_key), total_rows == 0);

        let exposure = matches!(
            sync.kind,
            TableKind::PerpPositions | TableKind::SpotBalances
        )
        .then(|| wallet.exposure_arc(oracle));

        let pool_len = self.slots.len();
        let vis_end = (first_row + pool_len).min(total_rows);
        let vis_slice = &indices[first_row..vis_end];

        let mut row_cells: [(SmolStr, Color); MAX_TABLE_COLS] =
            std::array::from_fn(|_| (SmolStr::new_static(""), sync.theme.palette.text_primary));

        for (slot_idx, &rec_idx) in vis_slice.iter().enumerate() {
            let slot = &mut self.slots[slot_idx];
            if !slot.active {
                slot.active = true;
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_a11y_hidden(slot.root, false);
            }
            let col_count =
                format_wallet_row(sync, wallet, exposure.as_deref(), rec_idx, &mut row_cells);
            let mut slot_dirty = false;
            for c in 0..col_count.min(slot.visible_cols) {
                if update_text_diff(
                    ctx.window,
                    slot.cells[c],
                    &mut slot.cache[c],
                    std::mem::take(&mut row_cells[c].0),
                    row_cells[c].1,
                ) {
                    slot_dirty = true;
                }
            }
            if slot_dirty {
                bump_slot_update();
            }
        }

        for slot in &mut self.slots[vis_slice.len()..] {
            if slot.active {
                slot.active = false;
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                ctx.window.set_a11y_hidden(slot.root, true);
                for c in 0..slot.visible_cols {
                    let _ = update_text_diff(
                        ctx.window,
                        slot.cells[c],
                        &mut slot.cache[c],
                        SmolStr::new_static(""),
                        sync.theme.palette.text_primary,
                    );
                }
            }
        }

        self.sync_scrollbar(ctx.window, vp_h, content_h, scroll_y);
        self.last_wallet_first_row = Some(first_row);
    }

    pub fn sync_wallet_scroll_only(
        &mut self,
        window: &mut Window,
        sync: &TableSyncContext<'_>,
        wallet: &mut WalletAccountState,
        oracle: &crate::engine::FastPriceBook,
        indices: &[usize],
    ) {
        let vp_h = self.measured_viewport_height(window);
        let total_rows = indices.len();
        self.row_count_ref.set(total_rows);
        let content_h = total_rows as f32 * TABLE_ROW_HEIGHT_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        let scroll_y = clamp_f32(sync.scroll_y, 0.0, max_scroll);
        self.scroll_y_ref.set(scroll_y);

        let first_row = if total_rows == 0 {
            0
        } else {
            ((scroll_y / TABLE_ROW_HEIGHT_PX).floor() as usize).min(total_rows - 1)
        };
        let frac = if total_rows == 0 {
            0.0
        } else {
            scroll_y - first_row as f32 * TABLE_ROW_HEIGHT_PX
        };
        let next_ty = -frac;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            self.last_translate_y = next_ty;
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_ty);
        }

        if self.last_wallet_first_row != Some(first_row) {
            self.last_wallet_first_row = Some(first_row);
            if let Some(sig) = &mut self.last_wallet_sync_sig {
                sig.9 = first_row;
            }
            let exposure = matches!(
                sync.kind,
                TableKind::PerpPositions | TableKind::SpotBalances
            )
            .then(|| wallet.exposure_arc(oracle));

            let pool_len = self.slots.len();
            let vis_end = (first_row + pool_len).min(total_rows);
            let vis_slice = &indices[first_row..vis_end];

            let mut row_cells: [(SmolStr, Color); MAX_TABLE_COLS] =
                std::array::from_fn(|_| (SmolStr::new_static(""), sync.theme.palette.text_primary));

            for (slot_idx, &rec_idx) in vis_slice.iter().enumerate() {
                let slot = &mut self.slots[slot_idx];
                if !slot.active {
                    slot.active = true;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                    window.set_a11y_hidden(slot.root, false);
                }
                let col_count =
                    format_wallet_row(sync, wallet, exposure.as_deref(), rec_idx, &mut row_cells);
                let mut slot_dirty = false;
                for c in 0..col_count.min(slot.visible_cols) {
                    if update_text_diff(
                        window,
                        slot.cells[c],
                        &mut slot.cache[c],
                        std::mem::take(&mut row_cells[c].0),
                        row_cells[c].1,
                    ) {
                        slot_dirty = true;
                    }
                }
                if slot_dirty {
                    bump_slot_update();
                }
            }

            for slot in &mut self.slots[vis_slice.len()..] {
                if slot.active {
                    slot.active = false;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                    window.set_a11y_hidden(slot.root, true);
                    for c in 0..slot.visible_cols {
                        let _ = update_text_diff(
                            window,
                            slot.cells[c],
                            &mut slot.cache[c],
                            SmolStr::new_static(""),
                            sync.theme.palette.text_primary,
                        );
                    }
                }
            }
        }

        self.sync_scrollbar(window, vp_h, content_h, scroll_y);
    }

    pub fn sync_live_feed_table(
        &mut self,
        ctx: &mut UiContext<'_>,
        sync: &TableSyncContext<'_>,
        entries: &std::collections::VecDeque<LiveFeedEntry>,
        config: &HyperliquidWalletConfig,
        indices: &[usize],
    ) {
        self.ensure_schema(
            ctx,
            TableKind::LiveFeed,
            sync.mode,
            sync.sort_col,
            sync.sort_dir,
            sync.lang,
        );

        let vp_h = self.measured_viewport_height(ctx.window);
        self.ensure_slot_capacity(ctx, TableKind::LiveFeed, sync.mode, vp_h);
        let total_rows = indices.len();
        self.row_count_ref.set(total_rows);
        let content_h = total_rows as f32 * TABLE_ROW_HEIGHT_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        let scroll_y = clamp_f32(sync.scroll_y, 0.0, max_scroll);
        self.scroll_y_ref.set(scroll_y);

        let first_row = if total_rows == 0 {
            0
        } else {
            ((scroll_y / TABLE_ROW_HEIGHT_PX).floor() as usize).min(total_rows - 1)
        };
        let frac = if total_rows == 0 {
            0.0
        } else {
            scroll_y - first_row as f32 * TABLE_ROW_HEIGHT_PX
        };
        let next_ty = -frac;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            self.last_translate_y = next_ty;
            ctx.window
                .set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_ty);
        }

        let empty_msg = if entries.is_empty() {
            sync.lang.text("widget.hyperliquid_wallet.feed_waiting")
        } else {
            sync.lang.text("widget.hyperliquid_wallet.feed_empty")
        };
        self.sync_empty_state(ctx.window, empty_msg, total_rows == 0);

        let pool_len = self.slots.len();
        let vis_end = (first_row + pool_len).min(total_rows);
        let vis_slice = &indices[first_row..vis_end];

        let mut row_cells: [(SmolStr, Color); MAX_TABLE_COLS] =
            std::array::from_fn(|_| (SmolStr::new_static(""), sync.theme.palette.text_primary));

        for (slot_idx, &rec_idx) in vis_slice.iter().enumerate() {
            let slot = &mut self.slots[slot_idx];
            if !slot.active {
                slot.active = true;
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                ctx.window.set_a11y_hidden(slot.root, false);
            }
            if let Some(item) = entries.get(rec_idx) {
                let col_count = format_live_feed_row(sync, item, config, &mut row_cells);
                let mut slot_dirty = false;
                for c in 0..col_count.min(slot.visible_cols) {
                    if update_text_diff(
                        ctx.window,
                        slot.cells[c],
                        &mut slot.cache[c],
                        std::mem::take(&mut row_cells[c].0),
                        row_cells[c].1,
                    ) {
                        slot_dirty = true;
                    }
                }
                if slot_dirty {
                    bump_slot_update();
                }
            }
        }

        for slot in &mut self.slots[vis_slice.len()..] {
            if slot.active {
                slot.active = false;
                ctx.window
                    .set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                ctx.window.set_a11y_hidden(slot.root, true);
                for c in 0..slot.visible_cols {
                    let _ = update_text_diff(
                        ctx.window,
                        slot.cells[c],
                        &mut slot.cache[c],
                        SmolStr::new_static(""),
                        sync.theme.palette.text_primary,
                    );
                }
            }
        }

        self.sync_scrollbar(ctx.window, vp_h, content_h, scroll_y);
        self.last_live_first_row = Some(first_row);
    }

    pub fn sync_live_feed_scroll_only(
        &mut self,
        window: &mut Window,
        sync: &TableSyncContext<'_>,
        entries: &std::collections::VecDeque<LiveFeedEntry>,
        config: &HyperliquidWalletConfig,
        indices: &[usize],
    ) {
        let vp_h = self.measured_viewport_height(window);
        let total_rows = indices.len();
        self.row_count_ref.set(total_rows);
        let content_h = total_rows as f32 * TABLE_ROW_HEIGHT_PX;
        let max_scroll = (content_h - vp_h).max(0.0);
        let scroll_y = clamp_f32(sync.scroll_y, 0.0, max_scroll);
        self.scroll_y_ref.set(scroll_y);

        let first_row = if total_rows == 0 {
            0
        } else {
            ((scroll_y / TABLE_ROW_HEIGHT_PX).floor() as usize).min(total_rows - 1)
        };
        let frac = if total_rows == 0 {
            0.0
        } else {
            scroll_y - first_row as f32 * TABLE_ROW_HEIGHT_PX
        };
        let next_ty = -frac;
        if (self.last_translate_y - next_ty).abs() > 0.05 {
            self.last_translate_y = next_ty;
            window.set_motion_scalar(self.rows_layer, PropertyKind::TranslateY, next_ty);
        }

        if self.last_live_first_row != Some(first_row) {
            self.last_live_first_row = Some(first_row);
            let pool_len = self.slots.len();
            let vis_end = (first_row + pool_len).min(total_rows);
            let vis_slice = &indices[first_row..vis_end];

            let mut row_cells: [(SmolStr, Color); MAX_TABLE_COLS] =
                std::array::from_fn(|_| (SmolStr::new_static(""), sync.theme.palette.text_primary));

            for (slot_idx, &rec_idx) in vis_slice.iter().enumerate() {
                let slot = &mut self.slots[slot_idx];
                if !slot.active {
                    slot.active = true;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 1.0);
                    window.set_a11y_hidden(slot.root, false);
                }
                if let Some(item) = entries.get(rec_idx) {
                    let col_count = format_live_feed_row(sync, item, config, &mut row_cells);
                    let mut slot_dirty = false;
                    for c in 0..col_count.min(slot.visible_cols) {
                        if update_text_diff(
                            window,
                            slot.cells[c],
                            &mut slot.cache[c],
                            std::mem::take(&mut row_cells[c].0),
                            row_cells[c].1,
                        ) {
                            slot_dirty = true;
                        }
                    }
                    if slot_dirty {
                        bump_slot_update();
                    }
                }
            }

            for slot in &mut self.slots[vis_slice.len()..] {
                if slot.active {
                    slot.active = false;
                    window.set_motion_scalar(slot.root, PropertyKind::Opacity, 0.0);
                    window.set_a11y_hidden(slot.root, true);
                    for c in 0..slot.visible_cols {
                        let _ = update_text_diff(
                            window,
                            slot.cells[c],
                            &mut slot.cache[c],
                            SmolStr::new_static(""),
                            sync.theme.palette.text_primary,
                        );
                    }
                }
            }
        }

        self.sync_scrollbar(window, vp_h, content_h, scroll_y);
    }

    fn sync_empty_state(&mut self, window: &mut Window, text: SmolStr, is_empty: bool) {
        if is_empty {
            if !self.empty_visible || self.last_empty_text != text {
                self.empty_visible = true;
                self.last_empty_text = text.clone();
                window.set_text_paint_only(self.empty_notice, text);
                window.set_motion_scalar(self.empty_notice, PropertyKind::Opacity, 1.0);
                window.set_a11y_hidden(self.empty_notice, false);
            }
        } else if self.empty_visible {
            self.empty_visible = false;
            self.last_empty_text = SmolStr::new_static("");
            window.set_text_paint_only(self.empty_notice, SmolStr::new_static(""));
            window.set_motion_scalar(self.empty_notice, PropertyKind::Opacity, 0.0);
            window.set_a11y_hidden(self.empty_notice, true);
        }
    }

    fn sync_scrollbar(&mut self, window: &mut Window, vp_h: f32, content_h: f32, scroll_y: f32) {
        let next = (vp_h, content_h, scroll_y);
        if (next.0 - self.last_sb_state.0).abs() > 0.25
            || (next.1 - self.last_sb_state.1).abs() > 0.25
            || (next.2 - self.last_sb_state.2).abs() > 0.25
        {
            self.last_sb_state = next;
            self.scrollbar.sync(window, vp_h, content_h, scroll_y);
        }
    }
}

fn mount_row_slot(ctx: &mut UiContext<'_>, parent: NodeId, theme: &Theme) -> TableRowSlotDom {
    let sp = theme.spacing;
    let p = theme.palette;
    let root = ctx.mount_surface(
        parent,
        SurfaceRole::FlatRow,
        row_w(sp.xs.0)
            .height(px(TABLE_ROW_HEIGHT_PX))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(sp.sm, px(0.0)))
            .align_center()
            .overflow_hidden(),
    );
    ctx.window.set_pointer_transparent(root, true);
    ctx.window
        .set_motion_scalar(root, PropertyKind::Opacity, 0.0);
    ctx.set_a11y_hidden(root, true);

    let cells = std::array::from_fn(|_| {
        let n = ctx.mount_text_styled(
            root,
            SmolStr::new_static(""),
            single_line_ts(
                theme,
                TextRole::CompactLabel,
                p.text_primary,
                TextAlign::Start,
            ),
            ls().display_none(),
        );
        ctx.window.set_pointer_transparent(n, true);
        n
    });
    let cache = std::array::from_fn(|_| (SmolStr::new_static(""), p.text_primary));
    TableRowSlotDom {
        root,
        cells,
        cache,
        active: false,
        visible_cols: 0,
    }
}

fn empty_key_for_kind(kind: TableKind, filtered: bool) -> &'static str {
    if filtered && matches!(kind, TableKind::SpotBalances | TableKind::PerpPositions) {
        return "widget.hyperliquid_wallet.empty_filtered_wallets";
    }
    match kind {
        TableKind::PerpPositions => "widget.hyperliquid_wallet.empty_perps",
        TableKind::SpotBalances => "widget.hyperliquid_wallet.empty_spot",
        TableKind::VaultEquities => "widget.hyperliquid_wallet.empty_vaults",
        TableKind::OpenOrders => "widget.hyperliquid_wallet.empty_open_orders",
        TableKind::HistoricalOrders => "widget.hyperliquid_wallet.empty_historical_orders",
        TableKind::TwapFills => "widget.hyperliquid_wallet.empty_twap",
        TableKind::Fills => "widget.hyperliquid_wallet.empty_fills",
        TableKind::LedgerTransfers => "widget.hyperliquid_wallet.empty_transfers",
        TableKind::FundingHistory => "widget.hyperliquid_wallet.empty_funding",
        TableKind::LiveFeed => "widget.hyperliquid_wallet.feed_empty",
    }
}

fn format_wallet_row(
    sync: &TableSyncContext<'_>,
    wallet: &WalletAccountState,
    exposure: Option<&crate::analytics::ExposureBreakdown>,
    rec_idx: usize,
    out: &mut [(SmolStr, Color); MAX_TABLE_COLS],
) -> usize {
    let p = sync.theme.palette;
    let wide = matches!(sync.mode, LayoutMode::SplitWide);
    let priv_mode = sync.privacy_mode;
    let dash = SmolStr::new_static("-");

    match sync.kind {
        TableKind::PerpPositions => {
            let Some(pos) = wallet.perp.positions.get(rec_idx) else {
                return 0;
            };
            let val_row = exposure.and_then(|e| e.perp_rows.get(rec_idx));
            let live_mark = val_row.and_then(|r| r.live_mark).or(pos.mark_price);
            let live_notional = val_row
                .map(|r| r.live_notional)
                .or(pos.position_value)
                .unwrap_or(Decimal::ZERO);
            let live_upnl = val_row.map_or(pos.unrealized_pnl, |r| r.live_upnl);
            let roe_pct = val_row.and_then(|r| r.live_roe_pct);
            let liq_dist = val_row.and_then(|r| r.liq_distance_pct);

            let side_lbl = match pos.side {
                PositionSide::Long => sync.lang.text("widget.hyperliquid_wallet.long"),
                PositionSide::Short => sync.lang.text("widget.hyperliquid_wallet.short"),
            };
            let side_col = sync
                .theme
                .market_color(matches!(pos.side, PositionSide::Long));
            let upnl_col = if live_upnl.is_zero() {
                p.text_secondary
            } else {
                sync.theme.market_color(live_upnl > Decimal::ZERO)
            };
            let upnl_str = PrivacyMask::signed_usd(live_upnl, priv_mode);
            let val_str = PrivacyMask::compact_usd(live_notional, priv_mode);
            let (dist_str, dist_col) = format_liq_distance(liq_dist, &p);

            if wide {
                let dex_str = pos.dex.as_deref().filter(|d| !d.is_empty()).map_or_else(
                    || sync.lang.text("widget.hyperliquid_wallet.dex_core"),
                    SmolStr::new,
                );
                let size_str = PrivacyMask::listing_quantity(
                    sync.precision,
                    &pos.listing,
                    pos.size.abs(),
                    priv_mode,
                );
                let lev_str = pos.leverage.map_or_else(
                    || dash.clone(),
                    |lev| {
                        let mode_s = match lev.mode {
                            HyperliquidMarginMode::Cross => "C",
                            HyperliquidMarginMode::Isolated => "I",
                        };
                        format_smolstr!("{}x {mode_s}", lev.value)
                    },
                );
                let roe_str = roe_pct.map_or_else(|| dash.clone(), format_signed_pct);
                let roe_col = roe_pct.map_or(p.text_muted, |r| sync.theme.market_color(r >= 0.0));
                let entry_str = pos.entry_price.map_or_else(
                    || dash.clone(),
                    |px| sync.precision.format_listing_price(&pos.listing, px),
                );
                let mark_str = live_mark.map_or_else(
                    || dash.clone(),
                    |px| sync.precision.format_listing_price(&pos.listing, px),
                );
                let liq_str = match (pos.liquidation_price, priv_mode) {
                    (Some(lq), false) => format_smolstr!(
                        "{} ({dist_str})",
                        sync.precision.format_listing_price(&pos.listing, lq)
                    ),
                    (Some(_), true) => format_smolstr!("{PRIVACY_MASK} ({dist_str})"),
                    (None, _) => dash,
                };
                let fund_str = PrivacyMask::signed_usd(pos.funding_since_open, priv_mode);
                let fund_col = if pos.funding_since_open.is_zero() {
                    p.text_secondary
                } else {
                    sync.theme
                        .market_color(pos.funding_since_open > Decimal::ZERO)
                };

                out[0] = (pos.listing.symbol.clone(), p.text_primary);
                out[1] = (dex_str, p.text_muted);
                out[2] = (side_lbl, side_col);
                out[3] = (size_str, p.text_primary);
                out[4] = (val_str, p.text_primary);
                out[5] = (lev_str, p.text_secondary);
                out[6] = (upnl_str, upnl_col);
                out[7] = (roe_str, roe_col);
                out[8] = (entry_str, p.text_secondary);
                out[9] = (mark_str, p.text_primary);
                out[10] = (liq_str, dist_col);
                out[11] = (fund_str, fund_col);
                12
            } else {
                out[0] = (pos.listing.symbol.clone(), p.text_primary);
                out[1] = (side_lbl, side_col);
                out[2] = (val_str, p.text_primary);
                out[3] = (upnl_str, upnl_col);
                out[4] = (dist_str, dist_col);
                5
            }
        }
        TableKind::SpotBalances => {
            let Some(bal) = wallet.spot.balances.get(rec_idx) else {
                return 0;
            };
            let val_row = exposure.and_then(|e| e.spot_rows.get(rec_idx));
            let total_str = PrivacyMask::asset_quantity(
                sync.precision,
                bal.asset.as_str(),
                bal.total,
                priv_mode,
            );
            let val_str = val_row
                .and_then(|r| r.value)
                .map_or_else(|| dash.clone(), |v| PrivacyMask::compact_usd(v, priv_mode));
            let avg_str = val_row.and_then(|r| r.avg_entry).map_or_else(
                || dash.clone(),
                |px| sync.precision.format_asset_price(bal.asset.as_str(), px),
            );
            let (upnl_str, upnl_col) = match val_row.and_then(|r| r.spot_upnl) {
                Some(u) => {
                    let col = if u.is_zero() {
                        p.text_secondary
                    } else {
                        sync.theme.market_color(u > Decimal::ZERO)
                    };
                    let base = PrivacyMask::signed_compact_usd(u, priv_mode);
                    let full = match val_row.and_then(|r| r.spot_roe_pct) {
                        Some(roe) if wide => format_smolstr!("{base} ({})", format_signed_pct(roe)),
                        _ => base,
                    };
                    (full, col)
                }
                None => (dash.clone(), p.text_muted),
            };

            if wide {
                let share_str = val_row
                    .and_then(|r| r.share_pct)
                    .map_or_else(|| dash.clone(), format_pct);
                let avail = val_row.map_or(bal.total - bal.hold, |r| r.available);
                let avail_str = PrivacyMask::asset_quantity(
                    sync.precision,
                    bal.asset.as_str(),
                    avail,
                    priv_mode,
                );
                let hold_str = PrivacyMask::asset_quantity(
                    sync.precision,
                    bal.asset.as_str(),
                    bal.hold,
                    priv_mode,
                );
                let price_str = val_row.and_then(|r| r.live_price).map_or_else(
                    || dash.clone(),
                    |px| sync.precision.format_asset_price(bal.asset.as_str(), px),
                );

                out[0] = (bal.asset.clone(), p.text_primary);
                out[1] = (share_str, p.text_secondary);
                out[2] = (total_str, p.text_primary);
                out[3] = (avail_str, p.text_secondary);
                out[4] = (hold_str, p.text_muted);
                out[5] = (val_str, p.text_primary);
                out[6] = (price_str, p.text_secondary);
                out[7] = (avg_str, p.text_secondary);
                out[8] = (upnl_str, upnl_col);
                9
            } else {
                out[0] = (bal.asset.clone(), p.text_primary);
                out[1] = (total_str, p.text_primary);
                out[2] = (val_str, p.text_primary);
                out[3] = (avg_str, p.text_secondary);
                out[4] = (upnl_str, upnl_col);
                5
            }
        }
        TableKind::VaultEquities => {
            let Some(v) = wallet.vaults.get(rec_idx) else {
                return 0;
            };
            out[0] = (
                PrivacyMask::mask_address(priv_mode, v.vault_address),
                p.text_primary,
            );
            out[1] = (PrivacyMask::usd(v.equity, priv_mode), p.text_primary);
            out[2] = (
                format_vault_lockup(v.locked_until, sync.now_ms, sync.lang),
                p.text_secondary,
            );
            3
        }
        TableKind::OpenOrders => {
            let Some(ord) = wallet.merged_open_orders.get(rec_idx) else {
                return 0;
            };
            let side_lbl = trade_side_label(ord.side, sync.lang);
            let side_col = sync.theme.market_color(matches!(ord.side, TradeSide::Buy));
            let size_str = PrivacyMask::listing_quantity(
                sync.precision,
                &ord.listing,
                ord.quantity,
                priv_mode,
            );
            let price_str = sync.precision.format_listing_price(&ord.listing, ord.price);
            let time_str = format_clock_time(ord.timestamp.as_i64(), sync.time_zone);

            if wide {
                let dex_str = ord.dex.as_deref().filter(|d| !d.is_empty()).map_or_else(
                    || sync.lang.text("widget.hyperliquid_wallet.dex_core"),
                    SmolStr::new,
                );
                let type_str = order_type_label(ord.kind, ord.is_trigger, sync.lang);
                let trig_str = order_trigger_price(ord.kind).map_or_else(
                    || dash.clone(),
                    |tp| sync.precision.format_listing_price(&ord.listing, tp),
                );
                let red_str = if ord.reduce_only {
                    SmolStr::new_static("Y")
                } else {
                    dash
                };
                out[0] = (time_str, p.text_muted);
                out[1] = (ord.listing.symbol.clone(), p.text_primary);
                out[2] = (dex_str, p.text_muted);
                out[3] = (side_lbl, side_col);
                out[4] = (type_str, p.text_secondary);
                out[5] = (size_str, p.text_primary);
                out[6] = (price_str, p.text_primary);
                out[7] = (trig_str, p.text_secondary);
                out[8] = (red_str, p.text_muted);
                9
            } else {
                out[0] = (ord.listing.symbol.clone(), p.text_primary);
                out[1] = (side_lbl, side_col);
                out[2] = (size_str, p.text_primary);
                out[3] = (price_str, p.text_primary);
                out[4] = (time_str, p.text_muted);
                5
            }
        }
        TableKind::HistoricalOrders => {
            let Some(ord) = wallet.historical_orders.get(rec_idx) else {
                return 0;
            };
            let side_lbl = trade_side_label(ord.side, sync.lang);
            let side_col = sync.theme.market_color(matches!(ord.side, TradeSide::Buy));
            let size_str = PrivacyMask::listing_quantity(
                sync.precision,
                &ord.listing,
                ord.quantity,
                priv_mode,
            );
            let price_str = sync.precision.format_listing_price(&ord.listing, ord.price);
            let time_str = format_clock_time(ord.timestamp.as_i64(), sync.time_zone);
            let (st_str, st_col) = order_status_display(ord.status.as_str(), sync.lang, &p);

            if wide {
                let type_str = order_type_label(ord.kind, false, sync.lang);
                out[0] = (time_str, p.text_muted);
                out[1] = (ord.listing.symbol.clone(), p.text_primary);
                out[2] = (side_lbl, side_col);
                out[3] = (type_str, p.text_secondary);
                out[4] = (size_str, p.text_primary);
                out[5] = (price_str, p.text_primary);
                out[6] = (st_str, st_col);
                7
            } else {
                out[0] = (ord.listing.symbol.clone(), p.text_primary);
                out[1] = (side_lbl, side_col);
                out[2] = (size_str, p.text_primary);
                out[3] = (st_str, st_col);
                out[4] = (time_str, p.text_muted);
                5
            }
        }
        TableKind::TwapFills => {
            let Some(slice) = wallet.twap_fills.get(rec_idx) else {
                return 0;
            };
            let f = &slice.fill;
            let side_lbl = sync.lang.text(fill_direction_label_key(f));
            let side_col = sync.theme.market_color(matches!(f.side, TradeSide::Buy));
            let qty_str =
                PrivacyMask::listing_quantity(sync.precision, &f.listing, f.quantity, priv_mode);
            let px_str = sync.precision.format_listing_price(&f.listing, f.price);
            let pnl_str = if f.closed_pnl.is_zero() {
                dash
            } else {
                PrivacyMask::signed_usd(f.closed_pnl, priv_mode)
            };
            let pnl_col = if f.closed_pnl.is_zero() {
                p.text_muted
            } else {
                sync.theme.market_color(f.closed_pnl > Decimal::ZERO)
            };
            let time_str = format_clock_time(f.timestamp.as_i64(), sync.time_zone);

            if wide {
                out[0] = (time_str, p.text_muted);
                out[1] = (format_smolstr!("#{}", slice.twap_id), p.text_secondary);
                out[2] = (f.listing.symbol.clone(), p.text_primary);
                out[3] = (side_lbl, side_col);
                out[4] = (qty_str, p.text_primary);
                out[5] = (px_str, p.text_primary);
                out[6] = (pnl_str, pnl_col);
                7
            } else {
                out[0] = (f.listing.symbol.clone(), p.text_primary);
                out[1] = (side_lbl, side_col);
                out[2] = (qty_str, p.text_primary);
                out[3] = (pnl_str, pnl_col);
                out[4] = (time_str, p.text_muted);
                5
            }
        }
        TableKind::Fills => {
            let Some(f) = wallet.fills.get(rec_idx) else {
                return 0;
            };
            let dir_lbl = sync.lang.text(fill_direction_label_key(f));
            let dir_col = if crate::analytics::is_liquidation_fill(f) {
                p.danger
            } else if crate::analytics::is_flip_fill(f) {
                p.warning
            } else {
                sync.theme.market_color(matches!(f.side, TradeSide::Buy))
            };
            let qty_str =
                PrivacyMask::listing_quantity(sync.precision, &f.listing, f.quantity, priv_mode);
            let px_str = sync.precision.format_listing_price(&f.listing, f.price);
            let pnl_str = if f.closed_pnl.is_zero() {
                dash
            } else {
                PrivacyMask::signed_usd(f.closed_pnl, priv_mode)
            };
            let pnl_col = if f.closed_pnl.is_zero() {
                p.text_muted
            } else {
                sync.theme.market_color(f.closed_pnl > Decimal::ZERO)
            };
            let time_str = format_clock_time(f.timestamp.as_i64(), sync.time_zone);

            if wide {
                let start_str = PrivacyMask::listing_quantity(
                    sync.precision,
                    &f.listing,
                    f.start_position,
                    priv_mode,
                );
                let fee_str = if priv_mode {
                    SmolStr::new_static(PRIVACY_MASK)
                } else {
                    format_smolstr!(
                        "{} {}",
                        sync.precision
                            .format_asset_quantity(f.fee_token.as_str(), f.fee),
                        f.fee_token
                    )
                };
                out[0] = (time_str, p.text_muted);
                out[1] = (f.listing.symbol.clone(), p.text_primary);
                out[2] = (dir_lbl, dir_col);
                out[3] = (qty_str, p.text_primary);
                out[4] = (px_str, p.text_primary);
                out[5] = (start_str, p.text_secondary);
                out[6] = (pnl_str, pnl_col);
                out[7] = (fee_str, p.text_muted);
                8
            } else {
                out[0] = (f.listing.symbol.clone(), p.text_primary);
                out[1] = (dir_lbl, dir_col);
                out[2] = (qty_str, p.text_primary);
                out[3] = (pnl_str, pnl_col);
                out[4] = (time_str, p.text_muted);
                5
            }
        }
        TableKind::LedgerTransfers => {
            let Some(ev) = wallet.ledger.get(rec_idx) else {
                return 0;
            };
            let kind_lbl = sync.lang.text(ledger_kind_label_key(ev.kind.as_str()));
            let asset = ev.asset.as_deref().unwrap_or("USDC");
            let qty_str = ev.amount.map_or_else(
                || dash.clone(),
                |amt| PrivacyMask::asset_quantity(sync.precision, asset, amt, priv_mode),
            );
            let val_str = ev
                .value
                .map_or_else(|| dash.clone(), |v| PrivacyMask::usd(v, priv_mode));
            let time_str = format_clock_time(ev.timestamp.as_i64(), sync.time_zone);

            if wide {
                let hash_str = short_hash(ev.hash.as_str());
                out[0] = (time_str, p.text_muted);
                out[1] = (kind_lbl, p.text_primary);
                out[2] = (SmolStr::new(asset), p.text_secondary);
                out[3] = (qty_str, p.text_primary);
                out[4] = (val_str, p.text_primary);
                out[5] = (hash_str, p.info);
                6
            } else {
                out[0] = (kind_lbl, p.text_primary);
                out[1] = (qty_str, p.text_primary);
                out[2] = (val_str, p.text_primary);
                out[3] = (time_str, p.text_muted);
                4
            }
        }
        TableKind::FundingHistory => {
            let Some(ev) = wallet.fundings.get(rec_idx) else {
                return 0;
            };
            let rate_pct = decimal_to_f64(ev.funding_rate) * 100.0;
            let rate_str = format_smolstr!("{rate_pct:+.4}%");
            let usdc_str = PrivacyMask::signed_usd(ev.usdc, priv_mode);
            let usdc_col = if ev.usdc.is_zero() {
                p.text_secondary
            } else {
                sync.theme.market_color(ev.usdc > Decimal::ZERO)
            };
            let time_str = format_clock_time(ev.timestamp.as_i64(), sync.time_zone);

            if wide {
                let size_str = PrivacyMask::listing_quantity(
                    sync.precision,
                    &ev.listing,
                    ev.position_size,
                    priv_mode,
                );
                out[0] = (time_str, p.text_muted);
                out[1] = (ev.listing.symbol.clone(), p.text_primary);
                out[2] = (size_str, p.text_secondary);
                out[3] = (rate_str, p.text_secondary);
                out[4] = (usdc_str, usdc_col);
                out[5] = (short_hash(ev.hash.as_str()), p.info);
                6
            } else {
                out[0] = (ev.listing.symbol.clone(), p.text_primary);
                out[1] = (rate_str, p.text_secondary);
                out[2] = (usdc_str, usdc_col);
                out[3] = (time_str, p.text_muted);
                4
            }
        }
        TableKind::LiveFeed => 0,
    }
}

fn format_live_feed_row(
    sync: &TableSyncContext<'_>,
    entry: &LiveFeedEntry,
    config: &HyperliquidWalletConfig,
    out: &mut [(SmolStr, Color); MAX_TABLE_COLS],
) -> usize {
    let p = sync.theme.palette;
    let wide = matches!(sync.mode, LayoutMode::SplitWide);
    let priv_mode = sync.privacy_mode;

    let alias = config
        .entry(entry.wallet)
        .map(|w| w.alias.as_str())
        .unwrap_or("");
    let wallet_lbl = PrivacyMask::wallet_label(alias, entry.wallet, priv_mode);
    let wallet_col = config
        .entry(entry.wallet)
        .map(|w| {
            p.follow_groups[crate::config::clamp_color_index(w.color_index) as usize].foreground
        })
        .unwrap_or(p.text_primary);

    let (ev_lbl, ev_col) = match &entry.kind {
        LiveFeedKind::Fill(f) => {
            let dir = sync.lang.text(fill_direction_label_key(f));
            let qty =
                PrivacyMask::listing_quantity(sync.precision, &f.listing, f.quantity, priv_mode);
            let lbl = format_smolstr!("{dir} {qty} {}", f.listing.symbol);
            let col = if entry.is_liquidation {
                p.danger
            } else if entry.is_flip {
                p.warning
            } else {
                sync.theme.market_color(matches!(f.side, TradeSide::Buy))
            };
            (lbl, col)
        }
        LiveFeedKind::Ledger(l) => {
            let kl = sync.lang.text(ledger_kind_label_key(l.kind.as_str()));
            let asset = l.asset.as_deref().unwrap_or("USDC");
            let qty = l.amount.map_or_else(
                || SmolStr::new_static(""),
                |a| PrivacyMask::asset_quantity(sync.precision, asset, a.abs(), priv_mode),
            );
            let lbl = if qty.is_empty() {
                kl
            } else {
                format_smolstr!("{kl} {qty} {asset}")
            };
            let col = if entry.is_liquidation {
                p.danger
            } else {
                p.info
            };
            (lbl, col)
        }
    };

    let val_str = PrivacyMask::compact_usd(entry.notional_usd, priv_mode);
    let age_str = format_relative_age(entry.timestamp.as_i64(), sync.now_ms, sync.lang);

    if wide {
        out[0] = (age_str, p.text_muted);
        out[1] = (wallet_lbl, wallet_col);
        out[2] = (entry.coin.clone(), p.text_primary);
        out[3] = (ev_lbl, ev_col);
        out[4] = (val_str, p.text_primary);
        out[5] = (short_hash(entry.tx_hash.as_str()), p.info);
        6
    } else {
        out[0] = (wallet_lbl, wallet_col);
        out[1] = (ev_lbl, ev_col);
        out[2] = (val_str, p.text_primary);
        out[3] = (age_str, p.text_muted);
        4
    }
}

fn trade_side_label(side: TradeSide, lang: &LanguageState) -> SmolStr {
    match side {
        TradeSide::Buy => lang.text("widget.hyperliquid_wallet.buy"),
        TradeSide::Sell => lang.text("widget.hyperliquid_wallet.sell"),
    }
}

fn order_type_label(
    order_kind: HyperliquidOrderKind,
    is_trigger: bool,
    lang: &LanguageState,
) -> SmolStr {
    match order_kind {
        HyperliquidOrderKind::Market => {
            if is_trigger {
                lang.text("widget.hyperliquid_wallet.order_type_stop")
            } else {
                lang.text("widget.hyperliquid_wallet.order_type_market")
            }
        }
        HyperliquidOrderKind::Limit => {
            if is_trigger {
                lang.text("widget.hyperliquid_wallet.order_type_stop")
            } else {
                lang.text("widget.hyperliquid_wallet.order_type_limit")
            }
        }
        HyperliquidOrderKind::StopMarket { .. } | HyperliquidOrderKind::StopLimit { .. } => {
            lang.text("widget.hyperliquid_wallet.order_type_stop")
        }
        HyperliquidOrderKind::TakeProfitMarket { .. }
        | HyperliquidOrderKind::TakeProfitLimit { .. } => {
            lang.text("widget.hyperliquid_wallet.order_type_tp")
        }
    }
}

fn order_trigger_price(order_kind: HyperliquidOrderKind) -> Option<Decimal> {
    match order_kind {
        HyperliquidOrderKind::StopMarket { trigger_price }
        | HyperliquidOrderKind::StopLimit { trigger_price }
        | HyperliquidOrderKind::TakeProfitMarket { trigger_price }
        | HyperliquidOrderKind::TakeProfitLimit { trigger_price } => Some(trigger_price),
        HyperliquidOrderKind::Market | HyperliquidOrderKind::Limit => None,
    }
}

fn order_status_display(
    status: &str,
    lang: &LanguageState,
    p: &ui::theme::TerminalPalette,
) -> (SmolStr, Color) {
    match status {
        "open" => (lang.text("widget.hyperliquid_wallet.status_open"), p.info),
        "filled" => (
            lang.text("widget.hyperliquid_wallet.status_filled"),
            p.success,
        ),
        "canceled" | "cancelled" => (
            lang.text("widget.hyperliquid_wallet.status_canceled"),
            p.text_muted,
        ),
        "triggered" => (
            lang.text("widget.hyperliquid_wallet.status_triggered"),
            p.warning,
        ),
        "rejected" => (
            lang.text("widget.hyperliquid_wallet.status_rejected"),
            p.danger,
        ),
        "marginCanceled" => (
            lang.text("widget.hyperliquid_wallet.status_margin_canceled"),
            p.danger,
        ),
        _ => (lang.text("widget.hyperliquid_wallet.unknown"), p.text_muted),
    }
}

fn short_hash(hash: &str) -> SmolStr {
    let trimmed = hash.trim();
    if trimmed.is_empty() {
        return SmolStr::new_static("-");
    }
    if trimmed.len() <= 12 {
        return SmolStr::new(trimmed);
    }
    format_smolstr!("{}…{}", &trimmed[..6], &trimmed[trimmed.len() - 4..])
}
