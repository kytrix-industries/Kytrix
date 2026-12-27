use data_core::{address::SolanaAddress, decimal::Decimal, time::UnixMillis};
use kytrix_model::{
    domains::{
        CalendarCategory, CalendarDate, CalendarImportance, CalendarPolarity, CnnIndicatorKind,
        EtfAsset, MarketIndexAssetClass, NewsEvent, NewsKind, WalletAssetKind, WalletChain,
        WalletTxKind, XFeedEvent, XMedia, XPostReference, XSelectionStatus,
    },
    error::{KytrixError, MutationOutcome, MutationUnknown},
    session::{OAuthProvider, PlanCode},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::{
    wire::{
        codec::encode_server_frame_into,
        schema::{
            self as wire, MAX_AUTH_CHALLENGE_TTL_MS, MAX_CALENDAR_HISTORY_LIMIT,
            MAX_ETF_TICKER_LEN, MAX_SERVER_WS_FRAME_BYTES, MAX_X_POSTS_LIMIT,
            MAX_X_TEXT_SEGMENT_LEN, MAX_X_USERNAME_LEN,
        },
    },
    ws::{
        codec::{
            DecodedAuthChallenge, DecodedPushEvent, DecodedResponsePayload, DecodedServerFrame,
            MAX_X_MEDIA_DIMENSION, RawWalletSelection, decode_auth_challenge,
            decode_calendar_event, decode_crypto_etf, decode_economic_calendar,
            decode_economic_calendar_detail, decode_economic_calendar_range, decode_error_code,
            decode_fear_and_greed, decode_market_index_asset_class, decode_market_index_intraday,
            decode_market_index_quote, decode_market_indices_catalog, decode_news_event,
            decode_news_item, decode_push_event, decode_server_frame, decode_server_frame_model,
            decode_session_state, decode_topic, decode_topic_error, decode_wallet_selections,
            decode_wallet_transfer, decode_x_feed_event, decode_x_post, decode_x_posts_batch,
            decode_x_selections, decode_x_user_profile, decode_x_user_profiles, encode_topic,
            is_canonical_solana_address, normalize_wallet_address, validate_calendar_detail_args,
            validate_calendar_range, validate_decimal_uint_bound, validate_http_or_https_url,
            validate_https_url, validate_index_code, validate_media_dims, validate_x_handle_or_url,
            validate_x_posts_limit, validate_x_user_id_num,
        },
        protocol::{
            DEFAULT_MAX_PENDING_RPCS, DEFAULT_STREAM_CAPACITY, ExternalRpc, KytrixClientConfig,
            RequestIdGen, RpcFailure, SubscriptionTopic, decode_reauthenticate_response,
            decode_set_subscriptions_response, encode_reauthenticate, encode_set_subscriptions,
        },
    },
};

fn valid_evm() -> String {
    "0x0123456789abcdef0123456789abcdef01234567".to_owned()
}

fn valid_sol() -> String {
    SolanaAddress::from_bytes([7u8; 32]).to_base58().to_string()
}

fn sample_wire_profile(id: u64, username: &str) -> wire::XUserProfile {
    wire::XUserProfile {
        x_user_id: id,
        username: username.to_owned(),
        display_name: "Name".to_owned(),
        avatar_url: "https://pbs.twimg.com/a.jpg".to_owned(),
        verified: true,
        revision: 3,
        description: "desc".to_owned(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn sample_wire_content(post_id: u64, x_user_id: u64) -> wire::XPostContent {
    wire::XPostContent {
        post_id,
        timestamp_ms: 1_700_000_000_000,
        x_user_id,
        text_segments: vec![wire::XTextSegment {
            text: "hi".to_owned(),
            url: Some("https://example.com/a".to_owned()),
        }],
        media: Vec::new(),
    }
}

#[test]
fn protocol_config_ids_and_error_codes() {
    let cfg = KytrixClientConfig::default();
    assert_eq!(cfg.max_pending_rpcs, DEFAULT_MAX_PENDING_RPCS);
    assert_eq!(DEFAULT_STREAM_CAPACITY, 2048);
    assert_eq!(cfg.stream_capacity, DEFAULT_STREAM_CAPACITY);

    let mut id_gen = RequestIdGen::new();
    assert_eq!(id_gen.next_id(), 1);
    assert_eq!(id_gen.next_id(), 2);
    let mut wrap_gen = RequestIdGen::starting_at(u32::MAX);
    assert_eq!(wrap_gen.next_id(), u32::MAX);
    assert_eq!(wrap_gen.next_id(), 1);

    let all_codes = [
        wire::ErrorCode::Unauthorized,
        wire::ErrorCode::InvalidInput,
        wire::ErrorCode::FeatureNotEntitled,
        wire::ErrorCode::QuotaExceeded,
        wire::ErrorCode::NotFound,
        wire::ErrorCode::Conflict,
        wire::ErrorCode::RateLimited,
        wire::ErrorCode::UpstreamUnavailable,
        wire::ErrorCode::Timeout,
        wire::ErrorCode::Internal,
    ];
    for code in all_codes {
        let failure = decode_error_code(code);
        let _ = failure.clone().into_kytrix_error();
        let _: MutationOutcome<()> = failure.into_mutation_outcome();
        let _ = decode_topic_error(code);
    }

    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::Timeout).into_kytrix_error(),
        KytrixError::Timeout
    );
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Disconnected).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Read).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Write).into_kytrix_error(),
        KytrixError::Network { .. }
    ));
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::Protocol).into_kytrix_error(),
        KytrixError::Protocol { .. }
    ));
    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::RouteChanged).into_kytrix_error(),
        KytrixError::RouteChanged
    );
    assert_eq!(
        RpcFailure::Unknown(MutationUnknown::Authentication).into_kytrix_error(),
        KytrixError::Authentication
    );
    assert!(matches!(
        RpcFailure::Unknown(MutationUnknown::ServerUnknown).into_kytrix_error(),
        KytrixError::Protocol { .. }
    ));
}

#[test]
fn server_frame_decode_errors_and_auth_challenge() {
    let mut buf = bitcode::Buffer::new();
    let oversized = vec![0u8; MAX_SERVER_WS_FRAME_BYTES + 1];
    assert!(decode_server_frame(&oversized, &mut buf).is_err());
    assert!(decode_server_frame(&[0xFF, 0x00, 0xAA], &mut buf).is_err());

    let bad_field_frame = wire::ServerFrame::Response {
        id: 0,
        result: Ok(wire::ResponsePayload::Ack),
    };
    let bad_field_bytes = encode_server_frame_into(&bad_field_frame, &mut buf);
    assert!(decode_server_frame(&bad_field_bytes, &mut buf).is_err());

    let valid_frame = wire::ServerFrame::AuthChallenge {
        nonce: "nonce-123".to_owned(),
        expires_at_ms: 2_000_000,
    };
    let valid_bytes = encode_server_frame_into(&valid_frame, &mut buf);
    assert_eq!(
        decode_server_frame(&valid_bytes, &mut buf).unwrap(),
        valid_frame
    );

    assert_eq!(
        decode_auth_challenge("nonce-abc", 2_000_000, 1_900).unwrap(),
        DecodedAuthChallenge {
            nonce: SmolStr::new_static("nonce-abc"),
            expires_at_ms: 2_000_000,
        }
    );
    assert!(decode_auth_challenge("", 2_000_000, 1_900).is_err());
    assert!(decode_auth_challenge("bad space", 2_000_000, 1_900).is_err());
    assert!(decode_auth_challenge("nonce", 1_900_000, 1_900).is_err());
    assert!(
        decode_auth_challenge("nonce", 1_900_000 + MAX_AUTH_CHALLENGE_TTL_MS + 1, 1_900).is_err()
    );
    assert!(decode_auth_challenge("nonce", i64::MAX, 1_900).is_err());
    assert!(decode_auth_challenge("nonce", 1_900_000 + MAX_AUTH_CHALLENGE_TTL_MS, 1_900).is_ok());
}

#[test]
fn session_state_and_topic_mappings() {
    let ss = wire::SessionState {
        revision: 7,
        identity: wire::AccountIdentity {
            user_id: "11111111-2222-3333-4444-555555555555".to_owned(),
            display_name: "Alice".to_owned(),
            plan: wire::PlanCode::Pro,
            identities: vec![
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Google,
                    display_handle: Some("alice@gmail.com".to_owned()),
                    avatar_url: Some("https://lh3.googleusercontent.com/a/alice".to_owned()),
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::GitHub,
                    display_handle: None,
                    avatar_url: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Microsoft,
                    display_handle: None,
                    avatar_url: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Telegram,
                    display_handle: None,
                    avatar_url: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::Discord,
                    display_handle: None,
                    avatar_url: None,
                },
                wire::LinkedIdentity {
                    provider: wire::OAuthProvider::X,
                    display_handle: Some("alice_x".to_owned()),
                    avatar_url: Some(
                        "https://pbs.twimg.com/profile_images/1/a_200x200.jpg".to_owned(),
                    ),
                },
            ],
        },
        features: wire::PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            market_indices: 25,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 50,
        },
        next_change_at_ms: Some(1_800_000_000_000),
    };
    let (identity, entitlements) = decode_session_state(ss.clone()).unwrap();
    assert_eq!(identity.plan, PlanCode::Pro);
    assert_eq!(identity.identities.len(), 6);
    assert_eq!(identity.identities[0].provider, OAuthProvider::Google);
    assert_eq!(
        identity.primary_avatar_url(),
        Some("https://lh3.googleusercontent.com/a/alice")
    );
    assert_eq!(entitlements.revision, 7);
    assert_eq!(
        entitlements.next_change_at,
        UnixMillis::new(1_800_000_000_000)
    );

    let mut bad_uuid = ss.clone();
    bad_uuid.identity.user_id = "BAD".to_owned();
    assert!(decode_session_state(bad_uuid).is_err());

    let mut bad_name = ss.clone();
    bad_name.identity.display_name = "  \n ".to_owned();
    assert!(decode_session_state(bad_name).is_err());

    let mut bad_handle = ss.clone();
    bad_handle.identity.identities[0].display_handle = Some("bad\x07".to_owned());
    assert!(decode_session_state(bad_handle).is_err());

    let mut bad_avatar = ss.clone();
    bad_avatar.identity.identities[0].avatar_url = Some("javascript:alert(1)".to_owned());
    assert!(decode_session_state(bad_avatar).is_err());

    let mut empty_avatar = ss.clone();
    empty_avatar.identity.identities[0].avatar_url = Some(String::new());
    assert!(decode_session_state(empty_avatar).is_err());

    let mut neg_next = ss;
    neg_next.next_change_at_ms = Some(-1);
    assert!(decode_session_state(neg_next).is_err());

    let topics = [
        SubscriptionTopic::News,
        SubscriptionTopic::MarketIndicesCatalog,
        SubscriptionTopic::MarketIndex(SmolStr::new_static("SPX")),
        SubscriptionTopic::CryptoEtf,
        SubscriptionTopic::EconomicCalendar,
        SubscriptionTopic::FearAndGreed,
        SubscriptionTopic::EthereumWallet,
        SubscriptionTopic::SolanaWallet,
        SubscriptionTopic::XFeed,
    ];
    for topic in topics {
        let encoded = encode_topic(&topic);
        let decoded = decode_topic(encoded).unwrap();
        assert_eq!(decoded, topic);
    }
    assert!(decode_topic(wire::Topic::MarketIndex("bad code".to_owned())).is_err());
}

