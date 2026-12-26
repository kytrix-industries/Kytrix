use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use data_core::{error::LocalizedError as _, stream::StreamCloseReason};
use i18n::t;
use kytrix_model::{
    domains::{CalendarDate, CryptoEtfSnapshot, EtfAsset as ModelEtfAsset},
    error::KytrixError,
};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use time::{Date, Month, OffsetDateTime, UtcOffset};
use ui::kit::icon::IconName;
use widget::{
    services::LanguageState,
    status::{FailureSpec, LocalizedText, NoticeSpec},
};

use crate::{
    config::{CryptoEtfConfig, EtfWindow},
    viewport::EtfViewport,
};

pub const MAX_ETF_DAYS_PER_ASSET: usize = 16_384;
pub const MAX_ETF_TICKERS: usize = 64;

const _: () = assert!(MAX_ETF_DAYS_PER_ASSET <= u16::MAX as usize);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TickerDayCounts {
    pub positive: u16,
    pub present: u16,
}

const NOT_A_READING: SmolStr = SmolStr::new_static("--");

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum EtfAsset {
    #[default]
    #[serde(rename = "btc")]
    Btc,
    #[serde(rename = "eth")]
    Eth,
    #[serde(rename = "sol")]
    Sol,
    #[serde(rename = "hype")]
    Hype,
}

impl EtfAsset {
    pub const ALL: [Self; 4] = [Self::Btc, Self::Eth, Self::Sol, Self::Hype];

