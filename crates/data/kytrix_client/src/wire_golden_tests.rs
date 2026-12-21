use crate::wire::{
    codec::{
        decode_client_frame_with, decode_server_frame_with, encode_client_frame_into,
        encode_server_frame_into,
    },
    schema::{
        AccountIdentity, CalendarCategory, CalendarDate, CalendarEvent, CalendarHistoryPoint,
        CalendarImportance, CalendarMetricValue, CalendarPolarity, ClientFrame, ClientRequest,
        CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
        CryptoFearAndGreedSeries, DisconnectReason, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, ErrorCode, EtfAsset, EtfAssetTable, EtfFlowRow,
        FearAndGreedHistoryPoint, FearAndGreedSnapshot, LinkedIdentity, LocalizedLabel,
        MarketIndexAssetClass, MarketIndexCategory, MarketIndexDefinition,
        MarketIndexIntradayPoint, MarketIndexIntradaySeries, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, NewsItem, NewsKind, NewsSource, OAuthProvider,
        PentagonPizzaIndexSnapshot, PlanCode, PlanFeatures, PushEvent, RejectedTopic,
        ResponsePayload, ServerFrame, SessionState, ShippingArea, ShippingPosition, ShippingShip,
        ShippingUpdate, Topic, UsStocksFearAndGreedSeries, WalletAssetKind, WalletChain,
        WalletSelection, WalletTransfer, WalletTxKind, XFeedEvent, XMedia, XPost, XPostContent,
        XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus, XTextSegment,
        XUserProfile, validate_server_frame_bounds,
    },
};

enum GoldenCase {
    Client {
        name: &'static str,
        frame: ClientFrame,
        expected_hex: &'static str,
    },
    Server {
        name: &'static str,
        frame: ServerFrame,
        expected_hex: &'static str,
    },
}

fn sample_x_profile(id: u64, username: &str) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: username.to_owned(),
        display_name: format!("{username} display"),
        avatar_url: format!("https://cdn.example.com/{username}.png"),
        verified: true,
        revision: 3,
        description: "Macro & crypto".to_owned(),
        followers_count: 10_500,
        following_count: 120,
        protected: false,
    }
}

fn sample_post_content(post_id: u64, x_user_id: u64) -> XPostContent {
    XPostContent {
        post_id,
        timestamp_ms: 1_750_000_000_000,
        x_user_id,
        text_segments: vec![
            XTextSegment {
                text: "Look at ".to_owned(),
                url: None,
            },
            XTextSegment {
                text: "example.com".to_owned(),
                url: Some("https://example.com".to_owned()),
            },
        ],
        media: vec![
            XMedia::Image {
                image_url: "https://cdn.example.com/1.jpg".to_owned(),
                width: 1920,
                height: 1080,
            },
            XMedia::Video {
                playback_url: "https://cdn.example.com/v.mp4".to_owned(),
                thumbnail_url: "https://cdn.example.com/t.jpg".to_owned(),
                width: 1280,
                height: 720,
            },
            XMedia::Gif {
                animation_url: "https://cdn.example.com/g.mp4".to_owned(),
                image_url: "https://cdn.example.com/g.jpg".to_owned(),
                width: 480,
                height: 360,
            },
        ],
    }
}

