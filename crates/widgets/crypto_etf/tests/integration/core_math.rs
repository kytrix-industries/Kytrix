use std::collections::{BTreeMap, HashSet};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EtfAsset as ModelEtfAsset, EtfAssetTable, EtfFlowRow,
        OptFiniteF64,
    },
    error::KytrixError,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::{Date, Duration, Month, UtcOffset};
use ui::{
    canvas::CanvasLayer, controls::plot::scale::PlotRect, reactive::ReactiveRuntime, theme::Theme,
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    persistence::{
        VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
    },
    services::LanguageState,
};
use widget_crypto_etf::{
    analytics::{
        BarIssuerBreakdown, EtfProjection, IssuerLeaderboardRow, IssuersCompareSet,
        LedgerSummaryStats, ResampledBar, StreakSummary, build_issuer_rows, compute_ledger_summary,
        resolve_issuers_compare_set, sort_issuer_rows, update_issuer_row_color_slots,
    },
    config::{
        CryptoEtfConfig, DEFAULT_ISSUERS_COMPARE_COUNT, EtfBarMode, EtfGranularity, EtfMaPeriod,
        EtfView, EtfWindow, IssuerSortColumn, IssuerSortSpec, MAX_COMPARE_FUNDS,
    },
    model::{
        EtfAsset, EtfAssetMatrix, EtfError, EtfParseError, EtfSnapshot, MAX_ETF_DAYS_PER_ASSET,
        MAX_ETF_TICKERS, TickerDayCounts, all_tickers_mask, format_axis_tick, format_header_date,
        format_money, format_month_date, format_short_date, format_signed_money,
        format_updated_time, format_week_range, format_win_rate, strip_paragraph_markup,
    },
    scene::{
        EtfSceneScratch, FlowBaseSceneInput, FlowHoverCardData, FlowHoverInput, FlowLegend,
        IssuersBaseSceneInput, IssuersHoverCardData, IssuersHoverInput, MAX_FLOW_LEGEND_ITEMS,
        build_flow_base_scene, build_flow_legend, build_issuers_base_scene, clamp_plot_cursor,
        evaluate_flow_hover, evaluate_issuers_hover,
    },
    viewport::{DEFAULT_VISIBLE_BARS, EtfViewport, MIN_VISIBLE_BARS, VisibleRange},
    widget::CryptoEtfWidget,
};

fn cal(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

fn opt_f(v: f64) -> OptFiniteF64 {
    OptFiniteF64::some(v).expect("finite f64")
}

fn opt_o(v: Option<f64>) -> OptFiniteF64 {
    OptFiniteF64::from_option(v).expect("optional finite f64")
}

fn calendar_date(date: Date) -> CalendarDate {
    CalendarDate {
        year: date.year() as i16,
        month: u8::from(date.month()),
        day: date.day(),
    }
}

fn make_lang() -> LanguageState {
    let mut reactive = ReactiveRuntime::new();
    let store = i18n_locales::catalog::embedded();
    let translate = Translate::new(store, Locale::En);
    LanguageState::new(&mut reactive, translate)
}

fn build_sample_snapshot() -> CryptoEtfSnapshot {
    let mut btc_rows = Vec::with_capacity(40);
    let start_julian = Date::from_calendar_date(2026, Month::February, 4)
        .expect("start date")
        .to_julian_day();
    for offset in 0..40_i32 {
        let date = calendar_date(Date::from_julian_day(start_julian + offset).expect("day date"));
        let row = if offset == 39 {
            EtfFlowRow {
                date,
                values: vec![opt_f(120.5), opt_f(-45.2)],
                total: opt_f(75.3),
            }
        } else if offset == 0 {
            EtfFlowRow {
                date,
                values: vec![opt_f(1_000.0), OptFiniteF64::NONE],
                total: opt_f(1_000.0),
            }
        } else if offset % 3 == 0 {
            EtfFlowRow {
                date,
                values: vec![opt_f(50.0), opt_f(-80.0)],
                total: opt_f(-30.0),
            }
        } else {
            EtfFlowRow {
                date,
                values: vec![opt_f(40.0), opt_f(10.0)],
                total: opt_f(50.0),
            }
        };
        btc_rows.push(row);
    }

    let eth_rows = vec![
        EtfFlowRow {
            date: cal(2026, 3, 11),
            values: vec![opt_f(210.0), opt_f(40.0)],
            total: opt_f(250.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 15),
            values: vec![opt_f(-80.5), opt_f(20.0)],
            total: opt_f(-60.5),
        },
    ];

    let hype_rows = vec![EtfFlowRow {
        date: cal(2026, 3, 15),
        values: vec![opt_f(12.5)],
        total: opt_f(12.5),
    }];

    CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
                rows: btc_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Eth,
                tickers: vec![SmolStr::new_static("ETHA"), SmolStr::new_static("FETH")],
                rows: eth_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Hype,
                tickers: vec![SmolStr::new_static("BHYP")],
                rows: hype_rows,
            },
        ],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("valid ts"),
    }
}

#[test]
fn descriptor_config_v2_and_error_codes() {
    assert_eq!(CryptoEtfWidget::DESCRIPTOR.id.as_str(), "kytrix.crypto_etf");
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.display_name_key,
        "widget.names.crypto_etf"
    );
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.crypto_etf")
    );
    assert_eq!(CryptoEtfWidget::DESCRIPTOR.category, WidgetCategory::Macro);
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        CryptoEtfConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    assert_eq!(EtfWindow::ALL.len(), 7);
    assert_eq!(EtfWindow::Days7.index(), 0);
    assert_eq!(EtfWindow::from_index(0), Some(EtfWindow::Days7));
    assert_eq!(EtfWindow::Days7.id(), "days_7");
    assert_eq!(EtfWindow::Days7.label_key(), "widget.crypto_etf.window_7d");

    let custom_cfg = CryptoEtfConfig {
        asset: EtfAsset::Eth,
        view: EtfView::Issuers,
        flow_funds: vec![SmolStr::new_static("ETHA")],
        flow_granularity: EtfGranularity::Daily,
        flow_window: EtfWindow::Days7,
        bar_mode: EtfBarMode::Stacked,
        show_cumulative: false,
        ma_period: EtfMaPeriod::Days7,
        issuers_window: EtfWindow::Days180,
        issuers_compare_funds: vec![SmolStr::new_static("ETHA"), SmolStr::new_static("FETH")],
        issuer_sort: IssuerSortSpec {
            column: IssuerSortColumn::Window,
            descending: false,
        },
        ledger_funds: vec![SmolStr::new_static("FETH")],
        ledger_granularity: EtfGranularity::Weekly,
        ledger_window: EtfWindow::Year1,
    };
    assert_eq!(custom_cfg.active_window(), EtfWindow::Days180);
    let encoded = VersionedWidgetConfig::encode(&custom_cfg).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
    assert_eq!(encoded.decode::<CryptoEtfConfig>(), Some(custom_cfg));

    let empty_payload = serde_json::from_str::<CryptoEtfConfig>("{}").expect("empty object");
    assert_eq!(empty_payload, CryptoEtfConfig::default());
    assert!(empty_payload.show_cumulative);
    assert_eq!(empty_payload.flow_window, EtfWindow::Days90);
    assert_eq!(empty_payload.issuers_window, EtfWindow::Days90);
    assert_eq!(empty_payload.ledger_window, EtfWindow::Days90);
    assert_eq!(empty_payload.flow_granularity, EtfGranularity::Daily);
    assert_eq!(empty_payload.ledger_granularity, EtfGranularity::Daily);
    assert_eq!(
        empty_payload.issuer_sort,
        IssuerSortSpec {
            column: IssuerSortColumn::Cumulative,
            descending: true,
        }
    );

    let v1_envelope = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"{\"asset\":\"eth\",\"view\":\"issuers\",\"selected_funds\":[\"ETHA\"],\"granularity\":\"weekly\",\"window\":\"days_180\",\"bar_mode\":\"stacked\",\"show_cumulative\":false,\"ma_period\":\"days_7\"}"}"#,
    )
    .expect("v1 envelope parse");
    assert_eq!(v1_envelope.decode::<CryptoEtfConfig>(), None);
    assert_eq!(
        decode_or_default::<CryptoEtfConfig>(Some(v1_envelope)),
        CryptoEtfConfig::default()
    );

    let malformed_v2 = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":2,"payload":"corrupt"}"#,
    )
    .expect("v2 malformed parse");
    assert_eq!(malformed_v2.decode::<CryptoEtfConfig>(), None);
    assert_eq!(
        decode_or_default::<CryptoEtfConfig>(Some(malformed_v2)),
        CryptoEtfConfig::default()
    );

    let lang = make_lang();
    assert_eq!(EtfGranularity::Daily.localized_unit(&lang), "D");
    assert_eq!(EtfGranularity::Weekly.localized_unit(&lang), "W");
    assert_eq!(EtfGranularity::Monthly.localized_unit(&lang), "M");
    let too_many_tickers = EtfParseError::TooManyTickers {
        asset: EtfAsset::Btc,
        maximum: MAX_ETF_TICKERS,
    };
    assert_eq!(too_many_tickers.code(), "too_many_tickers");
    assert!(
        too_many_tickers
            .localized_message(&lang)
            .contains("64-ticker")
    );
    assert_eq!(EtfError::Unavailable.code(), "unavailable");
    assert_eq!(EtfError::EntitlementRequired.code(), "entitlement_required");
    assert!(EtfError::from(KytrixError::EntitlementRequired).is_entitlement_required());

    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

