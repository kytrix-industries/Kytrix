use std::{fmt, sync::Arc};

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, UsStocksFearAndGreedSeries,
    },
    error::KytrixError,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use ui::{controls::feedback::BadgeTone, kit::icon::IconName};
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

use crate::config::{FearAndGreedConfig, SentimentMarket};

pub const MISSING_VALUE: &str = "—";
pub const MAX_FEAR_AND_GREED_SCORE_BPS: u16 = 10_000;
pub const CMC_BAND_THRESHOLDS: [u8; 4] = [20, 40, 60, 80];
pub const CNN_BAND_THRESHOLDS: [u8; 4] = [25, 45, 56, 76];

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SentimentLevel {
    ExtremeFear,
    Fear,
    #[default]
    Neutral,
    Greed,
    ExtremeGreed,
}

impl SentimentLevel {
    pub const ALL: [Self; 5] = [
        Self::ExtremeFear,
        Self::Fear,
        Self::Neutral,
        Self::Greed,
        Self::ExtremeGreed,
    ];

    pub const fn from_band_index(idx: usize) -> Self {
        match idx {
            0 => Self::ExtremeFear,
            1 => Self::Fear,
            2 => Self::Neutral,
            3 => Self::Greed,
            _ => Self::ExtremeGreed,
        }
    }

    pub const fn from_score_bps(score_bps: u16, market: SentimentMarket) -> Self {
        let [t0, t1, t2, t3] = market.thresholds();
        let b0 = (t0 as u16) * 100;
        let b1 = (t1 as u16) * 100;
        let b2 = (t2 as u16) * 100;
        let b3 = (t3 as u16) * 100;
        if score_bps < b0 {
            Self::ExtremeFear
        } else if score_bps < b1 {
            Self::Fear
        } else if score_bps < b2 {
            Self::Neutral
        } else if score_bps < b3 {
            Self::Greed
        } else {
            Self::ExtremeGreed
        }
    }

    pub const fn from_score(score: u8, market: SentimentMarket) -> Self {
        let clamped = if score > 100 { 100 } else { score };
        Self::from_score_bps((clamped as u16) * 100, market)
    }

    pub const fn index(self) -> usize {
        match self {
            Self::ExtremeFear => 0,
            Self::Fear => 1,
            Self::Neutral => 2,
            Self::Greed => 3,
            Self::ExtremeGreed => 4,
        }
    }

    pub const fn badge_tone(self) -> BadgeTone {
        match self {
            Self::ExtremeFear => BadgeTone::Danger,
            Self::Fear => BadgeTone::Warning,
            Self::Neutral => BadgeTone::Neutral,
            Self::Greed | Self::ExtremeGreed => BadgeTone::Success,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::ExtremeFear => "widget.fear_and_greed.level.extreme_fear",
            Self::Fear => "widget.fear_and_greed.level.fear",
            Self::Neutral => "widget.fear_and_greed.level.neutral",
            Self::Greed => "widget.fear_and_greed.level.greed",
            Self::ExtremeGreed => "widget.fear_and_greed.level.extreme_greed",
        }
    }

