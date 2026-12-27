use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use data_core::time::UnixMillis;
use http::{HeaderValue, StatusCode, header::ETAG};
use jiff::Timestamp;
use kytrix_model::{
    calendar::{
        CalendarCompileError, CalendarSourceTier, CompiledMarketCalendar, MarketCalendarDocument,
        fallback_default_calendar, test_default_calendar,
    },
    ports::MarketCalendarSource,
};
use p256::{
    ecdsa::{Signature, SigningKey, signature::DigestSigner},
    elliptic_curve::Generate,
};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::runtime::{Handle, Runtime};
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::{ProxyEndpoint, ProxyRule, ProxyTable, RouteKey},
};

use crate::{
    endpoints::ROUTE_KEY_KYTRIX,
    fake_server_tests::{FakeHttpReply, FakeKytrixServer},
    publish::{
        calendar::{
            MARKET_CALENDAR_CACHE_SUBDIR, MarketCalendarStore, backoff_duration,
            compile_baseline_bytes, duration_until_next_utc_rollover,
        },
        envelope::{
            CALENDAR_ARTIFACT_PATH, ENVELOPE_DOMAIN_PREFIX, MAX_PUBLISH_ENVELOPE_BYTES,
            open_signed_envelope,
        },
        keyring::{
            PRODUCTION_PUBLISH_KEY_ID, PRODUCTION_PUBLISH_PUBKEY_HEX, PublishKeyring,
            PublishOpenError, TrustedPublishKey,
        },
    },
};

const GOLDEN_PUBKEY_HEX: &str =
    "020fab8dc5b2d2acd516978f7ad9917903e515c37a7b82cc05c4d06a625df0e02a";
const GOLDEN_KEY_ID: &str = "kytrix-test-vec-01";
const GOLDEN_ENVELOPE_JSON: &str = r#"{"envelope_version":1,"artifact":"calendar/v1/calendar.json","key_id":"kytrix-test-vec-01","revision":2026122001,"payload":{"coverage":{"from":"2026-12-13","to":"2027-12-20"},"generated_at_ms":1797744000000,"label":{"en":"US","zh":"美股"},"schema_version":1},"signature":"RcnXnHjj5G5WQd33G0QVvtNDJr1wFdaqy4kK95ld1AxFF2JIO6qD0vq6iXHLP5sdVO2L_Ite2R2svATrgx0D4Q"}"#;

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct GoldenLabel {
    en: SmolStr,
    zh: SmolStr,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct GoldenCoverage {
    from: SmolStr,
    to: SmolStr,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct GoldenPayload {
    schema_version: u32,
    generated_at_ms: i64,
    coverage: GoldenCoverage,
    label: GoldenLabel,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct TestPayload {
    schema_version: u32,
    note: String,
}

fn test_rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build publish test runtime")
    })
}

fn test_handle() -> Handle {
    test_rt().handle().clone()
}

fn plaintext_transport() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixPublishTest/0.1"),
    }))
}

fn sign_envelope_bytes(
    signing_key: &SigningKey,
    envelope_version: u32,
    artifact: &str,
    key_id: &str,
    revision: u64,
    canonical_payload_json: &str,
) -> Vec<u8> {
    let sig: Signature = signing_key.sign_digest(|hasher: &mut Sha256| {
        hasher.update(ENVELOPE_DOMAIN_PREFIX);
        hasher.update(artifact.as_bytes());
        hasher.update(b"\0");
        hasher.update(key_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(revision.to_be_bytes());
        hasher.update(b"\0");
        hasher.update(canonical_payload_json.as_bytes());
    });
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes().as_slice());

    format!(
        r#"{{"envelope_version":{envelope_version},"artifact":{},"key_id":{},"revision":{revision},"payload":{canonical_payload_json},"signature":{}}}"#,
        serde_json::to_string(artifact).unwrap(),
        serde_json::to_string(key_id).unwrap(),
        serde_json::to_string(&sig_b64).unwrap(),
    )
    .into_bytes()
}