#[test]
fn parsing_rejects_boundary_violations() {
    let base_day = Date::from_calendar_date(2025, Month::January, 1).expect("base date");

    let tickers_65: Vec<SmolStr> = (0..65).map(|i| SmolStr::new(format!("F{i:02}"))).collect();
    let too_many_tickers = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: tickers_65,
            rows: vec![EtfFlowRow {
                date: calendar_date(base_day),
                values: vec![opt_f(1.0); 65],
                total: opt_f(65.0),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(too_many_tickers),
        Err(EtfParseError::TooManyTickers {
            asset: EtfAsset::Btc,
            maximum: 64
        })
    ));

    let tickers_64: Vec<SmolStr> = (0..64).map(|i| SmolStr::new(format!("F{i:02}"))).collect();
    let exact_64 = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: tickers_64,
            rows: vec![EtfFlowRow {
                date: calendar_date(base_day),
                values: vec![opt_f(1.0); 64],
                total: opt_f(64.0),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    let parsed_64 = EtfSnapshot::from_model(exact_64).expect("64 tickers allowed");
    let mat_64 = parsed_64.matrix(EtfAsset::Btc);
    assert_eq!(mat_64.ticker_count(), 64);
    assert_eq!(mat_64.all_tickers_mask(), u64::MAX);

    let too_many_rows_vec: Vec<EtfFlowRow> = (0..=MAX_ETF_DAYS_PER_ASSET)
        .map(|i| EtfFlowRow {
            date: calendar_date(base_day + Duration::days(i as i64)),
            values: vec![opt_f(1.0)],
            total: opt_f(1.0),
        })
        .collect();
    let too_many_rows = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: too_many_rows_vec,
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(too_many_rows),
        Err(EtfParseError::TooManyRows {
            asset: EtfAsset::Btc,
            maximum: 16_384
        })
    ));

    let duplicate_date = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![
                EtfFlowRow {
                    date: cal(2026, 3, 2),
                    values: vec![opt_f(10.0)],
                    total: opt_f(10.0),
                },
                EtfFlowRow {
                    date: cal(2026, 3, 1),
                    values: vec![opt_f(20.0)],
                    total: opt_f(20.0),
                },
                EtfFlowRow {
                    date: cal(2026, 3, 2),
                    values: vec![opt_f(30.0)],
                    total: opt_f(30.0),
                },
            ],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(duplicate_date),
        Err(EtfParseError::DuplicateDate {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let invalid_date = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 2, 30),
                values: vec![opt_f(10.0)],
                total: opt_f(10.0),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(invalid_date),
        Err(EtfParseError::InvalidDate {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let column_mismatch = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Sol,
            tickers: vec![SmolStr::new_static("BSOL"), SmolStr::new_static("FSOL")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 3, 15),
                values: vec![opt_f(5.0)],
                total: opt_f(5.0),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(column_mismatch),
        Err(EtfParseError::ColumnMismatch {
            asset: EtfAsset::Sol,
            ..
        })
    ));

    assert_eq!(OptFiniteF64::some(f64::NAN), None);
    assert_eq!(OptFiniteF64::some(f64::INFINITY), None);

    let sum_overflow = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 3, 15),
                values: vec![opt_f(1e308), opt_f(1e308)],
                total: OptFiniteF64::NONE,
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(sum_overflow),
        Err(EtfParseError::NonFiniteTotal {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let cumulative_overflow = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![
                EtfFlowRow {
                    date: cal(2026, 3, 14),
                    values: vec![opt_f(1e308)],
                    total: opt_f(1e308),
                },
                EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![opt_f(1e308)],
                    total: opt_f(1e308),
                },
            ],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(cumulative_overflow),
        Err(EtfParseError::NonFiniteAssets {
            asset: EtfAsset::Btc,
            ..
        })
    ));
}

#[test]
fn parsing_out_of_order_equivalence_ghost_pruning_total_only_and_single_day() {
    let ordered = build_sample_snapshot();
    let mut unordered = ordered.clone();
    unordered.assets[0].rows.reverse();
    unordered.assets[1].rows.swap(0, 1);

    let snap_ordered = EtfSnapshot::from_model(ordered).expect("ordered snapshot");
    let snap_unordered = EtfSnapshot::from_model(unordered).expect("unordered snapshot");
    assert_eq!(snap_ordered, snap_unordered);

    let btc = snap_ordered.matrix(EtfAsset::Btc);
    assert_eq!(btc.day_count(), 40);
    assert_eq!(
        btc.tickers.as_ref(),
        &[SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")]
    );
    assert!(snap_ordered.matrix(EtfAsset::Sol).is_empty());

    let hype = snap_ordered.matrix(EtfAsset::Hype);
    assert_eq!(hype.day_count(), 1);
    assert_eq!(hype.ticker_count(), 1);
    for gran in EtfGranularity::ALL {
        let proj = EtfProjection::build(&hype, hype.all_tickers_mask(), gran);
        assert_eq!(proj.bars.len(), 1);
        assert!((proj.bars[0].net_flow - 12.5).abs() < 1e-12);
        assert!((proj.bars[0].cum_flow - 12.5).abs() < 1e-12);
        assert_eq!(proj.streak.days, 1);
        assert_eq!(proj.streak.direction, 1);
        assert_eq!(proj.partial_disclosure, None);
    }

    let ghost_snapshot = CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers: vec![
                    SmolStr::new_static("GHOST1"),
                    SmolStr::new_static("IBIT"),
                    SmolStr::new_static("GHOST2"),
                    SmolStr::new_static("FBTC"),
                ],
                rows: vec![
                    EtfFlowRow {
                        date: cal(2026, 3, 10),
                        values: vec![
                            OptFiniteF64::NONE,
                            opt_f(10.0),
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                        ],
                        total: opt_f(10.0),
                    },
                    EtfFlowRow {
                        date: cal(2026, 3, 11),
                        values: vec![
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                            opt_f(25.0),
                        ],
                        total: opt_f(25.0),
                    },
                    EtfFlowRow {
                        date: cal(2026, 3, 12),
                        values: vec![
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                            OptFiniteF64::NONE,
                        ],
                        total: opt_f(42.5),
                    },
                ],
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Eth,
                tickers: vec![
                    SmolStr::new_static("EMPTY_A"),
                    SmolStr::new_static("EMPTY_B"),
                ],
                rows: vec![EtfFlowRow {
                    date: cal(2026, 3, 12),
                    values: vec![OptFiniteF64::NONE, OptFiniteF64::NONE],
                    total: OptFiniteF64::NONE,
                }],
            },
        ],
        updated_at_ms: UnixMillis::ZERO,
    };
    let parsed_ghost = EtfSnapshot::from_model(ghost_snapshot).expect("ghost snapshot");
    let mat_btc = parsed_ghost.matrix(EtfAsset::Btc);
    assert_eq!(
        mat_btc.tickers.as_ref(),
        &[SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")]
    );
    assert_eq!(mat_btc.day_total_present.as_ref(), &[true, true, true]);
    assert!((mat_btc.day_totals[2] - 42.5).abs() < 1e-12);

    let proj_all =
        EtfProjection::build(&mat_btc, mat_btc.all_tickers_mask(), EtfGranularity::Daily);
    assert!(proj_all.bars[2].has_any_present);
    assert!((proj_all.bars[2].net_flow - 42.5).abs() < 1e-12);
    assert_eq!(proj_all.latest_flow, Some(42.5));

    let proj_ibit = EtfProjection::build(&mat_btc, 1u64, EtfGranularity::Daily);
    assert!(!proj_ibit.bars[2].has_any_present);
    assert_eq!(proj_ibit.bars[2].net_flow, 0.0);
    assert_eq!(proj_ibit.latest_flow, None);

    let mat_eth = parsed_ghost.matrix(EtfAsset::Eth);
    assert_eq!(
        mat_eth.tickers.as_ref(),
        &[
            SmolStr::new_static("EMPTY_A"),
            SmolStr::new_static("EMPTY_B")
        ]
    );
    assert_eq!(mat_eth.day_total_present.as_ref(), &[false]);
}

type GenRow = (Date, Vec<Option<f64>>, Option<f64>);
type MatrixOracleInput = (
    Vec<GenRow>,
    u64,
    EtfGranularity,
    usize,
    usize,
    IssuerSortSpec,
);

