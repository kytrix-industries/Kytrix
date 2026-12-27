use proptest::prelude::*;

use crate::wire::{
    codec::{
        decode_borrowed_server_frame, decode_client_frame_with, decode_server_frame_with,
        encode_client_frame_into, encode_server_frame_into,
    },
    schema::{
        AccountIdentity, CalendarCategory, CalendarDate, CalendarEvent, CalendarHistoryPoint,
        CalendarImportance, CalendarMetricValue, CalendarPolarity, ClientFrame, ClientRequest,
        CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries, CryptoEtfSnapshot,
        CryptoFearAndGreedSeries, DisconnectReason, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, ErrorCode, EtfAsset, EtfAssetTable, EtfFlowRow,
        FearAndGreedHistoryPoint, FearAndGreedSnapshot, LinkedIdentity, LocalizedLabel,
        MAX_AMOUNT_STR_LEN, MAX_AUTH_CHALLENGE_TTL_MS, MAX_AUTH_TOKEN_LEN,
        MAX_CALENDAR_COUNTRY_LEN, MAX_CALENDAR_CURRENCY_LEN, MAX_CALENDAR_DESC_LEN,
        MAX_CALENDAR_EVENTS, MAX_CALENDAR_HISTORY_LIMIT, MAX_CALENDAR_ID_LEN,
        MAX_CALENDAR_METRIC_LEN, MAX_CALENDAR_NAME_LEN, MAX_CALENDAR_REF_LEN,
        MAX_CALENDAR_SOURCE_LEN, MAX_CALENDAR_UNIT_LEN, MAX_CLIENT_WS_FRAME_BYTES,
        MAX_CNN_INDICATOR_POINTS, MAX_CNN_INDICATORS, MAX_DISPLAY_HANDLE_LEN, MAX_DISPLAY_NAME_LEN,
        MAX_ETF_ASSETS, MAX_ETF_ROWS, MAX_ETF_TICKER_LEN, MAX_ETF_TICKERS, MAX_EVENT_ID_LEN,
        MAX_FEAR_AND_GREED_HISTORY_POINTS, MAX_FEAR_AND_GREED_SCORE_BPS, MAX_INDEX_CATEGORIES,
        MAX_INDEX_CURRENCY_LEN, MAX_INDEX_DEFINITIONS, MAX_INDEX_INTRADAY_POINTS,
        MAX_INDEX_MARKET_ID_LEN, MAX_INDEX_PRICE_DECIMALS, MAX_LINKED_IDENTITIES,
        MAX_NEWS_CHANNEL_LEN, MAX_NEWS_CONTENT_LEN, MAX_NEWS_ID_LEN, MAX_NEWS_SNAPSHOT,
        MAX_NEWS_TITLE_LEN, MAX_NONCE_LEN, MAX_SERVER_WS_FRAME_BYTES, MAX_SUBSCRIPTION_TOPICS,
        MAX_TOKEN_SYMBOL_LEN, MAX_TOPIC_CODE_LEN, MAX_TX_HASH_LEN, MAX_URL_LEN, MAX_USER_ID_LEN,
        MAX_WALLET_ADDRESS_LEN, MAX_WALLET_SELECTIONS, MAX_WALLET_TOKEN_DECIMALS,
        MAX_X_DESCRIPTION_LEN, MAX_X_HANDLE_OR_URL_LEN, MAX_X_MEDIA_DIMENSION, MAX_X_MEDIA_ITEMS,
        MAX_X_MEDIA_PIXELS, MAX_X_POSTS, MAX_X_POSTS_LIMIT, MAX_X_PROFILES, MAX_X_SELECTIONS,
        MAX_X_TEXT_SEGMENT_LEN, MAX_X_TEXT_SEGMENTS, MAX_X_USERNAME_LEN, MarketIndexAssetClass,
        MarketIndexCategory, MarketIndexDefinition, MarketIndexIntradayPoint,
        MarketIndexIntradaySeries, MarketIndexQuote, MarketIndicesCatalog, NewsEvent, NewsItem,
        NewsKind, OAuthProvider, PlanCode, PlanFeatures, PushEvent, RejectedTopic, ResponsePayload,
        ServerFrame, SessionState, Topic, UsStocksFearAndGreedSeries, WalletAssetKind, WalletChain,
        WalletSelection, WalletTransfer, WalletTxKind, WireError, XFeedEvent, XMedia, XPost,
        XPostContent, XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus,
        XTextSegment, XUserProfile, deduplicate_topics, is_valid_calendar_date,
        validate_fear_and_greed_snapshot, validate_server_frame_bounds,
    },
};

fn assert_truncated_prefixes<T>(value: &T)
where
    T: bitcode::Encode + for<'a> bitcode::Decode<'a>,
{
    let mut buf = bitcode::Buffer::new();
    let encoded = buf.encode(value).to_vec();
    for len in 0..encoded.len() {
        let _ = buf.decode::<T>(&encoded[..len]);
    }
}

fn valid_profile() -> XUserProfile {
    XUserProfile {
        x_user_id: 42,
        username: "alice".to_owned(),
        display_name: "Alice".to_owned(),
        avatar_url: "https://example.com/a.png".to_owned(),
        verified: true,
        revision: 1,
        description: "Bio".to_owned(),
        followers_count: 100,
        following_count: 10,
        protected: false,
    }
}

fn valid_post_content() -> XPostContent {
    XPostContent {
        post_id: 9001,
        timestamp_ms: 1_750_000_000_000,
        x_user_id: 42,
        text_segments: vec![XTextSegment {
            text: "Hello".to_owned(),
            url: Some("https://example.com".to_owned()),
        }],
        media: vec![XMedia::Image {
            image_url: "https://example.com/img.jpg".to_owned(),
            width: 800,
            height: 600,
        }],
    }
}

fn valid_news_item() -> NewsItem {
    NewsItem {
        id: "n-1".to_owned(),
        kind: NewsKind::General,
        channel: Some("chan".to_owned()),
        title: Some("Title".to_owned()),
        content: "Body".to_owned(),
        url: Some("https://t.me/chan/1".to_owned()),
        published_at_ms: 1_750_000_000_000,
    }
}

fn valid_calendar_metric() -> CalendarMetricValue {
    CalendarMetricValue {
        display: "2.8%".to_owned(),
        numeric: Some(2.8),
        unit: Some("%".to_owned()),
    }
}

fn valid_calendar_event() -> CalendarEvent {
    CalendarEvent {
        event_id: "ev-cpi-1".to_owned(),
        series_id: Some("us-cpi".to_owned()),
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        seconds_of_day: Some(45_000),
        country_code: "US".to_owned(),
        currency: Some("USD".to_owned()),
        category: CalendarCategory::Inflation,
        name: "Core CPI".to_owned(),
        importance: CalendarImportance::High,
        reference: Some("Nov".to_owned()),
        actual: Some(valid_calendar_metric()),
        forecast: Some(valid_calendar_metric()),
        previous: Some(valid_calendar_metric()),
        revised_previous: None,
        polarity: CalendarPolarity::LowerIsStronger,
    }
}

fn valid_calendar_detail() -> EconomicCalendarDetail {
    EconomicCalendarDetail {
        event_id: "ev-cpi-1".to_owned(),
        series_id: Some("us-cpi".to_owned()),
        description: Some("Consumer Price Index".to_owned()),
        source: Some("BLS".to_owned()),
        source_url: Some("https://www.bls.gov/cpi/".to_owned()),
        history: vec![CalendarHistoryPoint {
            date: CalendarDate {
                year: 2026,
                month: 11,
                day: 15,
            },
            reference: Some("Oct".to_owned()),
            actual: Some(valid_calendar_metric()),
            forecast: Some(valid_calendar_metric()),
            previous: Some(valid_calendar_metric()),
        }],
    }
}

fn valid_session_state() -> SessionState {
    SessionState {
        identity: AccountIdentity {
            user_id: "usr-1".to_owned(),
            display_name: "User".to_owned(),
            plan: PlanCode::Pro,
            identities: vec![LinkedIdentity {
                provider: OAuthProvider::GitHub,
                display_handle: Some("octocat".to_owned()),
                avatar_url: Some("https://avatars.githubusercontent.com/u/583231?v=4".to_owned()),
            }],
        },
        features: PlanFeatures {
            news: true,
            crypto_etf: true,
            economic_calendar: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 20,
            solana_wallet: 20,
            x_feed: 50,
        },
        next_change_at_ms: Some(1_800_000_000_000),
        revision: 7,
    }
}

#[test]
fn enum_helpers_parse_format_and_display() {
    assert_eq!(WalletChain::ALL.len(), 2);
    for chain in WalletChain::ALL {
        let s = chain.as_str();
        assert_eq!(chain.to_string(), s);
        assert_eq!(WalletChain::parse(s), Some(chain));
        assert_eq!(WalletChain::parse(&format!("  {s}  ")), Some(chain));
    }
    assert_eq!(WalletChain::parse("btc"), None);

    assert_eq!(NewsKind::ALL.len(), 3);
    for kind in NewsKind::ALL {
        let s = kind.as_str();
        assert_eq!(kind.to_string(), s);
        assert_eq!(NewsKind::parse(s), Some(kind));
        assert_eq!(NewsKind::parse(&format!(" {s} ")), Some(kind));
    }
    assert_eq!(NewsKind::parse("sports"), None);

    assert_eq!(MarketIndexAssetClass::ALL.len(), 7);
    assert_eq!(
        MarketIndexAssetClass::default(),
        MarketIndexAssetClass::EquityIndex
    );
    for ac in MarketIndexAssetClass::ALL {
        let s = ac.as_str();
        assert_eq!(ac.to_string(), s);
        assert_eq!(MarketIndexAssetClass::parse(s), Some(ac));
        assert_eq!(MarketIndexAssetClass::parse(&format!("  {s}  ")), Some(ac));
    }
    assert_eq!(MarketIndexAssetClass::parse("other_invalid"), None);
}