    pub const fn range_label(self, market: SentimentMarket) -> &'static str {
        match market {
            SentimentMarket::Crypto => match self {
                Self::ExtremeFear => "0–19",
                Self::Fear => "20–39",
                Self::Neutral => "40–59",
                Self::Greed => "60–79",
                Self::ExtremeGreed => "80–100",
            },
            SentimentMarket::UsStocks => match self {
                Self::ExtremeFear => "0–24",
                Self::Fear => "25–44",
                Self::Neutral => "45–55",
                Self::Greed => "56–75",
                Self::ExtremeGreed => "76–100",
            },
        }
    }

    pub fn localized_label(self, lang: &LanguageState) -> SmolStr {
        lang.text(self.label_key())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryPoint {
    pub date: CalendarDate,
    pub score_bps: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CryptoMarketData {
    pub current_score_bps: u16,
    pub history: Vec<HistoryPoint>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CnnIndicatorPointData {
    pub date: CalendarDate,
    pub value: f64,
    pub reference: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CnnIndicatorData {
    pub kind: CnnIndicatorKind,
    pub current_score_bps: u16,
    pub latest_value: Option<f64>,
    pub history: Vec<CnnIndicatorPointData>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsStocksMarketData {
    pub current_score_bps: u16,
    pub history: Vec<HistoryPoint>,
    pub indicators: Vec<CnnIndicatorData>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct FearAndGreedSnapshot {
    pub crypto: Option<CryptoMarketData>,
    pub us_stocks: Option<UsStocksMarketData>,
    pub updated_at_ms: i64,
}

impl PartialEq for FearAndGreedSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.updated_at_ms == other.updated_at_ms
            && self.crypto == other.crypto
            && self.us_stocks == other.us_stocks
    }
}

impl FearAndGreedSnapshot {
    pub const fn is_empty(&self) -> bool {
        self.updated_at_ms <= 0 || (self.crypto.is_none() && self.us_stocks.is_none())
    }

    pub fn has_market(&self, market: SentimentMarket) -> bool {
        match market {
            SentimentMarket::Crypto => self.crypto.is_some(),
            SentimentMarket::UsStocks => self.us_stocks.is_some(),
        }
    }

    pub fn from_model(raw: ModelFearAndGreedSnapshot) -> Result<Self, FearAndGreedDataError> {
        let crypto = raw.crypto.map(parse_crypto_series).transpose()?;
        let us_stocks = raw.us_stocks.map(parse_us_series).transpose()?;
        Ok(Self {
            crypto,
            us_stocks,
            updated_at_ms: raw.updated_at_ms.as_i64(),
        })
    }
}

fn validate_score_bps(value: u16) -> Result<u16, FearAndGreedDataError> {
    if value <= MAX_FEAR_AND_GREED_SCORE_BPS {
        Ok(value)
    } else {
        Err(FearAndGreedDataError::ScoreOutOfRange { value })
    }
}

fn validate_history_points(
    raw: Vec<FearAndGreedHistoryPoint>,
) -> Result<Vec<HistoryPoint>, FearAndGreedDataError> {
    let mut out: Vec<HistoryPoint> = Vec::with_capacity(raw.len());
    let mut sorted = true;
    for pt in raw {
        if !pt.date.is_valid() {
            return Err(FearAndGreedDataError::InvalidDate { date: pt.date });
        }
        let score_bps = validate_score_bps(pt.score_bps)?;
        if let Some(prev) = out.last()
            && pt.date <= prev.date
        {
            sorted = false;
        }
        out.push(HistoryPoint {
            date: pt.date,
            score_bps,
        });
    }
    if !sorted && out.len() > 1 {
        out.sort_by_key(|p| p.date);
        dedup_keep_latest_by_date(&mut out, |p| p.date);
    }
    Ok(out)
}

fn parse_crypto_series(
    series: CryptoFearAndGreedSeries,
) -> Result<CryptoMarketData, FearAndGreedDataError> {
    Ok(CryptoMarketData {
        current_score_bps: validate_score_bps(series.current_score_bps)?,
        history: validate_history_points(series.history)?,
        updated_at_ms: series.updated_at_ms.as_i64(),
    })
}

fn parse_us_series(
    series: UsStocksFearAndGreedSeries,
) -> Result<UsStocksMarketData, FearAndGreedDataError> {
    let current_score_bps = validate_score_bps(series.current_score_bps)?;
    let history = validate_history_points(series.history)?;
    let mut indicators = Vec::with_capacity(series.indicators.len());
    let mut seen_mask = 0u8;
    for ind in series.indicators {
        let bit = 1u8 << (ind.kind as u8);
        if (seen_mask & bit) != 0 {
            continue;
        }
        seen_mask |= bit;
        indicators.push(parse_cnn_indicator(ind)?);
    }
    indicators.sort_by_key(|ind| ind.kind.index());
    Ok(UsStocksMarketData {
        current_score_bps,
        history,
        indicators,
        updated_at_ms: series.updated_at_ms.as_i64(),
    })
}

fn parse_cnn_indicator(ind: CnnIndicatorSeries) -> Result<CnnIndicatorData, FearAndGreedDataError> {
    let current_score_bps = validate_score_bps(ind.current_score_bps)?;
    if ind.latest_value.is_some_and(|v| !v.is_finite()) {
        return Err(FearAndGreedDataError::NonFiniteIndicator { kind: ind.kind });
    }
    let mut history: Vec<CnnIndicatorPointData> = Vec::with_capacity(ind.history.len());
    let mut sorted = true;
    for pt in ind.history {
        let parsed = parse_cnn_point(ind.kind, pt)?;
        if let Some(prev) = history.last()
            && parsed.date <= prev.date
        {
            sorted = false;
        }
        history.push(parsed);
    }
    if !sorted && history.len() > 1 {
        history.sort_by_key(|p| p.date);
        dedup_keep_latest_by_date(&mut history, |p| p.date);
    }
    Ok(CnnIndicatorData {
        kind: ind.kind,
        current_score_bps,
        latest_value: ind.latest_value,
        history,
        updated_at_ms: ind.updated_at_ms.as_i64(),
    })
}

fn parse_cnn_point(
    kind: CnnIndicatorKind,
    pt: CnnIndicatorPoint,
) -> Result<CnnIndicatorPointData, FearAndGreedDataError> {
    if !pt.date.is_valid() {
        return Err(FearAndGreedDataError::InvalidDate { date: pt.date });
    }
    if !pt.value.is_finite() || pt.reference.is_some_and(|v| !v.is_finite()) {
        return Err(FearAndGreedDataError::NonFiniteIndicator { kind });
    }
    Ok(CnnIndicatorPointData {
        date: pt.date,
        value: pt.value,
        reference: pt.reference,
    })
}

fn dedup_keep_latest_by_date<T>(items: &mut Vec<T>, date_of: impl Fn(&T) -> CalendarDate) {
    if items.len() <= 1 {
        return;
    }
    let mut write = 0usize;
    for read in 1..items.len() {
        if date_of(&items[read]) == date_of(&items[write]) {
            items.swap(write, read);
        } else {
            write += 1;
            if write != read {
                items.swap(write, read);
            }
        }
    }
    items.truncate(write + 1);
}

#[derive(Clone, Debug, PartialEq)]
pub struct FearAndGreedWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<FearAndGreedSnapshot>,
    pub config: FearAndGreedConfig,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum FearAndGreedDataError {
    #[error("the fear and greed snapshot carried score {value} bps, outside 0..=10000")]
    ScoreOutOfRange { value: u16 },
    #[error("the fear and greed snapshot carried an invalid calendar date")]
    InvalidDate { date: CalendarDate },
    #[error("the fear and greed snapshot carried a non-finite indicator value")]
    NonFiniteIndicator { kind: CnnIndicatorKind },
}

impl FearAndGreedDataError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ScoreOutOfRange { .. } => "score_out_of_range",
            Self::InvalidDate { .. } => "invalid_date",
            Self::NonFiniteIndicator { .. } => "non_finite_indicator",
        }
    }

    pub fn localized_message(self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::ScoreOutOfRange { value } => t!(
                lang.translate(),
                "error.fear_and_greed.score_out_of_range",
                value = value / 100
            ),
            Self::InvalidDate { date } => {
                let formatted = format_point_date(date);
                t!(
                    lang.translate(),
                    "error.fear_and_greed.score_out_of_range",
                    value = formatted
                )
            }
            Self::NonFiniteIndicator { .. } => lang.text("error.fear_and_greed.stream_unavailable"),
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum FearAndGreedError {
    #[error("the current account is not entitled to the fear and greed index")]
    EntitlementRequired,
    #[error("the fear and greed service is unavailable")]
    Unavailable,
    #[error("the fear and greed request failed: {0}")]
    Service(KytrixError),
    #[error("the fear and greed stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the fear and greed answer was invalid: {0}")]
    Data(#[from] FearAndGreedDataError),
}

impl From<KytrixError> for FearAndGreedError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for FearAndGreedError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::Authentication => Self::Service(KytrixError::Authentication),
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl FearAndGreedError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Data(data) => data.code(),
            Self::StreamClosed(reason) => {
                let key = reason.i18n_key();
                key.strip_prefix("error.stream.").unwrap_or(key)
            }
            Self::Service(service) => {
                let key = service.i18n_key();
                key.strip_prefix("error.kytrix.").unwrap_or(key)
            }
        }
    }

    pub const fn is_entitlement_required(&self) -> bool {
        matches!(
            self,
            Self::EntitlementRequired | Self::Service(KytrixError::EntitlementRequired)
        )
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        match self {
            Self::EntitlementRequired => {
                localize_kytrix_error(&KytrixError::EntitlementRequired, lang)
            }
            Self::Unavailable => lang.text("error.fear_and_greed.stream_unavailable"),
            Self::Data(data) => data.localized_message(lang),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
            Self::Service(service) => localize_kytrix_error(service, lang),
        }
    }

    pub fn to_failure_spec(&self, lang: &LanguageState) -> FailureSpec {
        FailureSpec::new(
            SmolStr::new_static(self.code()),
            LocalizedText::literal(self.localized_message(lang)),
        )
    }
}

fn localize_kytrix_error(error: &KytrixError, lang: &LanguageState) -> SmolStr {
    let key = error.i18n_key();
    let detail: &dyn fmt::Display = match error {
        KytrixError::Network { reason }
        | KytrixError::Protocol { reason }
        | KytrixError::InvalidArgument { reason } => reason,
        other => other,
    };
    let args: &[(&str, &dyn fmt::Display)] = &[("detail", detail)];
    let translate = lang.translate();
    if let Some(text) = translate.try_format(key, args) {
        return text;
    }
    if let Some(suffix) = key.strip_prefix("error.kytrix.") {
        let server_key = format_smolstr!("error.kytrix.server_{suffix}");
        if let Some(text) = translate.try_format(server_key.as_str(), args) {
            return text;
        }
    }
    lang.text(key)
}

pub fn logged_out_notice(lang: &LanguageState) -> NoticeSpec {
    let raw = lang.text("widget.fear_and_greed.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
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

pub const fn score_bps_to_f64(score_bps: u16) -> f64 {
    (score_bps as f64) / 100.0
}

pub const fn score_bps_to_f32(score_bps: u16) -> f32 {
    (score_bps as f32) / 100.0
}

pub fn score_bps_rounded_u8(score_bps: u16) -> u8 {
    ((u32::from(score_bps) + 50) / 100).min(100) as u8
}

pub fn format_score_int(score_bps: u16) -> SmolStr {
    format_smolstr!("{}", score_bps_rounded_u8(score_bps))
}

pub fn format_score_hover(score_bps: u16, market: SentimentMarket) -> SmolStr {
    match market {
        SentimentMarket::Crypto => format_score_int(score_bps),
        SentimentMarket::UsStocks => format_smolstr!("{:.1}", score_bps_to_f64(score_bps)),
    }
}

pub fn format_score_delta_int(current_bps: u16, prev_bps: u16) -> (SmolStr, i16) {
    let cur = i16::from(score_bps_rounded_u8(current_bps));
    let prev = i16::from(score_bps_rounded_u8(prev_bps));
    let diff = cur - prev;
    let label = if diff > 0 {
        format_smolstr!("+{diff}")
    } else {
        format_smolstr!("{diff}")
    };
    (label, diff)
}

pub fn format_indicator_value(kind: CnnIndicatorKind, value: f64) -> SmolStr {
    if !value.is_finite() {
        return SmolStr::new_static(MISSING_VALUE);
    }
    match kind {
        CnnIndicatorKind::MarketMomentumSp500 => format_smolstr!("{value:.1}"),
        CnnIndicatorKind::StockPriceStrength
        | CnnIndicatorKind::StockPriceBreadth
        | CnnIndicatorKind::SafeHavenDemand
        | CnnIndicatorKind::JunkBondDemand => format_smolstr!("{value:.2}%"),
        CnnIndicatorKind::PutCallOptions => format_smolstr!("{value:.2}"),
        CnnIndicatorKind::MarketVolatilityVix => format_smolstr!("{value:.2}"),
    }
}

pub const fn cnn_indicator_name_key(kind: CnnIndicatorKind) -> &'static str {
    match kind {
        CnnIndicatorKind::MarketMomentumSp500 => "widget.fear_and_greed.factor_momentum_name",
        CnnIndicatorKind::StockPriceStrength => "widget.fear_and_greed.factor_strength_name",
        CnnIndicatorKind::StockPriceBreadth => "widget.fear_and_greed.factor_breadth_name",
        CnnIndicatorKind::PutCallOptions => "widget.fear_and_greed.factor_put_call_name",
        CnnIndicatorKind::MarketVolatilityVix => "widget.fear_and_greed.factor_vix_name",
        CnnIndicatorKind::SafeHavenDemand => "widget.fear_and_greed.factor_safe_haven_name",
        CnnIndicatorKind::JunkBondDemand => "widget.fear_and_greed.factor_junk_bond_name",
    }
}

pub const fn cnn_indicator_desc_key(kind: CnnIndicatorKind) -> &'static str {
    match kind {
        CnnIndicatorKind::MarketMomentumSp500 => "widget.fear_and_greed.factor_momentum_desc",
        CnnIndicatorKind::StockPriceStrength => "widget.fear_and_greed.factor_strength_desc",
        CnnIndicatorKind::StockPriceBreadth => "widget.fear_and_greed.factor_breadth_desc",
        CnnIndicatorKind::PutCallOptions => "widget.fear_and_greed.factor_put_call_desc",
        CnnIndicatorKind::MarketVolatilityVix => "widget.fear_and_greed.factor_vix_desc",
        CnnIndicatorKind::SafeHavenDemand => "widget.fear_and_greed.factor_safe_haven_desc",
        CnnIndicatorKind::JunkBondDemand => "widget.fear_and_greed.factor_junk_bond_desc",
    }
}

pub const fn cnn_indicator_ref_label_key(kind: CnnIndicatorKind) -> Option<&'static str> {
    match kind {
        CnnIndicatorKind::MarketMomentumSp500 => Some("widget.fear_and_greed.ref_ma125"),
        CnnIndicatorKind::MarketVolatilityVix => Some("widget.fear_and_greed.ref_ma50"),
        _ => None,
    }
}