fn oracle_check_projection(
    rows: &[GenRow],
    selected_mask: u64,
    granularity: EtfGranularity,
    range_start_raw: usize,
    range_end_raw: usize,
    sort_spec: IssuerSortSpec,
) -> Result<(), TestCaseError> {
    let f = rows[0].1.len();
    let tickers: Vec<SmolStr> = (0..f).map(|i| SmolStr::new(format!("T{i:02}"))).collect();
    let model_rows: Vec<EtfFlowRow> = rows
        .iter()
        .map(|(d, vals, tot)| EtfFlowRow {
            date: calendar_date(*d),
            values: vals.iter().copied().map(opt_o).collect(),
            total: opt_o(*tot),
        })
        .collect();
    let snap = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows: model_rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    };
    let parsed = EtfSnapshot::from_model(snap).expect("valid generated snapshot");
    let matrix = parsed.matrix(EtfAsset::Btc);

    let mut active_raw_cols = Vec::new();
    for ti in 0..f {
        if rows.iter().any(|(_, vals, _)| vals[ti].is_some()) {
            active_raw_cols.push(ti);
        }
    }
    if active_raw_cols.is_empty() {
        active_raw_cols.extend(0..f);
    }
    let af = active_raw_cols.len();
    let all_mask = all_tickers_mask(af);
    let eff_mask = (selected_mask & all_mask).max(1);
    let is_all = eff_mask == all_mask;

    let proj = EtfProjection::build(&matrix, eff_mask, granularity);
    let d = rows.len();

    let mut naive_daily_flows = Vec::with_capacity(d);
    let mut naive_daily_present = Vec::with_capacity(d);
    let mut naive_daily_masks = Vec::with_capacity(d);

    for (day_idx, (_, vals, tot)) in rows.iter().enumerate() {
        let mut day_mask = 0u64;
        let mut all_sum = 0.0f64;
        let mut any_all = false;
        let mut sel_sum = 0.0f64;
        let mut any_sel = false;
        for (active_i, &raw_i) in active_raw_cols.iter().enumerate() {
            if let Some(v) = vals[raw_i] {
                day_mask |= 1u64 << active_i;
                any_all = true;
                all_sum += v;
                if (eff_mask & (1u64 << active_i)) != 0 {
                    any_sel = true;
                    sel_sum += v;
                }
            }
        }
        naive_daily_masks.push(day_mask);
        if is_all {
            naive_daily_flows.push(tot.unwrap_or(all_sum));
            naive_daily_present.push(tot.is_some() || any_all);
        } else {
            naive_daily_flows.push(if any_sel { sel_sum } else { 0.0 });
            naive_daily_present.push(any_sel);
        }
        prop_assert!((proj.daily_flows[day_idx] - naive_daily_flows[day_idx]).abs() < 1e-9);
    }

    let mut naive_cum = Vec::with_capacity(d);
    let mut acc = 0.0f64;
    for i in 0..d {
        acc += naive_daily_flows[i];
        naive_cum.push(acc);
        prop_assert!((proj.daily_cum[i] - naive_cum[i]).abs() < 1e-9);
    }
    prop_assert!((proj.inception_cum - naive_cum[d - 1]).abs() < 1e-9);

    for (i, (&ma7, &ma30)) in proj
        .daily_ma7
        .iter()
        .zip(proj.daily_ma30.iter())
        .enumerate()
    {
        if i + 1 < 7 {
            prop_assert!(ma7.is_nan());
        } else {
            let expected: f64 = naive_daily_flows[i + 1 - 7..=i].iter().sum::<f64>() / 7.0;
            prop_assert!((ma7 - expected).abs() < 1e-9);
        }
        if i + 1 < 30 {
            prop_assert!(ma30.is_nan());
        } else {
            let expected: f64 = naive_daily_flows[i + 1 - 30..=i].iter().sum::<f64>() / 30.0;
            prop_assert!((ma30 - expected).abs() < 1e-9);
        }
    }

    let expected_streak = {
        let last = d - 1;
        if !naive_daily_present[last] || naive_daily_flows[last] == 0.0 {
            StreakSummary::default()
        } else {
            let dir: i8 = if naive_daily_flows[last] > 0.0 { 1 } else { -1 };
            let mut days = 0u32;
            let mut cum = 0.0f64;
            for i in (0..=last).rev() {
                if !naive_daily_present[i] {
                    break;
                }
                let fl = naive_daily_flows[i];
                if (dir > 0 && fl > 0.0) || (dir < 0 && fl < 0.0) {
                    days += 1;
                    cum += fl;
                } else {
                    break;
                }
            }
            StreakSummary {
                days,
                cumulative_flow: cum,
                direction: dir,
            }
        }
    };
    prop_assert_eq!(proj.streak.days, expected_streak.days);
    prop_assert_eq!(proj.streak.direction, expected_streak.direction);
    prop_assert!((proj.streak.cumulative_flow - expected_streak.cumulative_flow).abs() < 1e-9);

    let recent_start = d.saturating_sub(5);
    let mut recent_mask = 0u64;
    for &m in &naive_daily_masks[recent_start..] {
        recent_mask |= m;
    }
    let scoped_latest = naive_daily_masks[d - 1] & eff_mask;
    let scoped_recent = recent_mask & eff_mask;
    let exp_reported = (scoped_latest & scoped_recent).count_ones();
    let exp_expected = scoped_recent.count_ones();
    let exp_partial = if exp_expected > 0 && (scoped_latest & scoped_recent) != scoped_recent {
        Some((exp_reported, exp_expected))
    } else {
        None
    };
    prop_assert_eq!(proj.partial_disclosure, exp_partial);
    prop_assert_eq!(proj.active_counts(), (exp_reported, exp_expected));

    let group_key = |date: Date| -> i32 {
        match granularity {
            EtfGranularity::Daily => date.to_julian_day(),
            EtfGranularity::Weekly => {
                let (y, w, _) = date.to_iso_week_date();
                (y << 6) | i32::from(w)
            }
            EtfGranularity::Monthly => (date.year() << 4) | i32::from(u8::from(date.month())),
        }
    };
    let mut naive_bars: Vec<ResampledBar> = Vec::new();
    let mut start = 0usize;
    while start < d {
        let key = group_key(rows[start].0);
        let mut end = start + 1;
        while end < d && group_key(rows[end].0) == key {
            end += 1;
        }
        let net: f64 = naive_daily_flows[start..end].iter().sum();
        let any_p = naive_daily_present[start..end].iter().any(|&p| p);
        naive_bars.push(ResampledBar {
            start_day: start,
            end_day: end,
            start_date: rows[start].0,
            end_date: rows[end - 1].0,
            net_flow: net,
            cum_flow: naive_cum[end - 1],
            ma7: if granularity == EtfGranularity::Daily {
                proj.daily_ma7[end - 1]
            } else {
                f64::NAN
            },
            ma30: if granularity == EtfGranularity::Daily {
                proj.daily_ma30[end - 1]
            } else {
                f64::NAN
            },
            has_any_present: any_p,
        });
        start = end;
    }

    prop_assert_eq!(proj.bars.len(), naive_bars.len());
    for (b_idx, (got, exp)) in proj.bars.iter().zip(&naive_bars).enumerate() {
        prop_assert_eq!(got.start_day, exp.start_day);
        prop_assert_eq!(got.end_day, exp.end_day);
        prop_assert_eq!(got.start_date, exp.start_date);
        prop_assert_eq!(got.end_date, exp.end_date);
        prop_assert_eq!(got.has_any_present, exp.has_any_present);
        prop_assert!((got.net_flow - exp.net_flow).abs() < 1e-9);
        prop_assert!((got.cum_flow - exp.cum_flow).abs() < 1e-9);
        if granularity == EtfGranularity::Daily {
            if exp.ma7.is_nan() {
                prop_assert!(got.ma7.is_nan());
            } else {
                prop_assert!((got.ma7 - exp.ma7).abs() < 1e-9);
            }
            if exp.ma30.is_nan() {
                prop_assert!(got.ma30.is_nan());
            } else {
                prop_assert!((got.ma30 - exp.ma30).abs() < 1e-9);
            }
        } else {
            prop_assert!(got.ma7.is_nan());
            prop_assert!(got.ma30.is_nan());
        }

        let bd: BarIssuerBreakdown = proj.bar_breakdown(b_idx, &matrix);
        let mut present_contribs = Vec::new();
        let mut unreported = 0u32;
        for (active_i, &raw_i) in active_raw_cols.iter().enumerate() {
            if (eff_mask & (1u64 << active_i)) == 0 {
                continue;
            }
            let mut sum = 0.0f64;
            let mut any_cell = false;
            for row in &rows[got.start_day..got.end_day] {
                if let Some(v) = row.1[raw_i] {
                    sum += v;
                    any_cell = true;
                }
            }
            if any_cell {
                present_contribs.push((active_i as u8, sum));
            } else {
                unreported += 1;
            }
        }
        prop_assert_eq!(bd.unreported_count, unreported);
        present_contribs
            .sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then_with(|| a.0.cmp(&b.0)));
        if present_contribs.len() <= 5 {
            prop_assert_eq!(usize::from(bd.len), present_contribs.len());
            for (i, &(ti, fl)) in present_contribs.iter().enumerate() {
                prop_assert_eq!(bd.entries()[i].ticker_idx, Some(ti));
                prop_assert!((bd.entries()[i].flow - fl).abs() < 1e-9);
            }
        } else {
            prop_assert_eq!(bd.len, 6);
            for (i, &(ti, fl)) in present_contribs.iter().take(5).enumerate() {
                prop_assert_eq!(bd.entries()[i].ticker_idx, Some(ti));
                prop_assert!((bd.entries()[i].flow - fl).abs() < 1e-9);
            }
            let others_sum: f64 = present_contribs[5..].iter().map(|&(_, fl)| fl).sum();
            prop_assert_eq!(bd.entries()[5].ticker_idx, None);
            prop_assert!((bd.entries()[5].flow - others_sum).abs() < 1e-9);
        }
    }

    let b_len = proj.bars.len();
    let rs = range_start_raw % b_len;
    let re = ((range_end_raw % b_len) + 1).max(rs + 1);
    let summary = proj.window_summary(VisibleRange { start: rs, end: re });
    let naive_win_tot: f64 = naive_bars[rs..re].iter().map(|b| b.net_flow).sum();
    let naive_win_avg = naive_win_tot / ((re - rs) as f64);
    prop_assert_eq!(summary.bar_count, re - rs);
    prop_assert!((summary.total_flow - naive_win_tot).abs() < 1e-9);
    prop_assert!((summary.avg_flow - naive_win_avg).abs() < 1e-9);

    let day_s = summary.start_day;
    let day_e = summary.end_day;
    let matrix_before_cache = (*matrix).clone();
    let compare_set = resolve_issuers_compare_set(&matrix, &[], day_s, day_e);
    let mut issuer_rows: Vec<IssuerLeaderboardRow> = Vec::new();
    build_issuer_rows(
        &matrix,
        &compare_set,
        day_s,
        day_e,
        sort_spec,
        &mut issuer_rows,
    );
    prop_assert_eq!(matrix.as_ref(), &matrix_before_cache);
    prop_assert_eq!(issuer_rows.len(), af);
    for r in &issuer_rows {
        let raw_i = active_raw_cols[r.ticker_idx];
        let naive_win: f64 = rows[day_s..day_e]
            .iter()
            .filter_map(|(_, vals, _)| vals[raw_i])
            .sum();
        let naive_inc: f64 = rows.iter().filter_map(|(_, vals, _)| vals[raw_i]).sum();
        let mut naive_pos = 0u32;
        let mut naive_pres = 0u32;
        for (_, vals, _) in &rows[day_s..day_e] {
            if let Some(v) = vals[raw_i] {
                naive_pres += 1;
                if v > 0.0 {
                    naive_pos += 1;
                }
            }
        }
        prop_assert_eq!(r.color_slot, compare_set.slot_of(r.ticker_idx));
        prop_assert!((r.period_flow - naive_win).abs() < 1e-9);
        prop_assert!((r.inception_cum - naive_inc).abs() < 1e-9);
        prop_assert_eq!(r.positive_days, naive_pos);
        prop_assert_eq!(r.present_days, naive_pres);
        prop_assert_eq!(
            matrix.ticker_window_counts(r.ticker_idx, day_s, day_e),
            (naive_pos, naive_pres)
        );
        prop_assert!(
            (matrix.ticker_window_flow(r.ticker_idx, day_s, day_e) - naive_win).abs() < 1e-9
        );
        prop_assert!((matrix.ticker_inception_cum(r.ticker_idx) - naive_inc).abs() < 1e-9);
        let base_cum = matrix.ticker_base_cum(r.ticker_idx, day_s);
        let col = matrix.ticker_cum_slice(r.ticker_idx);
        let mut running = 0.0f64;
        for (offset, (_, vals, _)) in rows[day_s..day_e].iter().enumerate() {
            if let Some(v) = vals[raw_i] {
                running += v;
            }
            let rebased = col[day_s + offset] - base_cum;
            prop_assert!((rebased - running).abs() < 1e-9);
            if day_s == 0 {
                prop_assert!((rebased - col[offset]).abs() < 1e-12);
            }
        }
        prop_assert!(((col[day_e - 1] - base_cum) - naive_win).abs() < 1e-9);
        match (r.latest_flow, rows[d - 1].1[raw_i]) {
            (Some(a), Some(b)) => prop_assert!((a - b).abs() < 1e-9),
            (None, None) => {}
            _ => prop_assert!(false, "latest_flow mismatch"),
        }
    }

    let mut ledger_summary = LedgerSummaryStats::default();
    compute_ledger_summary(&matrix, &proj, rs, re, &mut ledger_summary);
    let mut naive_tot_sum = 0.0f64;
    let mut naive_tot_cnt = 0u32;
    let mut naive_tot_max: Option<f64> = None;
    let mut naive_tot_min: Option<f64> = None;
    for bar in &naive_bars[rs..re] {
        if bar.has_any_present {
            naive_tot_sum += bar.net_flow;
            naive_tot_cnt += 1;
            naive_tot_max = Some(naive_tot_max.map_or(bar.net_flow, |m| m.max(bar.net_flow)));
            naive_tot_min = Some(naive_tot_min.map_or(bar.net_flow, |m| m.min(bar.net_flow)));
        }
    }
    prop_assert_eq!(ledger_summary.total_col.count, naive_tot_cnt);
    prop_assert!((ledger_summary.total_col.total - naive_tot_sum).abs() < 1e-9);
    if naive_tot_cnt > 0 {
        prop_assert!(
            (ledger_summary.total_col.avg.unwrap() - naive_tot_sum / f64::from(naive_tot_cnt))
                .abs()
                < 1e-9
        );
        prop_assert!((ledger_summary.total_col.max.unwrap() - naive_tot_max.unwrap()).abs() < 1e-9);
        prop_assert!((ledger_summary.total_col.min.unwrap() - naive_tot_min.unwrap()).abs() < 1e-9);
    } else {
        prop_assert_eq!(ledger_summary.total_col.avg, None);
        prop_assert_eq!(ledger_summary.total_col.max, None);
        prop_assert_eq!(ledger_summary.total_col.min, None);
    }

    for (active_i, &raw_i) in active_raw_cols.iter().enumerate() {
        let mut col_sum = 0.0f64;
        let mut col_cnt = 0u32;
        let mut col_max: Option<f64> = None;
        let mut col_min: Option<f64> = None;
        for bar in &naive_bars[rs..re] {
            let mut bar_sum = 0.0f64;
            let mut any_cell = false;
            for row in &rows[bar.start_day..bar.end_day] {
                if let Some(v) = row.1[raw_i] {
                    bar_sum += v;
                    any_cell = true;
                }
            }
            if any_cell {
                col_sum += bar_sum;
                col_cnt += 1;
                col_max = Some(col_max.map_or(bar_sum, |m| m.max(bar_sum)));
                col_min = Some(col_min.map_or(bar_sum, |m| m.min(bar_sum)));
            }
        }
        let got = &ledger_summary.ticker_cols[active_i];
        prop_assert_eq!(got.count, col_cnt);
        prop_assert!((got.total - col_sum).abs() < 1e-9);
        if col_cnt > 0 {
            prop_assert!((got.avg.unwrap() - col_sum / f64::from(col_cnt)).abs() < 1e-9);
            prop_assert!((got.max.unwrap() - col_max.unwrap()).abs() < 1e-9);
            prop_assert!((got.min.unwrap() - col_min.unwrap()).abs() < 1e-9);
        } else {
            prop_assert_eq!(got.avg, None);
            prop_assert_eq!(got.max, None);
            prop_assert_eq!(got.min, None);
        }
    }

    Ok(())
}