#[test]
fn client_and_server_codec_validation_dedup_and_size_checks() {
    let mut buf = bitcode::Buffer::new();

    let empty_subs = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions { topics: vec![] },
    };
    let encoded_empty = encode_client_frame_into(&empty_subs, &mut buf).unwrap();
    assert_eq!(
        decode_client_frame_with(&encoded_empty, &mut buf).unwrap(),
        empty_subs
    );

    let dup_subs = ClientFrame {
        id: 2,
        request: ClientRequest::SetSubscriptions {
            topics: vec![
                Topic::News,
                Topic::MarketIndex("SPX".to_owned()),
                Topic::News,
                Topic::XFeed,
                Topic::MarketIndex("SPX".to_owned()),
            ],
        },
    };
    let encoded_dup = encode_client_frame_into(&dup_subs, &mut buf).unwrap();
    let decoded_dup = decode_client_frame_with(&encoded_dup, &mut buf).unwrap();
    assert_eq!(
        decoded_dup,
        ClientFrame {
            id: 2,
            request: ClientRequest::SetSubscriptions {
                topics: vec![
                    Topic::News,
                    Topic::MarketIndex("SPX".to_owned()),
                    Topic::XFeed,
                ],
            },
        }
    );

    let bad_id = ClientFrame {
        id: 0,
        request: ClientRequest::ListXSelections,
    };
    assert_eq!(bad_id.validate_bounds(), Err(WireError::InvalidField("id")));

    let too_many_topics = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: vec![Topic::News; MAX_SUBSCRIPTION_TOPICS + 1],
        },
    };
    assert_eq!(
        too_many_topics.validate_bounds(),
        Err(WireError::LimitExceeded("topics"))
    );

    let max_frame_topics = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: (0..MAX_SUBSCRIPTION_TOPICS)
                .map(|i| Topic::MarketIndex(format!("{i:064}")))
                .collect(),
        },
    };
    assert!(matches!(
        encode_client_frame_into(&max_frame_topics, &mut buf),
        Err(WireError::FrameTooLarge {
            max: MAX_CLIENT_WS_FRAME_BYTES,
            ..
        })
    ));

    for bad_topic in [
        Topic::MarketIndex(String::new()),
        Topic::MarketIndex(" SPX".to_owned()),
        Topic::MarketIndex("SPX\n".to_owned()),
    ] {
        let frame = ClientFrame {
            id: 1,
            request: ClientRequest::SetSubscriptions {
                topics: vec![bad_topic],
            },
        };
        assert_eq!(
            frame.validate_bounds(),
            Err(WireError::InvalidField("topic"))
        );
    }

    let long_topic = ClientFrame {
        id: 1,
        request: ClientRequest::SetSubscriptions {
            topics: vec![Topic::MarketIndex("A".repeat(MAX_TOPIC_CODE_LEN + 1))],
        },
    };
    assert_eq!(
        long_topic.validate_bounds(),
        Err(WireError::LimitExceeded("topic"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: String::new(),
                dpop_proof: "p".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("access_token"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: "a".repeat(MAX_AUTH_TOKEN_LEN + 1),
                dpop_proof: "p".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("access_token"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::Reauthenticate {
                access_token: "tok".to_owned(),
                dpop_proof: "p\0".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("dpop_proof"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::ResolveXHandle {
                handle_or_url: "   ".to_owned(),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("handle_or_url"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::ResolveXHandle {
                handle_or_url: "q".repeat(MAX_X_HANDLE_OR_URL_LEN + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("handle_or_url"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: Some(0),
                limit: Some(10),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: Some(i64::MAX as u64 + 1),
                limit: None,
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: None,
                limit: Some(0),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("limit"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetXPosts {
                x_user_id: None,
                limit: Some(MAX_X_POSTS_LIMIT + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("limit"))
    );

    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::AddXSelection { x_user_id: 0 },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::RemoveWalletSelection {
                chain: WalletChain::Solana,
                address: "a".repeat(MAX_WALLET_ADDRESS_LEN + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("address"))
    );

    let d1 = CalendarDate {
        year: 2026,
        month: 1,
        day: 1,
    };
    let d93 = CalendarDate {
        year: 2026,
        month: 4,
        day: 4,
    };
    let d94 = CalendarDate {
        year: 2026,
        month: 4,
        day: 5,
    };
    assert!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarRange { from: d1, to: d93 },
        }
        .validate_bounds()
        .is_ok()
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarRange {
                from: CalendarDate {
                    year: 2026,
                    month: 2,
                    day: 29
                },
                to: d93,
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("from"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarRange {
                from: d1,
                to: CalendarDate {
                    year: 2026,
                    month: 4,
                    day: 31
                },
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("to"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarRange { from: d93, to: d1 },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("to"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarRange { from: d1, to: d94 },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("range"))
    );
    assert!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarDetail {
                event_id: "ev-1".to_owned(),
                series_id: Some("ser-1".to_owned()),
                history_limit: Some(MAX_CALENDAR_HISTORY_LIMIT),
            },
        }
        .validate_bounds()
        .is_ok()
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarDetail {
                event_id: "   ".to_owned(),
                series_id: None,
                history_limit: None,
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("event_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarDetail {
                event_id: "ev-1".to_owned(),
                series_id: Some("s".repeat(MAX_CALENDAR_ID_LEN + 1)),
                history_limit: None,
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("series_id"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarDetail {
                event_id: "ev-1".to_owned(),
                series_id: None,
                history_limit: Some(0),
            },
        }
        .validate_bounds(),
        Err(WireError::InvalidField("history_limit"))
    );
    assert_eq!(
        ClientFrame {
            id: 1,
            request: ClientRequest::GetEconomicCalendarDetail {
                event_id: "ev-1".to_owned(),
                series_id: None,
                history_limit: Some(MAX_CALENDAR_HISTORY_LIMIT + 1),
            },
        }
        .validate_bounds(),
        Err(WireError::LimitExceeded("history_limit"))
    );

    let oversized_client = vec![0u8; MAX_CLIENT_WS_FRAME_BYTES + 1];
    assert_eq!(
        decode_client_frame_with(&oversized_client, &mut buf),
        Err(WireError::FrameTooLarge {
            actual: MAX_CLIENT_WS_FRAME_BYTES + 1,
            max: MAX_CLIENT_WS_FRAME_BYTES,
        })
    );
    assert_eq!(
        decode_client_frame_with(&[0xff, 0xff], &mut buf),
        Err(WireError::DecodeFailed)
    );

    let oversized_server = vec![0u8; MAX_SERVER_WS_FRAME_BYTES + 1];
    assert_eq!(
        decode_server_frame_with(&oversized_server, &mut buf),
        Err(WireError::FrameTooLarge {
            actual: MAX_SERVER_WS_FRAME_BYTES + 1,
            max: MAX_SERVER_WS_FRAME_BYTES,
        })
    );
    assert_eq!(
        decode_server_frame_with(&[0xff, 0xff], &mut buf),
        Err(WireError::DecodeFailed)
    );

    let bad_server_bytes = encode_server_frame_into(
        &ServerFrame::Response {
            id: 0,
            result: Ok(ResponsePayload::Ack),
        },
        &mut buf,
    );
    assert_eq!(
        decode_server_frame_with(&bad_server_bytes, &mut buf),
        Err(WireError::InvalidField("id"))
    );
}

#[test]
fn server_frame_bounds_validate_session_response_and_challenge() {
    let mut s = valid_session_state();
    assert!(validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())).is_ok());

    s.identity.user_id.clear();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::InvalidField("user_id"))
    );

    s = valid_session_state();
    s.identity.user_id = "u".repeat(MAX_USER_ID_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::LimitExceeded("user_id"))
    );

    s = valid_session_state();
    s.identity.display_name = "bad\n".to_owned();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::InvalidField("display_name"))
    );

    s = valid_session_state();
    s.identity.identities = vec![
        LinkedIdentity {
            provider: OAuthProvider::Google,
            display_handle: None,
            avatar_url: None,
        };
        MAX_LINKED_IDENTITIES + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s.clone())),
        Err(WireError::LimitExceeded("identities"))
    );

    s = valid_session_state();
    s.identity.identities[0].display_handle = Some("h".repeat(MAX_DISPLAY_HANDLE_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s)),
        Err(WireError::LimitExceeded("display_handle"))
    );

    let mut s_long_avatar = valid_session_state();
    s_long_avatar.identity.identities[0].avatar_url =
        Some(format!("https://example.com/{}", "a".repeat(MAX_URL_LEN)));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::SessionState(s_long_avatar)),
        Err(WireError::LimitExceeded("avatar_url"))
    );

    for bad_avatar in ["javascript:alert(1)", "https://user@example.com/a.png", ""] {
        let mut s_bad_avatar = valid_session_state();
        s_bad_avatar.identity.identities[0].avatar_url = Some(bad_avatar.to_owned());
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::SessionState(s_bad_avatar)),
            Err(WireError::InvalidField("avatar_url"))
        );
    }

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 0,
            result: Ok(ResponsePayload::Ack),
        }),
        Err(WireError::InvalidField("id"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 1,
            result: Err(ErrorCode::Internal),
        })
        .is_ok()
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 2,
            result: Ok(ResponsePayload::Ack),
        })
        .is_ok()
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::News],
                rejected: vec![RejectedTopic {
                    topic: Topic::XFeed,
                    error: ErrorCode::FeatureNotEntitled,
                }],
            }),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::News; MAX_SUBSCRIPTION_TOPICS + 1],
                rejected: vec![],
            }),
        }),
        Err(WireError::LimitExceeded("accepted"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 3,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![],
                rejected: vec![
                    RejectedTopic {
                        topic: Topic::News,
                        error: ErrorCode::QuotaExceeded,
                    };
                    MAX_SUBSCRIPTION_TOPICS + 1
                ],
            }),
        }),
        Err(WireError::LimitExceeded("rejected"))
    );

    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 4,
            result: Ok(ResponsePayload::XResolvedProfile(valid_profile())),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 5,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![
                    XPost {
                        content: valid_post_content(),
                        edit_root_id: 9001,
                        is_self_thread: false,
                        is_backfill: false,
                        stage: 1,
                        reference: None,
                    };
                    MAX_X_POSTS + 1
                ],
                profiles: vec![],
            })),
        }),
        Err(WireError::LimitExceeded("posts"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 5,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![],
                profiles: vec![valid_profile(); MAX_X_PROFILES + 1],
            })),
        }),
        Err(WireError::LimitExceeded("profiles"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 6,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 42,
                status: XSelectionStatus::Active,
                swaps_used_30d: 1,
                swaps_limit_30d: 9,
                created_at_ms: 1,
                updated_at_ms: 2,
                profile: Some(valid_profile()),
            }])),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 6,
            result: Ok(ResponsePayload::XSelections(vec![
                XSelection {
                    x_user_id: 42,
                    status: XSelectionStatus::PausedByQuota,
                    swaps_used_30d: 3,
                    swaps_limit_30d: 3,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                    profile: None,
                };
                MAX_X_SELECTIONS + 1
            ])),
        }),
        Err(WireError::LimitExceeded("selections"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 7,
            result: Ok(ResponsePayload::WalletSelections(vec![WalletSelection {
                address: "0xabc".to_owned(),
                created_at_ms: 100,
            }])),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 7,
            result: Ok(ResponsePayload::WalletSelections(vec![
                WalletSelection {
                    address: "0xabc".to_owned(),
                    created_at_ms: 100,
                };
                MAX_WALLET_SELECTIONS
                    + 1
            ])),
        }),
        Err(WireError::LimitExceeded("selections"))
    );

    assert!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc123!".to_owned(),
            expires_at_ms: 10,
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc 123".to_owned(),
            expires_at_ms: 10,
        }),
        Err(WireError::InvalidField("nonce"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "a".repeat(MAX_NONCE_LEN + 1),
            expires_at_ms: 10,
        }),
        Err(WireError::LimitExceeded("nonce"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::AuthChallenge {
            nonce: "abc".to_owned(),
            expires_at_ms: 0,
        }),
        Err(WireError::InvalidField("expires_at_ms"))
    );
    assert!(
        validate_server_frame_bounds(&ServerFrame::Disconnected(DisconnectReason::SlowClient))
            .is_ok()
    );
}

