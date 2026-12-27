use std::{sync::Arc, time::Duration};

use data_core::{stream::StreamCloseReason, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::{
    domains::{
        AsciiCode8, AsciiCode16, FiniteF64, LocalizedLabel, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexQuote, MarketIndicesCatalog,
    },
    error::KytrixError,
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MarketCalendarSource},
};
use smol_str::SmolStr;
use ui::{reactive::ReactiveRuntime, runtime::types::Dispatcher};
use widget::services::LanguageState;

use crate::service::{MarketIndicesService, ServiceError, ServiceEvent};

fn sample_catalog() -> MarketIndicesCatalog {
    MarketIndicesCatalog {
        revision: 1,
        categories: vec![MarketIndexCategory {
            code: SmolStr::new_static("us"),
            name: LocalizedLabel {
                en: SmolStr::new_static("US"),
                zh: SmolStr::new_static("美股"),
            },
        }],
        indices: vec![MarketIndexDefinition {
            code: SmolStr::new_static("SPX"),
            category: SmolStr::new_static("us"),
            name: LocalizedLabel {
                en: SmolStr::new_static("S&P 500"),
                zh: SmolStr::new_static("标普500"),
            },
            asset_class: MarketIndexAssetClass::EquityIndex,
            price_decimals: 2,
            market_id: Some(AsciiCode16::new_static("XNYS")),
            currency: Some(AsciiCode8::new_static("USD")),
            featured: true,
        }],
    }
}

#[test]
fn service_error_localizes_via_localized_error_keys() {
    let mut rt = ReactiveRuntime::new();
    let tr = Translate::new(embedded(), Locale::En);
    let lang = LanguageState::new(&mut rt, tr);

    let err = ServiceError::Service(KytrixError::Timeout);
    let spec = err.to_failure_spec(&lang);
    assert_eq!(spec.code, "service");
    assert!(spec.retry_enabled);
    assert!(!spec.message.resolve(&lang).is_empty());

    let closed = ServiceError::StreamClosed(StreamCloseReason::Disconnected);
    let spec2 = closed.to_failure_spec(&lang);
    assert_eq!(spec2.code, "stream_closed");
    assert!(!spec2.message.resolve(&lang).is_empty());
}

#[test]
fn service_streams_catalog_quotes_gap_and_on_demand_countdown() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().market_indices_catalog = Ok(Some(sample_catalog()));
    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: FiniteF64::new(5500.0).expect("finite"),
        open_price: FiniteF64::new(5490.0).expect("finite"),
        high_price: FiniteF64::new(5510.0).expect("finite"),
        low_price: FiniteF64::new(5480.0).expect("finite"),
        prev_close_price: FiniteF64::new(5485.0).expect("finite"),
        change_pct: FiniteF64::new(0.27).expect("finite"),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_000_000).expect("ts"),
    });

    let source: Arc<dyn KytrixDataSource> = Arc::clone(&hub) as Arc<dyn KytrixDataSource>;
    let cal: Arc<dyn MarketCalendarSource> = Arc::clone(&hub) as Arc<dyn MarketCalendarSource>;
    let mut service = MarketIndicesService::new(rt.handle().clone(), Dispatcher::new());
    let mut events = Vec::new();

    rt.block_on(async {
        service.start_entitlements(Arc::clone(&source));
        service.start_calendar(Arc::clone(&cal));
        service.start_catalog(Arc::clone(&source));
        service.start_quotes(Arc::clone(&source), vec![SmolStr::new_static("SPX")], false);
        tokio::time::sleep(Duration::from_millis(30)).await;
    });

    service.drain_events(64, &mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServiceEvent::CatalogSnapshot(_)))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServiceEvent::QuoteUpdate(q) if q.code == "SPX"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServiceEvent::CalendarUpdated(_)))
    );

    for sub in &hub.state.read().index_producers {
        sub.producer.mark_gap();
    }
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
    });
    service.drain_events(64, &mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServiceEvent::QuotesGapDetected))
    );

    service.restart_quotes(Arc::clone(&source));
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
    });
    hub.publish_market_index_quote(MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: FiniteF64::new(5525.0).expect("finite"),
        open_price: FiniteF64::new(5490.0).expect("finite"),
        high_price: FiniteF64::new(5525.0).expect("finite"),
        low_price: FiniteF64::new(5480.0).expect("finite"),
        prev_close_price: FiniteF64::new(5485.0).expect("finite"),
        change_pct: FiniteF64::new(0.73).expect("finite"),
        is_trading: true,
        timestamp_ms: UnixMillis::new(1_700_000_010_000).expect("ts"),
    });
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
    });
    service.drain_events(64, &mut events);
    assert!(events.iter().any(
        |e| matches!(e, ServiceEvent::QuoteUpdate(q) if (q.last_price.get() - 5525.0).abs() < 1e-6)
    ));

    assert!(!service.is_countdown_active());
    service.set_countdown_active(true);
    assert!(service.is_countdown_active());
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(1_150)).await;
    });
    service.drain_events(64, &mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ServiceEvent::CountdownTick))
    );
    service.set_countdown_active(false);
    assert!(!service.is_countdown_active());

    service.stop_all();
    assert!(!service.is_quotes_running());
    assert!(!service.is_catalog_running());
}