fn arb_etf_matrix_input() -> impl Strategy<Value = MatrixOracleInput> {
    (1usize..=8, 1usize..=75).prop_flat_map(|(f, d)| {
        let cell = prop_oneof![
            2 => Just(None),
            1 => Just(Some(0.0f64)),
            7 => (-50000i64..=50000i64).prop_map(|c| Some(c as f64 / 100.0)),
        ];
        let row_strat = (
            prop::collection::vec(cell, f),
            prop_oneof![
                7 => Just(None),
                3 => (-100000i64..=100000i64).prop_map(|c| Some(c as f64 / 100.0)),
            ],
        );
        let rows_strat = prop::collection::vec(row_strat, d).prop_map(|raw_rows| {
            let start = Date::from_calendar_date(2025, Month::November, 15).expect("start");
            raw_rows
                .into_iter()
                .enumerate()
                .map(|(i, (vals, tot))| (start + Duration::days(i as i64), vals, tot))
                .collect::<Vec<_>>()
        });
        let mask_strat = 1u64..=((1u64 << f) - 1);
        let gran_strat = prop_oneof![
            Just(EtfGranularity::Daily),
            Just(EtfGranularity::Weekly),
            Just(EtfGranularity::Monthly),
        ];
        let sort_strat = (0usize..5, any::<bool>()).prop_map(|(col_i, desc)| IssuerSortSpec {
            column: IssuerSortColumn::ALL[col_i],
            descending: desc,
        });
        (
            rows_strat,
            mask_strat,
            gran_strat,
            0usize..100,
            0usize..100,
            sort_strat,
        )
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_projection_matches_naive_oracle(
        (rows, selected_mask, granularity, rs, re, sort_spec) in arb_etf_matrix_input()
    ) {
        oracle_check_projection(&rows, selected_mask, granularity, rs, re, sort_spec)?;
    }

    #[test]
    fn prop_config_v2_roundtrip_and_sanitize(
        asset_idx in 0usize..4,
        view_idx in 0usize..3,
        flow_gran_idx in 0usize..3,
        flow_win_idx in 0usize..7,
        issuers_win_idx in 0usize..7,
        ledger_gran_idx in 0usize..3,
        ledger_win_idx in 0usize..7,
        mode_idx in 0usize..2,
        ma_idx in 0usize..3,
        sort_col_idx in 0usize..5,
        sort_desc in any::<bool>(),
        show_cum in any::<bool>(),
        flow_funds in prop::collection::vec(
            prop_oneof![
                Just(SmolStr::new_static("IBIT")),
                Just(SmolStr::new_static("FBTC")),
                Just(SmolStr::new_static("ETHA")),
                Just(SmolStr::new_static("FETH")),
                Just(SmolStr::new_static("BHYP")),
                Just(SmolStr::new_static("STALE")),
                "[A-Z]{3,5}".prop_map(SmolStr::new),
            ],
            0..6,
        ),
        issuers_compare_funds in prop::collection::vec(
            prop_oneof![
                Just(SmolStr::new_static("IBIT")),
                Just(SmolStr::new_static("FBTC")),
                Just(SmolStr::new_static("ETHA")),
                Just(SmolStr::new_static("FETH")),
                Just(SmolStr::new_static("BHYP")),
                Just(SmolStr::new_static("STALE")),
                "[A-Z]{3,5}".prop_map(SmolStr::new),
            ],
            0..9,
        ),
        ledger_funds in prop::collection::vec(
            prop_oneof![
                Just(SmolStr::new_static("IBIT")),
                Just(SmolStr::new_static("FBTC")),
                Just(SmolStr::new_static("ETHA")),
                Just(SmolStr::new_static("FETH")),
                Just(SmolStr::new_static("BHYP")),
                Just(SmolStr::new_static("STALE")),
            ],
            0..6,
        ),
    ) {
        let cfg = CryptoEtfConfig {
            asset: EtfAsset::ALL[asset_idx],
            view: EtfView::ALL[view_idx],
            flow_funds,
            flow_granularity: EtfGranularity::ALL[flow_gran_idx],
            flow_window: EtfWindow::ALL[flow_win_idx],
            bar_mode: EtfBarMode::ALL[mode_idx],
            show_cumulative: show_cum,
            ma_period: EtfMaPeriod::ALL[ma_idx],
            issuers_window: EtfWindow::ALL[issuers_win_idx],
            issuers_compare_funds,
            issuer_sort: IssuerSortSpec {
                column: IssuerSortColumn::ALL[sort_col_idx],
                descending: sort_desc,
            },
            ledger_funds,
            ledger_granularity: EtfGranularity::ALL[ledger_gran_idx],
            ledger_window: EtfWindow::ALL[ledger_win_idx],
        };
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        prop_assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
        let decoded = encoded.decode::<CryptoEtfConfig>();
        prop_assert_eq!(decoded.as_ref(), Some(&cfg));

        let parsed = EtfSnapshot::from_model(build_sample_snapshot()).expect("parse sample");
        let matrix: EtfAssetMatrix = (*parsed.matrix(cfg.asset)).clone();
        let mut sanitized = cfg.clone();
        let changed = sanitized.sanitize_for_asset(&matrix);

        prop_assert_eq!(
            sanitized.flow_granularity,
            cfg.flow_window.clamp_granularity(cfg.flow_granularity)
        );
        prop_assert_eq!(
            sanitized.ledger_granularity,
            cfg.ledger_window.clamp_granularity(cfg.ledger_granularity)
        );

        for (orig_list, san_list, got_mask) in [
            (&cfg.flow_funds, &sanitized.flow_funds, sanitized.flow_mask(&matrix)),
            (&cfg.ledger_funds, &sanitized.ledger_funds, sanitized.ledger_mask(&matrix)),
        ] {
            let mut seen = HashSet::new();
            for f in san_list {
                prop_assert!(matrix.ticker_index(f.as_str()).is_some());
                prop_assert!(seen.insert(f.clone()));
            }
            if matrix.ticker_count() > 0 {
                prop_assert!(san_list.len() < matrix.ticker_count());
            }
            let mut valid_dedup = Vec::new();
            let mut seen_orig = HashSet::new();
            for f in orig_list {
                if matrix.ticker_index(f.as_str()).is_some() && seen_orig.insert(f.clone()) {
                    valid_dedup.push(f.clone());
                }
            }
            if matrix.ticker_count() > 0 && valid_dedup.len() >= matrix.ticker_count() {
                prop_assert!(san_list.is_empty());
                prop_assert_eq!(got_mask, matrix.all_tickers_mask());
            } else {
                prop_assert_eq!(san_list, &valid_dedup);
            }
        }

        let mut expected_cmp = Vec::new();
        let mut seen_cmp = HashSet::new();
        for f in &cfg.issuers_compare_funds {
            if expected_cmp.len() >= MAX_COMPARE_FUNDS {
                break;
            }
            if matrix.ticker_index(f.as_str()).is_some() && seen_cmp.insert(f.clone()) {
                expected_cmp.push(f.clone());
            }
        }
        prop_assert_eq!(&sanitized.issuers_compare_funds, &expected_cmp);
        prop_assert!(sanitized.issuers_compare_funds.len() <= MAX_COMPARE_FUNDS);
        prop_assert_eq!(changed, sanitized != cfg);
        prop_assert!(!sanitized.sanitize_for_asset(&matrix));
    }

    #[test]
    fn prop_ticker_window_counts_and_rebased_oracle(
        f in 1usize..=8,
        d in 1usize..=48,
        cell_kinds in prop::collection::vec(0u8..6, 384),
        query_ti in 0usize..10,
        query_s in 0usize..60,
        query_e in 0usize..60,
    ) {
        let tickers: Vec<SmolStr> = (0..f).map(|i| SmolStr::new(format!("F{i:02}"))).collect();
        let start = Date::from_calendar_date(2025, Month::January, 1).expect("start");
        let mut raw_values: Vec<Vec<Option<f64>>> = Vec::with_capacity(d);
        let mut model_rows = Vec::with_capacity(d);
        for day in 0..d {
            let mut vals = Vec::with_capacity(f);
            for ti in 0..f {
                let kind = cell_kinds[(day * f + ti) % cell_kinds.len()];
                let cell = match kind {
                    0 => None,
                    1 => Some(0.0),
                    2 => Some(-0.0),
                    3 => Some((ti as f64) + 1.5),
                    4 => Some(-((ti as f64) + 2.25)),
                    _ => Some(0.01),
                };
                vals.push(cell);
            }
            raw_values.push(vals.clone());
            model_rows.push(EtfFlowRow {
                date: calendar_date(start + Duration::days(day as i64)),
                values: vals.into_iter().map(opt_o).collect(),
                total: OptFiniteF64::NONE,
            });
        }
        let snap = CryptoEtfSnapshot {
            assets: vec![EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers,
                rows: model_rows,
            }],
            updated_at_ms: UnixMillis::ZERO,
        };
        let parsed = EtfSnapshot::from_model(snap).expect("parse counts oracle");
        let matrix = parsed.matrix(EtfAsset::Btc);

        let mut active_raw = Vec::new();
        for ti in 0..f {
            if raw_values.iter().any(|row| row[ti].is_some()) {
                active_raw.push(ti);
            }
        }
        if active_raw.is_empty() {
            active_raw.extend(0..f);
        }

        let s = query_s.min(d);
        let e = query_e.clamp(s, d);
        let got_counts = matrix.ticker_window_counts(query_ti, query_s, query_e);
        if query_ti >= active_raw.len() || s >= e {
            prop_assert_eq!(got_counts, (0, 0));
        } else {
            let raw_i = active_raw[query_ti];
            let mut exp_pos = 0u32;
            let mut exp_pres = 0u32;
            let mut exp_sum = 0.0f64;
            for row in &raw_values[s..e] {
                if let Some(v) = row[raw_i] {
                    exp_pres += 1;
                    if v > 0.0 {
                        exp_pos += 1;
                    }
                    exp_sum += v;
                }
            }
            prop_assert_eq!(got_counts, (exp_pos, exp_pres));
            let base = matrix.ticker_base_cum(query_ti, s);
            let col = matrix.ticker_cum_slice(query_ti);
            prop_assert!(((col[e - 1] - base) - exp_sum).abs() < 1e-9);
            prop_assert!((matrix.ticker_window_flow(query_ti, s, e) - exp_sum).abs() < 1e-9);
            if s == 0 {
                prop_assert_eq!(base, 0.0);
            }
        }
    }

    #[test]
    fn prop_viewport_invariants(
        len in 1usize..400,
        plot_width in 280.0f32..1400.0,
        anchor_frac in 0.15f32..0.85,
        zoom_factor in 0.65f64..1.45,
        pan_dx in -800.0f32..800.0,
        win_idx in 0usize..7,
        center_raw in 0usize..400,
    ) {
        let start = Date::from_calendar_date(2024, Month::January, 1).expect("start");
        let bars: Vec<ResampledBar> = (0..len)
            .map(|i| {
                let d = start + Duration::days(i as i64);
                ResampledBar {
                    start_day: i,
                    end_day: i + 1,
                    start_date: d,
                    end_date: d,
                    net_flow: 10.0,
                    cum_flow: (i as f64 + 1.0) * 10.0,
                    ma7: f64::NAN,
                    ma30: f64::NAN,
                    has_any_present: true,
                }
            })
            .collect();

        let mut preset_vp = EtfViewport::default();
        preset_vp.apply_window_preset(EtfWindow::ALL[win_idx], &bars);
        prop_assert!(!preset_vp.custom_zoom);
        prop_assert_eq!(preset_vp.right_offset, 0.0);
        prop_assert!(preset_vp.is_following_latest());
        prop_assert!(!preset_vp.is_custom());
        let eff = preset_vp.effective_visible_bars(len);
        prop_assert!(eff >= 1.0 && eff <= len as f64);
        if len < 90 && EtfWindow::ALL[win_idx] == EtfWindow::All {
            prop_assert!((eff - len as f64).abs() < 1e-9);
        }

        let plot_left = 8.0f32;
        if len >= 40 {
            let mut vp = EtfViewport {
                visible_bars: (len as f64 * 0.4).max(MIN_VISIBLE_BARS),
                right_offset: (len as f64 * 0.25).max(1.0),
                custom_zoom: true,
            };
            vp.clamp(len);
            let local_x = plot_left + plot_width * anchor_frac;
            let before_proj = vp.x_projection(len, plot_left, plot_width);
            let slot_before = before_proj.x_to_slot_f64(local_x);
            let max_right = (len as f64 - MIN_VISIBLE_BARS).max(0.0);
            if vp.zoom_at(local_x, plot_left, plot_width, len, zoom_factor)
                && vp.right_offset > 0.1
                && vp.right_offset < max_right - 0.1
                && vp.visible_bars > MIN_VISIBLE_BARS + 0.1
                && vp.visible_bars < len as f64 - 0.1
            {
                let after_proj = vp.x_projection(len, plot_left, plot_width);
                let slot_after = after_proj.x_to_slot_f64(local_x);
                prop_assert!((slot_before - slot_after).abs() < 1e-3);
            }
        }

        let mut pan_vp = EtfViewport {
            visible_bars: DEFAULT_VISIBLE_BARS.min(len as f64).max(1.0),
            right_offset: 0.0,
            custom_zoom: false,
        };
        pan_vp.pan_by_px(0.0, pan_dx, plot_width, len);
        prop_assert_eq!(pan_vp.is_custom(), !pan_vp.is_following_latest());
        let eff_min = if !pan_vp.custom_zoom && pan_vp.visible_bars < MIN_VISIBLE_BARS {
            1.0f64.min(len as f64)
        } else {
            (len as f64).clamp(1.0, MIN_VISIBLE_BARS)
        };
        let max_right = (len as f64 - eff_min).max(0.0);
        prop_assert!(pan_vp.right_offset >= 0.0 && pan_vp.right_offset <= max_right + 1e-9);

        let target_idx = center_raw % len;
        let mut center_vp = EtfViewport::default();
        center_vp.apply_window_preset(EtfWindow::Days30, &bars);
        center_vp.center_on_bar(target_idx, len);
        let vis = center_vp
            .x_projection(len, plot_left, plot_width)
            .visible_range(len);
        prop_assert!(target_idx >= vis.start && target_idx < vis.end);

        let old_dates: Vec<Date> = bars.iter().map(|b| b.end_date).collect();
        let mut new_dates = old_dates.clone();
        new_dates.push(start + Duration::days(len as i64));
        new_dates.push(start + Duration::days(len as i64 + 1));

        let mut follow_vp = EtfViewport::default();
        follow_vp.reconcile_after_snapshot(&old_dates, &new_dates);
        prop_assert_eq!(follow_vp.right_offset, 0.0);

        if len >= 20 {
            let mut hist_vp = EtfViewport {
                visible_bars: 15.0,
                right_offset: (len / 2) as f64,
                custom_zoom: true,
            };
            let old_anchor = (len - 1) - (hist_vp.right_offset.round() as usize);
            let expected_date = old_dates[old_anchor];
            hist_vp.reconcile_after_snapshot(&old_dates, &new_dates);
            let new_anchor = ((new_dates.len() - 1) as f64 - hist_vp.right_offset)
                .round()
                .clamp(0.0, (new_dates.len() - 1) as f64) as usize;
            prop_assert_eq!(new_dates[new_anchor], expected_date);
        }
    }

    #[test]
    fn prop_formatting_invariants(
        raw_cents in 1i64..20_000_000_000,
        negative in any::<bool>(),
    ) {
        let magnitude = raw_cents as f64 / 100.0;
        let value = if negative { -magnitude } else { magnitude };
        let money = format_money(value);
        let signed = format_signed_money(value);
        if value.abs() >= 1_000_000.0 {
            prop_assert!(money.ends_with('T'));
        } else if value.abs() >= 1_000.0 {
            prop_assert!(money.ends_with('B'));
        } else {
            prop_assert!(money.ends_with('M'));
        }
        if value > 0.0 {
            prop_assert!(money.starts_with('$'));
            prop_assert!(signed.starts_with("+$"));
        } else {
            prop_assert!(money.starts_with("-$"));
            prop_assert!(signed.starts_with("-$"));
        }
    }
}

#[test]
fn formatting_edge_cases_and_timezones() {
    assert_eq!(format_money(0.0), "$0.00M");
    assert_eq!(format_money(-0.0), "$0.00M");
    assert_eq!(format_signed_money(0.0), "$0.00M");
    assert_eq!(format_money(f64::NAN), "--");
    assert_eq!(format_money(f64::INFINITY), "--");
    assert_eq!(format_signed_money(f64::NEG_INFINITY), "--");
    assert_eq!(format_money(950.5), "$950.50M");
    assert_eq!(format_money(1_250.0), "$1.25B");
    assert_eq!(format_money(-2_500_000.0), "-$2.50T");

    let d1 = Date::from_calendar_date(2026, Month::March, 15).expect("d1");
    let d2 = Date::from_calendar_date(2026, Month::March, 21).expect("d2");
    assert_eq!(format_header_date(d1), "2026-03-15");
    assert_eq!(format_short_date(d1), "03-15");
    assert_eq!(format_month_date(d1), "2026-03");
    assert_eq!(format_week_range(d1, d2), "03-15..03-21");
    assert_eq!(format_win_rate(0, 0), "--");
    assert_eq!(format_win_rate(3, 4), "75.0%");
    assert_eq!(format_axis_tick(15_000.0, 5_000.0), "15B");
    assert_eq!(format_axis_tick(1_500_000.0, 500_000.0), "1.5T");
    assert_eq!(
        format_updated_time(1_773_532_800_000, UtcOffset::UTC),
        "2026-03-15 00:00"
    );
    assert_eq!(
        format_updated_time(
            1_773_532_800_000,
            UtcOffset::from_hms(8, 0, 0).expect("utc+8")
        ),
        "2026-03-15 08:00"
    );
    let _ = BTreeMap::<Date, usize>::new();
}

#[test]
fn protocol_max_64x16384_stack_limit_and_scene_bar_bound() {
    assert!(std::mem::size_of::<CryptoEtfWidget>() < 4096);
    assert_eq!(std::mem::size_of::<TickerDayCounts>(), 4);

    let tickers: Vec<SmolStr> = (0..MAX_ETF_TICKERS)
        .map(|i| SmolStr::new(format!("T{i:02}")))
        .collect();
    let base_day = Date::from_calendar_date(1980, Month::January, 1).expect("base date");
    let mut rows = Vec::with_capacity(MAX_ETF_DAYS_PER_ASSET);
    for d in 0..MAX_ETF_DAYS_PER_ASSET {
        let mut vals = Vec::with_capacity(MAX_ETF_TICKERS);
        let mut total = 0.0f64;
        for f in 0..MAX_ETF_TICKERS {
            let v = if (d + f) % 2 == 0 {
                (f as f64) + 1.0
            } else {
                -((f as f64) + 0.5)
            };
            total += v;
            vals.push(opt_f(v));
        }
        rows.push(EtfFlowRow {
            date: calendar_date(base_day + Duration::days(d as i64)),
            values: vals,
            total: opt_f(total),
        });
    }
    let snap = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: tickers.clone(),
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    };

    let parsed = EtfSnapshot::from_model(snap).expect("max 64x16384 snapshot");
    let matrix = parsed.matrix(EtfAsset::Btc);
    assert_eq!(matrix.ticker_count(), 64);
    assert_eq!(matrix.day_count(), 16_384);
    assert_eq!(matrix.all_tickers_mask(), u64::MAX);
    assert_eq!(all_tickers_mask(64), u64::MAX);

    let mut cfg_all = CryptoEtfConfig {
        flow_funds: tickers.clone(),
        ledger_funds: tickers.clone(),
        issuers_compare_funds: tickers.clone(),
        ..CryptoEtfConfig::default()
    };
    assert!(cfg_all.sanitize_for_asset(&matrix));
    assert!(cfg_all.flow_funds.is_empty());
    assert!(cfg_all.ledger_funds.is_empty());
    assert_eq!(cfg_all.issuers_compare_funds.len(), MAX_COMPARE_FUNDS);
    assert_eq!(cfg_all.flow_mask(&matrix), u64::MAX);
    assert_eq!(cfg_all.ledger_mask(&matrix), u64::MAX);

    let mut cfg_63 = CryptoEtfConfig {
        flow_funds: tickers[..63].to_vec(),
        ledger_funds: tickers[..63].to_vec(),
        ..CryptoEtfConfig::default()
    };
    assert!(!cfg_63.sanitize_for_asset(&matrix));
    assert_eq!(cfg_63.flow_mask(&matrix), u64::MAX ^ (1u64 << 63));
    assert_eq!(cfg_63.ledger_mask(&matrix), u64::MAX ^ (1u64 << 63));

    let cfg_last = CryptoEtfConfig {
        flow_funds: vec![tickers[63].clone()],
        ..CryptoEtfConfig::default()
    };
    assert_eq!(cfg_last.flow_mask(&matrix), 1u64 << 63);

    let proj_daily = EtfProjection::build(&matrix, u64::MAX, EtfGranularity::Daily);
    assert_eq!(proj_daily.bars.len(), 16_384);
    assert_eq!(proj_daily.selected_count, 64);

    let proj_last = EtfProjection::build(&matrix, 1u64 << 63, EtfGranularity::Daily);
    assert_eq!(proj_last.selected_count, 1);
    assert_eq!(proj_last.top5[0], Some(63));

    let bd = proj_daily.bar_breakdown(16_383, &matrix);
    assert_eq!(bd.len, 6);
    assert_eq!(bd.entries()[5].ticker_idx, None);
    assert_eq!(bd.unreported_count, 0);

    let mut ledger_summary = LedgerSummaryStats::default();
    compute_ledger_summary(&matrix, &proj_daily, 0, 16_384, &mut ledger_summary);
    assert_eq!(ledger_summary.total_col.count, 16_384);
    assert_eq!(ledger_summary.ticker_cols.len(), 64);
    assert_eq!(ledger_summary.ticker_cols[63].count, 16_384);

    assert_eq!(matrix.ticker_window_counts(0, 0, 16_384), (8_192, 16_384));
    let compare_set = resolve_issuers_compare_set(&matrix, &[], 0, 16_384);
    assert_eq!(compare_set.len(), DEFAULT_ISSUERS_COMPARE_COUNT);
    assert!(compare_set.is_default);
    let mut issuer_rows = Vec::new();
    build_issuer_rows(
        &matrix,
        &compare_set,
        0,
        16_384,
        IssuerSortSpec::default(),
        &mut issuer_rows,
    );
    assert_eq!(issuer_rows.len(), 64);

    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = EtfSceneScratch::default();
    let vp = EtfViewport {
        visible_bars: 500.0,
        right_offset: 0.0,
        custom_zoom: true,
    };
    let scene = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &matrix,
            proj: &proj_daily,
            viewport: &vp,
            bar_mode: EtfBarMode::Stacked,
            show_cumulative: true,
            ma_period: EtfMaPeriod::Off,
            canvas_w: 1200.0,
            canvas_h: 500.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    let visible_bars = scene.visible.end - scene.visible.start;
    let bar_count = scene
        .content
        .layers
        .iter()
        .filter_map(|layer| match layer {
            CanvasLayer::Bars(bars) => Some(bars.len()),
            _ => None,
        })
        .sum::<usize>();
    assert!(bar_count <= visible_bars * 12);
}