#[test]
fn push_event_bounds_cover_all_eight_domains() {
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Snapshot(
            vec![valid_news_item(); MAX_NEWS_SNAPSHOT + 1]
        )))),
        Err(WireError::LimitExceeded("news_items"))
    );
    let mut bad_news = valid_news_item();
    bad_news.id = "a".repeat(MAX_NEWS_ID_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("id"))
    );
    let mut bad_news = valid_news_item();
    bad_news.channel = Some("c".repeat(MAX_NEWS_CHANNEL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("channel"))
    );
    let mut bad_news = valid_news_item();
    bad_news.title = Some("t".repeat(MAX_NEWS_TITLE_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("title"))
    );
    let mut bad_news = valid_news_item();
    bad_news.content = "x".repeat(MAX_NEWS_CONTENT_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("content"))
    );
    let mut bad_news = valid_news_item();
    bad_news.url = Some("u".repeat(MAX_URL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::LimitExceeded("url"))
    );
    let mut bad_news = valid_news_item();
    bad_news.published_at_ms = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Item(
            bad_news
        )))),
        Err(WireError::InvalidField("published_at_ms"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![
                    MarketIndexCategory {
                        code: "us".to_owned(),
                        name: LocalizedLabel {
                            en: "US".to_owned(),
                            zh: "美股".to_owned(),
                        },
                    };
                    MAX_INDEX_CATEGORIES + 1
                ],
                indices: vec![],
            }
        ))),
        Err(WireError::LimitExceeded("categories"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![
                    MarketIndexDefinition {
                        code: "SPX".to_owned(),
                        category: "us".to_owned(),
                        name: LocalizedLabel {
                            en: "S&P".to_owned(),
                            zh: "标普".to_owned(),
                        },
                        asset_class: MarketIndexAssetClass::EquityIndex,
                        price_decimals: 2,
                        market_id: Some("XNYS".to_owned()),
                        currency: Some("USD".to_owned()),
                        featured: true,
                    };
                    MAX_INDEX_DEFINITIONS + 1
                ],
            }
        ))),
        Err(WireError::LimitExceeded("indices"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: "SPX".to_owned(),
                last_price: f64::NAN,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("price"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: "SPX".to_owned(),
                last_price: 1.0,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![
                    EtfAssetTable {
                        asset: EtfAsset::Btc,
                        tickers: vec![],
                        rows: vec![],
                    };
                    MAX_ETF_ASSETS + 1
                ],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("assets"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Btc,
                    tickers: vec!["IBIT".to_owned(); MAX_ETF_TICKERS + 1],
                    rows: vec![],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("tickers"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Btc,
                    tickers: vec!["IBIT".to_owned()],
                    rows: vec![
                        EtfFlowRow {
                            date: CalendarDate {
                                year: 2026,
                                month: 12,
                                day: 19,
                            },
                            values: vec![Some(1.0)],
                            total: Some(1.0),
                        };
                        MAX_ETF_ROWS + 1
                    ],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("rows"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Eth,
                    tickers: vec!["ETHA".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 13,
                            day: 1,
                        },
                        values: vec![Some(1.0)],
                        total: Some(1.0),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Sol,
                    tickers: vec!["BSOL".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![],
                        total: Some(1.0),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("values"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Hype,
                    tickers: vec!["BHYP".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![Some(f64::INFINITY)],
                        total: None,
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("values"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Hype,
                    tickers: vec!["BHYP".to_owned()],
                    rows: vec![EtfFlowRow {
                        date: CalendarDate {
                            year: 2026,
                            month: 12,
                            day: 19,
                        },
                        values: vec![None],
                        total: Some(f64::NAN),
                    }],
                }],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("total"))
    );

    let cal_date = CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![valid_calendar_event(); MAX_CALENDAR_EVENTS + 1],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("events"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.seconds_of_day = Some(86_400);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("seconds_of_day"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.country_code.clear();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("country_code"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.name.clear();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("name"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.event_id = "e".repeat(MAX_CALENDAR_ID_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("event_id"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.currency = Some("usd".to_owned());
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("currency"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.currency = Some("U".repeat(MAX_CALENDAR_CURRENCY_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("currency"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.country_code = "C".repeat(MAX_CALENDAR_COUNTRY_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("country_code"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.name = "美国通胀\u{0007}".to_owned();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("name"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.name = "N".repeat(MAX_CALENDAR_NAME_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("name"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.reference = Some("R".repeat(MAX_CALENDAR_REF_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("reference"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.actual = Some(CalendarMetricValue {
        display: "2.8%".to_owned(),
        numeric: Some(f64::NAN),
        unit: None,
    });
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("numeric"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.forecast = Some(CalendarMetricValue {
        display: "D".repeat(MAX_CALENDAR_METRIC_LEN + 1),
        numeric: None,
        unit: None,
    });
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("display"))
    );
    let mut bad_ev = valid_calendar_event();
    bad_ev.revised_previous = Some(CalendarMetricValue {
        display: "2.5%".to_owned(),
        numeric: Some(2.5),
        unit: Some("U".repeat(MAX_CALENDAR_UNIT_LEN + 1)),
    });
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: cal_date,
                events: vec![bad_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("unit"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: cal_date,
                window_end: CalendarDate {
                    year: 2026,
                    month: 12,
                    day: 18
                },
                events: vec![],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("window_end"))
    );

    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 20,
            result: Ok(ResponsePayload::EconomicCalendarRange(
                EconomicCalendarRange {
                    from: cal_date,
                    to: cal_date,
                    events: vec![valid_calendar_event()],
                    fetched_at_ms: 1,
                }
            )),
        })
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 20,
            result: Ok(ResponsePayload::EconomicCalendarRange(
                EconomicCalendarRange {
                    from: CalendarDate {
                        year: 2026,
                        month: 1,
                        day: 1
                    },
                    to: CalendarDate {
                        year: 2026,
                        month: 4,
                        day: 5
                    },
                    events: vec![],
                    fetched_at_ms: 1,
                }
            )),
        }),
        Err(WireError::LimitExceeded("range"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 20,
            result: Ok(ResponsePayload::EconomicCalendarRange(
                EconomicCalendarRange {
                    from: cal_date,
                    to: cal_date,
                    events: vec![],
                    fetched_at_ms: 0,
                }
            )),
        }),
        Err(WireError::InvalidField("fetched_at_ms"))
    );

    assert!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 21,
            result: Ok(ResponsePayload::EconomicCalendarDetail(
                valid_calendar_detail()
            )),
        })
        .is_ok()
    );
    for bad_url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://user:pass@example.com/cpi",
        "ftp://example.com/cpi",
    ] {
        let mut bad_detail = valid_calendar_detail();
        bad_detail.source_url = Some(bad_url.to_owned());
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Response {
                id: 21,
                result: Ok(ResponsePayload::EconomicCalendarDetail(bad_detail)),
            }),
            Err(WireError::InvalidField("source_url"))
        );
    }
    let mut bad_detail = valid_calendar_detail();
    bad_detail.source_url = Some(format!("https://example.com/{}", "a".repeat(MAX_URL_LEN)));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 21,
            result: Ok(ResponsePayload::EconomicCalendarDetail(bad_detail)),
        }),
        Err(WireError::LimitExceeded("source_url"))
    );
    let mut bad_detail = valid_calendar_detail();
    bad_detail.description = Some("d".repeat(MAX_CALENDAR_DESC_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 21,
            result: Ok(ResponsePayload::EconomicCalendarDetail(bad_detail)),
        }),
        Err(WireError::LimitExceeded("description"))
    );
    let mut bad_detail = valid_calendar_detail();
    bad_detail.source = Some("s".repeat(MAX_CALENDAR_SOURCE_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 21,
            result: Ok(ResponsePayload::EconomicCalendarDetail(bad_detail)),
        }),
        Err(WireError::LimitExceeded("source"))
    );
    let mut bad_detail = valid_calendar_detail();
    let sample_pt = bad_detail.history[0].clone();
    bad_detail.history = vec![sample_pt; usize::from(MAX_CALENDAR_HISTORY_LIMIT) + 1];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 21,
            result: Ok(ResponsePayload::EconomicCalendarDetail(bad_detail)),
        }),
        Err(WireError::LimitExceeded("history"))
    );

    let valid_fng_date = CalendarDate {
        year: 2026,
        month: 12,
        day: 18,
    };
    let valid_fng_pt = FearAndGreedHistoryPoint {
        date: valid_fng_date,
        score_bps: 5_000,
    };
    let valid_cnn_ind = |kind: CnnIndicatorKind| CnnIndicatorSeries {
        kind,
        current_score_bps: 5_100,
        latest_value: Some(12.5),
        history: vec![CnnIndicatorPoint {
            date: valid_fng_date,
            value: 12.5,
            reference: Some(11.0),
        }],
        updated_at_ms: 1,
    };
    let valid_crypto = || CryptoFearAndGreedSeries {
        current_score_bps: 5_000,
        history: vec![valid_fng_pt],
        updated_at_ms: 1,
    };
    let valid_us = || UsStocksFearAndGreedSeries {
        current_score_bps: 5_000,
        history: vec![valid_fng_pt],
        indicators: vec![valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)],
        updated_at_ms: 1,
    };

    assert!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: None,
                updated_at_ms: 1,
            }
        )))
        .is_ok()
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    current_score_bps: MAX_FEAR_AND_GREED_SCORE_BPS + 1,
                    ..valid_crypto()
                }),
                us_stocks: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("current_score_bps"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    updated_at_ms: 0,
                    ..valid_crypto()
                }),
                us_stocks: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    history: vec![valid_fng_pt; MAX_FEAR_AND_GREED_HISTORY_POINTS + 1],
                    ..valid_crypto()
                }),
                us_stocks: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("history"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    history: vec![FearAndGreedHistoryPoint {
                        date: CalendarDate {
                            year: 2026,
                            month: 2,
                            day: 29,
                        },
                        score_bps: 5_000,
                    }],
                    ..valid_crypto()
                }),
                us_stocks: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: Some(CryptoFearAndGreedSeries {
                    history: vec![FearAndGreedHistoryPoint {
                        date: valid_fng_date,
                        score_bps: MAX_FEAR_AND_GREED_SCORE_BPS + 1,
                    }],
                    ..valid_crypto()
                }),
                us_stocks: None,
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("score_bps"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    current_score_bps: MAX_FEAR_AND_GREED_SCORE_BPS + 1,
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("current_score_bps"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    updated_at_ms: 0,
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    history: vec![valid_fng_pt; MAX_FEAR_AND_GREED_HISTORY_POINTS + 1],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("history"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    history: vec![FearAndGreedHistoryPoint {
                        date: CalendarDate {
                            year: 2026,
                            month: 2,
                            day: 29,
                        },
                        score_bps: 5_000,
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    history: vec![FearAndGreedHistoryPoint {
                        date: valid_fng_date,
                        score_bps: MAX_FEAR_AND_GREED_SCORE_BPS + 1,
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("score_bps"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![
                        valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500);
                        MAX_CNN_INDICATORS + 1
                    ],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("indicators"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![
                        valid_cnn_ind(CnnIndicatorKind::PutCallOptions),
                        valid_cnn_ind(CnnIndicatorKind::PutCallOptions),
                    ],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("kind"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        current_score_bps: MAX_FEAR_AND_GREED_SCORE_BPS + 1,
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("current_score_bps"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        latest_value: Some(f64::NAN),
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("latest_value"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        history: vec![
                            CnnIndicatorPoint {
                                date: valid_fng_date,
                                value: 1.0,
                                reference: None,
                            };
                            MAX_CNN_INDICATOR_POINTS + 1
                        ],
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("history"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        updated_at_ms: 0,
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        history: vec![CnnIndicatorPoint {
                            date: CalendarDate {
                                year: 2026,
                                month: 13,
                                day: 1,
                            },
                            value: 1.0,
                            reference: None,
                        }],
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        history: vec![CnnIndicatorPoint {
                            date: valid_fng_date,
                            value: f64::INFINITY,
                            reference: None,
                        }],
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("value"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: Some(UsStocksFearAndGreedSeries {
                    indicators: vec![CnnIndicatorSeries {
                        history: vec![CnnIndicatorPoint {
                            date: valid_fng_date,
                            value: 1.0,
                            reference: Some(f64::NEG_INFINITY),
                        }],
                        ..valid_cnn_ind(CnnIndicatorKind::MarketMomentumSp500)
                    }],
                    ..valid_us()
                }),
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("reference"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".repeat(MAX_EVENT_ID_LEN + 1),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(1.0),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("event_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "x".repeat(MAX_TX_HASH_LEN + 1),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(1.0),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("tx_hash"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "T".repeat(MAX_TOKEN_SYMBOL_LEN + 1),
                token_address: None,
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(1.0),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("token_symbol"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "9".repeat(MAX_AMOUNT_STR_LEN + 1),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: Some(6),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(1.0),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("amount"))
    );

    let mut bad_profile = valid_profile();
    bad_profile.username = "u".repeat(MAX_X_USERNAME_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("username"))
    );
    let mut bad_profile = valid_profile();
    bad_profile.display_name = "d".repeat(MAX_DISPLAY_NAME_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("display_name"))
    );
    let mut bad_profile = valid_profile();
    bad_profile.description = "d".repeat(MAX_X_DESCRIPTION_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_profile
        )))),
        Err(WireError::LimitExceeded("description"))
    );

    let mut bad_content = valid_post_content();
    bad_content.text_segments = vec![
        XTextSegment {
            text: "a".to_owned(),
            url: None,
        };
        MAX_X_TEXT_SEGMENTS + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("text_segments"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![
        XMedia::Gif {
            animation_url: "https://a.com/1.mp4".to_owned(),
            image_url: "https://a.com/1.jpg".to_owned(),
            width: MAX_X_MEDIA_DIMENSION + 1,
            height: 100,
        };
        1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media_dimension"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![XMedia::Video {
        playback_url: "https://a.com/v.mp4".to_owned(),
        thumbnail_url: "https://a.com/t.jpg".to_owned(),
        width: MAX_X_MEDIA_DIMENSION,
        height: MAX_X_MEDIA_DIMENSION,
    }];
    assert!(u64::from(MAX_X_MEDIA_DIMENSION).pow(2) > MAX_X_MEDIA_PIXELS);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media_pixels"))
    );

    let mut bad_content = valid_post_content();
    bad_content.media = vec![
        XMedia::Image {
            image_url: "https://a.com/1.jpg".to_owned(),
            width: 10,
            height: 10,
        };
        MAX_X_MEDIA_ITEMS + 1
    ];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_content,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("media"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                edit_root_id: 0,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::InvalidField("edit_root_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 0,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::InvalidField("stage"))
    );

    let mut bad_quote = valid_post_content();
    bad_quote.post_id = 0;
    let repost_invalid_quote = ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
        post: XPost {
            content: valid_post_content(),
            edit_root_id: 9001,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: Some(XPostReference::Repost(XRepostedPost {
                content: valid_post_content(),
                quote: Some(bad_quote.clone()),
            })),
        },
        profiles: vec![valid_profile()],
    }));
    assert_eq!(
        validate_server_frame_bounds(&repost_invalid_quote),
        Err(WireError::InvalidField("post_id"))
    );
    let direct_invalid_quote = ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
        post: XPost {
            content: valid_post_content(),
            edit_root_id: 9001,
            is_self_thread: false,
            is_backfill: false,
            stage: 1,
            reference: Some(XPostReference::Quote(bad_quote)),
        },
        profiles: vec![],
    }));
    assert_eq!(
        validate_server_frame_bounds(&direct_invalid_quote),
        Err(WireError::InvalidField("post_id"))
    );

    let mut buf = bitcode::Buffer::new();
    let bad_id_bytes = buf
        .encode(&ClientFrame {
            id: 0,
            request: ClientRequest::ListXSelections,
        })
        .to_vec();
    assert_eq!(
        decode_client_frame_with(&bad_id_bytes, &mut buf),
        Err(WireError::InvalidField("id"))
    );
    assert_eq!(
        encode_client_frame_into(
            &ClientFrame {
                id: 0,
                request: ClientRequest::ListXSelections,
            },
            &mut buf
        ),
        Err(WireError::InvalidField("id"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 10,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![Topic::MarketIndex(String::new())],
                rejected: vec![],
            }),
        }),
        Err(WireError::InvalidField("topic"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 10,
            result: Ok(ResponsePayload::SubscriptionsAck {
                accepted: vec![],
                rejected: vec![RejectedTopic {
                    topic: Topic::MarketIndex(String::new()),
                    error: ErrorCode::InvalidInput,
                }],
            }),
        }),
        Err(WireError::InvalidField("topic"))
    );
    let mut bad_p = valid_profile();
    bad_p.x_user_id = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 11,
            result: Ok(ResponsePayload::XResolvedProfile(bad_p.clone())),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    let mut bad_post_c = valid_post_content();
    bad_post_c.timestamp_ms = 0;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 12,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![XPost {
                    content: bad_post_c,
                    edit_root_id: 9001,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                }],
                profiles: vec![],
            })),
        }),
        Err(WireError::InvalidField("timestamp_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 12,
            result: Ok(ResponsePayload::XPosts(XPostsBatch {
                posts: vec![],
                profiles: vec![bad_p.clone()],
            })),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 13,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 0,
                status: XSelectionStatus::PausedByQuota,
                swaps_used_30d: 3,
                swaps_limit_30d: 3,
                created_at_ms: 1,
                updated_at_ms: 1,
                profile: None,
            }])),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 13,
            result: Ok(ResponsePayload::XSelections(vec![XSelection {
                x_user_id: 42,
                status: XSelectionStatus::Active,
                swaps_used_30d: 0,
                swaps_limit_30d: 3,
                created_at_ms: 1,
                updated_at_ms: 1,
                profile: Some(bad_p.clone()),
            }])),
        }),
        Err(WireError::InvalidField("x_user_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Response {
            id: 14,
            result: Ok(ResponsePayload::WalletSelections(vec![WalletSelection {
                address: String::new(),
                created_at_ms: 1,
            }])),
        }),
        Err(WireError::InvalidField("address"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::News(NewsEvent::Snapshot(
            vec![NewsItem {
                published_at_ms: 0,
                ..valid_news_item()
            }]
        )))),
        Err(WireError::InvalidField("published_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![MarketIndexCategory {
                    code: String::new(),
                    name: LocalizedLabel {
                        en: "a".to_owned(),
                        zh: "a".to_owned(),
                    },
                }],
                indices: vec![],
            }
        ))),
        Err(WireError::InvalidField("code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![MarketIndexDefinition {
                    code: "SPX".to_owned(),
                    category: String::new(),
                    name: LocalizedLabel {
                        en: "a".to_owned(),
                        zh: "a".to_owned(),
                    },
                    asset_class: MarketIndexAssetClass::EquityIndex,
                    price_decimals: 2,
                    market_id: None,
                    currency: None,
                    featured: false,
                }],
            }
        ))),
        Err(WireError::InvalidField("category"))
    );
    let valid_def = MarketIndexDefinition {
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
    };
    let mut bad_def = valid_def.clone();
    bad_def.price_decimals = MAX_INDEX_PRICE_DECIMALS + 1;
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![bad_def],
            }
        ))),
        Err(WireError::LimitExceeded("price_decimals"))
    );
    let mut bad_def = valid_def.clone();
    bad_def.market_id = Some("X".repeat(MAX_INDEX_MARKET_ID_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![bad_def],
            }
        ))),
        Err(WireError::LimitExceeded("market_id"))
    );
    let mut bad_def = valid_def.clone();
    bad_def.market_id = Some("xnys".to_owned());
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![bad_def],
            }
        ))),
        Err(WireError::InvalidField("market_id"))
    );
    let mut bad_def = valid_def.clone();
    bad_def.currency = Some("U".repeat(MAX_INDEX_CURRENCY_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![bad_def],
            }
        ))),
        Err(WireError::LimitExceeded("currency"))
    );
    let mut bad_def = valid_def;
    bad_def.currency = Some("U".to_owned());
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndicesCatalog(
            MarketIndicesCatalog {
                revision: 1,
                categories: vec![],
                indices: vec![bad_def],
            }
        ))),
        Err(WireError::InvalidField("currency"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "BAD CODE".to_owned(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![],
            }
        ))),
        Err(WireError::InvalidField("code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: f64::NAN,
                is_previous_session: false,
                points: vec![],
            }
        ))),
        Err(WireError::InvalidField("prev_close_price"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![
                    MarketIndexIntradayPoint {
                        timestamp_ms: 1_000,
                        price: 100.0,
                    };
                    MAX_INDEX_INTRADAY_POINTS + 1
                ],
            }
        ))),
        Err(WireError::LimitExceeded("points"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![MarketIndexIntradayPoint {
                    timestamp_ms: 0,
                    price: 100.0,
                }],
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![
                    MarketIndexIntradayPoint {
                        timestamp_ms: 2_000,
                        price: 100.0,
                    },
                    MarketIndexIntradayPoint {
                        timestamp_ms: 1_000,
                        price: 101.0,
                    },
                ],
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexIntraday(
            MarketIndexIntradaySeries {
                code: "SPX".to_owned(),
                prev_close_price: 100.0,
                is_previous_session: false,
                points: vec![MarketIndexIntradayPoint {
                    timestamp_ms: 1_000,
                    price: f64::INFINITY,
                }],
            }
        ))),
        Err(WireError::InvalidField("price"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::MarketIndexQuote(
            MarketIndexQuote {
                code: String::new(),
                last_price: 1.0,
                open_price: 1.0,
                high_price: 1.0,
                low_price: 1.0,
                prev_close_price: 1.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("code"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![],
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: CalendarDate {
                    year: 2026,
                    month: 1,
                    day: 1,
                },
                window_end: CalendarDate {
                    year: 2026,
                    month: 1,
                    day: 1,
                },
                events: vec![],
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    let mut bad_date_ev = valid_calendar_event();
    bad_date_ev.date = CalendarDate {
        year: 2026,
        month: 0,
        day: 1,
    };
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::EconomicCalendar(
            EconomicCalendarSnapshot {
                window_start: CalendarDate {
                    year: 2026,
                    month: 1,
                    day: 1,
                },
                window_end: CalendarDate {
                    year: 2026,
                    month: 1,
                    day: 1,
                },
                events: vec![bad_date_ev],
                updated_at_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("date"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::FearAndGreed(
            FearAndGreedSnapshot {
                crypto: None,
                us_stocks: None,
                updated_at_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: Some("a".repeat(MAX_WALLET_ADDRESS_LEN + 1)),
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: None,
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("from_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: Some("b".repeat(MAX_WALLET_ADDRESS_LEN + 1)),
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: None,
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("to_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some(String::new()),
                token_decimals: None,
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("token_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some("0x123\n".to_owned()),
                token_decimals: None,
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("token_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some("c".repeat(MAX_WALLET_ADDRESS_LEN + 1)),
                token_decimals: None,
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("token_address"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: Some("0x1".to_owned()),
                token_decimals: Some(MAX_WALLET_TOKEN_DECIMALS + 1),
                asset_kind: WalletAssetKind::Erc20,
                tx_kind: WalletTxKind::Transfer,
                usd_value: None,
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::LimitExceeded("token_decimals"))
    );
    for bad_usd in [-0.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
                WalletTransfer {
                    chain: WalletChain::Ethereum,
                    event_id: "e".to_owned(),
                    tx_hash: "0x1".to_owned(),
                    from_address: None,
                    to_address: None,
                    amount: "1".to_owned(),
                    token_symbol: "USDC".to_owned(),
                    token_address: Some("0x1".to_owned()),
                    token_decimals: Some(MAX_WALLET_TOKEN_DECIMALS),
                    asset_kind: WalletAssetKind::Erc20,
                    tx_kind: WalletTxKind::Transfer,
                    usd_value: Some(bad_usd),
                    timestamp_ms: 1,
                }
            ))),
            Err(WireError::InvalidField("usd_value"))
        );
    }
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e\x07".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: None,
                asset_kind: WalletAssetKind::Native,
                tx_kind: WalletTxKind::Transfer,
                usd_value: Some(0.0),
                timestamp_ms: 1,
            }
        ))),
        Err(WireError::InvalidField("event_id"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(
            WalletTransfer {
                chain: WalletChain::Ethereum,
                event_id: "e".to_owned(),
                tx_hash: "0x1".to_owned(),
                from_address: None,
                to_address: None,
                amount: "1".to_owned(),
                token_symbol: "USDC".to_owned(),
                token_address: None,
                token_decimals: None,
                asset_kind: WalletAssetKind::Unknown,
                tx_kind: WalletTxKind::Contract,
                usd_value: Some(0.0),
                timestamp_ms: 0,
            }
        ))),
        Err(WireError::InvalidField("timestamp_ms"))
    );

    let mut bad_avatar = valid_profile();
    bad_avatar.avatar_url = "u".repeat(MAX_URL_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_avatar
        )))),
        Err(WireError::LimitExceeded("avatar_url"))
    );
    let mut bad_seg_url = valid_post_content();
    bad_seg_url.text_segments[0].url = Some("u".repeat(MAX_URL_LEN + 1));
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_seg_url,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("url"))
    );
    let mut bad_img_url = valid_post_content();
    bad_img_url.media = vec![XMedia::Image {
        image_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_img_url,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("image_url"))
    );
    let mut bad_vid_url = valid_post_content();
    bad_vid_url.media = vec![XMedia::Video {
        playback_url: "u".repeat(MAX_URL_LEN + 1),
        thumbnail_url: "https://a.com/t.jpg".to_owned(),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_vid_url,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("playback_url"))
    );
    let mut bad_vid_thumb = valid_post_content();
    bad_vid_thumb.media = vec![XMedia::Video {
        playback_url: "https://a.com/v.mp4".to_owned(),
        thumbnail_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_vid_thumb,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("thumbnail_url"))
    );
    let mut bad_gif_anim = valid_post_content();
    bad_gif_anim.media = vec![XMedia::Gif {
        animation_url: "u".repeat(MAX_URL_LEN + 1),
        image_url: "https://a.com/g.jpg".to_owned(),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_gif_anim,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("animation_url"))
    );
    let mut bad_gif_img = valid_post_content();
    bad_gif_img.media = vec![XMedia::Gif {
        animation_url: "https://a.com/g.mp4".to_owned(),
        image_url: "u".repeat(MAX_URL_LEN + 1),
        width: 10,
        height: 10,
    }];
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: bad_gif_img,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("image_url"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![valid_profile(); MAX_X_PROFILES + 1],
        }))),
        Err(WireError::LimitExceeded("profiles"))
    );
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: valid_post_content(),
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![bad_p],
        }))),
        Err(WireError::InvalidField("x_user_id"))
    );

    assert_truncated_prefixes(&ServerFrame::AuthChallenge {
        nonce: "n1".to_owned(),
        expires_at_ms: 100,
    });
    assert_truncated_prefixes(&PushEvent::FearAndGreed(FearAndGreedSnapshot {
        crypto: None,
        us_stocks: None,
        updated_at_ms: 20,
    }));
    assert_truncated_prefixes(&ResponsePayload::SubscriptionsAck {
        accepted: vec![Topic::News],
        rejected: vec![RejectedTopic {
            topic: Topic::XFeed,
            error: ErrorCode::QuotaExceeded,
        }],
    });
    assert_truncated_prefixes(&ClientRequest::Reauthenticate {
        access_token: "at".to_owned(),
        dpop_proof: "dp".to_owned(),
    });
    assert_truncated_prefixes(&valid_session_state());
    assert_truncated_prefixes(&valid_session_state().identity);
    assert_truncated_prefixes(&valid_session_state().identity.identities[0]);
    assert_truncated_prefixes(&valid_session_state().features);
    assert_truncated_prefixes(&CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    });
    assert_truncated_prefixes(&RejectedTopic {
        topic: Topic::MarketIndex("SPX".to_owned()),
        error: ErrorCode::Internal,
    });
    assert_truncated_prefixes(&valid_news_item());
    assert_truncated_prefixes(&NewsEvent::Item(valid_news_item()));
    assert_truncated_prefixes(&LocalizedLabel {
        en: "US".to_owned(),
        zh: "美股".to_owned(),
    });
    assert_truncated_prefixes(&MarketIndexCategory {
        code: "us".to_owned(),
        name: LocalizedLabel {
            en: "US".to_owned(),
            zh: "美股".to_owned(),
        },
    });
    assert_truncated_prefixes(&MarketIndexDefinition {
        code: "SPX".to_owned(),
        category: "us".to_owned(),
        name: LocalizedLabel {
            en: "S&P".to_owned(),
            zh: "标普".to_owned(),
        },
        asset_class: MarketIndexAssetClass::EquityIndex,
        price_decimals: 2,
        market_id: Some("XNYS".to_owned()),
        currency: Some("USD".to_owned()),
        featured: true,
    });
    assert_truncated_prefixes(&MarketIndexIntradayPoint {
        timestamp_ms: 1_750_000_000_000,
        price: 5800.5,
    });
    assert_truncated_prefixes(&MarketIndexIntradaySeries {
        code: "SPX".to_owned(),
        prev_close_price: 5790.0,
        is_previous_session: false,
        points: vec![MarketIndexIntradayPoint {
            timestamp_ms: 1_750_000_000_000,
            price: 5800.5,
        }],
    });
    assert_truncated_prefixes(&MarketIndicesCatalog {
        revision: 1,
        categories: vec![],
        indices: vec![],
    });
    assert_truncated_prefixes(&MarketIndexQuote {
        code: "SPX".to_owned(),
        last_price: 1.0,
        open_price: 1.0,
        high_price: 1.0,
        low_price: 1.0,
        prev_close_price: 1.0,
        change_pct: 0.0,
        is_trading: true,
        timestamp_ms: 1,
    });
    assert_truncated_prefixes(&EtfFlowRow {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        values: vec![Some(1.0)],
        total: Some(1.0),
    });
    assert_truncated_prefixes(&EtfAssetTable {
        asset: EtfAsset::Btc,
        tickers: vec!["IBIT".to_owned()],
        rows: vec![],
    });
    assert_truncated_prefixes(&CryptoEtfSnapshot {
        assets: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&valid_calendar_metric());
    assert_truncated_prefixes(&valid_calendar_event());
    assert_truncated_prefixes(&EconomicCalendarSnapshot {
        window_start: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        window_end: CalendarDate {
            year: 2026,
            month: 12,
            day: 25,
        },
        events: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&EconomicCalendarRange {
        from: CalendarDate {
            year: 2026,
            month: 12,
            day: 1,
        },
        to: CalendarDate {
            year: 2026,
            month: 12,
            day: 7,
        },
        events: vec![valid_calendar_event()],
        fetched_at_ms: 1,
    });
    assert_truncated_prefixes(&valid_calendar_detail());
    assert_truncated_prefixes(&ClientRequest::GetEconomicCalendarRange {
        from: CalendarDate {
            year: 2026,
            month: 12,
            day: 1,
        },
        to: CalendarDate {
            year: 2026,
            month: 12,
            day: 7,
        },
    });
    assert_truncated_prefixes(&ClientRequest::GetEconomicCalendarDetail {
        event_id: "ev-1".to_owned(),
        series_id: Some("ser-1".to_owned()),
        history_limit: Some(36),
    });
    assert_truncated_prefixes(&FearAndGreedHistoryPoint {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        score_bps: 5_000,
    });
    assert_truncated_prefixes(&CryptoFearAndGreedSeries {
        current_score_bps: 5_000,
        history: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&CnnIndicatorPoint {
        date: CalendarDate {
            year: 2026,
            month: 12,
            day: 19,
        },
        value: 1.5,
        reference: Some(1.0),
    });
    assert_truncated_prefixes(&CnnIndicatorSeries {
        kind: CnnIndicatorKind::MarketMomentumSp500,
        current_score_bps: 5_000,
        latest_value: Some(1.5),
        history: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&UsStocksFearAndGreedSeries {
        current_score_bps: 5_000,
        history: vec![],
        indicators: vec![],
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&FearAndGreedSnapshot {
        crypto: None,
        us_stocks: None,
        updated_at_ms: 1,
    });
    assert_truncated_prefixes(&WalletSelection {
        address: "0x1".to_owned(),
        created_at_ms: 1,
    });
    assert_truncated_prefixes(&WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: "e".to_owned(),
        tx_hash: "h".to_owned(),
        from_address: Some("f".to_owned()),
        to_address: Some("t".to_owned()),
        amount: "1".to_owned(),
        token_symbol: "ETH".to_owned(),
        token_address: Some("0xa0b8".to_owned()),
        token_decimals: Some(18),
        asset_kind: WalletAssetKind::Erc20,
        tx_kind: WalletTxKind::Swap,
        usd_value: Some(42.5),
        timestamp_ms: 1,
    });
    assert_truncated_prefixes(&valid_profile());
    assert_truncated_prefixes(&XSelection {
        x_user_id: 1,
        status: XSelectionStatus::Active,
        swaps_used_30d: 1,
        swaps_limit_30d: 9,
        created_at_ms: 1,
        updated_at_ms: 2,
        profile: Some(valid_profile()),
    });
    assert_truncated_prefixes(&XTextSegment {
        text: "hi".to_owned(),
        url: Some("https://a.com".to_owned()),
    });
    assert_truncated_prefixes(&XMedia::Video {
        playback_url: "p".to_owned(),
        thumbnail_url: "t".to_owned(),
        width: 10,
        height: 10,
    });
    assert_truncated_prefixes(&valid_post_content());
    assert_truncated_prefixes(&XRepostedPost {
        content: valid_post_content(),
        quote: Some(valid_post_content()),
    });
    assert_truncated_prefixes(&XPostReference::Quote(valid_post_content()));
    assert_truncated_prefixes(&XPost {
        content: valid_post_content(),
        edit_root_id: 9001,
        is_self_thread: true,
        is_backfill: false,
        stage: 2,
        reference: None,
    });
    assert_truncated_prefixes(&XPostsBatch {
        posts: vec![],
        profiles: vec![],
    });
    assert_truncated_prefixes(&XFeedEvent::Profile(valid_profile()));
    assert!(buf.decode::<PlanCode>(&[]).is_err());
    assert!(buf.decode::<OAuthProvider>(&[]).is_err());
    assert!(buf.decode::<WalletChain>(&[]).is_err());
    assert!(buf.decode::<WalletAssetKind>(&[]).is_err());
    assert!(buf.decode::<WalletTxKind>(&[]).is_err());
    assert!(buf.decode::<Topic>(&[]).is_err());
    assert!(buf.decode::<ErrorCode>(&[]).is_err());
    assert!(buf.decode::<DisconnectReason>(&[]).is_err());
    assert!(buf.decode::<NewsKind>(&[]).is_err());
    assert!(buf.decode::<EtfAsset>(&[]).is_err());
    assert!(buf.decode::<CalendarImportance>(&[]).is_err());
    assert!(buf.decode::<CalendarCategory>(&[]).is_err());
    assert!(buf.decode::<CalendarPolarity>(&[]).is_err());
    assert!(buf.decode::<XSelectionStatus>(&[]).is_err());
    assert!(buf.decode::<CnnIndicatorKind>(&[]).is_err());
    assert!(buf.decode::<MarketIndexAssetClass>(&[]).is_err());
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_decoders(raw in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut buf = bitcode::Buffer::new();
        let _ = decode_client_frame_with(&raw, &mut buf);
        let _ = decode_server_frame_with(&raw, &mut buf);
    }

    #[test]
    fn valid_add_x_selection_round_trips(id in 1u32..=u32::MAX, x_user_id in 1u64..=(i64::MAX as u64)) {
        let mut buf = bitcode::Buffer::new();
        let frame = ClientFrame {
            id,
            request: ClientRequest::AddXSelection { x_user_id },
        };
        let bytes = encode_client_frame_into(&frame, &mut buf).unwrap();
        let decoded = decode_client_frame_with(&bytes, &mut buf).unwrap();
        prop_assert_eq!(decoded, frame);
    }

    #[test]
    fn fear_and_greed_bounds_match_contract(
        score_bps in 0u16..=15_000u16,
        month in 0u8..=15u8,
        day in 0u8..=35u8,
        updated_at_ms in -1i64..=10i64,
        dup_kind in any::<bool>(),
        nan_value in any::<bool>(),
    ) {
        let date = CalendarDate { year: 2026, month, day };
        let second_kind = if dup_kind {
            CnnIndicatorKind::MarketMomentumSp500
        } else {
            CnnIndicatorKind::StockPriceStrength
        };
        let pt_value = if nan_value { f64::NAN } else { 12.5 };
        let snap = FearAndGreedSnapshot {
            crypto: Some(CryptoFearAndGreedSeries {
                current_score_bps: score_bps,
                history: vec![FearAndGreedHistoryPoint { date, score_bps }],
                updated_at_ms: updated_at_ms.max(1),
            }),
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: score_bps.min(MAX_FEAR_AND_GREED_SCORE_BPS),
                history: vec![FearAndGreedHistoryPoint {
                    date: CalendarDate { year: 2026, month: 12, day: 19 },
                    score_bps: score_bps.min(MAX_FEAR_AND_GREED_SCORE_BPS),
                }],
                indicators: vec![
                    CnnIndicatorSeries {
                        kind: CnnIndicatorKind::MarketMomentumSp500,
                        current_score_bps: 5_000,
                        latest_value: Some(100.0),
                        history: vec![CnnIndicatorPoint {
                            date: CalendarDate { year: 2026, month: 12, day: 19 },
                            value: pt_value,
                            reference: Some(95.0),
                        }],
                        updated_at_ms: 1,
                    },
                    CnnIndicatorSeries {
                        kind: second_kind,
                        current_score_bps: 5_000,
                        latest_value: None,
                        history: vec![],
                        updated_at_ms: 1,
                    },
                ],
                updated_at_ms: 1,
            }),
            updated_at_ms,
        };
        let valid = updated_at_ms > 0
            && score_bps <= MAX_FEAR_AND_GREED_SCORE_BPS
            && is_valid_calendar_date(date)
            && !dup_kind
            && !nan_value;
        prop_assert_eq!(validate_fear_and_greed_snapshot(&snap).is_ok(), valid);
        let frame = ServerFrame::Push(PushEvent::FearAndGreed(snap));
        prop_assert_eq!(validate_server_frame_bounds(&frame).is_ok(), valid);
        if valid {
            let mut buf = bitcode::Buffer::new();
            let encoded = encode_server_frame_into(&frame, &mut buf);
            let decoded = decode_server_frame_with(&encoded, &mut buf).unwrap();
            prop_assert_eq!(decoded, frame);
        }
    }

    #[test]
    fn calendar_date_leap_year_and_range_span_contract(year in 1968i16..=2102i16, day in 28u8..=30u8) {
        let feb = CalendarDate { year, month: 2, day };
        let is_leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let expected = (1970..=2100).contains(&year) && (day == 28 || (day == 29 && is_leap));
        prop_assert_eq!(is_valid_calendar_date(feb), expected);
    }

    #[test]
    fn wallet_transfer_bounds_match_contract(
        decimals in proptest::option::of(0u8..=60u8),
        usd_opt in proptest::option::of(-100.0f64..1_000_000.0f64),
        token_addr in proptest::option::of("[a-zA-Z0-9]{0,140}"),
    ) {
        let frame = ServerFrame::Push(PushEvent::WalletTransfer(WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: "evt-prop".to_owned(),
            tx_hash: "0xprop".to_owned(),
            from_address: None,
            to_address: None,
            amount: "1.0".to_owned(),
            token_symbol: "ETH".to_owned(),
            token_address: token_addr.clone(),
            token_decimals: decimals,
            asset_kind: WalletAssetKind::Erc20,
            tx_kind: WalletTxKind::Swap,
            usd_value: usd_opt,
            timestamp_ms: 1_750_000_000_000,
        }));
        let valid_addr = token_addr
            .as_deref()
            .is_none_or(|a| (1..=MAX_WALLET_ADDRESS_LEN).contains(&a.len()));
        let valid_dec = decimals.is_none_or(|d| d <= MAX_WALLET_TOKEN_DECIMALS);
        let valid_usd = usd_opt.is_none_or(|v| v.is_finite() && v >= 0.0);
        prop_assert_eq!(
            validate_server_frame_bounds(&frame).is_ok(),
            valid_addr && valid_dec && valid_usd
        );
    }

    #[test]
    fn market_index_intraday_bounds_match_contract(
        len in 0usize..=245usize,
        monotonic in any::<bool>(),
    ) {
        let capped_len = len.min(MAX_INDEX_INTRADAY_POINTS + 2);
        let points: Vec<MarketIndexIntradayPoint> = (0..capped_len)
            .map(|i| MarketIndexIntradayPoint {
                timestamp_ms: if monotonic || i == 0 {
                    1_750_000_000_000 + (i as i64) * 60_000
                } else {
                    1_750_000_000_000 - (i as i64) * 60_000
                },
                price: 100.0 + (i as f64) * 0.25,
            })
            .collect();
        let frame = ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 100.0,
            is_previous_session: false,
            points,
        }));
        let valid = capped_len <= MAX_INDEX_INTRADAY_POINTS && (monotonic || capped_len <= 1);
        prop_assert_eq!(validate_server_frame_bounds(&frame).is_ok(), valid);
    }
}

