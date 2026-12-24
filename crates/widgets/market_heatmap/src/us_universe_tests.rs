use std::collections::HashSet;

use market_model::{
    instrument::Instrument,
    venue::{LONGBRIDGE_US, VenueId, VenueRoute},
};
use smol_str::SmolStr;

use crate::us_universe::{
    NASDAQ100_CONSTITUENTS, SP500_CONSTITUENTS, TOP_US_ETFS, UsConstituent, UsGroupId,
    UsUniverseKind, constituents, find_constituent, listing_keys_for, us_equity_route,
};

fn is_valid_us_ticker(symbol: &str) -> bool {
    if symbol.is_empty() || symbol.len() > 12 {
        return false;
    }
    let mut prev_dot = true;
    for b in symbol.bytes() {
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            prev_dot = false;
        } else if b == b'.' && !prev_dot {
            prev_dot = true;
        } else {
            return false;
        }
    }
    !prev_dot
}

fn assert_manifest_invariants(list: &[UsConstituent], universe: UsUniverseKind) {
    assert!(!list.is_empty());
    let mut seen = HashSet::with_capacity(list.len());
    for pair in list.windows(2) {
        assert!(
            pair[0].symbol < pair[1].symbol,
            "universe {:?} not strictly sorted: {} vs {}",
            universe,
            pair[0].symbol,
            pair[1].symbol
        );
    }
    for item in list {
        assert!(
            is_valid_us_ticker(item.symbol),
            "invalid US ticker format {:?} in {:?}",
            item.symbol,
            universe
        );
        assert!(
            seen.insert(item.symbol),
            "duplicate symbol {:?} in {:?}",
            item.symbol,
            universe
        );
        assert!(
            !item.name.trim().is_empty(),
            "empty display name for {:?} in {:?}",
            item.symbol,
            universe
        );
        assert_eq!(find_constituent(universe, item.symbol), Some(item));
    }
}

#[test]
fn sp500_manifest_is_valid_deduplicated_and_covers_all_eleven_gics_sectors() {
    assert_manifest_invariants(SP500_CONSTITUENTS, UsUniverseKind::Sp500);
    assert!(SP500_CONSTITUENTS.len() <= 500);
    assert!(SP500_CONSTITUENTS.len() >= 480);

    let covered_groups: HashSet<UsGroupId> = SP500_CONSTITUENTS.iter().map(|c| c.group).collect();
    for sector in UsGroupId::EQUITY_SECTORS {
        assert!(
            covered_groups.contains(&sector),
            "missing GICS sector {:?} in SP500_CONSTITUENTS",
            sector
        );
    }
    for group in &covered_groups {
        assert!(
            !group.is_etf_category(),
            "unexpected ETF group {:?} in SP500_CONSTITUENTS",
            group
        );
    }

    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "BRK.B").map(|c| c.group),
        Some(UsGroupId::Financials)
    );
    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "brk-b").map(|c| c.symbol),
        Some("BRK.B")
    );
    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "BF.B").map(|c| c.group),
        Some(UsGroupId::ConsumerStaples)
    );
    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "bf-b").map(|c| c.symbol),
        Some("BF.B")
    );
    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "GOOGL").map(|c| c.group),
        Some(UsGroupId::CommunicationServices)
    );
    assert!(find_constituent(UsUniverseKind::Sp500, "GOOG").is_none());
    assert!(find_constituent(UsUniverseKind::Sp500, "FOX").is_none());
    assert!(find_constituent(UsUniverseKind::Sp500, "NWS").is_none());

    for recent in [
        "PLTR", "APP", "COIN", "CRWD", "VST", "CEG", "GEV", "HOOD", "DDOG", "IBKR", "XYZ", "SNDK",
        "RDDT", "LNG", "ROIV",
    ] {
        assert!(
            find_constituent(UsUniverseKind::Sp500, recent).is_some(),
            "expected recent S&P 500 constituent {recent}"
        );
    }
}

#[test]
fn nasdaq100_manifest_is_valid_deduplicated_and_consistent_with_sp500_gics() {
    assert_manifest_invariants(NASDAQ100_CONSTITUENTS, UsUniverseKind::Nasdaq100);
    assert!(NASDAQ100_CONSTITUENTS.len() >= 95 && NASDAQ100_CONSTITUENTS.len() <= 105);

    for item in NASDAQ100_CONSTITUENTS {
        assert!(
            !item.group.is_etf_category(),
            "unexpected ETF group {:?} for {} in NASDAQ100_CONSTITUENTS",
            item.group,
            item.symbol
        );
        if let Some(sp_item) = find_constituent(UsUniverseKind::Sp500, item.symbol) {
            assert_eq!(
                item.group, sp_item.group,
                "GICS sector mismatch between NASDAQ100 and SP500 for {}",
                item.symbol
            );
        }
    }

    assert!(find_constituent(UsUniverseKind::Nasdaq100, "GOOGL").is_some());
    assert!(find_constituent(UsUniverseKind::Nasdaq100, "GOOG").is_none());
    for notable in [
        "AAPL", "MSFT", "NVDA", "AMZN", "PLTR", "MSTR", "APP", "ARM", "ASML", "CEG",
    ] {
        assert!(
            find_constituent(UsUniverseKind::Nasdaq100, notable).is_some(),
            "expected NASDAQ-100 constituent {notable}"
        );
    }
}

