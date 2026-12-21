use i18n::t;
use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletTxKind};
use smol_str::{SmolStr, format_smolstr};
use time::{OffsetDateTime, UtcOffset};
use widget::services::LanguageState;

pub fn format_amount_display(raw: &str, amount_f64: f64) -> SmolStr {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SmolStr::new_static("0");
    }
    if amount_f64.is_finite() && amount_f64 >= 1_000_000.0 {
        return format_compact_number(amount_f64);
    }
    if let Some(dot) = trimmed.find('.') {
        let int_part = &trimmed[..dot];
        let frac_part = &trimmed[dot + 1..];
        let max_frac = if int_part.len() >= 4 {
            2
        } else if int_part != "0" {
            4
        } else {
            6
        };
        let end = frac_part
            .char_indices()
            .nth(max_frac)
            .map_or(frac_part.len(), |(i, _)| i);
        let kept = frac_part[..end].trim_end_matches('0');
        if kept.is_empty() {
            return SmolStr::new(int_part);
        }
        return format_smolstr!("{int_part}.{kept}");
    }
    SmolStr::new(trimmed)
}

pub fn format_compact_number(val: f64) -> SmolStr {
    if !val.is_finite() || val < 0.0 {
        return SmolStr::new_static("--");
    }
    if val >= 1_000_000_000.0 {
        format_smolstr!("{:.2}B", val / 1_000_000_000.0)
    } else if val >= 1_000_000.0 {
        format_smolstr!("{:.2}M", val / 1_000_000.0)
    } else if val >= 1_000.0 {
        format_smolstr!("{:.1}K", val / 1_000.0)
    } else if val >= 1.0 {
        format_smolstr!("{val:.2}")
    } else {
        format_smolstr!("{val:.4}")
    }
}

pub fn format_compact_usd(usd: f64) -> SmolStr {
    if !usd.is_finite() || usd < 0.0 {
        return SmolStr::new_static("--");
    }
    if usd >= 1_000_000_000.0 {
        format_smolstr!("${:.2}B", usd / 1_000_000_000.0)
    } else if usd >= 1_000_000.0 {
        format_smolstr!("${:.2}M", usd / 1_000_000.0)
    } else if usd >= 1_000.0 {
        format_smolstr!("${:.1}K", usd / 1_000.0)
    } else if usd >= 10.0 {
        format_smolstr!("${usd:.0}")
    } else {
        format_smolstr!("${usd:.2}")
    }
}

pub fn format_signed_compact_usd(usd: f64) -> SmolStr {
    if !usd.is_finite() {
        return SmolStr::new_static("--");
    }
    if usd.abs() < 0.005 {
        return SmolStr::new_static("$0");
    }
    if usd > 0.0 {
        let abs_s = format_compact_usd(usd);
        format_smolstr!("+{abs_s}")
    } else {
        let abs_s = format_compact_usd(-usd);
        format_smolstr!("-{abs_s}")
    }
}

pub fn format_exact_usd(usd: f64) -> SmolStr {
    if !usd.is_finite() || usd < 0.0 {
        return SmolStr::new_static("--");
    }
    let rounded = (usd * 100.0).round() / 100.0;
    let whole = rounded.trunc() as u64;
    let cents = ((rounded.fract() * 100.0).round() as u64).min(99);
    let mut digits = [0u8; 24];
    let mut rem = whole;
    let len = if rem == 0 {
        digits[0] = b'0';
        1
    } else {
        let mut rev = [0u8; 24];
        let mut rlen = 0usize;
        while rem > 0 {
            rev[rlen] = b'0' + (rem % 10) as u8;
            rem /= 10;
            rlen += 1;
        }
        for (dst, src) in digits.iter_mut().zip(rev[..rlen].iter().rev()) {
            *dst = *src;
        }
        rlen
    };
    let mut out = String::with_capacity(len + len / 3 + 5);
    out.push('$');
    for (i, &ch) in digits.iter().enumerate().take(len) {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch as char);
    }
    out.push('.');
    out.push((b'0' + (cents / 10) as u8) as char);
    out.push((b'0' + (cents % 10) as u8) as char);
    SmolStr::new(out)
}

pub fn compute_implied_unit_price(usd_value: f64, amount_f64: f64) -> Option<f64> {
    if !(usd_value.is_finite() && usd_value >= 0.0 && amount_f64.is_finite() && amount_f64 > 0.0) {
        return None;
    }
    let unit = usd_value / amount_f64;
    unit.is_finite().then_some(unit)
}

pub fn format_implied_unit_price(usd_value: f64, amount_f64: f64) -> Option<SmolStr> {
    let unit = compute_implied_unit_price(usd_value, amount_f64)?;
    if unit >= 1_000.0 {
        Some(format_exact_usd(unit))
    } else if unit >= 0.01 {
        Some(format_smolstr!("${unit:.4}"))
    } else if unit > 0.0 {
        Some(format_smolstr!("${unit:.6}"))
    } else {
        Some(SmolStr::new_static("$0.00"))
    }
}

pub fn format_time_hms(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--:--:--"),
            |dt| format_smolstr!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second()),
        )
}

pub fn format_time_full(timestamp_ms: i64, zone: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp_ms) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(zone))
        .map_or_else(
            || SmolStr::new_static("--"),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            },
        )
}

pub fn strip_paragraph_markup(raw: &str) -> SmolStr {
    let trimmed = raw.trim();
    let without_open = trimmed
        .strip_prefix("<p align=\"center\">")
        .or_else(|| trimmed.strip_prefix("<p>"))
        .unwrap_or(trimmed);
    let without_close = without_open.strip_suffix("</p>").unwrap_or(without_open);
    SmolStr::new(without_close.trim())
}

pub fn format_transfer_a11y(
    lang: &LanguageState,
    amount: &str,
    symbol: &str,
    time: &str,
) -> SmolStr {
    t!(
        lang.translate(),
        "widget.crypto_wallets.transfer_a11y",
        amount = amount,
        symbol = symbol,
        time = time
    )
}

pub const fn asset_kind_label_key(kind: WalletAssetKind) -> &'static str {
    match kind {
        WalletAssetKind::Native => "widget.crypto_wallets.asset_native",
        WalletAssetKind::Erc20 => "widget.crypto_wallets.asset_erc20",
        WalletAssetKind::Spl => "widget.crypto_wallets.asset_spl",
        WalletAssetKind::Internal => "widget.crypto_wallets.asset_internal",
        WalletAssetKind::Unknown => "widget.crypto_wallets.asset_unknown",
    }
}

pub const fn tx_kind_label_key(kind: WalletTxKind) -> &'static str {
    match kind {
        WalletTxKind::Transfer => "widget.crypto_wallets.tx_transfer",
        WalletTxKind::Swap => "widget.crypto_wallets.tx_swap",
        WalletTxKind::Mint => "widget.crypto_wallets.tx_mint",
        WalletTxKind::Burn => "widget.crypto_wallets.tx_burn",
        WalletTxKind::Contract => "widget.crypto_wallets.tx_contract",
        WalletTxKind::Unknown => "widget.crypto_wallets.tx_unknown",
    }
}

pub const fn chain_label_key(chain: WalletChain) -> &'static str {
    match chain {
        WalletChain::Ethereum => "widget.crypto_wallets.chain_eth",
        WalletChain::Solana => "widget.crypto_wallets.chain_sol",
    }
}
