use data_core::address::EvmAddress;
use i18n::translate::Translate;
use market_model::{
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidOrderKind, HyperliquidTransferDirection,
        HyperliquidTwapStatusKind,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::controls::feedback::BadgeTone;

use crate::{
    address_book::AddressBookDocument,
    analytics::LiquidationSeverity,
    config::{
        ActiveScope, ActivitySubTab, DomainTab, DustFilter, OrdersSubTab, PositionsSubTab,
        TableKind,
    },
    engine::{OverviewWalletRow, ProjectionScratch, SortKey, WalletEngine},
    format::{
        DASH_PLACEHOLDER, PrivacyMask, export_csv, format_bps_rate, format_cross_day_timestamp,
        format_lock_remaining, format_pct, format_price_with_tick, format_qty_with_step,
        format_short_address, format_short_tx, format_signed_pct,
    },
    model::{ActivityCategory, ActivityEvent, dec_to_f64},
    view::table::{
        CellTone, MAX_HOVER_FIELDS, MAX_TABLE_COLS, StakingSummaryData, TableColDef, TableRowData,
    },
};

pub fn active_table_kind(
    tab: DomainTab,
    pos_sub: PositionsSubTab,
    ord_sub: OrdersSubTab,
    act_sub: ActivitySubTab,
) -> Option<TableKind> {
    match tab {
        DomainTab::Overview | DomainTab::Analytics => None,
        DomainTab::Positions => Some(match pos_sub {
            PositionsSubTab::Perps => TableKind::Perps,
            PositionsSubTab::Spot => TableKind::Spot,
            PositionsSubTab::VaultsAndStaking => TableKind::VaultsAndStaking,
            PositionsSubTab::BorrowLend => TableKind::BorrowLend,
        }),
        DomainTab::Orders => Some(match ord_sub {
            OrdersSubTab::OpenOrders => TableKind::OpenOrders,
            OrdersSubTab::Twap => TableKind::Twap,
            OrdersSubTab::HistoricalOrders => TableKind::HistoricalOrders,
        }),
        DomainTab::Activity => Some(match act_sub {
            ActivitySubTab::LiveFeed | ActivitySubTab::Fills => TableKind::Fills,
            ActivitySubTab::Funding => TableKind::Funding,
            ActivitySubTab::Ledger => TableKind::Ledger,
        }),
    }
}

pub fn table_columns(
    tab: DomainTab,
    pos_sub: PositionsSubTab,
    ord_sub: OrdersSubTab,
    act_sub: ActivitySubTab,
    multi_wallet: bool,
) -> Vec<TableColDef> {
    match tab {
        DomainTab::Positions => match pos_sub {
            PositionsSubTab::Perps => vec![
                col(
                    "widget.hyperliquid_wallet.positions.coin",
                    108.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.size",
                    82.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.notional",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.entry",
                    86.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.mark",
                    86.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.upnl",
                    96.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.roe",
                    74.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.liq_dist",
                    76.0,
                    true,
                    true,
                    true,
                ),
                col(
                    if multi_wallet {
                        "widget.hyperliquid_wallet.positions.wallet"
                    } else {
                        "widget.hyperliquid_wallet.positions.funding_carry"
                    },
                    92.0,
                    !multi_wallet,
                    false,
                    !multi_wallet,
                ),
            ],
            PositionsSubTab::Spot => vec![
                col(
                    "widget.hyperliquid_wallet.positions.asset",
                    96.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.total",
                    90.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.available",
                    84.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.avg_cost",
                    84.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.mark",
                    84.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.usd_value",
                    94.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.upnl",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.wallet",
                    92.0,
                    false,
                    false,
                    false,
                ),
            ],
            PositionsSubTab::VaultsAndStaking => vec![
                col(
                    "widget.hyperliquid_wallet.positions.vault_name",
                    136.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.usd_value",
                    102.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.vault_apr",
                    78.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.unlock",
                    92.0,
                    true,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.leader",
                    104.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.wallet",
                    92.0,
                    false,
                    true,
                    false,
                ),
            ],
            PositionsSubTab::BorrowLend => vec![
                col(
                    "widget.hyperliquid_wallet.positions.asset",
                    96.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.collateral",
                    104.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.borrowed",
                    104.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.total",
                    92.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.positions.wallet",
                    96.0,
                    false,
                    true,
                    false,
                ),
            ],
        },
        DomainTab::Orders => match ord_sub {
            OrdersSubTab::OpenOrders => vec![
                col(
                    "widget.hyperliquid_wallet.orders.coin",
                    100.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.type",
                    76.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.price",
                    88.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.dist_mark",
                    78.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.size",
                    84.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.filled_progress",
                    72.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.tif",
                    66.0,
                    true,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.time",
                    96.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.wallet",
                    92.0,
                    false,
                    false,
                    false,
                ),
            ],
            OrdersSubTab::Twap => vec![
                col(
                    "widget.hyperliquid_wallet.orders.coin",
                    100.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.status",
                    86.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.size",
                    86.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.filled_progress",
                    78.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.twap_remaining",
                    92.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.twap_eta",
                    74.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.time",
                    96.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.wallet",
                    92.0,
                    false,
                    false,
                    false,
                ),
            ],
            OrdersSubTab::HistoricalOrders => vec![
                col(
                    "widget.hyperliquid_wallet.orders.time",
                    136.0,
                    false,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.coin",
                    96.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.type",
                    76.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.price",
                    88.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.size",
                    86.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.status",
                    92.0,
                    true,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.orders.wallet",
                    92.0,
                    false,
                    false,
                    false,
                ),
            ],
        },
        DomainTab::Activity => match act_sub {
            ActivitySubTab::LiveFeed => vec![
                col(
                    "widget.hyperliquid_wallet.activity.time",
                    136.0,
                    false,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.wallet",
                    96.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.coin",
                    92.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.direction",
                    104.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.price",
                    86.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.notional",
                    94.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.closed_pnl",
                    92.0,
                    true,
                    true,
                    true,
                ),
            ],
            ActivitySubTab::Fills => vec![
                col(
                    "widget.hyperliquid_wallet.activity.time",
                    136.0,
                    false,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.coin",
                    92.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.direction",
                    102.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.price",
                    86.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.size",
                    84.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.notional",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.closed_pnl",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.fee",
                    74.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.wallet",
                    90.0,
                    false,
                    false,
                    false,
                ),
            ],
            ActivitySubTab::Funding => vec![
                col(
                    "widget.hyperliquid_wallet.activity.time",
                    96.0,
                    false,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.coin",
                    96.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.funding_payment",
                    96.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.funding_rate",
                    86.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.size",
                    88.0,
                    true,
                    false,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.wallet",
                    96.0,
                    false,
                    true,
                    false,
                ),
            ],
            ActivitySubTab::Ledger => vec![
                col(
                    "widget.hyperliquid_wallet.activity.time",
                    96.0,
                    false,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.kind",
                    116.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.asset",
                    78.0,
                    false,
                    true,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.amount",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.notional",
                    92.0,
                    true,
                    true,
                    true,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.hash",
                    102.0,
                    false,
                    false,
                    false,
                ),
                col(
                    "widget.hyperliquid_wallet.activity.wallet",
                    92.0,
                    false,
                    false,
                    false,
                ),
            ],
        },
        DomainTab::Overview | DomainTab::Analytics => Vec::new(),
    }
}

pub fn build_table_rows(
    tab: DomainTab,
    pos_sub: PositionsSubTab,
    ord_sub: OrdersSubTab,
    act_sub: ActivitySubTab,
    scope: &ActiveScope,
    book: &AddressBookDocument,
    engine: &WalletEngine,
    activity_ring: &[ActivityEvent],
    dex_filter: Option<&str>,
    dust: DustFilter,
    feed_category: u8,
    privacy: bool,
    now_ms: i64,
    tz: UtcOffset,
    tr: &Translate,
    scratch: &mut ProjectionScratch,
) -> (Vec<TableRowData>, StakingSummaryData, &'static str) {
    let mask = PrivacyMask::new(privacy);
    let multi_wallet = !scope.is_single_wallet();
    let mut staking = StakingSummaryData::default();

    match tab {
        DomainTab::Positions => match pos_sub {
            PositionsSubTab::Perps => {
                let raw = engine.collect_perp_rows(scope, book, dex_filter);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let (side_txt, side_tone) = match r.side {
                            PositionSide::Long => (
                                tr.text("widget.hyperliquid_wallet.positions.long"),
                                BadgeTone::Up,
                            ),
                            PositionSide::Short => (
                                tr.text("widget.hyperliquid_wallet.positions.short"),
                                BadgeTone::Down,
                            ),
                        };
                        let upnl_tone = pnl_tone(r.upnl_usd);
                        let liq_tone = match r.liq_severity {
                            Some(LiquidationSeverity::Danger) => CellTone::Danger,
                            Some(LiquidationSeverity::Warning) => CellTone::Warning,
                            _ => CellTone::Secondary,
                        };
                        let entry_str = r
                            .entry_price
                            .map_or_else(dash, |p| format_price_with_tick(p, None));
                        let mark_str = format_price_with_tick(r.mark_price, None);
                        let liq_dist_str = r.liq_distance_pct.map_or_else(dash, format_pct);
                        let liq_px_str = r
                            .liq_price
                            .map_or_else(dash, |p| format_price_with_tick(p, None));
                        let lev_str = r
                            .leverage_value
                            .map_or_else(dash, |v| format_smolstr!("{v}x"));
                        let last_col = if multi_wallet {
                            r.wallet_label.clone()
                        } else {
                            mask.signed_compact_usd(r.carry_24h_usd)
                        };
                        let last_tone = if multi_wallet {
                            CellTone::Muted
                        } else {
                            pnl_tone(r.carry_24h_usd)
                        };
                        let mut cells = empty_cells();
                        cells[0] = r.coin.clone();
                        cells[1] = mask.qty(r.size, None);
                        cells[2] = mask.compact_usd(r.notional_usd);
                        cells[3] = entry_str.clone();
                        cells[4] = mark_str;
                        cells[5] = mask.signed_compact_usd(r.upnl_usd);
                        cells[6] = format_signed_pct(r.roe_pct);
                        cells[7] = liq_dist_str.clone();
                        cells[8] = last_col;

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[5] = upnl_tone;
                        tones[6] = upnl_tone;
                        tones[7] = liq_tone;
                        tones[8] = last_tone;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[1] = SortKey::F64(r.size);
                        sort_keys[2] = SortKey::F64(r.notional_usd);
                        sort_keys[3] = SortKey::F64(r.entry_price.unwrap_or(0.0));
                        sort_keys[4] = SortKey::F64(r.mark_price);
                        sort_keys[5] = SortKey::F64(r.upnl_usd);
                        sort_keys[6] = SortKey::F64(r.roe_pct);
                        sort_keys[7] = SortKey::F64(r.liq_distance_pct.unwrap_or(f64::INFINITY));
                        sort_keys[8] = SortKey::F64(r.carry_24h_usd);

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.positions.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.leverage"),
                                lev_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.entry"),
                                entry_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.liq_price"),
                                liq_px_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.funding_cum"),
                                mask.signed_compact_usd(r.cum_funding_usd),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.funding_carry"),
                                mask.signed_compact_usd(r.carry_24h_usd),
                            ),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: Some(side_txt),
                            badge_tone: side_tone,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!(
                                "{} · {}",
                                r.wallet_label,
                                mask.compact_usd(r.notional_usd)
                            ),
                            narrow_right_top: mask.signed_compact_usd(r.upnl_usd),
                            narrow_right_bot: format_smolstr!(
                                "{} · {}",
                                format_signed_pct(r.roe_pct),
                                liq_dist_str
                            ),
                            narrow_right_tone: upnl_tone,
                            hover_title: format_smolstr!("{} ({})", r.coin, r.collateral_token),
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (
                    rows,
                    staking,
                    "widget.hyperliquid_wallet.empty.no_positions",
                )
            }
            PositionsSubTab::Spot => {
                let raw = engine.collect_spot_rows(scope, book, dust);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let upnl_tone = pnl_tone(r.upnl_usd);
                        let avg_str = r
                            .avg_cost_usd
                            .map_or_else(dash, |p| format_price_with_tick(p, None));
                        let mut cells = empty_cells();
                        cells[0] = r.asset.clone();
                        cells[1] = mask.qty(r.total, None);
                        cells[2] = mask.qty(r.available, None);
                        cells[3] = avg_str.clone();
                        cells[4] = format_price_with_tick(r.price_usd, None);
                        cells[5] = mask.compact_usd(r.usd_value);
                        cells[6] = mask.signed_compact_usd(r.upnl_usd);
                        cells[7] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[5] = CellTone::Primary;
                        tones[6] = upnl_tone;
                        tones[7] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.asset.as_str()));
                        sort_keys[1] = SortKey::F64(r.total);
                        sort_keys[2] = SortKey::F64(r.available);
                        sort_keys[3] = SortKey::F64(r.avg_cost_usd.unwrap_or(0.0));
                        sort_keys[4] = SortKey::F64(r.price_usd);
                        sort_keys[5] = SortKey::F64(r.usd_value);
                        sort_keys[6] = SortKey::F64(r.upnl_usd);

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.positions.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.total"),
                                mask.qty(r.total, None),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.hold"),
                                mask.qty(r.hold, None),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.avg_cost"),
                                avg_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.usd_value"),
                                mask.compact_usd(r.usd_value),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.roe"),
                                r.roe_pct.map_or_else(dash, format_signed_pct),
                            ),
                        ];

                        let is_stable =
                            matches!(r.asset.as_str(), "USDC" | "USDT" | "USDH" | "USDE" | "USD");
                        let listing = (!is_stable).then(|| {
                            ListingKey::new(
                                VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
                                format_smolstr!("{}/USDC", r.asset),
                            )
                        });
                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing,
                            coin: Some(r.asset.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.asset, r.wallet_label),
                            cells,
                            tones,
                            badge_text: None,
                            badge_tone: BadgeTone::Neutral,
                            narrow_primary: r.asset.clone(),
                            narrow_secondary: format_smolstr!(
                                "{} · {}",
                                r.wallet_label,
                                mask.qty(r.total, None)
                            ),
                            narrow_right_top: mask.compact_usd(r.usd_value),
                            narrow_right_bot: mask.signed_compact_usd(r.upnl_usd),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: r.asset,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_spot")
            }
            PositionsSubTab::VaultsAndStaking => {
                let addrs = engine.resolve_scope_addresses(scope, book);
                let mut total_staked = 0.0f64;
                let mut total_pending = 0.0f64;
                let mut total_rewards = 0.0f64;
                let mut deleg_count = 0usize;
                for addr in addrs {
                    if let Some(st) = engine.state(addr) {
                        if let Some(sum) = st.delegator_summary {
                            total_staked += dec_to_f64(sum.delegated);
                            total_pending += dec_to_f64(sum.total_pending_withdrawal);
                        }
                        deleg_count += st.delegations.len();
                        for rew in &st.delegator_rewards {
                            total_rewards += dec_to_f64(rew.total_amount);
                        }
                    }
                }
                if total_staked > 0.0 || total_pending > 0.0 || deleg_count > 0 {
                    staking = StakingSummaryData {
                        visible: true,
                        staked_hype: if privacy {
                            SmolStr::new_static(crate::format::PRIVACY_MASK)
                        } else {
                            format_smolstr!("{} HYPE", format_qty_with_step(total_staked, None))
                        },
                        pending_unstake: if privacy {
                            SmolStr::new_static(crate::format::PRIVACY_MASK)
                        } else {
                            format_smolstr!("{} HYPE", format_qty_with_step(total_pending, None))
                        },
                        delegations_count: format_smolstr!("{deleg_count}"),
                        rewards_usd: if privacy {
                            SmolStr::new_static(crate::format::PRIVACY_MASK)
                        } else {
                            format_smolstr!("{} HYPE", format_qty_with_step(total_rewards, None))
                        },
                    };
                }

                let raw = engine.collect_vault_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let apr_str = r.apr_pct.map_or_else(dash, format_signed_pct);
                        let unlock_str = format_lock_remaining(now_ms, r.locked_until, tr);
                        let leader_str = r.leader.map_or_else(dash, format_short_address);
                        let mut cells = empty_cells();
                        cells[0] = r.vault_name.clone();
                        cells[1] = mask.compact_usd(r.equity_usd);
                        cells[2] = apr_str.clone();
                        cells[3] = unlock_str.clone();
                        cells[4] = leader_str.clone();
                        cells[5] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[1] = CellTone::Primary;
                        tones[2] = r.apr_pct.map_or(CellTone::Muted, pnl_tone);
                        tones[5] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.vault_name.as_str()));
                        sort_keys[1] = SortKey::F64(r.equity_usd);
                        sort_keys[2] = SortKey::F64(r.apr_pct.unwrap_or(0.0));

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.positions.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.usd_value"),
                                mask.compact_usd(r.equity_usd),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.vault_apr"),
                                apr_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.unlock"),
                                unlock_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.leader"),
                                leader_str,
                            ),
                            (SmolStr::default(), SmolStr::default()),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: None,
                            coin: None,
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.vault_name, r.wallet_label),
                            cells,
                            tones,
                            badge_text: None,
                            badge_tone: BadgeTone::Neutral,
                            narrow_primary: r.vault_name.clone(),
                            narrow_secondary: r.wallet_label.clone(),
                            narrow_right_top: mask.compact_usd(r.equity_usd),
                            narrow_right_bot: r.apr_pct.map_or_else(dash, format_signed_pct),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: r.vault_name,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (
                    rows,
                    staking,
                    "widget.hyperliquid_wallet.empty.no_vaults_staking",
                )
            }
            PositionsSubTab::BorrowLend => {
                let raw = engine.collect_borrow_lend_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let net = r.supply_usd - r.borrow_usd;
                        let mut cells = empty_cells();
                        cells[0] = r.asset.clone();
                        cells[1] = mask.compact_usd(r.supply_usd);
                        cells[2] = mask.compact_usd(r.borrow_usd);
                        cells[3] = mask.signed_compact_usd(net);
                        cells[4] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[1] = CellTone::Up;
                        tones[2] = if r.borrow_usd > 0.0 {
                            CellTone::Warning
                        } else {
                            CellTone::Muted
                        };
                        tones[4] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.asset.as_str()));
                        sort_keys[1] = SortKey::F64(r.supply_usd);
                        sort_keys[2] = SortKey::F64(r.borrow_usd);
                        sort_keys[3] = SortKey::F64(net);

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.positions.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.collateral"),
                                mask.compact_usd(r.supply_usd),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.positions.borrowed"),
                                mask.compact_usd(r.borrow_usd),
                            ),
                            (SmolStr::default(), SmolStr::default()),
                            (SmolStr::default(), SmolStr::default()),
                            (SmolStr::default(), SmolStr::default()),
                        ];

                        let is_stable =
                            matches!(r.asset.as_str(), "USDC" | "USDT" | "USDH" | "USDE" | "USD");
                        let listing = (!is_stable).then(|| {
                            ListingKey::new(
                                VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
                                format_smolstr!("{}/USDC", r.asset),
                            )
                        });
                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing,
                            coin: Some(r.asset.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.asset, r.wallet_label),
                            cells,
                            tones,
                            badge_text: None,
                            badge_tone: BadgeTone::Neutral,
                            narrow_primary: r.asset.clone(),
                            narrow_secondary: r.wallet_label.clone(),
                            narrow_right_top: mask.compact_usd(r.supply_usd),
                            narrow_right_bot: mask.compact_usd(r.borrow_usd),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: r.asset,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (
                    rows,
                    staking,
                    "widget.hyperliquid_wallet.empty.no_borrow_lend",
                )
            }
        },
        DomainTab::Orders => match ord_sub {
            OrdersSubTab::OpenOrders => {
                let raw = engine.collect_open_order_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let (side_txt, side_tone) = side_badge(r.side, tr);
                        let kind_txt = order_kind_label(r.kind, tr);
                        let px_str = format_price_with_tick(r.price, None);
                        let dist_str = r.dist_mark_pct.map_or_else(dash, format_signed_pct);
                        let tif_str = r.tif.map_or_else(dash, |t| format_smolstr!("{t:?}"));
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);

                        let mut cells = empty_cells();
                        cells[0] = r.coin.clone();
                        cells[1] = kind_txt.clone();
                        cells[2] = px_str.clone();
                        cells[3] = dist_str.clone();
                        cells[4] = mask.qty(r.size, None);
                        cells[5] = format_pct(r.filled_pct);
                        cells[6] = tif_str.clone();
                        cells[7] = time_str.clone();
                        cells[8] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[2] = CellTone::Primary;
                        tones[7] = CellTone::Muted;
                        tones[8] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[2] = SortKey::F64(r.price);
                        sort_keys[3] = SortKey::F64(r.dist_mark_pct.unwrap_or(0.0));
                        sort_keys[4] = SortKey::F64(r.size);
                        sort_keys[5] = SortKey::F64(r.filled_pct);
                        sort_keys[7] = SortKey::I64(r.timestamp.as_i64());

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.orders.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.order_id"),
                                format_smolstr!("{}", r.order_id),
                            ),
                            (tr.text("widget.hyperliquid_wallet.orders.price"), px_str),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.dist_mark"),
                                dist_str,
                            ),
                            (tr.text("widget.hyperliquid_wallet.orders.tif"), tif_str),
                            (tr.text("widget.hyperliquid_wallet.orders.time"), time_str),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: Some(side_txt),
                            badge_tone: side_tone,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!("{} · {}", kind_txt, r.wallet_label),
                            narrow_right_top: format_price_with_tick(r.price, None),
                            narrow_right_bot: mask.qty(r.size, None),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: format_smolstr!("{} #{}", r.coin, r.order_id),
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_orders")
            }
            OrdersSubTab::Twap => {
                let raw = engine.collect_twap_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let (side_txt, side_tone) = side_badge(r.side, tr);
                        let status_txt = twap_status_label(r.status, tr);
                        let remaining = (r.size - r.executed_size).max(0.0);
                        let eta_str = format_smolstr!("{}m", r.minutes);
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);

                        let mut cells = empty_cells();
                        cells[0] = r.coin.clone();
                        cells[1] = status_txt.clone();
                        cells[2] = mask.qty(r.size, None);
                        cells[3] = format_pct(r.progress_pct);
                        cells[4] = mask.qty(remaining, None);
                        cells[5] = eta_str.clone();
                        cells[6] = time_str.clone();
                        cells[7] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Primary;
                        tones[1] = if r.is_active {
                            CellTone::Accent
                        } else {
                            CellTone::Muted
                        };
                        tones[6] = CellTone::Muted;
                        tones[7] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[2] = SortKey::F64(r.size);
                        sort_keys[3] = SortKey::F64(r.progress_pct);
                        sort_keys[4] = SortKey::F64(remaining);
                        sort_keys[5] = SortKey::U64(u64::from(r.minutes));
                        sort_keys[6] = SortKey::I64(r.timestamp.as_i64());

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.orders.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.status"),
                                status_txt,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.filled_progress"),
                                format_pct(r.progress_pct),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.twap_remaining"),
                                mask.qty(remaining, None),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.twap_eta"),
                                eta_str,
                            ),
                            (tr.text("widget.hyperliquid_wallet.orders.time"), time_str),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: Some(side_txt),
                            badge_tone: side_tone,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!(
                                "{} · {}",
                                r.wallet_label,
                                format_pct(r.progress_pct)
                            ),
                            narrow_right_top: mask.qty(r.size, None),
                            narrow_right_bot: format_cross_day_timestamp(r.timestamp, tz),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: format_smolstr!("TWAP {}", r.coin),
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_twap")
            }
            OrdersSubTab::HistoricalOrders => {
                let raw = engine.collect_historical_order_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let (side_txt, side_tone) = side_badge(r.side, tr);
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);
                        let kind_txt = order_kind_label(r.kind, tr);
                        let px_str = format_price_with_tick(r.price, None);

                        let mut cells = empty_cells();
                        cells[0] = time_str.clone();
                        cells[1] = r.coin.clone();
                        cells[2] = kind_txt;
                        cells[3] = px_str.clone();
                        cells[4] = mask.qty(r.size, None);
                        cells[5] = r.status.clone();
                        cells[6] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Muted;
                        tones[1] = CellTone::Primary;
                        tones[6] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::I64(r.timestamp.as_i64());
                        sort_keys[1] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[3] = SortKey::F64(r.price);
                        sort_keys[4] = SortKey::F64(r.size);

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.orders.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.order_id"),
                                format_smolstr!("{}", r.order_id),
                            ),
                            (tr.text("widget.hyperliquid_wallet.orders.price"), px_str),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.size"),
                                mask.qty(r.size, None),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.orders.status"),
                                r.status.clone(),
                            ),
                            (tr.text("widget.hyperliquid_wallet.orders.time"), time_str),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: Some(side_txt),
                            badge_tone: side_tone,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!("{} · {}", r.status, r.wallet_label),
                            narrow_right_top: format_price_with_tick(r.price, None),
                            narrow_right_bot: format_cross_day_timestamp(r.timestamp, tz),
                            narrow_right_tone: CellTone::Primary,
                            hover_title: format_smolstr!("{} #{}", r.coin, r.order_id),
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (
                    rows,
                    staking,
                    "widget.hyperliquid_wallet.empty.no_historical_orders",
                )
            }
        },
        DomainTab::Activity => match act_sub {
            ActivitySubTab::LiveFeed => {
                let rows = build_live_feed_rows_from_events(
                    activity_ring,
                    LiveFeedProjectionCtx {
                        scope,
                        book,
                        engine,
                        feed_category,
                        privacy,
                        tz,
                        tr,
                    },
                    scratch,
                );
                (rows, staking, "widget.hyperliquid_wallet.empty.no_activity")
            }
            ActivitySubTab::Fills => {
                let raw = engine.collect_fill_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let dir_str = fill_dir_label(r.direction, tr);
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);
                        let px_str = format_price_with_tick(r.price, None);
                        let p_tone = pnl_tone(r.closed_pnl_usd);
                        let badge_tone = if r.is_liquidation {
                            BadgeTone::Danger
                        } else if r.side == TradeSide::Buy {
                            BadgeTone::Up
                        } else {
                            BadgeTone::Down
                        };

                        let mut cells = empty_cells();
                        cells[0] = time_str.clone();
                        cells[1] = r.coin.clone();
                        cells[2] = dir_str.clone();
                        cells[3] = px_str.clone();
                        cells[4] = mask.qty(r.size, None);
                        cells[5] = mask.compact_usd(r.notional_usd);
                        cells[6] = mask.signed_compact_usd(r.closed_pnl_usd);
                        cells[7] = mask.compact_usd(r.fee_usd);
                        cells[8] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Muted;
                        tones[1] = CellTone::Primary;
                        tones[6] = p_tone;
                        tones[7] = CellTone::Muted;
                        tones[8] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::I64(r.timestamp.as_i64());
                        sort_keys[1] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[3] = SortKey::F64(r.price);
                        sort_keys[4] = SortKey::F64(r.size);
                        sort_keys[5] = SortKey::F64(r.notional_usd);
                        sort_keys[6] = SortKey::F64(r.closed_pnl_usd);
                        sort_keys[7] = SortKey::F64(r.fee_usd);

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.activity.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.direction"),
                                dir_str.clone(),
                            ),
                            (tr.text("widget.hyperliquid_wallet.activity.price"), px_str),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.notional"),
                                mask.compact_usd(r.notional_usd),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.closed_pnl"),
                                mask.signed_compact_usd(r.closed_pnl_usd),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.fee"),
                                mask.compact_usd(r.fee_usd),
                            ),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: Some(dir_str),
                            badge_tone,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!("{} · {}", r.wallet_label, time_str),
                            narrow_right_top: mask.compact_usd(r.notional_usd),
                            narrow_right_bot: mask.signed_compact_usd(r.closed_pnl_usd),
                            narrow_right_tone: p_tone,
                            hover_title: r.coin,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_fills")
            }
            ActivitySubTab::Funding => {
                let raw = engine.collect_funding_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);
                        let p_tone = pnl_tone(r.usdc);
                        let rate_str = format_bps_rate(r.funding_rate_hr);

                        let mut cells = empty_cells();
                        cells[0] = time_str.clone();
                        cells[1] = r.coin.clone();
                        cells[2] = mask.signed_compact_usd(r.usdc);
                        cells[3] = rate_str.clone();
                        cells[4] = mask.qty(r.position_size, None);
                        cells[5] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Muted;
                        tones[1] = CellTone::Primary;
                        tones[2] = p_tone;
                        tones[5] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::I64(r.timestamp.as_i64());
                        sort_keys[1] = SortKey::U64(hash_str(r.coin.as_str()));
                        sort_keys[2] = SortKey::F64(r.usdc);
                        sort_keys[3] = SortKey::F64(r.funding_rate_hr);
                        sort_keys[4] = SortKey::F64(r.position_size.abs());

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.activity.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.funding_payment"),
                                mask.signed_compact_usd(r.usdc),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.funding_rate"),
                                rate_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.size"),
                                mask.qty(r.position_size, None),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.time"),
                                time_str.clone(),
                            ),
                            (SmolStr::default(), SmolStr::default()),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: Some(r.listing),
                            coin: Some(r.coin.clone()),
                            tx_hash: None,
                            search_haystack: format_smolstr!("{} {}", r.coin, r.wallet_label),
                            cells,
                            tones,
                            badge_text: None,
                            badge_tone: BadgeTone::Neutral,
                            narrow_primary: r.coin.clone(),
                            narrow_secondary: format_smolstr!("{} · {}", r.wallet_label, time_str),
                            narrow_right_top: mask.signed_compact_usd(r.usdc),
                            narrow_right_bot: format_bps_rate(r.funding_rate_hr),
                            narrow_right_tone: p_tone,
                            hover_title: r.coin,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_funding")
            }
            ActivitySubTab::Ledger => {
                let raw = engine.collect_ledger_rows(scope, book);
                let rows = raw
                    .into_iter()
                    .map(|r| {
                        let time_str = format_cross_day_timestamp(r.timestamp, tz);
                        let kind_txt = ledger_kind_label(r.kind.as_str(), tr);
                        let asset_str = r
                            .asset
                            .clone()
                            .unwrap_or_else(|| SmolStr::new_static("USDC"));
                        let amt_str = r.amount.map_or_else(dash, |a| mask.qty(a, None));
                        let usd_str = r.usd_value.map_or_else(dash, |u| mask.compact_usd(u));
                        let hash_str_val = r.hash.map_or_else(dash, format_short_tx);
                        let (dir_badge, dir_tone) = match r.transfer_direction {
                            Some(HyperliquidTransferDirection::Incoming) => (
                                Some(tr.text("widget.hyperliquid_wallet.activity.dir_incoming")),
                                BadgeTone::Up,
                            ),
                            Some(HyperliquidTransferDirection::Outgoing) => (
                                Some(tr.text("widget.hyperliquid_wallet.activity.dir_outgoing")),
                                BadgeTone::Down,
                            ),
                            None => (None, BadgeTone::Info),
                        };

                        let mut cells = empty_cells();
                        cells[0] = time_str.clone();
                        cells[1] = kind_txt.clone();
                        cells[2] = asset_str.clone();
                        cells[3] = amt_str.clone();
                        cells[4] = usd_str.clone();
                        cells[5] = hash_str_val.clone();
                        cells[6] = r.wallet_label.clone();

                        let mut tones = default_tones();
                        tones[0] = CellTone::Muted;
                        tones[1] = CellTone::Primary;
                        tones[5] = CellTone::Muted;
                        tones[6] = CellTone::Muted;

                        let mut sort_keys = zero_sort_keys();
                        sort_keys[0] = SortKey::I64(r.timestamp.as_i64());
                        sort_keys[3] = SortKey::F64(r.amount.unwrap_or(0.0));
                        sort_keys[4] = SortKey::F64(r.usd_value.unwrap_or(0.0));

                        let hover_fields = [
                            (
                                tr.text("widget.hyperliquid_wallet.activity.wallet"),
                                r.wallet_label.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.kind"),
                                kind_txt.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.asset"),
                                asset_str.clone(),
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.amount"),
                                amt_str,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.hash"),
                                hash_str_val,
                            ),
                            (
                                tr.text("widget.hyperliquid_wallet.activity.time"),
                                time_str.clone(),
                            ),
                        ];

                        TableRowData {
                            key: r.key,
                            wallet: r.wallet,
                            listing: None,
                            coin: r.asset,
                            tx_hash: r.hash,
                            search_haystack: format_smolstr!(
                                "{kind_txt} {asset_str} {}",
                                r.wallet_label
                            ),
                            cells,
                            tones,
                            badge_text: dir_badge,
                            badge_tone: dir_tone,
                            narrow_primary: kind_txt.clone(),
                            narrow_secondary: format_smolstr!("{} · {}", r.wallet_label, time_str),
                            narrow_right_top: usd_str,
                            narrow_right_bot: asset_str,
                            narrow_right_tone: CellTone::Primary,
                            hover_title: kind_txt,
                            hover_fields,
                            sort_keys,
                        }
                    })
                    .collect();
                (rows, staking, "widget.hyperliquid_wallet.empty.no_ledger")
            }
        },
        DomainTab::Overview | DomainTab::Analytics => (Vec::new(), staking, ""),
    }
}

