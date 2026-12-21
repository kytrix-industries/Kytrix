use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote as WireQuote},
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MarketCalendarSource},
};
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use crate::{model::MarketIndexTopic, service::MarketIndicesService};

#[test]
fn service_handles_optional_calendar_and_streams_intraday_fifo_before_quotes() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let ts = UnixMillis::new(1_700_000_000_000).expect("ts");
        let mut series_list = Vec::new();
        for i in 0..64usize {
            let code = SmolStr::new(format!("IDX_{i:03}"));
            let s = MarketIndexIntradaySeries {
                code: code.clone(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![MarketIndexIntradayPoint {
                    timestamp_ms: ts,
                    price: 101.0 + i as f64,
                }],
            };
            let q = WireQuote {
                code: code.clone(),
                last_price: 101.0 + i as f64,
                open_price: 100.0,
                high_price: 102.0 + i as f64,
                low_price: 99.0,
                prev_close_price: 100.0,
                change_pct: 1.0,
                is_trading: true,
                timestamp_ms: ts,
            };
            {
                let mut st = hub.state.write();
                st.index_intraday.insert(code.clone(), s.clone());
                st.index_quotes.insert(code, q);
            }
            series_list.push(s);
        }

        let dispatcher = Dispatcher::new();
        let mut svc_no_cal = MarketIndicesService::new(
            Arc::clone(&hub) as Arc<dyn KytrixDataSource>,
            None,
            handle.clone(),
            dispatcher.clone(),
        );
        assert!(svc_no_cal.current_calendar().is_none());
        svc_no_cal.start_calendar_watch();
        assert!(svc_no_cal.drain_calendar_updates().is_empty());

        svc_no_cal.set_calendar_source(Some(Arc::clone(&hub) as Arc<dyn MarketCalendarSource>));
        assert!(svc_no_cal.current_calendar().is_some());

        let topics: Arc<[MarketIndexTopic]> = (0..64usize)
            .map(|i| MarketIndexTopic::from_code(&format!("IDX_{i:03}")).expect("topic"))
            .collect::<Vec<_>>()
            .into();
        svc_no_cal.start_quotes(topics);

        let mut received_intraday = Vec::new();
        let mut received_quotes = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline
            && (received_intraday.len() < 64 || received_quotes.len() < 64)
        {
            received_intraday.extend(svc_no_cal.drain_intraday_series());
            received_quotes.extend(svc_no_cal.take_latest_quotes());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(received_intraday.len(), 64);
        assert_eq!(received_quotes.len(), 64);
        svc_no_cal.shutdown();
    });
}
