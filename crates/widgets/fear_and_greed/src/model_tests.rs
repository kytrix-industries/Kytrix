use data_core::{stream::StreamCloseReason, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CnnIndicatorKind, CnnIndicatorPoint, CnnIndicatorSeries,
        CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot, UsStocksFearAndGreedSeries,
    },
    error::KytrixError,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::{controls::feedback::BadgeTone, reactive::ReactiveRuntime};
use widget::services::LanguageState;

use crate::{config::SentimentMarket, model::*};

fn test_lang() -> (ReactiveRuntime, LanguageState) {
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    );
    (rt, lang)
}

fn d(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

#[test]
fn sentiment_level_thresholds_for_crypto_and_us_stocks() {
    assert_eq!(SentimentLevel::ALL.len(), 5);
    for (idx, level) in SentimentLevel::ALL.iter().enumerate() {
        assert_eq!(SentimentLevel::from_band_index(idx), *level);
        assert_eq!(level.index(), idx);
    }
    assert_eq!(
        SentimentLevel::from_band_index(99),
        SentimentLevel::ExtremeGreed
    );

    assert_eq!(
        SentimentLevel::from_score_bps(1999, SentimentMarket::Crypto),
        SentimentLevel::ExtremeFear
    );
    assert_eq!(
        SentimentLevel::from_score_bps(2000, SentimentMarket::Crypto),
        SentimentLevel::Fear
    );
    assert_eq!(
        SentimentLevel::from_score_bps(4000, SentimentMarket::Crypto),
        SentimentLevel::Neutral
    );
    assert_eq!(
        SentimentLevel::from_score_bps(6000, SentimentMarket::Crypto),
        SentimentLevel::Greed
    );
    assert_eq!(
        SentimentLevel::from_score_bps(8000, SentimentMarket::Crypto),
        SentimentLevel::ExtremeGreed
    );

    assert_eq!(
        SentimentLevel::from_score_bps(2499, SentimentMarket::UsStocks),
        SentimentLevel::ExtremeFear
    );
    assert_eq!(
        SentimentLevel::from_score_bps(2500, SentimentMarket::UsStocks),
        SentimentLevel::Fear
    );
    assert_eq!(
        SentimentLevel::from_score_bps(4500, SentimentMarket::UsStocks),
        SentimentLevel::Neutral
    );
    assert_eq!(
        SentimentLevel::from_score_bps(5599, SentimentMarket::UsStocks),
        SentimentLevel::Neutral
    );
    assert_eq!(
        SentimentLevel::from_score_bps(5600, SentimentMarket::UsStocks),
        SentimentLevel::Greed
    );
    assert_eq!(
        SentimentLevel::from_score_bps(7600, SentimentMarket::UsStocks),
        SentimentLevel::ExtremeGreed
    );
    assert_eq!(
        SentimentLevel::from_score(200, SentimentMarket::UsStocks),
        SentimentLevel::ExtremeGreed
    );

    assert_eq!(SentimentLevel::ExtremeFear.badge_tone(), BadgeTone::Danger);
    assert_eq!(SentimentLevel::Fear.badge_tone(), BadgeTone::Warning);
    assert_eq!(SentimentLevel::Neutral.badge_tone(), BadgeTone::Neutral);
    assert_eq!(SentimentLevel::Greed.badge_tone(), BadgeTone::Success);
    assert_eq!(
        SentimentLevel::ExtremeGreed.badge_tone(),
        BadgeTone::Success
    );

    let (_rt, lang) = test_lang();
    for lvl in SentimentLevel::ALL {
        assert!(!lvl.range_label(SentimentMarket::Crypto).is_empty());
        assert!(!lvl.range_label(SentimentMarket::UsStocks).is_empty());
        assert!(!lvl.localized_label(&lang).is_empty());
    }
}

#[test]
fn snapshot_from_model_sorts_dedups_and_rejects_invalid_data() {
    let empty = FearAndGreedSnapshot::from_model(ModelFearAndGreedSnapshot {
        crypto: None,
        us_stocks: None,
        updated_at_ms: ts(1_700_000_000_000),
    })
    .expect("empty valid");
    assert!(empty.is_empty());
    assert!(!empty.has_market(SentimentMarket::Crypto));
    assert!(!empty.has_market(SentimentMarket::UsStocks));

    let raw = ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 6150,
            history: vec![
                FearAndGreedHistoryPoint {
                    date: d(2026, 5, 3),
                    score_bps: 6150,
                },
                FearAndGreedHistoryPoint {
                    date: d(2026, 5, 1),
                    score_bps: 4100,
                },
                FearAndGreedHistoryPoint {
                    date: d(2026, 5, 1),
                    score_bps: 4200,
                },
            ],
            updated_at_ms: ts(1_700_000_100_000),
        }),
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 5540,
            history: vec![FearAndGreedHistoryPoint {
                date: d(2026, 5, 2),
                score_bps: 5540,
            }],
            indicators: vec![
                CnnIndicatorSeries {
                    kind: CnnIndicatorKind::JunkBondDemand,
                    current_score_bps: 5000,
                    latest_value: Some(1.42),
                    history: vec![
                        CnnIndicatorPoint {
                            date: d(2026, 5, 2),
                            value: 1.42,
                            reference: None,
                        },
                        CnnIndicatorPoint {
                            date: d(2026, 5, 1),
                            value: 1.35,
                            reference: None,
                        },
                        CnnIndicatorPoint {
                            date: d(2026, 5, 1),
                            value: 1.38,
                            reference: None,
                        },
                    ],
                    updated_at_ms: ts(1_700_000_100_000),
                },
                CnnIndicatorSeries {
                    kind: CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 6200,
                    latest_value: Some(5400.5),
                    history: vec![CnnIndicatorPoint {
                        date: d(2026, 5, 2),
                        value: 5400.5,
                        reference: Some(5300.0),
                    }],
                    updated_at_ms: ts(1_700_000_100_000),
                },
                CnnIndicatorSeries {
                    kind: CnnIndicatorKind::MarketMomentumSp500,
                    current_score_bps: 1000,
                    latest_value: Some(1.0),
                    history: vec![],
                    updated_at_ms: ts(1_700_000_100_000),
                },
            ],
            updated_at_ms: ts(1_700_000_100_000),
        }),
        updated_at_ms: ts(1_700_000_100_000),
    };

    let parsed = FearAndGreedSnapshot::from_model(raw).expect("valid");
    assert!(!parsed.is_empty());
    assert!(parsed.has_market(SentimentMarket::Crypto));
    assert!(parsed.has_market(SentimentMarket::UsStocks));

    let crypto = parsed.crypto.as_ref().expect("crypto");
    assert_eq!(crypto.history.len(), 2);
    assert_eq!(crypto.history[0].date, d(2026, 5, 1));
    assert_eq!(crypto.history[0].score_bps, 4200);
    assert_eq!(crypto.history[1].date, d(2026, 5, 3));

    let us = parsed.us_stocks.as_ref().expect("us");
    assert_eq!(us.indicators.len(), 2);
    assert_eq!(us.indicators[0].kind, CnnIndicatorKind::MarketMomentumSp500);
    assert_eq!(us.indicators[0].current_score_bps, 6200);
    assert_eq!(us.indicators[1].kind, CnnIndicatorKind::JunkBondDemand);
    assert_eq!(us.indicators[1].history.len(), 2);
    assert!((us.indicators[1].history[0].value - 1.38).abs() < 1e-9);

    let bad_score = ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 10_001,
            history: vec![],
            updated_at_ms: ts(1_700_000_000_000),
        }),
        us_stocks: None,
        updated_at_ms: ts(1_700_000_000_000),
    };
    assert_eq!(
        FearAndGreedSnapshot::from_model(bad_score),
        Err(FearAndGreedDataError::ScoreOutOfRange { value: 10_001 })
    );

    let bad_date = ModelFearAndGreedSnapshot {
        crypto: Some(CryptoFearAndGreedSeries {
            current_score_bps: 5000,
            history: vec![FearAndGreedHistoryPoint {
                date: d(2026, 2, 30),
                score_bps: 5000,
            }],
            updated_at_ms: ts(1_700_000_000_000),
        }),
        us_stocks: None,
        updated_at_ms: ts(1_700_000_000_000),
    };
    assert_eq!(
        FearAndGreedSnapshot::from_model(bad_date),
        Err(FearAndGreedDataError::InvalidDate {
            date: d(2026, 2, 30)
        })
    );

    let bad_latest = ModelFearAndGreedSnapshot {
        crypto: None,
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 5000,
            history: vec![],
            indicators: vec![CnnIndicatorSeries {
                kind: CnnIndicatorKind::MarketVolatilityVix,
                current_score_bps: 5000,
                latest_value: Some(f64::NAN),
                history: vec![],
                updated_at_ms: ts(1_700_000_000_000),
            }],
            updated_at_ms: ts(1_700_000_000_000),
        }),
        updated_at_ms: ts(1_700_000_000_000),
    };
    assert_eq!(
        FearAndGreedSnapshot::from_model(bad_latest),
        Err(FearAndGreedDataError::NonFiniteIndicator {
            kind: CnnIndicatorKind::MarketVolatilityVix
        })
    );

    let bad_ref = ModelFearAndGreedSnapshot {
        crypto: None,
        us_stocks: Some(UsStocksFearAndGreedSeries {
            current_score_bps: 5000,
            history: vec![],
            indicators: vec![CnnIndicatorSeries {
                kind: CnnIndicatorKind::PutCallOptions,
                current_score_bps: 5000,
                latest_value: Some(0.9),
                history: vec![CnnIndicatorPoint {
                    date: d(2026, 5, 1),
                    value: 0.9,
                    reference: Some(f64::INFINITY),
                }],
                updated_at_ms: ts(1_700_000_000_000),
            }],
            updated_at_ms: ts(1_700_000_000_000),
        }),
        updated_at_ms: ts(1_700_000_000_000),
    };
    assert_eq!(
        FearAndGreedSnapshot::from_model(bad_ref),
        Err(FearAndGreedDataError::NonFiniteIndicator {
            kind: CnnIndicatorKind::PutCallOptions
        })
    );
}

