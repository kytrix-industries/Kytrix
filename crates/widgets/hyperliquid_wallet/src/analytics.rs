use std::collections::BTreeMap;

use ahash::AHashMap;
use market_model::{
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidFundingEvent, HyperliquidLedgerEvent,
        HyperliquidPerpetualPosition, HyperliquidPortfolio, HyperliquidPortfolioPeriod,
        HyperliquidSpotState, HyperliquidUserAbstraction, HyperliquidUserFill,
    },
    market::{PositionSide, TradeSide},
};
use smol_str::SmolStr;
use ui::math::clamp_f64;

use crate::{
    config::{AnalyticsRange, AnalyticsScopeMode},
    model::{
        ScopeAggregateSnapshot, WalletAccountState, WalletComputedMetrics, canonical_listing_key,
        canonical_spot_token_key, dec_to_f64, extract_base_symbol,
    },
};

const MS_PER_DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LiquidationSeverity {
    Safe,
    Warning,
    Danger,
}

#[inline]
pub fn liq_distance_pct(side: PositionSide, mark_px: f64, liq_px: Option<f64>) -> Option<f64> {
    let liq = liq_px?;
    if !(mark_px.is_finite() && mark_px > 0.0 && liq.is_finite() && liq > 0.0) {
        return None;
    }
    let raw = match side {
        PositionSide::Long => (mark_px - liq) / mark_px * 100.0,
        PositionSide::Short => (liq - mark_px) / mark_px * 100.0,
    };
    if !raw.is_finite() {
        return None;
    }
    Some(raw.max(0.0))
}

#[inline]
pub fn liq_severity(distance_pct: Option<f64>) -> Option<LiquidationSeverity> {
    let d = distance_pct?;
    if !d.is_finite() {
        return None;
    }
    if d < 5.0 {
        Some(LiquidationSeverity::Danger)
    } else if d < 15.0 {
        Some(LiquidationSeverity::Warning)
    } else {
        Some(LiquidationSeverity::Safe)
    }
}

#[inline]
pub fn is_unified_or_pm(
    abstraction: HyperliquidUserAbstraction,
    spot: Option<&HyperliquidSpotState>,
) -> bool {
    matches!(
        abstraction,
        HyperliquidUserAbstraction::UnifiedAccount | HyperliquidUserAbstraction::PortfolioMargin
    ) || spot.is_some_and(|s| s.portfolio_margin_enabled)
}

#[inline]
pub fn is_usd_stable_symbol(symbol: &str) -> bool {
    let upper = symbol.trim();
    upper.is_empty()
        || upper.eq_ignore_ascii_case("USDC")
        || upper.eq_ignore_ascii_case("USDH")
        || upper.eq_ignore_ascii_case("USDE")
        || upper.eq_ignore_ascii_case("USDT")
        || upper.eq_ignore_ascii_case("USDT0")
        || upper.eq_ignore_ascii_case("USDS")
        || upper.eq_ignore_ascii_case("DAI")
}

pub fn token_usd_rate(symbol: &str, price_lookup: &dyn Fn(&str) -> Option<f64>) -> f64 {
    let key = canonical_spot_token_key(symbol);
    if let Some(px) = price_lookup(key.as_str())
        && px.is_finite()
        && px > 0.0
    {
        return px;
    }
    if let Some(px) = price_lookup(symbol)
        && px.is_finite()
        && px > 0.0
    {
        return px;
    }
    if is_usd_stable_symbol(symbol) {
        1.0
    } else {
        0.0
    }
}

pub fn collateral_usd_rate(
    collateral_token: &str,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
) -> f64 {
    token_usd_rate(collateral_token, price_lookup)
}

#[inline]
pub fn live_hourly_carry_usd(signed_notional_usd: f64, hourly_funding_rate: f64) -> f64 {
    if !(signed_notional_usd.is_finite() && hourly_funding_rate.is_finite()) {
        return 0.0;
    }
    -signed_notional_usd * hourly_funding_rate
}

pub fn resolve_position_mark_price(
    pos: &HyperliquidPerpetualPosition,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
) -> f64 {
    let key = canonical_listing_key(&pos.listing);
    if let Some(px) = price_lookup(key.as_str())
        && px.is_finite()
        && px > 0.0
    {
        return px;
    }
    if let Some(px) = pos.mark_price.map(dec_to_f64)
        && px.is_finite()
        && px > 0.0
    {
        return px;
    }
    if let Some(px) = pos.entry_price.map(dec_to_f64)
        && px.is_finite()
        && px > 0.0
    {
        return px;
    }
    0.0
}

