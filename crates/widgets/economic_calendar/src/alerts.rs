use ahash::AHashSet;
use data_core::time::UnixMillis;
use i18n::{t, translate::Translate};
use kytrix_model::domains::CalendarImportance;
use smol_str::{SmolStr, format_smolstr};
use ui::controls::feedback::{ToastItem, ToastTone};

use crate::{
    clock::format_imminent_badge,
    config::{AlertScope, EconomicCalendarConfig},
    engine::{
        BeatOutcome, CalendarDataset, FilterQuery, IndexedEvent, PinIndex, ReleaseChangeKind,
        SnapshotDiff,
    },
    sound::{CalendarSoundThrottle, CalendarTone},
};

const MAX_DEDUP_ENTRIES: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlertEvaluationOutput {
    pub toast: Option<ToastItem>,
    pub chime: Option<CalendarTone>,
    pub triggered_count: usize,
}

#[derive(Clone, Debug)]
enum TriggerKind {
    PreRelease {
        remaining_ms: i64,
    },
    LiveRelease {
        outcome: BeatOutcome,
        actual: SmolStr,
        forecast: SmolStr,
    },
}

#[derive(Clone, Debug)]
struct TriggeredItem {
    importance: CalendarImportance,
    pinned: bool,
    at_ms: i64,
    label: SmolStr,
    kind: TriggerKind,
}

pub struct AlertEngine {
    initialized: bool,
    fired_pre_release: AHashSet<(SmolStr, u32)>,
    fired_release: AHashSet<(SmolStr, SmolStr)>,
    sound_throttle: CalendarSoundThrottle,
    pin_index: PinIndex,
}

