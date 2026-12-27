use std::sync::{Arc, OnceLock};

use ahash::AHashMap;
use data_core::time::{UnixMillis, is_valid_ymd, ymd_to_epoch_days_unchecked};
use jiff::{
    Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, Offset, TimeZone},
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use smol_str::SmolStr;
use thiserror::Error;

use crate::domains::{AsciiCode8, AsciiCode16, LocalizedLabel};

const _: () = assert!(std::mem::size_of::<SessionWindow>() == 6);
const _: () = assert!(std::mem::size_of::<MarketEvalSnapshot>() <= 96);
const _: () = assert!(std::mem::size_of::<PinnedMarketEval>() <= 40);

pub const MARKET_CALENDAR_SCHEMA_VERSION: u32 = 1;
pub const MAX_MARKETS: usize = 64;
pub const MAX_LOOKAHEAD_DAYS: i32 = 14;
pub const MAX_COMPILED_WINDOWS: usize = u16::MAX as usize;
pub const PINNED_EVAL_INLINE_CAP: usize = 5;

pub type PinnedMarketEvalVec = SmallVec<[PinnedMarketEval; PINNED_EVAL_INLINE_CAP]>;

static FALLBACK_CALENDAR: OnceLock<Arc<CompiledMarketCalendar>> = OnceLock::new();
static TEST_CALENDAR: OnceLock<Arc<CompiledMarketCalendar>> = OnceLock::new();

