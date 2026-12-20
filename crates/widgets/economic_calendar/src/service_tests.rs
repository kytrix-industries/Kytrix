use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        CalendarDate, EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot,
    },
    error::KytrixError,
    memory::InMemoryKytrixHub,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use super::service::*;

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn entitled_session(enabled: bool) -> SessionEntitlements {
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

#[test]
fn live_stream_delivers_snapshots_and_tracks_entitlements() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        hub.set_entitlements(Some(entitled_session(false)));
        let day = CalendarDate {
            year: 2026,
            month: 5,
            day: 14,
        };
        hub.state.write().calendar = Ok(Some(EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: Vec::new(),
            updated_at_ms: UnixMillis::new(1_750_000_000_000).expect("ts"),
        }));

        let mut service = CalendarService::new(hub.clone(), handle, Dispatcher::new());
        service.start_live_stream();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_entitlement_err = false;
        while Instant::now() < deadline {
            for ev in service.drain_stream_events() {
                if matches!(
                    ev,
                    CalendarStreamEvent::Failed(EconomicCalendarError::EntitlementRequired)
                ) {
                    saw_entitlement_err = true;
                }
            }
            if saw_entitlement_err {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_entitlement_err);

        hub.set_entitlements(Some(entitled_session(true)));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_loaded = false;
        while Instant::now() < deadline {
            for ev in service.drain_stream_events() {
                if matches!(ev, CalendarStreamEvent::Loaded(_)) {
                    saw_loaded = true;
                }
            }
            if saw_loaded {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_loaded);
        service.shutdown();
    });
}

#[test]
fn range_cancels_superseded_calls_and_detail_coalesces_duplicates() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let d1 = CalendarDate {
            year: 2026,
            month: 4,
            day: 1,
        };
        let d2 = CalendarDate {
            year: 2026,
            month: 4,
            day: 7,
        };
        let d3 = CalendarDate {
            year: 2026,
            month: 4,
            day: 14,
        };
        {
            let mut st = hub.state.write();
            st.calendar_ranges.insert(
                (d1, d2),
                Ok(EconomicCalendarRange {
                    from: d1,
                    to: d2,
                    events: Vec::new(),
                    fetched_at_ms: UnixMillis::ZERO,
                }),
            );
            st.calendar_ranges.insert(
                (d2, d3),
                Ok(EconomicCalendarRange {
                    from: d2,
                    to: d3,
                    events: Vec::new(),
                    fetched_at_ms: UnixMillis::ZERO,
                }),
            );
            st.calendar_details.insert(
                SmolStr::new_static("ev_cpi"),
                Ok(EconomicCalendarDetail {
                    event_id: SmolStr::new_static("ev_cpi"),
                    series_id: Some(SmolStr::new_static("us_cpi")),
                    description: Some(SmolStr::new_static("Consumer Price Index")),
                    source: Some(SmolStr::new_static("BLS")),
                    source_url: Some(SmolStr::new_static("https://www.bls.gov")),
                    history: Vec::new(),
                }),
            );
        }

        let mut service = CalendarService::new(hub.clone(), handle, Dispatcher::new());

        service.request_range(d1, d2);
        service.request_range(d2, d3);
        assert!(service.is_range_in_flight());

        assert!(service.request_detail(
            SmolStr::new_static("ev_cpi"),
            Some(SmolStr::new_static("us_cpi")),
            Some(36),
            false
        ));
        assert!(!service.request_detail(
            SmolStr::new_static("ev_cpi"),
            Some(SmolStr::new_static("us_cpi")),
            Some(36),
            false
        ));
        assert!(service.is_detail_in_flight());

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut got_range = None;
        let mut got_detail = None;
        while Instant::now() < deadline {
            for done in service.drain_rpc_results() {
                match done.result {
                    CalendarRpcOutput::Range { from, to, result } => {
                        got_range = Some((from, to, result));
                    }
                    CalendarRpcOutput::Detail {
                        event_id, result, ..
                    } => {
                        got_detail = Some((event_id, result));
                    }
                }
            }
            if got_range.is_some() && got_detail.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (rf, rt_to, rres) = got_range.expect("range result");
        assert_eq!((rf, rt_to), (d2, d3));
        assert!(rres.is_ok());

        let (deid, dres) = got_detail.expect("detail result");
        assert_eq!(deid, "ev_cpi");
        assert!(dres.is_ok());
        assert_eq!(hub.state.read().calendar_detail_calls.len(), 1);
        assert!(!service.is_detail_in_flight());

        service.shutdown();
    });
}

#[test]
fn smart_countdown_timer_wakes_only_when_active() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let mut service = CalendarService::new(hub, handle, Dispatcher::new());

        assert!(!service.is_countdown_wake_active());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(service.drain_countdown_ticks(), 0);

        service.set_countdown_wake_active(true);
        assert!(service.is_countdown_wake_active());

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut ticks = 0usize;
        while Instant::now() < deadline {
            ticks += service.drain_countdown_ticks();
            if ticks >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(ticks >= 1);

        service.set_countdown_wake_active(false);
        assert!(!service.is_countdown_wake_active());
        let _ = service.drain_countdown_ticks();
        service.shutdown();

        let err = EconomicCalendarError::Service(KytrixError::NotFound);
        assert_eq!(err.code(), "not_found");
        assert!(!err.is_entitlement_required());
        assert!(EconomicCalendarError::EntitlementRequired.is_entitlement_required());
    });
}
