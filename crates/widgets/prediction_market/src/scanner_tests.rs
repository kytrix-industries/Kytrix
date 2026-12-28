use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionEventsSort, PredictionOptionSummary, PredictionOracleStatus,
    },
    venue::{HYPERLIQUID_CORE_PERP, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;

use crate::{
    config::{PREDICTION_VENUES, ScannerFilterConfig},
    store::{ScannerStore, VenueScannerStatus},
};

fn make_card(
    venue: VenueId,
    scope: &'static str,
    id: &str,
    title: &str,
    cat: &str,
    prob_bps: Option<i64>,
    vol_24h: Option<i64>,
    chg_bps: Option<i64>,
    liq: Option<i64>,
    spread_bps: Option<i64>,
    oi: Option<i64>,
    end_ms: Option<i64>,
) -> PredictionEventCard {
    PredictionEventCard {
        event: PredictionEventRef {
            route: VenueRoute::new_static(venue, scope),
            event_id: SmolStr::new(id),
        },
        title: SmolStr::new(title),
        category: PredictionCategory {
            key: SmolStr::new(cat),
            label: SmolStr::new(cat),
        },
        tags: vec![SmolStr::new_static("macro")],
        oracle_status: PredictionOracleStatus::Active,
        options: vec![PredictionOptionSummary {
            label: SmolStr::new_static("Yes"),
            probability: prob_bps.map(|v| Decimal::new(v, 4)),
            change_24h: chg_bps.map(|v| Decimal::new(v, 4)),
        }],
        volume: vol_24h.map(|v| Decimal::new(v, 0)),
        volume_24h: vol_24h.map(|v| Decimal::new(v, 0)),
        change_24h: chg_bps.map(|v| Decimal::new(v, 4)),
        best_bid: None,
        best_ask: None,
        spread: spread_bps.map(|v| Decimal::new(v, 4)),
        liquidity: liq.map(|v| Decimal::new(v, 0)),
        open_interest: oi.map(|v| Decimal::new(v, 0)),
        end_time: end_ms.and_then(UnixMillis::new),
    }
}

#[test]
fn scanner_store_sorts_all_7_modes_with_none_last_and_filters_cleanly() {
    let now_ms = 1_700_000_000_000i64;
    let mut store = ScannerStore::new();

    store.set_venue_status(
        VenueId::Kalshi,
        VenueScannerStatus::Disconnected {
            needs_credentials: true,
        },
    );
    store.replace_venue_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![
                make_card(
                    VenueId::Polymarket,
                    POLYMARKET_PREDICT,
                    "e-high-vol",
                    "Fed Rate Cut",
                    "economics",
                    Some(9000),
                    Some(5_000_000),
                    Some(200),
                    Some(400_000),
                    Some(300),
                    Some(800_000),
                    Some(now_ms + 20 * 86_400_000),
                ),
                make_card(
                    VenueId::Polymarket,
                    POLYMARKET_PREDICT,
                    "e-missing",
                    "Missing Metrics Event",
                    "politics",
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ),
            ],
            categories: vec![PredictionCategory {
                key: SmolStr::new_static("economics"),
                label: SmolStr::new_static("Economics"),
            }],
            next_cursor: None,
        },
        now_ms,
    );
    store.replace_venue_page(
        VenueId::Hyperliquid,
        PredictionEventsPage {
            events: vec![make_card(
                VenueId::Hyperliquid,
                HYPERLIQUID_CORE_PERP,
                "e-carry",
                "BTC Above 100k",
                "crypto",
                Some(8500),
                Some(1_000_000),
                Some(-1200),
                Some(900_000),
                Some(100),
                Some(2_000_000),
                Some(now_ms + 5 * 86_400_000),
            )],
            categories: Vec::new(),
            next_cursor: None,
        },
        now_ms,
    );

    assert!(store.has_any_loaded_venue());
    assert!(!store.all_prediction_venues_disconnected());
    assert_eq!(
        store.venue_status(VenueId::Kalshi),
        &VenueScannerStatus::Disconnected {
            needs_credentials: true
        }
    );

    let mut filter = ScannerFilterConfig {
        sort: PredictionEventsSort::Volume24h,
        ..ScannerFilterConfig::default()
    };
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-high-vol"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::Change24h;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::Liquidity;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::EndTime;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(1).unwrap().card.event.event_id,
        "e-high-vol"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::ImpliedApy;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::Spread;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.sort = PredictionEventsSort::OpenInterest;
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );
    assert_eq!(
        store.visible_entry(2).unwrap().card.event.event_id,
        "e-missing"
    );

    filter.search = SmolStr::new_static("btc");
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(store.visible_len(), 1);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-carry"
    );

    filter.search = SmolStr::new_static("");
    filter.venue_filter = Some(VenueId::Polymarket);
    filter.category = Some(SmolStr::new_static("Economics"));
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(store.visible_len(), 1);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-high-vol"
    );
}

