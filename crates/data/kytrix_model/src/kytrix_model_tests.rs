use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
};

use bytes::Bytes;
use data_core::{
    address::{EvmAddress, SolanaAddress, WalletAddress},
    decimal::Decimal,
    error::LocalizedError,
    stream::{PushOutcome, StreamEvent, StreamState},
    time::UnixMillis,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;

use crate::{
    domains::{
        AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent,
        CalendarEventMetrics, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue,
        CalendarPolarity, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoEtfSnapshot, CryptoFearAndGreedSeries, DEFAULT_CALENDAR_HISTORY_LIMIT,
        EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot, EtfAsset,
        EtfAssetTable, EtfFlowRow, FearAndGreedHistoryPoint, FearAndGreedSnapshot, FiniteF64,
        LocalizedLabel, MAX_CALENDAR_HISTORY_LIMIT, MAX_CALENDAR_RANGE_DAYS,
        MAX_INDEX_CURRENCY_LEN, MAX_INDEX_INTRADAY_POINTS, MAX_INDEX_MARKET_ID_LEN,
        MAX_INDEX_PRICE_DECIMALS, MAX_X_HANDLE_OR_URL_LEN, MAX_X_SELECTIONS, MAX_X_USERNAME_LEN,
        MarketIndexAssetClass, MarketIndexCategory, MarketIndexDefinition, MarketIndexEvent,
        MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, OptFiniteF64, SecondOfDay,
        UsStocksFearAndGreedSeries, WalletAssetKind, WalletChain, WalletSelection, WalletTransfer,
        WalletTxKind, XFeedEvent, XMedia, XPost, XPostContent, XPostReference, XPostsBatch,
        XRepostedPost, XSelection, XSelectionStatus, XTextSegment, XUserProfile,
        compare_calendar_events, compare_wallet_selections, parse_x_handle_or_url,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    memory::{InMemoryKytrixHub, InMemoryKytrixState},
    ports::{KytrixAuthService, KytrixDataSource, MediaStore},
    session::{
        AccountIdentity, AuthSessionState, LinkedIdentity, LoginFlowStarted, OAuthProvider,
        PlanCode, PlanFeatures, SessionEntitlements,
    },
};

const ETH_ADDR_A: &str = "0x000000000000000000000000000000000000000a";
const ETH_ADDR_B: &str = "0x000000000000000000000000000000000000000b";
const ETH_ADDR_C: &str = "0x000000000000000000000000000000000000000c";
const ETH_USDC: &str = "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48";
const SOL_ADDR_A: &str = "So11111111111111111111111111111111111111112";
const SOL_ADDR_B: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

fn evm_wallet(raw: &str) -> WalletAddress {
    WalletAddress::Evm(EvmAddress::parse(raw).unwrap())
}

fn sol_wallet(raw: &str) -> WalletAddress {
    WalletAddress::Solana(SolanaAddress::parse(raw).unwrap())
}

fn ff(v: f64) -> FiniteF64 {
    FiniteF64::new(v).unwrap()
}

fn of(v: f64) -> OptFiniteF64 {
    OptFiniteF64::some(v).unwrap()
}

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

#[test]
fn compact_value_types_validation_ordering_and_serde_contracts() {
    let c8 = AsciiCode8::new_static("USD");
    assert_eq!(c8.as_str(), "USD");
    assert_eq!(&*c8, "USD");
    assert_eq!(c8.as_ref(), "USD");
    assert_eq!(c8, "USD");
    assert_eq!(format!("{c8}"), "USD");
    assert_eq!(format!("{c8:?}"), "\"USD\"");
    assert_eq!(AsciiCode8::new(""), None);
    assert_eq!(AsciiCode8::new("123456789"), None);
    assert_eq!(AsciiCode8::new("US\x01"), None);
    assert_eq!(AsciiCode8::new("US\x7f"), None);
    let c8_eur = AsciiCode8::new("EUR").unwrap();
    assert!(c8_eur < c8);
    assert_eq!(c8_eur.partial_cmp(&c8), Some(Ordering::Less));
    let mut map8 = HashMap::new();
    map8.insert(c8, 1u8);
    assert_eq!(map8.get(&c8), Some(&1));
    assert_eq!(
        serde_json::from_str::<AsciiCode8>(&serde_json::to_string(&c8).unwrap()).unwrap(),
        c8
    );
    assert!(serde_json::from_str::<AsciiCode8>("\"123456789\"").is_err());
    assert!(serde_json::from_str::<AsciiCode8>("123").is_err());

    let c16 = AsciiCode16::new_static("XNYS");
    assert_eq!(c16.as_str(), "XNYS");
    assert_eq!(&*c16, "XNYS");
    assert_eq!(c16.as_ref(), "XNYS");
    assert_eq!(c16, "XNYS");
    assert_eq!(format!("{c16}"), "XNYS");
    assert_eq!(format!("{c16:?}"), "\"XNYS\"");
    assert_eq!(AsciiCode16::new(""), None);
    assert_eq!(AsciiCode16::new("12345678901234567"), None);
    assert_eq!(AsciiCode16::new("US\n"), None);
    let c16_a = AsciiCode16::new("FX").unwrap();
    assert!(c16_a < c16);
    assert_eq!(c16_a.partial_cmp(&c16), Some(Ordering::Less));
    let mut map16 = HashMap::new();
    map16.insert(c16, 2u8);
    assert_eq!(map16.get(&c16), Some(&2));
    assert_eq!(
        serde_json::from_str::<AsciiCode16>(&serde_json::to_string(&c16).unwrap()).unwrap(),
        c16
    );
    assert!(serde_json::from_str::<AsciiCode16>("\"\"").is_err());
    assert!(serde_json::from_str::<AsciiCode16>("42").is_err());

    let sod0 = SecondOfDay::new(0).unwrap();
    let sod_max = SecondOfDay::new(86_399).unwrap();
    assert_eq!(sod0.as_u32(), 0);
    assert_eq!(sod_max.as_u32(), 86_399);
    assert_eq!(SecondOfDay::new(86_400), None);
    assert_eq!(
        serde_json::from_str::<SecondOfDay>(&serde_json::to_string(&sod_max).unwrap()).unwrap(),
        sod_max
    );
    assert!(serde_json::from_str::<SecondOfDay>("86400").is_err());

    assert_eq!(FiniteF64::default(), FiniteF64::ZERO);
    assert_eq!(FiniteF64::new(-0.0).unwrap(), FiniteF64::ZERO);
    assert_eq!(FiniteF64::new(f64::NAN), None);
    assert_eq!(FiniteF64::new(f64::INFINITY), None);
    assert_eq!(FiniteF64::new(f64::NEG_INFINITY), None);
    let f1 = ff(1.5);
    let f2 = ff(2.5);
    assert_eq!(f1.get(), 1.5);
    assert!(f1 < f2);
    assert_eq!(f1.partial_cmp(&f2), Some(Ordering::Less));
    let mut fmap = HashMap::new();
    fmap.insert(f1, 1);
    assert_eq!(fmap.get(&f1), Some(&1));
    assert_eq!(
        serde_json::from_str::<FiniteF64>(&serde_json::to_string(&f1).unwrap()).unwrap(),
        f1
    );
    assert!(serde_json::from_str::<FiniteF64>("null").is_err());

    assert_eq!(OptFiniteF64::default(), OptFiniteF64::NONE);
    assert!(OptFiniteF64::NONE.is_none());
    assert!(!OptFiniteF64::NONE.is_some());
    assert_eq!(OptFiniteF64::NONE.get(), None);
    assert_eq!(OptFiniteF64::some(-0.0).unwrap().get(), Some(0.0));
    assert_eq!(OptFiniteF64::some(f64::NAN), None);
    assert_eq!(OptFiniteF64::from_option(None), Some(OptFiniteF64::NONE));
    assert_eq!(OptFiniteF64::from_option(Some(f64::INFINITY)), None);
    let o1 = of(3.25);
    assert!(o1.is_some());
    assert!(!o1.is_none());
    assert_eq!(o1.get(), Some(3.25));
    assert_ne!(o1, OptFiniteF64::NONE);
    assert_eq!(OptFiniteF64::NONE, OptFiniteF64::NONE);
    let mut omap = HashMap::new();
    omap.insert(o1, 1);
    omap.insert(OptFiniteF64::NONE, 2);
    assert_eq!(omap.get(&o1), Some(&1));
    assert_eq!(omap.get(&OptFiniteF64::NONE), Some(&2));
    assert_eq!(
        serde_json::from_str::<OptFiniteF64>(&serde_json::to_string(&o1).unwrap()).unwrap(),
        o1
    );
    assert_eq!(
        serde_json::from_str::<OptFiniteF64>(&serde_json::to_string(&OptFiniteF64::NONE).unwrap())
            .unwrap(),
        OptFiniteF64::NONE
    );

    assert!(CalendarDate::is_leap_year(2024));
    assert!(!CalendarDate::is_leap_year(2026));
    assert_eq!(CalendarDate::days_in_month(2024, 2), 29);
    let valid_date = CalendarDate {
        year: 2026,
        month: 3,
        day: 15,
    };
    assert_eq!(
        serde_json::from_str::<CalendarDate>(&serde_json::to_string(&valid_date).unwrap()).unwrap(),
        valid_date
    );
    assert!(serde_json::from_str::<CalendarDate>(r#"{"year":2026,"month":2,"day":29}"#).is_err());
    assert!(serde_json::from_str::<CalendarDate>(r#"{"year":1969,"month":12,"day":31}"#).is_err());

    assert!(CalendarEventMetrics::default().is_empty());
}

#[test]
fn kytrix_error_and_mutation_outcome_contracts() {
    let errors = [
        (KytrixError::NotSignedIn, "error.kytrix.authentication"),
        (KytrixError::Authentication, "error.kytrix.authentication"),
        (
            KytrixError::EntitlementRequired,
            "error.kytrix.entitlement_required",
        ),
        (KytrixError::RateLimited, "error.kytrix.rate_limit"),
        (KytrixError::QuotaExceeded, "error.kytrix.quota_exceeded"),
        (
            KytrixError::ProtectedAccount,
            "error.kytrix.protected_account",
        ),
        (KytrixError::NotFound, "error.kytrix.not_found"),
        (
            KytrixError::InvalidXHandleOrUrl,
            "error.kytrix.invalid_x_handle_or_url",
        ),
        (
            KytrixError::InvalidArgument {
                reason: SmolStr::new_static("bad"),
            },
            "error.kytrix.invalid_argument",
        ),
        (
            KytrixError::UpstreamUnavailable,
            "error.kytrix.upstream_unavailable",
        ),
        (KytrixError::Timeout, "error.kytrix.timeout"),
        (
            KytrixError::Network {
                reason: SmolStr::new_static("net"),
            },
            "error.kytrix.connect",
        ),
        (
            KytrixError::Protocol {
                reason: SmolStr::new_static("proto"),
            },
            "error.kytrix.protocol",
        ),
        (KytrixError::AccountChanged, "error.kytrix.account_changed"),
        (KytrixError::RouteChanged, "error.kytrix.route_changed"),
        (KytrixError::Cancelled, "error.kytrix.closed"),
        (KytrixError::Closed, "error.kytrix.closed"),
    ];
    for (err, expected_key) in &errors {
        assert!(!err.to_string().is_empty());
        assert_eq!(err.i18n_key(), *expected_key);
    }

    let unknowns = [
        (MutationUnknown::Timeout, "error.kytrix.timeout"),
        (MutationUnknown::Disconnected, "error.kytrix.disconnected"),
        (MutationUnknown::Read, "error.kytrix.read"),
        (MutationUnknown::Write, "error.kytrix.write"),
        (MutationUnknown::Protocol, "error.kytrix.protocol"),
        (MutationUnknown::RouteChanged, "error.kytrix.route_changed"),
        (
            MutationUnknown::Authentication,
            "error.kytrix.authentication",
        ),
        (
            MutationUnknown::ServerUnknown,
            "error.kytrix.mutation_unknown",
        ),
    ];
    for (u, expected_key) in unknowns {
        assert_eq!(u.i18n_key(), expected_key);
    }

    assert_eq!(
        MutationOutcome::Confirmed(42u32),
        MutationOutcome::Confirmed(42u32)
    );
    assert_eq!(
        MutationOutcome::<u32>::Rejected(KytrixError::NotFound),
        MutationOutcome::Rejected(KytrixError::NotFound)
    );
    assert_eq!(
        MutationOutcome::<u32>::Unknown(MutationUnknown::Timeout),
        MutationOutcome::Unknown(MutationUnknown::Timeout)
    );
}

#[test]
fn session_identity_and_entitlement_state_machines() {
    assert_eq!(PlanCode::default(), PlanCode::Free);
    let mut plan_set = HashSet::new();
    for plan in [PlanCode::Free, PlanCode::Plus, PlanCode::Pro] {
        assert!(!plan.as_str().is_empty());
        let json = serde_json::to_string(&plan).unwrap();
        assert_eq!(json.trim_matches('"'), plan.as_str());
        assert_eq!(serde_json::from_str::<PlanCode>(&json).unwrap(), plan);
        assert!(plan_set.insert(plan));
    }
    assert_eq!(plan_set.len(), 3);

    let mut provider_set = HashSet::new();
    for provider in OAuthProvider::ALL {
        assert!(!provider.as_str().is_empty());
        let json = serde_json::to_string(&provider).unwrap();
        assert_eq!(json.trim_matches('"'), provider.as_str());
        assert_eq!(
            serde_json::from_str::<OAuthProvider>(&json).unwrap(),
            provider
        );
        assert!(provider_set.insert(provider));
    }
    assert_eq!(provider_set.len(), 6);

    let identity = AccountIdentity {
        user_id: SmolStr::new_static("u1"),
        display_name: SmolStr::new_static("Alice"),
        plan: PlanCode::Pro,
        identities: vec![
            LinkedIdentity {
                provider: OAuthProvider::Google,
                display_handle: Some(SmolStr::new_static("alice@example.com")),
                avatar_url: Some(SmolStr::new_static(
                    "https://lh3.googleusercontent.com/a/alice",
                )),
            },
            LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: None,
                avatar_url: None,
            },
        ],
    };
    assert_eq!(identity.primary_identity(), identity.identities.first());
    assert_eq!(
        identity.primary_avatar_url(),
        Some("https://lh3.googleusercontent.com/a/alice")
    );
    let fallback_avatar_identity = AccountIdentity {
        user_id: SmolStr::new_static("u2"),
        display_name: SmolStr::new_static("Bob"),
        plan: PlanCode::Free,
        identities: vec![
            LinkedIdentity {
                provider: OAuthProvider::Microsoft,
                display_handle: Some(SmolStr::new_static("bob@outlook.com")),
                avatar_url: Some(SmolStr::new_static("")),
            },
            LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some(SmolStr::new_static("bob")),
                avatar_url: None,
            },
            LinkedIdentity {
                provider: OAuthProvider::Discord,
                display_handle: Some(SmolStr::new_static("bob#0001")),
                avatar_url: Some(SmolStr::new_static(
                    "https://cdn.discordapp.com/avatars/1/hash.png?size=256",
                )),
            },
        ],
    };
    assert_eq!(
        fallback_avatar_identity
            .primary_identity()
            .map(|i| i.provider),
        Some(OAuthProvider::Microsoft)
    );
    assert_eq!(
        fallback_avatar_identity.primary_avatar_url(),
        Some("https://cdn.discordapp.com/avatars/1/hash.png?size=256")
    );
    let empty_identities = AccountIdentity {
        user_id: SmolStr::new_static("u3"),
        display_name: SmolStr::new_static("Carol"),
        plan: PlanCode::Plus,
        identities: Vec::new(),
    };
    assert_eq!(empty_identities.primary_identity(), None);
    assert_eq!(empty_identities.primary_avatar_url(), None);

    let legacy_linked_json = r#"{"provider":"google","display_handle":"alice@example.com"}"#;
    assert_eq!(
        serde_json::from_str::<LinkedIdentity>(legacy_linked_json).unwrap(),
        LinkedIdentity {
            provider: OAuthProvider::Google,
            display_handle: Some(SmolStr::new_static("alice@example.com")),
            avatar_url: None,
        }
    );

    let id_json = serde_json::to_string(&identity).unwrap();
    assert_eq!(
        serde_json::from_str::<AccountIdentity>(&id_json).unwrap(),
        identity
    );

    let default_features = PlanFeatures::default();
    assert!(!default_features.news);
    assert!(!default_features.crypto_etf);
    assert!(!default_features.economic_calendar);
    assert!(!default_features.fear_and_greed);
    assert_eq!(default_features.market_indices, 0);
    assert_eq!(default_features.ethereum_wallet, 0);
    assert_eq!(default_features.solana_wallet, 0);
    assert_eq!(default_features.x_feed, 0);

    let ent = SessionEntitlements {
        revision: 2,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 5,
            solana_wallet: 5,
            x_feed: 25,
        },
        next_change_at: Some(UnixMillis::new(1_700_000_000_000).unwrap()),
    };
    let ent_copy = ent;
    assert_eq!(ent_copy.features.x_feed, 25);
    assert_eq!(SessionEntitlements::default().revision, 0);

    let states = [
        AuthSessionState::SignedOut,
        AuthSessionState::SignedIn(identity),
        AuthSessionState::RefreshOutcomeUnknown,
        AuthSessionState::Invalidated,
    ];
    assert_ne!(states[0], states[1]);
    assert_ne!(states[2], states[3]);

    let started = LoginFlowStarted {
        authorize_url: SmolStr::new_static("https://account.kytrix.xyz/login"),
    };
    assert_eq!(
        started.authorize_url.as_str(),
        "https://account.kytrix.xyz/login"
    );
}

proptest! {
    #[test]
    fn compare_wallet_selections_total_order_laws(
        t1 in 0i64..1_000_000,
        t2 in 0i64..1_000_000,
        t3 in 0i64..1_000_000,
        a1 in any::<[u8; 20]>(),
        a2 in any::<[u8; 20]>(),
        a3 in any::<[u8; 20]>(),
    ) {
        let w1 = WalletSelection {
            address: WalletAddress::Evm(EvmAddress::from_bytes(a1)),
            created_at_ms: UnixMillis::new(t1).unwrap(),
        };
        let w2 = WalletSelection {
            address: WalletAddress::Evm(EvmAddress::from_bytes(a2)),
            created_at_ms: UnixMillis::new(t2).unwrap(),
        };
        let w3 = WalletSelection {
            address: WalletAddress::Evm(EvmAddress::from_bytes(a3)),
            created_at_ms: UnixMillis::new(t3).unwrap(),
        };

        prop_assert_eq!(compare_wallet_selections(&w1, &w1), Ordering::Equal);
        let o12 = compare_wallet_selections(&w1, &w2);
        let o21 = compare_wallet_selections(&w2, &w1);
        prop_assert_eq!(o12, o21.reverse());

        if o12 == Ordering::Less && compare_wallet_selections(&w2, &w3) == Ordering::Less {
            prop_assert_eq!(compare_wallet_selections(&w1, &w3), Ordering::Less);
        }

        if t1 > t2 {
            prop_assert_eq!(o12, Ordering::Less);
        } else if t1 < t2 {
            prop_assert_eq!(o12, Ordering::Greater);
        } else {
            prop_assert_eq!(o12, w1.address.cmp(&w2.address));
        }
    }

    #[test]
    fn calendar_date_epoch_days_monotonic_and_antisymmetric(
        y1 in 1970i16..=2100,
        m1 in 1u8..=12,
        d1 in 1u8..=31,
        y2 in 1970i16..=2100,
        m2 in 1u8..=12,
        d2 in 1u8..=31,
    ) {
        let a = CalendarDate { year: y1, month: m1, day: d1 };
        let b = CalendarDate { year: y2, month: m2, day: d2 };
        if a.is_valid() && b.is_valid() {
            let da = a.to_epoch_days().unwrap();
            let db = b.to_epoch_days().unwrap();
            prop_assert_eq!(a.cmp(&b), da.cmp(&db));
            prop_assert_eq!(a.days_until(b), Some(db - da));
            prop_assert_eq!(b.days_until(a), Some(da - db));
        }
    }

    #[test]
    fn parse_x_handle_or_url_never_panics_and_idempotent(raw in "\\PC{0,300}") {
        if let Ok(handle) = parse_x_handle_or_url(&raw) {
            prop_assert!(!handle.is_empty());
            prop_assert!(handle.len() <= MAX_X_USERNAME_LEN);
            prop_assert!(!handle.is_heap_allocated());
            prop_assert!(handle.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
            prop_assert_eq!(parse_x_handle_or_url(handle.as_str()), Ok(handle));
        }
    }

    #[test]
    fn compare_calendar_events_total_order_laws(
        d1 in 1u8..=28,
        d2 in 1u8..=28,
        d3 in 1u8..=28,
        s1 in prop::option::of(0u32..86_400),
        s2 in prop::option::of(0u32..86_400),
        s3 in prop::option::of(0u32..86_400),
        i1 in 0u8..4,
        i2 in 0u8..4,
        i3 in 0u8..4,
    ) {
        let mk = |day: u8, sec: Option<u32>, imp: u8, id: &'static str| CalendarEvent {
            event_id: SmolStr::new_static(id),
            series_id: None,
            date: CalendarDate { year: 2026, month: 5, day },
            seconds_of_day: sec.and_then(SecondOfDay::new),
            country_code: AsciiCode16::new_static("US"),
            currency: Some(AsciiCode8::new_static("USD")),
            category: CalendarCategory::Inflation,
            name: SmolStr::new_static("CPI"),
            importance: match imp {
                0 => CalendarImportance::Unspecified,
                1 => CalendarImportance::Low,
                2 => CalendarImportance::Medium,
                _ => CalendarImportance::High,
            },
            reference: None,
            metrics: CalendarEventMetrics::default(),
            polarity: CalendarPolarity::Neutral,
        };
        let e1 = mk(d1, s1, i1, "a");
        let e2 = mk(d2, s2, i2, "b");
        let e3 = mk(d3, s3, i3, "c");

        prop_assert_eq!(compare_calendar_events(&e1, &e1), Ordering::Equal);
        let o12 = compare_calendar_events(&e1, &e2);
        prop_assert_eq!(o12, compare_calendar_events(&e2, &e1).reverse());
        if o12 == Ordering::Less && compare_calendar_events(&e2, &e3) == Ordering::Less {
            prop_assert_eq!(compare_calendar_events(&e1, &e3), Ordering::Less);
        }
    }
}

#[test]
fn domain_models_news_indices_etf_and_calendar() {
    assert_eq!(MAX_X_HANDLE_OR_URL_LEN, 256);
    assert_eq!(MAX_X_USERNAME_LEN, 15);
    assert_eq!(MAX_X_SELECTIONS, 5_000);

    let mut nk_set = HashSet::new();
    for nk in [NewsKind::General, NewsKind::Crypto, NewsKind::Political] {
        let json = serde_json::to_string(&nk).unwrap();
        assert_eq!(serde_json::from_str::<NewsKind>(&json).unwrap(), nk);
        assert!(nk_set.insert(nk));
    }
    assert_eq!(nk_set.len(), 3);

    let news = NewsItem {
        id: SmolStr::new_static("tg:1"),
        kind: NewsKind::Crypto,
        channel: Some(SmolStr::new_static("theblockbeats")),
        title: Some(SmolStr::new_static("T")),
        content: SmolStr::new_static("C"),
        url: Some(SmolStr::new_static("https://t.me/theblockbeats/1")),
        published_at_ms: UnixMillis::ZERO,
    };
    assert_ne!(
        NewsEvent::Snapshot(vec![news.clone()]),
        NewsEvent::Item(news)
    );

    let label = LocalizedLabel {
        en: SmolStr::new_static("US"),
        zh: SmolStr::new_static("美国"),
    };
    assert_eq!(
        serde_json::from_str::<LocalizedLabel>(&serde_json::to_string(&label).unwrap()).unwrap(),
        label
    );

    assert_eq!(MAX_INDEX_INTRADAY_POINTS, 240);
    assert_eq!(MAX_INDEX_PRICE_DECIMALS, 6);
    assert_eq!(MAX_INDEX_MARKET_ID_LEN, 16);
    assert_eq!(MAX_INDEX_CURRENCY_LEN, 8);

    let mut ac_set = HashSet::new();
    for ac in MarketIndexAssetClass::ALL {
        assert!(!ac.as_str().is_empty());
        assert_eq!(ac.to_string(), ac.as_str());
        assert_eq!(MarketIndexAssetClass::parse(ac.as_str()), Some(ac));
        assert_eq!(
            MarketIndexAssetClass::parse(&format!("  {}  ", ac.as_str())),
            Some(ac)
        );
        let json = serde_json::to_string(&ac).unwrap();
        assert_eq!(json.trim_matches('"'), ac.as_str());
        assert_eq!(
            serde_json::from_str::<MarketIndexAssetClass>(&json).unwrap(),
            ac
        );
        assert!(ac_set.insert(ac));
    }
    assert_eq!(ac_set.len(), 7);
    assert_eq!(
        MarketIndexAssetClass::default(),
        MarketIndexAssetClass::EquityIndex
    );
    assert_eq!(MarketIndexAssetClass::parse("unknown"), None);

    let cat = MarketIndexCategory {
        code: SmolStr::new_static("us"),
        name: label.clone(),
    };
    let def = MarketIndexDefinition {
        code: SmolStr::new_static("SPX"),
        category: SmolStr::new_static("us"),
        name: label,
        asset_class: MarketIndexAssetClass::EquityIndex,
        price_decimals: 2,
        market_id: Some(AsciiCode16::new_static("XNYS")),
        currency: Some(AsciiCode8::new_static("USD")),
        featured: true,
    };
    let catalog = MarketIndicesCatalog {
        revision: 1,
        categories: vec![cat],
        indices: vec![def],
    };
    assert!(MarketIndicesCatalog::default().indices.is_empty());
    assert_eq!(catalog.indices.len(), 1);

    let quote = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: ff(5000.25),
        open_price: ff(4990.0),
        high_price: ff(5010.5),
        low_price: ff(4980.0),
        prev_close_price: ff(4995.0),
        change_pct: ff(0.1051),
        is_trading: true,
        timestamp_ms: UnixMillis::ZERO,
    };
    let index_intraday = MarketIndexIntradaySeries {
        code: SmolStr::new_static("SPX"),
        prev_close_price: ff(4995.0),
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: UnixMillis::ZERO,
            price: ff(5000.25),
        }],
    };
    assert_ne!(
        MarketIndexEvent::Quote(quote),
        MarketIndexEvent::Intraday(index_intraday)
    );

    let date = CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    let asset_set: HashSet<EtfAsset> =
        [EtfAsset::Btc, EtfAsset::Eth, EtfAsset::Sol, EtfAsset::Hype]
            .into_iter()
            .collect();
    assert_eq!(asset_set.len(), 4);

    let etf = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: EtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![EtfFlowRow {
                date,
                values: vec![of(123.45)],
                total: of(123.45),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(CryptoEtfSnapshot::default().assets.is_empty());
    assert_eq!(etf.assets.len(), 1);

    let imp_set: HashSet<CalendarImportance> = [
        CalendarImportance::Unspecified,
        CalendarImportance::Low,
        CalendarImportance::Medium,
        CalendarImportance::High,
    ]
    .into_iter()
    .collect();
    assert_eq!(imp_set.len(), 4);
    assert_eq!(
        CalendarImportance::default(),
        CalendarImportance::Unspecified
    );

    assert_eq!(
        CalendarDate::default(),
        CalendarDate {
            year: 1970,
            month: 1,
            day: 1
        }
    );
    assert!(CalendarDate::default().is_valid());
    assert!(
        CalendarDate {
            year: 2024,
            month: 2,
            day: 29
        }
        .is_valid()
    );
    assert!(
        CalendarDate {
            year: 2000,
            month: 2,
            day: 29
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2026,
            month: 2,
            day: 29
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2100,
            month: 2,
            day: 29
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 1969,
            month: 12,
            day: 31
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2101,
            month: 1,
            day: 1
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2026,
            month: 0,
            day: 1
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2026,
            month: 13,
            day: 1
        }
        .is_valid()
    );
    assert!(
        !CalendarDate {
            year: 2026,
            month: 4,
            day: 31
        }
        .is_valid()
    );
    assert_eq!(
        CalendarDate {
            year: 2026,
            month: 1,
            day: 1
        }
        .days_until(CalendarDate {
            year: 2026,
            month: 4,
            day: 4
        }),
        Some(93)
    );
    assert_eq!(
        CalendarDate {
            year: 2026,
            month: 2,
            day: 29
        }
        .days_until(date),
        None
    );
    assert_eq!(
        date.days_until(CalendarDate {
            year: 2026,
            month: 2,
            day: 29
        }),
        None
    );

    let cat_set: HashSet<CalendarCategory> = CalendarCategory::ALL.into_iter().collect();
    assert_eq!(cat_set.len(), 14);
    assert_eq!(CalendarCategory::default(), CalendarCategory::Unspecified);
    for cat in CalendarCategory::ALL {
        let json = serde_json::to_string(&cat).unwrap();
        assert_eq!(
            serde_json::from_str::<CalendarCategory>(&json).unwrap(),
            cat
        );
    }

    let pol_set: HashSet<CalendarPolarity> = CalendarPolarity::ALL.into_iter().collect();
    assert_eq!(pol_set.len(), 3);
    assert_eq!(CalendarPolarity::default(), CalendarPolarity::Neutral);
    for pol in CalendarPolarity::ALL {
        let json = serde_json::to_string(&pol).unwrap();
        assert_eq!(
            serde_json::from_str::<CalendarPolarity>(&json).unwrap(),
            pol
        );
    }

    let metric = |display: &str, numeric: f64, unit: &str| CalendarMetricValue {
        display: SmolStr::new(display),
        numeric: of(numeric),
        unit: Some(SmolStr::new(unit)),
    };

    let cal_ev = CalendarEvent {
        event_id: SmolStr::new_static("ev-cpi-1"),
        series_id: Some(SmolStr::new_static("us-cpi-yoy")),
        date,
        seconds_of_day: SecondOfDay::new(3600),
        country_code: AsciiCode16::new_static("US"),
        currency: Some(AsciiCode8::new_static("USD")),
        category: CalendarCategory::Inflation,
        name: SmolStr::new_static("CPI"),
        importance: CalendarImportance::High,
        reference: Some(SmolStr::new_static("Nov")),
        metrics: CalendarEventMetrics {
            actual: Some(metric("2.7%", 2.7, "%")),
            forecast: Some(metric("2.6%", 2.6, "%")),
            previous: Some(metric("2.5%", 2.5, "%")),
            revised_previous: Some(metric("2.4%", 2.4, "%")),
        },
        polarity: CalendarPolarity::HigherIsStronger,
    };
    assert_eq!(cal_ev.actual().unwrap().display.as_str(), "2.7%");
    assert_eq!(cal_ev.forecast().unwrap().display.as_str(), "2.6%");
    assert_eq!(cal_ev.previous().unwrap().display.as_str(), "2.5%");
    assert_eq!(cal_ev.revised_previous().unwrap().display.as_str(), "2.4%");
    assert!(!cal_ev.metrics.is_empty());

    let cal_all_day = CalendarEvent {
        event_id: SmolStr::new_static("ev-holiday-1"),
        series_id: None,
        date,
        seconds_of_day: None,
        country_code: AsciiCode16::new_static("JP"),
        currency: None,
        category: CalendarCategory::Holiday,
        name: SmolStr::new_static("Bank Holiday"),
        importance: CalendarImportance::Low,
        reference: None,
        metrics: CalendarEventMetrics::default(),
        polarity: CalendarPolarity::Neutral,
    };
    assert!(cal_all_day.actual().is_none());
    assert_eq!(
        compare_calendar_events(&cal_all_day, &cal_ev),
        Ordering::Less
    );
    let cal = EconomicCalendarSnapshot {
        window_start: date,
        window_end: date,
        events: vec![cal_ev.clone()],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(EconomicCalendarSnapshot::default().events.is_empty());
    assert_eq!(cal.events.len(), 1);

    let cal_range = EconomicCalendarRange {
        from: date,
        to: date,
        events: vec![cal_ev],
        fetched_at_ms: UnixMillis::ZERO,
    };
    assert_eq!(cal_range.events.len(), 1);
    assert!(EconomicCalendarRange::default().events.is_empty());

    let cal_detail = EconomicCalendarDetail {
        event_id: SmolStr::new_static("ev-cpi-1"),
        series_id: Some(SmolStr::new_static("us-cpi-yoy")),
        description: Some(SmolStr::new_static("Consumer Price Index")),
        source: Some(SmolStr::new_static("BLS")),
        source_url: Some(SmolStr::new_static("https://www.bls.gov/cpi/")),
        history: vec![CalendarHistoryPoint {
            date,
            reference: Some(SmolStr::new_static("Nov")),
            actual: Some(metric("2.7%", 2.7, "%")),
            forecast: Some(metric("2.6%", 2.6, "%")),
            previous: Some(metric("2.5%", 2.5, "%")),
        }],
    };
    assert_eq!(cal_detail.history.len(), 1);
    assert!(EconomicCalendarDetail::default().history.is_empty());

    let mut kind_set = HashSet::new();
    for (idx, kind) in CnnIndicatorKind::ALL.into_iter().enumerate() {
        assert_eq!(kind.index(), idx);
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(
            serde_json::from_str::<CnnIndicatorKind>(&json).unwrap(),
            kind
        );
        assert!(kind_set.insert(kind));
    }
    assert_eq!(kind_set.len(), 7);
    assert_eq!(
        CnnIndicatorKind::default(),
        CnnIndicatorKind::MarketMomentumSp500
    );

    let fg = FearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 7025,
            history: vec![FearAndGreedHistoryPoint {
                date,
                score_bps: 6500,
            }],
            updated_at_ms: UnixMillis::ZERO,
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 4850,
            history: vec![FearAndGreedHistoryPoint {
                date,
                score_bps: 4600,
            }],
            indicators: vec![CnnIndicatorSeries {
                kind: CnnIndicatorKind::MarketMomentumSp500,
                current_score_bps: 5200,
                latest_value: of(5900.0),
                history: vec![CnnIndicatorPoint {
                    date,
                    value: ff(5900.0),
                    reference: of(5750.0),
                }],
                updated_at_ms: UnixMillis::ZERO,
            }],
            updated_at_ms: UnixMillis::ZERO,
        }),
        updated_at_ms: UnixMillis::ZERO,
    };
    let default_fg = FearAndGreedSnapshot::default();
    assert!(default_fg.crypto.is_none());
    assert!(default_fg.us_stocks.is_none());
    assert_eq!(CryptoFearAndGreedSeries::default().current_score_bps, 0);
    assert_eq!(UsStocksFearAndGreedSeries::default().current_score_bps, 0);
    assert_eq!(fg.crypto.as_ref().unwrap().current_score_bps, 7025);
    assert_eq!(fg.us_stocks.as_ref().unwrap().indicators.len(), 1);
}