#[test]
fn domain_push_events_and_validation() {
    let news = wire::PushEvent::News(wire::NewsEvent::Snapshot(vec![wire::NewsItem {
        id: "n1".to_owned(),
        kind: wire::NewsKind::Crypto,
        channel: Some("chan".to_owned()),
        title: Some("Title".to_owned()),
        content: "Body".to_owned(),
        url: Some("https://t.me/chan/1".to_owned()),
        published_at_ms: 1_700_000_000_000,
    }]));
    let DecodedPushEvent::News(NewsEvent::Snapshot(items)) = decode_push_event(news).unwrap()
    else {
        panic!("expected news snapshot");
    };
    assert_eq!(items[0].kind, NewsKind::Crypto);
    assert_eq!(items[0].channel.as_deref(), Some("chan"));

    let single_news = decode_news_event(wire::NewsEvent::Item(wire::NewsItem {
        id: "n2".to_owned(),
        kind: wire::NewsKind::Political,
        channel: None,
        title: None,
        content: "Macro".to_owned(),
        url: None,
        published_at_ms: 1_700_000_001_000,
    }))
    .unwrap();
    assert!(matches!(single_news, NewsEvent::Item(_)));
    assert!(
        decode_news_item(wire::NewsItem {
            id: "n3".to_owned(),
            kind: wire::NewsKind::General,
            channel: None,
            title: None,
            content: "x".to_owned(),
            url: Some("javascript:alert(1)".to_owned()),
            published_at_ms: 1000,
        })
        .is_err()
    );

    let cat = decode_push_event(wire::PushEvent::MarketIndicesCatalog(
        wire::MarketIndicesCatalog {
            revision: 3,
            categories: vec![wire::MarketIndexCategory {
                code: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "US".to_owned(),
                    zh: "美国".to_owned(),
                },
            }],
            indices: vec![wire::MarketIndexDefinition {
                code: "SPX".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "S&P 500".to_owned(),
                    zh: "标普500".to_owned(),
                },
                asset_class: wire::MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some("XNYS".to_owned()),
                currency: Some("USD".to_owned()),
                featured: true,
            }],
        },
    ))
    .unwrap();
    let DecodedPushEvent::MarketIndicesCatalog(decoded_cat) = cat else {
        panic!("expected catalog");
    };
    assert_eq!(
        decoded_cat.indices[0].asset_class,
        MarketIndexAssetClass::EquityIndex
    );
    assert_eq!(decoded_cat.indices[0].price_decimals, 2);
    assert_eq!(
        decoded_cat.indices[0]
            .market_id
            .as_ref()
            .map(|c| c.as_str()),
        Some("XNYS")
    );
    assert_eq!(
        decoded_cat.indices[0].currency.as_ref().map(|c| c.as_str()),
        Some("USD")
    );
    assert!(decoded_cat.indices[0].featured);

    for wire_ac in wire::MarketIndexAssetClass::ALL {
        let model_ac = decode_market_index_asset_class(wire_ac);
        assert_eq!(model_ac.as_str(), wire_ac.as_str());
    }

    assert!(
        decode_market_indices_catalog(wire::MarketIndicesCatalog {
            revision: 1,
            categories: Vec::new(),
            indices: vec![wire::MarketIndexDefinition {
                code: "bad code".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "x".to_owned(),
                    zh: "x".to_owned(),
                },
                asset_class: wire::MarketIndexAssetClass::Other,
                price_decimals: 2,
                market_id: None,
                currency: None,
                featured: false,
            }],
        })
        .is_err()
    );
    assert!(
        decode_market_indices_catalog(wire::MarketIndicesCatalog {
            revision: 1,
            categories: Vec::new(),
            indices: vec![wire::MarketIndexDefinition {
                code: "SPX".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "x".to_owned(),
                    zh: "x".to_owned(),
                },
                asset_class: wire::MarketIndexAssetClass::EquityIndex,
                price_decimals: 7,
                market_id: None,
                currency: None,
                featured: false,
            }],
        })
        .is_err()
    );
    assert!(
        decode_market_indices_catalog(wire::MarketIndicesCatalog {
            revision: 1,
            categories: Vec::new(),
            indices: vec![wire::MarketIndexDefinition {
                code: "SPX".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "x".to_owned(),
                    zh: "x".to_owned(),
                },
                asset_class: wire::MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: Some("bad!".to_owned()),
                currency: None,
                featured: false,
            }],
        })
        .is_err()
    );
    assert!(
        decode_market_indices_catalog(wire::MarketIndicesCatalog {
            revision: 1,
            categories: Vec::new(),
            indices: vec![wire::MarketIndexDefinition {
                code: "SPX".to_owned(),
                category: "us".to_owned(),
                name: wire::LocalizedLabel {
                    en: "x".to_owned(),
                    zh: "x".to_owned(),
                },
                asset_class: wire::MarketIndexAssetClass::EquityIndex,
                price_decimals: 2,
                market_id: None,
                currency: Some("usd".to_owned()),
                featured: false,
            }],
        })
        .is_err()
    );

    let intraday = decode_push_event(wire::PushEvent::MarketIndexIntraday(
        wire::MarketIndexIntradaySeries {
            code: "US10Y".to_owned(),
            prev_close_price: 4.25,
            is_previous_session: true,
            points: vec![
                wire::MarketIndexIntradayPoint {
                    timestamp_ms: 1_750_000_000_000,
                    price: 4.26,
                },
                wire::MarketIndexIntradayPoint {
                    timestamp_ms: 1_750_000_300_000,
                    price: 4.28,
                },
            ],
        },
    ))
    .unwrap();
    let DecodedPushEvent::MarketIndexIntraday(decoded_intraday) = intraday else {
        panic!("expected intraday");
    };
    assert_eq!(decoded_intraday.code.as_str(), "US10Y");
    assert!(decoded_intraday.is_previous_session);
    assert_eq!(decoded_intraday.points.len(), 2);

    assert!(
        decode_market_index_intraday(wire::MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: f64::NAN,
            is_previous_session: false,
            points: vec![],
        })
        .is_err()
    );
    assert!(
        decode_market_index_intraday(wire::MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 100.0,
            is_previous_session: false,
            points: vec![
                wire::MarketIndexIntradayPoint {
                    timestamp_ms: 2_000,
                    price: 100.0,
                },
                wire::MarketIndexIntradayPoint {
                    timestamp_ms: 1_000,
                    price: 101.0,
                },
            ],
        })
        .is_err()
    );
    assert!(
        decode_market_index_intraday(wire::MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 100.0,
            is_previous_session: false,
            points: vec![wire::MarketIndexIntradayPoint {
                timestamp_ms: 1_000,
                price: f64::NEG_INFINITY,
            }],
        })
        .is_err()
    );

    let q = decode_push_event(wire::PushEvent::MarketIndexQuote(wire::MarketIndexQuote {
        code: "SPX".to_owned(),
        last_price: 5123.45,
        open_price: 5100.0,
        high_price: 5130.0,
        low_price: 5090.0,
        prev_close_price: 5095.0,
        change_pct: 0.558,
        is_trading: true,
        timestamp_ms: 1_700_000_000_000,
    }))
    .unwrap();
    assert!(matches!(q, DecodedPushEvent::MarketIndexQuote(_)));
    assert!(
        decode_market_index_quote(wire::MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: f64::NAN,
            open_price: 1.0,
            high_price: 1.0,
            low_price: 1.0,
            prev_close_price: 1.0,
            change_pct: 0.0,
            is_trading: false,
            timestamp_ms: 1000,
        })
        .is_err()
    );

    let etf = decode_push_event(wire::PushEvent::CryptoEtf(wire::CryptoEtfSnapshot {
        assets: vec![
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned(), "FBTC".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 19,
                    },
                    values: vec![Some(123.45), None],
                    total: Some(123.45),
                }],
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Eth,
                tickers: vec!["ETHA".to_owned()],
                rows: Vec::new(),
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Sol,
                tickers: Vec::new(),
                rows: Vec::new(),
            },
            wire::EtfAssetTable {
                asset: wire::EtfAsset::Hype,
                tickers: Vec::new(),
                rows: Vec::new(),
            },
        ],
        updated_at_ms: 1_700_000_000_000,
    }))
    .unwrap();
    let DecodedPushEvent::CryptoEtf(decoded_etf) = etf else {
        panic!("expected etf");
    };
    assert_eq!(decoded_etf.assets[0].asset, EtfAsset::Btc);
    assert_eq!(
        decoded_etf.assets[0].rows[0].date,
        CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        }
    );
    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 1,
                        day: 1,
                    },
                    values: vec![],
                    total: None,
                }],
            }],
            updated_at_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: wire::CalendarDate {
                        year: 2026,
                        month: 1,
                        day: 1,
                    },
                    values: vec![Some(f64::INFINITY)],
                    total: None,
                }],
            }],
            updated_at_ms: 1000,
        })
        .is_err()
    );

    let cal_date = wire::CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    let wire_metric = |display: &str, numeric: Option<f64>| wire::CalendarMetricValue {
        display: display.to_owned(),
        numeric,
        unit: Some("%".to_owned()),
    };
    let sample_cal_event =
        |cat: wire::CalendarCategory, pol: wire::CalendarPolarity| wire::CalendarEvent {
            event_id: "ev-cpi-1".to_owned(),
            series_id: Some("us-cpi".to_owned()),
            date: cal_date,
            seconds_of_day: Some(45_000),
            country_code: "US".to_owned(),
            currency: Some("USD".to_owned()),
            category: cat,
            name: "CPI".to_owned(),
            importance: wire::CalendarImportance::High,
            reference: Some("Nov".to_owned()),
            actual: Some(wire_metric("3.1%", Some(3.1))),
            forecast: Some(wire_metric("3.0%", Some(3.0))),
            previous: Some(wire_metric("2.9%", Some(2.9))),
            revised_previous: Some(wire_metric("2.8%", Some(2.8))),
            polarity: pol,
        };
    let cal = decode_push_event(wire::PushEvent::EconomicCalendar(
        wire::EconomicCalendarSnapshot {
            window_start: cal_date,
            window_end: cal_date,
            events: vec![
                sample_cal_event(
                    wire::CalendarCategory::Unspecified,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::CentralBank,
                    wire::CalendarPolarity::HigherIsStronger,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Inflation,
                    wire::CalendarPolarity::LowerIsStronger,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Employment,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Growth,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Manufacturing,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Consumer,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Trade,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Housing,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Bonds,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Confidence,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Speech,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Holiday,
                    wire::CalendarPolarity::Neutral,
                ),
                sample_cal_event(
                    wire::CalendarCategory::Other,
                    wire::CalendarPolarity::Neutral,
                ),
            ],
            updated_at_ms: 1_700_000_000_000,
        },
    ))
    .unwrap();
    let DecodedPushEvent::EconomicCalendar(cal) = cal else {
        panic!("expected calendar");
    };
    assert_eq!(cal.events.len(), 14);
    assert_eq!(cal.events[0].importance, CalendarImportance::High);
    assert_eq!(cal.events[1].category, CalendarCategory::CentralBank);
    assert_eq!(cal.events[2].polarity, CalendarPolarity::LowerIsStronger);
    assert!(
        decode_economic_calendar(wire::EconomicCalendarSnapshot {
            window_start: cal_date,
            window_end: cal_date,
            events: Vec::new(),
            updated_at_ms: -5,
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar(wire::EconomicCalendarSnapshot {
            window_start: cal_date,
            window_end: wire::CalendarDate {
                year: 2026,
                month: 12,
                day: 18,
            },
            events: Vec::new(),
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );

    let mut bad_cal_ev = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_ev.actual = Some(wire_metric("3.1%", Some(f64::NAN)));
    assert!(decode_calendar_event(bad_cal_ev).is_err());

    let mut bad_cal_cur = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_cur.currency = Some("usd".to_owned());
    assert!(decode_calendar_event(bad_cal_cur).is_err());

    let mut bad_cal_id = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_id.event_id = "  ".to_owned();
    assert!(decode_calendar_event(bad_cal_id).is_err());

    let mut bad_cal_sid = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_sid.series_id = Some("\n".to_owned());
    assert!(decode_calendar_event(bad_cal_sid).is_err());

    let mut bad_cal_date = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_date.date = wire::CalendarDate {
        year: 2026,
        month: 2,
        day: 29,
    };
    assert!(decode_calendar_event(bad_cal_date).is_err());

    let mut bad_cal_sec = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_sec.seconds_of_day = Some(86_400);
    assert!(decode_calendar_event(bad_cal_sec).is_err());

    let mut bad_cal_cc = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_cc.country_code = String::new();
    assert!(decode_calendar_event(bad_cal_cc).is_err());

    let mut bad_cal_name = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_name.name = String::new();
    assert!(decode_calendar_event(bad_cal_name).is_err());

    let mut bad_cal_non_ascii_ctrl = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_non_ascii_ctrl.name = "通胀\u{0007}".to_owned();
    assert!(decode_calendar_event(bad_cal_non_ascii_ctrl).is_err());

    let mut bad_cal_ref = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_ref.reference = Some(String::new());
    assert!(decode_calendar_event(bad_cal_ref).is_err());

    let mut bad_cal_disp = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_disp.forecast = Some(wire_metric("  ", Some(1.0)));
    assert!(decode_calendar_event(bad_cal_disp).is_err());

    let mut bad_cal_unit = sample_cal_event(
        wire::CalendarCategory::Inflation,
        wire::CalendarPolarity::Neutral,
    );
    bad_cal_unit.previous = Some(wire::CalendarMetricValue {
        display: "1.0".to_owned(),
        numeric: Some(1.0),
        unit: Some(" ".to_owned()),
    });
    assert!(decode_calendar_event(bad_cal_unit).is_err());

    let decoded_range = decode_economic_calendar_range(wire::EconomicCalendarRange {
        from: cal_date,
        to: cal_date,
        events: vec![sample_cal_event(
            wire::CalendarCategory::Inflation,
            wire::CalendarPolarity::LowerIsStronger,
        )],
        fetched_at_ms: 1_700_000_000_000,
    })
    .unwrap();
    assert_eq!(decoded_range.events.len(), 1);
    assert!(
        decode_economic_calendar_range(wire::EconomicCalendarRange {
            from: wire::CalendarDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            to: wire::CalendarDate {
                year: 2026,
                month: 4,
                day: 5,
            },
            events: Vec::new(),
            fetched_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );

    let decoded_detail = decode_economic_calendar_detail(wire::EconomicCalendarDetail {
        event_id: "ev-cpi-1".to_owned(),
        series_id: Some("us-cpi".to_owned()),
        description: Some("Consumer Price Index".to_owned()),
        source: Some("BLS".to_owned()),
        source_url: Some("https://www.bls.gov/cpi/@latest".to_owned()),
        history: vec![wire::CalendarHistoryPoint {
            date: cal_date,
            reference: Some("Nov".to_owned()),
            actual: Some(wire_metric("3.1%", Some(3.1))),
            forecast: None,
            previous: None,
        }],
    })
    .unwrap();
    assert_eq!(decoded_detail.history.len(), 1);
    for bad_url in [
        "javascript:alert(1)",
        " https://example.com/a",
        "https://example.com/a ",
        "https://@example.com/a",
    ] {
        assert!(
            decode_economic_calendar_detail(wire::EconomicCalendarDetail {
                event_id: "ev-1".to_owned(),
                series_id: None,
                description: None,
                source: None,
                source_url: Some(bad_url.to_owned()),
                history: Vec::new(),
            })
            .is_err()
        );
    }
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "  ".to_owned(),
            series_id: None,
            description: None,
            source: None,
            source_url: None,
            history: Vec::new(),
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: Some(String::new()),
            description: None,
            source: None,
            source_url: None,
            history: Vec::new(),
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: Some(String::new()),
            source: None,
            source_url: None,
            history: Vec::new(),
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: None,
            source: Some(" ".to_owned()),
            source_url: None,
            history: Vec::new(),
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: None,
            source: None,
            source_url: None,
            history: vec![
                wire::CalendarHistoryPoint {
                    date: cal_date,
                    reference: None,
                    actual: None,
                    forecast: None,
                    previous: None,
                };
                usize::from(MAX_CALENDAR_HISTORY_LIMIT) + 1
            ],
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: None,
            source: None,
            source_url: None,
            history: vec![wire::CalendarHistoryPoint {
                date: wire::CalendarDate {
                    year: 2026,
                    month: 2,
                    day: 29,
                },
                reference: None,
                actual: None,
                forecast: None,
                previous: None,
            }],
        })
        .is_err()
    );
    assert!(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: None,
            source: None,
            source_url: None,
            history: vec![wire::CalendarHistoryPoint {
                date: cal_date,
                reference: Some(String::new()),
                actual: None,
                forecast: None,
                previous: None,
            }],
        })
        .is_err()
    );

    let fg = decode_push_event(wire::PushEvent::FearAndGreed(wire::FearAndGreedSnapshot {
        crypto: Some(wire::CryptoFearAndGreedSeries {
            current_score_bps: 5500,
            history: vec![wire::FearAndGreedHistoryPoint {
                date: wire::CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 18,
                },
                score_bps: 5200,
            }],
            updated_at_ms: 1_700_000_000_000,
        }),
        us_stocks: Some(wire::UsStocksFearAndGreedSeries {
            current_score_bps: 4800,
            history: vec![wire::FearAndGreedHistoryPoint {
                date: wire::CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 18,
                },
                score_bps: 4700,
            }],
            indicators: vec![
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 5100,
                    latest_value: Some(5900.0),
                    history: vec![wire::CnnIndicatorPoint {
                        date: wire::CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 18,
                        },
                        value: 5900.0,
                        reference: Some(5800.0),
                    }],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::StockPriceStrength,
                    current_score_bps: 4900,
                    latest_value: Some(1.1),
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::StockPriceBreadth,
                    current_score_bps: 4700,
                    latest_value: None,
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::PutCallOptions,
                    current_score_bps: 4300,
                    latest_value: Some(0.9),
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketVolatilityVix,
                    current_score_bps: 5200,
                    latest_value: Some(18.5),
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::SafeHavenDemand,
                    current_score_bps: 4600,
                    latest_value: Some(-0.5),
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
                wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::JunkBondDemand,
                    current_score_bps: 5300,
                    latest_value: Some(1.8),
                    history: vec![],
                    updated_at_ms: 1_700_000_000_000,
                },
            ],
            updated_at_ms: 1_700_000_000_000,
        }),
        updated_at_ms: 1_700_000_000_000,
    }))
    .unwrap();
    let DecodedPushEvent::FearAndGreed(decoded_fg) = fg else {
        panic!("expected fear and greed");
    };
    assert_eq!(decoded_fg.crypto.as_ref().unwrap().current_score_bps, 5500);
    let us_fg = decoded_fg.us_stocks.as_ref().unwrap();
    assert_eq!(us_fg.indicators.len(), 7);
    assert_eq!(
        us_fg.indicators.iter().map(|i| i.kind).collect::<Vec<_>>(),
        CnnIndicatorKind::ALL
    );
    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: None,
            updated_at_ms: -1,
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            crypto: Some(wire::CryptoFearAndGreedSeries {
                current_score_bps: 5000,
                history: vec![],
                updated_at_ms: -1,
            }),
            us_stocks: None,
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5000,
                history: vec![],
                indicators: vec![],
                updated_at_ms: -1,
            }),
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );
    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5000,
                history: vec![],
                indicators: vec![wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 5000,
                    latest_value: None,
                    history: vec![],
                    updated_at_ms: -1,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );
}