fn sample_calendar_json_with_generated_at(generated_at_ms: i64) -> String {
    let baseline = include_bytes!("../assets/market_calendar_baseline.json");
    let mut val: Value = serde_json::from_slice(baseline).expect("baseline json");
    val["payload"]["generated_at_ms"] = Value::from(generated_at_ms);
    serde_json::to_string(&val["payload"]).expect("serialize payload")
}

fn pubkey_hex(signing_key: &SigningKey) -> String {
    const_hex::encode(signing_key.verifying_key().to_sec1_point(true).as_bytes())
}

#[test]
fn golden_vector_cross_language_signature_opens() {
    let keyring = PublishKeyring::from_hex_entries(&[(GOLDEN_KEY_ID, GOLDEN_PUBKEY_HEX)])
        .expect("golden keyring");
    let opened = open_signed_envelope::<GoldenPayload>(
        GOLDEN_ENVELOPE_JSON.as_bytes(),
        CALENDAR_ARTIFACT_PATH,
        2026122001,
        &keyring,
    )
    .expect("golden envelope opens");

    assert_eq!(opened.key_id.as_str(), GOLDEN_KEY_ID);
    assert_eq!(opened.revision, 2026122001);
    assert_eq!(opened.payload.schema_version, 1);
    assert_eq!(opened.payload.generated_at_ms, 1797744000000);
    assert_eq!(opened.payload.coverage.from.as_str(), "2026-12-13");
    assert_eq!(opened.payload.coverage.to.as_str(), "2027-12-20");
    assert_eq!(opened.payload.label.en.as_str(), "US");
    assert_eq!(opened.payload.label.zh.as_str(), "美股");
}

#[test]
fn embedded_baseline_opens_and_compiles_with_production_keyring() {
    let baseline = include_bytes!("../assets/market_calendar_baseline.json");
    let keyring = PublishKeyring::production_default();
    let opened = open_signed_envelope::<MarketCalendarDocument>(
        baseline,
        CALENDAR_ARTIFACT_PATH,
        0,
        &keyring,
    )
    .expect("embedded baseline opens");
    assert_eq!(opened.key_id.as_str(), PRODUCTION_PUBLISH_KEY_ID);
    assert_eq!(opened.revision, 2026122002);
    assert_eq!(opened.payload.markets.len(), 13);

    let compiled = CompiledMarketCalendar::compile(opened.revision, opened.payload)
        .expect("embedded baseline compiles");
    assert_eq!(compiled.revision(), 2026122002);
    assert_eq!(compiled.market_count(), 13);
    assert!(compiled.market_index("XNYS").is_some());
    assert!(compiled.market_index("FX").is_some());
}

#[test]
fn keyring_construction_validation_and_env_override_parsing() {
    let prod = PublishKeyring::production_default();
    assert!(prod.lookup(PRODUCTION_PUBLISH_KEY_ID).is_some());
    assert!(prod.lookup("missing").is_none());
    let _ = PublishKeyring::default_for_build();

    assert!(matches!(
        PublishKeyring::from_hex_entries(&[("", PRODUCTION_PUBLISH_PUBKEY_HEX)]),
        Err(PublishOpenError::InvalidPublicKey)
    ));
    assert!(matches!(
        PublishKeyring::from_hex_entries(&[("k", "not-hex")]),
        Err(PublishOpenError::InvalidPublicKey)
    ));
    assert!(matches!(
        PublishKeyring::from_hex_entries(&[("k", "02aabb")]),
        Err(PublishOpenError::InvalidPublicKey)
    ));
    assert!(matches!(
        PublishKeyring::from_hex_entries(&[(
            "k",
            "040000000000000000000000000000000000000000000000000000000000000000"
        )]),
        Err(PublishOpenError::InvalidPublicKey)
    ));

    let ring_with_id =
        PublishKeyring::parse_pubkey_override(&format!("{GOLDEN_KEY_ID}:{GOLDEN_PUBKEY_HEX}"))
            .expect("override with key_id");
    assert!(ring_with_id.lookup(GOLDEN_KEY_ID).is_some());

    let ring_default_id =
        PublishKeyring::parse_pubkey_override(GOLDEN_PUBKEY_HEX).expect("override without key_id");
    assert!(ring_default_id.lookup(PRODUCTION_PUBLISH_KEY_ID).is_some());

    assert!(matches!(
        PublishKeyring::parse_pubkey_override("   "),
        Err(PublishOpenError::InvalidPublicKey)
    ));

    let sk = SigningKey::generate();
    let custom = PublishKeyring::new(vec![TrustedPublishKey {
        key_id: SmolStr::new_static("custom-1"),
        verifying_key: *sk.verifying_key(),
    }]);
    assert!(custom.lookup("custom-1").is_some());

    assert!(matches!(
        PublishKeyring::from_hex_entries(&[
            ("dup-key", PRODUCTION_PUBLISH_PUBKEY_HEX),
            ("dup-key", GOLDEN_PUBKEY_HEX),
        ]),
        Err(PublishOpenError::InvalidPublicKey)
    ));
}