#[test]
fn single_day_total_only_and_negative_zero_scene_edge_cases() {
    assert_eq!(format_money(-0.0), "$0.00M");
    assert_eq!(format_signed_money(-0.0), "$0.00M");
    assert_eq!(format_axis_tick(-0.0, 1.0), "0");

    let snap = CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Hype,
                tickers: vec![SmolStr::new_static("BHYP")],
                rows: vec![EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![opt_f(12.5)],
                    total: opt_f(12.5),
                }],
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Sol,
                tickers: vec![SmolStr::new_static("BSOL"), SmolStr::new_static("FSOL")],
                rows: vec![EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![OptFiniteF64::NONE, OptFiniteF64::NONE],
                    total: opt_f(55.5),
                }],
            },
        ],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    };
    let parsed = EtfSnapshot::from_model(snap).expect("parse edge snapshot");
    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = EtfSceneScratch::default();

    let hype = parsed.matrix(EtfAsset::Hype);
    let hype_proj = EtfProjection::build(&hype, hype.all_tickers_mask(), EtfGranularity::Daily);
    let mut hype_vp = EtfViewport::default();
    hype_vp.apply_window_preset(EtfWindow::Days90, &hype_proj.bars);
    let flow_single = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &hype,
            proj: &hype_proj,
            viewport: &hype_vp,
            bar_mode: EtfBarMode::Stacked,
            show_cumulative: true,
            ma_period: EtfMaPeriod::Days7,
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    assert!(
        flow_single
            .content
            .layers
            .iter()
            .any(|l| matches!(l, CanvasLayer::Bars(b) if b.len() == 1))
    );
    assert!(flow_single.content.layers.iter().any(
        |l| matches!(l, CanvasLayer::Discs(d) if d.len() == 1 && (d[0].radius - 3.0).abs() < 1e-6)
    ));

    let hype_compare = resolve_issuers_compare_set(&hype, &[], 0, 1);
    let issuers_single = build_issuers_base_scene(
        IssuersBaseSceneInput {
            matrix: &hype,
            compare_set: &hype_compare,
            day_start: 0,
            day_end: 1,
            canvas_w: 800.0,
            canvas_h: 300.0,
            theme: &theme,
        },
        &mut scratch,
    );
    let issuers_single_content = issuers_single.compose_content(None);
    assert!(issuers_single_content.layers.iter().any(
        |l| matches!(l, CanvasLayer::Discs(d) if d.len() == 1 && (d[0].radius - 3.0).abs() < 1e-6)
    ));

    let sol = parsed.matrix(EtfAsset::Sol);
    let sol_proj = EtfProjection::build(&sol, sol.all_tickers_mask(), EtfGranularity::Daily);
    assert!(sol_proj.bars[0].has_any_present);
    assert!((sol_proj.bars[0].net_flow - 55.5).abs() < 1e-12);
    let sol_bd = sol_proj.bar_breakdown(0, &sol);
    assert_eq!(sol_bd.len, 0);
    assert_eq!(sol_bd.unreported_count, 2);

    let mut sol_vp = EtfViewport::default();
    sol_vp.apply_window_preset(EtfWindow::Days90, &sol_proj.bars);
    let sol_base = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &sol,
            proj: &sol_proj,
            viewport: &sol_vp,
            bar_mode: EtfBarMode::Stacked,
            show_cumulative: true,
            ma_period: EtfMaPeriod::Off,
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    let hover = evaluate_flow_hover(FlowHoverInput {
        matrix: &sol,
        proj: &sol_proj,
        base: &sol_base,
        local_pos: Some((sol_base.proj.index_to_x(0), 200.0)),
        pinned_bar: None,
        theme: &theme,
        lang: &lang,
    })
    .expect("hover on total-only row");
    assert_eq!(
        hover
            .card
            .expect("card")
            .breakdown
            .expect("breakdown")
            .unreported_count,
        2
    );
}

