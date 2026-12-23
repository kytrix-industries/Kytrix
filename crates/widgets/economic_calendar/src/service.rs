use std::{fmt, sync::Arc, time::Duration};

use data_core::{
    error::LocalizedError as _,
    stream::{StreamCloseReason, StreamEvent, StreamState},
};
use kytrix_model::{
    domains::{
        CalendarDate, EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot,
    },
    error::KytrixError,
    ports::KytrixDataSource,
    session::SessionEntitlements,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::{runtime::Handle, sync::watch, time::MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;
use widget::{
    async_bridge::{ChannelSender, KeyedRpcRunner, RpcCompletion, StreamScope, WidgetChannel},
    services::LanguageState,
    status::{FailureSpec, LocalizedText},
};

const STREAM_EVENT_CAPACITY: usize = 32;
const COUNTDOWN_EVENT_CAPACITY: usize = 4;
const COUNTDOWN_TICK_STEP: Duration = Duration::from_secs(1);
const WAKE_SCHEDULE_HYSTERESIS: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WakeMode {
    Periodic1Hz,
    SleepUntil(tokio::time::Instant),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ServiceSlot {
    LiveStream,
    CountdownTimer,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalendarRpcSlot {
    Range,
    Detail,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalendarRpcOutput {
    Range {
        from: CalendarDate,
        to: CalendarDate,
        result: Result<Arc<EconomicCalendarRange>, KytrixError>,
    },
    Detail {
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        result: Result<Arc<EconomicCalendarDetail>, KytrixError>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalendarStreamEvent {
    Connecting,
    Active,
    Loaded(Arc<EconomicCalendarSnapshot>),
    Failed(EconomicCalendarError),
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum EconomicCalendarError {
    #[error("the current account is not entitled to the economic calendar")]
    EntitlementRequired,
    #[error("the economic calendar service is unavailable")]
    Unavailable,
    #[error("the economic calendar request failed: {0}")]
    Service(KytrixError),
    #[error("the economic calendar stream closed: {0:?}")]
    StreamClosed(StreamCloseReason),
}

impl From<KytrixError> for EconomicCalendarError {
    fn from(error: KytrixError) -> Self {
        match error {
            KytrixError::EntitlementRequired => Self::EntitlementRequired,
            other => Self::Service(other),
        }
    }
}

impl From<StreamCloseReason> for EconomicCalendarError {
    fn from(reason: StreamCloseReason) -> Self {
        match reason {
            StreamCloseReason::Authentication => Self::Service(KytrixError::Authentication),
            StreamCloseReason::EntitlementRequired => Self::EntitlementRequired,
            other => Self::StreamClosed(other),
        }
    }
}

impl EconomicCalendarError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::EntitlementRequired => "entitlement_required",
            Self::Unavailable => "unavailable",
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
            Self::Unavailable => lang.text("error.economic_calendar.stream_unavailable"),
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

pub struct CalendarService {
    data_source: Arc<dyn KytrixDataSource>,
    scope: StreamScope<ServiceSlot>,
    rpc: KeyedRpcRunner<CalendarRpcSlot, CalendarRpcOutput>,
    stream_channel: WidgetChannel<CalendarStreamEvent, (), ()>,
    timer_channel: WidgetChannel<(), (), ()>,
    in_flight_detail: Option<(SmolStr, Option<SmolStr>)>,
    countdown_active: bool,
    wake_tx: Option<watch::Sender<WakeMode>>,
    last_wake_mode: Option<WakeMode>,
}

impl CalendarService {
    pub fn new(
        data_source: Arc<dyn KytrixDataSource>,
        runtime: Handle,
        dispatcher: Dispatcher,
    ) -> Self {
        Self {
            data_source,
            scope: StreamScope::new(runtime.clone()),
            rpc: KeyedRpcRunner::new(runtime, dispatcher.clone()),
            stream_channel: WidgetChannel::new(STREAM_EVENT_CAPACITY, dispatcher.clone()),
            timer_channel: WidgetChannel::new(COUNTDOWN_EVENT_CAPACITY, dispatcher),
            in_flight_detail: None,
            countdown_active: false,
            wake_tx: None,
            last_wake_mode: None,
        }
    }

    pub fn start_live_stream(&mut self) {
        self.stop_live_stream();
        let epoch = self.stream_channel.advance_epoch();
        let sender = self.stream_channel.sender_for_epoch(epoch);
        let data_source = Arc::clone(&self.data_source);
        self.scope
            .start_or_replace(ServiceSlot::LiveStream, move |_epoch, token| async move {
                run_stream_loop(data_source, sender, token).await;
            });
    }

    pub fn stop_live_stream(&mut self) {
        self.scope.stop(&ServiceSlot::LiveStream);
        let _ = self.stream_channel.advance_epoch();
    }

    pub fn set_countdown_wake_active(&mut self, active: bool) {
        if active {
            self.set_next_wake_delay(Some(COUNTDOWN_TICK_STEP));
        } else {
            self.set_next_wake_delay(None);
        }
    }

    pub fn set_next_wake_delay(&mut self, delay: Option<Duration>) {
        let Some(delay) = delay else {
            if self.countdown_active || self.scope.is_active(&ServiceSlot::CountdownTimer) {
                self.countdown_active = false;
                self.wake_tx = None;
                self.last_wake_mode = None;
                self.scope.stop(&ServiceSlot::CountdownTimer);
                let _ = self.timer_channel.advance_epoch();
            }
            return;
        };

        let next_mode = if delay <= Duration::from_millis(1_100) {
            WakeMode::Periodic1Hz
        } else {
            WakeMode::SleepUntil(tokio::time::Instant::now() + delay)
        };

        let task_alive = self.scope.is_active(&ServiceSlot::CountdownTimer);
        if self.countdown_active
            && task_alive
            && let Some(prev) = self.last_wake_mode
        {
            match (prev, next_mode) {
                (WakeMode::Periodic1Hz, WakeMode::Periodic1Hz) => return,
                (WakeMode::SleepUntil(a), WakeMode::SleepUntil(b)) => {
                    let diff = if a >= b { a - b } else { b - a };
                    if diff <= WAKE_SCHEDULE_HYSTERESIS {
                        return;
                    }
                }
                _ => {}
            }
        }

        self.countdown_active = true;
        self.last_wake_mode = Some(next_mode);

        if task_alive
            && let Some(tx) = &self.wake_tx
            && tx.send(next_mode).is_ok()
        {
            return;
        }
        self.start_countdown_timer(next_mode);
    }

    pub fn is_countdown_wake_active(&mut self) -> bool {
        self.countdown_active && self.scope.is_active(&ServiceSlot::CountdownTimer)
    }

    pub fn request_range(&mut self, from: CalendarDate, to: CalendarDate) {
        let data_source = Arc::clone(&self.data_source);
        self.rpc
            .call(CalendarRpcSlot::Range, move |token| async move {
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    res = data_source.fetch_economic_calendar_range(from, to) => res.map(Arc::new),
                };
                CalendarRpcOutput::Range { from, to, result }
            });
    }

    pub fn cancel_range(&mut self) -> bool {
        self.rpc.cancel_slot(&CalendarRpcSlot::Range)
    }

    pub fn request_detail(
        &mut self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
        force: bool,
    ) -> bool {
        let key = (event_id.clone(), series_id.clone());
        if !force
            && self.rpc.is_in_flight(&CalendarRpcSlot::Detail)
            && self.in_flight_detail.as_ref() == Some(&key)
        {
            return false;
        }
        self.in_flight_detail = Some(key);
        let data_source = Arc::clone(&self.data_source);
        self.rpc
            .call(CalendarRpcSlot::Detail, move |token| async move {
                let req_event_id = event_id.clone();
                let req_series_id = series_id.clone();
                let result = tokio::select! {
                    biased;
                    () = token.cancelled() => Err(KytrixError::Cancelled),
                    res = data_source.fetch_economic_calendar_detail(
                        req_event_id,
                        req_series_id,
                        history_limit,
                    ) => res.map(Arc::new),
                };
                CalendarRpcOutput::Detail {
                    event_id,
                    series_id,
                    result,
                }
            });
        true
    }

    pub fn cancel_detail(&mut self) -> bool {
        self.in_flight_detail = None;
        self.rpc.cancel_slot(&CalendarRpcSlot::Detail)
    }

    pub fn is_range_in_flight(&self) -> bool {
        self.rpc.is_in_flight(&CalendarRpcSlot::Range)
    }

    pub fn is_detail_in_flight(&self) -> bool {
        self.rpc.is_in_flight(&CalendarRpcSlot::Detail)
    }

    pub fn drain_stream_events(&mut self) -> Vec<CalendarStreamEvent> {
        self.stream_channel.drain_events()
    }

    pub fn drain_rpc_results(&mut self) -> Vec<RpcCompletion<CalendarRpcSlot, CalendarRpcOutput>> {
        let out = self.rpc.drain();
        for item in &out {
            if item.slot == CalendarRpcSlot::Detail {
                self.in_flight_detail = None;
            }
        }
        out
    }

    pub fn drain_countdown_ticks(&mut self) -> usize {
        self.timer_channel.drain_events().len()
    }

    pub fn stop_all(&mut self) {
        self.countdown_active = false;
        self.wake_tx = None;
        self.last_wake_mode = None;
        self.in_flight_detail = None;
        self.rpc.cancel_all();
        self.scope.stop_all();
        let _ = self.stream_channel.advance_epoch();
        let _ = self.timer_channel.advance_epoch();
    }

    pub fn shutdown(&mut self) {
        self.stop_all();
    }

    fn start_countdown_timer(&mut self, initial: WakeMode) {
        let epoch = self.timer_channel.advance_epoch();
        let sender = self.timer_channel.sender_for_epoch(epoch);
        let (tx, rx) = watch::channel(initial);
        self.wake_tx = Some(tx);
        self.scope.start_or_replace(
            ServiceSlot::CountdownTimer,
            move |_epoch, token| async move {
                run_countdown_timer(sender, rx, token).await;
            },
        );
    }
}

impl Drop for CalendarService {
    fn drop(&mut self) {
        self.rpc.cancel_all();
        self.scope.stop_all();
    }
}

fn entitlement_allowed(rx: &watch::Receiver<Option<SessionEntitlements>>) -> bool {
    rx.borrow()
        .as_ref()
        .is_none_or(|ent| ent.features.economic_calendar)
}

async fn run_countdown_timer(
    sender: ChannelSender<(), (), ()>,
    mut wake_rx: watch::Receiver<WakeMode>,
    token: CancellationToken,
) {
    loop {
        let mode = *wake_rx.borrow_and_update();
        match mode {
            WakeMode::Periodic1Hz => {
                let mut interval = tokio::time::interval(COUNTDOWN_TICK_STEP);
                interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
                interval.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        () = token.cancelled() => return,
                        changed = wake_rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            break;
                        }
                        _ = interval.tick() => {
                            if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) =
                                sender.try_send_event(())
                            {
                                return;
                            }
                        }
                    }
                }
            }
            WakeMode::SleepUntil(deadline) => {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = wake_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                    () = tokio::time::sleep_until(deadline) => {
                        if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) =
                            sender.try_send_event(())
                        {
                            return;
                        }
                        tokio::select! {
                            biased;
                            () = token.cancelled() => return,
                            changed = wake_rx.changed() => {
                                if changed.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn run_stream_loop(
    data_source: Arc<dyn KytrixDataSource>,
    sender: ChannelSender<CalendarStreamEvent, (), ()>,
    token: CancellationToken,
) {
    let mut ent_rx = data_source.subscribe_entitlements();

    loop {
        if !entitlement_allowed(&ent_rx) {
            if sender
                .send_event(CalendarStreamEvent::Failed(
                    EconomicCalendarError::EntitlementRequired,
                ))
                .await
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => return,
                    changed = ent_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if entitlement_allowed(&ent_rx) {
                            break;
                        }
                    }
                }
            }
        }

        if sender
            .send_event(CalendarStreamEvent::Connecting)
            .await
            .is_err()
        {
            return;
        }

        let setup = tokio::select! {
            biased;
            () = token.cancelled() => return,
            result = data_source.subscribe_economic_calendar() => result,
        };

        let mut stream = match setup {
            Ok(stream) => stream,
            Err(error) => {
                let _ = sender
                    .send_event(CalendarStreamEvent::Failed(EconomicCalendarError::from(
                        error,
                    )))
                    .await;
                return;
            }
        };

        if !entitlement_allowed(&ent_rx) {
            continue;
        }

        let mut published_active = false;
        if !handle_stream_state(stream.state(), &sender, &mut published_active).await {
            return;
        }

        loop {
            tokio::select! {
                biased;
                () = token.cancelled() => return,
                changed = ent_rx.changed() => {
                    if changed.is_ok() && !entitlement_allowed(&ent_rx) {
                        break;
                    }
                }
                event = stream.recv() => {
                    match event {
                        None => {
                            let reason = match stream.state() {
                                StreamState::Closed(reason) => reason,
                                _ => StreamCloseReason::Disconnected,
                            };
                            let _ = sender
                                .send_event(CalendarStreamEvent::Failed(
                                    EconomicCalendarError::from(reason),
                                ))
                                .await;
                            return;
                        }
                        Some(StreamEvent::Status(state)) => {
                            if !handle_stream_state(state, &sender, &mut published_active).await {
                                return;
                            }
                        }
                        Some(StreamEvent::GapDetected) => {
                            break;
                        }
                        Some(StreamEvent::Item(snapshot)) => {
                            if sender
                                .send_event(CalendarStreamEvent::Loaded(Arc::new(snapshot)))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn handle_stream_state(
    state: StreamState,
    sender: &ChannelSender<CalendarStreamEvent, (), ()>,
    published_active: &mut bool,
) -> bool {
    match state {
        StreamState::Connecting | StreamState::Reconnecting { .. } | StreamState::Resyncing => {
            *published_active = false;
            sender
                .send_event(CalendarStreamEvent::Connecting)
                .await
                .is_ok()
        }
        StreamState::Live => {
            if !*published_active {
                *published_active = true;
                return sender.send_event(CalendarStreamEvent::Active).await.is_ok();
            }
            true
        }
        StreamState::Closed(reason) => {
            let _ = sender
                .send_event(CalendarStreamEvent::Failed(EconomicCalendarError::from(
                    reason,
                )))
                .await;
            false
        }
    }
}
