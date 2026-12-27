use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use ahash::AHashSet;
use arc_swap::ArcSwap;
use data_core::{decimal::Decimal, time::UnixMillis};
use jiff::{Span, Timestamp, Zoned, civil::Date, tz::TimeZone};
use longbridge_proto::quote::{AdjustType, Period};
use market_model::{
    error::MarketError,
    market::{Adjustment, Candle, TimeFrame},
};
use smol_str::SmolStr;

const OVERNIGHT_END_MIN: u16 = 4 * 60;
const PRE_END_MIN: u16 = 9 * 60 + 30;
const REGULAR_END_NORMAL_MIN: u16 = 16 * 60;
const REGULAR_END_HALF_MIN: u16 = 13 * 60;
const POST_END_NORMAL_MIN: u16 = 20 * 60;
const POST_END_HALF_MIN: u16 = 17 * 60;
const OVERNIGHT_START_MIN: u16 = 20 * 60;

static NY_TIMEZONE: OnceLock<TimeZone> = OnceLock::new();
static NEXT_CALENDAR_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsSession {
    Pre,
    Regular,
    Post,
    Overnight,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TradeEffect {
    PriceAndVolume,
    VolumeOnly,
    Ignore,
}

#[derive(Clone)]
pub struct MarketCalendar {
    generation: u64,
    half_trade_days: AHashSet<Date>,
}

impl Default for MarketCalendar {
    fn default() -> Self {
        Self {
            generation: NEXT_CALENDAR_GENERATION.fetch_add(1, Ordering::Relaxed),
            half_trade_days: AHashSet::new(),
        }
    }
}

impl MarketCalendar {
    pub fn from_yyyymmdd(half_days: &[String]) -> Self {
        let mut set = AHashSet::with_capacity(half_days.len());
        for raw in half_days {
            if let Some(date) = parse_yyyymmdd(raw) {
                set.insert(date);
            }
        }
        Self {
            generation: NEXT_CALENDAR_GENERATION.fetch_add(1, Ordering::Relaxed),
            half_trade_days: set,
        }
    }

    pub fn is_half_day(&self, date: Date) -> bool {
        self.half_trade_days.contains(&date)
    }

    pub fn session_at(&self, ts_secs: i64) -> Option<UsSession> {
        let zoned = Timestamp::from_second(ts_secs)
            .ok()?
            .to_zoned(ny_timezone().clone());
        self.session_at_zoned(&zoned)
    }

    fn session_at_zoned(&self, zoned: &Zoned) -> Option<UsSession> {
        let mins = u16::try_from(zoned.hour()).expect("hour non-negative") * 60
            + u16::try_from(zoned.minute()).expect("minute non-negative");
        if mins < OVERNIGHT_END_MIN {
            return Some(UsSession::Overnight);
        }
        if mins < PRE_END_MIN {
            return Some(UsSession::Pre);
        }
        if self.is_half_day(zoned.date()) {
            if mins < REGULAR_END_HALF_MIN {
                Some(UsSession::Regular)
            } else if mins < POST_END_HALF_MIN {
                Some(UsSession::Post)
            } else if mins >= OVERNIGHT_START_MIN {
                Some(UsSession::Overnight)
            } else {
                None
            }
        } else if mins < REGULAR_END_NORMAL_MIN {
            Some(UsSession::Regular)
        } else if mins < POST_END_NORMAL_MIN {
            Some(UsSession::Post)
        } else {
            Some(UsSession::Overnight)
        }
    }
}

pub(crate) fn ny_timezone() -> &'static TimeZone {
    NY_TIMEZONE.get_or_init(|| {
        TimeZone::get("America/New_York").expect("America/New_York timezone is bundled")
    })
}

pub(crate) fn parse_yyyymmdd(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    let b = trimmed.as_bytes();
    if b.len() != 8 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year = i16::from(b[0] - b'0') * 1000
        + i16::from(b[1] - b'0') * 100
        + i16::from(b[2] - b'0') * 10
        + i16::from(b[3] - b'0');
    let month = ((b[4] - b'0') * 10 + (b[5] - b'0')) as i8;
    let day = ((b[6] - b'0') * 10 + (b[7] - b'0')) as i8;
    Date::new(year, month, day).ok()
}

