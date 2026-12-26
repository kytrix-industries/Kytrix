use data_core::decimal::Decimal;
use market_model::{
    instrument::{
        CatalogSnapshot, ContractDate, Instrument, ListingInfo, ListingStatus, OptionKind,
        QuantityKind,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, ScopeDescriptor, VenueId, VenueMask,
        VenueRoute,
    },
};
use smol_str::SmolStr;

use crate::{
    config::{AssetClassPreference, CryptoSpotVenue, XFeedMarketConfig},
    entities::{
        MAX_ROW_CHIPS, PostEntity, STOPWORDS, SpotAssetClass, SpotCatalogIndex,
        extract_post_entities, is_stopword,
    },
};

fn spot_listing(
    venue: VenueId,
    scope: &'static str,
    base: &str,
    quote: &str,
    status: ListingStatus,
    caps: CapabilitySet,
) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    let key = instrument.listing_key(route);
    ListingInfo {
        key,
        instrument,
        status,
        description: None,
        native_symbol: SmolStr::new(format!("{base}{quote}")),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: caps,
    }
}

fn perp_listing(venue: VenueId, scope: &'static str, base: &str, quote: &str) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(quote),
    };
    let key = instrument.listing_key(route);
    ListingInfo {
        key,
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(format!("{base}{quote}")),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY.with(CapabilityId::Tickers),
    }
}

#[test]
fn stopwords_table_is_strictly_sorted_and_unique() {
    for win in STOPWORDS.windows(2) {
        assert!(
            win[0] < win[1],
            "STOPWORDS out of order: {:?} >= {:?}",
            win[0],
            win[1]
        );
    }
    assert!(is_stopword("FED"));
    assert!(is_stopword("BREAKING"));
    assert!(is_stopword("ETF"));
    assert!(!is_stopword("BTC"));
    assert!(!is_stopword("NVDA"));
    assert!(!is_stopword("HYPE"));
    assert!(!is_stopword("COIN"));
    assert!(!is_stopword("LINK"));
}

#[test]
fn spot_catalog_index_rejects_derivatives_halted_and_disconnected_venues() {
    let tickers = CapabilitySet::EMPTY.with(CapabilityId::Tickers);
    let no_tickers = CapabilitySet::EMPTY.with(CapabilityId::OrderBook);

    let fut_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let fut_inst = Instrument::Future {
        base: SmolStr::new_static("FUTONLY"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 6, 26).expect("date"),
    };
    let opt_inst = Instrument::Option {
        base: SmolStr::new_static("OPTONLY"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 6, 26).expect("date"),
        strike: Decimal::new(100_000, 0),
        option_kind: OptionKind::Call,
    };

    let listings = vec![
        spot_listing(
            VenueId::Binance,
            BINANCE_SPOT,
            "BTC",
            "USDC",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Binance,
            BINANCE_SPOT,
            "BTC",
            "USDT",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Okx,
            OKX_SPOT,
            "BTC",
            "USDT",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Hyperliquid,
            HYPERLIQUID_CORE_SPOT,
            "HYPE",
            "USDC",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Binance,
            BINANCE_SPOT,
            "HALTED",
            "USDT",
            ListingStatus::Halted,
            tickers,
        ),
        spot_listing(
            VenueId::Binance,
            BINANCE_SPOT,
            "NOTICK",
            "USDT",
            ListingStatus::Trading,
            no_tickers,
        ),
        perp_listing(VenueId::Binance, BINANCE_USD_M_PERP, "PERPONLY", "USDT"),
        perp_listing(
            VenueId::Hyperliquid,
            HYPERLIQUID_CORE_PERP,
            "HLPERP",
            "USDC",
        ),
        ListingInfo {
            key: fut_inst.listing_key(fut_route.clone()),
            instrument: fut_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("FUTONLY"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 4),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: tickers,
        },
        ListingInfo {
            key: opt_inst.listing_key(fut_route),
            instrument: opt_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("OPTONLY"),
            price_tick: Decimal::new(1, 2),
            qty_step: Decimal::new(1, 4),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: tickers,
        },
        spot_listing(
            VenueId::Longbridge,
            LONGBRIDGE_US,
            "NVDA",
            "USD",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Longbridge,
            LONGBRIDGE_US,
            "SOL",
            "USD",
            ListingStatus::Trading,
            tickers,
        ),
        spot_listing(
            VenueId::Binance,
            BINANCE_SPOT,
            "SOL",
            "USDT",
            ListingStatus::Trading,
            tickers,
        ),
    ];

    let snap = CatalogSnapshot::new(
        2,
        vec![ScopeDescriptor {
            route: VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            capabilities: tickers,
            has_catalog: true,
        }],
        listings,
    );

    let connected = VenueMask::from_slice(&[VenueId::Binance, VenueId::Okx, VenueId::Longbridge]);
    let mut cfg = XFeedMarketConfig::default();
    let idx = SpotCatalogIndex::build(&snap, connected, &cfg, 10);

    let btc = idx.resolve("BTC").expect("BTC");
    assert_eq!(btc.venue, VenueId::Binance);
    assert_eq!(btc.quote_currency.as_str(), "USDT");
    assert_eq!(btc.asset_class, SpotAssetClass::CryptoSpot);

    assert!(idx.resolve("HYPE").is_none());
    assert!(idx.resolve("HALTED").is_none());
    assert!(idx.resolve("NOTICK").is_none());
    assert!(idx.resolve("PERPONLY").is_none());
    assert!(idx.resolve("HLPERP").is_none());
    assert!(idx.resolve("FUTONLY").is_none());
    assert!(idx.resolve("OPTONLY").is_none());

    let nvda = idx.resolve("NVDA").expect("NVDA");
    assert_eq!(nvda.venue, VenueId::Longbridge);
    assert_eq!(nvda.asset_class, SpotAssetClass::UsEquitySpot);

    assert_eq!(idx.resolve("SOL").expect("SOL").venue, VenueId::Binance);

    cfg.asset_class_preference = AssetClassPreference::EquitiesFirst;
    let idx_eq = SpotCatalogIndex::build(&snap, connected, &cfg, 11);
    assert_eq!(
        idx_eq.resolve("SOL").expect("SOL").venue,
        VenueId::Longbridge
    );

    cfg.move_crypto_venue_up(CryptoSpotVenue::Okx);
    let idx_okx = SpotCatalogIndex::build(&snap, connected, &cfg, 12);
    assert_eq!(idx_okx.resolve("BTC").expect("BTC").venue, VenueId::Okx);

    let connected_no_lb = VenueMask::from_slice(&[VenueId::Binance, VenueId::Okx]);
    let idx_no_eq = SpotCatalogIndex::build(&snap, connected_no_lb, &cfg, 13);
    assert!(idx_no_eq.resolve("NVDA").is_none());
}

