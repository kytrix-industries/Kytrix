use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        CalendarCategory, CalendarDate, CalendarEvent, CalendarHistoryPoint, CalendarImportance,
        CalendarMetricValue, CalendarPolarity, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_economic_calendar::{
    clock::{CalendarClock, ManualCalendarClock, add_days_clamped, event_utc_ms},
    config::EconomicCalendarConfig,
    sound::{CalendarSoundPlayer, CalendarTone},
    widget::EconomicCalendarWidget,
};

pub fn date(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

pub fn metric(display: &str, numeric: Option<f64>, unit: Option<&str>) -> CalendarMetricValue {
    CalendarMetricValue {
        display: SmolStr::new(display),
        numeric,
        unit: unit.map(SmolStr::new),
    }
}

pub struct FakeSoundPlayer {
    pre_release_count: AtomicU64,
    live_release_count: AtomicU64,
    tones: Mutex<Vec<CalendarTone>>,
}

impl Default for FakeSoundPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSoundPlayer {
    pub fn new() -> Self {
        Self {
            pre_release_count: AtomicU64::new(0),
            live_release_count: AtomicU64::new(0),
            tones: Mutex::new(Vec::new()),
        }
    }

    pub fn pre_release_count(&self) -> u64 {
        self.pre_release_count.load(Ordering::Acquire)
    }

    pub fn live_release_count(&self) -> u64 {
        self.live_release_count.load(Ordering::Acquire)
    }

    pub fn total_count(&self) -> u64 {
        self.pre_release_count() + self.live_release_count()
    }

    pub fn clear(&self) {
        self.pre_release_count.store(0, Ordering::Release);
        self.live_release_count.store(0, Ordering::Release);
        self.tones.lock().expect("tones lock").clear();
    }
}

impl CalendarSoundPlayer for FakeSoundPlayer {
    fn play_pre_release(&self) {
        self.pre_release_count.fetch_add(1, Ordering::AcqRel);
        self.tones
            .lock()
            .expect("tones lock")
            .push(CalendarTone::PreRelease);
    }

    fn play_live_release(&self) {
        self.live_release_count.fetch_add(1, Ordering::AcqRel);
        self.tones
            .lock()
            .expect("tones lock")
            .push(CalendarTone::LiveRelease);
    }
}

pub fn entitled_session(enabled: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: enabled,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            pentagon_pizza_index: true,
            shipping_chokepoints: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

pub struct EventBuilder {
    pub event: CalendarEvent,
}

impl EventBuilder {
    pub fn new(id: &str, day: CalendarDate, seconds_of_day: Option<u32>, name: &str) -> Self {
        Self {
            event: CalendarEvent {
                event_id: SmolStr::new(id),
                series_id: Some(format_smolstr!("ser_{id}")),
                date: day,
                seconds_of_day,
                country_code: SmolStr::new_static("US"),
                currency: Some(SmolStr::new_static("USD")),
                category: CalendarCategory::Inflation,
                name: SmolStr::new(name),
                importance: CalendarImportance::High,
                reference: Some(SmolStr::new_static("May")),
                actual: None,
                forecast: Some(metric("3.1%", Some(3.1), Some("%"))),
                previous: Some(metric("3.0%", Some(3.0), Some("%"))),
                revised_previous: None,
                polarity: CalendarPolarity::HigherIsStronger,
            },
        }
    }

    pub fn series(mut self, sid: Option<&str>) -> Self {
        self.event.series_id = sid.map(SmolStr::new);
        self
    }

    pub fn country(mut self, cc: &str, cur: Option<&str>) -> Self {
        self.event.country_code = SmolStr::new(cc);
        self.event.currency = cur.map(SmolStr::new);
        self
    }

    pub fn category(mut self, cat: CalendarCategory) -> Self {
        self.event.category = cat;
        self
    }

    pub fn importance(mut self, imp: CalendarImportance) -> Self {
        self.event.importance = imp;
        self
    }

    pub fn polarity(mut self, polarity: CalendarPolarity) -> Self {
        self.event.polarity = polarity;
        self
    }

    pub fn actual(mut self, val: Option<CalendarMetricValue>) -> Self {
        self.event.actual = val;
        self
    }

    pub fn forecast(mut self, val: Option<CalendarMetricValue>) -> Self {
        self.event.forecast = val;
        self
    }

    pub fn previous(mut self, val: Option<CalendarMetricValue>) -> Self {
        self.event.previous = val;
        self
    }

    pub fn revised_previous(mut self, val: Option<CalendarMetricValue>) -> Self {
        self.event.revised_previous = val;
        self
    }

    pub fn build(self) -> CalendarEvent {
        self.event
    }
}

pub fn make_4k_events(today: CalendarDate) -> Vec<CalendarEvent> {
    let countries = [
        ("US", "USD"),
        ("EU", "EUR"),
        ("GB", "GBP"),
        ("JP", "JPY"),
        ("CN", "CNY"),
        ("CA", "CAD"),
        ("AU", "AUD"),
        ("CH", "CHF"),
    ];
    let categories = [
        CalendarCategory::Inflation,
        CalendarCategory::Employment,
        CalendarCategory::CentralBank,
        CalendarCategory::Growth,
        CalendarCategory::Manufacturing,
        CalendarCategory::Consumer,
        CalendarCategory::Trade,
        CalendarCategory::Housing,
    ];
    let importances = [
        CalendarImportance::High,
        CalendarImportance::Medium,
        CalendarImportance::Low,
        CalendarImportance::Unspecified,
    ];
    let names = [
        "Core CPI MoM",
        "Nonfarm Payrolls",
        "GDP QoQ Advance",
        "Manufacturing PMI",
        "Retail Sales MoM",
        "Trade Balance",
        "Policy Rate Decision",
        "Housing Starts",
    ];

    let week_start = add_days_clamped(today, -2);
    let mut events = Vec::with_capacity(4_096);
    for i in 0..4_096usize {
        let day_offset = (i % 7) as i64;
        let ev_day = add_days_clamped(week_start, day_offset);
        let (cc, cur) = countries[i % countries.len()];
        let cat = categories[(i / 3) % categories.len()];
        let imp = importances[i % importances.len()];
        let base_name = names[(i / 5) % names.len()];

        let secs = if i % 64 == 0 {
            None
        } else if ev_day == today {
            let slot = i / 7;
            if slot % 5 == 0 {
                Some(10 * 3_600 + ((slot * 60) as u32 % 3_600))
            } else if slot % 5 == 1 {
                Some(12 * 3_600 + 720 + ((slot * 37) as u32 % 1_800))
            } else {
                Some(14 * 3_600 + ((slot * 53) as u32 % 28_800))
            }
        } else {
            Some(((i * 97) as u32 % 82_800) + 1_800)
        };

        let is_past_today = ev_day == today && secs.is_some_and(|s| s < 12 * 3_600);
        let is_past_day = ev_day < today;
        let actual = if is_past_day || is_past_today {
            let v = 2.0 + ((i % 25) as f64) * 0.1;
            Some(metric(&format!("{v:.1}%"), Some(v), Some("%")))
        } else {
            None
        };
        let fc_val = 2.0 + (((i + 3) % 25) as f64) * 0.1;
        let prev_val = 1.9 + (((i + 1) % 25) as f64) * 0.1;

        events.push(CalendarEvent {
            event_id: format_smolstr!("ev_{i:04}"),
            series_id: Some(format_smolstr!("ser_{:03}", i % 256)),
            date: ev_day,
            seconds_of_day: secs,
            country_code: SmolStr::new_static(cc),
            currency: Some(SmolStr::new_static(cur)),
            category: cat,
            name: format_smolstr!("{base_name} #{i:04}"),
            importance: imp,
            reference: Some(SmolStr::new_static("May")),
            actual,
            forecast: Some(metric(&format!("{fc_val:.1}%"), Some(fc_val), Some("%"))),
            previous: Some(metric(
                &format!("{prev_val:.1}%"),
                Some(prev_val),
                Some("%"),
            )),
            revised_previous: (i % 19 == 0).then(|| {
                let rv = prev_val - 0.1;
                metric(&format!("{rv:.1}%"), Some(rv), Some("%"))
            }),
            polarity: match i % 3 {
                0 => CalendarPolarity::HigherIsStronger,
                1 => CalendarPolarity::LowerIsStronger,
                _ => CalendarPolarity::Neutral,
            },
        });
    }
    events
}

pub fn make_history_points(count: usize, latest: CalendarDate) -> Vec<CalendarHistoryPoint> {
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let rev_idx = count - 1 - idx;
        let d = add_days_clamped(latest, -(rev_idx as i64 * 30));
        let fc = 2.8 + ((idx % 7) as f64) * 0.15;
        let act = fc + (((idx as i64 % 5) - 2) as f64) * 0.1;
        let prev = fc - 0.1;
        out.push(CalendarHistoryPoint {
            date: d,
            reference: Some(format_smolstr!("P{idx:02}")),
            actual: Some(metric(&format!("{act:.2}%"), Some(act), Some("%"))),
            forecast: Some(metric(&format!("{fc:.2}%"), Some(fc), Some("%"))),
            previous: Some(metric(&format!("{prev:.2}%"), Some(prev), Some("%"))),
        });
    }
    out
}

pub fn make_detail(
    event_id: &str,
    series_id: Option<&str>,
    latest: CalendarDate,
    history_count: usize,
) -> EconomicCalendarDetail {
    EconomicCalendarDetail {
        event_id: SmolStr::new(event_id),
        series_id: series_id.map(SmolStr::new),
        description: Some(SmolStr::new_static(
            "Measures the change in the price of goods and services excluding food and energy.",
        )),
        source: Some(SmolStr::new_static("U.S. Bureau of Labor Statistics")),
        source_url: Some(SmolStr::new_static("https://www.bls.gov/cpi")),
        history: make_history_points(history_count, latest),
    }
}

pub fn default_today() -> CalendarDate {
    date(2026, 5, 13)
}

pub fn default_now_ms(today: CalendarDate) -> UnixMillis {
    ts(event_utc_ms(today, Some(12 * 3_600)).expect("valid event ms"))
}

pub fn week_bounds(today: CalendarDate) -> (CalendarDate, CalendarDate) {
    (add_days_clamped(today, -2), add_days_clamped(today, 4))
}

pub fn setup_hub(snapshot: Option<EconomicCalendarSnapshot>) -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(true)));
    hub.state.write().calendar = Ok(snapshot);
    hub
}