pub(crate) fn format_yyyymmdd(date: Date) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

pub(crate) fn supported_us_timeframes() -> Vec<TimeFrame> {
    vec![
        TimeFrame::Minute1,
        TimeFrame::Minute2,
        TimeFrame::Minute3,
        TimeFrame::Minute5,
        TimeFrame::Minute10,
        TimeFrame::Minute15,
        TimeFrame::Minute20,
        TimeFrame::Minute30,
        TimeFrame::Minute45,
        TimeFrame::Hour1,
        TimeFrame::Hour2,
        TimeFrame::Hour3,
        TimeFrame::Hour4,
        TimeFrame::Day1,
        TimeFrame::Week1,
        TimeFrame::Month1,
        TimeFrame::Quarter1,
        TimeFrame::Year1,
    ]
}

pub(crate) fn timeframe_to_period(tf: TimeFrame) -> Result<Period, MarketError> {
    match tf {
        TimeFrame::Minute1 => Ok(Period::OneMinute),
        TimeFrame::Minute2 => Ok(Period::TwoMinute),
        TimeFrame::Minute3 => Ok(Period::ThreeMinute),
        TimeFrame::Minute5 => Ok(Period::FiveMinute),
        TimeFrame::Minute10 => Ok(Period::TenMinute),
        TimeFrame::Minute15 => Ok(Period::FifteenMinute),
        TimeFrame::Minute20 => Ok(Period::TwentyMinute),
        TimeFrame::Minute30 => Ok(Period::ThirtyMinute),
        TimeFrame::Minute45 => Ok(Period::FortyFiveMinute),
        TimeFrame::Hour1 => Ok(Period::SixtyMinute),
        TimeFrame::Hour2 => Ok(Period::TwoHour),
        TimeFrame::Hour3 => Ok(Period::ThreeHour),
        TimeFrame::Hour4 => Ok(Period::FourHour),
        TimeFrame::Day1 => Ok(Period::Day),
        TimeFrame::Week1 => Ok(Period::Week),
        TimeFrame::Month1 => Ok(Period::Month),
        TimeFrame::Quarter1 => Ok(Period::Quarter),
        TimeFrame::Year1 => Ok(Period::Year),
        _ => Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("unsupported longbridge timeframe"),
        }),
    }
}

pub(crate) const fn adjustment_to_proto(adjustment: Adjustment) -> AdjustType {
    match adjustment {
        Adjustment::None => AdjustType::NoAdjust,
        Adjustment::Forward => AdjustType::ForwardAdjust,
    }
}

pub(crate) const fn intraday_period_minutes(tf: TimeFrame) -> Option<u16> {
    match tf {
        TimeFrame::Minute1 => Some(1),
        TimeFrame::Minute2 => Some(2),
        TimeFrame::Minute3 => Some(3),
        TimeFrame::Minute5 => Some(5),
        TimeFrame::Minute10 => Some(10),
        TimeFrame::Minute15 => Some(15),
        TimeFrame::Minute20 => Some(20),
        TimeFrame::Minute30 => Some(30),
        TimeFrame::Minute45 => Some(45),
        TimeFrame::Hour1 => Some(60),
        TimeFrame::Hour2 => Some(120),
        TimeFrame::Hour3 => Some(180),
        TimeFrame::Hour4 => Some(240),
        _ => None,
    }
}

