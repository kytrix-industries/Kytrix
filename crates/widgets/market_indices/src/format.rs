use kytrix_model::{
    calendar::{DayOverrideKind, MarketSessionKind},
    domains::{MAX_INDEX_PRICE_DECIMALS, MarketIndexAssetClass},
};
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::math::clamp_f64;
use widget::services::LanguageState;

use crate::clock::format_hhmmss;

fn format_grouped_fixed(abs_val: f64, decimals: usize) -> String {
    let raw = format!("{abs_val:.decimals$}");
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (raw.as_str(), None),
    };
    let mut out = String::with_capacity(raw.len() + int_part.len() / 3 + 2);
    let len = int_part.len();
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(frac) = frac_part {
        out.push('.');
        out.push_str(frac);
    }
    out
}

pub fn format_price_raw(price: f64, decimals: u8) -> SmolStr {
    if !price.is_finite() {
        return SmolStr::new_static("--");
    }
    let d = usize::from(decimals.min(MAX_INDEX_PRICE_DECIMALS));
    let rounded = if price.abs() < 0.5 * 10f64.powi(-(d as i32)) {
        0.0
    } else {
        price
    };
    let sign = if rounded < 0.0 { "-" } else { "" };
    let grouped = format_grouped_fixed(rounded.abs(), d);
    format_smolstr!("{sign}{grouped}")
}

pub fn format_price(price: f64, decimals: u8, asset_class: MarketIndexAssetClass) -> SmolStr {
    if !price.is_finite() {
        return SmolStr::new_static("--");
    }
    let base = format_price_raw(price, decimals);
    if asset_class == MarketIndexAssetClass::BondYield {
        format_smolstr!("{base}%")
    } else {
        base
    }
}

pub fn format_signed_change(
    delta: f64,
    decimals: u8,
    asset_class: MarketIndexAssetClass,
) -> SmolStr {
    if !delta.is_finite() {
        return SmolStr::new_static("--");
    }
    if asset_class == MarketIndexAssetClass::BondYield {
        let bps = delta * 100.0;
        if bps.abs() < 0.05 {
            return SmolStr::new_static("0.0 bps");
        }
        let sign = if bps > 0.0 { "+" } else { "-" };
        let val = bps.abs();
        return format_smolstr!("{sign}{val:.1} bps");
    }
    let d = usize::from(decimals.min(MAX_INDEX_PRICE_DECIMALS));
    let eps = 0.5 * 10f64.powi(-(d as i32));
    if delta.abs() < eps {
        let zero = format_grouped_fixed(0.0, d);
        return SmolStr::new(zero);
    }
    let sign = if delta > 0.0 { "+" } else { "-" };
    let grouped = format_grouped_fixed(delta.abs(), d);
    format_smolstr!("{sign}{grouped}")
}

pub fn format_change_pct(change_pct: f64) -> SmolStr {
    if !change_pct.is_finite() {
        return SmolStr::new_static("--");
    }
    if change_pct.abs() < 0.005 {
        return SmolStr::new_static("0.00%");
    }
    let sign = if change_pct > 0.0 { "+" } else { "-" };
    let val = change_pct.abs();
    format_smolstr!("{sign}{val:.2}%")
}

pub fn format_compare_value(value: f64, asset_class: MarketIndexAssetClass) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    if asset_class == MarketIndexAssetClass::BondYield {
        if value.abs() < 0.05 {
            return SmolStr::new_static("0.0 bps");
        }
        let sign = if value > 0.0 { "+" } else { "-" };
        let abs_v = value.abs();
        format_smolstr!("{sign}{abs_v:.1} bps")
    } else {
        format_change_pct(value)
    }
}

pub fn format_range_pos(range_pos: Option<f64>) -> SmolStr {
    let Some(pos) = range_pos.filter(|v| v.is_finite()) else {
        return SmolStr::new_static("--");
    };
    let pct = clamp_f64(pos * 100.0, 0.0, 100.0);
    format_smolstr!("{pct:.0}%")
}