pub fn push_live_snapshot(hub: &InMemoryKytrixHub, snapshot: EconomicCalendarSnapshot) {
    let mut st = hub.state.write();
    st.calendar = Ok(Some(snapshot.clone()));
    for prod in &st.calendar_producers {
        let _ = prod.try_push(snapshot.clone());
    }
}

pub fn seed_range(
    hub: &InMemoryKytrixHub,
    from: CalendarDate,
    to: CalendarDate,
    events: Vec<CalendarEvent>,
    fetched_at_ms: UnixMillis,
) {
    hub.state.write().calendar_ranges.insert(
        (from, to),
        Ok(EconomicCalendarRange {
            from,
            to,
            events,
            fetched_at_ms,
        }),
    );
}

pub fn seed_detail(hub: &InMemoryKytrixHub, key: &str, detail: EconomicCalendarDetail) {
    hub.state
        .write()
        .calendar_details
        .insert(SmolStr::new(key), Ok(detail));
}

pub fn make_calendar_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualCalendarClock>,
    sound: Arc<FakeSoundPlayer>,
    config: EconomicCalendarConfig,
    size: (f32, f32),
    account_id: Option<&str>,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register economic_calendar");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("CalendarTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let acct = account_id.map(SmolStr::new);
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(acct);
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(Arc::clone(&clock) as Arc<dyn CalendarClock>);
            services.insert::<dyn CalendarSoundPlayer>(
                Arc::clone(&sound) as Arc<dyn CalendarSoundPlayer>
            );
        },
    )
}

pub fn widget_ref(h: &WidgetHarness) -> &EconomicCalendarWidget {
    h.manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(&h.primary_pane)
        .expect("economic_calendar widget mounted")
}

pub fn wait_until_loaded(h: &mut WidgetHarness) {
    h.pump_until(Duration::from_secs(3), |harness| {
        widget_ref(harness).engine().live_initialized
    });
    h.pump_until_idle(60);
}