fn golden_v1_cases() -> Vec<GoldenCase> {
    let profile_1 = sample_x_profile(295_218_901, "vitalik");
    let profile_2 = sample_x_profile(44_196_397, "elonmusk");
    let features_all = PlanFeatures {
        news: true,
        crypto_etf: true,
        economic_calendar: true,
        fear_and_greed: true,
        pentagon_pizza_index: true,
        shipping_chokepoints: true,
        market_indices: 50,
        ethereum_wallet: 100,
        solana_wallet: 100,
        x_feed: 200,
    };

    let mut cases = vec![
        GoldenCase::Client {
            name: "client_set_subscriptions_empty",
            frame: ClientFrame {
                id: 1,
                request: ClientRequest::SetSubscriptions { topics: vec![] },
            },
            expected_hex: "04010000",
        },
        GoldenCase::Client {
            name: "client_set_subscriptions_all_11_topics",
            frame: ClientFrame {
                id: 2,
                request: ClientRequest::SetSubscriptions {
                    topics: vec![
                        Topic::News,
                        Topic::MarketIndicesCatalog,
                        Topic::MarketIndex("SPX".to_owned()),
                        Topic::CryptoEtf,
                        Topic::EconomicCalendar,
                        Topic::FearAndGreed,
                        Topic::PentagonPizzaIndex,
                        Topic::ShippingChokepoints(ShippingArea::Hormuz),
                        Topic::EthereumWallet,
                        Topic::SolanaWallet,
                        Topic::XFeed,
                    ],
                },
            },
            expected_hex: "0402000b10325476980a03535058",
        },
        GoldenCase::Client {
            name: "client_reauthenticate",
            frame: ClientFrame {
                id: 3,
                request: ClientRequest::Reauthenticate {
                    access_token: "at_v1_sample".to_owned(),
                    dpop_proof: "dpop_jwt_sample".to_owned(),
                },
            },
            expected_hex: "0403010c61745f76315f73616d706c650f64706f705f6a77745f73616d706c65",
        },
        GoldenCase::Client {
            name: "client_search_x_users",
            frame: ClientFrame {
                id: 4,
                request: ClientRequest::SearchXUsers {
                    query: "vitalik".to_owned(),
                },
            },
            expected_hex: "04040207766974616c696b",
        },
        GoldenCase::Client {
            name: "client_get_x_posts_none",
            frame: ClientFrame {
                id: 5,
                request: ClientRequest::GetXPosts {
                    x_user_id: None,
                    limit: None,
                },
            },
            expected_hex: "0405030000",
        },
        GoldenCase::Client {
            name: "client_get_x_posts_some",
            frame: ClientFrame {
                id: 6,
                request: ClientRequest::GetXPosts {
                    x_user_id: Some(295_218_901),
                    limit: Some(20),
                },
            },
            expected_hex: "0406030102d5ae9811011400",
        },
        GoldenCase::Client {
            name: "client_list_x_selections",
            frame: ClientFrame {
                id: 7,
                request: ClientRequest::ListXSelections,
            },
            expected_hex: "040704",
        },
        GoldenCase::Client {
            name: "client_add_x_selection",
            frame: ClientFrame {
                id: 8,
                request: ClientRequest::AddXSelection {
                    x_user_id: 295_218_901,
                },
            },
            expected_hex: "04080502d5ae9811",
        },
        GoldenCase::Client {
            name: "client_remove_x_selection",
            frame: ClientFrame {
                id: 9,
                request: ClientRequest::RemoveXSelection {
                    x_user_id: 295_218_901,
                },
            },
            expected_hex: "04090602d5ae9811",
        },
        GoldenCase::Client {
            name: "client_list_wallet_selections_eth",
            frame: ClientFrame {
                id: 10,
                request: ClientRequest::ListWalletSelections {
                    chain: WalletChain::Ethereum,
                },
            },
            expected_hex: "040a0700",
        },
        GoldenCase::Client {
            name: "client_list_wallet_selections_sol",
            frame: ClientFrame {
                id: 11,
                request: ClientRequest::ListWalletSelections {
                    chain: WalletChain::Solana,
                },
            },
            expected_hex: "040b0701",
        },
        GoldenCase::Client {
            name: "client_add_wallet_selection",
            frame: ClientFrame {
                id: 12,
                request: ClientRequest::AddWalletSelection {
                    chain: WalletChain::Ethereum,
                    address: "0x000000000000000000000000000000000000dead".to_owned(),
                },
            },
            expected_hex: "040c08002a307830303030303030303030303030303030303030303030303030303030303030303030303064656164",
        },
        GoldenCase::Client {
            name: "client_remove_wallet_selection",
            frame: ClientFrame {
                id: 13,
                request: ClientRequest::RemoveWalletSelection {
                    chain: WalletChain::Solana,
                    address: "So11111111111111111111111111111111111111112".to_owned(),
                },
            },
            expected_hex: "040d09012b536f3131313131313131313131313131313131313131313131313131313131313131313131313131313132",
        },
        GoldenCase::Client {
            name: "client_get_economic_calendar_range",
            frame: ClientFrame {
                id: 14,
                request: ClientRequest::GetEconomicCalendarRange {
                    from: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 14,
                    },
                    to: CalendarDate {
                        year: 2026,
                        month: 12,
                        day: 20,
                    },
                },
            },
            expected_hex: "040e0aea070c0eea070c14",
        },
        GoldenCase::Client {
            name: "client_get_economic_calendar_detail",
            frame: ClientFrame {
                id: 15,
                request: ClientRequest::GetEconomicCalendarDetail {
                    event_id: "ev-us-pce-20261219".to_owned(),
                    series_id: Some("us-core-pce".to_owned()),
                    history_limit: Some(36),
                },
            },
            expected_hex: "040f0b1265762d75732d7063652d3230323631323139010b75732d636f72652d706365012400",
        },
        GoldenCase::Server {
            name: "server_session_state_free_providers_1",
            frame: ServerFrame::SessionState(SessionState {
                identity: AccountIdentity {
                    user_id: "usr_01".to_owned(),
                    display_name: "Alice".to_owned(),
                    plan: PlanCode::Free,
                    identities: vec![
                        LinkedIdentity {
                            provider: OAuthProvider::Google,
                            display_handle: Some("alice@example.com".to_owned()),
                        },
                        LinkedIdentity {
                            provider: OAuthProvider::GitHub,
                            display_handle: Some("alice".to_owned()),
                        },
                        LinkedIdentity {
                            provider: OAuthProvider::Microsoft,
                            display_handle: None,
                        },
                    ],
                },
                features: PlanFeatures {
                    news: true,
                    crypto_etf: false,
                    economic_calendar: false,
                    fear_and_greed: true,
                    pentagon_pizza_index: false,
                    shipping_chokepoints: false,
                    market_indices: 5,
                    ethereum_wallet: 1,
                    solana_wallet: 1,
                    x_feed: 3,
                },
                next_change_at_ms: Some(1_800_000_000_000),
                revision: 1,
            }),
            expected_hex: "00067573725f303105416c69636500034e031105616c696365406578616d706c652e636f6d616c6963650100000100000405040104010403010000505c18a30100000601",
        },
        GoldenCase::Server {
            name: "server_session_state_plus_providers_2",
            frame: ServerFrame::SessionState(SessionState {
                identity: AccountIdentity {
                    user_id: "usr_02".to_owned(),
                    display_name: "Bob".to_owned(),
                    plan: PlanCode::Plus,
                    identities: vec![
                        LinkedIdentity {
                            provider: OAuthProvider::Telegram,
                            display_handle: Some("@bob".to_owned()),
                        },
                        LinkedIdentity {
                            provider: OAuthProvider::Discord,
                            display_handle: Some("bob#0001".to_owned()),
                        },
                        LinkedIdentity {
                            provider: OAuthProvider::X,
                            display_handle: Some("@bob_x".to_owned()),
                        },
                    ],
                },
                features: features_all,
                next_change_at_ms: None,
                revision: 42,
            }),
            expected_hex: "00067573725f303203426f620103cf0702840640626f62626f62233030303140626f625f7801010101010104320464046404c800062a",
        },
        GoldenCase::Server {
            name: "server_session_state_pro",
            frame: ServerFrame::SessionState(SessionState {
                identity: AccountIdentity {
                    user_id: "usr_03".to_owned(),
                    display_name: "Carol".to_owned(),
                    plan: PlanCode::Pro,
                    identities: vec![],
                },
                features: features_all,
                next_change_at_ms: Some(1_900_000_000_000),
                revision: 99,
            }),
            expected_hex: "00067573725f3033054361726f6c020001010101010104320464046404c801000038d360ba0100000663",
        },
        GoldenCase::Server {
            name: "server_auth_challenge",
            frame: ServerFrame::AuthChallenge {
                nonce: "0123456789abcdef0123456789abcdef".to_owned(),
                expires_at_ms: 1_750_000_060_000,
            },
            expected_hex: "032030313233343536373839616263646566303132333435363738396162636465660060c6217497010000",
        },
        GoldenCase::Server {
            name: "server_response_ack",
            frame: ServerFrame::Response {
                id: 1,
                result: Ok(ResponsePayload::Ack),
            },
            expected_hex: "0104010000",
        },
        GoldenCase::Server {
            name: "server_response_subscriptions_ack",
            frame: ServerFrame::Response {
                id: 2,
                result: Ok(ResponsePayload::SubscriptionsAck {
                    accepted: vec![Topic::News, Topic::MarketIndex("SPX".to_owned())],
                    rejected: vec![RejectedTopic {
                        topic: Topic::XFeed,
                        error: ErrorCode::FeatureNotEntitled,
                    }],
                }),
            },
            expected_hex: "0104020001022003535058010a02",
        },
        GoldenCase::Server {
            name: "server_response_x_users",
            frame: ServerFrame::Response {
                id: 3,
                result: Ok(ResponsePayload::XUsers(vec![profile_1.clone()])),
            },
            expected_hex: "01040300020102d5ae981107766974616c696b0f766974616c696b20646973706c61792368747470733a2f2f63646e2e6578616d706c652e636f6d2f766974616c696b2e706e670106030e4d6163726f20262063727970746f040429067800",
        },
        GoldenCase::Server {
            name: "server_response_x_posts",
            frame: ServerFrame::Response {
                id: 4,
                result: Ok(ResponsePayload::XPosts(XPostsBatch {
                    posts: vec![XPost {
                        content: sample_post_content(101, 295_218_901),
                        reference: Some(XPostReference::Quote(sample_post_content(99, 44_196_397))),
                    }],
                    profiles: vec![profile_1.clone(), profile_2.clone()],
                })),
            },
            expected_hex: "01040400030106650000dc20749701000002d5ae981102080b4c6f6f6b206174206578616d706c652e636f6d021368747470733a2f2f6578616d706c652e636f6d03151d68747470733a2f2f63646e2e6578616d706c652e636f6d2f312e6a70670280070238041d68747470733a2f2f63646e2e6578616d706c652e636f6d2f762e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f742e6a706702000502d0021d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6a706702e001026801010106630000dc207497010000022d62a20202080b4c6f6f6b206174206578616d706c652e636f6d021368747470733a2f2f6578616d706c652e636f6d03151d68747470733a2f2f63646e2e6578616d706c652e636f6d2f312e6a70670280070238041d68747470733a2f2f63646e2e6578616d706c652e636f6d2f762e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f742e6a706702000502d0021d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6a706702e0010268010202d5ae98112d62a2020708766974616c696b656c6f6e6d75736b0f10766974616c696b20646973706c6179656c6f6e6d75736b20646973706c6179232468747470733a2f2f63646e2e6578616d706c652e636f6d2f766974616c696b2e706e6768747470733a2f2f63646e2e6578616d706c652e636f6d2f656c6f6e6d75736b2e706e67030603030e0e4d6163726f20262063727970746f4d6163726f20262063727970746f040429042906787800",
        },
        GoldenCase::Server {
            name: "server_response_x_selections",
            frame: ServerFrame::Response {
                id: 5,
                result: Ok(ResponsePayload::XSelections(vec![
                    XSelection {
                        x_user_id: 295_218_901,
                        status: XSelectionStatus::Active,
                        created_at_ms: 1_750_000_000_000,
                        updated_at_ms: 1_750_000_001_000,
                        profile: Some(profile_1.clone()),
                    },
                    XSelection {
                        x_user_id: 44_196_397,
                        status: XSelectionStatus::Pending,
                        created_at_ms: 1_750_000_002_000,
                        updated_at_ms: 1_750_000_002_000,
                        profile: None,
                    },
                    XSelection {
                        x_user_id: 12_345,
                        status: XSelectionStatus::Paused,
                        created_at_ms: 1_750_000_003_000,
                        updated_at_ms: 1_750_000_004_000,
                        profile: None,
                    },
                ])),
            },
            expected_hex: "01040500040302d5ae98112d62a20239300000130000dc207497010000d0e3207497010000b8e720749701000000e8df207497010000d0e3207497010000a0eb2074970100000102d5ae981107766974616c696b0f766974616c696b20646973706c61792368747470733a2f2f63646e2e6578616d706c652e636f6d2f766974616c696b2e706e670106030e4d6163726f20262063727970746f040429067800",
        },
        GoldenCase::Server {
            name: "server_response_wallet_selections",
            frame: ServerFrame::Response {
                id: 6,
                result: Ok(ResponsePayload::WalletSelections(vec![WalletSelection {
                    address: "0x000000000000000000000000000000000000dead".to_owned(),
                    created_at_ms: 1_750_000_000_000,
                }])),
            },
            expected_hex: "0104060005012a3078303030303030303030303030303030303030303030303030303030303030303030303030646561640000dc207497010000",
        },
        GoldenCase::Server {
            name: "server_response_economic_calendar_range",
            frame: ServerFrame::Response {
                id: 7,
                result: Ok(ResponsePayload::EconomicCalendarRange(
                    EconomicCalendarRange {
                        from: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 14,
                        },
                        to: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 20,
                        },
                        events: vec![CalendarEvent {
                            event_id: "ev-us-pce-20261219".to_owned(),
                            series_id: Some("us-core-pce".to_owned()),
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            seconds_of_day: Some(45_000),
                            country_code: "US".to_owned(),
                            currency: Some("USD".to_owned()),
                            category: CalendarCategory::Inflation,
                            name: "Core PCE".to_owned(),
                            importance: CalendarImportance::High,
                            reference: Some("Nov".to_owned()),
                            actual: Some(CalendarMetricValue {
                                display: "2.8%".to_owned(),
                                numeric: Some(2.8),
                                unit: Some("%".to_owned()),
                            }),
                            forecast: Some(CalendarMetricValue {
                                display: "2.9%".to_owned(),
                                numeric: Some(2.9),
                                unit: Some("%".to_owned()),
                            }),
                            previous: Some(CalendarMetricValue {
                                display: "2.8%".to_owned(),
                                numeric: Some(2.8),
                                unit: Some("%".to_owned()),
                            }),
                            revised_previous: None,
                            polarity: CalendarPolarity::LowerIsStronger,
                        }],
                        fetched_at_ms: 1_750_000_004_500,
                    },
                )),
            },
            expected_hex: "0104070006ea070c0eea070c14011265762d75732d7063652d3230323631323139010b75732d636f72652d706365ea070c130102c8af02555301035553440208436f7265205043450301034e6f760104322e3825010066666666666606400101250104322e3925010033333333333307400101250104322e38250100666666666666064001012500020094ed207497010000",
        },
        GoldenCase::Server {
            name: "server_response_economic_calendar_detail",
            frame: ServerFrame::Response {
                id: 8,
                result: Ok(ResponsePayload::EconomicCalendarDetail(
                    EconomicCalendarDetail {
                        event_id: "ev-us-pce-20261219".to_owned(),
                        series_id: Some("us-core-pce".to_owned()),
                        description: Some("Personal Consumption Expenditures".to_owned()),
                        source: Some("BEA".to_owned()),
                        source_url: Some("https://www.bea.gov".to_owned()),
                        history: vec![CalendarHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 11,
                                day: 27,
                            },
                            reference: Some("Oct".to_owned()),
                            actual: Some(CalendarMetricValue {
                                display: "2.8%".to_owned(),
                                numeric: Some(2.8),
                                unit: Some("%".to_owned()),
                            }),
                            forecast: Some(CalendarMetricValue {
                                display: "2.8%".to_owned(),
                                numeric: Some(2.8),
                                unit: Some("%".to_owned()),
                            }),
                            previous: Some(CalendarMetricValue {
                                display: "2.7%".to_owned(),
                                numeric: Some(2.7),
                                unit: Some("%".to_owned()),
                            }),
                        }],
                    },
                )),
            },
            expected_hex: "01040800071265762d75732d7063652d3230323631323139010b75732d636f72652d7063650121506572736f6e616c20436f6e73756d7074696f6e20457870656e646974757265730103424541011368747470733a2f2f7777772e6265612e676f7601ea070b1b01034f63740104322e3825010066666666666606400101250104322e3825010066666666666606400101250104322e372501009a99999999990540010125",
        },
    ];

    let errors = [
        (
            "server_err_unauthorized",
            ErrorCode::Unauthorized,
            "0104640100",
        ),
        (
            "server_err_invalid_input",
            ErrorCode::InvalidInput,
            "0104650101",
        ),
        (
            "server_err_feature_not_entitled",
            ErrorCode::FeatureNotEntitled,
            "0104660102",
        ),
        (
            "server_err_quota_exceeded",
            ErrorCode::QuotaExceeded,
            "0104670103",
        ),
        ("server_err_not_found", ErrorCode::NotFound, "0104680104"),
        ("server_err_conflict", ErrorCode::Conflict, "0104690105"),
        (
            "server_err_rate_limited",
            ErrorCode::RateLimited,
            "01046a0106",
        ),
        (
            "server_err_upstream_unavailable",
            ErrorCode::UpstreamUnavailable,
            "01046b0107",
        ),
        ("server_err_timeout", ErrorCode::Timeout, "01046c0108"),
        ("server_err_internal", ErrorCode::Internal, "01046d0109"),
    ];
    for (idx, (name, error, hex)) in errors.into_iter().enumerate() {
        cases.push(GoldenCase::Server {
            name,
            frame: ServerFrame::Response {
                id: 100 + idx as u32,
                result: Err(error),
            },
            expected_hex: hex,
        });
    }

    let disconnects = [
        (
            "server_disc_device_replaced",
            DisconnectReason::DeviceReplaced,
            "0400",
        ),
        (
            "server_disc_refresh_token_reuse",
            DisconnectReason::RefreshTokenReuse,
            "0401",
        ),
        (
            "server_disc_user_revoked",
            DisconnectReason::UserRevoked,
            "0402",
        ),
        (
            "server_disc_user_disabled",
            DisconnectReason::UserDisabled,
            "0403",
        ),
        (
            "server_disc_token_expired",
            DisconnectReason::TokenExpired,
            "0404",
        ),
        (
            "server_disc_slow_client",
            DisconnectReason::SlowClient,
            "0405",
        ),
        (
            "server_disc_server_shutdown",
            DisconnectReason::ServerShutdown,
            "0406",
        ),
        (
            "server_disc_protocol_error",
            DisconnectReason::ProtocolError,
            "0407",
        ),
    ];
    for (name, reason, hex) in disconnects {
        cases.push(GoldenCase::Server {
            name,
            frame: ServerFrame::Disconnected(reason),
            expected_hex: hex,
        });
    }

    cases.extend([
        GoldenCase::Server {
            name: "push_news_snapshot_empty",
            frame: ServerFrame::Push(PushEvent::News(NewsEvent::Snapshot(vec![]))),
            expected_hex: "02000000",
        },
        GoldenCase::Server {
            name: "push_news_item_telegram_crypto",
            frame: ServerFrame::Push(PushEvent::News(NewsEvent::Item(NewsItem {
                id: "tg-42".to_owned(),
                kind: NewsKind::Crypto,
                source: NewsSource::Telegram,
                channel: Some("theblockbeats".to_owned()),
                title: Some("ETF Inflow".to_owned()),
                content: "BTC ETF +$123.45M".to_owned(),
                url: Some("https://t.me/theblockbeats/42".to_owned()),
                published_at_ms: 1_750_000_000_000,
            }))),
            expected_hex: "0200010574672d34320100010d746865626c6f636b6265617473010a45544620496e666c6f771142544320455446202b243132332e34354d011d68747470733a2f2f742e6d652f746865626c6f636b62656174732f34320000dc207497010000",
        },
        GoldenCase::Server {
            name: "push_news_item_fj_political",
            frame: ServerFrame::Push(PushEvent::News(NewsEvent::Item(NewsItem {
                id: "fj-99".to_owned(),
                kind: NewsKind::Political,
                source: NewsSource::FinancialJuice,
                channel: None,
                title: None,
                content: "Policy statement".to_owned(),
                url: None,
                published_at_ms: 1_750_000_001_000,
            }))),
            expected_hex: "02000105666a2d39390201000010506f6c6963792073746174656d656e740000e8df207497010000",
        },
        GoldenCase::Server {
            name: "push_market_indices_catalog",
            frame: ServerFrame::Push(PushEvent::MarketIndicesCatalog(MarketIndicesCatalog {
                revision: 7,
                categories: vec![MarketIndexCategory {
                    code: "us".to_owned(),
                    name: LocalizedLabel {
                        en: "US".to_owned(),
                        zh: "美股".to_owned(),
                    },
                }],
                indices: vec![MarketIndexDefinition {
                    code: "SPX".to_owned(),
                    category: "us".to_owned(),
                    name: LocalizedLabel {
                        en: "S&P 500".to_owned(),
                        zh: "标普500".to_owned(),
                    },
                    asset_class: MarketIndexAssetClass::EquityIndex,
                    price_decimals: 2,
                    market_id: Some("XNYS".to_owned()),
                    currency: Some("USD".to_owned()),
                    featured: true,
                }],
            })),
            expected_hex: "020106070102757302555306e7be8ee882a10103535058027573075326502035303009e6a087e699ae35303000020104584e5953010355534401",
        },
        GoldenCase::Server {
            name: "push_market_index_quote",
            frame: ServerFrame::Push(PushEvent::MarketIndexQuote(MarketIndexQuote {
                code: "EURUSD".to_owned(),
                last_price: 1.0842,
                open_price: 1.0870,
                high_price: 1.0891,
                low_price: 1.0825,
                prev_close_price: 1.0869,
                change_pct: -0.2531,
                is_trading: true,
                timestamp_ms: 1_750_000_002_000,
            })),
            expected_hex: "02020645555255534400d42b6519e258f13f003108ac1c5a64f13f00772d211ff46cf13f0052b81e85eb51f13f00c05b2041f163f13f00c286a757ca32d0bf0100d0e3207497010000",
        },
        GoldenCase::Server {
            name: "push_crypto_etf",
            frame: ServerFrame::Push(PushEvent::CryptoEtf(CryptoEtfSnapshot {
                assets: vec![
                    EtfAssetTable {
                        asset: EtfAsset::Btc,
                        tickers: vec!["IBIT".to_owned(), "FBTC".to_owned(), "GBTC".to_owned()],
                        rows: vec![EtfFlowRow {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            values: vec![Some(123.45), Some(-45.2), None],
                            total: Some(78.25),
                        }],
                    },
                    EtfAssetTable {
                        asset: EtfAsset::Eth,
                        tickers: vec!["ETHA".to_owned()],
                        rows: vec![],
                    },
                    EtfAssetTable {
                        asset: EtfAsset::Sol,
                        tickers: vec!["BSOL".to_owned()],
                        rows: vec![],
                    },
                    EtfAssetTable {
                        asset: EtfAsset::Hype,
                        tickers: vec!["BHYP".to_owned()],
                        rows: vec![],
                    },
                ],
                updated_at_ms: 1_750_000_003_000,
            })),
            expected_hex: "020304e406570904004942495446425443474254434554484142534f4c424859500a01ea070c13030300cdccccccccdc5e409a999999999946c00100000000000090534000b8e7207497010000",
        },
        GoldenCase::Server {
            name: "push_economic_calendar",
            frame: ServerFrame::Push(PushEvent::EconomicCalendar(EconomicCalendarSnapshot {
                window_start: CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 14,
                },
                window_end: CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 20,
                },
                events: vec![
                    CalendarEvent {
                        event_id: "ev-eu-ecb-20261219".to_owned(),
                        series_id: None,
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        seconds_of_day: None,
                        country_code: "EU".to_owned(),
                        currency: Some("EUR".to_owned()),
                        category: CalendarCategory::CentralBank,
                        name: "ECB Bulletin".to_owned(),
                        importance: CalendarImportance::Unspecified,
                        reference: None,
                        actual: None,
                        forecast: None,
                        previous: None,
                        revised_previous: None,
                        polarity: CalendarPolarity::Neutral,
                    },
                    CalendarEvent {
                        event_id: "ev-us-pce-20261219".to_owned(),
                        series_id: Some("us-core-pce".to_owned()),
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        seconds_of_day: Some(45_000),
                        country_code: "US".to_owned(),
                        currency: Some("USD".to_owned()),
                        category: CalendarCategory::Inflation,
                        name: "Core PCE".to_owned(),
                        importance: CalendarImportance::High,
                        reference: Some("Nov".to_owned()),
                        actual: Some(CalendarMetricValue {
                            display: "2.8%".to_owned(),
                            numeric: Some(2.8),
                            unit: Some("%".to_owned()),
                        }),
                        forecast: Some(CalendarMetricValue {
                            display: "2.9%".to_owned(),
                            numeric: Some(2.9),
                            unit: Some("%".to_owned()),
                        }),
                        previous: Some(CalendarMetricValue {
                            display: "2.8%".to_owned(),
                            numeric: Some(2.8),
                            unit: Some("%".to_owned()),
                        }),
                        revised_previous: Some(CalendarMetricValue {
                            display: "2.7%".to_owned(),
                            numeric: Some(2.7),
                            unit: Some("%".to_owned()),
                        }),
                        polarity: CalendarPolarity::LowerIsStronger,
                    },
                ],
                updated_at_ms: 1_750_000_004_000,
            })),
            expected_hex: "0204ea070c0eea070c1402121265762d65752d6563622d323032363132313965762d75732d7063652d3230323631323139020b75732d636f72652d70636500ea07ea070c0c13130202c8af020245555553030303455552555344210c084543422042756c6c6574696e436f7265205043450c02034e6f760204322e3825010066666666666606400101250204322e3925010033333333333307400101250204322e3825010066666666666606400101250204322e372501009a999999999905400101250600a0eb207497010000",
        },
        GoldenCase::Server {
            name: "push_fear_and_greed_empty",
            frame: ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
                crypto: None,
                us_stocks: None,
                updated_at_ms: 1_750_000_005_000,
            })),
            expected_hex: "020500000088ef207497010000",
        },
        GoldenCase::Server {
            name: "push_fear_and_greed_crypto_only",
            frame: ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    current_score_bps: 6425,
                    history: vec![
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 18,
                            },
                            score_bps: 6100,
                        },
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            score_bps: 6425,
                        },
                    ],
                    updated_at_ms: 1_750_000_006_000,
                }),
                us_stocks: None,
                updated_at_ms: 1_750_000_006_000,
            })),
            expected_hex: "02050119190200ea07ea070c0c121300d41719190070f3207497010000000070f3207497010000",
        },
        GoldenCase::Server {
            name: "push_fear_and_greed_us_stocks_only",
            frame: ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    current_score_bps: 4850,
                    history: vec![
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 18,
                            },
                            score_bps: 4510,
                        },
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            score_bps: 4850,
                        },
                    ],
                    indicators: vec![
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::MarketMomentumSp500,
                            current_score_bps: 5200,
                            latest_value: Some(5980.25),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 5980.25,
                                reference: Some(5810.5),
                            }],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::StockPriceStrength,
                            current_score_bps: 4900,
                            latest_value: Some(1.25),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 1.25,
                                reference: None,
                            }],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::StockPriceBreadth,
                            current_score_bps: 4700,
                            latest_value: Some(820.0),
                            history: vec![],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::PutCallOptions,
                            current_score_bps: 4300,
                            latest_value: Some(0.88),
                            history: vec![],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::MarketVolatilityVix,
                            current_score_bps: 5100,
                            latest_value: Some(18.4),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 18.4,
                                reference: Some(17.9),
                            }],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::SafeHavenDemand,
                            current_score_bps: 4600,
                            latest_value: Some(-0.75),
                            history: vec![],
                            updated_at_ms: 1_750_000_007_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::JunkBondDemand,
                            current_score_bps: 5150,
                            latest_value: None,
                            history: vec![],
                            updated_at_ms: 1_750_000_007_000,
                        },
                    ],
                    updated_at_ms: 1_750_000_007_000,
                }),
                updated_at_ms: 1_750_000_007_000,
            })),
            expected_hex: "02050001f2120200ea07ea070c0c1213009e11f212071032540600501424135c12cc10ec13f8111e143f0000000000405cb740000000000000f43f0000000000a08940295c8fc2f528ec3f6666666666663240000000000000e8bf0a1300ea07ea07ea0702cc0c001313130000000000405cb740000000000000f43f666666666666324005000000000080b2b6406666666666e631400558f72074970100000a000058f72074970100000058f7207497010000",
        },
        GoldenCase::Server {
            name: "push_fear_and_greed_dual_market_full",
            frame: ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    current_score_bps: 7450,
                    history: vec![
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 18,
                            },
                            score_bps: 7100,
                        },
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            score_bps: 7450,
                        },
                    ],
                    updated_at_ms: 1_750_000_008_000,
                }),
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    current_score_bps: 4850,
                    history: vec![
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 18,
                            },
                            score_bps: 4510,
                        },
                        FearAndGreedHistoryPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            score_bps: 4850,
                        },
                    ],
                    indicators: vec![
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::MarketMomentumSp500,
                            current_score_bps: 5200,
                            latest_value: Some(5980.25),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 5980.25,
                                reference: Some(5810.5),
                            }],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::StockPriceStrength,
                            current_score_bps: 4900,
                            latest_value: Some(1.25),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 1.25,
                                reference: None,
                            }],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::StockPriceBreadth,
                            current_score_bps: 4700,
                            latest_value: Some(820.0),
                            history: vec![],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::PutCallOptions,
                            current_score_bps: 4300,
                            latest_value: Some(0.88),
                            history: vec![],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::MarketVolatilityVix,
                            current_score_bps: 5100,
                            latest_value: Some(18.4),
                            history: vec![CnnIndicatorPoint {
                                date: CalendarDate {
                                    year: 2026,
                                    month: 12,
                                    day: 19,
                                },
                                value: 18.4,
                                reference: Some(17.9),
                            }],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::SafeHavenDemand,
                            current_score_bps: 4600,
                            latest_value: Some(-0.75),
                            history: vec![],
                            updated_at_ms: 1_750_000_008_000,
                        },
                        CnnIndicatorSeries {
                            kind: CnnIndicatorKind::JunkBondDemand,
                            current_score_bps: 5150,
                            latest_value: None,
                            history: vec![],
                            updated_at_ms: 1_750_000_008_000,
                        },
                    ],
                    updated_at_ms: 1_750_000_008_000,
                }),
                updated_at_ms: 1_750_000_008_000,
            })),
            expected_hex: "0205011a1d0200ea07ea070c0c121300bc1b1a1d0040fb20749701000001f2120200ea07ea070c0c1213009e11f212071032540600501424135c12cc10ec13f8111e143f0000000000405cb740000000000000f43f0000000000a08940295c8fc2f528ec3f6666666666663240000000000000e8bf0a1300ea07ea07ea0702cc0c001313130000000000405cb740000000000000f43f666666666666324005000000000080b2b6406666666666e631400540fb2074970100000a000040fb2074970100000040fb207497010000",
        },
        GoldenCase::Server {
            name: "push_pentagon_pizza_index",
            frame: ServerFrame::Push(PushEvent::PentagonPizzaIndex(PentagonPizzaIndexSnapshot {
                defcon_level: 3,
                observed_at_ms: 1_750_000_006_500,
                updated_at_ms: 1_750_000_007_000,
            })),
            expected_hex: "0206030064f52074970100000058f7207497010000",
        },
        GoldenCase::Server {
            name: "push_shipping_chokepoints_delta",
            frame: ServerFrame::Push(PushEvent::ShippingChokepoints(ShippingUpdate {
                area: ShippingArea::Hormuz,
                epoch: 2,
                seq: 5,
                base_seq: 4,
                keyframe: false,
                ships: vec![ShippingShip {
                    mmsi: 211_234_567,
                    name: "PACIFIC STAR".to_owned(),
                    ship_type: 80,
                    flag: Some("SG".to_owned()),
                    destination: Some("FUJAIRAH".to_owned()),
                    imo: Some(9_123_456),
                    callsign: Some("9V12".to_owned()),
                    length_m: Some(250),
                    width_m: Some(44),
                    static_updated_at_ms: 1_750_000_000_000,
                }],
                positions: vec![ShippingPosition {
                    mmsi: 211_234_567,
                    lat_microdeg: -25_123_456,
                    lon_microdeg: -47_802_000,
                    heading: None,
                    updated_at_ms: 1_750_000_008_000,
                }],
                removed: vec![200_000_001],
                timestamp_ms: 1_750_000_008_000,
            })),
            expected_hex: "0207060206050604000100072f970c0c5041434946494320535441525001025347010846554a4149524148010080368b0001043956313201fa00012c000000dc2074970100000100072f970c0080a580fe00709926fd000040fb207497010000010001c2eb0b0040fb207497010000",
        },
        GoldenCase::Server {
            name: "push_wallet_transfer_eth",
            frame: ServerFrame::Push(PushEvent::WalletTransfer(WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "evt-eth-1".to_owned(),
                tx_hash: "0xabc123".to_owned(),
                from_address: None,
                to_address: Some("0x000000000000000000000000000000000000dead".to_owned()),
                amount: "1000.5".to_owned(),
                token_symbol: "ETH".to_owned(),
                token_address: None,
                token_decimals: Some(18),
                asset_kind: WalletAssetKind::Native,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1_750_000_009_000,
            })),
            expected_hex: "020800096576742d6574682d3108307861626331323300012a30783030303030303030303030303030303030303030303030303030303030303030303030306465616406313030302e35034554480001120000000028ff207497010000",
        },
        GoldenCase::Server {
            name: "push_wallet_transfer_sol",
            frame: ServerFrame::Push(PushEvent::WalletTransfer(WalletTransfer {
                chain: WalletChain::Solana,
                event_id: "evt-sol-1".to_owned(),
                tx_hash: "5xyz987".to_owned(),
                from_address: Some("So11111111111111111111111111111111111111112".to_owned()),
                to_address: None,
                amount: "42.0".to_owned(),
                token_symbol: "SOL".to_owned(),
                token_address: None,
                token_decimals: Some(9),
                asset_kind: WalletAssetKind::Native,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(6300.0),
                timestamp_ms: 1_750_000_010_000,
            })),
            expected_hex: "020801096576742d736f6c2d31073578797a393837012b536f3131313131313131313131313131313131313131313131313131313131313131313131313131313132000434322e3003534f4c0001090000010000000000009cb840001003217497010000",
        },
        GoldenCase::Server {
            name: "push_wallet_transfer_eth_erc20_swap",
            frame: ServerFrame::Push(PushEvent::WalletTransfer(WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "evt-eth-swap-1".to_owned(),
                tx_hash: "0xdef456".to_owned(),
                from_address: Some("0x1111111111111111111111111111111111111111".to_owned()),
                to_address: Some("0x2222222222222222222222222222222222222222".to_owned()),
                amount: "1250.75".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".to_owned()),
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Swap,
                usd_value: Some(1250.75),
                timestamp_ms: 1_750_000_011_000,
            })),
            expected_hex: "0208000e6576742d6574682d737761702d31083078646566343536012a307831313131313131313131313131313131313131313131313131313131313131313131313131313131012a30783232323232323232323232323232323232323232323232323232323232323232323232323232323207313235302e37350455534443012a30786130623836393931633632313862333663316431396434613265396562306365333630366562343801060101010000000000008b934000f806217497010000",
        },
        GoldenCase::Server {
            name: "push_wallet_transfer_sol_spl_mint",
            frame: ServerFrame::Push(PushEvent::WalletTransfer(WalletTransfer {
                chain: WalletChain::Solana,
                event_id: "evt-sol-mint-1".to_owned(),
                tx_hash: "4mint789".to_owned(),
                from_address: None,
                to_address: Some("So11111111111111111111111111111111111111112".to_owned()),
                amount: "500.0".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned()),
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Spl,
                tx_kind: WalletTxKind::Mint,
                usd_value: None,
                timestamp_ms: 1_750_000_012_000,
            })),
            expected_hex: "0208010e6576742d736f6c2d6d696e742d3108346d696e7437383900012b536f3131313131313131313131313131313131313131313131313131313131313131313131313131313132053530302e300455534443012c45506a465764643541756671535371654d32714e31787a7962617043384734774547476b5a77795444743176010602020000e00a217497010000",
        },
        GoldenCase::Server {
            name: "push_x_feed_profile",
            frame: ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(profile_1.clone()))),
            expected_hex: "02090002d5ae981107766974616c696b0f766974616c696b20646973706c61792368747470733a2f2f63646e2e6578616d706c652e636f6d2f766974616c696b2e706e670106030e4d6163726f20262063727970746f040429067800",
        },
        GoldenCase::Server {
            name: "push_x_feed_post_two_layer_repost_quote",
            frame: ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
                post: XPost {
                    content: sample_post_content(300, 295_218_901),
                    reference: Some(XPostReference::Repost(XRepostedPost {
                        content: sample_post_content(200, 44_196_397),
                        quote: Some(sample_post_content(100, 295_218_901)),
                    })),
                },
                profiles: vec![profile_1, profile_2],
            })),
            expected_hex: "020901042c010000dc20749701000002d5ae981102080b4c6f6f6b206174206578616d706c652e636f6d021368747470733a2f2f6578616d706c652e636f6d03151d68747470733a2f2f63646e2e6578616d706c652e636f6d2f312e6a70670280070238041d68747470733a2f2f63646e2e6578616d706c652e636f6d2f762e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f742e6a706702000502d0021d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6a706702e001026801010006c80000dc207497010000022d62a20202080b4c6f6f6b206174206578616d706c652e636f6d021368747470733a2f2f6578616d706c652e636f6d03151d68747470733a2f2f63646e2e6578616d706c652e636f6d2f312e6a70670280070238041d68747470733a2f2f63646e2e6578616d706c652e636f6d2f762e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f742e6a706702000502d0021d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6a706702e0010268010106640000dc20749701000002d5ae981102080b4c6f6f6b206174206578616d706c652e636f6d021368747470733a2f2f6578616d706c652e636f6d03151d68747470733a2f2f63646e2e6578616d706c652e636f6d2f312e6a70670280070238041d68747470733a2f2f63646e2e6578616d706c652e636f6d2f762e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f742e6a706702000502d0021d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6d70341d68747470733a2f2f63646e2e6578616d706c652e636f6d2f672e6a706702e0010268010202d5ae98112d62a2020708766974616c696b656c6f6e6d75736b0f10766974616c696b20646973706c6179656c6f6e6d75736b20646973706c6179232468747470733a2f2f63646e2e6578616d706c652e636f6d2f766974616c696b2e706e6768747470733a2f2f63646e2e6578616d706c652e636f6d2f656c6f6e6d75736b2e706e67030603030e0e4d6163726f20262063727970746f4d6163726f20262063727970746f040429042906787800",
        },
        GoldenCase::Server {
            name: "server_push_market_index_intraday",
            frame: ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: 5820.0,
                is_previous_session: false,
                points: vec![
                    MarketIndexIntradayPoint {
                        timestamp_ms: 1_750_000_080_000,
                        price: 5835.25,
                    },
                    MarketIndexIntradayPoint {
                        timestamp_ms: 1_750_000_200_000,
                        price: 5842.5,
                    },
                ],
            })),
            expected_hex: "020a03535058000000000000bcb640000200801422749701000040e9237497010000000000000040cbb6400000000080d2b640",
        },
    ]);

    cases
}