pub fn compute_wallet_metrics(
    state: &WalletAccountState,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
    funding_lookup: &dyn Fn(&str) -> Option<f64>,
) -> WalletComputedMetrics {
    let unified_or_pm = is_unified_or_pm(state.abstraction, state.spot_state.as_ref());

    let mut spot_equity = 0.0;
    let mut spot_upnl = 0.0;
    if let Some(spot) = &state.spot_state {
        for bal in &spot.balances {
            let total = dec_to_f64(bal.total);
            if !(total.is_finite() && total.abs() > 0.0) {
                continue;
            }
            let px = token_usd_rate(bal.asset.as_str(), price_lookup);
            let usd_val = total * px;
            if usd_val.is_finite() {
                spot_equity += usd_val;
            }
            if let Some(entry_ntl_dec) = bal.entry_ntl {
                let entry_ntl = dec_to_f64(entry_ntl_dec);
                if entry_ntl.is_finite() && entry_ntl > 0.0 && !is_usd_stable_symbol(&bal.asset) {
                    spot_upnl += usd_val - entry_ntl;
                }
            }
        }
    }

    let mut perp_equity = 0.0;
    let mut core_perp_account_value = 0.0;
    let mut withdrawable = 0.0;
    let mut margin_used = 0.0;
    let mut perp_upnl = 0.0;
    let mut long_exposure = 0.0;
    let mut short_exposure = 0.0;
    let mut hourly_carry_usd = 0.0;
    let mut min_liq_distance_pct: Option<f64> = None;
    let mut position_count = 0usize;

    let mut accumulate_position = |pos: &HyperliquidPerpetualPosition, collat_usd: f64| {
        let abs_size = dec_to_f64(pos.size).abs();
        if !(abs_size.is_finite() && abs_size > 0.0) {
            return;
        }
        position_count += 1;
        let signed_size = match pos.side {
            PositionSide::Long => abs_size,
            PositionSide::Short => -abs_size,
        };
        let mark_px = resolve_position_mark_price(pos, price_lookup);
        let notional_quote = if mark_px > 0.0 {
            abs_size * mark_px
        } else {
            pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs()
        };
        let notional_usd = notional_quote * collat_usd;
        match pos.side {
            PositionSide::Long => long_exposure += notional_usd,
            PositionSide::Short => short_exposure += notional_usd,
        }

        let pos_upnl_quote = if let Some(entry_dec) = pos.entry_price {
            let entry_px = dec_to_f64(entry_dec);
            if entry_px > 0.0 && mark_px > 0.0 {
                signed_size * (mark_px - entry_px)
            } else {
                dec_to_f64(pos.unrealized_pnl)
            }
        } else {
            dec_to_f64(pos.unrealized_pnl)
        };
        perp_upnl += pos_upnl_quote * collat_usd;

        let listing_key = canonical_listing_key(&pos.listing);
        let hourly_rate = funding_lookup(listing_key.as_str()).unwrap_or(0.0);
        let signed_notional = match pos.side {
            PositionSide::Long => notional_usd,
            PositionSide::Short => -notional_usd,
        };
        hourly_carry_usd += live_hourly_carry_usd(signed_notional, hourly_rate);

        let liq_px = pos.liquidation_price.map(dec_to_f64);
        if let Some(dist) = liq_distance_pct(pos.side, mark_px, liq_px) {
            min_liq_distance_pct = Some(match min_liq_distance_pct {
                Some(prev) => prev.min(dist),
                None => dist,
            });
        }
    };

    if let Some(perp) = &state.perp_state {
        let core_collat = collateral_usd_rate(perp.collateral_token.as_str(), price_lookup);
        let core_av = dec_to_f64(perp.margin_summary.account_value) * core_collat;
        core_perp_account_value = core_av;
        perp_equity += core_av;
        withdrawable += dec_to_f64(perp.withdrawable) * core_collat;
        margin_used += dec_to_f64(perp.margin_summary.total_margin_used) * core_collat;
        for pos in &perp.positions {
            accumulate_position(pos, core_collat);
        }
        for dex in &perp.dex_states {
            let dex_collat = collateral_usd_rate(dex.collateral_token.as_str(), price_lookup);
            perp_equity += dec_to_f64(dex.margin_summary.account_value) * dex_collat;
            withdrawable += dec_to_f64(dex.withdrawable) * dex_collat;
            margin_used += dec_to_f64(dex.margin_summary.total_margin_used) * dex_collat;
            for pos in &dex.positions {
                accumulate_position(pos, dex_collat);
            }
        }
    }

    let vault_equity: f64 = state
        .vault_equities
        .iter()
        .map(|v| dec_to_f64(v.equity))
        .filter(|v| v.is_finite())
        .sum();

    let hype_usd = token_usd_rate("HYPE", price_lookup);
    let staked_equity = state.delegator_summary.map_or(0.0, |sum| {
        let total_hype = dec_to_f64(sum.delegated)
            + dec_to_f64(sum.undelegated)
            + dec_to_f64(sum.total_pending_withdrawal);
        if total_hype.is_finite() && hype_usd.is_finite() {
            total_hype * hype_usd
        } else {
            0.0
        }
    });

    let mut borrow_supply_usd = 0.0;
    let mut borrow_debt_usd = 0.0;
    if let Some(bl) = &state.borrow_lend {
        for token in &bl.tokens {
            let px = token_usd_rate(token.asset.as_str(), price_lookup);
            let supply_val = dec_to_f64(token.supply.value);
            let borrow_val = dec_to_f64(token.borrow.value);
            if supply_val.is_finite() && supply_val > 0.0 {
                borrow_supply_usd += supply_val * px;
            }
            if borrow_val.is_finite() && borrow_val > 0.0 {
                borrow_debt_usd += borrow_val * px;
            }
        }
    }
    let ltv_pct = if borrow_supply_usd > 0.0 {
        Some(clamp_f64(
            borrow_debt_usd / borrow_supply_usd * 100.0,
            0.0,
            1_000.0,
        ))
    } else if borrow_debt_usd > 0.0 {
        Some(100.0)
    } else {
        None
    };

    let hip3_perp_equity = perp_equity - core_perp_account_value;
    let total_equity = if unified_or_pm {
        let base_collateral = spot_equity.max(borrow_supply_usd);
        base_collateral + perp_upnl - borrow_debt_usd
            + hip3_perp_equity
            + vault_equity
            + staked_equity
    } else {
        perp_equity + spot_equity + vault_equity + staked_equity
    };

    let gross_exposure = long_exposure + short_exposure;
    let net_exposure = long_exposure - short_exposure;
    let total_upnl = perp_upnl + spot_upnl;

    let margin_denom = if unified_or_pm {
        total_equity.max(0.0)
    } else {
        perp_equity.max(0.0)
    };
    let margin_usage_pct = if margin_denom > 1e-9 && margin_used.is_finite() {
        clamp_f64(margin_used / margin_denom * 100.0, 0.0, 1_000.0)
    } else {
        0.0
    };
    let eff_leverage = if total_equity > 1e-9 && gross_exposure.is_finite() {
        clamp_f64(gross_exposure / total_equity, 0.0, 1_000.0)
    } else {
        0.0
    };

    WalletComputedMetrics {
        total_equity,
        perp_equity,
        spot_equity,
        vault_equity,
        staked_equity,
        withdrawable,
        total_upnl,
        perp_upnl,
        spot_upnl,
        gross_exposure,
        long_exposure,
        short_exposure,
        net_exposure,
        margin_used,
        margin_usage_pct,
        eff_leverage,
        hourly_carry_usd,
        carry_24h_usd: hourly_carry_usd * 24.0,
        min_liq_distance_pct,
        borrow_supply_usd,
        borrow_debt_usd,
        ltv_pct,
        position_count,
        open_order_count: state.open_orders.len(),
        active_twap_count: state.twap_states.len(),
        is_unified_or_pm: unified_or_pm,
    }
}