#[test]
fn regression_hover_handles_negative_and_nan_plot_rect() {
    let parsed = EtfSnapshot::from_model(build_sample_snapshot()).expect("sample snapshot");
    let btc = parsed.matrix(EtfAsset::Btc);
    let proj = EtfProjection::build(&btc, btc.all_tickers_mask(), EtfGranularity::Daily);
    let mut vp = EtfViewport::default();
    vp.apply_window_preset(EtfWindow::Days90, &proj.bars);
    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = EtfSceneScratch::default();

    let mut flow_base = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &btc,
            proj: &proj,
            viewport: &vp,
            bar_mode: EtfBarMode::Net,
            show_cumulative: true,
            ma_period: EtfMaPeriod::Off,
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    let btc_compare = resolve_issuers_compare_set(&btc, &[], 0, btc.day_count());
    let mut issuers_base = build_issuers_base_scene(
        IssuersBaseSceneInput {
            matrix: &btc,
            compare_set: &btc_compare,
            day_start: 0,
            day_end: btc.day_count(),
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
        },
        &mut scratch,
    );
    let fx = flow_base.proj.index_to_x(0);
    let ix = issuers_base.proj.index_to_x(0);

    for bad_plot in [
        PlotRect::new(8.0, 24.0, 600.0, -40.0),
        PlotRect::new(8.0, f32::NAN, 600.0, f32::NAN),
    ] {
        flow_base.plot = bad_plot;
        let fh = evaluate_flow_hover(FlowHoverInput {
            matrix: &btc,
            proj: &proj,
            base: &flow_base,
            local_pos: Some((fx, 100.0)),
            pinned_bar: None,
            theme: &theme,
            lang: &lang,
        })
        .expect("flow hover");
        assert!(fh.crosshair_y.is_finite());
        assert!(fh.cursor_x.is_finite());
        assert!(fh.cursor_y.is_finite());

        issuers_base.plot = bad_plot;
        let ih = evaluate_issuers_hover(IssuersHoverInput {
            matrix: &btc,
            base: &issuers_base,
            local_x: ix,
            local_y: 100.0,
            theme: &theme,
        })
        .expect("issuers hover");
        assert!(ih.crosshair_y.is_finite());
        assert!(ih.cursor_x.is_finite());
        assert!(ih.cursor_y.is_finite());
    }
}