    pub const fn from_model(asset: ModelEtfAsset) -> Self {
        match asset {
            ModelEtfAsset::Btc => Self::Btc,
            ModelEtfAsset::Eth => Self::Eth,
            ModelEtfAsset::Sol => Self::Sol,
            ModelEtfAsset::Hype => Self::Hype,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Btc),
            1 => Some(Self::Eth),
            2 => Some(Self::Sol),
            3 => Some(Self::Hype),
            _ => None,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Btc => 0,
            Self::Eth => 1,
            Self::Sol => 2,
            Self::Hype => 3,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Btc => "BTC",
            Self::Eth => "ETH",
            Self::Sol => "SOL",
            Self::Hype => "HYPE",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Btc => "btc",
            Self::Eth => "eth",
            Self::Sol => "sol",
            Self::Hype => "hype",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EtfAssetMatrix {
    pub asset: EtfAsset,
    pub tickers: Arc<[SmolStr]>,
    pub dates: Box<[Date]>,
    pub iso_week_keys: Box<[i32]>,
    pub month_keys: Box<[i32]>,
    pub day_totals: Box<[f64]>,
    pub day_total_present: Box<[bool]>,
    pub day_present_masks: Box<[u64]>,
    pub flows_row_major: Box<[f64]>,
    pub ticker_cum_col_major: Box<[f64]>,
    pub ticker_abs_flow_sum: Box<[f64]>,
    pub recent_active_mask: u64,
    ticker_counts_col_major: OnceLock<Box<[TickerDayCounts]>>,
}

impl PartialEq for EtfAssetMatrix {
    fn eq(&self, other: &Self) -> bool {
        self.asset == other.asset
            && self.tickers == other.tickers
            && self.dates == other.dates
            && self.iso_week_keys == other.iso_week_keys
            && self.month_keys == other.month_keys
            && self.day_totals == other.day_totals
            && self.day_total_present == other.day_total_present
            && self.day_present_masks == other.day_present_masks
            && self.flows_row_major == other.flows_row_major
            && self.ticker_cum_col_major == other.ticker_cum_col_major
            && self.ticker_abs_flow_sum == other.ticker_abs_flow_sum
            && self.recent_active_mask == other.recent_active_mask
    }
}

impl EtfAssetMatrix {
    pub fn empty(asset: EtfAsset) -> Self {
        Self {
            asset,
            tickers: Arc::from([]),
            dates: Box::from([]),
            iso_week_keys: Box::from([]),
            month_keys: Box::from([]),
            day_totals: Box::from([]),
            day_total_present: Box::from([]),
            day_present_masks: Box::from([]),
            flows_row_major: Box::from([]),
            ticker_cum_col_major: Box::from([]),
            ticker_abs_flow_sum: Box::from([]),
            recent_active_mask: 0,
            ticker_counts_col_major: OnceLock::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.dates.is_empty()
    }

    pub fn day_count(&self) -> usize {
        self.dates.len()
    }

    pub fn ticker_count(&self) -> usize {
        self.tickers.len()
    }

    pub fn ticker_index(&self, name: &str) -> Option<usize> {
        self.tickers.iter().position(|ticker| ticker == name)
    }

    pub fn all_tickers_mask(&self) -> u64 {
        all_tickers_mask(self.tickers.len())
    }

    pub fn flow(&self, day: usize, ticker: usize) -> Option<f64> {
        let f = self.tickers.len();
        if day >= self.dates.len() || ticker >= f {
            return None;
        }
        if (self.day_present_masks[day] & (1u64 << ticker)) == 0 {
            None
        } else {
            Some(self.flows_row_major[day * f + ticker])
        }
    }

    pub fn ticker_cum_slice(&self, ticker: usize) -> &[f64] {
        let d = self.dates.len();
        if ticker >= self.tickers.len() || d == 0 {
            return &[];
        }
        let start = ticker * d;
        &self.ticker_cum_col_major[start..start + d]
    }

    pub fn ticker_window_flow(&self, ticker: usize, day_start: usize, day_end: usize) -> f64 {
        let d = self.dates.len();
        if d == 0 || ticker >= self.tickers.len() {
            return 0.0;
        }
        let s = day_start.min(d);
        let e = day_end.clamp(s, d);
        if s >= e {
            return 0.0;
        }
        let col = self.ticker_cum_slice(ticker);
        let end_val = col[e - 1];
        let start_val = if s == 0 { 0.0 } else { col[s - 1] };
        end_val - start_val
    }

    pub fn ticker_inception_cum(&self, ticker: usize) -> f64 {
        let d = self.dates.len();
        if d == 0 || ticker >= self.tickers.len() {
            return 0.0;
        }
        self.ticker_cum_col_major[ticker * d + (d - 1)]
    }

    #[inline]
    pub fn ticker_base_cum(&self, ticker: usize, day_start: usize) -> f64 {
        let d = self.dates.len();
        if day_start == 0 || d == 0 || ticker >= self.tickers.len() {
            return 0.0;
        }
        let idx = (day_start - 1).min(d - 1);
        self.ticker_cum_col_major[ticker * d + idx]
    }

    pub fn ensure_counts_prefix(&self) -> &[TickerDayCounts] {
        self.ticker_counts_col_major.get_or_init(|| {
            let d = self.dates.len();
            let f = self.tickers.len();
            if d == 0 || f == 0 {
                return Box::from([]);
            }
            let mut out = vec![TickerDayCounts::default(); f * d];
            let mut running = [TickerDayCounts::default(); MAX_ETF_TICKERS];
            for day in 0..d {
                let mut bits = self.day_present_masks[day];
                let row = &self.flows_row_major[day * f..(day + 1) * f];
                while bits != 0 {
                    let ti = bits.trailing_zeros() as usize;
                    running[ti].present += 1;
                    if row[ti] > 0.0 {
                        running[ti].positive += 1;
                    }
                    bits &= bits - 1;
                }
                for (ti, &counts) in running.iter().enumerate().take(f) {
                    out[ti * d + day] = counts;
                }
            }
            out.into_boxed_slice()
        })
    }

    #[inline]
    pub fn ticker_window_counts(
        &self,
        ticker: usize,
        day_start: usize,
        day_end: usize,
    ) -> (u32, u32) {
        let d = self.dates.len();
        if ticker >= self.tickers.len() || d == 0 {
            return (0, 0);
        }
        let s = day_start.min(d);
        let e = day_end.clamp(s, d);
        if s >= e {
            return (0, 0);
        }
        let col = &self.ensure_counts_prefix()[ticker * d..(ticker + 1) * d];
        let end_c = col[e - 1];
        let start_c = if s == 0 {
            TickerDayCounts::default()
        } else {
            col[s - 1]
        };
        (
            u32::from(end_c.positive.saturating_sub(start_c.positive)),
            u32::from(end_c.present.saturating_sub(start_c.present)),
        )
    }

    pub fn window_day_range(&self, window: EtfWindow) -> (usize, usize) {
        let d = self.dates.len();
        if d == 0 {
            return (0, 0);
        }
        let Some(cutoff) = window.cutoff_date(self.dates[d - 1]) else {
            return (0, d);
        };
        let start = self.dates.partition_point(|&date| date < cutoff);
        (start.min(d - 1), d)
    }
}

pub const fn all_tickers_mask(ticker_count: usize) -> u64 {
    if ticker_count == 0 {
        0
    } else if ticker_count >= 64 {
        u64::MAX
    } else {
        (1u64 << ticker_count) - 1
    }
}

#[derive(Clone, Debug)]
pub struct EtfSnapshot {
    pub matrices: [Arc<EtfAssetMatrix>; 4],
    pub timestamp: i64,
}

impl PartialEq for EtfSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.timestamp == other.timestamp
            && self
                .matrices
                .iter()
                .zip(other.matrices.iter())
                .all(|(a, b)| Arc::ptr_eq(a, b) || a == b)
    }
}

impl EtfSnapshot {
    pub fn matrix(&self, asset: EtfAsset) -> Arc<EtfAssetMatrix> {
        Arc::clone(&self.matrices[asset.index()])
    }