impl Default for AlertEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AlertEngine {
    pub fn new() -> Self {
        Self {
            initialized: false,
            fired_pre_release: AHashSet::new(),
            fired_release: AHashSet::new(),
            sound_throttle: CalendarSoundThrottle::new(),
            pin_index: PinIndex::default(),
        }
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn mark_reconnecting(&mut self) {
        self.initialized = false;
    }

    pub fn reset_all(&mut self) {
        self.initialized = false;
        self.fired_pre_release.clear();
        self.fired_release.clear();
        self.sound_throttle.reset();
    }

    pub fn evaluate(
        &mut self,
        live_store: &CalendarDataset,
        live_initialized: bool,
        diff: Option<&SnapshotDiff>,
        config: &EconomicCalendarConfig,
        search_query: &str,
        now_ms: UnixMillis,
        translate: &Translate,
    ) -> AlertEvaluationOutput {
        if !live_initialized {
            return AlertEvaluationOutput::default();
        }

        let now_i64 = now_ms.as_i64();

        if !self.initialized {
            self.seed_baseline(live_store, config, now_i64);
            self.initialized = true;
            return AlertEvaluationOutput::default();
        }

        self.pin_index.sync(config);

        let mut active_filter: Option<FilterQuery> = None;
        let need_filter = config.alerts.scope == AlertScope::AllMatched;

        let mut triggered: Vec<TriggeredItem> = Vec::new();

        if config.alerts.on_release
            && let Some(snapshot_diff) = diff
        {
            for change in &snapshot_diff.landed_events {
                if !matches!(
                    change.kind,
                    ReleaseChangeKind::ActualLanded | ReleaseChangeKind::ActualRevised
                ) {
                    continue;
                }
                let Some(ev) = live_store.get_by_id(change.event_id.as_str()) else {
                    continue;
                };
                let Some(actual) = ev.raw.actual.as_ref() else {
                    continue;
                };
                let pinned = self
                    .pin_index
                    .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref());
                if need_filter && active_filter.is_none() {
                    active_filter = Some(FilterQuery::from_config(
                        config,
                        search_query,
                        &live_store.extra_countries,
                    ));
                }
                if !event_in_scope(ev, pinned, config, active_filter.as_ref()) {
                    continue;
                }
                let key = (ev.raw.event_id.clone(), actual.display.clone());
                if self.fired_release.insert(key) {
                    let forecast = ev
                        .raw
                        .forecast
                        .as_ref()
                        .map_or_else(|| SmolStr::new_static("--"), |v| v.display.clone());
                    triggered.push(TriggeredItem {
                        importance: ev.raw.importance,
                        pinned,
                        at_ms: ev.at_ms.unwrap_or(now_i64),
                        label: format_event_label(ev),
                        kind: TriggerKind::LiveRelease {
                            outcome: ev.beat_outcome,
                            actual: actual.display.clone(),
                            forecast,
                        },
                    });
                }
            }
        }

        if let Some(lead_minutes) = config.alerts.lead_time.minutes() {
            let lead_ms = i64::from(lead_minutes) * 60_000;
            let cutoff = now_i64.saturating_add(lead_ms);
            let timed = &live_store.timed_events_by_at;
            let start = timed.partition_point(|&(at, _)| at <= now_i64);
            for &(at_ms, ev_idx) in &timed[start..] {
                if at_ms > cutoff {
                    break;
                }
                let ev = &live_store.events[ev_idx];
                if ev.raw.actual.is_some() {
                    continue;
                }
                let remaining_ms = at_ms - now_i64;
                let pinned = self
                    .pin_index
                    .is_pinned(ev.raw.event_id.as_str(), ev.raw.series_id.as_deref());
                if need_filter && active_filter.is_none() {
                    active_filter = Some(FilterQuery::from_config(
                        config,
                        search_query,
                        &live_store.extra_countries,
                    ));
                }
                if !event_in_scope(ev, pinned, config, active_filter.as_ref()) {
                    continue;
                }
                if self
                    .fired_pre_release
                    .insert((ev.raw.event_id.clone(), lead_minutes))
                {
                    triggered.push(TriggeredItem {
                        importance: ev.raw.importance,
                        pinned,
                        at_ms,
                        label: format_event_label(ev),
                        kind: TriggerKind::PreRelease { remaining_ms },
                    });
                }
            }
        }

        self.trim_dedup_sets();

        if triggered.is_empty() {
            return AlertEvaluationOutput::default();
        }

        triggered.sort_by(|a, b| {
            let a_is_release = matches!(a.kind, TriggerKind::LiveRelease { .. });
            let b_is_release = matches!(b.kind, TriggerKind::LiveRelease { .. });
            b_is_release
                .cmp(&a_is_release)
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| b.importance.cmp(&a.importance))
                .then_with(|| a.at_ms.cmp(&b.at_ms))
        });

        let has_release = triggered
            .iter()
            .any(|item| matches!(item.kind, TriggerKind::LiveRelease { .. }));
        let tone = if has_release {
            CalendarTone::LiveRelease
        } else {
            CalendarTone::PreRelease
        };

        let chime =
            (config.alerts.sound_enabled && self.sound_throttle.allows_ms(now_i64)).then_some(tone);

        let toast = config
            .alerts
            .toast_enabled
            .then(|| build_toast(&triggered, translate));

        AlertEvaluationOutput {
            toast,
            chime,
            triggered_count: triggered.len(),
        }
    }

    fn seed_baseline(
        &mut self,
        live_store: &CalendarDataset,
        config: &EconomicCalendarConfig,
        now_i64: i64,
    ) {
        let lead = config.alerts.lead_time.minutes();
        let lead_ms = lead.map_or(0, |m| i64::from(m) * 60_000);
        for ev in &live_store.events {
            if let Some(actual) = ev.raw.actual.as_ref() {
                self.fired_release
                    .insert((ev.raw.event_id.clone(), actual.display.clone()));
            } else if let (Some(lead_min), Some(at_ms)) = (lead, ev.at_ms) {
                let remaining = at_ms - now_i64;
                if remaining > 0 && remaining <= lead_ms {
                    self.fired_pre_release
                        .insert((ev.raw.event_id.clone(), lead_min));
                }
            }
        }
        self.trim_dedup_sets();
    }

    fn trim_dedup_sets(&mut self) {
        if self.fired_pre_release.len() > MAX_DEDUP_ENTRIES {
            self.fired_pre_release.clear();
        }
        if self.fired_release.len() > MAX_DEDUP_ENTRIES {
            self.fired_release.clear();
        }
    }
}