#[test]
fn wallet_ordering_and_x_curated_feed_models() {
    let wc_set: HashSet<WalletChain> = [WalletChain::Ethereum, WalletChain::Solana]
        .into_iter()
        .collect();
    assert_eq!(wc_set.len(), 2);

    let ws1 = WalletSelection {
        address: evm_wallet(ETH_ADDR_A),
        created_at_ms: UnixMillis::new(10).unwrap(),
    };
    let ws2 = WalletSelection {
        address: evm_wallet(ETH_ADDR_B),
        created_at_ms: UnixMillis::new(10).unwrap(),
    };
    let ws3 = WalletSelection {
        address: evm_wallet(ETH_ADDR_C),
        created_at_ms: UnixMillis::new(20).unwrap(),
    };
    assert_eq!(compare_wallet_selections(&ws1, &ws2), Ordering::Less);
    assert_eq!(compare_wallet_selections(&ws3, &ws1), Ordering::Less);

    let mut ak_bits = 0u8;
    let mut ak_set = HashSet::new();
    for (idx, ak) in WalletAssetKind::ALL.into_iter().enumerate() {
        assert_eq!(ak.bit(), 1u8 << idx);
        ak_bits |= ak.bit();
        assert!(ak_set.insert(ak));
        let json = serde_json::to_string(&ak).unwrap();
        assert_eq!(serde_json::from_str::<WalletAssetKind>(&json).unwrap(), ak);
    }
    assert_eq!(ak_set.len(), 5);
    assert_eq!(ak_bits, 0b0001_1111);
    assert!(WalletAssetKind::Native < WalletAssetKind::Erc20);
    assert!(WalletAssetKind::Erc20 < WalletAssetKind::Spl);
    assert!(WalletAssetKind::Spl < WalletAssetKind::Internal);
    assert!(WalletAssetKind::Internal < WalletAssetKind::Unknown);
    assert_eq!(
        serde_json::to_string(&WalletAssetKind::Erc20).unwrap(),
        "\"erc20\""
    );

    let mut tk_bits = 0u8;
    let mut tk_set = HashSet::new();
    for (idx, tk) in WalletTxKind::ALL.into_iter().enumerate() {
        assert_eq!(tk.bit(), 1u8 << idx);
        tk_bits |= tk.bit();
        assert!(tk_set.insert(tk));
        let json = serde_json::to_string(&tk).unwrap();
        assert_eq!(serde_json::from_str::<WalletTxKind>(&json).unwrap(), tk);
    }
    assert_eq!(tk_set.len(), 6);
    assert_eq!(tk_bits, 0b0011_1111);
    assert!(WalletTxKind::Transfer < WalletTxKind::Swap);
    assert!(WalletTxKind::Swap < WalletTxKind::Mint);
    assert!(WalletTxKind::Mint < WalletTxKind::Burn);
    assert!(WalletTxKind::Burn < WalletTxKind::Contract);
    assert!(WalletTxKind::Contract < WalletTxKind::Unknown);
    assert_eq!(
        serde_json::to_string(&WalletTxKind::Contract).unwrap(),
        "\"contract\""
    );

    let transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("ev1"),
        tx_hash: SmolStr::new_static("0xdeadbeef"),
        from_address: Some(evm_wallet(ETH_ADDR_A)),
        to_address: Some(evm_wallet(ETH_ADDR_B)),
        amount: Decimal::new(15, 1),
        token_symbol: SmolStr::new_static("ETH"),
        token_address: Some(evm_wallet(ETH_USDC)),
        token_decimals: Some(18),
        asset_kind: WalletAssetKind::Native,
        tx_kind: WalletTxKind::Transfer,
        usd_value: Some(Decimal::new(37_505, 1)),
        timestamp_ms: UnixMillis::ZERO,
    };
    let transfer_clone = transfer.clone();
    assert_eq!(transfer, transfer_clone);
    assert_eq!(transfer.token_symbol, "ETH");
    assert_eq!(transfer.token_decimals, Some(18));
    assert_eq!(transfer.asset_kind, WalletAssetKind::Native);
    assert_eq!(transfer.tx_kind, WalletTxKind::Transfer);
    assert_eq!(transfer.usd_value, Some(Decimal::new(37_505, 1)));
    assert!(transfer.token_address.is_some());
    let mut different_transfer = transfer.clone();
    different_transfer.usd_value = None;
    assert_ne!(transfer, different_transfer);

    let x_statuses: HashSet<XSelectionStatus> =
        [XSelectionStatus::Active, XSelectionStatus::PausedByQuota]
            .into_iter()
            .collect();
    assert_eq!(x_statuses.len(), 2);
    assert_eq!(
        serde_json::to_string(&XSelectionStatus::Active).unwrap(),
        "\"active\""
    );
    assert_eq!(
        serde_json::to_string(&XSelectionStatus::PausedByQuota).unwrap(),
        "\"paused_by_quota\""
    );

    let profile = XUserProfile {
        x_user_id: 1,
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice"),
        avatar_url: SmolStr::new_static(""),
        verified: true,
        revision: 1,
        description: SmolStr::new_static("bio"),
        followers_count: 10,
        following_count: 5,
        protected: false,
    };
    let xsel = XSelection {
        x_user_id: 1,
        status: XSelectionStatus::Active,
        swaps_used_30d: 1,
        swaps_limit_30d: 9,
        created_at_ms: UnixMillis::ZERO,
        updated_at_ms: UnixMillis::ZERO,
        profile: Some(profile.clone()),
    };
    assert_eq!(xsel.x_user_id, 1);
    assert_eq!(xsel.swaps_used_30d, 1);
    assert_eq!(xsel.swaps_limit_30d, 9);

    let seg = XTextSegment {
        text: SmolStr::new_static("hi"),
        url: None,
    };
    let media = vec![
        XMedia::Image {
            image_url: SmolStr::new_static("https://pbs.twimg.com/a.jpg"),
            width: 100,
            height: 100,
        },
        XMedia::Video {
            playback_url: SmolStr::new_static("https://video.twimg.com/a.mp4"),
            thumbnail_url: SmolStr::new_static("https://pbs.twimg.com/b.jpg"),
            width: 100,
            height: 100,
        },
        XMedia::Gif {
            animation_url: SmolStr::new_static("https://video.twimg.com/c.mp4"),
            image_url: SmolStr::new_static("https://pbs.twimg.com/c.jpg"),
            width: 100,
            height: 100,
        },
    ];
    let inner_content = XPostContent {
        post_id: 2,
        timestamp_ms: UnixMillis::ZERO,
        x_user_id: 1,
        text_segments: vec![seg],
        media,
    };
    let post_repost = XPost {
        content: XPostContent {
            post_id: 3,
            timestamp_ms: UnixMillis::ZERO,
            x_user_id: 1,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        edit_root_id: 3,
        is_self_thread: true,
        is_backfill: false,
        stage: 1,
        reference: Some(Box::new(XPostReference::Repost(XRepostedPost {
            content: inner_content.clone(),
            quote: Some(inner_content.clone()),
        }))),
    };
    assert_eq!(post_repost.canonical_root_id(), 3);
    assert!(!post_repost.is_edited());

    let post_edited = XPost {
        content: XPostContent {
            post_id: 10,
            timestamp_ms: UnixMillis::ZERO,
            x_user_id: 1,
            text_segments: Vec::new(),
            media: Vec::new(),
        },
        edit_root_id: 4,
        is_self_thread: false,
        is_backfill: true,
        stage: 2,
        reference: Some(Box::new(XPostReference::Quote(inner_content))),
    };
    assert_eq!(post_edited.canonical_root_id(), 4);
    assert!(post_edited.is_edited());

    let post_zero_root = XPost {
        edit_root_id: 0,
        ..post_edited.clone()
    };
    assert_eq!(post_zero_root.canonical_root_id(), 10);
    assert!(!post_zero_root.is_edited());

    let batch = XPostsBatch {
        posts: vec![post_repost.clone(), post_edited],
        profiles: vec![profile.clone()],
    };
    assert!(XPostsBatch::default().posts.is_empty());
    assert_eq!(batch.posts.len(), 2);
    assert_ne!(
        XFeedEvent::Profile(profile.clone()),
        XFeedEvent::Post {
            post: post_repost,
            profiles: vec![profile],
        }
    );

    assert_eq!(parse_x_handle_or_url("a").unwrap().as_str(), "a");
    assert_eq!(
        parse_x_handle_or_url("  @VitalikButerin  ")
            .unwrap()
            .as_str(),
        "vitalikbuterin"
    );
    assert_eq!(
        parse_x_handle_or_url("123456789012345").unwrap().as_str(),
        "123456789012345"
    );
    assert!(!parse_x_handle_or_url("alice").unwrap().is_heap_allocated());
    for url in [
        "https://x.com/Alice_1",
        "http://x.com/Alice_1",
        "HTTPS://WWW.X.COM/@Alice_1/status/123?s=20#frag",
        "https://mobile.x.com/Alice_1/",
        "https://twitter.com/Alice_1",
        "https://www.twitter.com/@Alice_1?ref=1",
        "https://mobile.twitter.com/Alice_1#top",
        "x.com/Alice_1",
        "www.x.com/@Alice_1/status/99",
        "mobile.x.com/Alice_1",
        "twitter.com/Alice_1",
        "www.twitter.com/Alice_1",
        "mobile.twitter.com/Alice_1?x=1",
        "X.COM/Alice_1",
    ] {
        assert_eq!(
            parse_x_handle_or_url(url).unwrap().as_str(),
            "alice_1",
            "expected valid handle for {url}"
        );
    }
    for reserved in [
        "home",
        "explore",
        "notifications",
        "messages",
        "i",
        "settings",
        "search",
        "compose",
        "intent",
        "login",
        "logout",
        "signup",
        "tos",
        "privacy",
    ] {
        assert_eq!(
            parse_x_handle_or_url(reserved),
            Err(KytrixError::InvalidXHandleOrUrl)
        );
        assert_eq!(
            parse_x_handle_or_url(&format!("https://x.com/{reserved}")),
            Err(KytrixError::InvalidXHandleOrUrl)
        );
    }
    let max_url = format!("https://x.com/{}", "a".repeat(15))
        + &"b".repeat(MAX_X_HANDLE_OR_URL_LEN - "https://x.com/".len() - 15);
    assert_eq!(max_url.len(), MAX_X_HANDLE_OR_URL_LEN);
    assert_eq!(
        parse_x_handle_or_url(&max_url),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    let max_url_with_query = format!(
        "https://x.com/alice?{}",
        "q".repeat(MAX_X_HANDLE_OR_URL_LEN - "https://x.com/alice?".len())
    );
    assert_eq!(max_url_with_query.len(), MAX_X_HANDLE_OR_URL_LEN);
    assert_eq!(
        parse_x_handle_or_url(&max_url_with_query).unwrap().as_str(),
        "alice"
    );
    let over_max_url = format!("{max_url_with_query}q");
    assert_eq!(
        parse_x_handle_or_url(&over_max_url),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    for invalid in [
        "",
        "   ",
        "@",
        "@@alice",
        "https://x.com///alice",
        "https://x.com/ alice",
        "x.com//alice",
        "x.com/ alice",
        "alice\n",
        "alice\t",
        "alice\u{0085}",
        "sixteen_char_id1",
        "bad-char",
        "bad.char",
        "ftp://x.com/alice",
        "https://evil.com/alice",
        "https://user@x.com/alice",
        "https://x.com",
        "https://x.com/",
        "https://x.com/?s=1",
        "https://x.com/#frag",
        "https://x.com?s=1",
        "x.com/",
        "x.com/home/123",
        "https://x.com/@",
        "alice/status/123",
    ] {
        assert_eq!(
            parse_x_handle_or_url(invalid),
            Err(KytrixError::InvalidXHandleOrUrl),
            "expected invalid for {invalid:?}"
        );
    }
    assert_eq!(
        parse_x_handle_or_url("x.com/status/123").unwrap().as_str(),
        "status"
    );
}

#[test]
fn in_memory_kytrix_hub_auth_and_entitlements() {
    let custom = InMemoryKytrixHub::with_portal_url(SmolStr::new_static("https://custom.local"));
    assert_eq!(
        KytrixAuthService::account_portal_url(&custom),
        "https://custom.local"
    );

    let hub = InMemoryKytrixHub::default();
    assert_eq!(hub.session_state(), AuthSessionState::SignedOut);
    assert_eq!(
        KytrixAuthService::account_portal_url(&hub),
        "https://account.kytrix.xyz"
    );
    assert_eq!(
        KytrixDataSource::account_portal_url(&hub),
        "https://account.kytrix.xyz"
    );

    let mut session_rx = hub.subscribe_session();
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedOut);
    let mut ent_rx = hub.subscribe_entitlements();
    assert_eq!(*ent_rx.borrow(), None);

    let (started, completion) = block_on(hub.start_browser_login()).unwrap();
    assert_eq!(
        started.authorize_url.as_str(),
        "https://account.kytrix.xyz/login"
    );
    let identity = block_on(completion).unwrap();
    assert_eq!(identity.plan, PlanCode::Pro);
    assert_eq!(identity.identities[0].provider, OAuthProvider::Google);
    assert_eq!(
        hub.session_state(),
        AuthSessionState::SignedIn(identity.clone())
    );
    assert!(block_on(session_rx.changed()).is_ok());
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedIn(identity));

    hub.cancel_pending_login();
    assert_eq!(
        block_on(hub.restore_session()).unwrap(),
        hub.session_state()
    );
    assert_eq!(
        block_on(hub.dashboard_handoff_url()).unwrap().as_str(),
        "https://account.kytrix.xyz/account#test"
    );

    block_on(hub.sign_out()).unwrap();
    assert_eq!(hub.session_state(), AuthSessionState::SignedOut);
    assert!(block_on(session_rx.changed()).is_ok());
    assert_eq!(*session_rx.borrow(), AuthSessionState::SignedOut);

    hub.set_session(AuthSessionState::RefreshOutcomeUnknown);
    assert_eq!(hub.session_state(), AuthSessionState::RefreshOutcomeUnknown);
    assert_eq!(
        block_on(hub.restore_session()).unwrap(),
        AuthSessionState::RefreshOutcomeUnknown
    );

    let ent = SessionEntitlements {
        revision: 3,
        plan: PlanCode::Plus,
        features: PlanFeatures {
            x_feed: 25,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    };
    hub.set_entitlements(Some(ent));
    assert!(block_on(ent_rx.changed()).is_ok());
    assert_eq!(*ent_rx.borrow(), Some(ent));

    hub.set_entitlements(None);
    assert!(block_on(ent_rx.changed()).is_ok());
    assert_eq!(*ent_rx.borrow(), None);
}

#[test]
fn in_memory_kytrix_hub_data_streams_mutations_and_media() {
    let hub = InMemoryKytrixHub::new();

    {
        let mut st = hub.state.write();
        st.etf = Ok(Some(CryptoEtfSnapshot {
            assets: Vec::new(),
            updated_at_ms: UnixMillis::new(100).unwrap(),
        }));
        st.market_indices_catalog = Ok(Some(MarketIndicesCatalog {
            revision: 7,
            categories: Vec::new(),
            indices: Vec::new(),
        }));
        st.calendar = Ok(Some(EconomicCalendarSnapshot {
            window_start: CalendarDate::default(),
            window_end: CalendarDate::default(),
            events: Vec::new(),
            updated_at_ms: UnixMillis::new(200).unwrap(),
        }));
        st.fear_and_greed = Ok(Some(FearAndGreedSnapshot {
            crypto: Some(CryptoFearAndGreedSeries {
                current_score_bps: 5500,
                history: Vec::new(),
                updated_at_ms: UnixMillis::new(250).unwrap(),
            }),
            us_stocks: None,
            updated_at_ms: UnixMillis::new(250).unwrap(),
        }));
    }

    let mut etf_stream = block_on(hub.subscribe_crypto_etf()).unwrap();
    let mut cat_stream = block_on(hub.subscribe_market_indices_catalog()).unwrap();
    let mut cal_stream = block_on(hub.subscribe_economic_calendar()).unwrap();
    let mut fg_stream = block_on(hub.subscribe_fear_and_greed()).unwrap();

    assert_eq!(
        block_on(etf_stream.recv()),
        Some(StreamEvent::Item(CryptoEtfSnapshot {
            assets: Vec::new(),
            updated_at_ms: UnixMillis::new(100).unwrap(),
        }))
    );
    assert_eq!(
        block_on(cat_stream.recv()),
        Some(StreamEvent::Item(MarketIndicesCatalog {
            revision: 7,
            categories: Vec::new(),
            indices: Vec::new(),
        }))
    );
    assert_eq!(
        block_on(cal_stream.recv()),
        Some(StreamEvent::Item(EconomicCalendarSnapshot {
            window_start: CalendarDate::default(),
            window_end: CalendarDate::default(),
            events: Vec::new(),
            updated_at_ms: UnixMillis::new(200).unwrap(),
        }))
    );
    assert_eq!(
        block_on(fg_stream.recv()),
        Some(StreamEvent::Item(FearAndGreedSnapshot {
            crypto: Some(CryptoFearAndGreedSeries {
                current_score_bps: 5500,
                history: Vec::new(),
                updated_at_ms: UnixMillis::new(250).unwrap(),
            }),
            us_stocks: None,
            updated_at_ms: UnixMillis::new(250).unwrap(),
        }))
    );
    let pushed_fg = FearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 6100,
            history: vec![FearAndGreedHistoryPoint {
                date: CalendarDate::default(),
                score_bps: 6100,
            }],
            updated_at_ms: UnixMillis::new(350).unwrap(),
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 4200,
            history: Vec::new(),
            indicators: vec![CnnIndicatorSeries {
                kind: CnnIndicatorKind::MarketVolatilityVix,
                current_score_bps: 4100,
                latest_value: of(19.5),
                history: Vec::new(),
                updated_at_ms: UnixMillis::new(350).unwrap(),
            }],
            updated_at_ms: UnixMillis::new(350).unwrap(),
        }),
        updated_at_ms: UnixMillis::new(350).unwrap(),
    };
    {
        let st = hub.state.read();
        st.fear_and_greed_producers[0].try_push(pushed_fg.clone());
    }
    assert_eq!(
        block_on(fg_stream.recv()),
        Some(StreamEvent::Item(pushed_fg))
    );

    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana)),
        Ok(Vec::new())
    );
    assert_eq!(
        block_on(hub.resolve_x_handle(SmolStr::new_static("https://x.com/@Alice"))),
        Err(KytrixError::NotFound)
    );
    assert_eq!(
        hub.state.read().x_resolve_requests,
        vec![SmolStr::new_static("alice")]
    );
    assert_eq!(
        block_on(hub.resolve_x_handle(SmolStr::new_static("https://evil.com/alice"))),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    assert_eq!(block_on(hub.x_selections()), Ok(Vec::new()));
    assert_eq!(hub.state.read().x_selections_fetches, 1);
    assert_eq!(
        block_on(hub.fetch_x_posts(None, None)),
        Ok(XPostsBatch::default())
    );

    assert!(matches!(
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static("bad-eth"))),
        MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static("bad-sol"))),
        MutationOutcome::Rejected(KytrixError::InvalidArgument { .. })
    ));

    let eth_added =
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static(ETH_ADDR_A)));
    assert!(matches!(eth_added, MutationOutcome::Confirmed(ref v) if v.len() == 1));
    let eth_dup = block_on(hub.add_wallet_selection(
        WalletChain::Ethereum,
        SmolStr::new(ETH_ADDR_A.to_ascii_uppercase()),
    ));
    assert!(matches!(eth_dup, MutationOutcome::Confirmed(ref v) if v.len() == 1));
    let sol_added =
        block_on(hub.add_wallet_selection(WalletChain::Solana, SmolStr::new_static(SOL_ADDR_A)));
    assert!(matches!(sol_added, MutationOutcome::Confirmed(ref v) if v.len() == 1));

    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        block_on(
            hub.remove_wallet_selection(WalletChain::Ethereum, SmolStr::new_static(ETH_ADDR_A))
        ),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static(SOL_ADDR_A))),
        MutationOutcome::Confirmed(Vec::new())
    );

    let x_added = block_on(hub.add_x_selection(42));
    match x_added {
        MutationOutcome::Confirmed(list) => {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].x_user_id, 42);
            assert_eq!(list[0].status, XSelectionStatus::Active);
            assert_eq!(list[0].swaps_used_30d, 0);
            assert_eq!(list[0].swaps_limit_30d, 30);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    let x_dup = block_on(hub.add_x_selection(42));
    assert!(matches!(x_dup, MutationOutcome::Confirmed(ref list) if list.len() == 1));
    assert_eq!(block_on(hub.x_selections()).unwrap().len(), 1);
    assert_eq!(hub.state.read().x_selections_fetches, 2);
    assert_eq!(
        block_on(hub.remove_x_selection(42)),
        MutationOutcome::Confirmed(Vec::new())
    );
    assert!(block_on(hub.x_selections()).unwrap().is_empty());

    {
        let mut st = hub.state.write();
        st.x_posts = Ok(XPostsBatch {
            posts: vec![
                XPost {
                    content: XPostContent {
                        post_id: 10,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 1,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    edit_root_id: 10,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                },
                XPost {
                    content: XPostContent {
                        post_id: 11,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 2,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    edit_root_id: 11,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                },
                XPost {
                    content: XPostContent {
                        post_id: 12,
                        timestamp_ms: UnixMillis::ZERO,
                        x_user_id: 1,
                        text_segments: Vec::new(),
                        media: Vec::new(),
                    },
                    edit_root_id: 12,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                },
            ],
            profiles: Vec::new(),
        });
    }
    let filtered = block_on(hub.fetch_x_posts(Some(1), Some(1))).unwrap();
    assert_eq!(filtered.posts.len(), 1);
    assert_eq!(filtered.posts[0].content.post_id, 10);

    let alice_profile = XUserProfile {
        x_user_id: 77,
        username: SmolStr::new_static("alice"),
        display_name: SmolStr::new_static("Alice"),
        avatar_url: SmolStr::new_static(""),
        verified: true,
        revision: 1,
        description: SmolStr::new_static("bio"),
        followers_count: 10,
        following_count: 5,
        protected: false,
    };
    {
        let mut st = hub.state.write();
        st.etf = Err(KytrixError::UpstreamUnavailable);
        st.market_indices_catalog = Err(KytrixError::QuotaExceeded);
        st.calendar = Err(KytrixError::Timeout);
        st.fear_and_greed = Err(KytrixError::RateLimited);
        st.eth_selections = Err(KytrixError::NotSignedIn);
        st.sol_selections = Err(KytrixError::NotSignedIn);
        st.x_selections = Err(KytrixError::NotSignedIn);
        st.x_resolved_profiles
            .insert(SmolStr::new_static("alice"), Ok(alice_profile.clone()));
        st.x_resolve_default = Some(Err(KytrixError::ProtectedAccount));
        st.x_posts = Err(KytrixError::QuotaExceeded);
        st.media.insert(
            SmolStr::new_static("https://cdn.example.com/a.png"),
            Bytes::from_static(b"png-bytes"),
        );
    }

    assert_eq!(
        block_on(hub.subscribe_crypto_etf()).err(),
        Some(KytrixError::UpstreamUnavailable)
    );
    assert_eq!(
        block_on(hub.subscribe_market_indices_catalog()).err(),
        Some(KytrixError::QuotaExceeded)
    );
    assert_eq!(
        block_on(hub.subscribe_economic_calendar()).err(),
        Some(KytrixError::Timeout)
    );
    assert_eq!(
        block_on(hub.subscribe_fear_and_greed()).err(),
        Some(KytrixError::RateLimited)
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Ethereum)),
        Err(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.wallet_selections(WalletChain::Solana)),
        Err(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.add_wallet_selection(WalletChain::Ethereum, SmolStr::new_static(ETH_ADDR_A))),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.remove_wallet_selection(WalletChain::Solana, SmolStr::new_static(SOL_ADDR_A))),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    assert_eq!(block_on(hub.x_selections()), Err(KytrixError::NotSignedIn));
    assert_eq!(
        block_on(hub.add_x_selection(99)),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.remove_x_selection(99)),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    assert_eq!(
        block_on(hub.resolve_x_handle(SmolStr::new_static("@alice"))),
        Ok(alice_profile)
    );
    assert_eq!(
        block_on(hub.resolve_x_handle(SmolStr::new_static("bob"))),
        Err(KytrixError::ProtectedAccount)
    );
    assert_eq!(
        block_on(hub.fetch_x_posts(None, None)),
        Err(KytrixError::QuotaExceeded)
    );

    let mut news_stream = block_on(hub.subscribe_news()).unwrap();
    let mut index_stream =
        block_on(hub.subscribe_market_indices(vec![SmolStr::new_static("SPX")])).unwrap();
    let mut eth_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Ethereum)).unwrap();
    let mut sol_stream = block_on(hub.subscribe_wallet_transfers(WalletChain::Solana)).unwrap();
    let mut x_stream = block_on(hub.subscribe_x()).unwrap();

    let news_event = NewsEvent::Item(NewsItem {
        id: SmolStr::new_static("n1"),
        kind: NewsKind::General,
        channel: None,
        title: None,
        content: SmolStr::new_static("headline"),
        url: None,
        published_at_ms: UnixMillis::ZERO,
    });
    let index_quote = MarketIndexQuote {
        code: SmolStr::new_static("SPX"),
        last_price: ff(5000.0),
        open_price: ff(5000.0),
        high_price: ff(5000.0),
        low_price: ff(5000.0),
        prev_close_price: ff(5000.0),
        change_pct: ff(0.0),
        is_trading: true,
        timestamp_ms: UnixMillis::ZERO,
    };
    let eth_transfer = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: SmolStr::new_static("e1"),
        tx_hash: SmolStr::new_static("0xdeadbeef"),
        from_address: Some(evm_wallet(ETH_ADDR_A)),
        to_address: Some(evm_wallet(ETH_ADDR_B)),
        amount: Decimal::ONE,
        token_symbol: SmolStr::new_static("ETH"),
        token_address: None,
        token_decimals: Some(18),
        asset_kind: WalletAssetKind::Native,
        tx_kind: WalletTxKind::Transfer,
        usd_value: Some(Decimal::new(2500, 0)),
        timestamp_ms: UnixMillis::ZERO,
    };
    let sol_transfer = WalletTransfer {
        chain: WalletChain::Solana,
        event_id: SmolStr::new_static("s1"),
        tx_hash: SmolStr::new_static("5sig"),
        from_address: None,
        to_address: Some(sol_wallet(SOL_ADDR_B)),
        amount: Decimal::new(2, 0),
        token_symbol: SmolStr::new_static("SOL"),
        token_address: None,
        token_decimals: Some(9),
        asset_kind: WalletAssetKind::Native,
        tx_kind: WalletTxKind::Transfer,
        usd_value: None,
        timestamp_ms: UnixMillis::ZERO,
    };
    let x_event = XFeedEvent::Post {
        post: XPost {
            content: XPostContent {
                post_id: 1,
                timestamp_ms: UnixMillis::ZERO,
                x_user_id: 1,
                text_segments: Vec::new(),
                media: Vec::new(),
            },
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        },
        profiles: Vec::new(),
    };

    {
        let st = hub.state.read();
        st.news_producers[0].try_push(news_event.clone());
        st.index_producers[0]
            .producer
            .try_push(MarketIndexEvent::Quote(index_quote.clone()));
        st.eth_producers[0].try_push(eth_transfer.clone());
        st.sol_producers[0].try_push(sol_transfer.clone());
        st.x_producers[0].try_push(x_event.clone());
    }

    assert_eq!(
        block_on(news_stream.recv()),
        Some(StreamEvent::Item(news_event))
    );
    assert_eq!(
        block_on(index_stream.recv()),
        Some(StreamEvent::Item(MarketIndexEvent::Quote(index_quote)))
    );
    assert_eq!(
        block_on(eth_stream.recv()),
        Some(StreamEvent::Item(eth_transfer))
    );
    assert_eq!(
        block_on(sol_stream.recv()),
        Some(StreamEvent::Item(sol_transfer))
    );
    assert_eq!(block_on(x_stream.recv()), Some(StreamEvent::Item(x_event)));

    let cancel = CancellationToken::new();
    let media_url = "https://cdn.example.com/a.png";
    assert_eq!(
        block_on(hub.fetch(media_url, false, &cancel)),
        Ok(Bytes::from_static(b"png-bytes"))
    );
    assert_eq!(
        block_on(hub.fetch("https://cdn.example.com/missing.png", true, &cancel)),
        Err(KytrixError::NotFound)
    );
    cancel.cancel();
    assert_eq!(
        block_on(hub.fetch(media_url, false, &cancel)),
        Err(KytrixError::Cancelled)
    );
    let fresh_cancel = CancellationToken::new();
    block_on(hub.evict(media_url));
    assert_eq!(
        block_on(hub.fetch(media_url, false, &fresh_cancel)),
        Err(KytrixError::NotFound)
    );

    drop(news_stream);
    let _news2 = block_on(hub.subscribe_news()).unwrap();
    assert_eq!(hub.state.read().news_producers.len(), 1);
    let _ = InMemoryKytrixState::default();
}

