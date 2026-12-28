use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use proptest::prelude::*;
use semver::Version;
use smol_str::SmolStr;
use url::Url;
use uuid::Uuid;

use crate::{
    address::{AddressError, EvmAddress, EvmTxHash, SolanaAddress, WalletAddress},
    decimal::{
        Decimal, MAX_FORMAT_DECIMAL_PLACES, decimal_ceil_to_tick, decimal_floor_to_tick,
        format_decimal_places, parse_decimal, parse_non_negative_decimal, parse_positive_decimal,
    },
    download::{
        BoxFuture, DownloadFailure, DownloadId, DownloadRequest, DownloadStatus, DownloadTask,
        ReleaseFetchError, ReleaseFormat, ReleaseManifest, ReleasePlatformAsset,
    },
    error::LocalizedError,
    stream::{PushOutcome, StreamCloseReason, StreamEvent, StreamState, data_stream_channel},
    time::{
        UnixMillis, days_in_month, is_leap_year, is_valid_ymd, ymd_to_epoch_days,
        ymd_to_epoch_days_unchecked,
    },
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};

#[test]
fn decimal_parse_and_sign_filter_edge_cases() {
    assert_eq!(parse_decimal(""), None);
    assert_eq!(parse_decimal("  \t\n "), None);
    assert_eq!(parse_decimal(" 123.45 "), Some(Decimal::new(12345, 2)));
    assert_eq!(parse_decimal("-98.765"), Some(Decimal::new(-98765, 3)));
    assert_eq!(parse_decimal("1.25e-2"), Some(Decimal::new(125, 4)));
    assert_eq!(parse_decimal("1.25E2"), Some(Decimal::new(125, 0)));
    assert_eq!(parse_decimal("1.25e+2"), Some(Decimal::new(125, 0)));
    assert_eq!(parse_decimal("0e10"), Some(Decimal::ZERO));
    assert_eq!(parse_decimal("-0e-5"), Some(Decimal::ZERO));
    assert_eq!(
        parse_decimal("0.00001e30"),
        Some(Decimal::from_i128_with_scale(
            10_000_000_000_000_000_000_000_000,
            0
        ))
    );
    assert_eq!(parse_decimal("1000e-29"), Some(Decimal::new(1, 26)));
    assert_eq!(parse_decimal("1.00000000000000000000000000009"), None);
    assert_eq!(parse_decimal("1.00000000000000000000000000009e0"), None);
    assert_eq!(parse_decimal("nope"), None);
    assert_eq!(parse_decimal("1.2.3"), None);
    assert_eq!(parse_decimal("1e"), None);
    assert_eq!(parse_decimal("1e+"), None);
    assert_eq!(parse_decimal("1e-"), None);
    assert_eq!(parse_decimal("1e1a"), None);
    assert_eq!(parse_decimal("1e999999999999999999999999"), None);

    assert_eq!(parse_non_negative_decimal("0"), Some(Decimal::ZERO));
    assert_eq!(parse_non_negative_decimal("0.00"), Some(Decimal::ZERO));
    assert_eq!(parse_non_negative_decimal("-1"), None);
    assert_eq!(parse_non_negative_decimal("-0.0001"), None);
    assert_eq!(parse_non_negative_decimal("bad"), None);

    assert_eq!(parse_positive_decimal("0.1"), Some(Decimal::new(1, 1)));
    assert_eq!(parse_positive_decimal("0"), None);
    assert_eq!(parse_positive_decimal("-0.1"), None);
    assert_eq!(parse_positive_decimal("bad"), None);
}

#[test]
fn decimal_tick_rounding_exactness_and_formatting_boundaries() {
    let tick = Decimal::new(25, 2);
    let price = Decimal::new(1037, 2);
    assert_eq!(
        decimal_floor_to_tick(price, tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(price, tick),
        Some(Decimal::new(1050, 2))
    );
    assert_eq!(
        decimal_floor_to_tick(Decimal::new(1025, 2), tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::new(1025, 2), tick),
        Some(Decimal::new(1025, 2))
    );
    assert_eq!(
        decimal_floor_to_tick(Decimal::new(-1037, 2), tick),
        Some(Decimal::new(-1050, 2))
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::new(-1037, 2), tick),
        Some(Decimal::new(-1025, 2))
    );

    let three = Decimal::from(3);
    let below_three = Decimal::from_str_exact("2.9999999999999999999999999999").unwrap();
    let above_three = Decimal::from_str_exact("3.0000000000000000000000000001").unwrap();
    assert_eq!(
        decimal_floor_to_tick(below_three, three),
        Some(Decimal::ZERO)
    );
    assert_eq!(decimal_ceil_to_tick(below_three, three), Some(three));
    assert_eq!(decimal_floor_to_tick(above_three, three), Some(three));
    assert_eq!(
        decimal_ceil_to_tick(above_three, three),
        Some(Decimal::from(6))
    );

    let big_near_mult = Decimal::from_i128_with_scale(29_999_999_999_999_999_999_999_999_999, 0);
    assert_eq!(
        decimal_floor_to_tick(big_near_mult, three),
        Some(Decimal::from_i128_with_scale(
            29_999_999_999_999_999_999_999_999_997,
            0
        ))
    );

    let eleven = Decimal::from(11);
    let max_floor_11 = decimal_floor_to_tick(Decimal::MAX, eleven).unwrap();
    assert!(max_floor_11 <= Decimal::MAX);
    assert_eq!(max_floor_11 % eleven, Decimal::ZERO);
    assert_eq!(Decimal::MAX - max_floor_11, Decimal::from(8));
    assert_eq!(decimal_ceil_to_tick(Decimal::MAX, eleven), None);

    let max_exact_5 = decimal_ceil_to_tick(Decimal::MAX, Decimal::from(5));
    assert_eq!(max_exact_5, Some(Decimal::MAX));

    assert_eq!(decimal_floor_to_tick(price, Decimal::ZERO), None);
    assert_eq!(decimal_ceil_to_tick(price, Decimal::ZERO), None);
    assert_eq!(decimal_floor_to_tick(price, Decimal::new(-1, 2)), None);
    assert_eq!(decimal_ceil_to_tick(price, Decimal::new(-1, 2)), None);
    assert_eq!(
        decimal_floor_to_tick(Decimal::MAX, Decimal::new(1, 28)),
        None
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MAX, Decimal::new(1, 28)),
        None
    );

    assert_eq!(
        format_decimal_places(Decimal::new(12345, 3), 2).as_str(),
        "12.35"
    );
    assert_eq!(
        format_decimal_places(Decimal::new(-12345, 3), 2).as_str(),
        "-12.35"
    );
    assert_eq!(
        format_decimal_places(Decimal::new(12345, 3), 0).as_str(),
        "12"
    );
    assert_eq!(format_decimal_places(Decimal::ZERO, 4).as_str(), "0.0000");

    let mut neg_zero = Decimal::ZERO;
    neg_zero.set_sign_negative(true);
    assert_eq!(format_decimal_places(neg_zero, 2).as_str(), "0.00");
    assert_eq!(
        format_decimal_places(Decimal::new(-1, 3), 2).as_str(),
        "0.00"
    );

    let max_zero_scale = format_decimal_places(Decimal::MAX, 0);
    assert_eq!(parse_decimal(max_zero_scale.as_str()), Some(Decimal::MAX));

    let padded = format_decimal_places(Decimal::new(123456789, 0), 8);
    assert_eq!(padded.as_str(), "123456789.00000000");
    assert_eq!(
        parse_decimal(padded.as_str()),
        Some(Decimal::new(123456789, 0))
    );

    let padded_frac = format_decimal_places(Decimal::new(123, 1), 4);
    assert_eq!(padded_frac.as_str(), "12.3000");

    let max_28 = format_decimal_places(Decimal::MAX, 28);
    assert_eq!(max_28.len(), 58);
    assert_eq!(
        max_28.as_str(),
        format!("{}.{}", Decimal::MAX, "0".repeat(28))
    );

    let max_40 = format_decimal_places(Decimal::MAX, 40);
    assert_eq!(max_40.len(), 70);
    assert_eq!(
        max_40.as_str(),
        format!("{}.{}", Decimal::MAX, "0".repeat(40))
    );

    let min_40 = format_decimal_places(Decimal::MIN, 40);
    assert_eq!(min_40.len(), 71);
    assert_eq!(
        min_40.as_str(),
        format!("{}.{}", Decimal::MIN, "0".repeat(40))
    );

    let capped = format_decimal_places(Decimal::ONE, u32::MAX);
    let (_, frac) = capped.as_str().split_once('.').unwrap();
    assert_eq!(frac.len(), MAX_FORMAT_DECIMAL_PLACES as usize);
}

