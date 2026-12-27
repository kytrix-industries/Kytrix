use smol_str::{SmolStr, format_smolstr};
use time::{Month, OffsetDateTime, UtcOffset};
use ui::math::clamp_f64;
use widget::services::LanguageState;

use crate::config::OddsUnit;

pub const LOGIT_PROB_MIN: f64 = 1e-4;
pub const LOGIT_PROB_MAX: f64 = 1.0 - 1e-4;
pub const LOGIT_MIN_SPAN: f64 = 0.4;

pub fn format_odds(prob: f64, unit: OddsUnit) -> SmolStr {
    if !prob.is_finite() {
        return SmolStr::new_static("--");
    }
    let p = clamp_f64(prob, 0.0, 1.0);
    match unit {
        OddsUnit::Percent => {
            let pct = p * 100.0;
            if pct == 0.0 {
                SmolStr::new_static("0.0%")
            } else if pct == 100.0 {
                SmolStr::new_static("100%")
            } else if pct < 0.1 {
                SmolStr::new_static("<0.1%")
            } else if pct > 99.9 {
                SmolStr::new_static(">99.9%")
            } else {
                format_smolstr!("{pct:.1}%")
            }
        }
        OddsUnit::Cents => {
            let cents = p * 100.0;
            if cents == 0.0 {
                SmolStr::new_static("0.0¢")
            } else if cents == 100.0 {
                SmolStr::new_static("100¢")
            } else if cents < 0.1 {
                SmolStr::new_static("<0.1¢")
            } else if cents > 99.9 {
                SmolStr::new_static(">99.9¢")
            } else {
                format_smolstr!("{cents:.1}¢")
            }
        }
        OddsUnit::Decimal => {
            if p <= 1e-6 {
                return SmolStr::new_static("--");
            }
            let dec = 1.0 / p;
            if !dec.is_finite() {
                SmolStr::new_static("--")
            } else if dec >= 100.0 {
                format_smolstr!("{dec:.0}x")
            } else {
                format_smolstr!("{dec:.2}x")
            }
        }
        OddsUnit::American => {
            if p <= LOGIT_PROB_MIN || p >= LOGIT_PROB_MAX {
                return SmolStr::new_static("--");
            }
            if p > 0.5 {
                let raw = -(p / (1.0 - p)) * 100.0;
                let rounded = raw.round() as i64;
                format_smolstr!("{rounded}")
            } else {
                let raw = ((1.0 - p) / p) * 100.0;
                let rounded = raw.round() as i64;
                format_smolstr!("+{rounded}")
            }
        }
    }
}

pub fn format_odds_axis(prob: f64, unit: OddsUnit) -> SmolStr {
    if !prob.is_finite() {
        return SmolStr::new_static("--");
    }
    let p = clamp_f64(prob, 0.0, 1.0);
    match unit {
        OddsUnit::Percent => {
            let pct = p * 100.0;
            if (pct - pct.round()).abs() < 0.05 {
                let r = pct.round() as i64;
                format_smolstr!("{r}%")
            } else {
                format_smolstr!("{pct:.1}%")
            }
        }
        OddsUnit::Cents => {
            let cents = p * 100.0;
            if (cents - cents.round()).abs() < 0.05 {
                let r = cents.round() as i64;
                format_smolstr!("{r}¢")
            } else {
                format_smolstr!("{cents:.1}¢")
            }
        }
        OddsUnit::Decimal | OddsUnit::American => format_odds(p, unit),
    }
}

pub fn format_delta_pp(delta: f64) -> SmolStr {
    if !delta.is_finite() {
        return SmolStr::new_static("--");
    }
    let pp = delta * 100.0;
    if pp.abs() < 0.05 {
        return SmolStr::new_static("0.0pp");
    }
    let sign = if pp > 0.0 { "+" } else { "-" };
    let mag = pp.abs();
    format_smolstr!("{sign}{mag:.1}pp")
}

pub fn format_overround_pct(sum_prob: f64) -> SmolStr {
    if !(sum_prob.is_finite() && sum_prob >= 0.0) {
        return SmolStr::new_static("--");
    }
    let pct = sum_prob * 100.0;
    format_smolstr!("{pct:.1}%")
}