pub fn aggregate_wallet_metrics<'a>(
    wallets: impl IntoIterator<Item = &'a WalletComputedMetrics>,
    any_fills_truncated: bool,
    any_orders_truncated: bool,
) -> ScopeAggregateSnapshot {
    let mut agg = ScopeAggregateSnapshot {
        any_fills_truncated,
        any_orders_truncated,
        ..ScopeAggregateSnapshot::default()
    };
    for m in wallets {
        agg.wallet_count += 1;
        agg.total_equity += m.total_equity;
        agg.perp_equity += m.perp_equity;
        agg.spot_equity += m.spot_equity;
        agg.vault_equity += m.vault_equity;
        agg.staked_equity += m.staked_equity;
        agg.withdrawable += m.withdrawable;
        agg.total_upnl += m.total_upnl;
        agg.perp_upnl += m.perp_upnl;
        agg.spot_upnl += m.spot_upnl;
        agg.gross_exposure += m.gross_exposure;
        agg.long_exposure += m.long_exposure;
        agg.short_exposure += m.short_exposure;
        agg.net_exposure += m.net_exposure;
        agg.margin_used += m.margin_used;
        agg.hourly_carry_usd += m.hourly_carry_usd;
        agg.carry_24h_usd += m.carry_24h_usd;
        agg.position_count += m.position_count;
        agg.open_order_count += m.open_order_count;
        agg.active_twap_count += m.active_twap_count;
        if let Some(d) = m.min_liq_distance_pct {
            agg.min_liq_distance_pct = Some(match agg.min_liq_distance_pct {
                Some(prev) => prev.min(d),
                None => d,
            });
        }
    }
    if agg.total_equity > 1e-9 {
        agg.eff_leverage = clamp_f64(agg.gross_exposure / agg.total_equity, 0.0, 1_000.0);
        agg.margin_usage_pct = clamp_f64(agg.margin_used / agg.total_equity * 100.0, 0.0, 1_000.0);
    }
    agg
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoinPnlAttribution {
    pub coin: SmolStr,
    pub realized_trading_pnl: f64,
    pub funding_pnl: f64,
    pub fees: f64,
    pub net_pnl: f64,
    pub long_pnl: f64,
    pub short_pnl: f64,
    pub fill_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DailyPnlBucket {
    pub day_start_ms: i64,
    pub realized_trading_pnl: f64,
    pub funding_pnl: f64,
    pub fees: f64,
    pub net_pnl: f64,
    pub fill_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawdownPoint {
    pub timestamp_ms: i64,
    pub drawdown_pct: f64,
    pub drawdown_usd: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerformanceScorecard {
    pub net_pnl: f64,
    pub realized_trading_pnl: f64,
    pub funding_pnl: f64,
    pub fees: f64,
    pub long_pnl: f64,
    pub short_pnl: f64,
    pub win_count: u32,
    pub loss_count: u32,
    pub win_rate_pct: f64,
    pub gross_win: f64,
    pub gross_loss: f64,
    pub avg_win: f64,
    pub avg_loss: f64,
    pub profit_factor: Option<f64>,
    pub max_drawdown_pct: f64,
    pub max_drawdown_usd: f64,
    pub period_volume: f64,
    pub period_roi_pct: Option<f64>,
    pub has_cashflow_distortion: bool,
    pub fills_truncated: bool,
    pub orders_truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExposureTileData {
    pub coin: SmolStr,
    pub notional_usd: f64,
    pub signed_notional_usd: f64,
    pub upnl_usd: f64,
    pub roe_pct: f64,
    pub share_pct: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExposureRiskSummary {
    pub long_notional: f64,
    pub short_notional: f64,
    pub gross_notional: f64,
    pub net_notional: f64,
    pub long_ratio: f32,
    pub margin_usage_pct: f64,
    pub ltv_pct: Option<f64>,
    pub eff_leverage: f64,
    pub treemap_tiles: Vec<ExposureTileData>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PortfolioAnalyticsOutput {
    pub scorecard: PerformanceScorecard,
    pub equity_series: Vec<(i64, f64)>,
    pub cum_pnl_series: Vec<(i64, f64)>,
    pub underwater_series: Vec<DrawdownPoint>,
    pub daily_pnl: Vec<DailyPnlBucket>,
    pub coin_attribution: Vec<CoinPnlAttribution>,
}

fn fill_closing_leg_is_long(fill: &HyperliquidUserFill) -> Option<bool> {
    match fill.direction {
        Some(
            HyperliquidFillDirection::OpenLong
            | HyperliquidFillDirection::CloseLong
            | HyperliquidFillDirection::LongToShort
            | HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedIsolatedLong,
        ) => Some(true),
        Some(
            HyperliquidFillDirection::OpenShort
            | HyperliquidFillDirection::CloseShort
            | HyperliquidFillDirection::ShortToLong
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedShort,
        ) => Some(false),
        Some(_) => None,
        None => {
            let start = dec_to_f64(fill.start_position);
            if start > 0.0 && fill.side == TradeSide::Sell {
                Some(true)
            } else if start < 0.0 && fill.side == TradeSide::Buy {
                Some(false)
            } else {
                None
            }
        }
    }
}

fn is_cashflow_ledger_kind(kind: &str) -> bool {
    matches!(
        kind,
        "deposit"
            | "withdraw"
            | "internalTransfer"
            | "subAccountTransfer"
            | "spotTransfer"
            | "accountClassTransfer"
            | "vaultDeposit"
            | "vaultWithdraw"
            | "vaultDistribution"
    )
}

pub fn portfolio_period_for(
    range: AnalyticsRange,
    scope: AnalyticsScopeMode,
) -> HyperliquidPortfolioPeriod {
    match (range, scope) {
        (AnalyticsRange::Day, AnalyticsScopeMode::TotalAccount) => HyperliquidPortfolioPeriod::Day,
        (AnalyticsRange::Week, AnalyticsScopeMode::TotalAccount) => {
            HyperliquidPortfolioPeriod::Week
        }
        (AnalyticsRange::Month, AnalyticsScopeMode::TotalAccount) => {
            HyperliquidPortfolioPeriod::Month
        }
        (AnalyticsRange::AllTime, AnalyticsScopeMode::TotalAccount) => {
            HyperliquidPortfolioPeriod::AllTime
        }
        (AnalyticsRange::Day, AnalyticsScopeMode::PerpOnly) => HyperliquidPortfolioPeriod::PerpDay,
        (AnalyticsRange::Week, AnalyticsScopeMode::PerpOnly) => {
            HyperliquidPortfolioPeriod::PerpWeek
        }
        (AnalyticsRange::Month, AnalyticsScopeMode::PerpOnly) => {
            HyperliquidPortfolioPeriod::PerpMonth
        }
        (AnalyticsRange::AllTime, AnalyticsScopeMode::PerpOnly) => {
            HyperliquidPortfolioPeriod::PerpAllTime
        }
    }
}

pub fn compute_underwater_drawdown(series: &[(i64, f64)]) -> (Vec<DrawdownPoint>, f64, f64) {
    if series.is_empty() {
        return (Vec::new(), 0.0, 0.0);
    }
    let mut peak = f64::NEG_INFINITY;
    let mut max_dd_pct = 0.0f64;
    let mut max_dd_usd = 0.0f64;
    let mut out = Vec::with_capacity(series.len());

    for &(ts, val) in series {
        if !val.is_finite() {
            continue;
        }
        if val > peak {
            peak = val;
        }
        let dd_usd = (peak - val).max(0.0);
        let dd_pct = if peak > 1e-9 {
            clamp_f64(dd_usd / peak * 100.0, 0.0, 100.0)
        } else {
            0.0
        };
        if dd_pct > max_dd_pct {
            max_dd_pct = dd_pct;
        }
        if dd_usd > max_dd_usd {
            max_dd_usd = dd_usd;
        }
        out.push(DrawdownPoint {
            timestamp_ms: ts,
            drawdown_pct: -dd_pct,
            drawdown_usd: -dd_usd,
        });
    }
    (out, max_dd_pct, max_dd_usd)
}

pub fn compute_portfolio_analytics(
    fills: &[HyperliquidUserFill],
    funding: &[HyperliquidFundingEvent],
    ledger: &[HyperliquidLedgerEvent],
    portfolio: Option<&HyperliquidPortfolio>,
    range: AnalyticsRange,
    scope_mode: AnalyticsScopeMode,
    now_ms: i64,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
    fills_truncated: bool,
    orders_truncated: bool,
) -> PortfolioAnalyticsOutput {
    let cutoff_ms = range.duration_ms().map(|dur| now_ms.saturating_sub(dur));
    let in_window = |ts_ms: i64| cutoff_ms.is_none_or(|c| ts_ms >= c);

    let mut coin_map: AHashMap<SmolStr, CoinPnlAttribution> = AHashMap::new();
    let mut daily_map: BTreeMap<i64, DailyPnlBucket> = BTreeMap::new();

    let mut win_count = 0u32;
    let mut loss_count = 0u32;
    let mut gross_win = 0.0f64;
    let mut gross_loss = 0.0f64;
    let mut period_volume = 0.0f64;

    for fill in fills {
        let ts_ms = fill.timestamp.as_i64();
        if !in_window(ts_ms) {
            continue;
        }
        let coin = SmolStr::new(extract_base_symbol(fill.listing.symbol.as_str()));
        let closed_pnl = dec_to_f64(fill.closed_pnl);
        let fee_token_usd = token_usd_rate(fill.fee_token.as_str(), price_lookup);
        let fee_usd =
            dec_to_f64(fill.fee) * fee_token_usd + fill.builder_fee.map(dec_to_f64).unwrap_or(0.0);
        let qty = dec_to_f64(fill.quantity).abs();
        let px = dec_to_f64(fill.price).abs();
        if qty.is_finite() && px.is_finite() {
            period_volume += qty * px;
        }

        let entry = coin_map
            .entry(coin.clone())
            .or_insert_with(|| CoinPnlAttribution {
                coin,
                realized_trading_pnl: 0.0,
                funding_pnl: 0.0,
                fees: 0.0,
                net_pnl: 0.0,
                long_pnl: 0.0,
                short_pnl: 0.0,
                fill_count: 0,
            });
        entry.realized_trading_pnl += closed_pnl;
        entry.fees += fee_usd;
        entry.fill_count = entry.fill_count.saturating_add(1);
        if closed_pnl != 0.0 {
            match fill_closing_leg_is_long(fill) {
                Some(true) => entry.long_pnl += closed_pnl,
                Some(false) => entry.short_pnl += closed_pnl,
                None => {}
            }
            if closed_pnl > 0.0 {
                win_count = win_count.saturating_add(1);
                gross_win += closed_pnl;
            } else {
                loss_count = loss_count.saturating_add(1);
                gross_loss += closed_pnl.abs();
            }
        }

        let day_start = ts_ms.div_euclid(MS_PER_DAY) * MS_PER_DAY;
        let bucket = daily_map.entry(day_start).or_insert(DailyPnlBucket {
            day_start_ms: day_start,
            realized_trading_pnl: 0.0,
            funding_pnl: 0.0,
            fees: 0.0,
            net_pnl: 0.0,
            fill_count: 0,
        });
        bucket.realized_trading_pnl += closed_pnl;
        bucket.fees += fee_usd;
        bucket.fill_count = bucket.fill_count.saturating_add(1);
    }

    for ev in funding {
        let ts_ms = ev.timestamp.as_i64();
        if !in_window(ts_ms) {
            continue;
        }
        let coin = SmolStr::new(extract_base_symbol(ev.listing.symbol.as_str()));
        let usdc = dec_to_f64(ev.usdc);
        let entry = coin_map
            .entry(coin.clone())
            .or_insert_with(|| CoinPnlAttribution {
                coin,
                realized_trading_pnl: 0.0,
                funding_pnl: 0.0,
                fees: 0.0,
                net_pnl: 0.0,
                long_pnl: 0.0,
                short_pnl: 0.0,
                fill_count: 0,
            });
        entry.funding_pnl += usdc;

        let day_start = ts_ms.div_euclid(MS_PER_DAY) * MS_PER_DAY;
        let bucket = daily_map.entry(day_start).or_insert(DailyPnlBucket {
            day_start_ms: day_start,
            realized_trading_pnl: 0.0,
            funding_pnl: 0.0,
            fees: 0.0,
            net_pnl: 0.0,
            fill_count: 0,
        });
        bucket.funding_pnl += usdc;
    }

    let mut coin_attribution: Vec<CoinPnlAttribution> = coin_map
        .into_values()
        .map(|mut c| {
            c.net_pnl = c.realized_trading_pnl + c.funding_pnl - c.fees;
            c
        })
        .collect();
    coin_attribution.sort_by(|a, b| {
        b.net_pnl
            .abs()
            .total_cmp(&a.net_pnl.abs())
            .then_with(|| a.coin.cmp(&b.coin))
    });

    let mut total_trading = 0.0;
    let mut total_funding = 0.0;
    let mut total_fees = 0.0;
    let mut total_long = 0.0;
    let mut total_short = 0.0;
    for c in &coin_attribution {
        total_trading += c.realized_trading_pnl;
        total_funding += c.funding_pnl;
        total_fees += c.fees;
        total_long += c.long_pnl;
        total_short += c.short_pnl;
    }
    let total_net_pnl = total_trading + total_funding - total_fees;

    let daily_pnl: Vec<DailyPnlBucket> = daily_map
        .into_values()
        .map(|mut d| {
            d.net_pnl = d.realized_trading_pnl + d.funding_pnl - d.fees;
            d
        })
        .collect();

    let has_cashflow_distortion = ledger
        .iter()
        .any(|ev| in_window(ev.timestamp.as_i64()) && is_cashflow_ledger_kind(ev.kind.as_str()));

    let target_period = portfolio_period_for(range, scope_mode);
    let mut equity_series = Vec::new();
    let mut cum_pnl_series = Vec::new();
    let mut portfolio_volume = None;

    if let Some(port) = portfolio
        && let Some(series) = port.periods.iter().find(|p| p.period == target_period)
    {
        equity_series = series
            .account_value_history
            .iter()
            .map(|pt| (pt.timestamp.as_i64(), dec_to_f64(pt.value)))
            .collect();
        cum_pnl_series = series
            .pnl_history
            .iter()
            .map(|pt| (pt.timestamp.as_i64(), dec_to_f64(pt.value)))
            .collect();
        let vol = dec_to_f64(series.volume);
        if vol.is_finite() && vol > 0.0 {
            portfolio_volume = Some(vol);
        }
    }

    if cum_pnl_series.is_empty() && !daily_pnl.is_empty() {
        let mut running = 0.0;
        cum_pnl_series.reserve(daily_pnl.len());
        for bucket in &daily_pnl {
            running += bucket.net_pnl;
            cum_pnl_series.push((bucket.day_start_ms, running));
        }
    }

    let dd_source = if !equity_series.is_empty() {
        &equity_series
    } else {
        &cum_pnl_series
    };
    let (underwater_series, max_drawdown_pct, max_drawdown_usd) =
        compute_underwater_drawdown(dd_source);

    let total_closed = win_count.saturating_add(loss_count);
    let win_rate_pct = if total_closed > 0 {
        f64::from(win_count) / f64::from(total_closed) * 100.0
    } else {
        0.0
    };
    let avg_win = if win_count > 0 {
        gross_win / f64::from(win_count)
    } else {
        0.0
    };
    let avg_loss = if loss_count > 0 {
        -(gross_loss / f64::from(loss_count))
    } else {
        0.0
    };
    let profit_factor = if gross_loss > 1e-12 {
        Some(gross_win / gross_loss)
    } else {
        None
    };

    let period_roi_pct = if let (Some(&(_, first_eq)), Some(&(_, last_pnl))) =
        (equity_series.first(), cum_pnl_series.last())
    {
        let first_pnl = cum_pnl_series.first().map_or(0.0, |p| p.1);
        if first_eq > 1e-6 {
            Some((last_pnl - first_pnl) / first_eq * 100.0)
        } else {
            None
        }
    } else {
        None
    };

    PortfolioAnalyticsOutput {
        scorecard: PerformanceScorecard {
            net_pnl: total_net_pnl,
            realized_trading_pnl: total_trading,
            funding_pnl: total_funding,
            fees: total_fees,
            long_pnl: total_long,
            short_pnl: total_short,
            win_count,
            loss_count,
            win_rate_pct,
            gross_win,
            gross_loss,
            avg_win,
            avg_loss,
            profit_factor,
            max_drawdown_pct,
            max_drawdown_usd,
            period_volume: portfolio_volume.unwrap_or(period_volume),
            period_roi_pct,
            has_cashflow_distortion,
            fills_truncated,
            orders_truncated,
        },
        equity_series,
        cum_pnl_series,
        underwater_series,
        daily_pnl,
        coin_attribution,
    }
}

pub fn compute_exposure_risk<'a>(
    wallets: impl IntoIterator<Item = &'a WalletAccountState>,
    price_lookup: &dyn Fn(&str) -> Option<f64>,
) -> ExposureRiskSummary {
    let mut by_coin: AHashMap<SmolStr, (f64, f64, f64, f64)> = AHashMap::new();
    let mut total_equity = 0.0;
    let mut total_margin = 0.0;
    let mut total_supply = 0.0;
    let mut total_debt = 0.0;
    let mut long_notional = 0.0;
    let mut short_notional = 0.0;

    for state in wallets {
        total_equity += state.metrics.total_equity;
        total_margin += state.metrics.margin_used;
        total_supply += state.metrics.borrow_supply_usd;
        total_debt += state.metrics.borrow_debt_usd;

        let Some(perp) = &state.perp_state else {
            continue;
        };
        let core_collat = collateral_usd_rate(perp.collateral_token.as_str(), price_lookup);
        let mut add_pos = |pos: &HyperliquidPerpetualPosition, collat_usd: f64| {
            let abs_size = dec_to_f64(pos.size).abs();
            if !(abs_size.is_finite() && abs_size > 0.0) {
                return;
            }
            let mark = resolve_position_mark_price(pos, price_lookup);
            let notional = if mark > 0.0 {
                abs_size * mark * collat_usd
            } else {
                pos.position_value.map(dec_to_f64).unwrap_or(0.0).abs() * collat_usd
            };
            let signed_notional = match pos.side {
                PositionSide::Long => {
                    long_notional += notional;
                    notional
                }
                PositionSide::Short => {
                    short_notional += notional;
                    -notional
                }
            };
            let upnl = dec_to_f64(pos.unrealized_pnl) * collat_usd;
            let margin = pos.margin.map(dec_to_f64).unwrap_or(0.0).abs() * collat_usd;
            let coin = SmolStr::new(extract_base_symbol(pos.listing.symbol.as_str()));
            let entry = by_coin.entry(coin).or_insert((0.0, 0.0, 0.0, 0.0));
            entry.0 += notional;
            entry.1 += signed_notional;
            entry.2 += upnl;
            entry.3 += margin;
        };
        for pos in &perp.positions {
            add_pos(pos, core_collat);
        }
        for dex in &perp.dex_states {
            let dex_collat = collateral_usd_rate(dex.collateral_token.as_str(), price_lookup);
            for pos in &dex.positions {
                add_pos(pos, dex_collat);
            }
        }
    }

    let gross_notional = long_notional + short_notional;
    let net_notional = long_notional - short_notional;
    let long_ratio = if gross_notional > 1e-9 {
        clamp_f64(long_notional / gross_notional, 0.0, 1.0) as f32
    } else {
        0.5
    };
    let margin_usage_pct = if total_equity > 1e-9 {
        clamp_f64(total_margin / total_equity * 100.0, 0.0, 1_000.0)
    } else {
        0.0
    };
    let eff_leverage = if total_equity > 1e-9 {
        clamp_f64(gross_notional / total_equity, 0.0, 1_000.0)
    } else {
        0.0
    };
    let ltv_pct = if total_supply > 0.0 {
        Some(clamp_f64(total_debt / total_supply * 100.0, 0.0, 1_000.0))
    } else if total_debt > 0.0 {
        Some(100.0)
    } else {
        None
    };

    let mut treemap_tiles: Vec<ExposureTileData> = by_coin
        .into_iter()
        .filter(|(_, (notional, _, _, _))| *notional > 0.0)
        .map(
            |(coin, (notional_usd, signed_notional_usd, upnl_usd, margin_usd))| {
                let denom = if margin_usd > 1e-6 {
                    margin_usd
                } else {
                    notional_usd.max(1e-6)
                };
                let roe_pct = clamp_f64(upnl_usd / denom * 100.0, -10_000.0, 10_000.0);
                let share_pct = if gross_notional > 1e-9 {
                    notional_usd / gross_notional * 100.0
                } else {
                    0.0
                };
                ExposureTileData {
                    coin,
                    notional_usd,
                    signed_notional_usd,
                    upnl_usd,
                    roe_pct,
                    share_pct,
                }
            },
        )
        .collect();
    treemap_tiles.sort_by(|a, b| {
        b.notional_usd
            .total_cmp(&a.notional_usd)
            .then_with(|| a.coin.cmp(&b.coin))
    });

    ExposureRiskSummary {
        long_notional,
        short_notional,
        gross_notional,
        net_notional,
        long_ratio,
        margin_usage_pct,
        ltv_pct,
        eff_leverage,
        treemap_tiles,
    }
}