#[test]
fn open_signed_envelope_rejects_all_error_classes() {
    let sk = SigningKey::generate();
    let hex = pubkey_hex(&sk);
    let keyring = PublishKeyring::from_hex_entries(&[("k1", &hex)]).expect("keyring");

    let oversized = vec![b' '; MAX_PUBLISH_ENVELOPE_BYTES + 1];
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&oversized, CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::Oversize { .. })
    ));

    assert!(matches!(
        open_signed_envelope::<TestPayload>(b"not-json", CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::Json(_))
    ));

    let bad_ver = sign_envelope_bytes(
        &sk,
        2,
        CALENDAR_ARTIFACT_PATH,
        "k1",
        10,
        r#"{"note":"ok","schema_version":1}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&bad_ver, CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::UnsupportedEnvelopeVersion { actual: 2 })
    ));

    let bad_artifact = sign_envelope_bytes(
        &sk,
        1,
        "updates/v1/latest.json",
        "k1",
        10,
        r#"{"note":"ok","schema_version":1}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&bad_artifact, CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::ArtifactMismatch { .. })
    ));

    let rollback = sign_envelope_bytes(
        &sk,
        1,
        CALENDAR_ARTIFACT_PATH,
        "k1",
        9,
        r#"{"note":"ok","schema_version":1}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&rollback, CALENDAR_ARTIFACT_PATH, 10, &keyring),
        Err(PublishOpenError::RevisionRollback { actual: 9, min: 10 })
    ));

    let unknown_key = sign_envelope_bytes(
        &sk,
        1,
        CALENDAR_ARTIFACT_PATH,
        "unknown-key",
        10,
        r#"{"note":"ok","schema_version":1}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&unknown_key, CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::UnknownKeyId { .. })
    ));

    let bad_b64 = r#"{"envelope_version":1,"artifact":"calendar/v1/calendar.json","key_id":"k1","revision":10,"payload":{"note":"ok","schema_version":1},"signature":"!!!"}"#;
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            bad_b64.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::InvalidSignatureEncoding)
    ));

    let short_sig = URL_SAFE_NO_PAD.encode([1u8; 63]);
    let short_env = format!(
        r#"{{"envelope_version":1,"artifact":"calendar/v1/calendar.json","key_id":"k1","revision":10,"payload":{{"note":"ok","schema_version":1}},"signature":"{short_sig}"}}"#
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            short_env.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::InvalidSignatureEncoding)
    ));

    let zero_sig = URL_SAFE_NO_PAD.encode([0u8; 64]);
    let zero_env = format!(
        r#"{{"envelope_version":1,"artifact":"calendar/v1/calendar.json","key_id":"k1","revision":10,"payload":{{"note":"ok","schema_version":1}},"signature":"{zero_sig}"}}"#
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            zero_env.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::InvalidSignatureEncoding)
    ));

    let valid = sign_envelope_bytes(
        &sk,
        1,
        CALENDAR_ARTIFACT_PATH,
        "k1",
        10,
        r#"{"note":"ok","schema_version":1}"#,
    );
    let tampered_payload = String::from_utf8(valid.clone())
        .unwrap()
        .replace(r#""note":"ok""#, r#""note":"no""#);
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            tampered_payload.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::InvalidSignature)
    ));

    let tampered_rev = String::from_utf8(valid)
        .unwrap()
        .replace(r#""revision":10"#, r#""revision":11"#);
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            tampered_rev.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::InvalidSignature)
    ));

    let other_sk = SigningKey::generate();
    let wrong_signer = sign_envelope_bytes(
        &other_sk,
        1,
        CALENDAR_ARTIFACT_PATH,
        "k1",
        10,
        r#"{"note":"ok","schema_version":1}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(&wrong_signer, CALENDAR_ARTIFACT_PATH, 0, &keyring),
        Err(PublishOpenError::InvalidSignature)
    ));

    let wrong_payload_type = sign_envelope_bytes(
        &sk,
        1,
        CALENDAR_ARTIFACT_PATH,
        "k1",
        10,
        r#"{"wrong_field":123}"#,
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            &wrong_payload_type,
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::Json(_))
    ));

    let compile_err =
        PublishOpenError::from(CalendarCompileError::UnsupportedSchemaVersion { actual: 99 });
    assert!(compile_err.to_string().contains("99"));

    let unknown_field_env = format!(
        r#"{{"envelope_version":1,"artifact":"calendar/v1/calendar.json","key_id":"k1","revision":10,"extra_field":true,"payload":{{"note":"ok","schema_version":1}},"signature":"{}"}}"#,
        URL_SAFE_NO_PAD.encode([1u8; 64]),
    );
    assert!(matches!(
        open_signed_envelope::<TestPayload>(
            unknown_field_env.as_bytes(),
            CALENDAR_ARTIFACT_PATH,
            0,
            &keyring
        ),
        Err(PublishOpenError::Json(_))
    ));
}