#[test]
fn top_us_etfs_has_no_equity_overlap_and_covers_all_etf_categories() {
    assert_manifest_invariants(TOP_US_ETFS, UsUniverseKind::TopEtfs);
    assert!(TOP_US_ETFS.len() >= 45);

    let sp500_symbols: HashSet<&'static str> =
        SP500_CONSTITUENTS.iter().map(|c| c.symbol).collect();
    let ndx_symbols: HashSet<&'static str> =
        NASDAQ100_CONSTITUENTS.iter().map(|c| c.symbol).collect();

    let mut covered_categories = HashSet::new();
    for etf in TOP_US_ETFS {
        assert!(
            !sp500_symbols.contains(etf.symbol),
            "ETF {} overlaps SP500_CONSTITUENTS",
            etf.symbol
        );
        assert!(
            !ndx_symbols.contains(etf.symbol),
            "ETF {} overlaps NASDAQ100_CONSTITUENTS",
            etf.symbol
        );
        assert!(
            etf.group.is_etf_category(),
            "ETF {} assigned non-ETF group {:?}",
            etf.symbol,
            etf.group
        );
        covered_categories.insert(etf.group);
    }

    for category in UsGroupId::ETF_CATEGORIES {
        assert!(
            covered_categories.contains(&category),
            "missing ETF category {:?} in TOP_US_ETFS",
            category
        );
    }

    for core_etf in [
        "SPY", "QQQ", "IWM", "XLK", "TLT", "GLD", "IBIT", "EEM", "TQQQ",
    ] {
        assert!(
            find_constituent(UsUniverseKind::TopEtfs, core_etf).is_some(),
            "expected core US ETF {core_etf}"
        );
    }
}

#[test]
fn lookup_helpers_and_metadata_cover_all_variants_and_reject_invalid_queries() {
    assert_eq!(UsUniverseKind::default(), UsUniverseKind::Sp500);
    assert_eq!(UsUniverseKind::ALL.len(), 3);
    assert_eq!(UsGroupId::EQUITY_SECTORS.len(), 11);
    assert_eq!(UsGroupId::ETF_CATEGORIES.len(), 6);
    assert_eq!(UsGroupId::ALL.len(), 17);

    let mut universe_ids = HashSet::new();
    let mut universe_keys = HashSet::new();
    for universe in UsUniverseKind::ALL {
        assert!(universe_ids.insert(universe.id()));
        assert!(universe_keys.insert(universe.i18n_key()));
        assert!(
            universe
                .i18n_key()
                .starts_with("widget.market_heatmap.universe.")
        );
        assert_eq!(universe.constituents(), constituents(universe));

        let encoded = serde_json::to_string(&universe).expect("serialize universe");
        let decoded: UsUniverseKind = serde_json::from_str(&encoded).expect("deserialize universe");
        assert_eq!(decoded, universe);
    }

    let mut group_ids = HashSet::new();
    let mut group_keys = HashSet::new();
    for group in UsGroupId::ALL {
        assert!(group_ids.insert(group.id()));
        assert!(group_keys.insert(group.i18n_key()));
        assert!(group.i18n_key().starts_with("widget.market_heatmap.group."));
        assert_eq!(UsGroupId::from_id(group.id()), Some(group));

        let encoded = serde_json::to_string(&group).expect("serialize group");
        let decoded: UsGroupId = serde_json::from_str(&encoded).expect("deserialize group");
        assert_eq!(decoded, group);
    }
    assert_eq!(UsGroupId::from_id("unknown"), None);

    assert_eq!(
        find_constituent(UsUniverseKind::Sp500, "  aapl  ").map(|c| c.symbol),
        Some("AAPL")
    );
    for invalid in [
        "",
        "   ",
        ".AAPL",
        "AAPL.",
        "BRK..B",
        "BRK--B",
        "AAPL/USD",
        "AAPL.US",
        "AAAAAAAAAAAAAAAAA",
        "UNKNOWN_TICKER",
    ] {
        assert!(
            find_constituent(UsUniverseKind::Sp500, invalid).is_none(),
            "expected None for invalid query {invalid:?}"
        );
    }
}

#[test]
fn listing_keys_match_longbridge_us_catalog_format() {
    let expected_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    assert_eq!(us_equity_route(), expected_route);

    for universe in UsUniverseKind::ALL {
        let items = constituents(universe);
        let keys = listing_keys_for(universe);
        assert_eq!(keys.len(), items.len());

        let mut seen = HashSet::with_capacity(keys.len());
        for (item, key) in items.iter().zip(keys.iter()) {
            assert_eq!(key.route, expected_route);
            let expected_instrument = Instrument::Spot {
                base: SmolStr::new_static(item.symbol),
                quote: SmolStr::new_static("USD"),
                disambiguator: None,
            };
            assert_eq!(
                key,
                &expected_instrument.listing_key(expected_route.clone())
            );
            assert_eq!(key.symbol.as_str(), format!("{}/USD", item.symbol));
            assert!(seen.insert(key.clone()));
        }
    }

    let sp500_keys = listing_keys_for(UsUniverseKind::Sp500);
    assert!(sp500_keys.iter().any(|k| k.symbol == "BRK.B/USD"));
    assert!(sp500_keys.iter().any(|k| k.symbol == "BF.B/USD"));
    assert!(sp500_keys.iter().any(|k| k.symbol == "AAPL/USD"));

    let etf_keys = listing_keys_for(UsUniverseKind::TopEtfs);
    assert!(etf_keys.iter().any(|k| k.symbol == "SPY/USD"));
    assert!(etf_keys.iter().any(|k| k.symbol == "QQQ/USD"));
}