#[test]
fn wallet_and_x_decoders() {
    let evm = valid_evm();
    let sol = valid_sol();
    let eth_sels = decode_wallet_selections(
        WalletChain::Ethereum,
        vec![
            wire::WalletSelection {
                address: evm.to_uppercase(),
                created_at_ms: 1000,
            },
            wire::WalletSelection {
                address: "0xabcdef0123456789abcdef0123456789abcdef01".to_owned(),
                created_at_ms: 2000,
            },
        ],
    )
    .unwrap();
    assert_eq!(eth_sels.len(), 2);
    assert_eq!(eth_sels[0].created_at_ms, UnixMillis::new(2000).unwrap());

    assert!(
        decode_wallet_selections(
            WalletChain::Solana,
            vec![wire::WalletSelection {
                address: "not-solana".to_owned(),
                created_at_ms: 1000,
            }],
        )
        .is_err()
    );

    let wt = decode_push_event(wire::PushEvent::WalletTransfer(wire::WalletTransfer {
        chain: wire::WalletChain::Solana,
        event_id: "ev-1".to_owned(),
        tx_hash: "sig-1".to_owned(),
        from_address: None,
        to_address: Some(sol.clone()),
        amount: "12.5".to_owned(),
        token_symbol: "SOL".to_owned(),
        token_address: Some(sol.clone()),
        token_decimals: Some(9),
        asset_kind: wire::WalletAssetKind::Spl,
        tx_kind: wire::WalletTxKind::Swap,
        usd_value: Some(1_875.0),
        timestamp_ms: 1_700_000_000_000,
    }))
    .unwrap();
    let DecodedPushEvent::WalletTransfer(decoded_sol_wt) = wt else {
        panic!("expected wallet transfer");
    };
    assert_eq!(
        decoded_sol_wt.token_address.map(|a| a.to_smol_str()),
        Some(SmolStr::new(&sol))
    );
    assert_eq!(decoded_sol_wt.token_decimals, Some(9));
    assert_eq!(decoded_sol_wt.asset_kind, WalletAssetKind::Spl);
    assert_eq!(decoded_sol_wt.tx_kind, WalletTxKind::Swap);
    assert_eq!(decoded_sol_wt.usd_value, Some(Decimal::from(1_875)));

    let eth_wt = decode_wallet_transfer(wire::WalletTransfer {
        chain: wire::WalletChain::Ethereum,
        event_id: "ev-eth-upper".to_owned(),
        tx_hash: "0xabc".to_owned(),
        from_address: Some(evm.to_uppercase()),
        to_address: None,
        amount: "2.5".to_owned(),
        token_symbol: "USDC".to_owned(),
        token_address: Some("0xA0B86991C6218B36C1D19D4A2E9EB0CE3606EB48".to_owned()),
        token_decimals: Some(wire::MAX_WALLET_TOKEN_DECIMALS),
        asset_kind: wire::WalletAssetKind::Erc20,
        tx_kind: wire::WalletTxKind::Mint,
        usd_value: Some(0.0),
        timestamp_ms: 1_700_000_000_000,
    })
    .unwrap();
    assert_eq!(
        eth_wt.token_address.map(|a| a.to_smol_str()),
        Some(SmolStr::new_static(
            "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
        ))
    );
    assert_eq!(eth_wt.token_decimals, Some(wire::MAX_WALLET_TOKEN_DECIMALS));
    assert_eq!(eth_wt.asset_kind, WalletAssetKind::Erc20);
    assert_eq!(eth_wt.tx_kind, WalletTxKind::Mint);
    assert_eq!(eth_wt.usd_value, Some(Decimal::ZERO));

    for (w_ak, m_ak) in [
        (wire::WalletAssetKind::Native, WalletAssetKind::Native),
        (wire::WalletAssetKind::Erc20, WalletAssetKind::Erc20),
        (wire::WalletAssetKind::Spl, WalletAssetKind::Spl),
        (wire::WalletAssetKind::Internal, WalletAssetKind::Internal),
        (wire::WalletAssetKind::Unknown, WalletAssetKind::Unknown),
    ] {
        for (w_tk, m_tk) in [
            (wire::WalletTxKind::Transfer, WalletTxKind::Transfer),
            (wire::WalletTxKind::Swap, WalletTxKind::Swap),
            (wire::WalletTxKind::Mint, WalletTxKind::Mint),
            (wire::WalletTxKind::Burn, WalletTxKind::Burn),
            (wire::WalletTxKind::Contract, WalletTxKind::Contract),
            (wire::WalletTxKind::Unknown, WalletTxKind::Unknown),
        ] {
            let decoded = decode_wallet_transfer(wire::WalletTransfer {
                chain: wire::WalletChain::Ethereum,
                event_id: "ev-kind".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "ETH".to_owned(),
                token_address: None,
                token_decimals: None,
                asset_kind: w_ak,
                tx_kind: w_tk,
                usd_value: None,
                timestamp_ms: 1_000,
            })
            .unwrap();
            assert_eq!(decoded.asset_kind, m_ak);
            assert_eq!(decoded.tx_kind, m_tk);
        }
    }

    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "ev-bad".to_owned(),
            tx_hash: "0x1".to_owned(),
            from_address: Some("bad-addr".to_owned()),
            to_address: Some(evm.clone()),
            amount: "1".to_owned(),
            token_symbol: "ETH".to_owned(),
            token_address: None,
            token_decimals: Some(18),
            asset_kind: wire::WalletAssetKind::Native,
            tx_kind: wire::WalletTxKind::Transfer,
            usd_value: None,
            timestamp_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "ev-bad-tok".to_owned(),
            tx_hash: "0x1".to_owned(),
            from_address: Some(evm.clone()),
            to_address: None,
            amount: "1".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: Some(sol.clone()),
            token_decimals: Some(6),
            asset_kind: wire::WalletAssetKind::Erc20,
            tx_kind: wire::WalletTxKind::Transfer,
            usd_value: None,
            timestamp_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Solana,
            event_id: "ev-bad-sol-tok".to_owned(),
            tx_hash: "sig".to_owned(),
            from_address: None,
            to_address: None,
            amount: "1".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: Some(evm),
            token_decimals: Some(6),
            asset_kind: wire::WalletAssetKind::Spl,
            tx_kind: wire::WalletTxKind::Transfer,
            usd_value: None,
            timestamp_ms: 1000,
        })
        .is_err()
    );
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "ev-bad-dec".to_owned(),
            tx_hash: "0x1".to_owned(),
            from_address: None,
            to_address: None,
            amount: "1".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: None,
            token_decimals: Some(wire::MAX_WALLET_TOKEN_DECIMALS + 1),
            asset_kind: wire::WalletAssetKind::Erc20,
            tx_kind: wire::WalletTxKind::Transfer,
            usd_value: None,
            timestamp_ms: 1000,
        })
        .is_err()
    );
    for bad_usd in [-0.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            decode_wallet_transfer(wire::WalletTransfer {
                chain: wire::WalletChain::Ethereum,
                event_id: "ev-bad-usd".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: Some(6),
                asset_kind: wire::WalletAssetKind::Erc20,
                tx_kind: wire::WalletTxKind::Transfer,
                usd_value: Some(bad_usd),
                timestamp_ms: 1000,
            })
            .is_err()
        );
    }
    assert!(
        decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Solana,
            event_id: "ev-bad-amt".to_owned(),
            tx_hash: "sig".to_owned(),
            from_address: Some(sol),
            to_address: None,
            amount: "99999999999999999999999999".to_owned(),
            token_symbol: "SOL".to_owned(),
            token_address: None,
            token_decimals: Some(9),
            asset_kind: wire::WalletAssetKind::Native,
            tx_kind: wire::WalletTxKind::Transfer,
            usd_value: None,
            timestamp_ms: 1000,
        })
        .is_err()
    );

    let x_post = wire::XPost {
        content: wire::XPostContent {
            post_id: 200,
            timestamp_ms: 1_700_000_000_000,
            x_user_id: 10,
            text_segments: vec![wire::XTextSegment {
                text: "look".to_owned(),
                url: Some("https://example.com".to_owned()),
            }],
            media: vec![
                wire::XMedia::Image {
                    image_url: "https://pbs.twimg.com/img.jpg".to_owned(),
                    width: 800,
                    height: 600,
                },
                wire::XMedia::Video {
                    playback_url: "https://video.twimg.com/v.mp4".to_owned(),
                    thumbnail_url: "https://pbs.twimg.com/thumb.jpg".to_owned(),
                    width: 1280,
                    height: 720,
                },
                wire::XMedia::Gif {
                    animation_url: "https://video.twimg.com/g.mp4".to_owned(),
                    image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
                    width: 0,
                    height: 0,
                },
            ],
        },
        edit_root_id: 195,
        is_self_thread: true,
        is_backfill: false,
        stage: 2,
        reference: Some(wire::XPostReference::Repost(wire::XRepostedPost {
            content: sample_wire_content(199, 20),
            quote: Some(sample_wire_content(198, 30)),
        })),
    };
    let decoded_post = decode_x_post(x_post).unwrap();
    assert_eq!(decoded_post.edit_root_id, 195);
    assert!(decoded_post.is_self_thread);
    assert!(!decoded_post.is_backfill);
    assert_eq!(decoded_post.stage, 2);
    assert!(decoded_post.is_edited());
    assert!(matches!(
        decoded_post.reference.as_deref(),
        Some(XPostReference::Repost(_))
    ));
    assert_eq!(decoded_post.content.media.len(), 3);
    assert!(matches!(
        decoded_post.content.media[0],
        XMedia::Image { .. }
    ));

    let quote_post = decode_x_post(wire::XPost {
        content: sample_wire_content(201, 10),
        edit_root_id: 201,
        is_self_thread: false,
        is_backfill: true,
        stage: 1,
        reference: Some(wire::XPostReference::Quote(sample_wire_content(200, 20))),
    })
    .unwrap();
    assert!(!quote_post.is_edited());
    assert!(quote_post.is_backfill);
    assert!(matches!(
        quote_post.reference.as_deref(),
        Some(XPostReference::Quote(_))
    ));

    assert!(
        decode_x_post(wire::XPost {
            content: sample_wire_content(201, 10),
            edit_root_id: 0,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );
    assert!(
        decode_x_post(wire::XPost {
            content: sample_wire_content(201, 10),
            edit_root_id: 201,
            is_self_thread: false,
            is_backfill: false,
            stage: 0,
            reference: None,
        })
        .is_err()
    );

    let batch = decode_x_posts_batch(wire::XPostsBatch {
        posts: vec![wire::XPost {
            content: sample_wire_content(202, 10),
            edit_root_id: 202,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        }],
        profiles: vec![sample_wire_profile(10, "alice")],
    })
    .unwrap();
    assert_eq!(batch.posts.len(), 1);
    assert_eq!(batch.profiles.len(), 1);

    let x_feed_post = decode_push_event(wire::PushEvent::XFeed(wire::XFeedEvent::Post {
        post: wire::XPost {
            content: sample_wire_content(203, 10),
            edit_root_id: 203,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        },
        profiles: vec![sample_wire_profile(10, "alice")],
    }))
    .unwrap();
    assert!(matches!(
        x_feed_post,
        DecodedPushEvent::XFeed(XFeedEvent::Post { .. })
    ));
    let x_feed_prof =
        decode_x_feed_event(wire::XFeedEvent::Profile(sample_wire_profile(10, "a"))).unwrap();
    assert!(matches!(x_feed_prof, XFeedEvent::Profile(_)));

    let sels = decode_x_selections(vec![
        wire::XSelection {
            x_user_id: 10,
            status: wire::XSelectionStatus::Active,
            swaps_used_30d: 1,
            swaps_limit_30d: 9,
            created_at_ms: 1000,
            updated_at_ms: 2000,
            profile: None,
        },
        wire::XSelection {
            x_user_id: 11,
            status: wire::XSelectionStatus::PausedByQuota,
            swaps_used_30d: 3,
            swaps_limit_30d: 3,
            created_at_ms: 1000,
            updated_at_ms: 2000,
            profile: Some(sample_wire_profile(11, "bob")),
        },
    ])
    .unwrap();
    assert_eq!(sels[0].status, XSelectionStatus::Active);
    assert_eq!(sels[0].swaps_used_30d, 1);
    assert_eq!(sels[0].swaps_limit_30d, 9);
    assert_eq!(sels[1].status, XSelectionStatus::PausedByQuota);
    assert_eq!(sels[1].swaps_used_30d, 3);
    assert_eq!(sels[1].swaps_limit_30d, 3);

    let mut bad_prof = sample_wire_profile(10, "alice");
    bad_prof.avatar_url = "ftp://bad".to_owned();
    assert!(decode_x_user_profile(bad_prof).is_err());
    assert!(decode_x_user_profiles(vec![sample_wire_profile(10, "alice")]).is_ok());

    let mut bad_media = sample_wire_content(1, 1);
    bad_media.media.push(wire::XMedia::Image {
        image_url: "http://not-https.example/a.jpg".to_owned(),
        width: 100,
        height: 100,
    });
    assert!(
        decode_x_post(wire::XPost {
            content: bad_media,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );

    let mut bad_seg = sample_wire_content(1, 1);
    bad_seg.text_segments[0].url = Some("javascript:void(0)".to_owned());
    assert!(
        decode_x_post(wire::XPost {
            content: bad_seg,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );
}

#[test]
fn validators_and_rpc_waiter_paths() {
    assert_eq!(validate_index_code("SPX").unwrap(), "SPX");
    assert!(validate_index_code("").is_err());
    assert!(validate_index_code("bad code").is_err());
    assert_eq!(
        validate_x_handle_or_url("https://x.com/@Alice").unwrap(),
        "alice"
    );
    assert_eq!(
        validate_x_handle_or_url("   "),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    assert_eq!(
        validate_x_handle_or_url("https://evil.com/alice"),
        Err(KytrixError::InvalidXHandleOrUrl)
    );
    assert_eq!(validate_x_user_id_num(1).unwrap(), 1);
    assert!(validate_x_user_id_num(0).is_err());
    assert!(validate_x_user_id_num(u64::MAX).is_err());
    assert_eq!(validate_x_posts_limit(None).unwrap(), None);
    assert_eq!(
        validate_x_posts_limit(Some(MAX_X_POSTS_LIMIT)).unwrap(),
        Some(MAX_X_POSTS_LIMIT)
    );
    assert!(validate_x_posts_limit(Some(0)).is_err());
    assert!(validate_x_posts_limit(Some(MAX_X_POSTS_LIMIT + 1)).is_err());

    assert!(normalize_wallet_address(WalletChain::Ethereum, &valid_evm()).is_ok());
    assert!(normalize_wallet_address(WalletChain::Ethereum, "0xbad").is_err());
    assert!(normalize_wallet_address(WalletChain::Solana, &valid_sol()).is_ok());
    assert!(normalize_wallet_address(WalletChain::Solana, "bad").is_err());
    assert!(is_canonical_solana_address(&valid_sol()));

    assert!(validate_decimal_uint_bound("0", "10"));
    assert!(validate_decimal_uint_bound("10.00", "10"));
    assert!(!validate_decimal_uint_bound("10.01", "10"));
    assert!(!validate_decimal_uint_bound("01", "10"));
    assert!(!validate_decimal_uint_bound("1.", "10"));
    assert!(!validate_decimal_uint_bound("", "10"));
    assert!(!validate_decimal_uint_bound("100", "10"));

    assert!(validate_media_dims(0, 0));
    assert!(!validate_media_dims(0, 100));
    assert!(!validate_media_dims(MAX_X_MEDIA_DIMENSION + 1, 10));
    assert!(!validate_media_dims(12_000, 12_000));

    assert!(validate_https_url("https://example.com/a"));
    assert!(!validate_https_url("http://example.com/a"));
    assert!(!validate_https_url("https://user@example.com/a"));
    assert!(!validate_https_url("https://@example.com/a"));
    assert!(!validate_https_url(" https://example.com/a"));
    assert!(!validate_https_url("https://example.com/a\n"));
    assert!(!validate_https_url("not a url"));
    assert!(validate_http_or_https_url("http://example.com/a"));
    assert!(validate_http_or_https_url("https://example.com/@user"));
    assert!(!validate_http_or_https_url(" https://example.com/a"));
    assert!(!validate_http_or_https_url("https://example.com/a "));
    assert!(!validate_http_or_https_url("https://@example.com/a"));
    assert!(!validate_http_or_https_url(&format!(
        "https://example.com/{}",
        "a".repeat(2100)
    )));

    let mut buf = bitcode::Buffer::new();
    let subs_bytes = encode_set_subscriptions(1, &[SubscriptionTopic::News], &mut buf).unwrap();
    assert!(!subs_bytes.is_empty());
    let reauth_bytes =
        encode_reauthenticate(2, &Zeroizing::new("tok".to_owned()), "proof".to_owned()).unwrap();
    assert!(!reauth_bytes.is_empty());

    let ack = decode_set_subscriptions_response(Ok(DecodedResponsePayload::SubscriptionsAck {
        accepted: vec![SubscriptionTopic::News],
        rejected: vec![(SubscriptionTopic::XFeed, KytrixError::EntitlementRequired)],
    }))
    .unwrap();
    assert_eq!(ack.accepted, vec![SubscriptionTopic::News]);
    assert_eq!(ack.rejected.len(), 1);
    assert!(decode_set_subscriptions_response(Err(wire::ErrorCode::Unauthorized)).is_err());
    assert!(decode_set_subscriptions_response(Ok(DecodedResponsePayload::Ack)).is_err());
    assert!(decode_reauthenticate_response(Ok(DecodedResponsePayload::Ack)).is_ok());
    assert!(decode_reauthenticate_response(Err(wire::ErrorCode::Unauthorized)).is_err());
    assert!(
        decode_reauthenticate_response(Ok(DecodedResponsePayload::XSelections(vec![]))).is_err()
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetWalletSelections(WalletChain::Ethereum, tx)
        .fail(RpcFailure::Rejected(KytrixError::Timeout));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::Timeout));

    let (tx, rx) = oneshot::channel();
    let (_, w) =
        ExternalRpc::AddWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), tx)
            .into_wire_and_waiter(1, &mut buf)
            .unwrap();
    w.resolve(Ok(DecodedResponsePayload::Ack));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) =
        ExternalRpc::RemoveWalletSelection(WalletChain::Solana, SmolStr::new(valid_sol()), tx)
            .into_wire_and_waiter(2, &mut buf)
            .unwrap();
    w.resolve(Ok(DecodedResponsePayload::WalletSelections(vec![
        RawWalletSelection {
            address: SmolStr::new_static("invalid-sol"),
            created_at_ms: UnixMillis::new(1000).unwrap(),
        },
    ])));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::Protocol)
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::GetWalletSelections(WalletChain::Solana, tx)
        .into_wire_and_waiter(3, &mut buf)
        .unwrap();
    w.resolve(Ok(DecodedResponsePayload::WalletSelections(vec![
        RawWalletSelection {
            address: SmolStr::new_static("invalid-sol"),
            created_at_ms: UnixMillis::new(1000).unwrap(),
        },
    ])));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::Protocol { .. })
    ));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::AddXSelection(10, tx)
        .into_wire_and_waiter(4, &mut buf)
        .unwrap();
    w.resolve(Err(wire::ErrorCode::QuotaExceeded));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::QuotaExceeded)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::RemoveXSelection(10, tx).fail(RpcFailure::Unknown(MutationUnknown::ServerUnknown));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Unknown(MutationUnknown::ServerUnknown)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::ResolveXHandle(SmolStr::new_static("alice"), tx)
        .fail(RpcFailure::Rejected(KytrixError::RateLimited));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::RateLimited));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::ResolveXHandle(SmolStr::new_static("alice"), tx)
        .into_wire_and_waiter(5, &mut buf)
        .unwrap();
    w.resolve(Ok(DecodedResponsePayload::XResolvedProfile(
        decode_x_user_profile(sample_wire_profile(10, "alice")).unwrap(),
    )));
    assert_eq!(rx.blocking_recv().unwrap().unwrap().username, "alice");

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::ResolveXHandle(SmolStr::new_static("missing"), tx)
        .into_wire_and_waiter(6, &mut buf)
        .unwrap();
    w.resolve(Err(wire::ErrorCode::NotFound));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::NotFound));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::ResolveXHandle(SmolStr::new_static("down"), tx)
        .into_wire_and_waiter(7, &mut buf)
        .unwrap();
    w.resolve(Err(wire::ErrorCode::UpstreamUnavailable));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::UpstreamUnavailable)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetXSelections(tx).fail(RpcFailure::Rejected(KytrixError::Authentication));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::Authentication)
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetXPosts(Some(10), Some(20), tx).fail(RpcFailure::Rejected(KytrixError::Closed));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::Closed));

    let d1 = CalendarDate {
        year: 2026,
        month: 3,
        day: 1,
    };
    let d2 = CalendarDate {
        year: 2026,
        month: 3,
        day: 7,
    };
    assert!(validate_calendar_range(d1, d2).is_ok());
    assert!(
        validate_calendar_range(
            CalendarDate {
                year: 2026,
                month: 2,
                day: 29,
            },
            d2
        )
        .is_err()
    );
    assert!(validate_calendar_range(d2, d1).is_err());
    assert!(
        validate_calendar_range(
            CalendarDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            CalendarDate {
                year: 2026,
                month: 4,
                day: 5,
            }
        )
        .is_err()
    );

    assert!(validate_calendar_detail_args(" ev-1 ", Some(" ser-1 "), Some(36)).is_ok());
    assert!(validate_calendar_detail_args("   ", None, None).is_err());
    assert!(validate_calendar_detail_args("ev-1", Some("  "), None).is_err());
    assert!(validate_calendar_detail_args("ev-1", None, Some(0)).is_err());
    assert!(
        validate_calendar_detail_args("ev-1", None, Some(MAX_CALENDAR_HISTORY_LIMIT + 1)).is_err()
    );

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetEconomicCalendarRange {
        from: d1,
        to: d2,
        reply: tx,
    }
    .fail(RpcFailure::Rejected(KytrixError::Timeout));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::Timeout));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::GetEconomicCalendarRange {
        from: d1,
        to: d2,
        reply: tx,
    }
    .into_wire_and_waiter(5, &mut buf)
    .unwrap();
    w.resolve(Ok(DecodedResponsePayload::EconomicCalendarRange(
        decode_economic_calendar_range(wire::EconomicCalendarRange {
            from: wire::CalendarDate {
                year: 2026,
                month: 3,
                day: 1,
            },
            to: wire::CalendarDate {
                year: 2026,
                month: 3,
                day: 7,
            },
            events: Vec::new(),
            fetched_at_ms: 1_700_000_000_000,
        })
        .unwrap(),
    )));
    assert_eq!(rx.blocking_recv().unwrap().unwrap().from, d1);

    let (tx, rx) = oneshot::channel();
    ExternalRpc::GetEconomicCalendarDetail {
        event_id: SmolStr::new_static("ev-1"),
        series_id: Some(SmolStr::new_static("ser-1")),
        history_limit: Some(12),
        reply: tx,
    }
    .fail(RpcFailure::Rejected(KytrixError::NotFound));
    assert_eq!(rx.blocking_recv().unwrap(), Err(KytrixError::NotFound));

    let (tx, rx) = oneshot::channel();
    let (_, w) = ExternalRpc::GetEconomicCalendarDetail {
        event_id: SmolStr::new_static("ev-1"),
        series_id: None,
        history_limit: None,
        reply: tx,
    }
    .into_wire_and_waiter(6, &mut buf)
    .unwrap();
    w.resolve(Ok(DecodedResponsePayload::EconomicCalendarDetail(
        decode_economic_calendar_detail(wire::EconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: None,
            description: None,
            source: None,
            source_url: None,
            history: Vec::new(),
        })
        .unwrap(),
    )));
    assert_eq!(rx.blocking_recv().unwrap().unwrap().event_id, "ev-1");
}