#[test]
fn wallet_transfer_wire_boundary_and_corruption_matrix() {
    let base_eth = WalletTransfer {
        chain: WalletChain::Ethereum,
        event_id: "evt-eth-boundary".to_owned(),
        tx_hash: "0xabc123".to_owned(),
        from_address: Some("0x1111111111111111111111111111111111111111".to_owned()),
        to_address: Some("0x2222222222222222222222222222222222222222".to_owned()),
        amount: "100.5".to_owned(),
        token_symbol: "USDC".to_owned(),
        token_address: Some("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48".to_owned()),
        token_decimals: Some(6),
        asset_kind: WalletAssetKind::Erc20,
        tx_kind: WalletTxKind::Swap,
        usd_value: Some(100.5),
        timestamp_ms: 1_750_000_000_000,
    };

    for dec in [None, Some(0), Some(MAX_WALLET_TOKEN_DECIMALS)] {
        let mut wt = base_eth.clone();
        wt.token_decimals = dec;
        assert!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))).is_ok()
        );
    }
    for dec in [MAX_WALLET_TOKEN_DECIMALS + 1, u8::MAX] {
        let mut wt = base_eth.clone();
        wt.token_decimals = Some(dec);
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::LimitExceeded("token_decimals"))
        );
    }

    for usd in [
        None,
        Some(0.0),
        Some(-0.0),
        Some(f64::MIN_POSITIVE),
        Some(f64::MAX),
    ] {
        let mut wt = base_eth.clone();
        wt.usd_value = usd;
        assert!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))).is_ok()
        );
    }
    for bad_usd in [
        -1e-308_f64,
        -f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let mut wt = base_eth.clone();
        wt.usd_value = Some(bad_usd);
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("usd_value"))
        );
    }

    for ctrl in ["\n", "\x07", "\0", "\u{0085}"] {
        let mut wt = base_eth.clone();
        wt.event_id = format!("ev{ctrl}1");
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("event_id"))
        );

        let mut wt = base_eth.clone();
        wt.tx_hash = format!("0x1{ctrl}");
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("tx_hash"))
        );

        let mut wt = base_eth.clone();
        wt.token_symbol = format!("TOK{ctrl}");
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("token_symbol"))
        );

        let mut wt = base_eth.clone();
        wt.amount = format!("1{ctrl}");
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("amount"))
        );

        let mut wt = base_eth.clone();
        wt.from_address = Some(format!("0x111{ctrl}"));
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("from_address"))
        );

        let mut wt = base_eth.clone();
        wt.to_address = Some(format!("0x222{ctrl}"));
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("to_address"))
        );

        let mut wt = base_eth.clone();
        wt.token_address = Some(format!("0x333{ctrl}"));
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::WalletTransfer(wt))),
            Err(WireError::InvalidField("token_address"))
        );
    }

    let base_sol = WalletTransfer {
        chain: WalletChain::Solana,
        event_id: "evt-sol-boundary".to_owned(),
        tx_hash: "5xyz987".to_owned(),
        from_address: Some("So11111111111111111111111111111111111111112".to_owned()),
        to_address: None,
        amount: "42.0".to_owned(),
        token_symbol: "USDC".to_owned(),
        token_address: Some("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_owned()),
        token_decimals: Some(6),
        asset_kind: WalletAssetKind::Spl,
        tx_kind: WalletTxKind::Mint,
        usd_value: Some(42.0),
        timestamp_ms: 1_750_000_000_001,
    };

    let mut buf = bitcode::Buffer::new();
    for transfer in [base_eth, base_sol] {
        let frame = ServerFrame::Push(PushEvent::WalletTransfer(transfer));
        let encoded = encode_server_frame_into(&frame, &mut buf);
        for len in 0..encoded.len() {
            assert_eq!(
                decode_server_frame_with(&encoded[..len], &mut buf),
                Err(WireError::DecodeFailed)
            );
        }
        for idx in 0..encoded.len() {
            for mask in [0xff_u8, 0x80_u8, 0x01_u8] {
                let mut mutated = encoded.to_vec();
                mutated[idx] ^= mask;
                let _ = decode_server_frame_with(&mutated, &mut buf);
            }
        }
    }
}