pub fn export_overview_csv(rows: &[OverviewWalletRow], privacy: bool, tr: &Translate) -> String {
    let mask = PrivacyMask::new(privacy);
    let h_wallet = tr.text("widget.hyperliquid_wallet.overview.col_wallet");
    let h_eq = tr.text("widget.hyperliquid_wallet.overview.col_equity");
    let h_upnl = tr.text("widget.hyperliquid_wallet.overview.col_upnl");
    let h_margin = tr.text("widget.hyperliquid_wallet.overview.col_margin_risk");
    let h_pos = tr.text("widget.hyperliquid_wallet.overview.col_positions");
    let h_carry = tr.text("widget.hyperliquid_wallet.positions.funding_carry");
    let headers = [
        h_wallet.as_str(),
        h_eq.as_str(),
        h_upnl.as_str(),
        h_margin.as_str(),
        h_pos.as_str(),
        h_carry.as_str(),
    ];
    let csv_rows: Vec<Vec<SmolStr>> = rows
        .iter()
        .map(|r| {
            vec![
                r.display_name.clone(),
                mask.usd(r.metrics.total_equity),
                mask.signed_usd(r.metrics.total_upnl),
                format_pct(r.metrics.margin_usage_pct),
                format_smolstr!("{}", r.metrics.position_count),
                mask.signed_usd(r.metrics.carry_24h_usd),
            ]
        })
        .collect();
    export_csv(&headers, &csv_rows)
}