    pub fn is_empty(&self) -> bool {
        self.matrices.iter().all(|m| m.is_empty())
    }

    pub fn from_model(data: CryptoEtfSnapshot) -> Result<Self, EtfParseError> {
        let mut matrices = [
            Arc::new(EtfAssetMatrix::empty(EtfAsset::Btc)),
            Arc::new(EtfAssetMatrix::empty(EtfAsset::Eth)),
            Arc::new(EtfAssetMatrix::empty(EtfAsset::Sol)),
            Arc::new(EtfAssetMatrix::empty(EtfAsset::Hype)),
        ];

        for table in data.assets {
            let asset = EtfAsset::from_model(table.asset);
            let raw_f = table.tickers.len();
            if raw_f > MAX_ETF_TICKERS {
                return Err(EtfParseError::TooManyTickers {
                    asset,
                    maximum: MAX_ETF_TICKERS,
                });
            }
            let d = table.rows.len();
            if d > MAX_ETF_DAYS_PER_ASSET {
                return Err(EtfParseError::TooManyRows {
                    asset,
                    maximum: MAX_ETF_DAYS_PER_ASSET,
                });
            }
            if d == 0 {
                matrices[asset.index()] = Arc::new(EtfAssetMatrix::empty(asset));
                continue;
            }

            let mut parsed_dates = Vec::with_capacity(d);
            let mut row_totals = Vec::with_capacity(d);
            let mut row_total_present = Vec::with_capacity(d);
            let mut is_ascending = true;
            let mut raw_present_mask = 0u64;

            for row in &table.rows {
                let date = parse_calendar_date(asset, row.date)?;
                if row.values.len() != raw_f {
                    return Err(EtfParseError::ColumnMismatch { asset, date });
                }
                if let Some(&prev) = parsed_dates.last()
                    && date <= prev
                {
                    is_ascending = false;
                }
                parsed_dates.push(date);

                let mut computed_sum = 0.0f64;
                let mut any_ticker_present = false;
                for (ti, &val) in row.values.iter().enumerate() {
                    if let Some(v) = val {
                        if !v.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                        raw_present_mask |= 1u64 << ti;
                        any_ticker_present = true;
                        computed_sum += v;
                        if !computed_sum.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                    }
                }
                let total_flow = match row.total {
                    Some(total) => {
                        if !total.is_finite() {
                            return Err(EtfParseError::NonFiniteTotal { asset, date });
                        }
                        total
                    }
                    None => computed_sum,
                };
                row_totals.push(total_flow);
                row_total_present.push(row.total.is_some() || any_ticker_present);
            }

            let mut order: Vec<usize> = Vec::new();
            if !is_ascending {
                order.extend(0..d);
                order.sort_unstable_by_key(|&idx| parsed_dates[idx]);
                for pair in order.windows(2) {
                    if parsed_dates[pair[0]] == parsed_dates[pair[1]] {
                        return Err(EtfParseError::DuplicateDate {
                            asset,
                            date: parsed_dates[pair[0]],
                        });
                    }
                }
            }

            let keep_all_ghosts = raw_present_mask == 0;
            let mut active_indices = Vec::with_capacity(raw_f);
            let mut tickers = Vec::with_capacity(raw_f);
            for (idx, ticker) in table.tickers.into_iter().enumerate() {
                if keep_all_ghosts || (raw_present_mask & (1u64 << idx)) != 0 {
                    active_indices.push(idx);
                    tickers.push(ticker);
                }
            }
            let f = active_indices.len();
            let dense_no_ghosts =
                f == raw_f && active_indices.iter().enumerate().all(|(i, &j)| i == j);

            let (dates, day_totals, day_total_present) = if is_ascending {
                (parsed_dates, row_totals, row_total_present)
            } else {
                let mut sorted_dates = Vec::with_capacity(d);
                let mut sorted_totals = Vec::with_capacity(d);
                let mut sorted_present = Vec::with_capacity(d);
                for &src_idx in &order {
                    sorted_dates.push(parsed_dates[src_idx]);
                    sorted_totals.push(row_totals[src_idx]);
                    sorted_present.push(row_total_present[src_idx]);
                }
                (sorted_dates, sorted_totals, sorted_present)
            };
            let mut iso_week_keys = Vec::with_capacity(d);
            let mut month_keys = Vec::with_capacity(d);
            let mut day_present_masks = Vec::with_capacity(d);
            let mut flows_row_major = vec![0.0f64; d * f];
            let mut ticker_cum_col_major = vec![0.0f64; f * d];
            let mut ticker_abs_flow_sum = vec![0.0f64; f];
            let mut running_ticker_cum = [0.0f64; MAX_ETF_TICKERS];
            let mut running_total_cum = 0.0f64;

            for out_d in 0..d {
                let src_idx = if is_ascending { out_d } else { order[out_d] };
                let row = &table.rows[src_idx];
                let date = dates[out_d];
                let total_flow = day_totals[out_d];

                running_total_cum += total_flow;
                if !running_total_cum.is_finite() {
                    return Err(EtfParseError::NonFiniteAssets { asset, date });
                }

                let (iso_year, iso_week, _) = date.to_iso_week_date();
                iso_week_keys.push((iso_year << 6) | i32::from(iso_week));
                month_keys.push((date.year() << 4) | i32::from(u8::from(date.month())));

                let mut day_mask = 0u64;
                let row_offset = out_d * f;
                if dense_no_ghosts {
                    for (active_f, &val) in row.values.iter().enumerate() {
                        if let Some(v) = val {
                            flows_row_major[row_offset + active_f] = v;
                            day_mask |= 1u64 << active_f;
                            ticker_abs_flow_sum[active_f] += v.abs();
                            running_ticker_cum[active_f] += v;
                            if !running_ticker_cum[active_f].is_finite() {
                                return Err(EtfParseError::NonFiniteAssets { asset, date });
                            }
                        }
                        ticker_cum_col_major[active_f * d + out_d] = running_ticker_cum[active_f];
                    }
                } else {
                    for (active_f, &raw_ti) in active_indices.iter().enumerate() {
                        if let Some(v) = row.values[raw_ti] {
                            flows_row_major[row_offset + active_f] = v;
                            day_mask |= 1u64 << active_f;
                            ticker_abs_flow_sum[active_f] += v.abs();
                            running_ticker_cum[active_f] += v;
                            if !running_ticker_cum[active_f].is_finite() {
                                return Err(EtfParseError::NonFiniteAssets { asset, date });
                            }
                        }
                        ticker_cum_col_major[active_f * d + out_d] = running_ticker_cum[active_f];
                    }
                }
                day_present_masks.push(day_mask);
            }

            let recent_start = d.saturating_sub(5);
            let mut recent_active_mask = 0u64;
            for &m in &day_present_masks[recent_start..] {
                recent_active_mask |= m;
            }

            matrices[asset.index()] = Arc::new(EtfAssetMatrix {
                asset,
                tickers: tickers.into(),
                dates: dates.into_boxed_slice(),
                iso_week_keys: iso_week_keys.into_boxed_slice(),
                month_keys: month_keys.into_boxed_slice(),
                day_totals: day_totals.into_boxed_slice(),
                day_total_present: day_total_present.into_boxed_slice(),
                day_present_masks: day_present_masks.into_boxed_slice(),
                flows_row_major: flows_row_major.into_boxed_slice(),
                ticker_cum_col_major: ticker_cum_col_major.into_boxed_slice(),
                ticker_abs_flow_sum: ticker_abs_flow_sum.into_boxed_slice(),
                recent_active_mask,
                ticker_counts_col_major: OnceLock::new(),
            });
        }

        Ok(Self {
            matrices,
            timestamp: data.updated_at_ms.as_i64(),
        })
    }
}

fn parse_calendar_date(asset: EtfAsset, date: CalendarDate) -> Result<Date, EtfParseError> {
    let invalid = || EtfParseError::InvalidDate {
        asset,
        value: format_smolstr!("{:04}-{:02}-{:02}", date.year, date.month, date.day),
    };
    let month = Month::try_from(date.month).map_err(|_| invalid())?;
    Date::from_calendar_date(i32::from(date.year), month, date.day).map_err(|_| invalid())
}

#[derive(Clone, Debug)]
pub struct EtfWarm {
    pub account_id: SmolStr,
    pub snapshot: Arc<EtfSnapshot>,
    pub config: CryptoEtfConfig,
    pub viewport: EtfViewport,
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfParseError {
    #[error("invalid {asset:?} ETF trading date `{value}`")]
    InvalidDate { asset: EtfAsset, value: SmolStr },
    #[error("duplicate {asset:?} ETF trading date `{date}`")]
    DuplicateDate { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF response exceeds {maximum}-day limit")]
    TooManyRows { asset: EtfAsset, maximum: usize },
    #[error("{asset:?} ETF response exceeds {maximum}-ticker limit")]
    TooManyTickers { asset: EtfAsset, maximum: usize },
    #[error("{asset:?} ETF row column count mismatch on `{date}`")]
    ColumnMismatch { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF total flow became non-finite on `{date}`")]
    NonFiniteTotal { asset: EtfAsset, date: Date },
    #[error("{asset:?} ETF net assets became non-finite on `{date}`")]
    NonFiniteAssets { asset: EtfAsset, date: Date },
}

impl EtfParseError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidDate { .. } => "invalid_date",
            Self::DuplicateDate { .. } => "duplicate_date",
            Self::TooManyRows { .. } => "too_many_rows",
            Self::TooManyTickers { .. } => "too_many_tickers",
            Self::ColumnMismatch { .. } => "column_mismatch",
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => "non_finite",
        }
    }