pub fn prob_to_logit(p: f64) -> f64 {
    let pc = clamp_f64(p, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
    (pc / (1.0 - pc)).ln()
}

pub fn logit_to_prob(l: f64) -> f64 {
    if !l.is_finite() {
        return if l.is_nan() {
            0.5
        } else if l.is_sign_positive() {
            LOGIT_PROB_MAX
        } else {
            LOGIT_PROB_MIN
        };
    }
    let raw = if l >= 0.0 {
        1.0 / (1.0 + (-l).exp())
    } else {
        let e = l.exp();
        e / (1.0 + e)
    };
    clamp_f64(raw, LOGIT_PROB_MIN, LOGIT_PROB_MAX)
}

pub fn compute_symmetric_logit_range(min_p: f64, max_p: f64, pad_frac: f64) -> (f64, f64) {
    let a = clamp_f64(min_p, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
    let b = clamp_f64(max_p, LOGIT_PROB_MIN, LOGIT_PROB_MAX);
    let (lo_p, hi_p) = if a <= b { (a, b) } else { (b, a) };
    let l_lo = prob_to_logit(lo_p);
    let l_hi = prob_to_logit(hi_p);
    let raw_span = (l_hi - l_lo).max(0.0);
    let pad_ratio = clamp_f64(pad_frac, 0.0, 2.0);
    if raw_span < LOGIT_MIN_SPAN {
        let mid = 0.5 * (l_lo + l_hi);
        let half = 0.5 * LOGIT_MIN_SPAN * (1.0 + 2.0 * pad_ratio);
        (mid - half, mid + half)
    } else {
        let pad = raw_span * pad_ratio;
        (l_lo - pad, l_hi + pad)
    }
}

pub fn format_compact_usd(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    if abs >= 1e12 {
        let v = abs / 1e12;
        format_smolstr!("{sign}${v:.2}T")
    } else if abs >= 1e9 {
        let v = abs / 1e9;
        format_smolstr!("{sign}${v:.2}B")
    } else if abs >= 1e6 {
        let v = abs / 1e6;
        format_smolstr!("{sign}${v:.2}M")
    } else if abs >= 1e3 {
        let v = abs / 1e3;
        if v >= 100.0 {
            format_smolstr!("{sign}${v:.0}K")
        } else {
            format_smolstr!("{sign}${v:.1}K")
        }
    } else if abs < 0.005 {
        SmolStr::new_static("$0")
    } else if abs < 10.0 {
        format_smolstr!("{sign}${abs:.2}")
    } else {
        format_smolstr!("{sign}${abs:.0}")
    }
}

pub fn format_compact_qty(value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static("--");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    if abs >= 1e9 {
        let v = abs / 1e9;
        format_smolstr!("{sign}{v:.2}B")
    } else if abs >= 1e6 {
        let v = abs / 1e6;
        format_smolstr!("{sign}{v:.2}M")
    } else if abs >= 1e3 {
        let v = abs / 1e3;
        if v >= 100.0 {
            format_smolstr!("{sign}{v:.0}K")
        } else {
            format_smolstr!("{sign}{v:.1}K")
        }
    } else if abs < 0.005 {
        SmolStr::new_static("0")
    } else if abs < 10.0 {
        format_smolstr!("{sign}{abs:.2}")
    } else {
        format_smolstr!("{sign}{abs:.0}")
    }
}

pub fn format_countdown(now_ms: i64, end_ms: i64) -> Option<SmolStr> {
    let rem_ms = end_ms.checked_sub(now_ms)?;
    if rem_ms <= 0 {
        return None;
    }
    let rem_s = (rem_ms / 1_000) as u64;
    Some(format_duration_secs(rem_s))
}

pub fn format_countdown_localized(now_ms: i64, end_ms: i64, lang: &LanguageState) -> SmolStr {
    match format_countdown(now_ms, end_ms) {
        Some(text) => text,
        None => lang.text("widget.prediction_market.countdown_ended"),
    }
}

pub fn format_duration_span(span_ms: i64) -> SmolStr {
    let secs = (span_ms.unsigned_abs()) / 1_000;
    format_duration_secs(secs)
}

fn format_duration_secs(secs: u64) -> SmolStr {
    if secs < 60 {
        return format_smolstr!("{secs}s");
    }
    if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        return format_smolstr!("{m}m {s:02}s");
    }
    if secs < 86_400 {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        return format_smolstr!("{h}h {m:02}m");
    }
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    if d >= 30 || h == 0 {
        format_smolstr!("{d}d")
    } else {
        format_smolstr!("{d}d {h}h")
    }
}

pub const fn month_i18n_key(month: Month) -> &'static str {
    match month {
        Month::January => "widget.prediction_market.month.january",
        Month::February => "widget.prediction_market.month.february",
        Month::March => "widget.prediction_market.month.march",
        Month::April => "widget.prediction_market.month.april",
        Month::May => "widget.prediction_market.month.may",
        Month::June => "widget.prediction_market.month.june",
        Month::July => "widget.prediction_market.month.july",
        Month::August => "widget.prediction_market.month.august",
        Month::September => "widget.prediction_market.month.september",
        Month::October => "widget.prediction_market.month.october",
        Month::November => "widget.prediction_market.month.november",
        Month::December => "widget.prediction_market.month.december",
    }
}