pub(crate) fn format_ny_offset_query(
    ts: UnixMillis,
    tf: TimeFrame,
    round_up_minute: bool,
) -> Result<(String, String), MarketError> {
    let is_intraday = intraday_period_minutes(tf).is_some();
    let mut ts_secs = ts.as_secs();
    if round_up_minute && is_intraday && ts.as_i64().rem_euclid(60_000) != 0 {
        let rem = ts_secs.rem_euclid(60);
        let add = 60 - rem;
        ts_secs = ts_secs
            .checked_add(add)
            .ok_or(MarketError::InvalidRequest {
                reason: SmolStr::new_static("timestamp out of range"),
            })?;
    }
    let zoned = Timestamp::from_second(ts_secs)
        .map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("timestamp out of range"),
        })?
        .to_zoned(ny_timezone().clone());
    let date = format_yyyymmdd(zoned.date());
    let minute = if is_intraday {
        format!("{:02}{:02}", zoned.hour(), zoned.minute())
    } else {
        String::new()
    };
    Ok((date, minute))
}

pub fn classify_us_trade_type(trade_type: &str, session: UsSession) -> TradeEffect {
    match trade_type {
        "" | "A" | "B" | "D" | "E" | "F" | "K" | "S" | "X" | "1" => TradeEffect::PriceAndVolume,
        "C" | "G" | "H" | "V" | "W" => TradeEffect::VolumeOnly,
        "I" => match session {
            UsSession::Pre | UsSession::Post => TradeEffect::PriceAndVolume,
            UsSession::Regular | UsSession::Overnight => TradeEffect::VolumeOnly,
        },
        _ => TradeEffect::Ignore,
    }
}

#[derive(Clone, Copy)]
struct BucketWindow {
    session: UsSession,
    bucket_open_ms: UnixMillis,
    valid_start_secs: i64,
    valid_end_secs: i64,
}

fn resolve_bucket_window(
    ts_secs: i64,
    timeframe: TimeFrame,
    calendar: &MarketCalendar,
) -> Option<BucketWindow> {
    if ts_secs < 0 {
        return None;
    }
    let tz = ny_timezone();
    let zoned = Timestamp::from_second(ts_secs).ok()?.to_zoned(tz.clone());
    let session = calendar.session_at_zoned(&zoned)?;
    let date = zoned.date();
    let mins = u16::try_from(zoned.hour()).expect("hour non-negative") * 60
        + u16::try_from(zoned.minute()).expect("minute non-negative");
    let half = calendar.is_half_day(date);

    let (anchor_date, anchor_hour, anchor_min, end_date, end_hour, end_min) = match session {
        UsSession::Pre => (date, 4i8, 0i8, date, 9i8, 30i8),
        UsSession::Regular => {
            if half {
                (date, 9i8, 30i8, date, 13i8, 0i8)
            } else {
                (date, 9i8, 30i8, date, 16i8, 0i8)
            }
        }
        UsSession::Post => {
            if half {
                (date, 13i8, 0i8, date, 17i8, 0i8)
            } else {
                (date, 16i8, 0i8, date, 20i8, 0i8)
            }
        }
        UsSession::Overnight => {
            if mins >= OVERNIGHT_START_MIN {
                let next_day = date.tomorrow().ok()?;
                (date, 20i8, 0i8, next_day, 4i8, 0i8)
            } else {
                let prev_day = date.yesterday().ok()?;
                (prev_day, 20i8, 0i8, date, 4i8, 0i8)
            }
        }
    };

    let anchor_secs = anchor_date
        .at(anchor_hour, anchor_min, 0, 0)
        .to_zoned(tz.clone())
        .ok()?
        .timestamp()
        .as_second();
    let session_end_secs = end_date
        .at(end_hour, end_min, 0, 0)
        .to_zoned(tz.clone())
        .ok()?
        .timestamp()
        .as_second();

    if let Some(period_mins) = intraday_period_minutes(timeframe) {
        let elapsed_secs = ts_secs.saturating_sub(anchor_secs);
        let period_secs = i64::from(period_mins) * 60;
        let bucket_start_secs = anchor_secs + (elapsed_secs / period_secs) * period_secs;
        let bucket_end_secs = bucket_start_secs
            .saturating_add(period_secs)
            .min(session_end_secs);
        let bucket_open_ms = UnixMillis::from_secs(bucket_start_secs)?;
        return Some(BucketWindow {
            session,
            bucket_open_ms,
            valid_start_secs: bucket_start_secs,
            valid_end_secs: bucket_end_secs,
        });
    }

    let bucket_date = match timeframe {
        TimeFrame::Day1 => date,
        TimeFrame::Week1 => {
            let offset = i64::from(date.weekday().to_monday_zero_offset());
            date.checked_sub(Span::new().days(offset)).ok()?
        }
        TimeFrame::Month1 => date.first_of_month(),
        TimeFrame::Quarter1 => {
            let q_month = ((date.month() - 1) / 3) * 3 + 1;
            Date::new(date.year(), q_month, 1).ok()?
        }
        TimeFrame::Year1 => Date::new(date.year(), 1, 1).ok()?,
        _ => return None,
    };

    let bucket_secs = bucket_date
        .at(0, 0, 0, 0)
        .to_zoned(tz.clone())
        .ok()?
        .timestamp()
        .as_second();
    let day_start_secs = date
        .at(0, 0, 0, 0)
        .to_zoned(tz.clone())
        .ok()?
        .timestamp()
        .as_second();
    let next_day_start_secs = date
        .tomorrow()
        .ok()?
        .at(0, 0, 0, 0)
        .to_zoned(tz.clone())
        .ok()?
        .timestamp()
        .as_second();
    let bucket_open_ms = UnixMillis::from_secs(bucket_secs)?;

    Some(BucketWindow {
        session,
        bucket_open_ms,
        valid_start_secs: anchor_secs.max(day_start_secs),
        valid_end_secs: session_end_secs.min(next_day_start_secs),
    })
}