proptest! {
    #[test]
    fn proptest_signed_envelope_roundtrip_and_tamper_rejection(
        revision in 1u64..10_000_000u64,
        note in "[a-zA-Z0-9 _-]{1,64}",
    ) {
        let sk = SigningKey::generate();
        let hex = pubkey_hex(&sk);
        let keyring = PublishKeyring::from_hex_entries(&[("prop-key", &hex)]).unwrap();
        let payload_json = format!(
            r#"{{"note":{},"schema_version":1}}"#,
            serde_json::to_string(&note).unwrap()
        );
        let raw = sign_envelope_bytes(
            &sk,
            1,
            CALENDAR_ARTIFACT_PATH,
            "prop-key",
            revision,
            &payload_json,
        );
        let opened = open_signed_envelope::<TestPayload>(
            &raw,
            CALENDAR_ARTIFACT_PATH,
            revision,
            &keyring,
        )
        .unwrap();
        prop_assert_eq!(opened.revision, revision);
        prop_assert_eq!(opened.payload.note, note);

        let mut parsed: Value = serde_json::from_slice(&raw).unwrap();
        parsed["revision"] = Value::from(revision + 1);
        let tampered = serde_json::to_vec(&parsed).unwrap();
        prop_assert!(matches!(
            open_signed_envelope::<TestPayload>(&tampered, CALENDAR_ARTIFACT_PATH, 0, &keyring),
            Err(PublishOpenError::InvalidSignature)
        ));
    }
}