pub fn export_table_csv(cols: &[TableColDef], rows: &[&TableRowData], tr: &Translate) -> String {
    let header_strs: Vec<SmolStr> = cols.iter().map(|c| tr.text(c.label_key)).collect();
    let headers: Vec<&str> = header_strs.iter().map(SmolStr::as_str).collect();
    let count = cols.len().min(MAX_TABLE_COLS);
    let csv_rows: Vec<Vec<SmolStr>> = rows.iter().map(|r| r.cells[..count].to_vec()).collect();
    export_csv(&headers, &csv_rows)
}

fn col(
    label_key: &'static str,
    min_w: f32,
    right_aligned: bool,
    show_medium: bool,
    is_numeric: bool,
) -> TableColDef {
    TableColDef {
        label_key,
        min_w,
        right_aligned,
        show_medium,
        sortable: true,
        is_numeric,
    }
}

fn dash() -> SmolStr {
    SmolStr::new_static(DASH_PLACEHOLDER)
}

fn empty_cells() -> [SmolStr; MAX_TABLE_COLS] {
    std::array::from_fn(|_| SmolStr::default())
}

fn default_tones() -> [CellTone; MAX_TABLE_COLS] {
    [CellTone::Secondary; MAX_TABLE_COLS]
}

fn zero_sort_keys() -> [SortKey; MAX_TABLE_COLS] {
    [SortKey::F64(0.0); MAX_TABLE_COLS]
}