#[test]
fn dual_track_extractor_handles_cashtags_hashtags_allcaps_urls_and_overflow() {
    let tickers = CapabilitySet::EMPTY.with(CapabilityId::Tickers);
    let snap = CatalogSnapshot::new(
        1,
        vec![],
        vec![
            spot_listing(
                VenueId::Binance,
                BINANCE_SPOT,
                "BTC",
                "USDT",
                ListingStatus::Trading,
                tickers,
            ),
            spot_listing(
                VenueId::Binance,
                BINANCE_SPOT,
                "ETH",
                "USDT",
                ListingStatus::Trading,
                tickers,
            ),
            spot_listing(
                VenueId::Binance,
                BINANCE_SPOT,
                "SOL",
                "USDT",
                ListingStatus::Trading,
                tickers,
            ),
            spot_listing(
                VenueId::Longbridge,
                LONGBRIDGE_US,
                "NVDA",
                "USD",
                ListingStatus::Trading,
                tickers,
            ),
            spot_listing(
                VenueId::Binance,
                BINANCE_SPOT,
                "FED",
                "USDT",
                ListingStatus::Trading,
                tickers,
            ),
        ],
    );
    let connected = VenueMask::from_slice(&[VenueId::Binance, VenueId::Longbridge]);
    let idx = SpotCatalogIndex::build(&snap, connected, &XFeedMarketConfig::default(), 1);

    let text = "BREAKING: FED watches $btc and ETH while @BTC_WHALE links https://x.com/NVDA/status/1 #Crypto #crypto $UNLISTED $100K NVDA SOL $FED";
    let res = extract_post_entities(text, &idx);

    assert_eq!(
        res.primary_ticker.as_ref().map(|t| t.symbol.as_str()),
        Some("BTC")
    );
    assert_eq!(res.chips.len(), MAX_ROW_CHIPS);
    assert_eq!(res.overflow_count, 1);

    assert!(matches!(&res.chips[0], PostEntity::SpotTicker(t) if t.symbol == "BTC"));
    assert!(matches!(&res.chips[1], PostEntity::SpotTicker(t) if t.symbol == "ETH"));
    assert!(matches!(&res.chips[2], PostEntity::Hashtag(h) if h == "Crypto"));
    assert!(matches!(&res.chips[3], PostEntity::Cashtag(c) if c == "UNLISTED"));
    assert!(matches!(&res.chips[4], PostEntity::SpotTicker(t) if t.symbol == "NVDA"));
    assert!(matches!(&res.chips[5], PostEntity::SpotTicker(t) if t.symbol == "SOL"));

    let bare_stop = extract_post_entities("FED AND BREAKING NEWS", &idx);
    assert!(bare_stop.is_empty());

    let explicit_stop = extract_post_entities("Explicit $FED cashtag still resolves", &idx);
    assert!(matches!(
        explicit_stop.chips.first(),
        Some(PostEntity::SpotTicker(t)) if t.symbol == "FED"
    ));
}