proptest! {
    #[test]
    fn decimal_parse_and_scientific_roundtrip(
        mantissa in -9_999_999_999_999_i128..=9_999_999_999_999_i128,
        scale in 0u32..=12u32,
    ) {
        let value = Decimal::from_i128_with_scale(mantissa, scale);
        let text = value.to_string();
        prop_assert_eq!(parse_decimal(&text), Some(value));

        let sci = format!("{mantissa}e-{scale}");
        prop_assert_eq!(parse_decimal(&sci), Some(value));

        let non_neg = parse_non_negative_decimal(&text);
        if value.is_sign_negative() {
            prop_assert_eq!(non_neg, None);
        } else {
            prop_assert_eq!(non_neg, Some(value));
        }

        let pos = parse_positive_decimal(&text);
        if value > Decimal::ZERO {
            prop_assert_eq!(pos, Some(value));
        } else {
            prop_assert_eq!(pos, None);
        }
    }

    #[test]
    fn decimal_tick_rounding_invariants_full_scale(
        mantissa in -10_000_000_000_i128..=10_000_000_000_i128,
        scale in 0u32..=28u32,
        tick_mantissa in 1i64..=10_000i64,
        tick_scale in 0u32..=12u32,
    ) {
        let value = Decimal::from_i128_with_scale(mantissa, scale);
        let tick = Decimal::from_i128_with_scale(i128::from(tick_mantissa), tick_scale);

        if let Some(floored) = decimal_floor_to_tick(value, tick) {
            prop_assert!(floored <= value);
            if let Some(next) = floored.checked_add(tick) {
                prop_assert!(value < next);
            }
            prop_assert_eq!(decimal_floor_to_tick(floored, tick), Some(floored));
            prop_assert_eq!(decimal_ceil_to_tick(floored, tick), Some(floored));
        }
        if let Some(ceiled) = decimal_ceil_to_tick(value, tick) {
            prop_assert!(value <= ceiled);
            if let Some(prev) = ceiled.checked_sub(tick) {
                prop_assert!(prev < value);
            }
            prop_assert_eq!(decimal_floor_to_tick(ceiled, tick), Some(ceiled));
            prop_assert_eq!(decimal_ceil_to_tick(ceiled, tick), Some(ceiled));
        }
    }

    #[test]
    fn decimal_format_places_precision_and_roundtrip(
        mantissa in -1_000_000_000i64..=1_000_000_000i64,
        scale in 0u32..=8u32,
        places in 0u32..=40u32,
    ) {
        let value = Decimal::from_i128_with_scale(i128::from(mantissa), scale);
        let formatted = format_decimal_places(value, places);
        if places <= 18 {
            prop_assert!(parse_decimal(formatted.as_str()).is_some());
        }

        if places > 0 {
            let (_, frac) = formatted.as_str().split_once('.').unwrap();
            prop_assert_eq!(frac.len(), places as usize);
        } else {
            prop_assert!(!formatted.as_str().contains('.'));
        }
    }
}