const fn pnl_tone(v: f64) -> CellTone {
    if v > 0.0 {
        CellTone::Up
    } else if v < 0.0 {
        CellTone::Down
    } else {
        CellTone::Secondary
    }
}

fn side_badge(side: TradeSide, tr: &Translate) -> (SmolStr, BadgeTone) {
    match side {
        TradeSide::Buy => (
            tr.text("widget.hyperliquid_wallet.orders.buy"),
            BadgeTone::Up,
        ),
        TradeSide::Sell => (
            tr.text("widget.hyperliquid_wallet.orders.sell"),
            BadgeTone::Down,
        ),
    }
}

fn order_kind_label(kind: HyperliquidOrderKind, tr: &Translate) -> SmolStr {
    let key = match kind {
        HyperliquidOrderKind::Limit => "widget.hyperliquid_wallet.orders.type_limit",
        HyperliquidOrderKind::Market => "widget.hyperliquid_wallet.orders.type_market",
        HyperliquidOrderKind::StopLimit { .. } | HyperliquidOrderKind::StopMarket { .. } => {
            "widget.hyperliquid_wallet.orders.type_stop"
        }
        HyperliquidOrderKind::TakeProfitLimit { .. }
        | HyperliquidOrderKind::TakeProfitMarket { .. } => {
            "widget.hyperliquid_wallet.orders.type_tp"
        }
    };
    tr.text(key)
}

