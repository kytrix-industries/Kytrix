use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use i18n::translate::Translate;
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};

pub const PRIVACY_MASK: &str = "••••";
pub const DASH_PLACEHOLDER: &str = "—";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PrivacyMask {
    pub enabled: bool,
}

impl PrivacyMask {
    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    pub fn usd(self, value: f64) -> SmolStr {
        format_usd(value, self.enabled)
    }

    pub fn signed_usd(self, value: f64) -> SmolStr {
        format_signed_usd(value, self.enabled)
    }

    pub fn compact_usd(self, value: f64) -> SmolStr {
        format_compact_usd(value, self.enabled)
    }

    pub fn signed_compact_usd(self, value: f64) -> SmolStr {
        format_signed_compact_usd(value, self.enabled)
    }

    pub fn qty(self, value: f64, qty_step: Option<Decimal>) -> SmolStr {
        if self.enabled {
            SmolStr::new_static(PRIVACY_MASK)
        } else {
            format_qty_with_step(value, qty_step)
        }
    }

    pub fn pct(self, value: f64) -> SmolStr {
        format_pct(value)
    }

    pub fn signed_pct(self, value: f64) -> SmolStr {
        format_signed_pct(value)
    }

    pub fn leverage(self, value: f64) -> SmolStr {
        format_leverage(value)
    }
}

fn decimal_places_from_step(step: Decimal) -> Option<usize> {
    if step <= Decimal::ZERO {
        return None;
    }
    Some((step.normalize().scale() as usize).min(10))
}

fn adaptive_price_decimals(abs_val: f64) -> usize {
    if abs_val == 0.0 || abs_val >= 1_000.0 {
        2
    } else if abs_val >= 1.0 {
        4
    } else if abs_val >= 0.01 {
        5
    } else if abs_val >= 0.0001 {
        6
    } else {
        8
    }
}

fn adaptive_qty_decimals(abs_val: f64) -> usize {
    if abs_val == 0.0 {
        2
    } else if abs_val >= 10_000.0 {
        0
    } else if abs_val >= 100.0 {
        2
    } else if abs_val >= 1.0 {
        4
    } else if abs_val >= 0.001 {
        6
    } else {
        8
    }
}

fn trim_trailing_zeros_str(raw: &str, min_decimals: usize) -> SmolStr {
    let Some(dot) = raw.find('.') else {
        return SmolStr::new(raw);
    };
    let frac = &raw[dot + 1..];
    let mut keep = frac.len();
    while keep > min_decimals && frac.as_bytes()[keep - 1] == b'0' {
        keep -= 1;
    }
    if keep == 0 {
        SmolStr::new(&raw[..dot])
    } else {
        SmolStr::new(&raw[..dot + 1 + keep])
    }
}

struct StackFmtBuf {
    buf: [u8; 64],
    len: usize,
}

