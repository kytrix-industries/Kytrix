use data_core::time::UnixMillis;
use i18n::{t, translate::Translate};
use kytrix_model::{
    calendar::{DayOverrideKind, MarketSessionKind},
    domains::{MAX_INDEX_PRICE_DECIMALS, MarketIndexAssetClass},
};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};

use crate::model::{MarketIndexQuote, ResolvedSessionState};

pub fn format_price(value: f64, asset_class: MarketIndexAssetClass, price_decimals: u8) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let decimals = usize::from(price_decimals.min(MAX_INDEX_PRICE_DECIMALS));
    let threshold = 0.5 * 10_f64.powi(-(decimals as i32));
    let normalized = if value.abs() < threshold { 0.0 } else { value };
    match asset_class {
        MarketIndexAssetClass::BondYield => format_smolstr!("{normalized:.decimals$}%"),
        _ => format_smolstr!("{normalized:.decimals$}"),
    }
}

pub fn format_signed_bps(bps: f64) -> SmolStr {
    if !bps.is_finite() {
        return SmolStr::new_static("--");
    }
    if bps.abs() < 0.05 {
        return SmolStr::new_static("0.0 bps");
    }
    if bps > 0.0 {
        format_smolstr!("+{bps:.1} bps")
    } else {
        format_smolstr!("{bps:.1} bps")
    }
}

pub fn format_signed_change(
    quote: MarketIndexQuote,
    asset_class: MarketIndexAssetClass,
    price_decimals: u8,
) -> SmolStr {
    if asset_class == MarketIndexAssetClass::BondYield {
        return quote
            .bond_yield_bps()
            .map_or_else(|| SmolStr::new_static("--"), format_signed_bps);
    }
    let delta = quote.change(asset_class);
    if !delta.is_finite() {
        return SmolStr::new_static("--");
    }
    let decimals = usize::from(price_decimals.min(MAX_INDEX_PRICE_DECIMALS));
    let threshold = 0.5 * 10_f64.powi(-(decimals as i32));
    if delta.abs() < threshold {
        return format_smolstr!("{:.decimals$}", 0.0);
    }
    if delta > 0.0 {
        format_smolstr!("+{delta:.decimals$}")
    } else {
        format_smolstr!("{delta:.decimals$}")
    }
}

pub fn format_percent(percent: Option<f64>) -> SmolStr {
    match percent {
        Some(value) if value.is_finite() => {
            if value.abs() < 0.005 {
                SmolStr::new_static("0.00%")
            } else if value > 0.0 {
                format_smolstr!("+{value:.2}%")
            } else {
                format_smolstr!("{value:.2}%")
            }
        }
        _ => SmolStr::new_static("--"),
    }
}

pub fn format_open_gap(
    quote: MarketIndexQuote,
    asset_class: MarketIndexAssetClass,
    price_decimals: u8,
) -> SmolStr {
    let Some(gap) = quote.open_gap(asset_class) else {
        return SmolStr::new_static("--");
    };
    if asset_class == MarketIndexAssetClass::BondYield {
        return format_signed_bps(gap * 100.0);
    }
    let pct_str = format_percent(quote.open_gap_percent(asset_class));
    let decimals = usize::from(price_decimals.min(MAX_INDEX_PRICE_DECIMALS));
    let threshold = 0.5 * 10_f64.powi(-(decimals as i32));
    let gap_str = if gap.abs() < threshold {
        format_smolstr!("{:.decimals$}", 0.0)
    } else if gap > 0.0 {
        format_smolstr!("+{gap:.decimals$}")
    } else {
        format_smolstr!("{gap:.decimals$}")
    };
    if pct_str == "--" {
        gap_str
    } else {
        format_smolstr!("{gap_str} ({pct_str})")
    }
}

pub fn format_amplitude(quote: MarketIndexQuote, asset_class: MarketIndexAssetClass) -> SmolStr {
    let Some(amp) = quote.intraday_amplitude_pct(asset_class) else {
        return SmolStr::new_static("--");
    };
    match asset_class {
        MarketIndexAssetClass::BondYield => format_smolstr!("{amp:.1} bps"),
        _ => format_smolstr!("{amp:.2}%"),
    }
}

pub fn format_range_position(quote: MarketIndexQuote) -> SmolStr {
    match quote.range_position() {
        Some(pos) if pos.is_finite() => format_smolstr!("{:.0}%", (pos * 100.0).clamp(0.0, 100.0)),
        _ => SmolStr::new_static("--"),
    }
}

pub const fn normalized_move_saturation(asset_class: MarketIndexAssetClass) -> f64 {
    match asset_class {
        MarketIndexAssetClass::EquityIndex
        | MarketIndexAssetClass::Commodity
        | MarketIndexAssetClass::Other => 3.0,
        MarketIndexAssetClass::Forex => 1.0,
        MarketIndexAssetClass::BondYield => 15.0,
        MarketIndexAssetClass::Volatility => 10.0,
        MarketIndexAssetClass::Crypto => 6.0,
    }
}