fn twap_status_label(status: HyperliquidTwapStatusKind, tr: &Translate) -> SmolStr {
    let key = match status {
        HyperliquidTwapStatusKind::Activated => "widget.hyperliquid_wallet.orders.status_running",
        HyperliquidTwapStatusKind::Finished => "widget.hyperliquid_wallet.orders.status_completed",
        HyperliquidTwapStatusKind::Terminated | HyperliquidTwapStatusKind::Stopped => {
            "widget.hyperliquid_wallet.orders.status_terminated"
        }
        _ => "widget.hyperliquid_wallet.orders.status_open",
    };
    tr.text(key)
}

fn fill_dir_label(dir: Option<HyperliquidFillDirection>, tr: &Translate) -> SmolStr {
    let key = match dir {
        Some(HyperliquidFillDirection::OpenLong) => {
            "widget.hyperliquid_wallet.activity.dir_open_long"
        }
        Some(HyperliquidFillDirection::CloseLong) => {
            "widget.hyperliquid_wallet.activity.dir_close_long"
        }
        Some(HyperliquidFillDirection::OpenShort) => {
            "widget.hyperliquid_wallet.activity.dir_open_short"
        }
        Some(HyperliquidFillDirection::CloseShort) => {
            "widget.hyperliquid_wallet.activity.dir_close_short"
        }
        Some(HyperliquidFillDirection::LongToShort) => {
            "widget.hyperliquid_wallet.activity.dir_long_to_short"
        }
        Some(HyperliquidFillDirection::ShortToLong) => {
            "widget.hyperliquid_wallet.activity.dir_short_to_long"
        }
        Some(HyperliquidFillDirection::AutoDeleveraging) => {
            "widget.hyperliquid_wallet.activity.dir_adl"
        }
        Some(
            HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedLong
            | HyperliquidFillDirection::LiquidatedIsolatedShort
            | HyperliquidFillDirection::PartialBorrowLiquidation
            | HyperliquidFillDirection::BackstopBorrowLiquidation,
        ) => "widget.hyperliquid_wallet.activity.dir_liquidated",
        Some(HyperliquidFillDirection::Buy) => "widget.hyperliquid_wallet.activity.dir_spot_buy",
        Some(HyperliquidFillDirection::Sell) => "widget.hyperliquid_wallet.activity.dir_spot_sell",
        _ => return SmolStr::new_static("Fill"),
    };
    tr.text(key)
}

