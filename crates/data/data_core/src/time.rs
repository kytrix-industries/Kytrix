use std::num::NonZeroU64;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const _: () = assert!(std::mem::size_of::<UnixMillis>() == 8);
const _: () = assert!(std::mem::size_of::<Option<UnixMillis>>() == 8);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct UnixMillis(NonZeroU64);

impl Default for UnixMillis {
    fn default() -> Self {
        Self::ZERO
    }
}

impl UnixMillis {
    pub const ZERO: Self = Self(NonZeroU64::MIN);
    pub const MAX: Self = Self(NonZeroU64::MIN.saturating_add(i64::MAX as u64));

    pub fn now() -> Self {
        match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(dur) => Self::from_u128_saturating(dur.as_millis()),
            Err(_) => Self::ZERO,
        }
    }

    #[inline]
    pub const fn from_u128_saturating(ms: u128) -> Self {
        let clamped = if ms > i64::MAX as u128 {
            i64::MAX as u64
        } else {
            ms as u64
        };
        Self(NonZeroU64::MIN.saturating_add(clamped))
    }

    #[inline]
    pub const fn new(ms: i64) -> Option<Self> {
        if ms >= 0 {
            Some(Self(NonZeroU64::MIN.saturating_add(ms as u64)))
        } else {
            None
        }
    }

    #[inline]
    pub const fn from_secs(secs: i64) -> Option<Self> {
        if secs < 0 {
            return None;
        }
        match secs.checked_mul(1000) {
            Some(ms) => Self::new(ms),
            None => None,
        }
    }

    #[inline]
    pub const fn as_i64(self) -> i64 {
        (self.0.get() - 1) as i64
    }

    #[inline]
    pub const fn as_secs(self) -> i64 {
        self.as_i64() / 1000
    }

    #[inline]
    pub const fn checked_add_ms(self, delta: i64) -> Option<Self> {
        match self.as_i64().checked_add(delta) {
            Some(ms) if ms >= 0 => Self::new(ms),
            _ => None,
        }
    }

    #[inline]
    pub const fn checked_sub_ms(self, delta: i64) -> Option<Self> {
        match self.as_i64().checked_sub(delta) {
            Some(ms) if ms >= 0 => Self::new(ms),
            _ => None,
        }
    }
}

impl Serialize for UnixMillis {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.as_i64())
    }
}

impl<'de> Deserialize<'de> for UnixMillis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        Self::new(raw).ok_or_else(|| serde::de::Error::custom("timestamp must be non-negative"))
    }
}

#[inline]
pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[inline]
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[inline]
pub const fn is_valid_ymd(year: i32, month: u8, day: u8) -> bool {
    let max_day = days_in_month(year, month);
    max_day != 0 && day >= 1 && day <= max_day
}

#[inline]
pub const fn ymd_to_epoch_days_unchecked(year: i32, month: u8, day: u8) -> i64 {
    let mut y = year as i64;
    let m = month as i64;
    let d = day as i64;
    if m <= 2 {
        y -= 1;
    }
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[inline]
pub const fn ymd_to_epoch_days(year: i32, month: u8, day: u8) -> Option<i64> {
    if !is_valid_ymd(year, month, day) {
        return None;
    }
    Some(ymd_to_epoch_days_unchecked(year, month, day))
}