#[test]
fn unix_millis_and_gregorian_calendar_helpers() {
    assert_eq!(UnixMillis::default(), UnixMillis::ZERO);
    assert!(UnixMillis::now().as_i64() > 0);
    assert_eq!(UnixMillis::new(-1), None);
    assert_eq!(UnixMillis::new(0), Some(UnixMillis::ZERO));
    assert_eq!(UnixMillis::from_u128_saturating(0), UnixMillis::ZERO);
    assert_eq!(UnixMillis::from_u128_saturating(u128::MAX), UnixMillis::MAX);
    assert_eq!(UnixMillis::MAX.as_i64(), i64::MAX);

    let ts = UnixMillis::new(1_700_000_000_000).unwrap();
    assert_eq!(ts.as_i64(), 1_700_000_000_000);
    assert_eq!(ts.as_secs(), 1_700_000_000);

    assert_eq!(UnixMillis::from_secs(-1), None);
    assert_eq!(UnixMillis::from_secs(0), Some(UnixMillis::ZERO));
    assert_eq!(UnixMillis::from_secs(12), UnixMillis::new(12_000));
    assert_eq!(
        UnixMillis::from_secs(i64::MAX / 1000),
        UnixMillis::new((i64::MAX / 1000) * 1000)
    );
    assert_eq!(UnixMillis::from_secs((i64::MAX / 1000) + 1), None);
    assert_eq!(UnixMillis::from_secs(i64::MAX), None);

    assert_eq!(ts.checked_add_ms(500), UnixMillis::new(1_700_000_000_500));
    assert_eq!(ts.checked_add_ms(-500), UnixMillis::new(1_699_999_999_500));
    assert_eq!(ts.checked_add_ms(i64::MAX), None);
    assert_eq!(UnixMillis::ZERO.checked_add_ms(-1), None);
    assert_eq!(ts.checked_sub_ms(1000), UnixMillis::new(1_699_999_999_000));
    assert_eq!(ts.checked_sub_ms(-500), UnixMillis::new(1_700_000_000_500));
    assert_eq!(UnixMillis::ZERO.checked_sub_ms(1), None);
    assert_eq!(ts.checked_sub_ms(i64::MIN), None);

    let mut set = HashSet::new();
    set.insert(ts);
    assert!(set.contains(&ts));
    assert!(ts > UnixMillis::ZERO);
    assert_eq!(ts.cmp(&UnixMillis::ZERO), Ordering::Greater);
    assert_eq!(ts.partial_cmp(&UnixMillis::ZERO), Some(Ordering::Greater));

    let json = serde_json::to_string(&ts).unwrap();
    assert_eq!(serde_json::from_str::<UnixMillis>(&json).unwrap(), ts);
    assert!(serde_json::from_str::<UnixMillis>("-5").is_err());
    assert!(serde_json::from_str::<UnixMillis>("\"bad\"").is_err());

    assert!(is_leap_year(2000));
    assert!(is_leap_year(2024));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2026));
    assert!(!is_leap_year(2100));
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2026, 2), 28);
    assert_eq!(days_in_month(2026, 4), 30);
    assert_eq!(days_in_month(2026, 12), 31);
    assert_eq!(days_in_month(2026, 0), 0);
    assert_eq!(days_in_month(2026, 13), 0);
    assert!(is_valid_ymd(2024, 2, 29));
    assert!(!is_valid_ymd(2026, 2, 29));
    assert!(!is_valid_ymd(2026, 4, 31));
    assert!(!is_valid_ymd(2026, 1, 0));
    assert_eq!(ymd_to_epoch_days(1970, 1, 1), Some(0));
    assert_eq!(ymd_to_epoch_days(1970, 1, 2), Some(1));
    assert_eq!(ymd_to_epoch_days(1969, 12, 31), Some(-1));
    assert_eq!(ymd_to_epoch_days(2026, 2, 29), None);
    assert_eq!(ymd_to_epoch_days_unchecked(2024, 2, 29), 19_782);
}

proptest! {
    #[test]
    fn unix_millis_arithmetic_and_ordering_invariants(
        ms in 0i64..=4_000_000_000_000i64,
        other_ms in 0i64..=4_000_000_000_000i64,
        delta in 0i64..=1_000_000_000i64,
    ) {
        let ts = UnixMillis::new(ms).unwrap();
        let other = UnixMillis::new(other_ms).unwrap();

        prop_assert_eq!(ts.as_i64(), ms);
        prop_assert_eq!(ts.as_secs(), ms / 1000);
        prop_assert_eq!(ts.cmp(&other), ms.cmp(&other_ms));

        let floored_secs = UnixMillis::from_secs(ts.as_secs()).unwrap();
        prop_assert!(floored_secs <= ts);
        prop_assert!(ts.as_i64() - floored_secs.as_i64() < 1000);

        let added = ts.checked_add_ms(delta).unwrap();
        prop_assert!(added >= ts);
        prop_assert_eq!(added.checked_sub_ms(delta), Some(ts));

        let json = serde_json::to_string(&ts).unwrap();
        prop_assert_eq!(serde_json::from_str::<UnixMillis>(&json).unwrap(), ts);
    }

    #[test]
    fn gregorian_epoch_days_monotonicity(
        y1 in 1970i32..=2100,
        m1 in 1u8..=12,
        d1 in 1u8..=31,
        y2 in 1970i32..=2100,
        m2 in 1u8..=12,
        d2 in 1u8..=31,
    ) {
        let v1 = ymd_to_epoch_days(y1, m1, d1);
        let v2 = ymd_to_epoch_days(y2, m2, d2);
        prop_assert_eq!(v1.is_some(), is_valid_ymd(y1, m1, d1));
        if let (Some(e1), Some(e2)) = (v1, v2) {
            prop_assert_eq!(e1.cmp(&e2), (y1, m1, d1).cmp(&(y2, m2, d2)));
        }
    }
}