fn transfer_dir_label(dir: HyperliquidTransferDirection, tr: &Translate) -> SmolStr {
    match dir {
        HyperliquidTransferDirection::Incoming => {
            tr.text("widget.hyperliquid_wallet.activity.dir_incoming")
        }
        HyperliquidTransferDirection::Outgoing => {
            tr.text("widget.hyperliquid_wallet.activity.dir_outgoing")
        }
    }
}

fn ledger_kind_label(kind: &str, tr: &Translate) -> SmolStr {
    let key = match kind {
        "deposit" => "widget.hyperliquid_wallet.activity.ledger_deposit",
        "withdraw" => "widget.hyperliquid_wallet.activity.ledger_withdraw",
        "spotTransfer" => "widget.hyperliquid_wallet.activity.ledger_spot_transfer",
        "accountClassTransfer" => "widget.hyperliquid_wallet.activity.ledger_account_transfer",
        "subAccountTransfer" => "widget.hyperliquid_wallet.activity.ledger_subaccount_transfer",
        "vaultDeposit" => "widget.hyperliquid_wallet.activity.ledger_vault_deposit",
        "vaultWithdraw" | "vaultDistribution" => {
            "widget.hyperliquid_wallet.activity.ledger_vault_withdraw"
        }
        "liquidation" => "widget.hyperliquid_wallet.activity.ledger_liquidation",
        "cStakingTransfer" => "widget.hyperliquid_wallet.activity.ledger_staking_transfer",
        "borrowLend" => "widget.hyperliquid_wallet.activity.ledger_borrow_lend",
        _ => "widget.hyperliquid_wallet.activity.ledger_transfer",
    };
    tr.text(key)
}