proptest! {
    #[test]
    fn proptest_decimal_uint_bound(
        int_val in 0u64..=10_000_000u64,
        frac in proptest::option::of("[0-9]{1,6}"),
    ) {
        let raw = match &frac {
            Some(f) => format!("{int_val}.{f}"),
            None => int_val.to_string(),
        };
        let is_over = int_val > 5_000_000
            || (int_val == 5_000_000 && frac.as_deref().is_some_and(|f| f.bytes().any(|b| b != b'0')));
        prop_assert_eq!(validate_decimal_uint_bound(&raw, "5000000"), !is_over);
    }

    #[test]
    fn proptest_wallet_transfer_decoder_bounds(
        decimals in proptest::option::of(0u8..=60u8),
        usd_val in proptest::option::of(-100.0f64..100_000.0f64),
        raw_eth_hex in "[0-9a-fA-F]{40}",
    ) {
        let token_addr = format!("0x{raw_eth_hex}");
        let res = decode_wallet_transfer(wire::WalletTransfer {
            chain: wire::WalletChain::Ethereum,
            event_id: "ev-prop".to_owned(),
            tx_hash: "0xprop".to_owned(),
            from_address: None,
            to_address: None,
            amount: "1.25".to_owned(),
            token_symbol: "USDC".to_owned(),
            token_address: Some(token_addr.clone()),
            token_decimals: decimals,
            asset_kind: wire::WalletAssetKind::Erc20,
            tx_kind: wire::WalletTxKind::Swap,
            usd_value: usd_val,
            timestamp_ms: 1_700_000_000_000,
        });
        let valid = decimals.is_none_or(|d| d <= wire::MAX_WALLET_TOKEN_DECIMALS)
            && usd_val.is_none_or(|v| v.is_finite() && v >= 0.0);
        prop_assert_eq!(res.is_ok(), valid);
        if let Ok(decoded) = res {
            let expected = token_addr.to_ascii_lowercase();
            prop_assert_eq!(
                decoded.token_address.map(|a| a.to_smol_str()),
                Some(SmolStr::new(&expected))
            );
        }
    }
}