pub const fn market_name_i18n_key(mic: &str) -> Option<&'static str> {
    match mic.as_bytes() {
        b"XNYS" => Some("shell.market_hours.market_xnys"),
        b"XNAS" => Some("shell.market_hours.market_xnas"),
        b"XLON" => Some("shell.market_hours.market_xlon"),
        b"XETR" => Some("shell.market_hours.market_xetr"),
        b"XPAR" => Some("shell.market_hours.market_xpar"),
        b"XTKS" => Some("shell.market_hours.market_xtks"),
        b"XHKG" => Some("shell.market_hours.market_xhkg"),
        b"XSHG" => Some("shell.market_hours.market_xshg"),
        b"XSES" => Some("shell.market_hours.market_xses"),
        b"XKRX" => Some("shell.market_hours.market_xkrx"),
        b"XASX" => Some("shell.market_hours.market_xasx"),
        b"XCME" => Some("shell.market_hours.market_xcme"),
        b"FX" => Some("shell.market_hours.market_fx"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketGroup {
    Americas,
    Europe,
    AsiaPacific,
    DerivativesFx,
}

impl MarketGroup {
    pub const ALL: [Self; 4] = [
        Self::Americas,
        Self::Europe,
        Self::AsiaPacific,
        Self::DerivativesFx,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Americas => "shell.market_hours.group_americas",
            Self::Europe => "shell.market_hours.group_europe",
            Self::AsiaPacific => "shell.market_hours.group_asia_pacific",
            Self::DerivativesFx => "shell.market_hours.group_derivatives_fx",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketSessionKind {
    Pre = 0,
    Open = 1,
    Lunch = 2,
    Post = 3,
    Overnight = 4,
    Closed = 5,
}

impl MarketSessionKind {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Pre => "shell.market_hours.pre",
            Self::Open => "shell.market_hours.open",
            Self::Lunch => "shell.market_hours.lunch",
            Self::Post => "shell.market_hours.post",
            Self::Overnight => "shell.market_hours.overnight",
            Self::Closed => "shell.market_hours.closed",
        }
    }

    pub const fn next_i18n_key(self) -> &'static str {
        match self {
            Self::Pre => "shell.market_hours.next_pre",
            Self::Open => "shell.market_hours.next_open",
            Self::Lunch => "shell.market_hours.next_lunch",
            Self::Post => "shell.market_hours.next_post",
            Self::Overnight => "shell.market_hours.next_overnight",
            Self::Closed => "shell.market_hours.next_closed",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DayOverrideKind {
    Holiday = 0,
    EarlyClose = 1,
    SpecialHours = 2,
    AdHocHalt = 3,
}

impl DayOverrideKind {
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Holiday => "shell.market_hours.override_holiday",
            Self::EarlyClose => "shell.market_hours.override_early_close",
            Self::SpecialHours => "shell.market_hours.override_special_hours",
            Self::AdHocHalt => "shell.market_hours.override_ad_hoc_halt",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionWindow {
    pub kind: MarketSessionKind,
    pub start_min: u16,
    pub end_min: u16,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CalendarCoverage {
    pub from: SmolStr,
    pub to: SmolStr,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WeeklySchedule {
    pub mon: Vec<SessionWindow>,
    pub tue: Vec<SessionWindow>,
    pub wed: Vec<SessionWindow>,
    pub thu: Vec<SessionWindow>,
    pub fri: Vec<SessionWindow>,
    pub sat: Vec<SessionWindow>,
    pub sun: Vec<SessionWindow>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DayOverride {
    pub date: SmolStr,
    pub kind: DayOverrideKind,
    pub reason: LocalizedLabel,
    pub sessions: Vec<SessionWindow>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketCalendarEntry {
    pub mic: SmolStr,
    pub group: MarketGroup,
    pub timezone: SmolStr,
    pub schedule: WeeklySchedule,
    pub overrides: Vec<DayOverride>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketCalendarDocument {
    pub schema_version: u32,
    pub generated_at_ms: i64,
    pub coverage: CalendarCoverage,
    pub markets: Vec<MarketCalendarEntry>,
}

#[derive(Debug, Error, Clone, Eq, PartialEq)]
pub enum CalendarCompileError {
    #[error("unsupported calendar schema version {actual}")]
    UnsupportedSchemaVersion { actual: u32 },
    #[error("invalid market count {actual} (expected 1..={max})")]
    InvalidMarketCount { actual: usize, max: usize },
    #[error("invalid market MIC `{mic}`")]
    InvalidMarketMic { mic: SmolStr },
    #[error("duplicate market MIC `{mic}`")]
    DuplicateMarketMic { mic: SmolStr },
    #[error("invalid coverage date `{value}`")]
    InvalidCoverageDate { value: SmolStr },
    #[error("invalid coverage range `{from}`..`{to}`")]
    InvalidCoverageOrder { from: SmolStr, to: SmolStr },
    #[error("invalid timezone `{timezone}` for market `{mic}`")]
    InvalidTimezone { mic: SmolStr, timezone: SmolStr },
    #[error("invalid session window for market `{mic}`: {reason}")]
    InvalidSessionWindow { mic: SmolStr, reason: &'static str },
    #[error("invalid override date `{date}` for market `{mic}`")]
    InvalidOverrideDate { mic: SmolStr, date: SmolStr },
    #[error("unsorted or duplicate override date `{date}` for market `{mic}`")]
    UnsortedOrDuplicateOverrideDate { mic: SmolStr, date: SmolStr },
    #[error("too many compiled session windows (max {max})")]
    TooManyWindows { max: usize },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WindowRange {
    start: u16,
    len: u16,
}

impl WindowRange {
    fn slice<T>(self, items: &[T]) -> &[T] {
        let start = usize::from(self.start);
        let end = start + usize::from(self.len);
        &items[start..end]
    }
}

#[derive(Clone, Debug)]
struct CompiledOverride {
    kind: DayOverrideKind,
    reason: LocalizedLabel,
    windows: WindowRange,
}

#[derive(Clone, Debug)]
pub struct CompiledMarket {
    pub mic: AsciiCode16,
    pub group: MarketGroup,
    timezone: TimeZone,
    weekday_ranges: [WindowRange; 7],
    override_range: WindowRange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarketEvalSnapshot {
    pub market_idx: u16,
    pub mic: AsciiCode16,
    pub group: MarketGroup,
    pub status: MarketSessionKind,
    pub local_hour: u8,
    pub local_minute: u8,
    pub tz_abbr: AsciiCode8,
    pub next_status: Option<MarketSessionKind>,
    pub next_transition_ts: Option<i64>,
    pub seconds_until_next: Option<u64>,
    pub override_kind: Option<DayOverrideKind>,
    pub override_idx: Option<u16>,
    pub is_estimated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PinnedMarketEval {
    pub market_idx: u16,
    pub mic: AsciiCode16,
    pub status: MarketSessionKind,
    pub next_transition_ts: Option<i64>,
    pub override_kind: Option<DayOverrideKind>,
}

struct CoreEval {
    local_hour: u8,
    local_minute: u8,
    tz_abbr: AsciiCode8,
    status: MarketSessionKind,
    next_transition_ts: Option<i64>,
    next_status: Option<MarketSessionKind>,
    override_kind: Option<DayOverrideKind>,
    override_idx: Option<u16>,
    is_estimated: bool,
}

#[derive(Debug)]
pub struct CompiledMarketCalendar {
    revision: u64,
    generated_at_ms: i64,
    coverage_from_epoch_day: i32,
    coverage_to_epoch_day: i32,
    windows: Box<[SessionWindow]>,
    override_days: Box<[i32]>,
    overrides: Box<[CompiledOverride]>,
    markets: Box<[CompiledMarket]>,
    mic_index: AHashMap<AsciiCode16, u16>,
}

impl CompiledMarketCalendar {
    pub fn compile(
        revision: u64,
        doc: MarketCalendarDocument,
    ) -> Result<Self, CalendarCompileError> {
        if doc.schema_version != MARKET_CALENDAR_SCHEMA_VERSION {
            return Err(CalendarCompileError::UnsupportedSchemaVersion {
                actual: doc.schema_version,
            });
        }
        if doc.markets.is_empty() || doc.markets.len() > MAX_MARKETS {
            return Err(CalendarCompileError::InvalidMarketCount {
                actual: doc.markets.len(),
                max: MAX_MARKETS,
            });
        }

        let coverage_from_epoch_day =
            parse_iso_date_epoch_day(&doc.coverage.from).ok_or_else(|| {
                CalendarCompileError::InvalidCoverageDate {
                    value: doc.coverage.from.clone(),
                }
            })?;
        let coverage_to_epoch_day =
            parse_iso_date_epoch_day(&doc.coverage.to).ok_or_else(|| {
                CalendarCompileError::InvalidCoverageDate {
                    value: doc.coverage.to.clone(),
                }
            })?;
        if coverage_from_epoch_day > coverage_to_epoch_day {
            return Err(CalendarCompileError::InvalidCoverageOrder {
                from: doc.coverage.from,
                to: doc.coverage.to,
            });
        }

        let mut windows = Vec::new();
        let mut override_days = Vec::new();
        let mut overrides = Vec::new();
        let mut markets = Vec::with_capacity(doc.markets.len());
        let mut mic_index = AHashMap::with_capacity(doc.markets.len());

        for (idx, entry) in doc.markets.into_iter().enumerate() {
            let Some(mic_code) = parse_valid_mic(&entry.mic) else {
                return Err(CalendarCompileError::InvalidMarketMic { mic: entry.mic });
            };
            if mic_index.contains_key(&mic_code) {
                return Err(CalendarCompileError::DuplicateMarketMic { mic: entry.mic });
            }
            let timezone = TimeZone::get(&entry.timezone).map_err(|_| {
                CalendarCompileError::InvalidTimezone {
                    mic: entry.mic.clone(),
                    timezone: entry.timezone.clone(),
                }
            })?;

            let weekday_slices = [
                &entry.schedule.mon,
                &entry.schedule.tue,
                &entry.schedule.wed,
                &entry.schedule.thu,
                &entry.schedule.fri,
                &entry.schedule.sat,
                &entry.schedule.sun,
            ];
            let mut weekday_ranges = [WindowRange { start: 0, len: 0 }; 7];
            for (day_idx, day_windows) in weekday_slices.into_iter().enumerate() {
                weekday_ranges[day_idx] =
                    push_validated_windows(&entry.mic, day_windows, &mut windows)?;
            }

            let ov_start = override_days.len();
            if ov_start + entry.overrides.len() > MAX_COMPILED_WINDOWS {
                return Err(CalendarCompileError::TooManyWindows {
                    max: MAX_COMPILED_WINDOWS,
                });
            }
            let mut prev_ov_day: Option<i32> = None;
            for ov in entry.overrides {
                let ov_day = parse_iso_date_epoch_day(&ov.date).ok_or_else(|| {
                    CalendarCompileError::InvalidOverrideDate {
                        mic: entry.mic.clone(),
                        date: ov.date.clone(),
                    }
                })?;
                if let Some(prev) = prev_ov_day
                    && ov_day <= prev
                {
                    return Err(CalendarCompileError::UnsortedOrDuplicateOverrideDate {
                        mic: entry.mic.clone(),
                        date: ov.date,
                    });
                }
                prev_ov_day = Some(ov_day);
                let ov_windows = push_validated_windows(&entry.mic, &ov.sessions, &mut windows)?;
                override_days.push(ov_day);
                overrides.push(CompiledOverride {
                    kind: ov.kind,
                    reason: ov.reason,
                    windows: ov_windows,
                });
            }
            let override_range = WindowRange {
                start: ov_start as u16,
                len: (override_days.len() - ov_start) as u16,
            };

            mic_index.insert(mic_code, idx as u16);
            markets.push(CompiledMarket {
                mic: mic_code,
                group: entry.group,
                timezone,
                weekday_ranges,
                override_range,
            });
        }

        Ok(Self {
            revision,
            generated_at_ms: doc.generated_at_ms,
            coverage_from_epoch_day,
            coverage_to_epoch_day,
            windows: windows.into_boxed_slice(),
            override_days: override_days.into_boxed_slice(),
            overrides: overrides.into_boxed_slice(),
            markets: markets.into_boxed_slice(),
            mic_index,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn generated_at_ms(&self) -> i64 {
        self.generated_at_ms
    }

    pub fn markets(&self) -> &[CompiledMarket] {
        &self.markets
    }

    pub fn market_count(&self) -> usize {
        self.markets.len()
    }

    pub fn market_index(&self, mic: &str) -> Option<usize> {
        let code = AsciiCode16::new(mic)?;
        self.mic_index.get(&code).map(|&idx| usize::from(idx))
    }

    pub fn override_reason(&self, override_idx: u16) -> Option<&LocalizedLabel> {
        self.overrides
            .get(usize::from(override_idx))
            .map(|ov| &ov.reason)
    }

    pub fn coverage_bounds(&self) -> (i32, i32) {
        (self.coverage_from_epoch_day, self.coverage_to_epoch_day)
    }

    pub fn try_evaluate_market(
        &self,
        market_idx: usize,
        now: Timestamp,
    ) -> Option<MarketEvalSnapshot> {
        let market = self.markets.get(market_idx)?;
        Some(self.build_snapshot(market_idx as u16, market, now))
    }

    pub fn evaluate_market(&self, market_idx: usize, now: Timestamp) -> MarketEvalSnapshot {
        let market = &self.markets[market_idx];
        self.build_snapshot(market_idx as u16, market, now)
    }

    fn build_snapshot(
        &self,
        market_idx: u16,
        market: &CompiledMarket,
        now: Timestamp,
    ) -> MarketEvalSnapshot {
        let core = self.evaluate_core(market, now);
        let seconds_until_next = core
            .next_transition_ts
            .and_then(|ts| u64::try_from(ts - now.as_second()).ok());

        MarketEvalSnapshot {
            market_idx,
            mic: market.mic,
            group: market.group,
            status: core.status,
            local_hour: core.local_hour,
            local_minute: core.local_minute,
            tz_abbr: core.tz_abbr,
            next_status: core.next_status,
            next_transition_ts: core.next_transition_ts,
            seconds_until_next,
            override_kind: core.override_kind,
            override_idx: core.override_idx,
            is_estimated: core.is_estimated,
        }
    }

    pub fn evaluate_all_into(&self, now: Timestamp, out: &mut Vec<MarketEvalSnapshot>) {
        out.clear();
        out.reserve(self.markets.len());
        for (idx, market) in self.markets.iter().enumerate() {
            out.push(self.build_snapshot(idx as u16, market, now));
        }
    }

    pub fn evaluate_pinned_into(
        &self,
        pinned: &[SmolStr],
        now: Timestamp,
        out: &mut PinnedMarketEvalVec,
    ) -> Option<i64> {
        out.clear();
        let mut min_next: Option<i64> = None;
        for mic in pinned {
            let Some(market_idx) = self.market_index(mic.as_str()) else {
                continue;
            };
            let market = &self.markets[market_idx];
            let core = self.evaluate_core(market, now);
            if let Some(ts) = core.next_transition_ts {
                min_next = Some(match min_next {
                    Some(cur) => cur.min(ts),
                    None => ts,
                });
            }
            out.push(PinnedMarketEval {
                market_idx: market_idx as u16,
                mic: market.mic,
                status: core.status,
                next_transition_ts: core.next_transition_ts,
                override_kind: core.override_kind,
            });
        }
        min_next
    }

    pub fn evaluate_pinned_indices_into(
        &self,
        indices: &[u16],
        now: Timestamp,
        out: &mut PinnedMarketEvalVec,
    ) -> Option<i64> {
        out.clear();
        let mut min_next: Option<i64> = None;
        for &market_idx in indices {
            let Some(market) = self.markets.get(usize::from(market_idx)) else {
                continue;
            };
            let core = self.evaluate_core(market, now);
            if let Some(ts) = core.next_transition_ts {
                min_next = Some(match min_next {
                    Some(cur) => cur.min(ts),
                    None => ts,
                });
            }
            out.push(PinnedMarketEval {
                market_idx,
                mic: market.mic,
                status: core.status,
                next_transition_ts: core.next_transition_ts,
                override_kind: core.override_kind,
            });
        }
        min_next
    }

    fn day_windows<'a>(
        &'a self,
        market: &CompiledMarket,
        epoch_day: i32,
        weekday_idx: usize,
    ) -> (&'a [SessionWindow], Option<(u16, &'a CompiledOverride)>) {
        let ov_days = market.override_range.slice(&self.override_days);
        if let Ok(rel_idx) = ov_days.binary_search(&epoch_day) {
            let abs_idx = usize::from(market.override_range.start) + rel_idx;
            let ov = &self.overrides[abs_idx];
            (ov.windows.slice(&self.windows), Some((abs_idx as u16, ov)))
        } else {
            (
                market.weekday_ranges[weekday_idx].slice(&self.windows),
                None,
            )
        }
    }

    fn status_at_timestamp(
        &self,
        market: &CompiledMarket,
        ts: Timestamp,
        offset: Offset,
    ) -> (i32, usize, u16, MarketSessionKind) {
        let dt = offset.to_datetime(ts);
        let epoch_day = date_to_epoch_day(dt.date());
        let wd = epoch_day_to_weekday(epoch_day);
        let mins = u16::from(dt.hour() as u8) * 60 + u16::from(dt.minute() as u8);
        let (wins, _) = self.day_windows(market, epoch_day, wd);
        (epoch_day, wd, mins, status_at_minute(wins, mins))
    }

    fn evaluate_core(&self, market: &CompiledMarket, now: Timestamp) -> CoreEval {
        let info = market.timezone.to_offset_info(now);
        let cur_offset = info.offset();
        let tz_abbr = AsciiCode8::new(info.abbreviation()).unwrap_or(AsciiCode8::new_static("UTC"));
        let dt = cur_offset.to_datetime(now);
        let local_hour = dt.hour() as u8;
        let local_minute = dt.minute() as u8;
        let epoch_day = date_to_epoch_day(dt.date());
        let wd = epoch_day_to_weekday(epoch_day);
        let is_estimated =
            epoch_day < self.coverage_from_epoch_day || epoch_day > self.coverage_to_epoch_day;
        let mins = u16::from(local_hour) * 60 + u16::from(local_minute);

        let (today_windows, day_override) = self.day_windows(market, epoch_day, wd);
        let status = status_at_minute(today_windows, mins);
        let (next_status, next_transition_ts) =
            self.resolve_next_transition(market, now, cur_offset, epoch_day, wd, mins, status);

        CoreEval {
            local_hour,
            local_minute,
            tz_abbr,
            status,
            next_status,
            next_transition_ts,
            override_kind: day_override.map(|(_, o)| o.kind),
            override_idx: day_override.map(|(idx, _)| idx),
            is_estimated,
        }
    }

    fn resolve_next_transition(
        &self,
        market: &CompiledMarket,
        start_ts: Timestamp,
        start_offset: Offset,
        start_epoch_day: i32,
        start_wd: usize,
        start_mins: u16,
        current_status: MarketSessionKind,
    ) -> (Option<MarketSessionKind>, Option<i64>) {
        let mut cur_ts = start_ts;
        let mut cur_offset = start_offset;
        let mut scan_epoch_day = start_epoch_day;
        let mut scan_wd = start_wd;
        let mut scan_mins = start_mins;
        let max_epoch_day = start_epoch_day + MAX_LOOKAHEAD_DAYS;

        loop {
            let remaining_days = max_epoch_day - scan_epoch_day;
            let cur_sec = cur_ts.as_second();
            let civil = self.find_transition_candidate(
                market,
                scan_epoch_day,
                scan_wd,
                scan_mins,
                current_status,
                remaining_days,
            );

            let resolved_civil = civil.and_then(|(target_ed, target_min, expected_status)| {
                let date = epoch_day_to_date(target_ed)?;
                let dt = date.at((target_min / 60) as i8, (target_min % 60) as i8, 0, 0);
                let amb = market.timezone.to_ambiguous_timestamp(dt);
                match amb.offset() {
                    AmbiguousOffset::Unambiguous { offset } => {
                        let ts = offset.to_timestamp(dt).ok()?;
                        let fast = offset == cur_offset && ts.as_second() > cur_sec;
                        Some((ts, expected_status, fast))
                    }
                    AmbiguousOffset::Fold { before, after } => {
                        let t1 = before.to_timestamp(dt).ok()?;
                        let ts = if t1.as_second() > cur_sec {
                            t1
                        } else {
                            after.to_timestamp(dt).ok()?
                        };
                        Some((ts, expected_status, false))
                    }
                    AmbiguousOffset::Gap { .. } => {
                        let ts = amb.compatible().ok()?;
                        Some((ts, expected_status, false))
                    }
                }
            });

            if let Some((cand_ts, expected_status, true)) = resolved_civil {
                return (Some(expected_status), Some(cand_ts.as_second()));
            }

            let next_dst = market.timezone.following(cur_ts).next();
            let dst_within_window = next_dst.filter(|tr| {
                let dst_sec = tr.timestamp().as_second();
                match resolved_civil {
                    Some((cand_ts, _, _)) => dst_sec <= cand_ts.as_second(),
                    None => {
                        let dst_ed =
                            date_to_epoch_day(tr.offset().to_datetime(tr.timestamp()).date());
                        dst_ed <= max_epoch_day
                    }
                }
            });

            if let Some(dst) = dst_within_window {
                let dst_ts = dst.timestamp();
                let dst_offset = dst.offset();
                let (dst_ed, dst_wd, dst_mins, dst_status) =
                    self.status_at_timestamp(market, dst_ts, dst_offset);
                if dst_status != current_status {
                    return (Some(dst_status), Some(dst_ts.as_second()));
                }
                if dst_ed > max_epoch_day {
                    return (None, None);
                }
                cur_ts = dst_ts;
                cur_offset = dst_offset;
                scan_epoch_day = dst_ed;
                scan_wd = dst_wd;
                scan_mins = dst_mins;
                continue;
            }

            let Some((cand_ts, _, _)) = resolved_civil else {
                return (None, None);
            };
            let cand_offset = market.timezone.to_offset(cand_ts);
            let (landed_ed, landed_wd, landed_mins, landed_status) =
                self.status_at_timestamp(market, cand_ts, cand_offset);

            if landed_status != current_status {
                return (Some(landed_status), Some(cand_ts.as_second()));
            }
            if landed_ed > max_epoch_day {
                return (None, None);
            }
            cur_ts = cand_ts;
            cur_offset = cand_offset;
            scan_epoch_day = landed_ed;
            scan_wd = landed_wd;
            scan_mins = landed_mins;
        }
    }

    fn find_transition_candidate(
        &self,
        market: &CompiledMarket,
        scan_epoch_day: i32,
        scan_wd: usize,
        scan_mins: u16,
        current_status: MarketSessionKind,
        remaining_days: i32,
    ) -> Option<(i32, u16, MarketSessionKind)> {
        let (today_windows, _) = self.day_windows(market, scan_epoch_day, scan_wd);

        if current_status == MarketSessionKind::Closed {
            if let Some(w) = today_windows.iter().find(|w| w.start_min > scan_mins) {
                return Some((scan_epoch_day, w.start_min, w.kind));
            }
            let mut ed = scan_epoch_day;
            let mut wd = scan_wd;
            for _ in 0..remaining_days {
                ed += 1;
                wd = next_weekday(wd);
                let (wins, _) = self.day_windows(market, ed, wd);
                if let Some(w) = wins.first() {
                    return Some((ed, w.start_min, w.kind));
                }
            }
            return None;
        }

        let cur_idx = today_windows
            .iter()
            .position(|w| scan_mins >= w.start_min && scan_mins < w.end_min)
            .expect("non-closed status must be inside a session window");

        let mut end_min = today_windows[cur_idx].end_min;
        for w in &today_windows[cur_idx + 1..] {
            if w.start_min > end_min {
                return Some((scan_epoch_day, end_min, MarketSessionKind::Closed));
            }
            if w.kind != current_status {
                return Some((scan_epoch_day, end_min, w.kind));
            }
            end_min = w.end_min;
        }
        if end_min < 1440 {
            return Some((scan_epoch_day, end_min, MarketSessionKind::Closed));
        }

        let mut ed = scan_epoch_day;
        let mut wd = scan_wd;
        for _ in 0..remaining_days {
            ed += 1;
            wd = next_weekday(wd);
            let (wins, _) = self.day_windows(market, ed, wd);
            let Some(first) = wins.first() else {
                return Some((ed, 0, MarketSessionKind::Closed));
            };
            if first.start_min > 0 {
                return Some((ed, 0, MarketSessionKind::Closed));
            }
            if first.kind != current_status {
                return Some((ed, 0, first.kind));
            }
            let mut day_end = first.end_min;
            for w in &wins[1..] {
                if w.start_min > day_end {
                    return Some((ed, day_end, MarketSessionKind::Closed));
                }
                if w.kind != current_status {
                    return Some((ed, day_end, w.kind));
                }
                day_end = w.end_min;
            }
            if day_end < 1440 {
                return Some((ed, day_end, MarketSessionKind::Closed));
            }
        }

        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarSourceTier {
    EmbeddedBaseline,
    DiskCached,
    RemoteFresh,
}

#[derive(Clone, Debug)]
pub struct MarketCalendarState {
    pub calendar: Arc<CompiledMarketCalendar>,
    pub generation: u64,
    pub source_tier: CalendarSourceTier,
    pub syncing: bool,
    pub last_synced_at_ms: Option<UnixMillis>,
    pub last_error: Option<SmolStr>,
}

pub fn format_utc_clock(now: Timestamp) -> SmolStr {
    let day_secs = now.as_second().rem_euclid(86_400) as u32;
    let h = (day_secs / 3600) as u8;
    let m = ((day_secs % 3600) / 60) as u8;
    let s = (day_secs % 60) as u8;
    let buf = [
        b'U',
        b'T',
        b'C',
        b' ',
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
        b':',
        b'0' + (s / 10),
        b'0' + (s % 10),
    ];
    SmolStr::new_inline(std::str::from_utf8(&buf).unwrap_or(""))
}

pub fn format_local_hhmm(hour: u8, minute: u8) -> SmolStr {
    let h = hour.min(23);
    let m = minute.min(59);
    let buf = [
        b'0' + (h / 10),
        b'0' + (h % 10),
        b':',
        b'0' + (m / 10),
        b'0' + (m % 10),
    ];
    SmolStr::new_inline(std::str::from_utf8(&buf).unwrap_or(""))
}

fn push_u64_ascii(buf: &mut [u8], pos: &mut usize, mut val: u64) {
    let mut digits = [0u8; 20];
    let mut len = 0usize;
    loop {
        digits[len] = b'0' + (val % 10) as u8;
        len += 1;
        val /= 10;
        if val == 0 {
            break;
        }
    }
    while len > 0 {
        len -= 1;
        buf[*pos] = digits[len];
        *pos += 1;
    }
}

pub fn format_countdown_seconds(secs: u64) -> SmolStr {
    if secs < 60 {
        return SmolStr::new_static("< 1m");
    }
    let total_mins = secs / 60;
    let mut buf = [0u8; 23];
    let mut pos = 0usize;
    if total_mins < 60 {
        push_u64_ascii(&mut buf, &mut pos, total_mins);
        buf[pos] = b'm';
        pos += 1;
    } else if total_mins < 24 * 60 {
        let h = total_mins / 60;
        let m = (total_mins % 60) as u8;
        push_u64_ascii(&mut buf, &mut pos, h);
        buf[pos] = b'h';
        buf[pos + 1] = b' ';
        buf[pos + 2] = b'0' + (m / 10);
        buf[pos + 3] = b'0' + (m % 10);
        buf[pos + 4] = b'm';
        pos += 5;
    } else {
        let d = total_mins / (24 * 60);
        let h = (total_mins % (24 * 60)) / 60;
        push_u64_ascii(&mut buf, &mut pos, d);
        buf[pos] = b'd';
        buf[pos + 1] = b' ';
        pos += 2;
        push_u64_ascii(&mut buf, &mut pos, h);
        buf[pos] = b'h';
        pos += 1;
    }
    SmolStr::new_inline(std::str::from_utf8(&buf[..pos]).unwrap_or(""))
}

pub fn fallback_default_calendar() -> Arc<CompiledMarketCalendar> {
    Arc::clone(FALLBACK_CALENDAR.get_or_init(|| {
        let doc = build_canonical_document(
            0,
            CalendarCoverage {
                from: SmolStr::new_static("1970-01-01"),
                to: SmolStr::new_static("1970-01-01"),
            },
            false,
        );
        Arc::new(
            CompiledMarketCalendar::compile(0, doc)
                .expect("static fallback default calendar must compile"),
        )
    }))
}

pub fn test_default_calendar() -> Arc<CompiledMarketCalendar> {
    Arc::clone(TEST_CALENDAR.get_or_init(|| {
        let doc = build_canonical_document(
            1_735_689_600_000,
            CalendarCoverage {
                from: SmolStr::new_static("2025-01-01"),
                to: SmolStr::new_static("2028-12-31"),
            },
            true,
        );
        Arc::new(
            CompiledMarketCalendar::compile(1, doc)
                .expect("static test default calendar must compile"),
        )
    }))
}

fn parse_valid_mic(mic: &str) -> Option<AsciiCode16> {
    if mic.is_empty()
        || mic.len() > 16
        || !mic
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return None;
    }
    AsciiCode16::new(mic)
}

fn parse_iso_date_epoch_day(raw: &str) -> Option<i32> {
    let b = raw.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    for idx in [0, 1, 2, 3, 5, 6, 8, 9] {
        if !b[idx].is_ascii_digit() {
            return None;
        }
    }
    let year = i32::from(b[0] - b'0') * 1000
        + i32::from(b[1] - b'0') * 100
        + i32::from(b[2] - b'0') * 10
        + i32::from(b[3] - b'0');
    let month = (b[5] - b'0') * 10 + (b[6] - b'0');
    let day = (b[8] - b'0') * 10 + (b[9] - b'0');
    if !is_valid_ymd(year, month, day) {
        return None;
    }
    Some(ymd_to_epoch_days_unchecked(year, month, day) as i32)
}

fn date_to_epoch_day(date: Date) -> i32 {
    ymd_to_epoch_days_unchecked(date.year() as i32, date.month() as u8, date.day() as u8) as i32
}

const fn epoch_day_to_weekday(epoch_day: i32) -> usize {
    (epoch_day + 3).rem_euclid(7) as usize
}

const fn next_weekday(wd: usize) -> usize {
    if wd == 6 { 0 } else { wd + 1 }
}

fn epoch_day_to_date(epoch_day: i32) -> Option<Date> {
    let z = i64::from(epoch_day) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    let year = i16::try_from(year).ok()?;
    Date::new(year, m as i8, d as i8).ok()
}

fn push_validated_windows(
    mic: &SmolStr,
    day_windows: &[SessionWindow],
    arena: &mut Vec<SessionWindow>,
) -> Result<WindowRange, CalendarCompileError> {
    let start = arena.len();
    if start + day_windows.len() > MAX_COMPILED_WINDOWS {
        return Err(CalendarCompileError::TooManyWindows {
            max: MAX_COMPILED_WINDOWS,
        });
    }
    let mut prev_end = 0u16;
    for w in day_windows {
        if w.kind == MarketSessionKind::Closed {
            return Err(CalendarCompileError::InvalidSessionWindow {
                mic: mic.clone(),
                reason: "closed kind is implicit and forbidden in window list",
            });
        }
        if w.start_min >= w.end_min {
            return Err(CalendarCompileError::InvalidSessionWindow {
                mic: mic.clone(),
                reason: "start_min must be strictly less than end_min",
            });
        }
        if w.end_min > 1440 {
            return Err(CalendarCompileError::InvalidSessionWindow {
                mic: mic.clone(),
                reason: "end_min must not exceed 1440",
            });
        }
        if w.start_min < prev_end {
            return Err(CalendarCompileError::InvalidSessionWindow {
                mic: mic.clone(),
                reason: "windows must be strictly sorted and non-overlapping",
            });
        }
        prev_end = w.end_min;
        arena.push(*w);
    }
    Ok(WindowRange {
        start: start as u16,
        len: day_windows.len() as u16,
    })
}

fn status_at_minute(windows: &[SessionWindow], mins: u16) -> MarketSessionKind {
    for w in windows {
        if mins >= w.start_min && mins < w.end_min {
            return w.kind;
        }
    }
    MarketSessionKind::Closed
}

const fn win(kind: MarketSessionKind, start_min: u16, end_min: u16) -> SessionWindow {
    SessionWindow {
        kind,
        start_min,
        end_min,
    }
}

fn label(en: &'static str, zh: &'static str) -> LocalizedLabel {
    LocalizedLabel {
        en: SmolStr::new_static(en),
        zh: SmolStr::new_static(zh),
    }
}

fn weekday_uniform(day: &[SessionWindow]) -> WeeklySchedule {
    WeeklySchedule {
        mon: day.to_vec(),
        tue: day.to_vec(),
        wed: day.to_vec(),
        thu: day.to_vec(),
        fri: day.to_vec(),
        sat: Vec::new(),
        sun: Vec::new(),
    }
}

fn ov(
    date: &'static str,
    kind: DayOverrideKind,
    en: &'static str,
    zh: &'static str,
    sessions: Vec<SessionWindow>,
) -> DayOverride {
    DayOverride {
        date: SmolStr::new_static(date),
        kind,
        reason: label(en, zh),
        sessions,
    }
}

fn build_canonical_document(
    generated_at_ms: i64,
    coverage: CalendarCoverage,
    with_test_overrides: bool,
) -> MarketCalendarDocument {
    let xnys_weekday = [
        win(MarketSessionKind::Overnight, 0, 240),
        win(MarketSessionKind::Pre, 240, 570),
        win(MarketSessionKind::Open, 570, 960),
        win(MarketSessionKind::Post, 960, 1200),
        win(MarketSessionKind::Overnight, 1260, 1440),
    ];
    let xnys_fri = [
        win(MarketSessionKind::Overnight, 0, 240),
        win(MarketSessionKind::Pre, 240, 570),
        win(MarketSessionKind::Open, 570, 960),
        win(MarketSessionKind::Post, 960, 1200),
    ];
    let xnys_sun = [win(MarketSessionKind::Overnight, 1260, 1440)];
    let xnys_half_day = vec![
        win(MarketSessionKind::Overnight, 0, 240),
        win(MarketSessionKind::Pre, 240, 570),
        win(MarketSessionKind::Open, 570, 780),
        win(MarketSessionKind::Post, 780, 1020),
        win(MarketSessionKind::Overnight, 1260, 1440),
    ];
    let xnys_half_fri = vec![
        win(MarketSessionKind::Overnight, 0, 240),
        win(MarketSessionKind::Pre, 240, 570),
        win(MarketSessionKind::Open, 570, 780),
        win(MarketSessionKind::Post, 780, 1020),
    ];

    let xlon_day = [
        win(MarketSessionKind::Pre, 470, 480),
        win(MarketSessionKind::Open, 480, 990),
    ];
    let xlon_half = vec![
        win(MarketSessionKind::Pre, 470, 480),
        win(MarketSessionKind::Open, 480, 750),
    ];

    let xetr_day = [
        win(MarketSessionKind::Pre, 530, 540),
        win(MarketSessionKind::Open, 540, 1050),
    ];

    let xpar_day = [
        win(MarketSessionKind::Pre, 435, 540),
        win(MarketSessionKind::Open, 540, 1050),
    ];
    let xpar_half = vec![
        win(MarketSessionKind::Pre, 435, 540),
        win(MarketSessionKind::Open, 540, 845),
    ];

    let xtks_day = [
        win(MarketSessionKind::Pre, 480, 540),
        win(MarketSessionKind::Open, 540, 690),
        win(MarketSessionKind::Lunch, 690, 750),
        win(MarketSessionKind::Open, 750, 930),
    ];

    let xhkg_day = [
        win(MarketSessionKind::Pre, 540, 570),
        win(MarketSessionKind::Open, 570, 720),
        win(MarketSessionKind::Lunch, 720, 780),
        win(MarketSessionKind::Open, 780, 960),
    ];
    let xhkg_half = vec![
        win(MarketSessionKind::Pre, 540, 570),
        win(MarketSessionKind::Open, 570, 720),
    ];

    let xshg_day = [
        win(MarketSessionKind::Pre, 555, 565),
        win(MarketSessionKind::Open, 570, 690),
        win(MarketSessionKind::Lunch, 690, 780),
        win(MarketSessionKind::Open, 780, 900),
    ];

    let xses_day = [
        win(MarketSessionKind::Pre, 510, 540),
        win(MarketSessionKind::Open, 540, 720),
        win(MarketSessionKind::Lunch, 720, 780),
        win(MarketSessionKind::Open, 780, 1020),
    ];
    let xses_half = vec![
        win(MarketSessionKind::Pre, 510, 540),
        win(MarketSessionKind::Open, 540, 720),
    ];

    let xkrx_day = [
        win(MarketSessionKind::Pre, 510, 540),
        win(MarketSessionKind::Open, 540, 930),
    ];
    let xkrx_csat = vec![
        win(MarketSessionKind::Pre, 570, 600),
        win(MarketSessionKind::Open, 600, 990),
    ];

    let xasx_day = [
        win(MarketSessionKind::Pre, 420, 600),
        win(MarketSessionKind::Open, 600, 960),
    ];
    let xasx_half = vec![
        win(MarketSessionKind::Pre, 420, 600),
        win(MarketSessionKind::Open, 600, 850),
    ];

    let xcme_weekday = [
        win(MarketSessionKind::Open, 0, 1020),
        win(MarketSessionKind::Open, 1080, 1440),
    ];
    let xcme_fri = [win(MarketSessionKind::Open, 0, 1020)];
    let xcme_sun = [win(MarketSessionKind::Open, 1080, 1440)];

    let fx_weekday = [win(MarketSessionKind::Open, 0, 1440)];
    let fx_fri = [win(MarketSessionKind::Open, 0, 1020)];
    let fx_sun = [win(MarketSessionKind::Open, 1020, 1440)];

    let xnys_schedule = WeeklySchedule {
        mon: xnys_weekday.to_vec(),
        tue: xnys_weekday.to_vec(),
        wed: xnys_weekday.to_vec(),
        thu: xnys_weekday.to_vec(),
        fri: xnys_fri.to_vec(),
        sat: Vec::new(),
        sun: xnys_sun.to_vec(),
    };
    let xnys_overrides = if with_test_overrides {
        vec![
            ov(
                "2026-01-01",
                DayOverrideKind::Holiday,
                "New Year's Day",
                "元旦",
                vec![win(MarketSessionKind::Overnight, 1260, 1440)],
            ),
            ov(
                "2026-01-18",
                DayOverrideKind::Holiday,
                "MLK Eve Overnight Closed",
                "马丁路德金纪念日前夜休市",
                Vec::new(),
            ),
            ov(
                "2026-01-19",
                DayOverrideKind::Holiday,
                "Martin Luther King Jr. Day",
                "马丁路德金纪念日",
                vec![win(MarketSessionKind::Overnight, 1260, 1440)],
            ),
            ov(
                "2026-07-02",
                DayOverrideKind::SpecialHours,
                "Independence Day Eve",
                "独立日前夜",
                xnys_fri.to_vec(),
            ),
            ov(
                "2026-07-03",
                DayOverrideKind::Holiday,
                "Independence Day (Observed)",
                "独立日补休",
                Vec::new(),
            ),
            ov(
                "2026-11-26",
                DayOverrideKind::Holiday,
                "Thanksgiving Day",
                "感恩节",
                vec![win(MarketSessionKind::Overnight, 1260, 1440)],
            ),
            ov(
                "2026-11-27",
                DayOverrideKind::EarlyClose,
                "Day After Thanksgiving",
                "感恩节次日提前休市",
                xnys_half_fri,
            ),
            ov(
                "2026-12-24",
                DayOverrideKind::EarlyClose,
                "Christmas Eve",
                "平安夜提前休市",
                xnys_half_day,
            ),
            ov(
                "2026-12-25",
                DayOverrideKind::Holiday,
                "Christmas Day",
                "圣诞节",
                Vec::new(),
            ),
        ]
    } else {
        Vec::new()
    };

    let markets = vec![
        MarketCalendarEntry {
            mic: SmolStr::new_static("XNYS"),
            group: MarketGroup::Americas,
            timezone: SmolStr::new_static("America/New_York"),
            schedule: xnys_schedule.clone(),
            overrides: xnys_overrides.clone(),
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XNAS"),
            group: MarketGroup::Americas,
            timezone: SmolStr::new_static("America/New_York"),
            schedule: xnys_schedule,
            overrides: xnys_overrides,
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XLON"),
            group: MarketGroup::Europe,
            timezone: SmolStr::new_static("Europe/London"),
            schedule: weekday_uniform(&xlon_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::EarlyClose,
                        "Christmas Eve",
                        "平安夜提前休市",
                        xlon_half.clone(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::EarlyClose,
                        "New Year's Eve",
                        "除夕提前休市",
                        xlon_half,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XETR"),
            group: MarketGroup::Europe,
            timezone: SmolStr::new_static("Europe/Berlin"),
            schedule: weekday_uniform(&xetr_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::Holiday,
                        "Christmas Eve",
                        "平安夜",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::Holiday,
                        "New Year's Eve",
                        "元旦前夕",
                        Vec::new(),
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XPAR"),
            group: MarketGroup::Europe,
            timezone: SmolStr::new_static("Europe/Paris"),
            schedule: weekday_uniform(&xpar_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::EarlyClose,
                        "Christmas Eve",
                        "平安夜提前休市",
                        xpar_half.clone(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::EarlyClose,
                        "New Year's Eve",
                        "除夕提前休市",
                        xpar_half,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XTKS"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Asia/Tokyo"),
            schedule: weekday_uniform(&xtks_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-01-02",
                        DayOverrideKind::Holiday,
                        "Bank Holiday",
                        "银行假日",
                        Vec::new(),
                    ),
                    ov(
                        "2026-01-03",
                        DayOverrideKind::Holiday,
                        "Bank Holiday",
                        "银行假日",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::Holiday,
                        "Market Holiday",
                        "年末休市",
                        Vec::new(),
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XHKG"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Asia/Hong_Kong"),
            schedule: weekday_uniform(&xhkg_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::EarlyClose,
                        "Christmas Eve",
                        "平安夜半日市",
                        xhkg_half.clone(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::EarlyClose,
                        "New Year's Eve",
                        "除夕半日市",
                        xhkg_half,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XSHG"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Asia/Shanghai"),
            schedule: weekday_uniform(&xshg_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-10-01",
                        DayOverrideKind::Holiday,
                        "National Day",
                        "国庆节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-10-02",
                        DayOverrideKind::Holiday,
                        "National Day",
                        "国庆节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-10-05",
                        DayOverrideKind::Holiday,
                        "National Day",
                        "国庆节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-10-06",
                        DayOverrideKind::Holiday,
                        "National Day",
                        "国庆节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-10-07",
                        DayOverrideKind::Holiday,
                        "National Day",
                        "国庆节",
                        Vec::new(),
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XSES"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Asia/Singapore"),
            schedule: weekday_uniform(&xses_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::EarlyClose,
                        "Christmas Eve",
                        "平安夜半日市",
                        xses_half.clone(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::EarlyClose,
                        "New Year's Eve",
                        "除夕半日市",
                        xses_half,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XKRX"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Asia/Seoul"),
            schedule: weekday_uniform(&xkrx_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-11-19",
                        DayOverrideKind::SpecialHours,
                        "CSAT Exam Day",
                        "韩国高考延迟开盘",
                        xkrx_csat,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XASX"),
            group: MarketGroup::AsiaPacific,
            timezone: SmolStr::new_static("Australia/Sydney"),
            schedule: weekday_uniform(&xasx_day),
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-24",
                        DayOverrideKind::EarlyClose,
                        "Christmas Eve",
                        "平安夜提前休市",
                        xasx_half.clone(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-31",
                        DayOverrideKind::EarlyClose,
                        "New Year's Eve",
                        "除夕提前休市",
                        xasx_half,
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("XCME"),
            group: MarketGroup::DerivativesFx,
            timezone: SmolStr::new_static("America/New_York"),
            schedule: WeeklySchedule {
                mon: xcme_weekday.to_vec(),
                tue: xcme_weekday.to_vec(),
                wed: xcme_weekday.to_vec(),
                thu: xcme_weekday.to_vec(),
                fri: xcme_fri.to_vec(),
                sat: Vec::new(),
                sun: xcme_sun.to_vec(),
            },
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-12-24",
                        DayOverrideKind::SpecialHours,
                        "Christmas Eve",
                        "平安夜",
                        xcme_fri.to_vec(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                ]
            } else {
                Vec::new()
            },
        },
        MarketCalendarEntry {
            mic: SmolStr::new_static("FX"),
            group: MarketGroup::DerivativesFx,
            timezone: SmolStr::new_static("America/New_York"),
            schedule: WeeklySchedule {
                mon: fx_weekday.to_vec(),
                tue: fx_weekday.to_vec(),
                wed: fx_weekday.to_vec(),
                thu: fx_weekday.to_vec(),
                fri: fx_fri.to_vec(),
                sat: Vec::new(),
                sun: fx_sun.to_vec(),
            },
            overrides: if with_test_overrides {
                vec![
                    ov(
                        "2026-01-01",
                        DayOverrideKind::Holiday,
                        "New Year's Day",
                        "元旦",
                        Vec::new(),
                    ),
                    ov(
                        "2026-12-25",
                        DayOverrideKind::Holiday,
                        "Christmas Day",
                        "圣诞节",
                        Vec::new(),
                    ),
                ]
            } else {
                Vec::new()
            },
        },
    ];

    MarketCalendarDocument {
        schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
        generated_at_ms,
        coverage,
        markets,
    }
}