pub fn format_point_date(date: CalendarDate) -> SmolStr {
    format_smolstr!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

pub fn format_short_date(date: CalendarDate) -> SmolStr {
    format_smolstr!("{:02}-{:02}", date.month, date.day)
}

pub fn format_observed_timestamp(unix_millis: i64, offset: UtcOffset) -> SmolStr {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_millis) * 1_000_000)
        .ok()
        .and_then(|dt| dt.checked_to_offset(offset))
        .map_or_else(
            || SmolStr::new_static(MISSING_VALUE),
            |dt| {
                format_smolstr!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    dt.year(),
                    u8::from(dt.month()),
                    dt.day(),
                    dt.hour(),
                    dt.minute()
                )
            },
        )
}

pub fn format_utc_offset(offset: UtcOffset) -> SmolStr {
    if offset == UtcOffset::UTC {
        return SmolStr::new_static("UTC");
    }
    let (hours, minutes, _) = offset.as_hms();
    let sign = if offset.is_negative() { '-' } else { '+' };
    format_smolstr!(
        "UTC{}{:02}:{:02}",
        sign,
        hours.unsigned_abs(),
        minutes.unsigned_abs()
    )
}

pub fn format_relative_age(updated_ms: i64, now_ms: i64, lang: &LanguageState) -> SmolStr {
    if updated_ms <= 0 || now_ms <= 0 {
        return SmolStr::new_static(MISSING_VALUE);
    }
    let secs = (now_ms - updated_ms).max(0) / 1_000;
    let tr = lang.translate();
    if secs < 60 {
        lang.text("widget.fear_and_greed.freshness_live")
    } else if secs < 3_600 {
        let mins = secs / 60;
        t!(tr, "widget.fear_and_greed.freshness_minutes", value = mins)
    } else if secs < 86_400 {
        let hrs = secs / 3_600;
        t!(tr, "widget.fear_and_greed.freshness_hours", value = hrs)
    } else {
        let days = secs / 86_400;
        t!(tr, "widget.fear_and_greed.freshness_days", value = days)
    }
}