#[test]
fn in_memory_kytrix_hub_calendar_range_detail_and_guards() {
    let hub = InMemoryKytrixHub::new();
    let d1 = CalendarDate {
        year: 2026,
        month: 3,
        day: 18,
    };
    let d2 = CalendarDate {
        year: 2026,
        month: 3,
        day: 19,
    };
    let d3 = CalendarDate {
        year: 2026,
        month: 3,
        day: 20,
    };

    assert_eq!(
        block_on(hub.fetch_economic_calendar_range(d1, d2)).unwrap(),
        EconomicCalendarRange {
            from: d1,
            to: d2,
            events: Vec::new(),
            fetched_at_ms: UnixMillis::ZERO,
        }
    );

    let ev_timed = CalendarEvent {
        event_id: SmolStr::new_static("ev-1"),
        series_id: Some(SmolStr::new_static("s-1")),
        date: d2,
        seconds_of_day: SecondOfDay::new(45_000),
        country_code: AsciiCode16::new_static("US"),
        currency: Some(AsciiCode8::new_static("USD")),
        category: CalendarCategory::Inflation,
        name: SmolStr::new_static("CPI"),
        importance: CalendarImportance::High,
        reference: None,
        metrics: CalendarEventMetrics::default(),
        polarity: CalendarPolarity::HigherIsStronger,
    };
    let ev_all_day = CalendarEvent {
        event_id: SmolStr::new_static("ev-2"),
        series_id: None,
        date: d2,
        seconds_of_day: None,
        country_code: AsciiCode16::new_static("JP"),
        currency: Some(AsciiCode8::new_static("JPY")),
        category: CalendarCategory::Holiday,
        name: SmolStr::new_static("Holiday"),
        importance: CalendarImportance::Low,
        reference: None,
        metrics: CalendarEventMetrics::default(),
        polarity: CalendarPolarity::Neutral,
    };
    let ev_outside = CalendarEvent {
        event_id: SmolStr::new_static("ev-3"),
        date: d3,
        ..ev_timed.clone()
    };

    {
        let mut st = hub.state.write();
        st.calendar = Ok(Some(EconomicCalendarSnapshot {
            window_start: d1,
            window_end: d3,
            events: vec![ev_timed.clone(), ev_all_day, ev_outside],
            updated_at_ms: UnixMillis::new(500).unwrap(),
        }));
        st.calendar_ranges.insert(
            (d1, d1),
            Ok(EconomicCalendarRange {
                from: d1,
                to: d1,
                events: vec![ev_timed],
                fetched_at_ms: UnixMillis::new(900).unwrap(),
            }),
        );
        let history: Vec<_> = (1..=45)
            .map(|idx| CalendarHistoryPoint {
                date: CalendarDate {
                    year: 2026,
                    month: 1,
                    day: ((idx % 28) + 1) as u8,
                },
                reference: None,
                actual: None,
                forecast: None,
                previous: None,
            })
            .collect();
        st.calendar_details.insert(
            SmolStr::new_static("ev-1"),
            Ok(EconomicCalendarDetail {
                event_id: SmolStr::new_static("ev-1"),
                series_id: Some(SmolStr::new_static("s-1")),
                description: Some(SmolStr::new_static("desc")),
                source: Some(SmolStr::new_static("BLS")),
                source_url: Some(SmolStr::new_static("https://www.bls.gov")),
                history: history.clone(),
            }),
        );
        st.calendar_details.insert(
            SmolStr::new_static("s-series-only"),
            Ok(EconomicCalendarDetail {
                event_id: SmolStr::new_static("ev-other"),
                series_id: Some(SmolStr::new_static("s-series-only")),
                description: None,
                source: None,
                source_url: None,
                history,
            }),
        );
        st.calendar_details
            .insert(SmolStr::new_static("ev-err"), Err(KytrixError::Timeout));
    }

    let sliced = block_on(hub.fetch_economic_calendar_range(d1, d2)).unwrap();
    assert_eq!(sliced.events.len(), 2);
    assert_eq!(sliced.events[0].event_id, "ev-2");
    assert_eq!(sliced.events[1].event_id, "ev-1");

    let exact = block_on(hub.fetch_economic_calendar_range(d1, d1)).unwrap();
    assert_eq!(exact.fetched_at_ms.as_i64(), 900);

    let bad_from = CalendarDate {
        year: 2026,
        month: 2,
        day: 29,
    };
    let bad_to = CalendarDate {
        year: 2026,
        month: 4,
        day: 31,
    };
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_range(bad_from, d2)),
        Err(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_range(d1, bad_to)),
        Err(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_range(d3, d1)),
        Err(KytrixError::InvalidArgument { .. })
    ));
    let start_94 = CalendarDate {
        year: 2026,
        month: 1,
        day: 1,
    };
    let end_94 = CalendarDate {
        year: 2026,
        month: 4,
        day: 5,
    };
    assert_eq!(
        start_94.days_until(end_94),
        Some(MAX_CALENDAR_RANGE_DAYS + 1)
    );
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_range(start_94, end_94)),
        Err(KytrixError::InvalidArgument { .. })
    ));

    let detail_default =
        block_on(hub.fetch_economic_calendar_detail(SmolStr::new_static("ev-1"), None, None))
            .unwrap();
    assert_eq!(
        detail_default.history.len(),
        usize::from(DEFAULT_CALENDAR_HISTORY_LIMIT)
    );

    let detail_by_series = block_on(hub.fetch_economic_calendar_detail(
        SmolStr::new_static("missing-ev"),
        Some(SmolStr::new_static("s-series-only")),
        Some(10),
    ))
    .unwrap();
    assert_eq!(detail_by_series.history.len(), 10);

    assert_eq!(
        block_on(
            hub.fetch_economic_calendar_detail(SmolStr::new_static("missing-ev"), None, None,)
        ),
        Err(KytrixError::NotFound)
    );
    assert_eq!(
        block_on(hub.fetch_economic_calendar_detail(SmolStr::new_static("ev-err"), None, None,)),
        Err(KytrixError::Timeout)
    );
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_detail(SmolStr::new_static("   "), None, None,)),
        Err(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_detail(
            SmolStr::new_static("ev-1"),
            Some(SmolStr::new_static("\n")),
            None,
        )),
        Err(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_detail(SmolStr::new_static("ev-1"), None, Some(0),)),
        Err(KytrixError::InvalidArgument { .. })
    ));
    assert!(matches!(
        block_on(hub.fetch_economic_calendar_detail(
            SmolStr::new_static("ev-1"),
            None,
            Some(MAX_CALENDAR_HISTORY_LIMIT + 1),
        )),
        Err(KytrixError::InvalidArgument { .. })
    ));

    {
        let mut st = hub.state.write();
        st.calendar = Err(KytrixError::UpstreamUnavailable);
        assert_eq!(st.calendar_range_calls.len(), 7);
        assert_eq!(st.calendar_detail_calls.len(), 8);
    }
    assert_eq!(
        block_on(hub.fetch_economic_calendar_range(d1, d2)),
        Err(KytrixError::UpstreamUnavailable)
    );
}