#[test]
fn scanner_venue_loading_and_all_failed_transitions() {
    let now_ms = 1_700_000_000_000i64;
    let mut store = ScannerStore::new();
    let filter = ScannerFilterConfig::default();

    for venue in PREDICTION_VENUES {
        assert_eq!(store.venue_status(venue), &VenueScannerStatus::Idle);
    }
    assert!(!store.has_any_loaded_venue());
    assert!(!store.all_prediction_venues_disconnected());

    let v0 = store.version();
    for venue in PREDICTION_VENUES {
        store.set_venue_status(venue, VenueScannerStatus::Loading);
    }
    let v_loading = store.version();
    assert!(v_loading > v0);
    store.set_venue_status(VenueId::Polymarket, VenueScannerStatus::Loading);
    assert_eq!(store.version(), v_loading);
    assert!(!store.has_any_loaded_venue());

    for venue in PREDICTION_VENUES {
        store.set_venue_status(
            venue,
            VenueScannerStatus::Error(SmolStr::new_static("upstream timeout")),
        );
    }
    assert!(!store.has_any_loaded_venue());
    assert!(!store.all_prediction_venues_disconnected());
    assert_eq!(store.visible_len(), 0);
    assert_eq!(
        store.venue_status(VenueId::Polymarket),
        &VenueScannerStatus::Error(SmolStr::new_static("upstream timeout"))
    );

    store.set_venue_status(VenueId::Polymarket, VenueScannerStatus::Loading);
    store.replace_venue_page(
        VenueId::Polymarket,
        PredictionEventsPage {
            events: vec![make_card(
                VenueId::Polymarket,
                POLYMARKET_PREDICT,
                "e-recovered",
                "Recovered Market",
                "macro",
                Some(6200),
                Some(2_000_000),
                Some(150),
                Some(300_000),
                Some(100),
                Some(500_000),
                Some(now_ms + 10 * 86_400_000),
            )],
            categories: Vec::new(),
            next_cursor: None,
        },
        now_ms,
    );
    store.apply_filter_and_sort(&filter, now_ms);
    assert!(store.has_any_loaded_venue());
    assert_eq!(
        store.venue_status(VenueId::Polymarket),
        &VenueScannerStatus::Loaded {
            count: 1,
            updated_at_ms: now_ms,
        }
    );
    assert_eq!(store.visible_len(), 1);

    store.set_venue_status(VenueId::Polymarket, VenueScannerStatus::Loading);
    assert_eq!(store.visible_len(), 1);
    assert_eq!(
        store.visible_entry(0).unwrap().card.event.event_id,
        "e-recovered"
    );

    store.clear_venue(VenueId::Polymarket);
    store.apply_filter_and_sort(&filter, now_ms);
    assert_eq!(store.visible_len(), 0);

    for venue in PREDICTION_VENUES {
        store.set_venue_status(
            venue,
            VenueScannerStatus::Disconnected {
                needs_credentials: false,
            },
        );
    }
    assert!(store.all_prediction_venues_disconnected());
    assert!(!store.has_any_loaded_venue());
}