#[test]
fn evm_solana_tx_hash_and_wallet_address_edge_cases() {
    let evm_str = "0x0123456789abcdef0123456789abcdef01234567";
    let evm = EvmAddress::parse(evm_str).unwrap();
    assert_eq!(evm.to_hex().as_str(), evm_str);
    assert_eq!(evm.to_string(), evm_str);
    assert_eq!(format!("{evm:?}"), evm_str);
    assert_eq!(EvmAddress::from_bytes(*evm.as_bytes()), evm);
    assert_eq!(
        EvmAddress::parse_case_insensitive(" 0X0123456789ABCDEF0123456789abcdef01234567 ").unwrap(),
        evm
    );
    assert_eq!(EvmAddress::parse_case_insensitive(evm_str).unwrap(), evm);

    assert_eq!(
        EvmAddress::parse("no-prefix"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x1234"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x0123456789ABCDEF0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("missing"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0x1234"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0xzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        Err(AddressError::InvalidEvmAddress)
    );

    let mut evm_set = HashSet::new();
    evm_set.insert(evm);
    assert!(evm_set.contains(&evm));
    let evm_zero = EvmAddress::from_bytes([0u8; 20]);
    assert!(evm > evm_zero);
    assert_eq!(evm.cmp(&evm_zero), Ordering::Greater);
    assert_eq!(evm.partial_cmp(&evm_zero), Some(Ordering::Greater));

    let evm_json = serde_json::to_string(&evm).unwrap();
    assert_eq!(serde_json::from_str::<EvmAddress>(&evm_json).unwrap(), evm);
    assert!(serde_json::from_str::<EvmAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<EvmAddress>("123").is_err());

    let sol_bytes = [7u8; 32];
    let sol = SolanaAddress::from_bytes(sol_bytes);
    let sol_str = sol.to_base58();
    assert_eq!(SolanaAddress::parse(sol_str.as_str()).unwrap(), sol);
    assert_eq!(sol.as_bytes(), &sol_bytes);
    assert_eq!(sol.to_string(), sol_str.as_str());
    assert_eq!(format!("{sol:?}"), sol_str.as_str());

    assert_eq!(
        SolanaAddress::parse(""),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&"1".repeat(45)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("0OIl"),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("1111"),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("22222222222222222222222222222222"),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse("JEKNVnkbo3jma5nREBBJCDoXFVeKkD56V3xKrvRmWxFJ"),
        Err(AddressError::InvalidSolanaAddress)
    );

    let mut sol_set = HashSet::new();
    sol_set.insert(sol);
    assert!(sol_set.contains(&sol));
    let sol_zero = SolanaAddress::from_bytes([0u8; 32]);
    assert!(sol > sol_zero);
    assert_eq!(sol.cmp(&sol_zero), Ordering::Greater);
    assert_eq!(sol.partial_cmp(&sol_zero), Some(Ordering::Greater));

    let sol_json = serde_json::to_string(&sol).unwrap();
    assert_eq!(
        serde_json::from_str::<SolanaAddress>(&sol_json).unwrap(),
        sol
    );
    assert!(serde_json::from_str::<SolanaAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<SolanaAddress>("123").is_err());

    let tx_str = "0x0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let tx = EvmTxHash::parse(tx_str).unwrap();
    assert_eq!(tx.to_hex().as_str(), tx_str);
    assert_eq!(tx.to_string(), tx_str);
    assert_eq!(format!("{tx:?}"), tx_str);
    assert_eq!(EvmTxHash::from_bytes(*tx.as_bytes()), tx);
    assert_eq!(
        EvmTxHash::parse_case_insensitive(
            " 0X0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef "
        )
        .unwrap(),
        tx
    );
    assert_eq!(
        EvmTxHash::parse("missing"),
        Err(AddressError::InvalidEvmTxHash)
    );
    assert_eq!(
        EvmTxHash::parse("0x1234"),
        Err(AddressError::InvalidEvmTxHash)
    );
    assert_eq!(
        EvmTxHash::parse("0x0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef"),
        Err(AddressError::InvalidEvmTxHash)
    );
    assert_eq!(
        EvmTxHash::parse_case_insensitive("no-prefix"),
        Err(AddressError::InvalidEvmTxHash)
    );
    assert_eq!(
        EvmTxHash::parse_case_insensitive("0xzzzz"),
        Err(AddressError::InvalidEvmTxHash)
    );
    assert!(tx > EvmTxHash::ZERO);
    let tx_json = serde_json::to_string(&tx).unwrap();
    assert_eq!(serde_json::from_str::<EvmTxHash>(&tx_json).unwrap(), tx);
    assert!(serde_json::from_str::<EvmTxHash>("\"bad\"").is_err());
    assert!(serde_json::from_str::<EvmTxHash>("123").is_err());

    let w_evm = WalletAddress::parse_evm(evm_str).unwrap();
    let w_evm_ci =
        WalletAddress::parse_evm_case_insensitive(" 0X0123456789ABCDEF0123456789abcdef01234567 ")
            .unwrap();
    assert_eq!(w_evm, w_evm_ci);
    assert_eq!(w_evm.as_evm(), Some(evm));
    assert_eq!(w_evm.as_solana(), None);
    assert_eq!(w_evm.to_smol_str().as_str(), evm_str);
    assert_eq!(w_evm.to_string(), evm_str);
    assert_eq!(format!("{w_evm:?}"), evm_str);

    let w_sol = WalletAddress::parse_solana(sol_str.as_str()).unwrap();
    assert_eq!(w_sol.as_solana(), Some(sol));
    assert_eq!(w_sol.as_evm(), None);
    assert_eq!(w_sol.to_smol_str().as_str(), sol_str.as_str());
    assert_eq!(w_sol.to_string(), sol_str.as_str());
    assert_eq!(format!("{w_sol:?}"), sol_str.as_str());

    let w_evm_json = serde_json::to_string(&w_evm).unwrap();
    assert_eq!(
        serde_json::from_str::<WalletAddress>(&w_evm_json).unwrap(),
        w_evm
    );
    let w_sol_json = serde_json::to_string(&w_sol).unwrap();
    assert_eq!(
        serde_json::from_str::<WalletAddress>(&w_sol_json).unwrap(),
        w_sol
    );
    assert!(serde_json::from_str::<WalletAddress>("\"0xbad\"").is_err());
    assert!(serde_json::from_str::<WalletAddress>("\"bad\"").is_err());
    assert!(serde_json::from_str::<WalletAddress>("42").is_err());
}

proptest! {
    #[test]
    fn evm_address_roundtrip_and_ordering(a in any::<[u8; 20]>(), b in any::<[u8; 20]>()) {
        let addr_a = EvmAddress::from_bytes(a);
        let addr_b = EvmAddress::from_bytes(b);
        prop_assert_eq!(addr_a.as_bytes(), &a);
        prop_assert_eq!(addr_a.cmp(&addr_b), a.cmp(&b));

        let hex = addr_a.to_hex();
        prop_assert_eq!(hex.len(), 42);
        prop_assert!(hex.starts_with("0x"));
        prop_assert_eq!(EvmAddress::parse(hex.as_str()), Ok(addr_a));

        let mixed = format!(" 0X{} ", hex[2..].to_ascii_uppercase());
        prop_assert_eq!(EvmAddress::parse_case_insensitive(&mixed), Ok(addr_a));

        let json = serde_json::to_string(&addr_a).unwrap();
        prop_assert_eq!(serde_json::from_str::<EvmAddress>(&json).unwrap(), addr_a);
    }

    #[test]
    fn evm_address_rejects_malformed_inputs(raw in "\\PC{0,64}") {
        let is_valid_strict = raw.len() == 42
            && raw.starts_with("0x")
            && raw.as_bytes()[2..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
        if !is_valid_strict {
            prop_assert_eq!(EvmAddress::parse(&raw), Err(AddressError::InvalidEvmAddress));
        }

        let trimmed = raw.trim_ascii();
        let is_valid_ci = trimmed.len() == 42
            && (trimmed.starts_with("0x") || trimmed.starts_with("0X"))
            && trimmed.as_bytes()[2..].iter().all(u8::is_ascii_hexdigit);
        if !is_valid_ci {
            prop_assert_eq!(
                EvmAddress::parse_case_insensitive(&raw),
                Err(AddressError::InvalidEvmAddress)
            );
        }
    }

    #[test]
    fn solana_address_roundtrip_and_ordering(a in any::<[u8; 32]>(), b in any::<[u8; 32]>()) {
        let addr_a = SolanaAddress::from_bytes(a);
        let addr_b = SolanaAddress::from_bytes(b);
        prop_assert_eq!(addr_a.as_bytes(), &a);
        prop_assert_eq!(addr_a.cmp(&addr_b), a.cmp(&b));

        let b58 = addr_a.to_base58();
        prop_assert!((32..=44).contains(&b58.len()));
        prop_assert_eq!(SolanaAddress::parse(b58.as_str()), Ok(addr_a));

        let json = serde_json::to_string(&addr_a).unwrap();
        prop_assert_eq!(serde_json::from_str::<SolanaAddress>(&json).unwrap(), addr_a);
    }

    #[test]
    fn solana_address_rejects_malformed_inputs(raw in "[0OIl+/=]{1,48}|.{45,64}|[1-9A-HJ-NP-Za-km-z]{1,31}") {
        prop_assert_eq!(
            SolanaAddress::parse(&raw),
            Err(AddressError::InvalidSolanaAddress)
        );
    }

    #[test]
    fn evm_tx_hash_roundtrip_and_ordering(a in any::<[u8; 32]>(), b in any::<[u8; 32]>()) {
        let h_a = EvmTxHash::from_bytes(a);
        let h_b = EvmTxHash::from_bytes(b);
        prop_assert_eq!(h_a.as_bytes(), &a);
        prop_assert_eq!(h_a.cmp(&h_b), a.cmp(&b));

        let hex = h_a.to_hex();
        prop_assert_eq!(hex.len(), 66);
        prop_assert_eq!(EvmTxHash::parse(hex.as_str()), Ok(h_a));
        let mixed = format!(" 0X{} ", hex[2..].to_ascii_uppercase());
        prop_assert_eq!(EvmTxHash::parse_case_insensitive(&mixed), Ok(h_a));
        let json = serde_json::to_string(&h_a).unwrap();
        prop_assert_eq!(serde_json::from_str::<EvmTxHash>(&json).unwrap(), h_a);
    }
}

#[tokio::test]
async fn data_stream_backpressure_gap_and_close_draining() {
    let (prod, mut stream) = data_stream_channel::<u32>(0);
    assert_eq!(stream.state(), StreamState::Connecting);
    assert!(!prod.is_closed());
    assert!(!prod.cancel_token().is_cancelled());

    prod.set_state(StreamState::Reconnecting { attempt: 2 });
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Reconnecting {
            attempt: 2
        }))
    );

    prod.set_state(StreamState::Live);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    assert_eq!(prod.try_push(10), PushOutcome::Delivered);
    assert_eq!(prod.try_push(20), PushOutcome::BackpressureGap);
    assert_eq!(stream.state(), StreamState::Resyncing);
    assert_eq!(stream.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(stream.recv().await, Some(StreamEvent::Item(10)));

    assert_eq!(prod.try_push(30), PushOutcome::Delivered);
    prod.close(StreamCloseReason::Completed);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Completed
        )))
    );
    assert_eq!(stream.recv().await, Some(StreamEvent::Item(30)));
    assert_eq!(stream.recv().await, None);
}