#[test]
fn errors_and_formatting_helpers_cover_all_variants() {
    let (_rt, lang) = test_lang();

    let e1 = FearAndGreedError::from(KytrixError::EntitlementRequired);
    assert!(e1.is_entitlement_required());
    assert_eq!(e1.code(), "entitlement_required");
    assert!(!e1.to_failure_spec(&lang).message.resolve(&lang).is_empty());

    let e2 = FearAndGreedError::from(StreamCloseReason::Authentication);
    assert!(!e2.is_entitlement_required());
    assert!(!e2.localized_message(&lang).is_empty());

    let e3 = FearAndGreedError::from(StreamCloseReason::EntitlementRequired);
    assert!(e3.is_entitlement_required());

    let e4 = FearAndGreedError::from(StreamCloseReason::ServiceClosed);
    assert!(!e4.code().is_empty());
    assert!(!e4.localized_message(&lang).is_empty());

    let e5 = FearAndGreedError::Unavailable;
    assert_eq!(e5.code(), "unavailable");
    assert!(!e5.localized_message(&lang).is_empty());

    let e6 = FearAndGreedError::from(KytrixError::Network {
        reason: SmolStr::new_static("timeout"),
    });
    assert!(!e6.localized_message(&lang).is_empty());

    let e7 = FearAndGreedError::Data(FearAndGreedDataError::InvalidDate {
        date: d(2026, 2, 30),
    });
    assert_eq!(e7.code(), "invalid_date");
    assert!(!e7.localized_message(&lang).is_empty());

    let e8 = FearAndGreedError::Data(FearAndGreedDataError::ScoreOutOfRange { value: 12_300 });
    assert_eq!(e8.code(), "score_out_of_range");
    assert!(!e8.localized_message(&lang).is_empty());

    let e9 = FearAndGreedError::Data(FearAndGreedDataError::NonFiniteIndicator {
        kind: CnnIndicatorKind::SafeHavenDemand,
    });
    assert_eq!(e9.code(), "non_finite_indicator");
    assert!(!e9.localized_message(&lang).is_empty());

    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required</p>").as_str(),
        "Sign in required"
    );
    assert_eq!(strip_paragraph_markup("<p>Hello</p>").as_str(), "Hello");
    assert!(!logged_out_notice(&lang).title.resolve(&lang).is_empty());

    assert!((score_bps_to_f64(5432) - 54.32).abs() < 1e-9);
    assert!((score_bps_to_f32(5432) - 54.32).abs() < 1e-5);
    assert_eq!(score_bps_rounded_u8(5449), 54);
    assert_eq!(score_bps_rounded_u8(5450), 55);
    assert_eq!(format_score_int(5450).as_str(), "55");
    assert_eq!(
        format_score_hover(5540, SentimentMarket::Crypto).as_str(),
        "55"
    );
    assert_eq!(
        format_score_hover(5540, SentimentMarket::UsStocks).as_str(),
        "55.4"
    );
    assert_eq!(
        format_score_delta_int(6200, 5000),
        (SmolStr::new_static("+12"), 12)
    );
    assert_eq!(
        format_score_delta_int(4000, 5000),
        (SmolStr::new_static("-10"), -10)
    );
    assert_eq!(
        format_score_delta_int(5000, 5000),
        (SmolStr::new_static("0"), 0)
    );

    assert_eq!(
        format_indicator_value(CnnIndicatorKind::MarketMomentumSp500, f64::NAN).as_str(),
        MISSING_VALUE
    );
    for kind in CnnIndicatorKind::ALL {
        assert!(!format_indicator_value(kind, 12.345).is_empty());
        assert!(!cnn_indicator_name_key(kind).is_empty());
        assert!(!cnn_indicator_desc_key(kind).is_empty());
    }
    assert!(cnn_indicator_ref_label_key(CnnIndicatorKind::MarketMomentumSp500).is_some());
    assert!(cnn_indicator_ref_label_key(CnnIndicatorKind::MarketVolatilityVix).is_some());
    assert!(cnn_indicator_ref_label_key(CnnIndicatorKind::PutCallOptions).is_none());

    assert_eq!(format_point_date(d(2026, 4, 7)).as_str(), "2026-04-07");
    assert_eq!(format_short_date(d(2026, 4, 7)).as_str(), "04-07");
    assert_eq!(format_utc_offset(UtcOffset::UTC).as_str(), "UTC");
    assert_eq!(
        format_utc_offset(UtcOffset::from_hms(8, 0, 0).expect("offset")).as_str(),
        "UTC+08:00"
    );
    assert_eq!(
        format_utc_offset(UtcOffset::from_hms(-5, -30, 0).expect("offset")).as_str(),
        "UTC-05:30"
    );
    assert_eq!(
        format_observed_timestamp(0, UtcOffset::UTC).as_str(),
        "1970-01-01 00:00"
    );
    assert_eq!(format_relative_age(0, 1000, &lang).as_str(), MISSING_VALUE);
    assert!(!format_relative_age(1_000_000, 1_010_000, &lang).is_empty());
    assert!(!format_relative_age(1_000_000, 1_600_000, &lang).is_empty());
    assert!(!format_relative_age(1_000_000, 10_000_000, &lang).is_empty());
    assert!(!format_relative_age(1_000_000, 200_000_000, &lang).is_empty());
}