fn format_event_label(ev: &IndexedEvent) -> SmolStr {
    if ev.country_upper.is_empty() {
        ev.raw.name.clone()
    } else {
        format_smolstr!("[{}] {}", ev.country_upper, ev.raw.name)
    }
}

fn event_in_scope(
    ev: &IndexedEvent,
    pinned: bool,
    config: &EconomicCalendarConfig,
    active_filter: Option<&FilterQuery>,
) -> bool {
    match config.alerts.scope {
        AlertScope::HighAndPinned => ev.raw.importance == CalendarImportance::High || pinned,
        AlertScope::PinnedOnly => pinned,
        AlertScope::AllMatched => {
            let Some(query) = active_filter else {
                return true;
            };
            if query.pinned_only && !pinned {
                return false;
            }
            if (query.importances.bits() & ev.importance_bit) == 0 {
                return false;
            }
            if (query.categories.bits() & ev.category_bit) == 0 {
                return false;
            }
            if query.filter_by_countries && !query.country_bitset.contains(ev.country_idx) {
                return false;
            }
            let needle = query.search_query_lower.as_bytes();
            if !needle.is_empty() {
                let hay = ev.search_haystack_lower.as_bytes();
                if needle.len() > hay.len() || !hay.windows(needle.len()).any(|w| w == needle) {
                    return false;
                }
            }
            true
        }
    }
}

fn build_toast(triggered: &[TriggeredItem], translate: &Translate) -> ToastItem {
    let top = &triggered[0];
    if triggered.len() == 1 {
        return match &top.kind {
            TriggerKind::LiveRelease {
                outcome,
                actual,
                forecast,
            } => {
                let tone = match outcome {
                    BeatOutcome::Stronger => ToastTone::Success,
                    BeatOutcome::Weaker => ToastTone::Warning,
                    BeatOutcome::Inline | BeatOutcome::Neutral => ToastTone::Info,
                };
                let title = t!(
                    translate,
                    "widget.economic_calendar.toast_release_title",
                    name = top.label
                );
                let detail = t!(
                    translate,
                    "widget.economic_calendar.toast_release_detail",
                    actual = actual,
                    forecast = forecast
                );
                ToastItem::new(tone, title).detail(detail)
            }
            TriggerKind::PreRelease { remaining_ms } => {
                let dur = format_imminent_badge(*remaining_ms)
                    .unwrap_or_else(|| SmolStr::new_static("1m"));
                let title = t!(
                    translate,
                    "widget.economic_calendar.toast_pre_release_title",
                    name = top.label
                );
                let detail = t!(
                    translate,
                    "widget.economic_calendar.in_countdown",
                    duration = dur
                );
                ToastItem::new(ToastTone::Info, title).detail(detail)
            }
        };
    }

    let count = triggered.len();
    let title = t!(
        translate,
        "widget.economic_calendar.batch_toast_title",
        count = count
    );
    let lead = match &top.kind {
        TriggerKind::LiveRelease { .. } => translate.text("widget.economic_calendar.now"),
        TriggerKind::PreRelease { remaining_ms } => {
            let dur =
                format_imminent_badge(*remaining_ms).unwrap_or_else(|| SmolStr::new_static("1m"));
            t!(
                translate,
                "widget.economic_calendar.in_countdown",
                duration = dur
            )
        }
    };
    let detail = t!(
        translate,
        "widget.economic_calendar.batch_toast_detail",
        lead = lead,
        top = top.label
    );
    ToastItem::new(ToastTone::Info, title).detail(detail)
}