#[tokio::test]
async fn data_stream_mark_gap_wakes_pending_receiver() {
    let (prod, mut stream) = data_stream_channel::<u32>(2);
    let recv_task = tokio::spawn(async move {
        let ev = stream.recv().await;
        (ev, stream)
    });
    tokio::task::yield_now().await;
    prod.mark_gap();
    let (ev, mut stream) = recv_task.await.unwrap();
    assert_eq!(ev, Some(StreamEvent::GapDetected));
    assert_eq!(stream.state(), StreamState::Resyncing);

    prod.close(StreamCloseReason::Disconnected);
    assert_eq!(
        stream.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::Disconnected
        )))
    );
    assert_eq!(stream.recv().await, None);
}

#[tokio::test]
async fn data_stream_gap_followed_by_status_or_close_is_not_swallowed() {
    let (prod_live, mut stream_live) = data_stream_channel::<u32>(2);
    prod_live.mark_gap();
    prod_live.set_state(StreamState::Live);
    assert_eq!(stream_live.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_live.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    let (prod_bp_close, mut stream_bp_close) = data_stream_channel::<u32>(1);
    assert_eq!(prod_bp_close.try_push(1), PushOutcome::Delivered);
    assert_eq!(prod_bp_close.try_push(2), PushOutcome::BackpressureGap);
    prod_bp_close.close(StreamCloseReason::ResyncFailed);
    assert_eq!(stream_bp_close.recv().await, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_bp_close.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::ResyncFailed
        )))
    );
    assert_eq!(stream_bp_close.recv().await, Some(StreamEvent::Item(1)));
    assert_eq!(stream_bp_close.recv().await, None);

    let (prod_inflight_close, mut stream_inflight_close) = data_stream_channel::<u32>(2);
    let recv_task_close = tokio::spawn(async move {
        let ev = stream_inflight_close.recv().await;
        (ev, stream_inflight_close)
    });
    tokio::task::yield_now().await;
    prod_inflight_close.mark_gap();
    prod_inflight_close.close(StreamCloseReason::ResyncFailed);
    let (first_ev, mut stream_inflight_close) = recv_task_close.await.unwrap();
    assert_eq!(first_ev, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_inflight_close.recv().await,
        Some(StreamEvent::Status(StreamState::Closed(
            StreamCloseReason::ResyncFailed
        )))
    );
    assert_eq!(stream_inflight_close.recv().await, None);

    let (prod_inflight_live, mut stream_inflight_live) = data_stream_channel::<u32>(2);
    let recv_task_live = tokio::spawn(async move {
        let ev = stream_inflight_live.recv().await;
        (ev, stream_inflight_live)
    });
    tokio::task::yield_now().await;
    prod_inflight_live.mark_gap();
    prod_inflight_live.set_state(StreamState::Live);
    let (first_live, mut stream_inflight_live) = recv_task_live.await.unwrap();
    assert_eq!(first_live, Some(StreamEvent::GapDetected));
    assert_eq!(
        stream_inflight_live.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );
}