impl StackFmtBuf {
    const fn new() -> Self {
        Self {
            buf: [0; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for StackFmtBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.len);
        if bytes.len() > avail {
            return Err(std::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

fn format_fixed_trimmed(val: f64, dp: usize, min_decimals: usize) -> SmolStr {
    use std::fmt::Write as _;
    let mut stack = StackFmtBuf::new();
    if write!(stack, "{val:.dp$}").is_ok() {
        trim_trailing_zeros_str(stack.as_str(), min_decimals)
    } else {
        let raw = format!("{val:.dp$}");
        trim_trailing_zeros_str(&raw, min_decimals)
    }
}

pub fn format_price_with_tick(price: f64, price_tick: Option<Decimal>) -> SmolStr {
    if !price.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let abs = price.abs();
    if let Some(tick) = price_tick
        && let Some(places) = decimal_places_from_step(tick)
    {
        if abs > 0.0 && abs < 10f64.powi(-(places as i32)) {
            let dp = adaptive_price_decimals(abs);
            return format_fixed_trimmed(price, dp, 2);
        }
        return format_smolstr!("{price:.places$}");
    }
    let dp = adaptive_price_decimals(abs);
    let min_dp = if abs >= 1.0 || abs == 0.0 { 2 } else { 0 };
    format_fixed_trimmed(price, dp, min_dp)
}

pub fn format_qty_with_step(qty: f64, qty_step: Option<Decimal>) -> SmolStr {
    if !qty.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let abs = qty.abs();
    if let Some(step) = qty_step
        && let Some(places) = decimal_places_from_step(step)
    {
        if abs > 0.0 && abs < 10f64.powi(-(places as i32)) {
            let dp = adaptive_qty_decimals(abs);
            return format_fixed_trimmed(qty, dp, 0);
        }
        return format_smolstr!("{qty:.places$}");
    }
    let dp = adaptive_qty_decimals(abs);
    format_fixed_trimmed(qty, dp, 0)
}

fn format_with_commas(abs_val: f64, decimals: usize) -> String {
    let raw = format!("{abs_val:.decimals$}");
    let (int_part, frac_part) = match raw.find('.') {
        Some(idx) => (&raw[..idx], Some(&raw[idx..])),
        None => (raw.as_str(), None),
    };
    let len = int_part.len();
    let mut out = String::with_capacity(raw.len() + len / 3);
    for (idx, ch) in int_part.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(frac) = frac_part {
        out.push_str(frac);
    }
    out
}

pub fn format_usd(value: f64, privacy: bool) -> SmolStr {
    if privacy {
        return SmolStr::new_static(PRIVACY_MASK);
    }
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 0.005 { 0.0 } else { value };
    let sign = if clean < 0.0 { "-" } else { "" };
    let body = format_with_commas(clean.abs(), 2);
    format_smolstr!("{sign}${body}")
}

pub fn format_signed_usd(value: f64, privacy: bool) -> SmolStr {
    if privacy {
        return SmolStr::new_static(PRIVACY_MASK);
    }
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 0.005 { 0.0 } else { value };
    let sign = if clean > 0.0 {
        "+"
    } else if clean < 0.0 {
        "-"
    } else {
        ""
    };
    let body = format_with_commas(clean.abs(), 2);
    format_smolstr!("{sign}${body}")
}

fn compact_parts(abs_val: f64) -> (f64, &'static str, usize) {
    if abs_val >= 1_000_000_000.0 {
        (abs_val / 1_000_000_000.0, "B", 2)
    } else if abs_val >= 1_000_000.0 {
        (abs_val / 1_000_000.0, "M", 2)
    } else if abs_val >= 10_000.0 {
        (abs_val / 1_000.0, "K", 1)
    } else if abs_val >= 1_000.0 {
        (abs_val / 1_000.0, "K", 2)
    } else if abs_val >= 1.0 || abs_val == 0.0 {
        (abs_val, "", 2)
    } else if abs_val >= 0.01 {
        (abs_val, "", 3)
    } else {
        (abs_val, "", 4)
    }
}

pub fn format_compact_usd(value: f64, privacy: bool) -> SmolStr {
    if privacy {
        return SmolStr::new_static(PRIVACY_MASK);
    }
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 1e-6 { 0.0 } else { value };
    let sign = if clean < 0.0 { "-" } else { "" };
    let (scaled, suffix, dp) = compact_parts(clean.abs());
    format_smolstr!("{sign}${scaled:.dp$}{suffix}")
}

pub fn format_signed_compact_usd(value: f64, privacy: bool) -> SmolStr {
    if privacy {
        return SmolStr::new_static(PRIVACY_MASK);
    }
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 1e-6 { 0.0 } else { value };
    let sign = if clean > 0.0 {
        "+"
    } else if clean < 0.0 {
        "-"
    } else {
        ""
    };
    let (scaled, suffix, dp) = compact_parts(clean.abs());
    format_smolstr!("{sign}${scaled:.dp$}{suffix}")
}

pub fn format_pct(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 0.005 { 0.0 } else { value };
    format_smolstr!("{clean:.2}%")
}

pub fn format_signed_pct(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let clean = if value.abs() < 0.005 { 0.0 } else { value };
    let sign = if clean > 0.0 {
        "+"
    } else if clean < 0.0 {
        "-"
    } else {
        ""
    };
    format_smolstr!("{sign}{:.2}%", clean.abs())
}

pub fn format_bps_rate(hourly_rate: f64) -> SmolStr {
    if !hourly_rate.is_finite() {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    let pct = hourly_rate * 100.0;
    let sign = if pct > 0.0 {
        "+"
    } else if pct < 0.0 {
        "-"
    } else {
        ""
    };
    format_smolstr!("{sign}{:.4}%", pct.abs())
}

pub fn format_leverage(value: f64) -> SmolStr {
    if !(value.is_finite() && value >= 0.0) {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    }
    format_smolstr!("{value:.2}x")
}

pub fn format_profit_factor(pf: Option<f64>, has_wins: bool) -> SmolStr {
    match pf {
        Some(v) if v.is_finite() && v >= 0.0 => format_smolstr!("{v:.2}"),
        _ if has_wins => SmolStr::new_static("∞"),
        _ => SmolStr::new_static(DASH_PLACEHOLDER),
    }
}

pub fn format_short_address(address: EvmAddress) -> SmolStr {
    let buf = address.encode_hex_buf();
    let hex = std::str::from_utf8(&buf).unwrap_or("");
    if hex.len() >= 10 {
        format_smolstr!("{}…{}", &hex[..6], &hex[hex.len() - 4..])
    } else {
        SmolStr::new(hex)
    }
}

pub fn format_short_tx(hash: EvmTxHash) -> SmolStr {
    let buf = hash.encode_hex_buf();
    let hex = std::str::from_utf8(&buf).unwrap_or("");
    if hex.len() >= 12 {
        format_smolstr!("{}…{}", &hex[..8], &hex[hex.len() - 4..])
    } else {
        SmolStr::new(hex)
    }
}

pub fn format_cross_day_timestamp(ts: UnixMillis, offset: UtcOffset) -> SmolStr {
    let secs = ts.as_secs();
    let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) else {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    };
    let local = dt.to_offset(offset);
    format_smolstr!(
        "{:02}-{:02} {:02}:{:02}",
        local.month() as u8,
        local.day(),
        local.hour(),
        local.minute()
    )
}

pub fn format_date_short(ts_ms: i64, offset: UtcOffset) -> SmolStr {
    let secs = ts_ms.div_euclid(1_000);
    let Ok(dt) = OffsetDateTime::from_unix_timestamp(secs) else {
        return SmolStr::new_static(DASH_PLACEHOLDER);
    };
    let local = dt.to_offset(offset);
    format_smolstr!("{:02}-{:02}", local.month() as u8, local.day())
}

pub fn format_relative_age(now_ms: i64, updated_ms: i64, translate: &Translate) -> SmolStr {
    let elapsed_s = now_ms.saturating_sub(updated_ms).max(0) / 1_000;
    if elapsed_s < 5 {
        translate.text("widget.hyperliquid_wallet.stream.age_just_now")
    } else if elapsed_s < 60 {
        translate.format(
            "widget.hyperliquid_wallet.stream.age_seconds",
            &[("value", &elapsed_s)],
        )
    } else if elapsed_s < 3_600 {
        let mins = elapsed_s / 60;
        translate.format(
            "widget.hyperliquid_wallet.stream.age_minutes",
            &[("value", &mins)],
        )
    } else if elapsed_s < 86_400 {
        let hours = elapsed_s / 3_600;
        translate.format(
            "widget.hyperliquid_wallet.stream.age_hours",
            &[("value", &hours)],
        )
    } else {
        let days = elapsed_s / 86_400;
        translate.format(
            "widget.hyperliquid_wallet.stream.age_days",
            &[("value", &days)],
        )
    }
}

pub fn format_lock_remaining(
    now_ms: i64,
    locked_until: Option<UnixMillis>,
    translate: &Translate,
) -> SmolStr {
    let Some(until) = locked_until else {
        return translate.text("widget.hyperliquid_wallet.positions.unlocked");
    };
    let rem_ms = until.as_i64().saturating_sub(now_ms);
    if rem_ms <= 0 {
        return translate.text("widget.hyperliquid_wallet.positions.unlocked");
    }
    let total_mins = (rem_ms + 59_999) / 60_000;
    let days = total_mins / 1_440;
    let hours = (total_mins % 1_440) / 60;
    let minutes = total_mins % 60;
    if days > 0 {
        translate.format(
            "widget.hyperliquid_wallet.positions.lock_days",
            &[("days", &days), ("hours", &hours)],
        )
    } else if hours > 0 {
        translate.format(
            "widget.hyperliquid_wallet.positions.lock_hours",
            &[("hours", &hours), ("minutes", &minutes)],
        )
    } else {
        translate.format(
            "widget.hyperliquid_wallet.positions.lock_minutes",
            &[("minutes", &minutes)],
        )
    }
}

pub fn escape_csv_field(field: &str, out: &mut String) {
    let needs_quotes = field
        .bytes()
        .any(|b| matches!(b, b',' | b'"' | b'\r' | b'\n'));
    if !needs_quotes {
        out.push_str(field);
        return;
    }
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

pub fn export_csv<S: AsRef<str>>(headers: &[&str], rows: &[Vec<S>]) -> String {
    let est_bytes = headers.len() * 12 + rows.len() * headers.len().max(1) * 16;
    let mut out = String::with_capacity(est_bytes);
    for (idx, h) in headers.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        escape_csv_field(h, &mut out);
    }
    out.push_str("\r\n");
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            escape_csv_field(cell.as_ref(), &mut out);
        }
        out.push_str("\r\n");
    }
    out
}

pub fn explorer_address_url(address: EvmAddress) -> SmolStr {
    let hex = address.to_hex();
    format_smolstr!("https://app.hyperliquid.xyz/explorer/address/{hex}")
}

pub fn explorer_tx_url(hash: EvmTxHash) -> SmolStr {
    let hex = hash.to_hex();
    format_smolstr!("https://app.hyperliquid.xyz/explorer/tx/{hex}")
}