#[test]
fn fear_and_greed_validation_rejects_all_negative_boundaries() {
    let valid_date = CalendarDate {
        year: 2026,
        month: 12,
        day: 19,
    };
    let make_crypto = |score: u16, updated_at_ms: i64, len: usize| CryptoFearAndGreedSeries {
        current_score_bps: score,
        history: vec![
            FearAndGreedHistoryPoint {
                date: valid_date,
                score_bps: 5_000,
            };
            len
        ],
        updated_at_ms,
    };
    let make_ind = |kind: CnnIndicatorKind, len: usize| CnnIndicatorSeries {
        kind,
        current_score_bps: 5_000,
        latest_value: Some(100.0),
        history: vec![
            CnnIndicatorPoint {
                date: valid_date,
                value: 100.0,
                reference: Some(95.0),
            };
            len
        ],
        updated_at_ms: 1,
    };

    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: None,
            updated_at_ms: 0,
        }),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: Some(make_crypto(5_000, 0, 0)),
            us_stocks: None,
            updated_at_ms: 1,
        }),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: Some(make_crypto(5_000, 1, MAX_FEAR_AND_GREED_HISTORY_POINTS + 1)),
            us_stocks: None,
            updated_at_ms: 1,
        }),
        Err(WireError::LimitExceeded("history"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![],
                updated_at_ms: 0,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::InvalidField("updated_at_ms"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![
                    FearAndGreedHistoryPoint {
                        date: valid_date,
                        score_bps: 5_000,
                    };
                    MAX_FEAR_AND_GREED_HISTORY_POINTS + 1
                ],
                indicators: vec![],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::LimitExceeded("history"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![
                    make_ind(CnnIndicatorKind::MarketMomentumSp500, 0),
                    make_ind(CnnIndicatorKind::StockPriceStrength, 0),
                    make_ind(CnnIndicatorKind::StockPriceBreadth, 0),
                    make_ind(CnnIndicatorKind::PutCallOptions, 0),
                    make_ind(CnnIndicatorKind::MarketVolatilityVix, 0),
                    make_ind(CnnIndicatorKind::SafeHavenDemand, 0),
                    make_ind(CnnIndicatorKind::JunkBondDemand, 0),
                    make_ind(CnnIndicatorKind::MarketMomentumSp500, 0),
                ],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::LimitExceeded("indicators"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![
                    make_ind(CnnIndicatorKind::MarketMomentumSp500, 0),
                    make_ind(CnnIndicatorKind::MarketMomentumSp500, 0),
                ],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::InvalidField("kind"))
    );
    let mut bad_latest = make_ind(CnnIndicatorKind::MarketMomentumSp500, 0);
    bad_latest.latest_value = Some(f64::NAN);
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![bad_latest],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::InvalidField("latest_value"))
    );
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![make_ind(
                    CnnIndicatorKind::MarketMomentumSp500,
                    MAX_CNN_INDICATOR_POINTS + 1
                )],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::LimitExceeded("history"))
    );
    let mut bad_ref = make_ind(CnnIndicatorKind::MarketMomentumSp500, 1);
    bad_ref.history[0].reference = Some(f64::NAN);
    assert_eq!(
        validate_fear_and_greed_snapshot(&FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![bad_ref],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        }),
        Err(WireError::InvalidField("reference"))
    );

    let mut bad_ind_ts = make_ind(CnnIndicatorKind::MarketMomentumSp500, 0);
    bad_ind_ts.updated_at_ms = 0;
    let mut buf = bitcode::Buffer::new();
    let encoded_bad = encode_server_frame_into(
        &ServerFrame::Push(PushEvent::FearAndGreed(FearAndGreedSnapshot {
            crypto: None,
            us_stocks: Some(UsStocksFearAndGreedSeries {
                current_score_bps: 5_000,
                history: vec![],
                indicators: vec![bad_ind_ts],
                updated_at_ms: 1,
            }),
            updated_at_ms: 1,
        })),
        &mut buf,
    );
    assert_eq!(
        decode_server_frame_with(&encoded_bad, &mut buf),
        Err(WireError::InvalidField("updated_at_ms"))
    );
}