#[test]
fn backoff_rollover_and_fallback_helpers() {
    assert_eq!(backoff_duration(0), Duration::from_secs(30));
    assert_eq!(backoff_duration(1), Duration::from_secs(30));
    assert_eq!(backoff_duration(2), Duration::from_secs(60));
    assert_eq!(backoff_duration(3), Duration::from_secs(300));
    assert_eq!(backoff_duration(4), Duration::from_secs(900));
    assert_eq!(backoff_duration(99), Duration::from_secs(900));

    let mid = Timestamp::from_second(1_700_000_000).unwrap();
    let dur = duration_until_next_utc_rollover(mid);
    assert!(dur >= Duration::from_secs(1) && dur <= Duration::from_secs(86_400));

    let keyring = PublishKeyring::production_default();
    let fb = compile_baseline_bytes(b"corrupt", &keyring);
    assert_eq!(fb.revision(), 0);
    assert_eq!(
        fb.market_count(),
        fallback_default_calendar().market_count()
    );

    assert_eq!(MARKET_CALENDAR_CACHE_SUBDIR, "market_calendar");
    let _ = test_default_calendar();
}

#[test]
fn store_l1_cache_remote_fresh_same_revision_304_and_generation_invariant() {
    test_rt().block_on(async {
        let sk = SigningKey::generate();
        let test_hex = pubkey_hex(&sk);
        let keyring = PublishKeyring::from_hex_entries(&[
            (PRODUCTION_PUBLISH_KEY_ID, PRODUCTION_PUBLISH_PUBKEY_HEX),
            ("test-key", &test_hex),
        ])
        .expect("combined keyring");

        let rev_l1 = 2026122005u64;
        let l1_payload = sample_calendar_json_with_generated_at(1_797_800_000_000);
        let l1_env = sign_envelope_bytes(
            &sk,
            1,
            CALENDAR_ARTIFACT_PATH,
            "test-key",
            rev_l1,
            &l1_payload,
        );

        let tmp = TempDir::new().unwrap();
        let cache_dir = tmp.path().join("cal_cache");
        tokio::fs::create_dir_all(&cache_dir).await.unwrap();
        tokio::fs::write(cache_dir.join("calendar.json"), &l1_env)
            .await
            .unwrap();
        tokio::fs::write(
            cache_dir.join("meta.json"),
            br#"{"etag":"\"v5\"","synced_at_ms":1797800000000,"revision":2026122005}"#,
        )
        .await
        .unwrap();
        let orphan_tmp = cache_dir.join("calendar.json.orphan.tmp");
        tokio::fs::write(&orphan_tmp, b"partial").await.unwrap();

        let server = FakeKytrixServer::start(test_handle()).await;
        let rev_remote = 2026122009u64;
        let remote_payload = sample_calendar_json_with_generated_at(1_797_900_000_000);
        let remote_env = sign_envelope_bytes(
            &sk,
            1,
            CALENDAR_ARTIFACT_PATH,
            "test-key",
            rev_remote,
            &remote_payload,
        );

        {
            let mut st = server.state().lock();
            st.calendar_responses.push_back(FakeHttpReply {
                status: StatusCode::OK,
                headers: vec![(ETAG, HeaderValue::from_static("\"v9\""))],
                body: Bytes::from(remote_env.clone()),
                delay: Duration::from_millis(20),
            });
            st.calendar_responses.push_back(FakeHttpReply {
                status: StatusCode::NOT_MODIFIED,
                headers: vec![(ETAG, HeaderValue::from_static("\"v9\""))],
                body: Bytes::new(),
                delay: Duration::ZERO,
            });
            st.calendar_responses.push_back(FakeHttpReply {
                status: StatusCode::OK,
                headers: vec![(ETAG, HeaderValue::from_static("\"v9-same\""))],
                body: Bytes::from(remote_env),
                delay: Duration::ZERO,
            });
        }

        let clock_ms = Arc::new(AtomicI64::new(1_797_950_000_000));
        let clock = {
            let c = Arc::clone(&clock_ms);
            Arc::new(move || Timestamp::from_millisecond(c.load(Ordering::SeqCst)).unwrap())
        };

        let transport = plaintext_transport();
        let store = MarketCalendarStore::with_options_and_clock(
            server.endpoints(),
            Arc::clone(&transport),
            test_handle(),
            cache_dir.clone(),
            keyring.clone(),
            clock,
        );

        let initial = store.current();
        assert_eq!(initial.generation, 1);
        assert_eq!(initial.source_tier, CalendarSourceTier::EmbeddedBaseline);
        assert_eq!(initial.calendar.revision(), 2026122002);

        let mut rx = store.subscribe();
        let mut saw_disk = false;
        let mut saw_syncing_without_bump = false;
        let mut saw_remote = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            if st.source_tier == CalendarSourceTier::DiskCached {
                saw_disk = true;
                assert_eq!(st.generation, 2);
                assert_eq!(st.calendar.revision(), rev_l1);
                assert_eq!(
                    st.last_synced_at_ms,
                    Some(UnixMillis::new(1_797_800_000_000).unwrap())
                );
            }
            if st.syncing && st.generation <= 2 {
                saw_syncing_without_bump = true;
            }
            if st.source_tier == CalendarSourceTier::RemoteFresh {
                saw_remote = true;
                assert_eq!(st.generation, 3);
                assert_eq!(st.calendar.revision(), rev_remote);
                assert!(!st.syncing);
                assert_eq!(st.last_error, None);
                assert_eq!(
                    st.last_synced_at_ms,
                    Some(UnixMillis::new(1_797_950_000_000).unwrap())
                );
                break;
            }
        }
        assert!(saw_disk);
        assert!(saw_syncing_without_bump);
        assert!(saw_remote);
        assert!(!orphan_tmp.exists());

        assert_eq!(
            server
                .state()
                .lock()
                .calendar_if_none_match
                .first()
                .cloned()
                .flatten()
                .as_deref(),
            Some("\"v5\"")
        );

        clock_ms.store(1_797_960_000_000, Ordering::SeqCst);
        store.refresh_now();
        let mut got_304 = false;
        let d304 = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d304 {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            assert_eq!(st.generation, 3);
            if !st.syncing
                && st.last_synced_at_ms == Some(UnixMillis::new(1_797_960_000_000).unwrap())
            {
                got_304 = true;
                break;
            }
        }
        assert!(got_304);
        assert_eq!(
            server
                .state()
                .lock()
                .calendar_if_none_match
                .get(1)
                .cloned()
                .flatten()
                .as_deref(),
            Some("\"v9\"")
        );

        clock_ms.store(1_797_970_000_000, Ordering::SeqCst);
        store.refresh_now();
        let mut got_same_rev = false;
        let d_same = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d_same {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            assert_eq!(st.generation, 3);
            if !st.syncing
                && st.last_synced_at_ms == Some(UnixMillis::new(1_797_970_000_000).unwrap())
            {
                got_same_rev = true;
                assert_eq!(st.last_error, None);
                break;
            }
        }
        assert!(got_same_rev);

        let meta_raw = tokio::fs::read_to_string(cache_dir.join("meta.json"))
            .await
            .unwrap();
        let meta_val: Value = serde_json::from_str(&meta_raw).unwrap();
        assert_eq!(meta_val["etag"], "\"v9-same\"");
        assert_eq!(meta_val["synced_at_ms"], 1_797_970_000_000i64);
        assert_eq!(meta_val["revision"], rev_remote);

        let fetches_before_unrelated_route = server.state().lock().calendar_if_none_match.len();
        transport
            .router()
            .update_table(ProxyTable::default().with_override(
                RouteKey::new_static("venue:binance"),
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1,
                    auth: None,
                }),
            ));
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            server.state().lock().calendar_if_none_match.len(),
            fetches_before_unrelated_route
        );

        transport
            .router()
            .update_table(ProxyTable::default().with_override(ROUTE_KEY_KYTRIX, ProxyRule::Direct));
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            server.state().lock().calendar_if_none_match.len(),
            fetches_before_unrelated_route
        );

        let stale_dir = tmp.path().join("stale_meta_rev");
        tokio::fs::create_dir_all(&stale_dir).await.unwrap();
        tokio::fs::write(stale_dir.join("calendar.json"), &l1_env)
            .await
            .unwrap();
        tokio::fs::write(
            stale_dir.join("meta.json"),
            br#"{"etag":"\"stale-etag\"","synced_at_ms":1797800000000,"revision":999}"#,
        )
        .await
        .unwrap();
        let stale_server = FakeKytrixServer::start(test_handle()).await;
        stale_server
            .state()
            .lock()
            .calendar_responses
            .push_back(FakeHttpReply::status_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                Bytes::new(),
            ));
        let stale_store = MarketCalendarStore::with_options(
            stale_server.endpoints(),
            plaintext_transport(),
            test_handle(),
            stale_dir,
            keyring,
        );
        let stale_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while stale_server
            .state()
            .lock()
            .calendar_if_none_match
            .is_empty()
            && tokio::time::Instant::now() < stale_deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            stale_server
                .state()
                .lock()
                .calendar_if_none_match
                .first()
                .cloned()
                .flatten(),
            None
        );
        stale_store.shutdown();

        store.shutdown();
    });
}