#[tokio::test]
async fn data_stream_cancel_drop_and_concurrent_close_race() {
    let (prod_cancel, stream_cancel) = data_stream_channel::<u32>(1);
    stream_cancel.cancel();
    assert!(prod_cancel.is_closed());
    assert_eq!(prod_cancel.try_push(1), PushOutcome::Closed);
    drop(stream_cancel);

    let (prod_drop, stream_drop) = data_stream_channel::<u32>(2);
    let cancel_before = prod_drop.cancel_token();
    drop(stream_drop);
    assert!(cancel_before.is_cancelled());
    assert!(prod_drop.is_closed());
    assert_eq!(prod_drop.try_push(1), PushOutcome::Closed);

    let (prod_select, mut stream_select) = data_stream_channel::<u32>(2);
    let (tx_abort, rx_abort) = tokio::sync::oneshot::channel::<()>();
    let _ = tx_abort.send(());
    tokio::select! {
        biased;
        _ = rx_abort => {}
        _ = stream_select.recv() => panic!("expected abort arm first"),
    }
    prod_select.set_state(StreamState::Live);
    assert_eq!(
        stream_select.recv().await,
        Some(StreamEvent::Status(StreamState::Live))
    );

    for _ in 0..32 {
        let (prod, stream) = data_stream_channel::<u32>(16);
        let prod = Arc::new(prod);
        let p2 = Arc::clone(&prod);
        let pusher = tokio::spawn(async move {
            for i in 0..128u32 {
                match p2.try_push(i) {
                    PushOutcome::Delivered | PushOutcome::BackpressureGap => {}
                    PushOutcome::Closed => break,
                }
            }
        });
        tokio::task::yield_now().await;
        drop(stream);
        pusher.await.unwrap();
        assert_eq!(prod.try_push(999), PushOutcome::Closed);
    }

    let (prod_order, mut stream_order) = data_stream_channel::<u32>(4);
    let consumer = tokio::spawn(async move {
        let mut saw_resyncing_status = false;
        while let Some(ev) = stream_order.recv().await {
            if matches!(ev, StreamEvent::Status(StreamState::Resyncing)) {
                saw_resyncing_status = true;
            }
        }
        saw_resyncing_status
    });
    for _ in 0..200 {
        prod_order.set_state(StreamState::Live);
        prod_order.mark_gap();
        prod_order.set_state(StreamState::Live);
        tokio::task::yield_now().await;
    }
    prod_order.close(StreamCloseReason::Completed);
    assert!(!consumer.await.unwrap());
}

#[test]
fn localized_error_keys_and_display_are_complete_and_unique() {
    let address_errors = [
        AddressError::InvalidEvmAddress,
        AddressError::InvalidSolanaAddress,
        AddressError::InvalidEvmTxHash,
    ];
    let stream_reasons = [
        StreamCloseReason::Completed,
        StreamCloseReason::Cancelled,
        StreamCloseReason::Disconnected,
        StreamCloseReason::Authentication,
        StreamCloseReason::EntitlementRequired,
        StreamCloseReason::RouteChanged,
        StreamCloseReason::ResyncFailed,
        StreamCloseReason::Protocol,
        StreamCloseReason::ServiceClosed,
    ];
    let download_failures = [
        DownloadFailure::InvalidDestination,
        DownloadFailure::Proxy,
        DownloadFailure::Network,
        DownloadFailure::HttpStatus(404),
        DownloadFailure::Redirect,
        DownloadFailure::RangeRejected,
        DownloadFailure::TooLarge,
        DownloadFailure::SizeMismatch,
        DownloadFailure::ChecksumMismatch,
        DownloadFailure::Io,
        DownloadFailure::Cancelled,
        DownloadFailure::DuplicateId,
    ];
    let release_errors = [
        ReleaseFetchError::Transport {
            reason: SmolStr::new_static("t"),
        },
        ReleaseFetchError::HttpStatus(500),
        ReleaseFetchError::InvalidManifest {
            reason: SmolStr::new_static("bad"),
        },
        ReleaseFetchError::UnsupportedPlatform {
            platform: SmolStr::new_static("mips"),
        },
        ReleaseFetchError::Cancelled,
    ];

    let mut seen_keys = HashSet::new();

    for err in address_errors {
        assert!(!err.to_string().is_empty());
        assert!(err.i18n_key().starts_with("error.address."));
        assert!(seen_keys.insert(err.i18n_key()));
    }
    for reason in stream_reasons {
        assert!(reason.i18n_key().starts_with("error.stream."));
        assert!(seen_keys.insert(reason.i18n_key()));
    }
    for failure in download_failures {
        assert!(!failure.to_string().is_empty());
        assert!(failure.i18n_key().starts_with("error.download."));
        assert!(seen_keys.insert(failure.i18n_key()));
    }
    for err in release_errors {
        assert!(!err.to_string().is_empty());
        assert!(err.i18n_key().starts_with("error.updater."));
        assert!(seen_keys.insert(err.i18n_key()));
    }

    assert_eq!(seen_keys.len(), 29);
}

#[test]
fn download_task_and_release_manifest_state_transitions() {
    let id1 = DownloadId::new_v4();
    let id2 = DownloadId::from_uuid(id1.as_uuid());
    assert_eq!(id1, id2);
    assert_eq!(id1.cmp(&id2), Ordering::Equal);
    assert_eq!(id1.partial_cmp(&id2), Some(Ordering::Equal));

    let nil_id = DownloadId::from_uuid(Uuid::nil());
    assert_eq!(nil_id.as_uuid(), Uuid::nil());
    let mut ids = HashSet::new();
    ids.insert(id1);
    ids.insert(nil_id);
    assert_eq!(ids.len(), 2);

    let id_json = serde_json::to_string(&id1).unwrap();
    assert_eq!(serde_json::from_str::<DownloadId>(&id_json).unwrap(), id1);

    let req = DownloadRequest {
        id: id1,
        url: Url::parse("https://example.com/file.bin").unwrap(),
        destination: PathBuf::from("file.bin"),
        route_key: SmolStr::new_static("download"),
        expected_size: Some(100),
        expected_sha256: Some([1u8; 32]),
        max_bytes: 1024,
    };
    assert_eq!(req.expected_size, Some(100));
    assert_eq!(req.max_bytes, 1024);

    let mut task = DownloadTask {
        id: id1,
        url: req.url,
        destination: req.destination,
        status: DownloadStatus::Downloading,
        downloaded_bytes: 0,
        total_bytes: Some(100),
        bytes_per_second: 1_048_576 * 2,
    };
    assert!((task.mb_per_second() - 2.0).abs() < 1e-9);

    for next_status in [
        DownloadStatus::Pausing,
        DownloadStatus::Paused,
        DownloadStatus::Downloading,
        DownloadStatus::Deleting,
        DownloadStatus::Completed,
        DownloadStatus::Failed(DownloadFailure::Io),
    ] {
        let prev = task.clone();
        task.status = next_status;
        assert_ne!(task, prev);
    }

    let digest_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let manifest_json = format!(
        r#"{{
        "version": "1.2.0",
        "notes": {{ "en": "English", "zh-CN": "中文", "zh": "通用中文", "de": "   " }},
        "pub_date": "2026-01-01T00:00:00Z",
        "platforms": {{
            "windows-x86_64": {{ "url": "https://example.com/a.exe", "format": "nsis", "sha256": "{digest_hex}" }},
            "macos-aarch64": {{ "url": "https://example.com/a.app", "format": "app", "sha256": null }},
            "linux-x86_64": {{ "url": "https://example.com/a.AppImage", "format": "appimage" }}
        }}
    }}"#
    );
    let manifest: ReleaseManifest = serde_json::from_str(&manifest_json).unwrap();
    assert_eq!(manifest.version, Version::new(1, 2, 0));
    assert_eq!(manifest.note_for("zh-CN"), Some("中文"));
    assert_eq!(manifest.note_for("zh-Hans-TW"), Some("通用中文"));
    assert_eq!(manifest.note_for("de"), Some("English"));
    assert_eq!(manifest.note_for("fr"), Some("English"));
    assert_eq!(
        manifest.asset_for("windows-x86_64").unwrap().format,
        ReleaseFormat::Nsis
    );
    assert!(
        manifest
            .asset_for("windows-x86_64")
            .unwrap()
            .sha256
            .is_some()
    );
    assert_eq!(
        manifest.asset_for("macos-aarch64").unwrap().format,
        ReleaseFormat::App
    );
    assert_eq!(manifest.asset_for("macos-aarch64").unwrap().sha256, None);
    assert_eq!(
        manifest.asset_for("linux-x86_64").unwrap().format,
        ReleaseFormat::AppImage
    );
    assert_eq!(manifest.asset_for("linux-x86_64").unwrap().sha256, None);
    assert_eq!(manifest.asset_for("unknown"), None);

    let rt = serde_json::to_string(&manifest).unwrap();
    assert_eq!(
        serde_json::from_str::<ReleaseManifest>(&rt).unwrap(),
        manifest
    );

    assert!(
        serde_json::from_str::<ReleasePlatformAsset>(
            r#"{"url":"https://example.com/a.exe","format":"nsis","sha256":"not-hex"}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<ReleasePlatformAsset>(
            r#"{"url":"https://example.com/a.exe","format":"nsis","sha256":123}"#
        )
        .is_err()
    );

    let empty_manifest = ReleaseManifest {
        version: Version::new(1, 0, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms: BTreeMap::new(),
    };
    assert_eq!(empty_manifest.note_for("en"), None);
    assert_eq!(empty_manifest.asset_for("windows-x86_64"), None);
}