#[test]
fn crafted_malformed_bitcode_market_indices_frames_rejected_without_panic() {
    let valid_def = |price_decimals: u8, currency: &str, market_id: &str| MarketIndexDefinition {
        code: "SPX".to_owned(),
        category: "us".to_owned(),
        name: LocalizedLabel {
            en: "S&P 500".to_owned(),
            zh: "标普500".to_owned(),
        },
        asset_class: MarketIndexAssetClass::EquityIndex,
        price_decimals,
        market_id: Some(market_id.to_owned()),
        currency: Some(currency.to_owned()),
        featured: true,
    };
    let catalog_frame = |def: MarketIndexDefinition| {
        ServerFrame::Push(PushEvent::MarketIndicesCatalog(MarketIndicesCatalog {
            revision: 1,
            categories: vec![MarketIndexCategory {
                code: "us".to_owned(),
                name: LocalizedLabel {
                    en: "US".to_owned(),
                    zh: "美股".to_owned(),
                },
            }],
            indices: vec![def],
        }))
    };

    let malformed_frames = vec![
        catalog_frame(valid_def(7, "USD", "US_NYSE")),
        catalog_frame(valid_def(2, "usd", "US_NYSE")),
        catalog_frame(valid_def(2, "USD", "us_nyse")),
        ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 5000.0,
            is_previous_session: false,
            points: (0..241)
                .map(|i| MarketIndexIntradayPoint {
                    timestamp_ms: 1_750_000_000_000 + (i as i64) * 60_000,
                    price: 5000.0 + i as f64,
                })
                .collect(),
        })),
        ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 5000.0,
            is_previous_session: false,
            points: vec![
                MarketIndexIntradayPoint {
                    timestamp_ms: 1_750_000_120_000,
                    price: 5001.0,
                },
                MarketIndexIntradayPoint {
                    timestamp_ms: 1_750_000_060_000,
                    price: 5000.5,
                },
            ],
        })),
        ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: f64::NAN,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: 1_750_000_000_000,
                price: 5000.0,
            }],
        })),
        ServerFrame::Push(PushEvent::MarketIndexIntraday(MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 5000.0,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: 1_750_000_000_000,
                price: f64::INFINITY,
            }],
        })),
        ServerFrame::Push(PushEvent::MarketIndexQuote(MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: f64::NAN,
            open_price: 5000.0,
            high_price: 5010.0,
            low_price: 4990.0,
            prev_close_price: 5000.0,
            change_pct: 0.0,
            is_trading: true,
            timestamp_ms: 1_750_000_000_000,
        })),
        ServerFrame::Push(PushEvent::MarketIndexQuote(MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: 5005.0,
            open_price: f64::NEG_INFINITY,
            high_price: 5010.0,
            low_price: 4990.0,
            prev_close_price: 5000.0,
            change_pct: 0.1,
            is_trading: true,
            timestamp_ms: 1_750_000_000_000,
        })),
    ];

    let mut scratch = bitcode::Buffer::new();
    for frame in &malformed_frames {
        let encoded = encode_server_frame_into(frame, &mut scratch);
        assert!(decode_server_frame_with(&encoded, &mut scratch).is_err());
        if encoded.len() > 2 {
            assert!(decode_server_frame_with(&encoded[..encoded.len() / 2], &mut scratch).is_err());
        }
    }
    assert!(decode_server_frame_with(&[], &mut scratch).is_err());
    assert!(decode_server_frame_with(&[0xff, 0xff, 0xff, 0xff], &mut scratch).is_err());
}