pub fn bucket_open_time_ms(
    ts_secs: i64,
    timeframe: TimeFrame,
    calendar: &MarketCalendar,
) -> Option<UnixMillis> {
    resolve_bucket_window(ts_secs, timeframe, calendar).map(|w| w.bucket_open_ms)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CandleEmit {
    None,
    Updated(Candle),
    Rolled { closed: Candle, opened: Candle },
}

impl CandleEmit {
    #[inline]
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::None)
    }

    #[inline]
    pub const fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Updated(_) => 1,
            Self::Rolled { .. } => 2,
        }
    }
}

pub struct CandleEmitIter {
    items: [Option<Candle>; 2],
    idx: u8,
}

impl Iterator for CandleEmitIter {
    type Item = Candle;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let i = usize::from(self.idx);
        if i < 2 {
            self.idx += 1;
            self.items[i].take()
        } else {
            None
        }
    }
}

impl IntoIterator for CandleEmit {
    type Item = Candle;
    type IntoIter = CandleEmitIter;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        match self {
            Self::None => CandleEmitIter {
                items: [None, None],
                idx: 2,
            },
            Self::Updated(c) => CandleEmitIter {
                items: [Some(c), None],
                idx: 0,
            },
            Self::Rolled { closed, opened } => CandleEmitIter {
                items: [Some(closed), Some(opened)],
                idx: 0,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct CachedBucket {
    calendar_gen: u64,
    window: BucketWindow,
}

pub struct CandleSynthesizer {
    timeframe: TimeFrame,
    calendar: Arc<ArcSwap<MarketCalendar>>,
    cached: Option<CachedBucket>,
    active: Option<Candle>,
    has_trade_feed: bool,
    seeded_by_quote: bool,
}

impl CandleSynthesizer {
    pub fn new(timeframe: TimeFrame, calendar: MarketCalendar) -> Self {
        Self::with_shared_calendar(timeframe, Arc::new(ArcSwap::from_pointee(calendar)))
    }

    pub fn with_shared_calendar(
        timeframe: TimeFrame,
        calendar: Arc<ArcSwap<MarketCalendar>>,
    ) -> Self {
        Self {
            timeframe,
            calendar,
            cached: None,
            active: None,
            has_trade_feed: false,
            seeded_by_quote: false,
        }
    }

    pub fn reset(&mut self) {
        self.active = None;
        self.cached = None;
        self.seeded_by_quote = false;
    }

    #[inline]
    fn lookup_window(&mut self, ts_secs: i64) -> Option<BucketWindow> {
        let cal = self.calendar.load();
        let cal_gen = cal.generation;
        if let Some(cached) = self.cached
            && cached.calendar_gen == cal_gen
            && ts_secs >= cached.window.valid_start_secs
            && ts_secs < cached.window.valid_end_secs
        {
            return Some(cached.window);
        }
        let window = resolve_bucket_window(ts_secs, self.timeframe, &cal)?;
        self.cached = Some(CachedBucket {
            calendar_gen: cal_gen,
            window,
        });
        Some(window)
    }

    pub fn apply_trade(
        &mut self,
        ts_secs: i64,
        price: Decimal,
        volume: Decimal,
        trade_type: &str,
    ) -> CandleEmit {
        if price <= Decimal::ZERO || volume.is_sign_negative() {
            return CandleEmit::None;
        }
        let Some(window) = self.lookup_window(ts_secs) else {
            return CandleEmit::None;
        };
        let effect = classify_us_trade_type(trade_type, window.session);
        if effect == TradeEffect::Ignore {
            return CandleEmit::None;
        }
        let transitioning_from_quote = !self.has_trade_feed && self.seeded_by_quote;
        self.has_trade_feed = true;
        self.seeded_by_quote = false;
        let quote_vol = price.checked_mul(volume).unwrap_or(Decimal::MAX);
        self.apply_bucket_update(
            window.bucket_open_ms,
            price,
            volume,
            quote_vol,
            effect,
            transitioning_from_quote,
        )
    }

    pub fn apply_quote(
        &mut self,
        ts_secs: i64,
        price: Decimal,
        volume: Decimal,
        turnover: Decimal,
    ) -> CandleEmit {
        if self.has_trade_feed || price <= Decimal::ZERO || volume.is_sign_negative() {
            return CandleEmit::None;
        }
        let Some(window) = self.lookup_window(ts_secs) else {
            return CandleEmit::None;
        };
        let quote_vol = if turnover.is_sign_negative() {
            Decimal::ZERO
        } else {
            turnover
        };
        let emitted = self.apply_bucket_update(
            window.bucket_open_ms,
            price,
            volume,
            quote_vol,
            TradeEffect::PriceAndVolume,
            false,
        );
        if !emitted.is_empty() {
            self.seeded_by_quote = true;
        }
        emitted
    }

    fn apply_bucket_update(
        &mut self,
        bucket: UnixMillis,
        price: Decimal,
        volume: Decimal,
        quote_volume: Decimal,
        effect: TradeEffect,
        reset_quote_volume: bool,
    ) -> CandleEmit {
        match self.active {
            Some(mut current) if current.open_time == bucket => {
                if effect == TradeEffect::PriceAndVolume {
                    current.high = current.high.max(price);
                    current.low = current.low.min(price);
                    current.close = price;
                }
                if reset_quote_volume {
                    current.volume = volume;
                    current.quote_volume = quote_volume;
                } else {
                    current.volume = current.volume.saturating_add(volume);
                    current.quote_volume = current.quote_volume.saturating_add(quote_volume);
                }
                self.active = Some(current);
                CandleEmit::Updated(current)
            }
            Some(current) if bucket < current.open_time => CandleEmit::None,
            Some(mut previous) => {
                if effect == TradeEffect::PriceAndVolume {
                    previous.is_closed = true;
                    let next = Candle {
                        open_time: bucket,
                        open: price,
                        high: price,
                        low: price,
                        close: price,
                        volume,
                        quote_volume,
                        is_closed: false,
                    };
                    self.active = Some(next);
                    CandleEmit::Rolled {
                        closed: previous,
                        opened: next,
                    }
                } else {
                    CandleEmit::None
                }
            }
            None => {
                if effect == TradeEffect::PriceAndVolume {
                    let next = Candle {
                        open_time: bucket,
                        open: price,
                        high: price,
                        low: price,
                        close: price,
                        volume,
                        quote_volume,
                        is_closed: false,
                    };
                    self.active = Some(next);
                    CandleEmit::Updated(next)
                } else {
                    CandleEmit::None
                }
            }
        }
    }
}