#[test]
fn static_legends_and_hover_card_data_invariants() {
    let parsed = EtfSnapshot::from_model(build_sample_snapshot()).expect("sample snapshot");
    let btc = parsed.matrix(EtfAsset::Btc);
    let theme = Theme::dark();
    let lang = make_lang();
    let mut scratch = EtfSceneScratch::default();

    let leg_full: FlowLegend = build_flow_legend(
        EtfBarMode::Net,
        true,
        EtfGranularity::Daily,
        EtfMaPeriod::Days7,
        &theme,
        &lang,
    );
    assert_eq!(leg_full.len, MAX_FLOW_LEGEND_ITEMS);
    for item in &leg_full.items[..leg_full.len] {
        assert!(!item.label.is_empty());
        assert!(!item.label.contains('$'));
        assert!(!item.label.contains("2026"));
    }

    let leg_stacked_no_cum = build_flow_legend(
        EtfBarMode::Stacked,
        false,
        EtfGranularity::Daily,
        EtfMaPeriod::Days30,
        &theme,
        &lang,
    );
    assert_eq!(leg_stacked_no_cum.len, 2);
    assert_eq!(
        leg_stacked_no_cum.items[0].label,
        lang.text("widget.crypto_etf.mode_stacked")
    );
    assert_eq!(
        leg_stacked_no_cum.items[1].label,
        EtfMaPeriod::Days30.localized_label(&lang)
    );

    let leg_weekly = build_flow_legend(
        EtfBarMode::Net,
        true,
        EtfGranularity::Weekly,
        EtfMaPeriod::Days7,
        &theme,
        &lang,
    );
    assert_eq!(leg_weekly.len, 2);

    let leg_minimal = build_flow_legend(
        EtfBarMode::Net,
        false,
        EtfGranularity::Monthly,
        EtfMaPeriod::Off,
        &theme,
        &lang,
    );
    assert_eq!(leg_minimal.len, 1);

    let proj_multi = EtfProjection::build(&btc, btc.all_tickers_mask(), EtfGranularity::Daily);
    let mut vp = EtfViewport::default();
    vp.apply_window_preset(EtfWindow::Days90, &proj_multi.bars);

    let flow_base_multi = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &btc,
            proj: &proj_multi,
            viewport: &vp,
            bar_mode: EtfBarMode::Net,
            show_cumulative: true,
            ma_period: EtfMaPeriod::Days7,
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    assert_eq!(flow_base_multi.legend, leg_full);

    let bar_idx = 39usize;
    let fx_multi = flow_base_multi.proj.index_to_x(bar_idx);
    let fh_multi = evaluate_flow_hover(FlowHoverInput {
        matrix: &btc,
        proj: &proj_multi,
        base: &flow_base_multi,
        local_pos: Some((fx_multi, 180.0)),
        pinned_bar: None,
        theme: &theme,
        lang: &lang,
    })
    .expect("multi-fund pointer hover");
    let card_multi: FlowHoverCardData = fh_multi.card.expect("multi-fund hover card");
    assert_eq!(card_multi.net_flow, Some(75.3));
    assert!(card_multi.cum_flow.is_some());
    assert!(matches!(card_multi.ma_value, Some((EtfMaPeriod::Days7, v)) if v.is_finite()));
    assert!(card_multi.breakdown.is_some());
    assert!((fh_multi.cursor_x - fx_multi).abs() < 1e-4);
    assert!((fh_multi.cursor_y - 180.0).abs() < 1e-4);

    let fh_pinned = evaluate_flow_hover(FlowHoverInput {
        matrix: &btc,
        proj: &proj_multi,
        base: &flow_base_multi,
        local_pos: None,
        pinned_bar: Some(bar_idx),
        theme: &theme,
        lang: &lang,
    })
    .expect("pinned bar frame");
    assert!(!fh_pinned.show_crosshair);
    assert!(fh_pinned.left_pill.is_some());
    assert_eq!(fh_pinned.card, None);
    assert!((fh_pinned.cursor_x - fh_pinned.snapped_x).abs() < 1e-6);
    assert!(fh_pinned.cursor_y.is_finite());

    let proj_single = EtfProjection::build(&btc, 1u64, EtfGranularity::Daily);
    let flow_base_single = build_flow_base_scene(
        FlowBaseSceneInput {
            matrix: &btc,
            proj: &proj_single,
            viewport: &vp,
            bar_mode: EtfBarMode::Net,
            show_cumulative: false,
            ma_period: EtfMaPeriod::Days7,
            canvas_w: 800.0,
            canvas_h: 400.0,
            theme: &theme,
            lang: &lang,
        },
        &mut scratch,
    );
    let fx_single = flow_base_single.proj.index_to_x(bar_idx);
    let fh_single = evaluate_flow_hover(FlowHoverInput {
        matrix: &btc,
        proj: &proj_single,
        base: &flow_base_single,
        local_pos: Some((fx_single, 180.0)),
        pinned_bar: None,
        theme: &theme,
        lang: &lang,
    })
    .expect("single-fund pointer hover");
    let card_single = fh_single.card.expect("single-fund hover card");
    assert_eq!(card_single.net_flow, Some(120.5));
    assert_eq!(card_single.cum_flow, None);
    assert!(matches!(card_single.ma_value, Some((EtfMaPeriod::Days7, v)) if v.is_finite()));
    assert_eq!(card_single.breakdown, None);

    let tickers_8: Vec<SmolStr> = (0..8).map(|i| SmolStr::new(format!("FND{i}"))).collect();
    let snap_8 = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: tickers_8,
            rows: vec![
                EtfFlowRow {
                    date: cal(2026, 3, 14),
                    values: (0..8).map(|i| opt_f((8 - i) as f64 * 10.0)).collect(),
                    total: opt_f(360.0),
                },
                EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![
                        opt_f(50.0),
                        OptFiniteF64::NONE,
                        opt_f(-10.0),
                        opt_f(20.0),
                        opt_f(5.0),
                        opt_f(1.0),
                        opt_f(1.0),
                        opt_f(1.0),
                    ],
                    total: opt_f(68.0),
                },
            ],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    let parsed_8 = EtfSnapshot::from_model(snap_8).expect("8-fund snapshot");
    let mat_8 = parsed_8.matrix(EtfAsset::Btc);
    let default_cmp_8 = resolve_issuers_compare_set(&mat_8, &[], 0, mat_8.day_count());
    assert!(default_cmp_8.is_default);
    assert_eq!(default_cmp_8.len(), DEFAULT_ISSUERS_COMPARE_COUNT);

    let custom_6_names: Vec<SmolStr> = (0..7).map(|i| SmolStr::new(format!("FND{i}"))).collect();
    let custom_cmp_6 = resolve_issuers_compare_set(&mat_8, &custom_6_names, 0, mat_8.day_count());
    assert!(!custom_cmp_6.is_default);
    assert_eq!(custom_cmp_6.len(), MAX_COMPARE_FUNDS);

    let issuers_base = build_issuers_base_scene(
        IssuersBaseSceneInput {
            matrix: &mat_8,
            compare_set: &custom_cmp_6,
            day_start: 0,
            day_end: mat_8.day_count(),
            canvas_w: 800.0,
            canvas_h: 320.0,
            theme: &theme,
        },
        &mut scratch,
    );
    assert_eq!(issuers_base.curves.len(), MAX_COMPARE_FUNDS);
    assert!(!issuers_base.is_rebased);
    let ix1 = issuers_base.proj.index_to_x(1);
    let ih1 = evaluate_issuers_hover(IssuersHoverInput {
        matrix: &mat_8,
        base: &issuers_base,
        local_x: ix1,
        local_y: 160.0,
        theme: &theme,
    })
    .expect("issuers hover day 1");
    let ih_card: IssuersHoverCardData = ih1.card;
    assert_eq!(usize::from(ih_card.len), MAX_COMPARE_FUNDS);
    assert!(ih1.cursor_x.is_finite());
    assert!(ih1.cursor_y.is_finite());
    assert!((ih1.cursor_x - ix1).abs() < 1e-4);
    assert!((ih1.cursor_y - 160.0).abs() < 1e-4);
    assert!(ih1.cursor_x >= issuers_base.plot.x);
    assert!(ih1.cursor_x <= issuers_base.plot.x + issuers_base.plot.width);
    assert!(ih1.cursor_y >= issuers_base.plot.y);
    assert!(ih1.cursor_y <= issuers_base.plot.y + issuers_base.plot.height);
    assert_eq!(ih_card.entries[0].daily_flow, Some(50.0));
    assert!((ih_card.entries[0].cum_flow - 130.0).abs() < 1e-12);
    assert_eq!(ih_card.entries[1].daily_flow, None);
    assert!((ih_card.entries[1].cum_flow - 70.0).abs() < 1e-12);
    assert_eq!(ih_card.entries[5].daily_flow, Some(1.0));
    assert!((ih_card.entries[5].cum_flow - 31.0).abs() < 1e-12);
}

#[test]
fn range_granularity_exhaustive_21_pairs_and_idempotence() {
    let is_valid = |w: EtfWindow, g: EtfGranularity| -> bool {
        !matches!(
            (w, g),
            (
                EtfWindow::Days7,
                EtfGranularity::Weekly | EtfGranularity::Monthly
            ) | (EtfWindow::Days30, EtfGranularity::Monthly)
        )
    };

    let mut pairs = 0usize;
    for w in EtfWindow::ALL {
        for g in EtfGranularity::ALL {
            pairs += 1;
            let clamped = w.clamp_granularity(g);
            assert!(is_valid(w, clamped));
            assert_eq!(w.clamp_granularity(clamped), clamped);
            assert_eq!(clamped.step_window(w), w);

            let stepped = g.step_window(w);
            assert!(is_valid(stepped, g));
            assert_eq!(g.step_window(stepped), stepped);
            assert_eq!(stepped.clamp_granularity(g), g);
        }
    }
    assert_eq!(pairs, 21);

    assert_eq!(
        EtfWindow::Days7.clamp_granularity(EtfGranularity::Weekly),
        EtfGranularity::Daily
    );
    assert_eq!(
        EtfWindow::Days7.clamp_granularity(EtfGranularity::Monthly),
        EtfGranularity::Daily
    );
    assert_eq!(
        EtfWindow::Days30.clamp_granularity(EtfGranularity::Monthly),
        EtfGranularity::Weekly
    );
    assert_eq!(
        EtfGranularity::Weekly.step_window(EtfWindow::Days7),
        EtfWindow::Days30
    );
    assert_eq!(
        EtfGranularity::Monthly.step_window(EtfWindow::Days7),
        EtfWindow::Days90
    );
    assert_eq!(
        EtfGranularity::Monthly.step_window(EtfWindow::Days30),
        EtfWindow::Days90
    );
}