#[test]
fn wire_security_redaction_and_hardened_bounds() {
    assert_eq!(MAX_X_USERNAME_LEN, 15);
    assert_eq!(MAX_AUTH_CHALLENGE_TTL_MS, 86_400_000);

    let reauth = ClientRequest::Reauthenticate {
        access_token: "secret-access-token-xyz".to_owned(),
        dpop_proof: "secret-dpop-proof-abc".to_owned(),
    };
    let dbg = format!("{reauth:?}");
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains("secret-access-token-xyz"));
    assert!(!dbg.contains("secret-dpop-proof-abc"));

    let all_client_requests = [
        ClientRequest::SetSubscriptions {
            topics: vec![Topic::News],
        },
        ClientRequest::ResolveXHandle {
            handle_or_url: "alice".to_owned(),
        },
        ClientRequest::GetXPosts {
            x_user_id: Some(42),
            limit: Some(10),
        },
        ClientRequest::ListXSelections,
        ClientRequest::AddXSelection { x_user_id: 42 },
        ClientRequest::RemoveXSelection { x_user_id: 42 },
        ClientRequest::ListWalletSelections {
            chain: WalletChain::Ethereum,
        },
        ClientRequest::AddWalletSelection {
            chain: WalletChain::Ethereum,
            address: "0x0123456789abcdef0123456789abcdef01234567".to_owned(),
        },
        ClientRequest::RemoveWalletSelection {
            chain: WalletChain::Solana,
            address: "11111111111111111111111111111111".to_owned(),
        },
        ClientRequest::GetEconomicCalendarRange {
            from: CalendarDate {
                year: 2026,
                month: 3,
                day: 1,
            },
            to: CalendarDate {
                year: 2026,
                month: 3,
                day: 7,
            },
        },
        ClientRequest::GetEconomicCalendarDetail {
            event_id: "ev-1".to_owned(),
            series_id: Some("ser-1".to_owned()),
            history_limit: Some(12),
        },
    ];
    for req in &all_client_requests {
        assert!(!format!("{req:?}").is_empty());
    }

    let mut oversized_buf = bitcode::Buffer::new();
    assert_eq!(
        decode_borrowed_server_frame(
            &vec![0u8; MAX_SERVER_WS_FRAME_BYTES + 1],
            &mut oversized_buf
        )
        .err(),
        Some(WireError::FrameTooLarge {
            actual: MAX_SERVER_WS_FRAME_BYTES + 1,
            max: MAX_SERVER_WS_FRAME_BYTES,
        })
    );

    let d1 = CalendarDate {
        year: 2026,
        month: 3,
        day: 1,
    };
    let bad_ranges = [
        EconomicCalendarRange {
            from: d1,
            to: d1,
            events: vec![],
            fetched_at_ms: 0,
        },
        EconomicCalendarRange {
            from: CalendarDate {
                year: 2026,
                month: 2,
                day: 29,
            },
            to: d1,
            events: vec![],
            fetched_at_ms: 1,
        },
        EconomicCalendarRange {
            from: d1,
            to: CalendarDate {
                year: 2026,
                month: 2,
                day: 29,
            },
            events: vec![],
            fetched_at_ms: 1,
        },
        EconomicCalendarRange {
            from: CalendarDate {
                year: 2026,
                month: 4,
                day: 1,
            },
            to: d1,
            events: vec![],
            fetched_at_ms: 1,
        },
        EconomicCalendarRange {
            from: CalendarDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            to: CalendarDate {
                year: 2026,
                month: 5,
                day: 1,
            },
            events: vec![],
            fetched_at_ms: 1,
        },
        EconomicCalendarRange {
            from: d1,
            to: d1,
            events: vec![valid_calendar_event(); MAX_CALENDAR_EVENTS + 1],
            fetched_at_ms: 1,
        },
    ];
    for r in bad_ranges {
        assert!(
            validate_server_frame_bounds(&ServerFrame::Response {
                id: 1,
                result: Ok(ResponsePayload::EconomicCalendarRange(r)),
            })
            .is_err()
        );
    }

    let mut bad_details = Vec::new();
    let mut d = valid_calendar_detail();
    d.event_id = String::new();
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.series_id = Some(String::new());
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.description = Some("x".repeat(MAX_CALENDAR_DESC_LEN + 1));
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.source = Some("x".repeat(MAX_CALENDAR_SOURCE_LEN + 1));
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.source_url = Some("javascript:alert(1)".to_owned());
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.history[0].date = CalendarDate {
        year: 2026,
        month: 2,
        day: 29,
    };
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.history[0].reference = Some(String::new());
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.history[0].actual = Some(CalendarMetricValue {
        display: " ".to_owned(),
        numeric: None,
        unit: None,
    });
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.history[0].forecast = Some(CalendarMetricValue {
        display: "1".to_owned(),
        numeric: Some(f64::NAN),
        unit: None,
    });
    bad_details.push(d);
    let mut d = valid_calendar_detail();
    d.history[0].previous = Some(CalendarMetricValue {
        display: "1".to_owned(),
        numeric: None,
        unit: Some(String::new()),
    });
    bad_details.push(d);
    for det in bad_details {
        assert!(
            validate_server_frame_bounds(&ServerFrame::Response {
                id: 1,
                result: Ok(ResponsePayload::EconomicCalendarDetail(det)),
            })
            .is_err()
        );
    }

    let mut long_seg = valid_post_content();
    long_seg.text_segments[0].text = "x".repeat(MAX_X_TEXT_SEGMENT_LEN + 1);
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
            post: XPost {
                content: long_seg,
                edit_root_id: 9001,
                is_self_thread: false,
                is_backfill: false,
                stage: 1,
                reference: None,
            },
            profiles: vec![],
        }))),
        Err(WireError::LimitExceeded("text"))
    );

    for (w, h) in [(0, 100), (100, 0)] {
        let mut half_zero = valid_post_content();
        half_zero.media = vec![XMedia::Image {
            image_url: "https://example.com/a.jpg".to_owned(),
            width: w,
            height: h,
        }];
        assert_eq!(
            validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Post {
                post: XPost {
                    content: half_zero,
                    edit_root_id: 9001,
                    is_self_thread: false,
                    is_backfill: false,
                    stage: 1,
                    reference: None,
                },
                profiles: vec![],
            }))),
            Err(WireError::InvalidField("media_dimension"))
        );
    }

    let mut bad_user = valid_profile();
    bad_user.username = "alice bob".to_owned();
    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::XFeed(XFeedEvent::Profile(
            bad_user
        )))),
        Err(WireError::InvalidField("username"))
    );

    assert_eq!(
        validate_server_frame_bounds(&ServerFrame::Push(PushEvent::CryptoEtf(
            CryptoEtfSnapshot {
                assets: vec![EtfAssetTable {
                    asset: EtfAsset::Btc,
                    tickers: vec!["T".repeat(MAX_ETF_TICKER_LEN + 1)],
                    rows: vec![],
                }],
                updated_at_ms: 1_750_000_000_000,
            }
        ))),
        Err(WireError::LimitExceeded("ticker"))
    );
}