pub fn format_countdown_duration(seconds: u64) -> SmolStr {
    if seconds < 60 {
        return format_smolstr!("{seconds}s");
    }
    if seconds < 3_600 {
        let m = seconds / 60;
        let s = seconds % 60;
        return format_smolstr!("{m}m {s:02}s");
    }
    if seconds < 86_400 {
        let h = seconds / 3_600;
        let m = (seconds % 3_600) / 60;
        let s = seconds % 60;
        return format_smolstr!("{h}h {m:02}m {s:02}s");
    }
    let d = seconds / 86_400;
    let h = (seconds % 86_400) / 3_600;
    format_smolstr!("{d}d {h}h")
}

pub const fn countdown_i18n_key(next_status: MarketSessionKind) -> &'static str {
    match next_status {
        MarketSessionKind::Pre => "widget.market_indices.countdown.next_pre",
        MarketSessionKind::Open => "widget.market_indices.countdown.next_open",
        MarketSessionKind::Lunch => "widget.market_indices.countdown.next_lunch",
        MarketSessionKind::Post => "widget.market_indices.countdown.next_post",
        MarketSessionKind::Overnight => "widget.market_indices.countdown.next_overnight",
        MarketSessionKind::Closed => "widget.market_indices.countdown.next_closed",
    }
}

pub fn format_countdown_localized(
    lang: &LanguageState,
    next_status: MarketSessionKind,
    seconds: u64,
) -> SmolStr {
    let time_str = format_countdown_duration(seconds);
    lang.translate()
        .format(countdown_i18n_key(next_status), &[("time", &time_str)])
}

pub const fn session_state_i18n_key(status: MarketSessionKind) -> &'static str {
    match status {
        MarketSessionKind::Pre => "widget.market_indices.session_state.pre",
        MarketSessionKind::Open => "widget.market_indices.session_state.open",
        MarketSessionKind::Lunch => "widget.market_indices.session_state.lunch",
        MarketSessionKind::Post => "widget.market_indices.session_state.post",
        MarketSessionKind::Overnight => "widget.market_indices.session_state.overnight",
        MarketSessionKind::Closed => "widget.market_indices.session_state.closed",
    }
}

pub fn format_session_state(lang: &LanguageState, status: MarketSessionKind) -> SmolStr {
    lang.text(session_state_i18n_key(status))
}

pub const fn override_kind_i18n_key(kind: DayOverrideKind) -> &'static str {
    match kind {
        DayOverrideKind::Holiday => "widget.market_indices.session_override.holiday",
        DayOverrideKind::EarlyClose => "widget.market_indices.session_override.early_close",
        DayOverrideKind::SpecialHours => "widget.market_indices.session_override.special_hours",
        DayOverrideKind::AdHocHalt => "widget.market_indices.session_override.ad_hoc_halt",
    }
}

pub fn format_override_kind(lang: &LanguageState, kind: DayOverrideKind) -> SmolStr {
    lang.text(override_kind_i18n_key(kind))
}

pub const fn asset_class_i18n_key(asset_class: MarketIndexAssetClass) -> &'static str {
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

pub fn format_asset_class(lang: &LanguageState, asset_class: MarketIndexAssetClass) -> SmolStr {
    lang.text(asset_class_i18n_key(asset_class))
}

pub fn format_quote_summary(
    name: &str,
    code: &str,
    last_price: Option<f64>,
    delta: Option<f64>,
    change_pct: Option<f64>,
    decimals: u8,
    asset_class: MarketIndexAssetClass,
    timestamp_ms: Option<i64>,
    offset: UtcOffset,
) -> SmolStr {
    let price_str = last_price
        .map(|p| format_price(p, decimals, asset_class))
        .unwrap_or_else(|| SmolStr::new_static("--"));
    let delta_str = delta
        .map(|d| format_signed_change(d, decimals, asset_class))
        .unwrap_or_else(|| SmolStr::new_static("--"));
    let pct_str = change_pct
        .map(format_change_pct)
        .unwrap_or_else(|| SmolStr::new_static("--"));
    let time_str = timestamp_ms
        .map(|ts| format_hhmmss(ts, offset))
        .unwrap_or_else(|| SmolStr::new_static("--:--:--"));
    format_smolstr!("{name} ({code}): {price_str} | {delta_str} ({pct_str}) @ {time_str}")
}