#[test]
fn ws_connection_metrics_state_transitions() {
    assert_eq!(WsMetricKind::default(), WsMetricKind::ActiveStream);
    assert_eq!(WsMetricKind::IdleProbe, WsMetricKind::IdleProbe);
    assert_ne!(WsMetricKind::ActiveStream, WsMetricKind::IdleProbe);

    let mut metrics = WsConnectionMetrics {
        id: SmolStr::new_static("binance:spot"),
        label: SmolStr::new_static("Binance"),
        short_label: SmolStr::new_static("BN"),
        scope: SmolStr::new_static("SPOT"),
        kind: WsMetricKind::default(),
        state: WsConnectionState::Connecting,
        rtt_ms: None,
        updated_at: UnixMillis::new(1_700_000_000_000).unwrap(),
    };
    assert_eq!(metrics.kind, WsMetricKind::ActiveStream);

    let connecting = metrics.clone();
    metrics.state = WsConnectionState::Connected;
    metrics.rtt_ms = Some(18);
    metrics.updated_at = metrics.updated_at.checked_add_ms(250).unwrap();
    assert_ne!(metrics, connecting);
    assert_eq!(metrics.state, WsConnectionState::Connected);
    assert_eq!(metrics.rtt_ms, Some(18));

    let connected = metrics.clone();
    metrics.kind = WsMetricKind::IdleProbe;
    metrics.state = WsConnectionState::Reconnecting;
    metrics.rtt_ms = None;
    metrics.updated_at = metrics.updated_at.checked_add_ms(1000).unwrap();
    assert_ne!(metrics, connected);
    assert_eq!(metrics.kind, WsMetricKind::IdleProbe);
    assert_eq!(metrics.state, WsConnectionState::Reconnecting);
    assert_eq!(metrics.rtt_ms, None);
}

#[test]
fn extreme_decimal_unix_millis_and_address_boundaries() {
    assert_eq!(
        parse_decimal("1e28"),
        Some(Decimal::from_i128_with_scale(
            10_000_000_000_000_000_000_000_000_000,
            0
        ))
    );
    assert_eq!(
        parse_decimal("-1e28"),
        Some(Decimal::from_i128_with_scale(
            -10_000_000_000_000_000_000_000_000_000,
            0
        ))
    );
    assert_eq!(parse_decimal("1e29"), None);
    assert_eq!(parse_decimal("1e-29"), None);
    assert_eq!(parse_decimal("1e-28"), Some(Decimal::new(1, 28)));
    assert_eq!(parse_decimal("+123.45"), Some(Decimal::new(12345, 2)));
    assert_eq!(parse_decimal("1_000"), Some(Decimal::new(1000, 0)));
    assert_eq!(parse_decimal("NaN"), None);
    assert_eq!(parse_decimal("Infinity"), None);
    assert_eq!(parse_non_negative_decimal("-0"), Some(Decimal::ZERO));
    assert_eq!(parse_positive_decimal("-0"), None);

    let ten = Decimal::new(10, 0);
    assert_eq!(decimal_floor_to_tick(Decimal::MIN, ten), None);
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MIN, ten),
        Some(Decimal::from_i128_with_scale(
            -79_228_162_514_264_337_593_543_950_330,
            0
        ))
    );
    assert_eq!(
        decimal_floor_to_tick(Decimal::MAX, ten),
        Some(Decimal::from_i128_with_scale(
            79_228_162_514_264_337_593_543_950_330,
            0
        ))
    );
    assert_eq!(decimal_ceil_to_tick(Decimal::MAX, ten), None);
    assert_eq!(
        decimal_floor_to_tick(Decimal::MIN, Decimal::ONE),
        Some(Decimal::MIN)
    );
    assert_eq!(
        decimal_ceil_to_tick(Decimal::MAX, Decimal::ONE),
        Some(Decimal::MAX)
    );

    let min_fmt = format_decimal_places(Decimal::MIN, 0);
    assert_eq!(parse_decimal(min_fmt.as_str()), Some(Decimal::MIN));
    let tiny_dp28 = format_decimal_places(Decimal::new(1, 28), 28);
    assert_eq!(parse_decimal(tiny_dp28.as_str()), Some(Decimal::new(1, 28)));

    assert_eq!(UnixMillis::new(i64::MIN), None);
    let max_ts = UnixMillis::new(i64::MAX).unwrap();
    assert_eq!(max_ts.as_i64(), i64::MAX);
    assert_eq!(max_ts.as_secs(), i64::MAX / 1000);
    assert_eq!(max_ts.checked_add_ms(1), None);
    assert_eq!(max_ts.checked_add_ms(0), Some(max_ts));
    assert_eq!(max_ts.checked_add_ms(-1), UnixMillis::new(i64::MAX - 1));
    assert_eq!(max_ts.checked_sub_ms(-1), None);
    assert_eq!(UnixMillis::ZERO.checked_add_ms(i64::MAX), Some(max_ts));
    assert_eq!(UnixMillis::ZERO.checked_sub_ms(i64::MIN), None);
    assert_eq!(UnixMillis::from_secs(i64::MIN), None);
    assert_eq!(
        serde_json::from_str::<UnixMillis>(&i64::MAX.to_string()).unwrap(),
        max_ts
    );
    assert!(serde_json::from_str::<UnixMillis>(&i64::MIN.to_string()).is_err());

    assert_eq!(
        EvmAddress::parse("0X0123456789abcdef0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse(" 0x0123456789abcdef0123456789abcdef01234567"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse("0x0123456789abcdef0123456789abcdef0123456\n"),
        Err(AddressError::InvalidEvmAddress)
    );
    assert_eq!(
        EvmAddress::parse_case_insensitive("0x0123456789abcdef0123456789abcdef0123456é"),
        Err(AddressError::InvalidEvmAddress)
    );

    let all_zero_sol = "1".repeat(32);
    assert_eq!(
        SolanaAddress::parse(&all_zero_sol),
        Ok(SolanaAddress::from_bytes([0u8; 32]))
    );
    assert_eq!(
        SolanaAddress::parse(&"1".repeat(31)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&"z".repeat(44)),
        Err(AddressError::InvalidSolanaAddress)
    );
    assert_eq!(
        SolanaAddress::parse(&format!(" {all_zero_sol} ")),
        Err(AddressError::InvalidSolanaAddress)
    );
}