#[test]
fn partial_disclosure_strictly_respects_effective_mask() {
    let tickers: Vec<SmolStr> = ["IBIT", "FBTC", "GBTC", "ARKB"]
        .into_iter()
        .map(SmolStr::new_static)
        .collect();
    let start = Date::from_calendar_date(2026, Month::March, 1).expect("start");
    let mut rows = Vec::with_capacity(8);
    for d in 0..8_i64 {
        let vals = if d == 0 {
            vec![opt_f(10.0), opt_f(10.0), opt_f(10.0), opt_f(10.0)]
        } else if d < 7 {
            vec![opt_f(20.0), opt_f(15.0), opt_f(-5.0), OptFiniteF64::NONE]
        } else {
            vec![
                opt_f(30.0),
                opt_f(25.0),
                OptFiniteF64::NONE,
                OptFiniteF64::NONE,
            ]
        };
        rows.push(EtfFlowRow {
            date: calendar_date(start + Duration::days(d)),
            values: vals,
            total: OptFiniteF64::NONE,
        });
    }
    let snap = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    let parsed = EtfSnapshot::from_model(snap).expect("parse partial");
    let mat = parsed.matrix(EtfAsset::Btc);

    let proj_all = EtfProjection::build(&mat, mat.all_tickers_mask(), EtfGranularity::Daily);
    assert_eq!(proj_all.partial_disclosure, Some((2, 3)));
    assert_eq!(proj_all.active_counts(), (2, 3));

    let reported_only = (1u64 << 0) | (1u64 << 1);
    let proj_reported = EtfProjection::build(&mat, reported_only, EtfGranularity::Daily);
    assert_eq!(proj_reported.partial_disclosure, None);
    assert_eq!(proj_reported.active_counts(), (2, 2));

    let mixed = (1u64 << 0) | (1u64 << 2);
    let proj_mixed = EtfProjection::build(&mat, mixed, EtfGranularity::Daily);
    assert_eq!(proj_mixed.partial_disclosure, Some((1, 2)));
    assert_eq!(proj_mixed.active_counts(), (1, 2));

    let only_missing = 1u64 << 2;
    let proj_missing = EtfProjection::build(&mat, only_missing, EtfGranularity::Daily);
    assert_eq!(proj_missing.partial_disclosure, Some((0, 1)));
    assert_eq!(proj_missing.active_counts(), (0, 1));

    let inactive_recent = 1u64 << 3;
    let proj_inactive = EtfProjection::build(&mat, inactive_recent, EtfGranularity::Daily);
    assert_eq!(proj_inactive.partial_disclosure, None);
    assert_eq!(proj_inactive.active_counts(), (0, 0));
}

#[test]
fn issuers_rebased_curves_compose_content_hover_and_counts_edge_cases() {
    let tickers: Vec<SmolStr> = (0..7).map(|i| SmolStr::new(format!("F{i}"))).collect();
    let start = Date::from_calendar_date(2026, Month::February, 1).expect("start");
    let mut rows = Vec::with_capacity(10);
    for d in 0..10_i64 {
        let vals = if d < 5 {
            vec![
                opt_f(500.0),
                opt_f(400.0),
                opt_f(300.0),
                opt_f(200.0),
                opt_f(100.0),
                opt_f(50.0),
                opt_f(10.0),
            ]
        } else if d == 5 {
            vec![
                opt_f(10.0),
                opt_f(0.0),
                opt_f(-0.0),
                OptFiniteF64::NONE,
                opt_f(-30.0),
                opt_f(80.0),
                opt_f(2.0),
            ]
        } else {
            vec![
                opt_f(20.0),
                opt_f(15.0),
                opt_f(5.0),
                opt_f(-10.0),
                opt_f(4.0),
                opt_f(40.0),
                opt_f(1.0),
            ]
        };
        rows.push(EtfFlowRow {
            date: calendar_date(start + Duration::days(d)),
            values: vals,
            total: OptFiniteF64::NONE,
        });
    }
    let snap = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    let parsed = EtfSnapshot::from_model(snap).expect("parse rebased");
    let mat = parsed.matrix(EtfAsset::Btc);

    assert_eq!(mat.ticker_window_counts(1, 5, 10), (4, 5));
    assert_eq!(mat.ticker_window_counts(2, 5, 10), (4, 5));
    assert_eq!(mat.ticker_window_counts(3, 5, 10), (0, 4));

    let day_start = 5usize;
    let day_end = 10usize;
    let cmp: IssuersCompareSet = resolve_issuers_compare_set(&mat, &[], day_start, day_end);
    assert!(cmp.is_default);
    assert_eq!(cmp.len(), DEFAULT_ISSUERS_COMPARE_COUNT);
    assert_eq!(cmp.tickers[0], Some(5));
    assert_eq!(cmp.slot_of(6), None);

    let theme = Theme::dark();
    let mut scratch = EtfSceneScratch::default();
    let base = build_issuers_base_scene(
        IssuersBaseSceneInput {
            matrix: &mat,
            compare_set: &cmp,
            day_start,
            day_end,
            canvas_w: 800.0,
            canvas_h: 320.0,
            theme: &theme,
        },
        &mut scratch,
    );
    assert!(base.is_rebased);
    assert!(base.right_axis.scale.min <= 0.0 && base.right_axis.scale.max >= 0.0);

    let x_first = base.proj.index_to_x(0);
    let hover_first = evaluate_issuers_hover(IssuersHoverInput {
        matrix: &mat,
        base: &base,
        local_x: x_first,
        local_y: 120.0,
        theme: &theme,
    })
    .expect("hover first day");
    for entry in &hover_first.card.entries[..usize::from(hover_first.card.len)] {
        let ti = usize::from(entry.ticker_idx);
        let expected_first = mat.flow(day_start, ti).unwrap_or(0.0);
        assert!((entry.cum_flow - expected_first).abs() < 1e-12);
    }

    let x_last = base.proj.index_to_x(day_end - day_start - 1);
    let hover_last = evaluate_issuers_hover(IssuersHoverInput {
        matrix: &mat,
        base: &base,
        local_x: x_last,
        local_y: 120.0,
        theme: &theme,
    })
    .expect("hover last day");
    for entry in &hover_last.card.entries[..usize::from(hover_last.card.len)] {
        let ti = usize::from(entry.ticker_idx);
        let expected_period = mat.ticker_window_flow(ti, day_start, day_end);
        assert!((entry.cum_flow - expected_period).abs() < 1e-12);
    }

    let full_base = build_issuers_base_scene(
        IssuersBaseSceneInput {
            matrix: &mat,
            compare_set: &cmp,
            day_start: 0,
            day_end,
            canvas_w: 800.0,
            canvas_h: 320.0,
            theme: &theme,
        },
        &mut scratch,
    );
    assert!(!full_base.is_rebased);
    let full_last = evaluate_issuers_hover(IssuersHoverInput {
        matrix: &mat,
        base: &full_base,
        local_x: full_base.proj.index_to_x(day_end - 1),
        local_y: 120.0,
        theme: &theme,
    })
    .expect("full hover last");
    for entry in &full_last.card.entries[..usize::from(full_last.card.len)] {
        let ti = usize::from(entry.ticker_idx);
        assert!((entry.cum_flow - mat.ticker_inception_cum(ti)).abs() < 1e-12);
    }

    let static_len = base.static_layers.layers.len();
    let collect_polylines = |content: &ui::canvas::CanvasContent| -> Vec<(f32, f32)> {
        content.layers[static_len..]
            .iter()
            .filter_map(|layer| match layer {
                CanvasLayer::Polyline(pl) => Some((pl.stroke_width.value(), pl.color.alpha())),
                _ => None,
            })
            .collect()
    };

    let normal_pl = collect_polylines(&base.compose_content(None));
    let unplotted_pl = collect_polylines(&base.compose_content(Some(6)));
    assert_eq!(normal_pl.len(), DEFAULT_ISSUERS_COMPARE_COUNT);
    assert_eq!(normal_pl, unplotted_pl);

    let plotted_ti = usize::from(base.curves[0].ticker_idx);
    let hovered_pl = collect_polylines(&base.compose_content(Some(plotted_ti)));
    assert_eq!(hovered_pl.len(), DEFAULT_ISSUERS_COMPARE_COUNT);
    for &(w, a) in &hovered_pl[..hovered_pl.len() - 1] {
        assert!((w - 1.5).abs() < 1e-5);
        assert!((a - 0.26 * base.curves[1].base_color.alpha()).abs() < 1e-3);
    }
    let (last_w, last_a) = *hovered_pl.last().expect("hovered last polyline");
    assert!((last_w - 2.4).abs() < 1e-5);
    assert!((last_a - base.curves[0].base_color.alpha()).abs() < 1e-5);

    let mut rows_vec = Vec::new();
    build_issuer_rows(
        &mat,
        &cmp,
        day_start,
        day_end,
        IssuerSortSpec::default(),
        &mut rows_vec,
    );
    let custom_cmp = resolve_issuers_compare_set(
        &mat,
        &[SmolStr::new_static("F6"), SmolStr::new_static("F0")],
        day_start,
        day_end,
    );
    update_issuer_row_color_slots(&custom_cmp, &mut rows_vec);
    assert_eq!(
        rows_vec
            .iter()
            .find(|r| r.ticker_idx == 6)
            .expect("F6")
            .color_slot,
        Some(0)
    );
    assert_eq!(
        rows_vec
            .iter()
            .find(|r| r.ticker_idx == 0)
            .expect("F0")
            .color_slot,
        Some(1)
    );
    sort_issuer_rows(
        &mat,
        IssuerSortSpec {
            column: IssuerSortColumn::Window,
            descending: true,
        },
        &mut rows_vec,
    );
    assert_eq!(rows_vec[0].ticker_idx, 5);
}

#[test]
fn clamp_plot_cursor_bounds_and_non_finite_invariants() {
    let plot = PlotRect::new(8.0, 24.0, 600.0, 320.0);
    let (cx, cy) = clamp_plot_cursor(plot, 150.0, 180.0);
    assert_eq!((cx, cy), (150.0, 180.0));

    let (cx_lo, cy_lo) = clamp_plot_cursor(plot, -50.0, 4.0);
    assert_eq!((cx_lo, cy_lo), (8.0, 24.0));

    let (cx_hi, cy_hi) = clamp_plot_cursor(plot, 999.0, 999.0);
    assert_eq!((cx_hi, cy_hi), (608.0, 344.0));

    let neg_plot = PlotRect::new(10.0, 20.0, -40.0, -10.0);
    assert_eq!(clamp_plot_cursor(neg_plot, 50.0, 50.0), (10.0, 20.0));

    for bad_plot in [
        PlotRect::new(f32::NAN, 24.0, 600.0, 320.0),
        PlotRect::new(8.0, f32::INFINITY, 600.0, 320.0),
        PlotRect::new(8.0, 24.0, f32::NAN, f32::NEG_INFINITY),
    ] {
        for (lx, ly) in [
            (100.0, 100.0),
            (f32::NAN, f32::NAN),
            (f32::INFINITY, f32::NEG_INFINITY),
        ] {
            let (rx, ry) = clamp_plot_cursor(bad_plot, lx, ly);
            assert!(rx.is_finite() && ry.is_finite());
        }
    }

    let (nx, ny) = clamp_plot_cursor(plot, f32::NAN, f32::INFINITY);
    assert_eq!((nx, ny), (8.0, 24.0));
}