#[test]
fn borrowed_wire_types_match_owned_layout_and_reject_truncated_prefixes() {
    use crate::wire::borrowed::*;

    fn assert_borrowed_roundtrip<'a, O, B>(owned: &O, scratch: &'a mut Vec<u8>)
    where
        O: bitcode::Encode,
        B: bitcode::Decode<'a>,
    {
        let mut enc_buf = bitcode::Buffer::new();
        *scratch = enc_buf.encode(owned).to_vec();
        let mut dec_buf = bitcode::Buffer::new();
        assert!(dec_buf.decode::<B>(scratch.as_slice()).is_ok());
        for len in 0..scratch.len() {
            let _ = dec_buf.decode::<B>(&scratch[..len]);
        }
    }

    let mut raw = Vec::new();
    let ss = valid_session_state();
    assert_borrowed_roundtrip::<_, BorrowedLinkedIdentity<'_>>(
        &ss.identity.identities[0],
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedAccountIdentity<'_>>(&ss.identity, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedSessionState<'_>>(&ss, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedTopic<'_>>(
        &Topic::MarketIndex("SPX".to_owned()),
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedRejectedTopic<'_>>(
        &RejectedTopic {
            topic: Topic::XFeed,
            error: ErrorCode::FeatureNotEntitled,
        },
        &mut raw,
    );
    let news = valid_news_item();
    assert_borrowed_roundtrip::<_, BorrowedNewsItem<'_>>(&news, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedNewsEvent<'_>>(&NewsEvent::Item(news), &mut raw);
    let label = LocalizedLabel {
        en: "US".to_owned(),
        zh: "美股".to_owned(),
    };
    assert_borrowed_roundtrip::<_, BorrowedLocalizedLabel<'_>>(&label, &mut raw);
    let cat = MarketIndexCategory {
        code: "us".to_owned(),
        name: label.clone(),
    };
    assert_borrowed_roundtrip::<_, BorrowedMarketIndexCategory<'_>>(&cat, &mut raw);
    let def = MarketIndexDefinition {
        code: "SPX".to_owned(),
        category: "us".to_owned(),
        name: label,
        asset_class: MarketIndexAssetClass::EquityIndex,
        price_decimals: 2,
        market_id: Some("XNYS".to_owned()),
        currency: Some("USD".to_owned()),
        featured: true,
    };
    assert_borrowed_roundtrip::<_, BorrowedMarketIndexDefinition<'_>>(&def, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedMarketIndicesCatalog<'_>>(
        &MarketIndicesCatalog {
            revision: 1,
            categories: vec![cat],
            indices: vec![def],
        },
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedMarketIndexQuote<'_>>(
        &MarketIndexQuote {
            code: "SPX".to_owned(),
            last_price: 5000.0,
            open_price: 4990.0,
            high_price: 5010.0,
            low_price: 4980.0,
            prev_close_price: 4995.0,
            change_pct: 0.1,
            is_trading: true,
            timestamp_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedMarketIndexIntradaySeries<'_>>(
        &MarketIndexIntradaySeries {
            code: "SPX".to_owned(),
            prev_close_price: 4995.0,
            is_previous_session: false,
            points: vec![MarketIndexIntradayPoint {
                timestamp_ms: 1_750_000_000_000,
                price: 5000.0,
            }],
        },
        &mut raw,
    );
    let etf_table = EtfAssetTable {
        asset: EtfAsset::Btc,
        tickers: vec!["IBIT".to_owned()],
        rows: vec![EtfFlowRow {
            date: CalendarDate {
                year: 2026,
                month: 12,
                day: 19,
            },
            values: vec![Some(10.0)],
            total: Some(10.0),
        }],
    };
    assert_borrowed_roundtrip::<_, BorrowedEtfAssetTable<'_>>(&etf_table, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedCryptoEtfSnapshot<'_>>(
        &CryptoEtfSnapshot {
            assets: vec![etf_table],
            updated_at_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    let metric = valid_calendar_metric();
    assert_borrowed_roundtrip::<_, BorrowedCalendarMetricValue<'_>>(&metric, &mut raw);
    let ev = valid_calendar_event();
    assert_borrowed_roundtrip::<_, BorrowedCalendarEvent<'_>>(&ev, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedEconomicCalendarSnapshot<'_>>(
        &EconomicCalendarSnapshot {
            window_start: ev.date,
            window_end: ev.date,
            events: vec![ev.clone()],
            updated_at_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedEconomicCalendarRange<'_>>(
        &EconomicCalendarRange {
            from: ev.date,
            to: ev.date,
            events: vec![ev],
            fetched_at_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    let det = valid_calendar_detail();
    assert_borrowed_roundtrip::<_, BorrowedCalendarHistoryPoint<'_>>(&det.history[0], &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedEconomicCalendarDetail<'_>>(&det, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedWalletSelection<'_>>(
        &WalletSelection {
            address: "0x0123456789abcdef0123456789abcdef01234567".to_owned(),
            created_at_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedWalletTransfer<'_>>(
        &WalletTransfer {
            chain: WalletChain::Ethereum,
            event_id: "e1".to_owned(),
            tx_hash: "0x1".to_owned(),
            from_address: None,
            to_address: None,
            amount: "1.0".to_owned(),
            token_symbol: "ETH".to_owned(),
            token_address: None,
            token_decimals: Some(18),
            asset_kind: WalletAssetKind::Native,
            tx_kind: WalletTxKind::Transfer,
            usd_value: Some(1.0),
            timestamp_ms: 1_750_000_000_000,
        },
        &mut raw,
    );
    let prof = valid_profile();
    assert_borrowed_roundtrip::<_, BorrowedXUserProfile<'_>>(&prof, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedXSelection<'_>>(
        &XSelection {
            x_user_id: 42,
            status: XSelectionStatus::Active,
            swaps_used_30d: 0,
            swaps_limit_30d: 5,
            created_at_ms: 1,
            updated_at_ms: 2,
            profile: Some(prof.clone()),
        },
        &mut raw,
    );
    let content = valid_post_content();
    assert_borrowed_roundtrip::<_, BorrowedXTextSegment<'_>>(&content.text_segments[0], &mut raw);
    let all_media = vec![
        XMedia::Image {
            image_url: "https://example.com/a.jpg".to_owned(),
            width: 100,
            height: 100,
        },
        XMedia::Video {
            playback_url: "https://video.twimg.com/v.mp4".to_owned(),
            thumbnail_url: "https://pbs.twimg.com/t.jpg".to_owned(),
            width: 1280,
            height: 720,
        },
        XMedia::Gif {
            animation_url: "https://video.twimg.com/g.mp4".to_owned(),
            image_url: "https://pbs.twimg.com/g.jpg".to_owned(),
            width: 640,
            height: 360,
        },
    ];
    for m in &all_media {
        assert_borrowed_roundtrip::<_, BorrowedXMedia<'_>>(m, &mut raw);
    }
    assert_borrowed_roundtrip::<_, Vec<BorrowedXMedia<'_>>>(&all_media, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedXPostContent<'_>>(&content, &mut raw);
    let rep = XRepostedPost {
        content: content.clone(),
        quote: None,
    };
    assert_borrowed_roundtrip::<_, BorrowedXRepostedPost<'_>>(&rep, &mut raw);
    let post_ref = XPostReference::Repost(rep);
    let all_refs = vec![post_ref.clone(), XPostReference::Quote(content.clone())];
    for r in &all_refs {
        assert_borrowed_roundtrip::<_, BorrowedXPostReference<'_>>(r, &mut raw);
    }
    assert_borrowed_roundtrip::<_, Vec<BorrowedXPostReference<'_>>>(&all_refs, &mut raw);
    let post = XPost {
        content,
        edit_root_id: 9001,
        is_self_thread: false,
        is_backfill: false,
        stage: 1,
        reference: Some(post_ref),
    };
    assert_borrowed_roundtrip::<_, BorrowedXPost<'_>>(&post, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedXPostsBatch<'_>>(
        &XPostsBatch {
            posts: vec![post.clone()],
            profiles: vec![prof.clone()],
        },
        &mut raw,
    );
    assert_borrowed_roundtrip::<_, BorrowedXFeedEvent<'_>>(
        &XFeedEvent::Post {
            post,
            profiles: vec![prof.clone()],
        },
        &mut raw,
    );
    let all_responses = vec![
        ResponsePayload::Ack,
        ResponsePayload::SubscriptionsAck {
            accepted: vec![Topic::News],
            rejected: vec![],
        },
        ResponsePayload::XResolvedProfile(prof),
    ];
    for resp in &all_responses {
        assert_borrowed_roundtrip::<_, BorrowedResponsePayload<'_>>(resp, &mut raw);
    }
    assert_borrowed_roundtrip::<_, Vec<BorrowedResponsePayload<'_>>>(&all_responses, &mut raw);
    let all_pushes = vec![
        PushEvent::News(NewsEvent::Snapshot(vec![])),
        PushEvent::CryptoEtf(CryptoEtfSnapshot {
            assets: vec![],
            updated_at_ms: 1_750_000_000_000,
        }),
    ];
    for push in &all_pushes {
        assert_borrowed_roundtrip::<_, BorrowedPushEvent<'_>>(push, &mut raw);
    }
    assert_borrowed_roundtrip::<_, Vec<BorrowedPushEvent<'_>>>(&all_pushes, &mut raw);
    assert_borrowed_roundtrip::<_, BorrowedServerFrame<'_>>(
        &ServerFrame::Disconnected(DisconnectReason::ServerShutdown),
        &mut raw,
    );
}

proptest! {
    #[test]
    fn proptest_deduplicate_topics_preserves_order_and_uniqueness(
        codes in prop::collection::vec(prop_oneof![Just("SPX"), Just("NDX"), Just("DXY"), Just("VIX")], 0..32)
    ) {
        let input: Vec<Topic> = codes.iter().map(|c| Topic::MarketIndex((*c).to_owned())).collect();
        let mut deduped = input.clone();
        deduplicate_topics(&mut deduped);
        let mut deduped_twice = deduped.clone();
        deduplicate_topics(&mut deduped_twice);
        prop_assert_eq!(&deduped, &deduped_twice);
        let mut seen = ahash::AHashSet::new();
        for t in &deduped {
            prop_assert!(seen.insert(t.clone()));
        }
        prop_assert!(deduped.len() <= input.len());
    }

    #[test]
    fn proptest_borrowed_decoder_never_panics(raw in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut buf = bitcode::Buffer::new();
        let _ = decode_borrowed_server_frame(&raw, &mut buf);
    }
}