    pub fn localized_message(&self, lang: &LanguageState) -> SmolStr {
        let tr = lang.translate();
        match self {
            Self::InvalidDate { value, .. } => {
                t!(tr, "error.crypto_etf.invalid_date", value = value.as_str())
            }
            Self::DuplicateDate { date, .. } => t!(
                tr,
                "error.crypto_etf.duplicate_date",
                value = format_header_date(*date)
            ),
            Self::TooManyRows { maximum, .. } => {
                t!(tr, "error.crypto_etf.too_many_rows", maximum = maximum)
            }
            Self::TooManyTickers { maximum, .. } => {
                t!(tr, "error.crypto_etf.too_many_tickers", maximum = maximum)
            }
            Self::ColumnMismatch { .. } => lang.text("error.kytrix.invalid_argument"),
            Self::NonFiniteTotal { .. } | Self::NonFiniteAssets { .. } => {
                lang.text("error.crypto_etf.non_finite")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EtfError {
    #[error("the current account is not entitled to crypto ETF data")]
    EntitlementRequired,
    #[error("the crypto ETF service is unavailable")]
    Unavailable,
    #[error("the crypto ETF request failed: {0}")]
    Service(KytrixError),
    #[error("the crypto ETF stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
    #[error("the crypto ETF payload was invalid: {0}")]
    Parse(#[from] EtfParseError),
}

impl From<KytrixError> for EtfError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for EtfError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl EtfError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
            Self::Parse(parse) => parse.code(),
            Self::StreamClosed(reason) => reason.i18n_key(),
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
            Self::Unavailable => lang.text("error.crypto_etf.stream_unavailable"),
            Self::StreamClosed(reason) => lang.text(reason.i18n_key()),
            Self::Parse(parse) => parse.localized_message(lang),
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
    let raw = lang.text("widget.crypto_etf.logged_out");
    let clean = strip_paragraph_markup(raw.as_str());
    NoticeSpec::new(LocalizedText::literal(clean)).with_icon(Some(IconName::Lock))
}

pub fn empty_data_notice(lang: &LanguageState) -> NoticeSpec {
    NoticeSpec::new(LocalizedText::literal(
        lang.text("error.crypto_etf.no_data"),
    ))
    .with_icon(Some(IconName::Info))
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

fn format_money_with_sign(millions: f64, plus_sign: bool) -> SmolStr {
    if !millions.is_finite() {
        return NOT_A_READING;
    }
    let clean = if millions == 0.0 { 0.0 } else { millions };
    let abs = clean.abs();
    let (scaled, suffix) = if abs >= 1_000_000.0 {
        (abs / 1_000_000.0, b'T')
    } else if abs >= 1_000.0 {
        (abs / 1_000.0, b'B')
    } else {
        (abs, b'M')
    };
    let scaled_cents = (scaled * 100.0).round_ties_even();
    if scaled_cents.is_finite() && scaled_cents < 1e15 {
        let cents = scaled_cents as u64;
        let whole = cents / 100;
        let frac = (cents % 100) as u8;
        let mut buf = [0u8; 32];
        let mut pos = 0usize;
        if clean < 0.0 {
            buf[pos] = b'-';
            pos += 1;
        } else if plus_sign && clean > 0.0 {
            buf[pos] = b'+';
            pos += 1;
        }
        buf[pos] = b'$';
        pos += 1;
        let mut digits = [0u8; 20];
        let mut dlen = 0usize;
        let mut rem = whole;
        loop {
            digits[dlen] = b'0' + (rem % 10) as u8;
            dlen += 1;
            rem /= 10;
            if rem == 0 {
                break;
            }
        }
        for i in (0..dlen).rev() {
            buf[pos] = digits[i];
            pos += 1;
        }
        buf[pos] = b'.';
        buf[pos + 1] = b'0' + (frac / 10);
        buf[pos + 2] = b'0' + (frac % 10);
        buf[pos + 3] = suffix;
        pos += 4;
        if let Ok(s) = std::str::from_utf8(&buf[..pos]) {
            return SmolStr::new(s);
        }
    }
    let suf = suffix as char;
    if clean < 0.0 {
        format_smolstr!("-${scaled:.2}{suf}")
    } else if plus_sign && clean > 0.0 {
        format_smolstr!("+${scaled:.2}{suf}")
    } else {
        format_smolstr!("${scaled:.2}{suf}")
    }
}

pub fn format_money(millions: f64) -> SmolStr {
    format_money_with_sign(millions, false)
}

pub fn format_signed_money(millions: f64) -> SmolStr {
    format_money_with_sign(millions, true)
}

pub fn format_axis_tick(value: f64, step: f64) -> SmolStr {
    if !value.is_finite() {
        return NOT_A_READING;
    }
    let clean = if value.abs() < 1e-9 { 0.0 } else { value };
    let abs = clean.abs();
    if abs >= 1_000_000.0 {
        let scaled = clean / 1_000_000.0;
        return format_compact_suffix(scaled, "T");
    }
    if abs >= 10_000.0 {
        let scaled = clean / 1_000.0;
        return format_compact_suffix(scaled, "B");
    }
    let abs_step = step.abs();
    let precision = if abs_step >= 1.0 {
        0
    } else {
        (-abs_step.log10()).ceil().clamp(1.0, 2.0) as usize
    };
    format_smolstr!("{clean:.precision$}")
}

fn format_compact_suffix(value: f64, suffix: &str) -> SmolStr {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 1e-6 {
        format_smolstr!("{:.0}{suffix}", rounded)
    } else {
        format_smolstr!("{rounded:.1}{suffix}")
    }
}

pub fn format_header_date(date: Date) -> SmolStr {
    let year = date.year();
    if !(0..=9999).contains(&year) {
        return format_smolstr!(
            "{:04}-{:02}-{:02}",
            year,
            u8::from(date.month()),
            date.day()
        );
    }
    let y = year as u16;
    let m = u8::from(date.month());
    let d = date.day();
    let buf = [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + m / 10,
        b'0' + m % 10,
        b'-',
        b'0' + d / 10,
        b'0' + d % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_short_date(date: Date) -> SmolStr {
    let m = u8::from(date.month());
    let d = date.day();
    let buf = [
        b'0' + m / 10,
        b'0' + m % 10,
        b'-',
        b'0' + d / 10,
        b'0' + d % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_month_date(date: Date) -> SmolStr {
    let year = date.year();
    if !(0..=9999).contains(&year) {
        return format_smolstr!("{:04}-{:02}", year, u8::from(date.month()));
    }
    let y = year as u16;
    let m = u8::from(date.month());
    let buf = [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + m / 10,
        b'0' + m % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_week_range(start: Date, end: Date) -> SmolStr {
    let sm = u8::from(start.month());
    let sd = start.day();
    let em = u8::from(end.month());
    let ed = end.day();
    let buf = [
        b'0' + sm / 10,
        b'0' + sm % 10,
        b'-',
        b'0' + sd / 10,
        b'0' + sd % 10,
        b'.',
        b'.',
        b'0' + em / 10,
        b'0' + em % 10,
        b'-',
        b'0' + ed / 10,
        b'0' + ed % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn format_win_rate(pos: u32, present: u32) -> SmolStr {
    if present == 0 {
        return NOT_A_READING;
    }
    let pct = (f64::from(pos) * 100.0) / f64::from(present);
    let tenths_f = (pct * 10.0).round_ties_even();
    if tenths_f.is_finite() && (0.0..=10_000.0).contains(&tenths_f) {
        let tenths = tenths_f as u32;
        let whole = tenths / 10;
        let frac = (tenths % 10) as u8;
        let mut buf = [0u8; 8];
        let mut pos_idx = 0usize;
        if whole >= 100 {
            buf[pos_idx] = b'0' + (whole / 100) as u8;
            pos_idx += 1;
            buf[pos_idx] = b'0' + ((whole / 10) % 10) as u8;
            pos_idx += 1;
            buf[pos_idx] = b'0' + (whole % 10) as u8;
            pos_idx += 1;
        } else if whole >= 10 {
            buf[pos_idx] = b'0' + (whole / 10) as u8;
            pos_idx += 1;
            buf[pos_idx] = b'0' + (whole % 10) as u8;
            pos_idx += 1;
        } else {
            buf[pos_idx] = b'0' + whole as u8;
            pos_idx += 1;
        }
        buf[pos_idx] = b'.';
        buf[pos_idx + 1] = b'0' + frac;
        buf[pos_idx + 2] = b'%';
        pos_idx += 3;
        if let Ok(s) = std::str::from_utf8(&buf[..pos_idx]) {
            return SmolStr::new(s);
        }
    }
    format_smolstr!("{pct:.1}%")
}

pub fn format_updated_time(ts_ms: i64, offset: UtcOffset) -> SmolStr {
    let Some(dt) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ts_ms) * 1_000_000)
        .ok()
        .and_then(|utc| utc.checked_to_offset(offset))
    else {
        return NOT_A_READING;
    };
    let year = dt.year();
    if !(0..=9999).contains(&year) {
        return NOT_A_READING;
    }
    let y = year as u16;
    let month = u8::from(dt.month());
    let day = dt.day();
    let hour = dt.hour();
    let minute = dt.minute();
    let buf = [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + month / 10,
        b'0' + month % 10,
        b'-',
        b'0' + day / 10,
        b'0' + day % 10,
        b' ',
        b'0' + hour / 10,
        b'0' + hour % 10,
        b':',
        b'0' + minute / 10,
        b'0' + minute % 10,
    ];
    SmolStr::new(std::str::from_utf8(&buf).unwrap_or("--"))
}

pub fn flow_caption(lang: &LanguageState, value: f64, name: &str) -> SmolStr {
    let tr = lang.translate();
    if value > 0.0 {
        t!(tr, "widget.crypto_etf.net_inflow", name = name)
    } else if value < 0.0 {
        t!(tr, "widget.crypto_etf.net_outflow", name = name)
    } else {
        t!(tr, "widget.crypto_etf.net_flow", name = name)
    }
}
