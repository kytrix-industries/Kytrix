use std::fmt::{self, Write as _};

use rust_decimal::RoundingStrategy;
use smol_str::SmolStr;

pub type Decimal = rust_decimal::Decimal;

pub const MAX_FORMAT_DECIMAL_PLACES: u32 = 64;

const POW10_U64: [u64; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

pub fn parse_decimal(raw: &str) -> Option<Decimal> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exp_pos) = trimmed
        .as_bytes()
        .iter()
        .position(|&b| b == b'e' || b == b'E')
    {
        return parse_scientific_exact(trimmed, exp_pos);
    }
    Decimal::from_str_exact(trimmed).ok()
}

#[cold]
#[inline(never)]
fn parse_scientific_exact(trimmed: &str, exp_pos: usize) -> Option<Decimal> {
    let (base_str, exp_tail) = trimmed.split_at(exp_pos);
    let exp_str = &exp_tail[1..];
    let (exp_neg, exp_digits) = match exp_str.as_bytes().first() {
        Some(b'-') => (true, &exp_str[1..]),
        Some(b'+') => (false, &exp_str[1..]),
        Some(_) => (false, exp_str),
        None => return None,
    };
    if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let exp_mag: i64 = exp_digits.parse().ok()?;
    let exp = if exp_neg { -exp_mag } else { exp_mag };
    let base = Decimal::from_str_exact(base_str).ok()?;
    if base.is_zero() {
        return Some(Decimal::ZERO);
    }
    let normalized = base.normalize();
    let mut mantissa = normalized.mantissa();
    let mut net_scale = i64::from(normalized.scale()) - exp;

    while net_scale > 28 && mantissa % 10 == 0 {
        mantissa /= 10;
        net_scale -= 1;
    }
    if net_scale > 28 {
        return None;
    }
    if net_scale >= 0 {
        let mut out = Decimal::try_from_i128_with_scale(mantissa, net_scale as u32).ok()?;
        out.set_sign_negative(normalized.is_sign_negative());
        return Some(out);
    }
    let shift = (-net_scale) as usize;
    if shift > 28 {
        return None;
    }
    let mut out = Decimal::try_from_i128_with_scale(mantissa, 0).ok()?;
    let mut rem = shift;
    while rem > 0 {
        let step = rem.min(18);
        out = out.checked_mul(Decimal::from(POW10_U64[step]))?;
        rem -= step;
    }
    Some(out)
}

pub fn parse_non_negative_decimal(raw: &str) -> Option<Decimal> {
    let value = parse_decimal(raw)?;
    (!value.is_sign_negative()).then_some(value)
}

pub fn parse_positive_decimal(raw: &str) -> Option<Decimal> {
    let value = parse_decimal(raw)?;
    (value > Decimal::ZERO).then_some(value)
}

pub fn decimal_floor_to_tick(value: Decimal, tick: Decimal) -> Option<Decimal> {
    if tick <= Decimal::ZERO {
        return None;
    }
    let q = value.checked_div(tick)?.floor();
    let mut snapped = match q.checked_mul(tick) {
        Some(v) => v,
        None => q.checked_sub(Decimal::ONE)?.checked_mul(tick)?,
    };
    if snapped > value {
        snapped = snapped.checked_sub(tick)?;
    } else if let Some(next) = snapped.checked_add(tick)
        && next <= value
    {
        snapped = next;
    }
    Some(snapped)
}

pub fn decimal_ceil_to_tick(value: Decimal, tick: Decimal) -> Option<Decimal> {
    if tick <= Decimal::ZERO {
        return None;
    }
    let q = value.checked_div(tick)?.ceil();
    let mut snapped = match q.checked_mul(tick) {
        Some(v) => v,
        None => {
            let prev = q.checked_sub(Decimal::ONE)?.checked_mul(tick)?;
            return (prev >= value).then_some(prev);
        }
    };
    if snapped < value {
        snapped = snapped.checked_add(tick)?;
    } else if let Some(prev) = snapped.checked_sub(tick)
        && prev >= value
    {
        snapped = prev;
    }
    Some(snapped)
}

struct StackAsciiBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackAsciiBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    fn push_byte(&mut self, byte: u8) {
        self.buf[self.len] = byte;
        self.len += 1;
    }

    fn push_zeros(&mut self, count: usize) {
        let end = self.len + count;
        self.buf[self.len..end].fill(b'0');
        self.len = end;
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> fmt::Write for StackAsciiBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len + bytes.len();
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

pub fn format_decimal_places(value: Decimal, places: u32) -> SmolStr {
    let clamped_places = places.min(MAX_FORMAT_DECIMAL_PLACES);
    let mut rounded =
        value.round_dp_with_strategy(clamped_places, RoundingStrategy::MidpointAwayFromZero);
    if rounded.is_zero() {
        rounded = Decimal::ZERO;
    }
    let current_places = rounded.scale() as usize;
    let target_places = clamped_places as usize;
    let mut buf = StackAsciiBuf::<128>::new();
    let _ = write!(&mut buf, "{rounded}");
    if current_places < target_places {
        if current_places == 0 {
            buf.push_byte(b'.');
        }
        buf.push_zeros(target_places - current_places);
    }
    let text = buf.as_str();
    if text.len() <= SmolStr::INLINE_CAP {
        SmolStr::new_inline(text)
    } else {
        SmolStr::new(text)
    }
}