#[test]
fn wallet_transfer_decoder_edge_boundaries_and_bitcode_corruption() {
    let base_eth = wire::WalletTransfer {
        chain: wire::WalletChain::Ethereum,
        event_id: "evt-eth-edge".to_owned(),
        tx_hash: "0xabc123".to_owned(),
        from_address: Some(valid_evm()),
        to_address: Some(valid_evm().to_uppercase()),
        amount: "1.5".to_owned(),
        token_symbol: "USDC".to_owned(),
        token_address: Some("0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48".to_owned()),
        token_decimals: Some(6),
        asset_kind: wire::WalletAssetKind::Erc20,
        tx_kind: wire::WalletTxKind::Swap,
        usd_value: Some(1.5),
        timestamp_ms: 1_750_000_000_000,
    };

    let decoded_mixed = decode_wallet_transfer(base_eth.clone()).unwrap();
    assert_eq!(
        decoded_mixed.token_address.map(|a| a.to_smol_str()),
        Some(SmolStr::new_static(
            "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
        ))
    );
    let mut upper_prefix = base_eth.clone();
    upper_prefix.token_address = Some("0XA0B86991C6218B36C1D19D4A2E9EB0CE3606EB48".to_owned());
    assert_eq!(
        decode_wallet_transfer(upper_prefix)
            .unwrap()
            .token_address
            .map(|a| a.to_smol_str()),
        Some(SmolStr::new_static(
            "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
        ))
    );

    for bad_evm in [
        "",
        "a0b86991c6218b36c1d19d4a2e9eb0ce3606eb48",
        "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb4",
        "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48a",
        "0xzzzz6991c6218b36c1d19d4a2e9eb0ce3606eb48",
        "0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48!",
        " 0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48 ",
        "\n0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48\t",
    ] {
        let mut wt = base_eth.clone();
        wt.token_address = Some(bad_evm.to_owned());
        assert!(decode_wallet_transfer(wt).is_err(), "{bad_evm}");
    }

    for ws_evm in [
        " 0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48 ",
        "\n0xA0b86991C6218b36c1d19D4a2e9Eb0cE3606eB48\t",
    ] {
        assert!(
            decode_wallet_selections(
                WalletChain::Ethereum,
                vec![wire::WalletSelection {
                    address: ws_evm.to_owned(),
                    created_at_ms: 1000,
                }],
            )
            .is_err()
        );
        let mut wt_from = base_eth.clone();
        wt_from.from_address = Some(ws_evm.to_owned());
        assert!(decode_wallet_transfer(wt_from).is_err());
        let mut wt_to = base_eth.clone();
        wt_to.to_address = Some(ws_evm.to_owned());
        assert!(decode_wallet_transfer(wt_to).is_err());
    }

    for bad_ts in [0, -1, i64::MIN] {
        let mut wt = base_eth.clone();
        wt.timestamp_ms = bad_ts;
        assert!(decode_wallet_transfer(wt).is_err());
    }

    for bad_id in ["", "e\n1", &"e".repeat(wire::MAX_EVENT_ID_LEN + 1)] {
        let mut wt = base_eth.clone();
        wt.event_id = bad_id.to_owned();
        assert!(decode_wallet_transfer(wt).is_err());
    }
    for bad_hash in ["", "0x1\t", &"h".repeat(wire::MAX_TX_HASH_LEN + 1)] {
        let mut wt = base_eth.clone();
        wt.tx_hash = bad_hash.to_owned();
        assert!(decode_wallet_transfer(wt).is_err());
    }
    for bad_sym in ["", "ETH\0", &"S".repeat(wire::MAX_TOKEN_SYMBOL_LEN + 1)] {
        let mut wt = base_eth.clone();
        wt.token_symbol = bad_sym.to_owned();
        assert!(decode_wallet_transfer(wt).is_err());
    }

    let base_sol = wire::WalletTransfer {
        chain: wire::WalletChain::Solana,
        event_id: "evt-sol-edge".to_owned(),
        tx_hash: "5sig".to_owned(),
        from_address: Some(valid_sol()),
        to_address: None,
        amount: "10.0".to_owned(),
        token_symbol: "USDC".to_owned(),
        token_address: Some("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned()),
        token_decimals: Some(6),
        asset_kind: wire::WalletAssetKind::Spl,
        tx_kind: wire::WalletTxKind::Transfer,
        usd_value: Some(10.0),
        timestamp_ms: 1_750_000_000_000,
    };

    for valid_sol_addr in [
        "11111111111111111111111111111111".to_owned(),
        "So11111111111111111111111111111111111111112".to_owned(),
        "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned(),
    ] {
        let mut wt = base_sol.clone();
        wt.token_address = Some(valid_sol_addr.clone());
        assert_eq!(
            decode_wallet_transfer(wt)
                .unwrap()
                .token_address
                .map(|a| a.to_smol_str()),
            Some(SmolStr::new(&valid_sol_addr))
        );
    }

    let bytes_31 = bs58::encode([7u8; 31]).into_string();
    let bytes_33 = bs58::encode([7u8; 33]).into_string();
    let padded_leading_one = format!("1{}", valid_sol());
    let over_44 = "JEKNVnkbo3jma5nREBBJCDoXFVeKkD56V3xKrvRmWxFG1".to_owned();
    let padded_ws_sol = format!(" {} ", valid_sol());
    for bad_sol in [
        "",
        "1111111111111111111111111111111",
        "111111111111111111111111111111111",
        bytes_31.as_str(),
        bytes_33.as_str(),
        padded_leading_one.as_str(),
        over_44.as_str(),
        padded_ws_sol.as_str(),
        "0oIl1111111111111111111111111111111111111111",
    ] {
        let mut wt = base_sol.clone();
        wt.token_address = Some(bad_sol.to_owned());
        assert!(decode_wallet_transfer(wt).is_err(), "{bad_sol}");
    }

    for dec in [None, Some(0), Some(wire::MAX_WALLET_TOKEN_DECIMALS)] {
        let mut wt = base_eth.clone();
        wt.token_decimals = dec;
        assert_eq!(decode_wallet_transfer(wt).unwrap().token_decimals, dec);
    }
    for bad_dec in [wire::MAX_WALLET_TOKEN_DECIMALS + 1, u8::MAX] {
        let mut wt = base_eth.clone();
        wt.token_decimals = Some(bad_dec);
        assert!(decode_wallet_transfer(wt).is_err());
    }

    for (usd, expected) in [
        (None, None),
        (Some(0.0), Some(Decimal::ZERO)),
        (Some(-0.0), Some(Decimal::ZERO)),
        (Some(0.01), Some("0.01".parse::<Decimal>().unwrap())),
        (
            Some(1_000_000.5),
            Some("1000000.5".parse::<Decimal>().unwrap()),
        ),
    ] {
        let mut wt = base_eth.clone();
        wt.usd_value = usd;
        let decoded = decode_wallet_transfer(wt).unwrap();
        assert_eq!(decoded.usd_value, expected);
    }
    for bad_usd in [
        -1e-308_f64,
        -f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
    ] {
        let mut wt = base_eth.clone();
        wt.usd_value = Some(bad_usd);
        assert!(decode_wallet_transfer(wt).is_err());
    }

    let mut buf = bitcode::Buffer::new();
    for ctrl in ["\n", "\x07", "\0", "\u{0085}"] {
        for field in 0..7 {
            let mut wt = base_eth.clone();
            match field {
                0 => wt.event_id = format!("ev{ctrl}1"),
                1 => wt.tx_hash = format!("0x1{ctrl}"),
                2 => wt.token_symbol = format!("USDC{ctrl}"),
                3 => wt.amount = format!("1{ctrl}"),
                4 => wt.from_address = Some(format!("{}{ctrl}", valid_evm())),
                5 => wt.to_address = Some(format!("{ctrl}{}", valid_evm())),
                _ => wt.token_address = Some(format!("{}{ctrl}", valid_evm())),
            }
            let bytes = encode_server_frame_into(
                &wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(wt)),
                &mut buf,
            );
            assert!(decode_server_frame(&bytes, &mut buf).is_err());
        }
    }

    for wt in [base_eth, base_sol] {
        let bytes = encode_server_frame_into(
            &wire::ServerFrame::Push(wire::PushEvent::WalletTransfer(wt)),
            &mut buf,
        );
        for len in 0..bytes.len() {
            let res = decode_server_frame(&bytes[..len], &mut buf);
            assert!(res.is_err());
        }
        for idx in 0..bytes.len() {
            for mask in [0xff_u8, 0x80_u8, 0x01_u8] {
                let mut mutated = bytes.to_vec();
                mutated[idx] ^= mask;
                if let Ok(wire::ServerFrame::Push(ev)) = decode_server_frame(&mutated, &mut buf) {
                    let _ = decode_push_event(ev);
                }
            }
        }
    }
}