pub fn to_local_datetime(ts_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    let nanos = i128::from(ts_ms).checked_mul(1_000_000)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()?
        .checked_to_offset(offset)
}

pub fn format_local_clock(dt: OffsetDateTime, lang: &LanguageState) -> SmolStr {
    let h24 = dt.hour();
    let (h12, meridiem_key) = if h24 == 0 {
        (12u8, "widget.prediction_market.date.am")
    } else if h24 < 12 {
        (h24, "widget.prediction_market.date.am")
    } else if h24 == 12 {
        (12u8, "widget.prediction_market.date.pm")
    } else {
        (h24 - 12, "widget.prediction_market.date.pm")
    };
    let h24_str = format_smolstr!("{h24:02}");
    let minute = format_smolstr!("{:02}", dt.minute());
    let meridiem = lang.text(meridiem_key);
    lang.translate().format(
        "widget.prediction_market.date.clock",
        &[
            ("hour12", &h12),
            ("hour24", &h24_str),
            ("minute", &minute),
            ("meridiem", &meridiem),
        ],
    )
}

pub fn format_local_hhmm(ts_ms: i64, offset: UtcOffset) -> SmolStr {
    let Some(dt) = to_local_datetime(ts_ms, offset) else {
        return SmolStr::new_static("--:--");
    };
    let h = dt.hour();
    let m = dt.minute();
    let buf = [
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--:--"))
}

pub fn format_local_hhmmss(ts_ms: i64, offset: UtcOffset) -> SmolStr {
    let Some(dt) = to_local_datetime(ts_ms, offset) else {
        return SmolStr::new_static("--:--:--");
    };
    let h = dt.hour();
    let m = dt.minute();
    let s = dt.second();
    let buf = [
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
        b':',
        b'0' + (s / 10),
        b'0' + (s % 10),
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--:--:--"))
}

pub fn format_local_axis_tick(
    ts_ms: i64,
    span_ms: i64,
    offset: UtcOffset,
    lang: &LanguageState,
) -> SmolStr {
    let Some(dt) = to_local_datetime(ts_ms, offset) else {
        return SmolStr::new_static("--");
    };
    const HOURS_36_MS: i64 = 36 * 3_600_000;
    const DAYS_180_MS: i64 = 180 * 86_400_000;
    let abs_span = span_ms.abs();
    if abs_span <= HOURS_36_MS {
        format_local_clock(dt, lang)
    } else if abs_span <= DAYS_180_MS {
        let month = lang.text(month_i18n_key(dt.month()));
        let day = dt.day();
        lang.translate().format(
            "widget.prediction_market.date.day",
            &[("month", &month), ("day", &day)],
        )
    } else {
        let month = lang.text(month_i18n_key(dt.month()));
        let year = dt.year();
        lang.translate().format(
            "widget.prediction_market.date.month_year",
            &[("month", &month), ("year", &year)],
        )
    }
}

pub fn format_local_hover_timestamp(
    ts_ms: i64,
    offset: UtcOffset,
    lang: &LanguageState,
) -> SmolStr {
    let Some(dt) = to_local_datetime(ts_ms, offset) else {
        return SmolStr::new_static("--");
    };
    let month = lang.text(month_i18n_key(dt.month()));
    let day = dt.day();
    let time_text = format_local_clock(dt, lang);
    lang.translate().format(
        "widget.prediction_market.date.hover",
        &[("month", &month), ("day", &day), ("time", &time_text)],
    )
}

pub fn format_local_date_full(ts_ms: i64, offset: UtcOffset, lang: &LanguageState) -> SmolStr {
    let Some(dt) = to_local_datetime(ts_ms, offset) else {
        return SmolStr::new_static("--");
    };
    let month = lang.text(month_i18n_key(dt.month()));
    let day = dt.day();
    let year = dt.year();
    let time_text = format_local_clock(dt, lang);
    format_smolstr!("{month} {day}, {year} {time_text}")
}