#[test]
fn store_purges_corrupt_l1_handles_same_rev_l1_and_recovers_from_errors() {
    test_rt().block_on(async {
        let sk = SigningKey::generate();
        let test_hex = pubkey_hex(&sk);
        let keyring = PublishKeyring::from_hex_entries(&[
            (PRODUCTION_PUBLISH_KEY_ID, PRODUCTION_PUBLISH_PUBKEY_HEX),
            ("test-key", &test_hex),
        ])
        .unwrap();

        let tmp = TempDir::new().unwrap();
        let corrupt_dir = tmp.path().join("corrupt");
        tokio::fs::create_dir_all(&corrupt_dir).await.unwrap();
        tokio::fs::write(corrupt_dir.join("calendar.json"), b"corrupt")
            .await
            .unwrap();
        tokio::fs::write(corrupt_dir.join("meta.json"), b"{}")
            .await
            .unwrap();

        let server = FakeKytrixServer::start(test_handle()).await;
        {
            let mut st = server.state().lock();
            st.calendar_responses.push_back(FakeHttpReply::status_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                Bytes::new(),
            ));
            st.calendar_responses.push_back(FakeHttpReply::status_body(
                StatusCode::OK,
                Bytes::from_static(b"invalid-envelope"),
            ));
            let same_rev_payload = sample_calendar_json_with_generated_at(1_797_800_000_000);
            let same_rev_env = sign_envelope_bytes(
                &sk,
                1,
                CALENDAR_ARTIFACT_PATH,
                "test-key",
                2026122002,
                &same_rev_payload,
            );
            st.calendar_responses.push_back(FakeHttpReply {
                status: StatusCode::OK,
                headers: Vec::new(),
                body: Bytes::from(same_rev_env),
                delay: Duration::ZERO,
            });
            let bad_doc_env = sign_envelope_bytes(
                &sk,
                1,
                CALENDAR_ARTIFACT_PATH,
                "test-key",
                2026122003,
                r#"{"coverage":{"from":"2026-12-13","to":"2027-12-20"},"generated_at_ms":1,"markets":[],"schema_version":1}"#,
            );
            st.calendar_responses.push_back(FakeHttpReply {
                status: StatusCode::OK,
                headers: Vec::new(),
                body: Bytes::from(bad_doc_env),
                delay: Duration::ZERO,
            });
        }

        let transport = plaintext_transport();
        let store = MarketCalendarStore::with_options(
            server.endpoints(),
            Arc::clone(&transport),
            test_handle(),
            corrupt_dir.clone(),
            keyring.clone(),
        );

        let mut rx = store.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            if !st.syncing && st.last_error.is_some() {
                assert_eq!(st.generation, 1);
                assert_eq!(st.source_tier, CalendarSourceTier::EmbeddedBaseline);
                break;
            }
        }
        assert!(!corrupt_dir.join("calendar.json").exists());

        store.refresh_now();
        let d2 = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d2 {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            if !st.syncing
                && st
                    .last_error
                    .as_deref()
                    .is_some_and(|e| e.contains("invalid envelope json"))
            {
                assert_eq!(st.generation, 1);
                break;
            }
        }

        store.refresh_now();
        let d3 = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d3 {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            if !st.syncing && st.last_error.is_none() && st.last_synced_at_ms.is_some() {
                assert_eq!(st.generation, 1);
                assert_eq!(st.source_tier, CalendarSourceTier::EmbeddedBaseline);
                break;
            }
        }

        store.refresh_now();
        let d4 = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d4 {
            rx.changed().await.unwrap();
            let st = rx.borrow().clone();
            if !st.syncing && st.last_error.is_some() {
                assert_eq!(st.generation, 1);
                break;
            }
        }

        let same_l1_dir = tmp.path().join("same_l1");
        tokio::fs::create_dir_all(&same_l1_dir).await.unwrap();
        tokio::fs::write(
            same_l1_dir.join("calendar.json"),
            include_bytes!("../assets/market_calendar_baseline.json"),
        )
        .await
        .unwrap();

        let bad_compile_l1_dir = tmp.path().join("bad_compile_l1");
        tokio::fs::create_dir_all(&bad_compile_l1_dir).await.unwrap();
        let bad_compile_bytes = sign_envelope_bytes(
            &sk,
            1,
            CALENDAR_ARTIFACT_PATH,
            "test-key",
            2026122005,
            r#"{"coverage":{"from":"2026-12-13","to":"2027-12-20"},"generated_at_ms":1,"markets":[],"schema_version":1}"#,
        );
        tokio::fs::write(bad_compile_l1_dir.join("calendar.json"), &bad_compile_bytes)
            .await
            .unwrap();

        let same_l1_store = MarketCalendarStore::with_options(
            server.endpoints(),
            Arc::clone(&transport),
            test_handle(),
            same_l1_dir,
            keyring.clone(),
        );
        let bad_compile_store = MarketCalendarStore::with_options(
            server.endpoints(),
            Arc::clone(&transport),
            test_handle(),
            bad_compile_l1_dir.clone(),
            keyring,
        );

        let rev_fresh = 2026122010u64;
        let fresh_payload = sample_calendar_json_with_generated_at(1_797_990_000_000);
        let fresh_env = sign_envelope_bytes(
            &sk,
            1,
            CALENDAR_ARTIFACT_PATH,
            "test-key",
            rev_fresh,
            &fresh_payload,
        );
        server.state().lock().calendar_responses.push_back(FakeHttpReply {
            status: StatusCode::OK,
            headers: Vec::new(),
            body: Bytes::from(fresh_env),
            delay: Duration::ZERO,
        });
        let mut route_rx = same_l1_store.subscribe();
        transport.router().update_table(
            ProxyTable::default().with_override(
                ROUTE_KEY_KYTRIX,
                ProxyRule::Http(ProxyEndpoint {
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1,
                    auth: None,
                }),
            ),
        );
        let d_route = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < d_route {
            route_rx.changed().await.unwrap();
            let st = route_rx.borrow().clone();
            if !st.syncing && st.last_error.is_some() {
                break;
            }
        }
        transport.router().update_table(ProxyTable::default());

        let d_bad_l1 = tokio::time::Instant::now() + Duration::from_secs(2);
        while bad_compile_l1_dir.join("calendar.json").exists()
            && tokio::time::Instant::now() < d_bad_l1
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!bad_compile_l1_dir.join("calendar.json").exists());

        let default_ep = crate::endpoints::KytrixEndpoints::development_with_overrides(
            None,
            None,
            None,
            Some("http://127.0.0.1:1"),
        );
        let default_store = MarketCalendarStore::new(default_ep, Arc::clone(&transport), test_handle());
        assert_eq!(default_store.current().generation, 1);

        drop(default_store);
        drop(bad_compile_store);
        drop(same_l1_store);
        drop(store);
    });
}