#[test]
fn standalone_decoders_enforce_canonical_bounds_and_single_pass_parity() {
    let mut long_seg = sample_wire_content(1, 1);
    long_seg.text_segments[0].text = "x".repeat(MAX_X_TEXT_SEGMENT_LEN + 1);
    assert!(
        decode_x_post(wire::XPost {
            content: long_seg,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );

    let mut half_zero_media = sample_wire_content(1, 1);
    half_zero_media.media.push(wire::XMedia::Image {
        image_url: "https://pbs.twimg.com/img.jpg".to_owned(),
        width: 0,
        height: 100,
    });
    assert!(
        decode_x_post(wire::XPost {
            content: half_zero_media,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );

    assert!(
        decode_x_user_profile(sample_wire_profile(1, &"a".repeat(MAX_X_USERNAME_LEN + 1))).is_err()
    );
    assert!(decode_x_user_profile(sample_wire_profile(1, "bad name")).is_err());

    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["T".repeat(MAX_ETF_TICKER_LEN + 1)],
                rows: Vec::new(),
            }],
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );

    assert!(
        decode_fear_and_greed(wire::FearAndGreedSnapshot {
            crypto: Some(wire::CryptoFearAndGreedSeries {
                current_score_bps: 10_001,
                history: Vec::new(),
                updated_at_ms: 1_700_000_000_000,
            }),
            us_stocks: None,
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );

    let good_date = wire::CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    let bad_date = wire::CalendarDate {
        year: 2026,
        month: 2,
        day: 29,
    };
    for bad_fg in [
        wire::FearAndGreedSnapshot {
            crypto: Some(wire::CryptoFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![wire::FearAndGreedHistoryPoint {
                    date: bad_date,
                    score_bps: 5_000,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            us_stocks: None,
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: Some(wire::CryptoFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![wire::FearAndGreedHistoryPoint {
                    date: good_date,
                    score_bps: 10_001,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            us_stocks: None,
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 10_001,
                history: Vec::new(),
                indicators: Vec::new(),
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: Vec::new(),
                indicators: vec![
                    wire::CnnIndicatorSeries {
                        kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                        current_score_bps: 5_000,
                        latest_value: Some(1.0),
                        history: Vec::new(),
                        updated_at_ms: 1_700_000_000_000,
                    },
                    wire::CnnIndicatorSeries {
                        kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                        current_score_bps: 5_000,
                        latest_value: Some(1.0),
                        history: Vec::new(),
                        updated_at_ms: 1_700_000_000_000,
                    },
                ],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: Vec::new(),
                indicators: vec![wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 10_001,
                    latest_value: None,
                    history: Vec::new(),
                    updated_at_ms: 1_700_000_000_000,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: Vec::new(),
                indicators: vec![wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 5_000,
                    latest_value: Some(f64::NAN),
                    history: Vec::new(),
                    updated_at_ms: 1_700_000_000_000,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: Vec::new(),
                indicators: vec![wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 5_000,
                    latest_value: Some(1.0),
                    history: vec![wire::CnnIndicatorPoint {
                        date: good_date,
                        value: f64::INFINITY,
                        reference: None,
                    }],
                    updated_at_ms: 1_700_000_000_000,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
        wire::FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(wire::UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: Vec::new(),
                indicators: vec![wire::CnnIndicatorSeries {
                    kind: wire::CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 5_000,
                    latest_value: Some(1.0),
                    history: vec![wire::CnnIndicatorPoint {
                        date: good_date,
                        value: 1.0,
                        reference: Some(f64::NAN),
                    }],
                    updated_at_ms: 1_700_000_000_000,
                }],
                updated_at_ms: 1_700_000_000_000,
            }),
            updated_at_ms: 1_700_000_000_000,
        },
    ] {
        assert!(decode_fear_and_greed(bad_fg).is_err());
    }

    let base_quote = wire::MarketIndexQuote {
        code: "SPX".to_owned(),
        last_price: 5000.0,
        open_price: 4990.0,
        high_price: 5010.0,
        low_price: 4980.0,
        prev_close_price: 4995.0,
        change_pct: 0.1,
        is_trading: true,
        timestamp_ms: 1_700_000_000_000,
    };
    for field in 0..6 {
        let mut q = base_quote.clone();
        match field {
            0 => q.code = "bad code".to_owned(),
            1 => q.open_price = f64::NAN,
            2 => q.high_price = f64::INFINITY,
            3 => q.low_price = f64::NEG_INFINITY,
            4 => q.prev_close_price = f64::NAN,
            _ => q.change_pct = f64::INFINITY,
        }
        assert!(decode_market_index_quote(q).is_err());
    }

    for imp in [
        wire::CalendarImportance::Low,
        wire::CalendarImportance::Medium,
        wire::CalendarImportance::High,
    ] {
        let ev = decode_calendar_event(wire::CalendarEvent {
            event_id: "ev-imp".to_owned(),
            series_id: None,
            date: good_date,
            seconds_of_day: None,
            country_code: "US".to_owned(),
            currency: None,
            category: wire::CalendarCategory::Growth,
            name: "GDP".to_owned(),
            importance: imp,
            reference: None,
            actual: None,
            forecast: None,
            previous: None,
            revised_previous: None,
            polarity: wire::CalendarPolarity::Neutral,
        })
        .unwrap();
        assert!(ev.metrics.is_empty());
    }

    for plan in [
        wire::PlanCode::Free,
        wire::PlanCode::Plus,
        wire::PlanCode::Pro,
    ] {
        let (id, _) = decode_session_state(wire::SessionState {
            revision: 1,
            identity: wire::AccountIdentity {
                user_id: "11111111-2222-3333-4444-555555555555".to_owned(),
                display_name: "U".to_owned(),
                plan,
                identities: Vec::new(),
            },
            features: wire::PlanFeatures {
                news: true,
                crypto_etf: true,
                economic_calendar: true,
                fear_and_greed: true,
                market_indices: 1,
                ethereum_wallet: 1,
                solana_wallet: 1,
                x_feed: 1,
            },
            next_change_at_ms: None,
        })
        .unwrap();
        assert_eq!(id.display_name, "U");
    }

    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: good_date,
                    values: vec![Some(1.0)],
                    total: Some(f64::NAN),
                }],
            }],
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );
    assert!(
        decode_crypto_etf(wire::CryptoEtfSnapshot {
            assets: vec![wire::EtfAssetTable {
                asset: wire::EtfAsset::Btc,
                tickers: vec!["IBIT".to_owned()],
                rows: vec![wire::EtfFlowRow {
                    date: bad_date,
                    values: vec![Some(1.0)],
                    total: Some(1.0),
                }],
            }],
            updated_at_ms: 1_700_000_000_000,
        })
        .is_err()
    );

    let mut bad_vid = sample_wire_content(1, 1);
    bad_vid.media.push(wire::XMedia::Video {
        playback_url: "http://bad".to_owned(),
        thumbnail_url: "https://pbs.twimg.com/t.jpg".to_owned(),
        width: 100,
        height: 100,
    });
    assert!(
        decode_x_post(wire::XPost {
            content: bad_vid,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );
    let mut bad_gif = sample_wire_content(1, 1);
    bad_gif.media.push(wire::XMedia::Gif {
        animation_url: "http://bad".to_owned(),
        image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
        width: 100,
        height: 100,
    });
    assert!(
        decode_x_post(wire::XPost {
            content: bad_gif,
            edit_root_id: 1,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: None,
        })
        .is_err()
    );
    let mut bad_prof = sample_wire_profile(0, "alice");
    assert!(decode_x_user_profile(bad_prof.clone()).is_err());
    bad_prof.x_user_id = 1;
    bad_prof.display_name = "d".repeat(wire::MAX_DISPLAY_NAME_LEN + 1);
    assert!(decode_x_user_profile(bad_prof.clone()).is_err());
    bad_prof.display_name = "ok".to_owned();
    bad_prof.description = "d".repeat(wire::MAX_X_DESCRIPTION_LEN + 1);
    assert!(decode_x_user_profile(bad_prof).is_err());

    let (tx, rx) = oneshot::channel();
    ExternalRpc::AddWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), tx)
        .fail(RpcFailure::Rejected(KytrixError::NotSignedIn));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    let (tx, rx) = oneshot::channel();
    ExternalRpc::RemoveWalletSelection(WalletChain::Ethereum, SmolStr::new(valid_evm()), tx)
        .fail(RpcFailure::Rejected(KytrixError::NotSignedIn));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    let (tx, rx) = oneshot::channel();
    ExternalRpc::AddXSelection(10, tx).fail(RpcFailure::Rejected(KytrixError::NotSignedIn));
    assert_eq!(
        rx.blocking_recv().unwrap(),
        MutationOutcome::Rejected(KytrixError::NotSignedIn)
    );
    let (tx, rx) = oneshot::channel();
    let mut enc_buf = bitcode::Buffer::new();
    let res = ExternalRpc::GetEconomicCalendarDetail {
        event_id: SmolStr::new("e".repeat(wire::MAX_CALENDAR_ID_LEN + 1)),
        series_id: None,
        history_limit: None,
        reply: tx,
    }
    .into_wire_and_waiter(99, &mut enc_buf);
    let (waiter, err) = res.unwrap_err();
    assert!(matches!(err, KytrixError::Protocol { .. }));
    waiter.fail(RpcFailure::Rejected(err));
    assert!(matches!(
        rx.blocking_recv().unwrap(),
        Err(KytrixError::Protocol { .. })
    ));

    let mut buf = bitcode::Buffer::new();
    let sample_frames = vec![
        wire::ServerFrame::Disconnected(wire::DisconnectReason::ServerShutdown),
        wire::ServerFrame::AuthChallenge {
            nonce: "single-pass-nonce".to_owned(),
            expires_at_ms: 1_700_000_060_000,
        },
        wire::ServerFrame::Response {
            id: 42,
            result: Ok(wire::ResponsePayload::Ack),
        },
        wire::ServerFrame::Response {
            id: 43,
            result: Err(wire::ErrorCode::QuotaExceeded),
        },
        wire::ServerFrame::Response {
            id: 44,
            result: Ok(wire::ResponsePayload::XResolvedProfile(
                sample_wire_profile(10, "alice"),
            )),
        },
        wire::ServerFrame::Response {
            id: 45,
            result: Ok(wire::ResponsePayload::WalletSelections(vec![
                wire::WalletSelection {
                    address: valid_evm(),
                    created_at_ms: 1_700_000_000_000,
                },
            ])),
        },
    ];
    for frame in sample_frames {
        let raw = encode_server_frame_into(&frame, &mut buf);
        let decoded = decode_server_frame_model(&raw, &mut buf, 1_700_000_000).unwrap();
        match (frame, decoded) {
            (wire::ServerFrame::Disconnected(r1), DecodedServerFrame::Disconnected(r2)) => {
                assert_eq!(r1, r2)
            }
            (
                wire::ServerFrame::AuthChallenge {
                    nonce,
                    expires_at_ms,
                },
                DecodedServerFrame::AuthChallenge(c),
            ) => {
                assert_eq!(c.nonce.as_str(), nonce);
                assert_eq!(c.expires_at_ms, expires_at_ms);
            }
            (
                wire::ServerFrame::Response {
                    id: id1,
                    result: Ok(wire::ResponsePayload::Ack),
                },
                DecodedServerFrame::Response {
                    id: id2,
                    result: Ok(DecodedResponsePayload::Ack),
                },
            ) => assert_eq!(id1, id2),
            (
                wire::ServerFrame::Response {
                    id: id1,
                    result: Err(e1),
                },
                DecodedServerFrame::Response {
                    id: id2,
                    result: Err(e2),
                },
            ) => {
                assert_eq!(id1, id2);
                assert_eq!(e1, e2);
            }
            (
                wire::ServerFrame::Response {
                    id: id1,
                    result: Ok(wire::ResponsePayload::XResolvedProfile(_)),
                },
                DecodedServerFrame::Response {
                    id: id2,
                    result: Ok(DecodedResponsePayload::XResolvedProfile(p)),
                },
            ) => {
                assert_eq!(id1, id2);
                assert_eq!(p.username.as_str(), "alice");
            }
            (
                wire::ServerFrame::Response {
                    id: id1,
                    result: Ok(wire::ResponsePayload::WalletSelections(_)),
                },
                DecodedServerFrame::Response {
                    id: id2,
                    result: Ok(DecodedResponsePayload::WalletSelections(s)),
                },
            ) => {
                assert_eq!(id1, id2);
                assert_eq!(s.len(), 1);
            }
            other => panic!("unexpected parity mismatch: {other:?}"),
        }
    }
}

proptest! {
    #[test]
    fn proptest_validate_media_dims_invariants(w in 0u32..=20_000u32, h in 0u32..=20_000u32) {
        let expected = (w == 0 && h == 0)
            || (w > 0
                && h > 0
                && w <= MAX_X_MEDIA_DIMENSION
                && h <= MAX_X_MEDIA_DIMENSION
                && u64::from(w) * u64::from(h) <= 100_000_000);
        prop_assert_eq!(validate_media_dims(w, h), expected);
    }

    #[test]
    fn proptest_validate_https_url_rejects_userinfo_and_whitespace(
        prefix in prop_oneof![Just(""), Just(" "), Just("\t"), Just("user@"), Just("@")],
        host in "[a-z]{3,10}\\.[a-z]{2,4}",
        path in "/[a-z0-9/_-]{0,20}",
    ) {
        let raw = if prefix.contains('@') {
            format!("https://{prefix}{host}{path}")
        } else {
            format!("{prefix}https://{host}{path}")
        };
        prop_assert_eq!(validate_https_url(&raw), prefix.is_empty());
    }

    #[test]
    fn proptest_url_validators_match_reference_url_parse(
        scheme in prop_oneof![Just("https"), Just("http"), Just("HTTPS"), Just("ftp")],
        host in prop_oneof![
            Just("pbs.twimg.com"),
            Just("example.com"),
            Just("sub-1.example.co.uk"),
            Just("xn--bcher-kva.example"),
            Just("127.0.0.1"),
            Just("[::1]"),
            Just("localhost"),
            Just("-bad.com"),
            Just("bad..com"),
            Just("a.123"),
        ],
        port in prop_oneof![Just(""), Just(":443"), Just(":8080"), Just(":65535"), Just(":99999"), Just(":abc")],
        tail in prop_oneof![
            Just(""),
            Just("/media/1.jpg?a=1&b=2#top"),
            Just("/path%20space"),
            Just("/@user/status/123"),
            Just("/bad space"),
            Just("/bad\\slash"),
        ],
    ) {
        let raw = format!("{scheme}://{host}{port}{tail}");
        let expected_https = raw.len() <= 2_048
            && crate::media_cache::has_clean_raw_url(&raw)
            && url::Url::parse(&raw).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.host_str().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            });
        let expected_http_or_https = raw.len() <= 2_048
            && crate::media_cache::has_clean_raw_url(&raw)
            && url::Url::parse(&raw).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            });
        prop_assert_eq!(
            validate_https_url(&raw),
            expected_https,
            "https mismatch for {}",
            raw
        );
        prop_assert_eq!(
            validate_http_or_https_url(&raw),
            expected_http_or_https,
            "http/https mismatch for {}",
            raw
        );
    }
}
