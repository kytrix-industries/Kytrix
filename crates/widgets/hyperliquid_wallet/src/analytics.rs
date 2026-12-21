use ahash::AHashMap;
use data_core::decimal::Decimal;
use market_model::{
    hyperliquid::{
        HyperliquidFillDirection, HyperliquidFundingEvent, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidPortfolioPoint,
        HyperliquidSpotState, HyperliquidUserFill, HyperliquidVaultEquity,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
};
use smol_str::SmolStr;

use crate::{
    config::{PortfolioRange, PortfolioScope, TimelineWindow},
    format::{decimal_to_f64, liq_distance_pct},
};

const MS_PER_DAY: i64 = 86_400_000;

pub trait PriceOracle {
    fn listing_price(&self, listing: &ListingKey) -> Option<Decimal>;
    fn spot_price(&self, asset: &str) -> Option<Decimal>;
    fn is_stable(&self, asset: &str) -> bool;
}

#[derive(Clone, Debug, PartialEq)]
pub struct PerpPositionValuation {
    pub index: usize,
    pub live_mark: Option<Decimal>,
    pub live_notional: Decimal,
    pub live_upnl: Decimal,
    pub live_roe_pct: Option<f64>,
    pub liq_distance_pct: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpotBalanceValuation {
    pub index: usize,
    pub available: Decimal,
    pub live_price: Option<Decimal>,
    pub value: Option<Decimal>,
    pub share_pct: Option<f64>,
    pub avg_entry: Option<Decimal>,
    pub spot_upnl: Option<Decimal>,
    pub spot_roe_pct: Option<f64>,
    pub is_dust: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExposureBreakdown {
    pub snap_perp_equity: Decimal,
    pub snap_upnl: Decimal,
    pub live_perp_equity: Decimal,
    pub live_spot_value: Decimal,
    pub total_vault_equity: Decimal,
    pub total_equity: Decimal,
    pub perp_upnl: Decimal,
    pub spot_upnl: Decimal,
    pub total_upnl: Decimal,
    pub total_margin_used: Decimal,
    pub maint_margin_used: Decimal,
    pub withdrawable: Decimal,
    pub margin_usage_pct: f64,
    pub maint_ratio_pct: f64,
    pub risk_score: u8,
    pub long_notional: Decimal,
    pub short_notional: Decimal,
    pub gross_notional: Decimal,
    pub net_exposure: Decimal,
    pub long_ratio: f64,
    pub effective_leverage: f64,
    pub perp_rows: Vec<PerpPositionValuation>,
    pub spot_rows: Vec<SpotBalanceValuation>,
}

pub fn signed_position_size(pos: &HyperliquidPerpetualPosition) -> Decimal {
    let mag = pos.size.abs();
    match pos.side {
        PositionSide::Long => mag,
        PositionSide::Short => -mag,
    }
}

pub fn compute_exposure_breakdown(
    perp: &HyperliquidPerpetualState,
    spot: &HyperliquidSpotState,
    vaults: &[HyperliquidVaultEquity],
    oracle: &dyn PriceOracle,
) -> ExposureBreakdown {
    let mut snap_perp_equity = perp.margin_summary.account_value;
    let mut total_margin_used = perp.margin_summary.total_margin_used;
    let mut maint_margin_used = perp.cross_maintenance_margin_used;
    let mut withdrawable = perp.withdrawable;

    for dex in &perp.dex_states {
        snap_perp_equity = snap_perp_equity
            .checked_add(dex.margin_summary.account_value)
            .unwrap_or(snap_perp_equity);
        total_margin_used = total_margin_used
            .checked_add(dex.margin_summary.total_margin_used)
            .unwrap_or(total_margin_used);
        maint_margin_used = maint_margin_used
            .checked_add(dex.cross_maintenance_margin_used)
            .unwrap_or(maint_margin_used);
        withdrawable = withdrawable
            .checked_add(dex.withdrawable)
            .unwrap_or(withdrawable);
    }

    let mut snap_upnl = Decimal::ZERO;
    let mut perp_upnl = Decimal::ZERO;
    let mut long_notional = Decimal::ZERO;
    let mut short_notional = Decimal::ZERO;
    let mut perp_rows = Vec::with_capacity(perp.positions.len());

    for (index, pos) in perp.positions.iter().enumerate() {
        snap_upnl = snap_upnl
            .checked_add(pos.unrealized_pnl)
            .unwrap_or(snap_upnl);
        let live_mark = oracle.listing_price(&pos.listing).or(pos.mark_price);
        let live_notional = live_mark
            .and_then(|m| pos.size.abs().checked_mul(m))
            .or(pos.position_value)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO);

        let live_upnl = match (live_mark, pos.entry_price) {
            (Some(m), Some(entry)) => m
                .checked_sub(entry)
                .and_then(|d| signed_position_size(pos).checked_mul(d))
                .unwrap_or(pos.unrealized_pnl),
            _ => pos.unrealized_pnl,
        };

        let live_roe_pct = match pos.margin {
            Some(margin) if margin > Decimal::ZERO => {
                Some((decimal_to_f64(live_upnl) / decimal_to_f64(margin)) * 100.0)
                    .filter(|v| v.is_finite())
            }
            _ => pos
                .return_on_equity
                .map(|r| decimal_to_f64(r) * 100.0)
                .filter(|v| v.is_finite()),
        };

        let liq_dist = match (live_mark, pos.liquidation_price) {
            (Some(m), Some(liq)) => liq_distance_pct(pos.side, m, liq),
            _ => None,
        };

        perp_upnl = perp_upnl.checked_add(live_upnl).unwrap_or(perp_upnl);
        match pos.side {
            PositionSide::Long => {
                long_notional = long_notional
                    .checked_add(live_notional)
                    .unwrap_or(long_notional);
            }
            PositionSide::Short => {
                short_notional = short_notional
                    .checked_add(live_notional)
                    .unwrap_or(short_notional);
            }
        }

        perp_rows.push(PerpPositionValuation {
            index,
            live_mark,
            live_notional,
            live_upnl,
            live_roe_pct,
            liq_distance_pct: liq_dist,
        });
    }

    let upnl_delta = perp_upnl.checked_sub(snap_upnl).unwrap_or(Decimal::ZERO);
    let live_perp_equity = snap_perp_equity
        .checked_add(upnl_delta)
        .unwrap_or(snap_perp_equity);

    let mut live_spot_value = Decimal::ZERO;
    let mut spot_upnl_sum = Decimal::ZERO;
    let mut spot_rows = Vec::with_capacity(spot.balances.len());

    for (index, bal) in spot.balances.iter().enumerate() {
        let available = bal
            .total
            .checked_sub(bal.hold)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO);
        let is_stable = oracle.is_stable(bal.asset.as_str());
        let live_price = oracle.spot_price(bal.asset.as_str());
        let value = live_price.and_then(|p| bal.total.checked_mul(p));
        if let Some(val) = value {
            live_spot_value = live_spot_value.checked_add(val).unwrap_or(live_spot_value);
        }

        let (avg_entry, spot_upnl, spot_roe_pct) = if !is_stable && bal.total > Decimal::ZERO {
            match bal.entry_ntl {
                Some(entry_ntl) if entry_ntl > Decimal::ZERO => {
                    let avg = entry_ntl.checked_div(bal.total);
                    let upnl = value.and_then(|v| v.checked_sub(entry_ntl));
                    let roe = upnl.and_then(|u| {
                        let e_f = decimal_to_f64(entry_ntl);
                        (e_f > 0.0).then(|| (decimal_to_f64(u) / e_f) * 100.0)
                    });
                    if let Some(u) = upnl {
                        spot_upnl_sum = spot_upnl_sum.checked_add(u).unwrap_or(spot_upnl_sum);
                    }
                    (avg, upnl, roe.filter(|v| v.is_finite()))
                }
                _ => (None, None, None),
            }
        } else {
            (None, None, None)
        };

        let is_dust = value.is_some_and(|v| v < Decimal::ONE);
        spot_rows.push(SpotBalanceValuation {
            index,
            available,
            live_price,
            value,
            share_pct: None,
            avg_entry,
            spot_upnl,
            spot_roe_pct,
            is_dust,
        });
    }

    let spot_total_f = decimal_to_f64(live_spot_value);
    if spot_total_f > 0.0 {
        for row in &mut spot_rows {
            if let Some(val) = row.value {
                row.share_pct =
                    Some(((decimal_to_f64(val) / spot_total_f) * 100.0).clamp(0.0, 100.0));
            }
        }
    }

    let mut total_vault_equity = Decimal::ZERO;
    for vault in vaults {
        total_vault_equity = total_vault_equity
            .checked_add(vault.equity)
            .unwrap_or(total_vault_equity);
    }

    let total_equity = live_perp_equity
        .checked_add(live_spot_value)
        .and_then(|v| v.checked_add(total_vault_equity))
        .unwrap_or(live_perp_equity);
    let total_upnl = perp_upnl.checked_add(spot_upnl_sum).unwrap_or(perp_upnl);

    let perp_eq_f = decimal_to_f64(live_perp_equity);
    let margin_usage_pct = if perp_eq_f > 0.0 {
        ((decimal_to_f64(total_margin_used) / perp_eq_f) * 100.0).clamp(0.0, 100.0)
    } else if !perp.positions.is_empty() {
        100.0
    } else {
        0.0
    };
    let maint_ratio_pct = if perp_eq_f > 0.0 {
        ((decimal_to_f64(maint_margin_used) / perp_eq_f) * 100.0).clamp(0.0, 100.0)
    } else if !perp.positions.is_empty() {
        100.0
    } else {
        0.0
    };
    let risk_score = (maint_ratio_pct * 0.7 + margin_usage_pct * 0.3)
        .clamp(0.0, 100.0)
        .round() as u8;

    let gross_notional = long_notional
        .checked_add(short_notional)
        .unwrap_or(long_notional);
    let net_exposure = long_notional
        .checked_sub(short_notional)
        .unwrap_or(Decimal::ZERO);

    let gross_f = decimal_to_f64(gross_notional);
    let long_ratio = if gross_f > 0.0 {
        (decimal_to_f64(long_notional) / gross_f).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let effective_leverage = if perp_eq_f > 0.0 {
        (gross_f / perp_eq_f).max(0.0)
    } else {
        0.0
    };

    ExposureBreakdown {
        snap_perp_equity,
        snap_upnl,
        live_perp_equity,
        live_spot_value,
        total_vault_equity,
        total_equity,
        perp_upnl,
        spot_upnl: spot_upnl_sum,
        total_upnl,
        total_margin_used,
        maint_margin_used,
        withdrawable,
        margin_usage_pct,
        maint_ratio_pct,
        risk_score,
        long_notional,
        short_notional,
        gross_notional,
        net_exposure,
        long_ratio,
        effective_leverage,
        perp_rows,
        spot_rows,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortfolioPointF64 {
    pub timestamp_ms: i64,
    pub value: f64,
    pub decimal: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawdownPoint {
    pub timestamp_ms: i64,
    pub account_value: f64,
    pub peak: f64,
    pub drawdown_pct: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PortfolioAnalytics {
    pub account_value_points: Vec<PortfolioPointF64>,
    pub pnl_points: Vec<PortfolioPointF64>,
    pub drawdown_points: Vec<DrawdownPoint>,
    pub period_pnl: Decimal,
    pub period_roi_pct: Option<f64>,
    pub volume: Decimal,
    pub max_drawdown_pct: f64,
}

fn normalize_portfolio_points(raw: &[HyperliquidPortfolioPoint]) -> Vec<PortfolioPointF64> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<(i64, usize, Decimal)> = raw
        .iter()
        .enumerate()
        .map(|(i, p)| (p.timestamp.as_i64(), i, p.value))
        .collect();
    sorted.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<PortfolioPointF64> = Vec::with_capacity(sorted.len());
    for (ts, _, dec) in sorted {
        let val = decimal_to_f64(dec);
        if !val.is_finite() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.timestamp_ms == ts
        {
            last.value = val;
            last.decimal = dec;
        } else {
            out.push(PortfolioPointF64 {
                timestamp_ms: ts,
                value: val,
                decimal: dec,
            });
        }
    }
    out
}

pub fn compute_portfolio_analytics(
    portfolio: &HyperliquidPortfolio,
    range: PortfolioRange,
    scope: PortfolioScope,
) -> PortfolioAnalytics {
    let target_period = range.to_hl_period(scope);
    let Some(series) = portfolio.periods.iter().find(|s| s.period == target_period) else {
        return PortfolioAnalytics::default();
    };

    let account_value_points = normalize_portfolio_points(&series.account_value_history);
    let pnl_points = normalize_portfolio_points(&series.pnl_history);

    let period_pnl = if pnl_points.len() >= 2 {
        let first = pnl_points[0].decimal;
        let last = pnl_points[pnl_points.len() - 1].decimal;
        last.checked_sub(first).unwrap_or(Decimal::ZERO)
    } else {
        Decimal::ZERO
    };

    let period_roi_pct = account_value_points.first().and_then(|first| {
        if first.value > 0.0 {
            Some((decimal_to_f64(period_pnl) / first.value) * 100.0).filter(|v| v.is_finite())
        } else {
            None
        }
    });

    let mut drawdown_points = Vec::with_capacity(account_value_points.len());
    let mut peak = 0.0f64;
    let mut max_dd = 0.0f64;

    for pt in &account_value_points {
        if pt.value > peak {
            peak = pt.value;
        }
        let dd_pct = if peak > 0.0 {
            (((pt.value - peak) / peak) * 100.0).clamp(-100.0, 0.0)
        } else {
            0.0
        };
        max_dd = max_dd.max(-dd_pct);
        drawdown_points.push(DrawdownPoint {
            timestamp_ms: pt.timestamp_ms,
            account_value: pt.value,
            peak,
            drawdown_pct: dd_pct,
        });
    }

    PortfolioAnalytics {
        account_value_points,
        pnl_points,
        drawdown_points,
        period_pnl,
        period_roi_pct,
        volume: series.volume,
        max_drawdown_pct: max_dd.clamp(0.0, 100.0),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DailyPnlBar {
    pub day_start_ms: i64,
    pub realized_pnl: Decimal,
    pub fill_count: usize,
    pub volume_usd: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TraderAlphaMetrics {
    pub win_count: usize,
    pub loss_count: usize,
    pub win_rate_pct: f64,
    pub gross_profit: Decimal,
    pub gross_loss: Decimal,
    pub profit_factor: Option<f64>,
    pub avg_win: Decimal,
    pub avg_loss: Decimal,
    pub total_realized_pnl: Decimal,
    pub total_funding_pnl: Decimal,
    pub total_fees: Decimal,
    pub net_pnl: Decimal,
    pub long_pnl: Decimal,
    pub short_pnl: Decimal,
    pub total_fills: usize,
    pub daily_bars: Vec<DailyPnlBar>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FillBookSide {
    Long,
    Short,
    Neutral,
}

fn classify_fill_book_side(fill: &HyperliquidUserFill) -> FillBookSide {
    match fill.direction {
        Some(
            HyperliquidFillDirection::OpenLong
            | HyperliquidFillDirection::CloseLong
            | HyperliquidFillDirection::LiquidatedCrossLong
            | HyperliquidFillDirection::LiquidatedIsolatedLong
            | HyperliquidFillDirection::ShortToLong,
        ) => FillBookSide::Long,
        Some(
            HyperliquidFillDirection::OpenShort
            | HyperliquidFillDirection::CloseShort
            | HyperliquidFillDirection::LiquidatedCrossShort
            | HyperliquidFillDirection::LiquidatedIsolatedShort
            | HyperliquidFillDirection::LongToShort,
        ) => FillBookSide::Short,
        Some(
            HyperliquidFillDirection::Buy
            | HyperliquidFillDirection::Sell
            | HyperliquidFillDirection::SpotDustConversion
            | HyperliquidFillDirection::Settlement
            | HyperliquidFillDirection::NetChildVaults
            | HyperliquidFillDirection::PartialBorrowLiquidation
            | HyperliquidFillDirection::BackstopBorrowLiquidation
            | HyperliquidFillDirection::AutoDeleveraging,
        )
        | None => {
            if fill.start_position > Decimal::ZERO {
                FillBookSide::Long
            } else if fill.start_position < Decimal::ZERO {
                FillBookSide::Short
            } else {
                FillBookSide::Neutral
            }
        }
    }
}

pub fn compute_trader_alpha(
    fills: &[HyperliquidUserFill],
    fundings: &[HyperliquidFundingEvent],
    window_start_ms: Option<i64>,
    window_end_ms: Option<i64>,
) -> TraderAlphaMetrics {
    let mut win_count = 0usize;
    let mut loss_count = 0usize;
    let mut gross_profit = Decimal::ZERO;
    let mut gross_loss = Decimal::ZERO;
    let mut total_realized_pnl = Decimal::ZERO;
    let mut total_fees = Decimal::ZERO;
    let mut long_pnl = Decimal::ZERO;
    let mut short_pnl = Decimal::ZERO;
    let mut total_fills = 0usize;
    let mut daily_map: AHashMap<i64, DailyPnlBar> = AHashMap::new();

    for fill in fills {
        let ts = fill.timestamp.as_i64();
        if window_start_ms.is_some_and(|s| ts < s) || window_end_ms.is_some_and(|e| ts > e) {
            continue;
        }
        total_fills += 1;
        total_realized_pnl = total_realized_pnl
            .checked_add(fill.closed_pnl)
            .unwrap_or(total_realized_pnl);
        total_fees = total_fees.checked_add(fill.fee).unwrap_or(total_fees);

        if !fill.closed_pnl.is_zero() {
            if fill.closed_pnl > Decimal::ZERO {
                win_count += 1;
                gross_profit = gross_profit
                    .checked_add(fill.closed_pnl)
                    .unwrap_or(gross_profit);
            } else {
                loss_count += 1;
                gross_loss = gross_loss
                    .checked_add(fill.closed_pnl.abs())
                    .unwrap_or(gross_loss);
            }
            match classify_fill_book_side(fill) {
                FillBookSide::Long => {
                    long_pnl = long_pnl.checked_add(fill.closed_pnl).unwrap_or(long_pnl);
                }
                FillBookSide::Short => {
                    short_pnl = short_pnl.checked_add(fill.closed_pnl).unwrap_or(short_pnl);
                }
                FillBookSide::Neutral => {}
            }
        }

        let day_start_ms = ts.div_euclid(MS_PER_DAY) * MS_PER_DAY;
        let notional = fill
            .quantity
            .abs()
            .checked_mul(fill.price.abs())
            .unwrap_or(Decimal::ZERO);
        let entry = daily_map.entry(day_start_ms).or_insert(DailyPnlBar {
            day_start_ms,
            realized_pnl: Decimal::ZERO,
            fill_count: 0,
            volume_usd: Decimal::ZERO,
        });
        entry.realized_pnl = entry
            .realized_pnl
            .checked_add(fill.closed_pnl)
            .unwrap_or(entry.realized_pnl);
        entry.fill_count += 1;
        entry.volume_usd = entry
            .volume_usd
            .checked_add(notional)
            .unwrap_or(entry.volume_usd);
    }

    let mut total_funding_pnl = Decimal::ZERO;
    for funding in fundings {
        let ts = funding.timestamp.as_i64();
        if window_start_ms.is_some_and(|s| ts < s) || window_end_ms.is_some_and(|e| ts > e) {
            continue;
        }
        total_funding_pnl = total_funding_pnl
            .checked_add(funding.usdc)
            .unwrap_or(total_funding_pnl);
    }

    let closed_total = win_count + loss_count;
    let win_rate_pct = if closed_total > 0 {
        (win_count as f64 / closed_total as f64) * 100.0
    } else {
        0.0
    };
    let profit_factor = if gross_loss > Decimal::ZERO {
        let gl = decimal_to_f64(gross_loss);
        (gl > 0.0).then(|| decimal_to_f64(gross_profit) / gl)
    } else {
        None
    };
    let avg_win = if win_count > 0 {
        gross_profit
            .checked_div(Decimal::from(win_count as u64))
            .unwrap_or(Decimal::ZERO)
    } else {
        Decimal::ZERO
    };
    let avg_loss = if loss_count > 0 {
        gross_loss
            .checked_div(Decimal::from(loss_count as u64))
            .unwrap_or(Decimal::ZERO)
    } else {
        Decimal::ZERO
    };

    let net_pnl = total_realized_pnl
        .checked_add(total_funding_pnl)
        .and_then(|v| v.checked_sub(total_fees))
        .unwrap_or(Decimal::ZERO);

    let mut daily_bars: Vec<DailyPnlBar> = daily_map.into_values().collect();
    daily_bars.sort_unstable_by_key(|b| b.day_start_ms);

    TraderAlphaMetrics {
        win_count,
        loss_count,
        win_rate_pct,
        gross_profit,
        gross_loss,
        profit_factor,
        avg_win,
        avg_loss,
        total_realized_pnl,
        total_funding_pnl,
        total_fees,
        net_pnl,
        long_pnl,
        short_pnl,
        total_fills,
        daily_bars,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoinPnlAttribution {
    pub coin: SmolStr,
    pub realized_pnl: Decimal,
    pub funding_pnl: Decimal,
    pub net_pnl: Decimal,
    pub fill_count: usize,
}

pub fn compute_coin_pnl_attribution(
    fills: &[HyperliquidUserFill],
    fundings: &[HyperliquidFundingEvent],
    window_start_ms: Option<i64>,
    window_end_ms: Option<i64>,
) -> Vec<CoinPnlAttribution> {
    let mut map: AHashMap<SmolStr, CoinPnlAttribution> = AHashMap::new();

    for fill in fills {
        let ts = fill.timestamp.as_i64();
        if window_start_ms.is_some_and(|s| ts < s) || window_end_ms.is_some_and(|e| ts > e) {
            continue;
        }
        let coin = fill.listing.symbol.clone();
        let entry = map
            .entry(coin.clone())
            .or_insert_with(|| CoinPnlAttribution {
                coin,
                realized_pnl: Decimal::ZERO,
                funding_pnl: Decimal::ZERO,
                net_pnl: Decimal::ZERO,
                fill_count: 0,
            });
        entry.realized_pnl = entry
            .realized_pnl
            .checked_add(fill.closed_pnl)
            .unwrap_or(entry.realized_pnl);
        entry.fill_count += 1;
    }

    for funding in fundings {
        let ts = funding.timestamp.as_i64();
        if window_start_ms.is_some_and(|s| ts < s) || window_end_ms.is_some_and(|e| ts > e) {
            continue;
        }
        let coin = funding.listing.symbol.clone();
        let entry = map
            .entry(coin.clone())
            .or_insert_with(|| CoinPnlAttribution {
                coin,
                realized_pnl: Decimal::ZERO,
                funding_pnl: Decimal::ZERO,
                net_pnl: Decimal::ZERO,
                fill_count: 0,
            });
        entry.funding_pnl = entry
            .funding_pnl
            .checked_add(funding.usdc)
            .unwrap_or(entry.funding_pnl);
    }

    let mut out: Vec<CoinPnlAttribution> = map
        .into_values()
        .map(|mut item| {
            item.net_pnl = item
                .realized_pnl
                .checked_add(item.funding_pnl)
                .unwrap_or(item.realized_pnl);
            item
        })
        .collect();

    out.sort_unstable_by(|a, b| {
        b.net_pnl
            .abs()
            .cmp(&a.net_pnl.abs())
            .then_with(|| a.coin.cmp(&b.coin))
    });
    out
}

pub fn is_liquidation_fill(fill: &HyperliquidUserFill) -> bool {
    fill.liquidation
        || matches!(
            fill.direction,
            Some(
                HyperliquidFillDirection::LiquidatedCrossLong
                    | HyperliquidFillDirection::LiquidatedCrossShort
                    | HyperliquidFillDirection::LiquidatedIsolatedLong
                    | HyperliquidFillDirection::LiquidatedIsolatedShort
                    | HyperliquidFillDirection::PartialBorrowLiquidation
                    | HyperliquidFillDirection::BackstopBorrowLiquidation
                    | HyperliquidFillDirection::AutoDeleveraging
            )
        )
}

pub fn is_flip_fill(fill: &HyperliquidUserFill) -> bool {
    if matches!(
        fill.direction,
        Some(HyperliquidFillDirection::LongToShort | HyperliquidFillDirection::ShortToLong)
    ) {
        return true;
    }
    let delta = match fill.side {
        TradeSide::Buy => fill.quantity.abs(),
        TradeSide::Sell => -fill.quantity.abs(),
    };
    let Some(end) = fill.start_position.checked_add(delta) else {
        return false;
    };
    !fill.start_position.is_zero()
        && !end.is_zero()
        && fill.start_position.is_sign_negative() != end.is_sign_negative()
}

pub fn fill_notional_usd(fill: &HyperliquidUserFill) -> Decimal {
    fill.quantity
        .abs()
        .checked_mul(fill.price.abs())
        .unwrap_or(Decimal::ZERO)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionTimelineBucket {
    pub index: usize,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub buy_notional: Decimal,
    pub sell_notional: Decimal,
    pub total_notional: Decimal,
    pub realized_pnl: Decimal,
    pub buy_count: usize,
    pub sell_count: usize,
    pub total_count: usize,
    pub has_liquidation: bool,
    pub has_flip: bool,
    pub fill_indices: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionTimelineModel {
    pub window: TimelineWindow,
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    pub buckets: Vec<ExecutionTimelineBucket>,
}

impl Default for ExecutionTimelineModel {
    fn default() -> Self {
        Self {
            window: TimelineWindow::H24,
            window_start_ms: 0,
            window_end_ms: 0,
            buckets: Vec::new(),
        }
    }
}

pub fn build_execution_timeline(
    fills: &[HyperliquidUserFill],
    window: TimelineWindow,
    now_ms: i64,
    bucket_count: usize,
) -> ExecutionTimelineModel {
    let count = bucket_count.clamp(1, 256);
    let span_ms = window.duration_ms().max(1);
    let window_end_ms = now_ms;
    let window_start_ms = now_ms.saturating_sub(span_ms);
    let step_ms = ((span_ms + count as i64 - 1) / count as i64).max(1);

    let mut buckets: Vec<ExecutionTimelineBucket> = (0..count)
        .map(|index| {
            let start = window_start_ms.saturating_add((index as i64).saturating_mul(step_ms));
            let end = if index + 1 == count {
                window_end_ms
            } else {
                start.saturating_add(step_ms).min(window_end_ms)
            };
            ExecutionTimelineBucket {
                index,
                bucket_start_ms: start,
                bucket_end_ms: end,
                buy_notional: Decimal::ZERO,
                sell_notional: Decimal::ZERO,
                total_notional: Decimal::ZERO,
                realized_pnl: Decimal::ZERO,
                buy_count: 0,
                sell_count: 0,
                total_count: 0,
                has_liquidation: false,
                has_flip: false,
                fill_indices: Vec::new(),
            }
        })
        .collect();

    for (fill_idx, fill) in fills.iter().enumerate() {
        let ts = fill.timestamp.as_i64();
        if ts < window_start_ms || ts > window_end_ms {
            continue;
        }
        let offset = ts - window_start_ms;
        let idx = ((offset / step_ms) as usize).min(count - 1);
        let bucket = &mut buckets[idx];
        let notional = fill_notional_usd(fill);
        match fill.side {
            TradeSide::Buy => {
                bucket.buy_notional = bucket
                    .buy_notional
                    .checked_add(notional)
                    .unwrap_or(bucket.buy_notional);
                bucket.buy_count += 1;
            }
            TradeSide::Sell => {
                bucket.sell_notional = bucket
                    .sell_notional
                    .checked_add(notional)
                    .unwrap_or(bucket.sell_notional);
                bucket.sell_count += 1;
            }
        }
        bucket.total_notional = bucket
            .total_notional
            .checked_add(notional)
            .unwrap_or(bucket.total_notional);
        bucket.realized_pnl = bucket
            .realized_pnl
            .checked_add(fill.closed_pnl)
            .unwrap_or(bucket.realized_pnl);
        bucket.total_count += 1;
        bucket.has_liquidation |= is_liquidation_fill(fill);
        bucket.has_flip |= is_flip_fill(fill);
        bucket.fill_indices.push(fill_idx);
    }

    ExecutionTimelineModel {
        window,
        window_start_ms,
        window_end_ms,
        buckets,
    }
}