fn hash_str(s: &str) -> u64 {
    let mut h = 14_695_981_039_346_656_037u64;
    for b in s.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

pub fn empty_hover_fields() -> [(SmolStr, SmolStr); MAX_HOVER_FIELDS] {
    std::array::from_fn(|_| (SmolStr::default(), SmolStr::default()))
}

pub struct LiveFeedProjectionCtx<'a> {
    pub scope: &'a ActiveScope,
    pub book: &'a AddressBookDocument,
    pub engine: &'a WalletEngine,
    pub feed_category: u8,
    pub privacy: bool,
    pub tz: UtcOffset,
    pub tr: &'a Translate,
}

pub fn build_live_feed_rows_from_events(
    events: &[ActivityEvent],
    ctx: LiveFeedProjectionCtx<'_>,
    scratch: &mut ProjectionScratch,
) -> Vec<TableRowData> {
    let LiveFeedProjectionCtx {
        scope,
        book,
        engine,
        feed_category,
        privacy,
        tz,
        tr,
    } = ctx;
    let cat = match feed_category {
        1 => Some(ActivityCategory::Fill),
        2 => Some(ActivityCategory::LiquidationOrFlip),
        3 => Some(ActivityCategory::Twap),
        4 => Some(ActivityCategory::Transfer),
        _ => None,
    };
    let filtered = engine.filter_activity_events(events, scope, book, cat, 0.0, "", scratch);
    let mask = PrivacyMask::new(privacy);
    let h_wallet = tr.text("widget.hyperliquid_wallet.activity.wallet");
    let h_dir = tr.text("widget.hyperliquid_wallet.activity.direction");
    let h_price = tr.text("widget.hyperliquid_wallet.activity.price");
    let h_notional = tr.text("widget.hyperliquid_wallet.activity.notional");
    let h_pnl = tr.text("widget.hyperliquid_wallet.activity.closed_pnl");
    let h_time = tr.text("widget.hyperliquid_wallet.activity.time");
    let mut last_wallet: Option<(EvmAddress, SmolStr)> = None;
    let mut last_minute: Option<(i64, SmolStr)> = None;
    let mut dir_cache: [Option<SmolStr>; 4] = [None, None, None, None];
    filtered
        .into_iter()
        .map(|ev| {
            let w_lbl = match &last_wallet {
                Some((addr, lbl)) if *addr == ev.wallet => lbl.clone(),
                _ => {
                    let lbl = book
                        .wallet(ev.wallet)
                        .map(|w| w.display_name())
                        .unwrap_or_else(|| format_short_address(ev.wallet));
                    last_wallet = Some((ev.wallet, lbl.clone()));
                    lbl
                }
            };
            let coin_str = ev.coin.clone().unwrap_or_else(dash);
            let dir_str = match ev.direction {
                Some(HyperliquidFillDirection::OpenLong) => dir_cache[0]
                    .get_or_insert_with(|| {
                        fill_dir_label(Some(HyperliquidFillDirection::OpenLong), tr)
                    })
                    .clone(),
                Some(HyperliquidFillDirection::OpenShort) => dir_cache[1]
                    .get_or_insert_with(|| {
                        fill_dir_label(Some(HyperliquidFillDirection::OpenShort), tr)
                    })
                    .clone(),
                Some(HyperliquidFillDirection::CloseLong) => dir_cache[2]
                    .get_or_insert_with(|| {
                        fill_dir_label(Some(HyperliquidFillDirection::CloseLong), tr)
                    })
                    .clone(),
                Some(HyperliquidFillDirection::CloseShort) => dir_cache[3]
                    .get_or_insert_with(|| {
                        fill_dir_label(Some(HyperliquidFillDirection::CloseShort), tr)
                    })
                    .clone(),
                Some(other) => fill_dir_label(Some(other), tr),
                None => ev
                    .transfer_direction
                    .map(|d| transfer_dir_label(d, tr))
                    .unwrap_or_else(|| ev.kind_label.clone()),
            };
            let minute_bucket = ev.timestamp.as_secs().div_euclid(60);
            let time_str = match &last_minute {
                Some((m, s)) if *m == minute_bucket => s.clone(),
                _ => {
                    let s = format_cross_day_timestamp(ev.timestamp, tz);
                    last_minute = Some((minute_bucket, s.clone()));
                    s
                }
            };
            let px_str = ev
                .price
                .map_or_else(dash, |p| format_price_with_tick(p, None));
            let notional_str = mask.compact_usd(ev.notional_usd);
            let pnl_str = ev
                .closed_pnl
                .filter(|v| v.abs() > 1e-6)
                .map_or_else(dash, |v| mask.signed_compact_usd(v));
            let p_tone = ev.closed_pnl.map_or(CellTone::Muted, pnl_tone);
            let badge_tone = if ev.is_liquidation {
                BadgeTone::Danger
            } else if ev.side == Some(TradeSide::Buy) {
                BadgeTone::Up
            } else if ev.side == Some(TradeSide::Sell) {
                BadgeTone::Down
            } else {
                BadgeTone::Info
            };

            let mut cells = empty_cells();
            cells[0] = time_str.clone();
            cells[1] = w_lbl.clone();
            cells[2] = coin_str.clone();
            cells[3] = dir_str.clone();
            cells[4] = px_str.clone();
            cells[5] = notional_str.clone();
            cells[6] = pnl_str.clone();

            let mut tones = default_tones();
            tones[0] = CellTone::Muted;
            tones[2] = CellTone::Primary;
            tones[6] = p_tone;

            let mut sort_keys = zero_sort_keys();
            sort_keys[0] = SortKey::I64(ev.timestamp.as_i64());
            sort_keys[4] = SortKey::F64(ev.price.unwrap_or(0.0));
            sort_keys[5] = SortKey::F64(ev.notional_usd);
            sort_keys[6] = SortKey::F64(ev.closed_pnl.unwrap_or(0.0));

            let hover_fields = [
                (h_wallet.clone(), w_lbl.clone()),
                (h_dir.clone(), dir_str.clone()),
                (h_price.clone(), px_str),
                (h_notional.clone(), notional_str.clone()),
                (h_pnl.clone(), pnl_str.clone()),
                (h_time.clone(), time_str.clone()),
            ];

            TableRowData {
                key: ev.key,
                wallet: ev.wallet,
                listing: ev.listing.clone(),
                coin: ev.coin.clone(),
                tx_hash: ev.hash,
                search_haystack: format_smolstr!("{coin_str} {w_lbl} {dir_str}"),
                cells,
                tones,
                badge_text: Some(dir_str.clone()),
                badge_tone,
                narrow_primary: coin_str.clone(),
                narrow_secondary: format_smolstr!("{w_lbl} · {time_str}"),
                narrow_right_top: notional_str,
                narrow_right_bot: pnl_str,
                narrow_right_tone: p_tone,
                hover_title: format_smolstr!("{coin_str} · {dir_str}"),
                hover_fields,
                sort_keys,
            }
        })
        .collect()
}