#[test]
fn in_memory_kytrix_hub_concurrent_readers_writers_and_stream_backpressure() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let hub = Arc::new(InMemoryKytrixHub::new());
        let mut session_rx = hub.subscribe_session();
        let mut ent_rx = hub.subscribe_entitlements();

        let w_hub = Arc::clone(&hub);
        let writer = tokio::spawn(async move {
            for idx in 0..30u64 {
                let addr = SmolStr::new(format!("0x{idx:040x}"));
                assert!(matches!(
                    w_hub
                        .add_wallet_selection(WalletChain::Ethereum, addr.clone())
                        .await,
                    MutationOutcome::Confirmed(_)
                ));
                if idx.is_multiple_of(2) {
                    w_hub.set_session(AuthSessionState::SignedIn(AccountIdentity {
                        user_id: SmolStr::new(format!("user-{idx}")),
                        display_name: SmolStr::new(format!("User {idx}")),
                        plan: PlanCode::Pro,
                        identities: Vec::new(),
                    }));
                } else {
                    w_hub.set_session(AuthSessionState::SignedOut);
                }
                w_hub.set_entitlements(Some(SessionEntitlements {
                    revision: idx,
                    plan: PlanCode::Pro,
                    features: PlanFeatures::default(),
                    next_change_at: None,
                }));
                let _ = w_hub
                    .remove_wallet_selection(WalletChain::Ethereum, addr)
                    .await;
                tokio::task::yield_now().await;
            }
        });

        let mut readers = Vec::new();
        for _ in 0..4 {
            let r_hub = Arc::clone(&hub);
            readers.push(tokio::spawn(async move {
                for _ in 0..50 {
                    let _ = r_hub.session_state();
                    let _ = r_hub.wallet_selections(WalletChain::Ethereum).await;
                    tokio::task::yield_now().await;
                }
            }));
        }

        writer.await.unwrap();
        for r in readers {
            r.await.unwrap();
        }
        let _ = session_rx.borrow_and_update();
        assert!(ent_rx.borrow_and_update().as_ref().unwrap().revision >= 29);
        assert!(
            hub.wallet_selections(WalletChain::Ethereum)
                .await
                .unwrap()
                .is_empty()
        );

        let mut news_stream = hub.subscribe_news().await.unwrap();
        let dropped_stream = hub.subscribe_news().await.unwrap();
        drop(dropped_stream);

        {
            let st = hub.state.read();
            let sample_news = NewsEvent::Item(NewsItem {
                id: SmolStr::new_static("sample"),
                kind: NewsKind::Crypto,
                channel: None,
                title: None,
                content: SmolStr::new_static("x"),
                url: None,
                published_at_ms: UnixMillis::ZERO,
            });
            assert!(st.news_producers[1].is_closed());
            assert_eq!(
                st.news_producers[1].try_push(sample_news),
                PushOutcome::Closed
            );

            for i in 0..64i64 {
                let item = NewsEvent::Item(NewsItem {
                    id: SmolStr::new(format!("id-{i}")),
                    kind: NewsKind::General,
                    channel: None,
                    title: None,
                    content: SmolStr::new(format!("n-{i}")),
                    url: None,
                    published_at_ms: UnixMillis::new(i).unwrap(),
                });
                assert_eq!(st.news_producers[0].try_push(item), PushOutcome::Delivered);
            }
            let overflow_item = NewsEvent::Item(NewsItem {
                id: SmolStr::new_static("overflow"),
                kind: NewsKind::Political,
                channel: None,
                title: None,
                content: SmolStr::new_static("overflow"),
                url: None,
                published_at_ms: UnixMillis::new(64).unwrap(),
            });
            assert_eq!(
                st.news_producers[0].try_push(overflow_item),
                PushOutcome::BackpressureGap
            );
        }

        assert_eq!(news_stream.state(), StreamState::Resyncing);
        assert_eq!(news_stream.recv().await, Some(StreamEvent::GapDetected));
        for i in 0..64i64 {
            match news_stream.recv().await {
                Some(StreamEvent::Item(NewsEvent::Item(item))) => {
                    assert_eq!(item.published_at_ms.as_i64(), i);
                }
                other => panic!("expected news item {i}, got {other:?}"),
            }
        }
    });
}