#[test]
fn golden_v1_vectors_match_byte_for_byte_and_round_trip() {
    let cases = golden_v1_cases();
    assert_eq!(cases.len(), 65);
    let mut buf = bitcode::Buffer::new();

    for case in cases {
        match case {
            GoldenCase::Client {
                name,
                frame,
                expected_hex,
            } => {
                let expected_bytes = const_hex::decode(expected_hex).unwrap();
                let encoded = encode_client_frame_into(&frame, &mut buf).unwrap();
                assert_eq!(encoded.as_ref(), expected_bytes.as_slice(), "case {name}");
                let decoded = decode_client_frame_with(&encoded, &mut buf).unwrap();
                assert_eq!(decoded, frame, "roundtrip {name}");
            }
            GoldenCase::Server {
                name,
                frame,
                expected_hex,
            } => {
                validate_server_frame_bounds(&frame).unwrap();
                let expected_bytes = const_hex::decode(expected_hex).unwrap();
                let encoded = encode_server_frame_into(&frame, &mut buf);
                assert_eq!(encoded.as_ref(), expected_bytes.as_slice(), "case {name}");
                let decoded = decode_server_frame_with(&encoded, &mut buf).unwrap();
                assert_eq!(decoded, frame, "roundtrip {name}");
            }
        }
    }
}