pub fn normalized_move(quote: MarketIndexQuote, asset_class: MarketIndexAssetClass) -> f64 {
    let sat = normalized_move_saturation(asset_class);
    let raw = match asset_class {
        MarketIndexAssetClass::BondYield => quote.bond_yield_bps().unwrap_or(0.0),
        _ => quote.change_percent().unwrap_or(0.0),
    };
    if !raw.is_finite() {
        return 0.0;
    }
    (raw / sat).clamp(-1.0, 1.0)
}

pub fn format_clock_hhmmss(ts: UnixMillis, offset: UtcOffset) -> SmolStr {
    let ms = ts.as_i64();
    if ms <= 0 {
        return SmolStr::new_static("--:--:--");
    }
    let Ok(dt) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return SmolStr::new_static("--:--:--");
    };
    let local = dt.checked_to_offset(offset).unwrap_or(dt);
    format_smolstr!(
        "{:02}:{:02}:{:02}",
        local.hour(),
        local.minute(),
        local.second()
    )
}

pub fn format_countdown_hms(seconds: u64) -> SmolStr {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let secs = seconds % 60;
    if hours < 100 {
        format_smolstr!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format_smolstr!("{hours}:{minutes:02}:{secs:02}")
    }
}

pub fn session_state_key(kind: MarketSessionKind) -> &'static str {
    match kind {
        MarketSessionKind::Pre => "widget.market_indices.session_state.pre",
        MarketSessionKind::Open => "widget.market_indices.session_state.open",
        MarketSessionKind::Lunch => "widget.market_indices.session_state.lunch",
        MarketSessionKind::Post => "widget.market_indices.session_state.post",
        MarketSessionKind::Overnight => "widget.market_indices.session_state.overnight",
        MarketSessionKind::Closed => "widget.market_indices.session_state.closed",
    }
}

pub fn session_next_countdown_text(
    next_status: MarketSessionKind,
    seconds_until_next: u64,
    tr: &Translate,
) -> SmolStr {
    let time_str = format_countdown_hms(seconds_until_next);
    let key = match next_status {
        MarketSessionKind::Pre => "widget.market_indices.countdown.next_pre",
        MarketSessionKind::Open => "widget.market_indices.countdown.next_open",
        MarketSessionKind::Lunch => "widget.market_indices.countdown.next_lunch",
        MarketSessionKind::Post => "widget.market_indices.countdown.next_post",
        MarketSessionKind::Overnight => "widget.market_indices.countdown.next_overnight",
        MarketSessionKind::Closed => "widget.market_indices.countdown.next_closed",
    };
    t!(tr, key, time = time_str)
}

pub fn session_override_key(kind: DayOverrideKind) -> &'static str {
    match kind {
        DayOverrideKind::Holiday => "widget.market_indices.session_override.holiday",
        DayOverrideKind::EarlyClose => "widget.market_indices.session_override.early_close",
        DayOverrideKind::SpecialHours => "widget.market_indices.session_override.special_hours",
        DayOverrideKind::AdHocHalt => "widget.market_indices.session_override.ad_hoc_halt",
    }
}

pub fn asset_class_key(asset_class: MarketIndexAssetClass) -> &'static str {
    match asset_class {
        MarketIndexAssetClass::EquityIndex => "widget.market_indices.asset_classes.equity_index",
        MarketIndexAssetClass::Forex => "widget.market_indices.asset_classes.forex",
        MarketIndexAssetClass::BondYield => "widget.market_indices.asset_classes.bond_yield",
        MarketIndexAssetClass::Commodity => "widget.market_indices.asset_classes.commodity",
        MarketIndexAssetClass::Volatility => "widget.market_indices.asset_classes.volatility",
        MarketIndexAssetClass::Crypto => "widget.market_indices.asset_classes.crypto",
        MarketIndexAssetClass::Other => "widget.market_indices.asset_classes.other",
    }
}

pub fn format_session_badge(state: &ResolvedSessionState, tr: &Translate) -> SmolStr {
    if let Some(ov) = state.override_kind {
        return tr.text(session_override_key(ov));
    }
    tr.text(session_state_key(state.session_kind))
}

pub fn format_clipboard_summary(
    name: &str,
    code: &str,
    asset_class: MarketIndexAssetClass,
    price_decimals: u8,
    currency: Option<&str>,
    quote: Option<MarketIndexQuote>,
    session: &ResolvedSessionState,
    offset: UtcOffset,
    tr: &Translate,
) -> SmolStr {
    let session_lbl = format_session_badge(session, tr);
    let Some(q) = quote else {
        return format_smolstr!("{name} ({code}) · {session_lbl} · --");
    };
    let price = format_price(q.last_price, asset_class, price_decimals);
    let delta = format_signed_change(q, asset_class, price_decimals);
    let pct = format_percent(q.change_percent());
    let updated = format_clock_hhmmss(q.timestamp, offset);
    match currency {
        Some(ccy) => format_smolstr!(
            "{name} ({code}) · {price} {ccy} · {delta} ({pct}) · {session_lbl} · {updated}"
        ),
        None => format_smolstr!(
            "{name} ({code}) · {price} · {delta} ({pct}) · {session_lbl} · {updated}"
        ),
    }
}