#[test]
fn in_memory_kytrix_hub_market_index_replay_filtering_and_publish_helpers() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let hub = InMemoryKytrixHub::new();

        let codes: Vec<SmolStr> = (0..256)
            .map(|i| SmolStr::new(format!("IDX{i:03}")))
            .collect();
        for (i, code) in codes.iter().enumerate() {
            let ts = UnixMillis::new(1_750_000_000_000 + (i as i64) * 1_000).unwrap();
            hub.publish_market_index_quote(MarketIndexQuote {
                code: code.clone(),
                last_price: ff(100.0 + (i as f64)),
                open_price: ff(100.0),
                high_price: ff(101.0 + (i as f64)),
                low_price: ff(99.0),
                prev_close_price: ff(100.0),
                change_pct: ff(0.5),
                is_trading: true,
                timestamp_ms: ts,
            });
            hub.publish_market_index_intraday(MarketIndexIntradaySeries {
                code: code.clone(),
                prev_close_price: ff(100.0),
                is_previous_session: false,
                points: vec![MarketIndexIntradayPoint {
                    timestamp_ms: ts,
                    price: ff(100.0 + (i as f64)),
                }],
            });
        }

        let mut dup_codes = vec![codes[0].clone()];
        dup_codes.extend(codes.iter().cloned());
        let mut full_stream = hub.subscribe_market_indices(dup_codes).await.unwrap();
        for code in &codes {
            let first = full_stream.recv().await;
            assert!(
                matches!(
                    first,
                    Some(StreamEvent::Item(MarketIndexEvent::Intraday(ref s))) if s.code == *code
                ),
                "expected Intraday first for {code}, got {first:?}"
            );
            let second = full_stream.recv().await;
            assert!(
                matches!(
                    second,
                    Some(StreamEvent::Item(MarketIndexEvent::Quote(ref q))) if q.code == *code
                ),
                "expected Quote second for {code}, got {second:?}"
            );
        }

        let mut only_one_stream = hub
            .subscribe_market_indices(vec![SmolStr::new_static("IDX001")])
            .await
            .unwrap();
        let _ = only_one_stream.recv().await;
        let _ = only_one_stream.recv().await;

        let dead_stream = hub
            .subscribe_market_indices(vec![SmolStr::new_static("IDX000")])
            .await
            .unwrap();
        drop(dead_stream);

        let live_intraday = MarketIndexIntradaySeries {
            code: SmolStr::new_static("IDX000"),
            prev_close_price: ff(100.0),
            is_previous_session: true,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: UnixMillis::new(1_750_000_999_000).unwrap(),
                price: ff(105.0),
            }],
        };
        let live_quote = MarketIndexQuote {
            code: SmolStr::new_static("IDX000"),
            last_price: ff(105.0),
            open_price: ff(100.0),
            high_price: ff(106.0),
            low_price: ff(99.5),
            prev_close_price: ff(100.0),
            change_pct: ff(5.0),
            is_trading: false,
            timestamp_ms: UnixMillis::new(1_750_000_999_000).unwrap(),
        };
        hub.publish_market_index_intraday(live_intraday.clone());
        hub.publish_market_index_quote(live_quote.clone());

        assert_eq!(
            full_stream.recv().await,
            Some(StreamEvent::Item(MarketIndexEvent::Intraday(live_intraday)))
        );
        assert_eq!(
            full_stream.recv().await,
            Some(StreamEvent::Item(MarketIndexEvent::Quote(live_quote)))
        );

        let quote_for_one = MarketIndexQuote {
            code: SmolStr::new_static("IDX001"),
            last_price: ff(200.0),
            open_price: ff(199.0),
            high_price: ff(201.0),
            low_price: ff(198.0),
            prev_close_price: ff(199.0),
            change_pct: ff(0.5),
            is_trading: true,
            timestamp_ms: UnixMillis::new(1_750_001_000_000).unwrap(),
        };
        hub.publish_market_index_quote(quote_for_one.clone());
        assert_eq!(
            only_one_stream.recv().await,
            Some(StreamEvent::Item(MarketIndexEvent::Quote(quote_for_one)))
        );
        assert_eq!(hub.state.read().index_producers.len(), 2);
    });
}