struct TestLocalTranslationService {
    status_tx: tokio::sync::watch::Sender<LocalTranslationStatus>,
    fail_translate: bool,
}

impl TestLocalTranslationService {
    fn new(initial: LocalTranslationStatus, fail_translate: bool) -> Self {
        let (status_tx, _) = tokio::sync::watch::channel(initial);
        Self {
            status_tx,
            fail_translate,
        }
    }

    fn set_status(&self, status: LocalTranslationStatus) {
        let _ = self.status_tx.send(status);
    }
}

impl LocalTranslator for TestLocalTranslationService {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        let target = target_language.to_owned();
        let fail = self.fail_translate;
        Box::pin(async move {
            if fail {
                return Err(SmolStr::new_static("model not ready"));
            }
            Ok(items
                .into_iter()
                .map(|(id, text)| (id, format!("[{target}] {text}")))
                .collect())
        })
    }
}

impl LocalTranslationService for TestLocalTranslationService {
    fn status(&self) -> LocalTranslationStatus {
        *self.status_tx.borrow()
    }

    fn subscribe_status(&self) -> tokio::sync::watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        let current = *self.status_tx.borrow();
        if current.can_auto_load() {
            let _ = self.status_tx.send(LocalTranslationStatus::Loading);
            LocalTranslationStatus::Loading
        } else {
            current
        }
    }
}

#[tokio::test]
async fn local_translation_status_and_service_lifecycle() {
    assert_eq!(
        LocalTranslationStatus::default(),
        LocalTranslationStatus::Unavailable
    );
    let all_statuses = [
        LocalTranslationStatus::Unavailable,
        LocalTranslationStatus::ModelUnset,
        LocalTranslationStatus::ModelFileMissing,
        LocalTranslationStatus::Standby,
        LocalTranslationStatus::Loading,
        LocalTranslationStatus::Ready,
        LocalTranslationStatus::Failed,
    ];
    for status in all_statuses {
        assert_eq!(status.is_ready(), status == LocalTranslationStatus::Ready);
        assert_eq!(
            status.is_loading(),
            status == LocalTranslationStatus::Loading
        );
        assert_eq!(
            status.can_auto_load(),
            status == LocalTranslationStatus::Standby
        );
    }

    let svc = TestLocalTranslationService::new(LocalTranslationStatus::ModelUnset, false);
    assert_eq!(svc.status(), LocalTranslationStatus::ModelUnset);
    assert_eq!(
        svc.ensure_model_loaded(),
        LocalTranslationStatus::ModelUnset
    );
    let mut rx = svc.subscribe_status();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::ModelUnset);

    svc.set_status(LocalTranslationStatus::ModelFileMissing);
    rx.changed().await.unwrap();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::ModelFileMissing);
    assert_eq!(
        svc.ensure_model_loaded(),
        LocalTranslationStatus::ModelFileMissing
    );

    svc.set_status(LocalTranslationStatus::Standby);
    rx.changed().await.unwrap();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::Standby);
    assert!(svc.status().can_auto_load());

    assert_eq!(svc.ensure_model_loaded(), LocalTranslationStatus::Loading);
    rx.changed().await.unwrap();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::Loading);
    assert_eq!(svc.status(), LocalTranslationStatus::Loading);
    assert!(svc.status().is_loading());
    assert!(!svc.status().is_ready());

    svc.set_status(LocalTranslationStatus::Failed);
    rx.changed().await.unwrap();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::Failed);
    assert_eq!(svc.ensure_model_loaded(), LocalTranslationStatus::Failed);

    svc.set_status(LocalTranslationStatus::Ready);
    rx.changed().await.unwrap();
    assert_eq!(*rx.borrow(), LocalTranslationStatus::Ready);
    assert!(svc.status().is_ready());
    assert_eq!(svc.ensure_model_loaded(), LocalTranslationStatus::Ready);

    let batch = svc
        .translate_batch(
            "zh-CN",
            vec![(SmolStr::new_static("1:t"), String::from("Breaking news"))],
        )
        .await
        .unwrap();
    assert_eq!(
        batch,
        vec![(
            SmolStr::new_static("1:t"),
            String::from("[zh-CN] Breaking news")
        )]
    );

    let failing = TestLocalTranslationService::new(LocalTranslationStatus::Unavailable, true);
    let err = failing
        .translate_batch(
            "en",
            vec![(SmolStr::new_static("2:c"), String::from("快讯"))],
        )
        .await
        .unwrap_err();
    assert_eq!(err.as_str(), "model not ready");
}

struct DefaultLocalTranslatorMock;

impl LocalTranslator for DefaultLocalTranslatorMock {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        Box::pin(async move {
            Ok(items
                .into_iter()
                .map(|(id, text)| (id, format!("{target_language}:{text}")))
                .collect())
        })
    }
}

#[tokio::test]
async fn local_translator_default_methods_return_true() {
    let translator = DefaultLocalTranslatorMock;
    assert!(translator.is_build_supported());
    assert!(translator.is_model_loaded());
    let translated = translator
        .translate_batch(
            "zh-CN",
            vec![(SmolStr::new_static("k1"), "Hello".to_owned())],
        )
        .await
        .unwrap();
    assert_eq!(
        translated,
        vec![(SmolStr::new_static("k1"), "zh-CN:Hello".to_owned())]
    );
}
