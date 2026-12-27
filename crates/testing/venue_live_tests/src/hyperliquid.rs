use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use market_model::{
    hyperliquid::HyperliquidWalletUpdate,
    instrument::ListingKey,
    market::{Adjustment, CandleQuery, TimeFrame},
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsQuery, PredictionEventsSort,
        PredictionLegRef, PredictionRange,
    },
    venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, MarketFeedAdapter, PredictionAdapter, VenueAdapter,
};
use venue_hyperliquid::{
    adapter::HyperliquidAdapter,
    config::{
        HYPERLIQUID_OUTCOME_CORE, HYPERLIQUID_OUTCOME_VENUE_PREFIX, HYPERLIQUID_PERP_DEX_PREFIX,
    },
};

use crate::runner::{
    HEAVY_REST_TIMEOUT, LiveHarness, ProbeFailure, REST_TIMEOUT, VenueReport, WS_ACTIVE_TIMEOUT,
    WS_SPORADIC_CONNECT_TIMEOUT, check_all_tickers, check_candles, check_catalog_scope,
    check_no_unresolved_template_title, check_order_book, check_order_book_lenient_empty,
    check_order_book_update, check_perp_snapshots, check_prediction_event_card,
    check_prediction_event_detail, check_prediction_order_book,
    check_prediction_order_book_updates, check_prediction_series, check_prediction_series_ws,
    check_prediction_trades, check_single_candle, check_single_trade, check_ticker, check_trades,
    check_trades_allow_empty, pick_preferred_listing,
};

const HLP_VAULT_ADDRESS: &str = "0xdfc24b077bc1425ad1dea75bcb6f8158e10df303";
const MS_PER_DAY: i64 = 86_400_000;

pub async fn run(harness: &LiveHarness) -> VenueReport {
    let mut report = VenueReport::new(VenueId::Hyperliquid);
    let adapter = HyperliquidAdapter::new();
    let core_perp_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let core_spot_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let cancel = harness.ctx.transport.lifecycle().token();
    let Some(catalog) = harness
        .run_step(
            &mut report,
            "load_catalog",
            HEAVY_REST_TIMEOUT,
            || adapter.load_catalog(&harness.ctx, &cancel),
            |loaded| {
                let perp_count = check_catalog_scope(loaded, &core_perp_route)?;
                let spot_count = check_catalog_scope(loaded, &core_spot_route)?;
                let mut perp_dex_scopes = 0usize;
                let mut outcome_scopes = 0usize;
                for scope in &loaded.scopes {
                    let s = scope.route.scope.as_str();
                    if s.starts_with(HYPERLIQUID_PERP_DEX_PREFIX) {
                        perp_dex_scopes += 1;
                    } else if s == HYPERLIQUID_OUTCOME_CORE
                        || s.starts_with(HYPERLIQUID_OUTCOME_VENUE_PREFIX)
                    {
                        outcome_scopes += 1;
                    }
                }
                Ok(format!(
                    "scopes={} core_perp={perp_count} core_spot={spot_count} perp_dex_scopes={perp_dex_scopes} outcome_scopes={outcome_scopes}",
                    loaded.scopes.len()
                ))
            },
        )
        .await
    else {
        adapter.disconnect();
        return report;
    };

    let Some(feed) = adapter.market_feed() else {
        report.record_fail(
            "market_feed",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("hyperliquid adapter missing market_feed"),
        );
        adapter.disconnect();
        return report;
    };

    let core_perp_listing = pick_preferred_listing(
        &catalog,
        &core_perp_route,
        &["BTC/USDC:USDC", "ETH/USDC:USDC", "SOL/USDC:USDC"],
        &["USDC"],
    );
    if let Some(ref listing) = core_perp_listing {
        probe_core_perp(harness, feed, &mut report, &core_perp_route, listing).await;
    } else {
        report.record_fail(
            "core-perp.select_listing",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("no hyperliquid core-perp listing found"),
        );
    }

    probe_core_spot(harness, feed, &mut report, &catalog, &core_spot_route).await;

    let first_perp_dex_route = catalog
        .scopes
        .iter()
        .find(|scope| {
            scope
                .route
                .scope
                .as_str()
                .starts_with(HYPERLIQUID_PERP_DEX_PREFIX)
                && catalog
                    .listings
                    .iter()
                    .any(|item| item.key.route == scope.route)
        })
        .map(|scope| scope.route.clone());

    if let Some(ref dex_route) = first_perp_dex_route {
        probe_perp_dex(harness, feed, &mut report, &catalog, dex_route).await;
    }

    let prediction_target = if let Some(pred) = adapter.prediction_feed() {
        probe_prediction(harness, pred, &mut report).await
    } else {
        report.record_fail(
            "prediction_feed",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("hyperliquid adapter missing prediction_feed"),
        );
        None
    };

    let wallet_addr =
        EvmAddress::parse_case_insensitive(HLP_VAULT_ADDRESS).expect("valid static hlp address");
    let mut wallet_routes = vec![core_perp_route.clone(), core_spot_route.clone()];
    if let Some(ref dex_route) = first_perp_dex_route {
        wallet_routes.push(dex_route.clone());
    }

    if let Some(wallet) = adapter.hyperliquid_wallet() {
        probe_wallet_rest(
            harness,
            wallet,
            &mut report,
            &core_spot_route,
            &core_perp_route,
            &wallet_routes,
            wallet_addr,
        )
        .await;
    } else {
        report.record_fail(
            "hyperliquid_wallet",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("hyperliquid adapter missing hyperliquid_wallet"),
        );
    }

    if let Some(ref listing) = core_perp_listing {
        probe_market_ws(harness, feed, &mut report, listing).await;
    }

    if let Some((event_ref, legs, active_leg)) = prediction_target
        && let Some(pred) = adapter.prediction_feed()
    {
        let _ = harness
            .run_ws_active(
                &mut report,
                "prediction.ws.series",
                WS_ACTIVE_TIMEOUT,
                || pred.subscribe_prediction_series(&harness.ctx, event_ref.clone(), legs.clone()),
                |series| check_prediction_series_ws(series),
            )
            .await;

        let _ = harness
            .run_ws_active(
                &mut report,
                "prediction.ws.order_book",
                WS_ACTIVE_TIMEOUT,
                || {
                    pred.subscribe_prediction_order_book(
                        &harness.ctx,
                        event_ref.clone(),
                        legs.clone(),
                        active_leg.clone(),
                    )
                },
                |updates| check_prediction_order_book_updates(updates),
            )
            .await;
    }

    if let Some(wallet) = adapter.hyperliquid_wallet() {
        probe_wallet_ws(harness, wallet, &mut report, &wallet_routes, wallet_addr).await;
    }

    adapter.disconnect();
    report
}

async fn probe_core_perp(
    harness: &LiveHarness,
    feed: &dyn MarketFeedAdapter,
    report: &mut VenueReport,
    route: &VenueRoute,
    listing: &ListingKey,
) {
    let ctx = &harness.ctx;

    let _ = harness
        .run_step(
            report,
            &format!("core-perp.rest.candles({})", listing.symbol),
            REST_TIMEOUT,
            || {
                feed.candles(
                    ctx,
                    CandleQuery {
                        listing: listing.clone(),
                        timeframe: TimeFrame::Minute1,
                        adjustment: Adjustment::None,
                        start: None,
                        end: None,
                        limit: 20,
                    },
                )
            },
            |candles| check_candles(candles),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-perp.rest.order_book({})", listing.symbol),
            REST_TIMEOUT,
            || feed.order_book(ctx, listing.clone(), 20),
            check_order_book,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-perp.rest.trades({})", listing.symbol),
            REST_TIMEOUT,
            || feed.trades(ctx, listing.clone(), 20),
            |trades| check_trades(trades),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-perp.rest.ticker({})", listing.symbol),
            REST_TIMEOUT,
            || feed.ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "core-perp.rest.all_tickers",
            REST_TIMEOUT,
            || feed.all_tickers(ctx, route.clone()),
            |tickers| check_all_tickers(tickers, listing),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "core-perp.rest.all_perp_snapshots",
            REST_TIMEOUT,
            || feed.all_perp_snapshots(ctx, route.clone()),
            |snaps| check_perp_snapshots(snaps, listing),
        )
        .await;
}

async fn probe_core_spot(
    harness: &LiveHarness,
    feed: &dyn MarketFeedAdapter,
    report: &mut VenueReport,
    catalog: &market_runtime::adapter::LoadedCatalog,
    route: &VenueRoute,
) {
    let ctx = &harness.ctx;
    let fallback_listing = pick_preferred_listing(
        catalog,
        route,
        &["HYPE/USDC", "UBTC/USDC", "PURR/USDC", "UETH/USDC"],
        &["USDC"],
    );

    let all_tickers = harness
        .run_step(
            report,
            "core-spot.rest.all_tickers",
            REST_TIMEOUT,
            || feed.all_tickers(ctx, route.clone()),
            |tickers| {
                if tickers.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "hyperliquid core-spot all_tickers is empty",
                    ));
                }
                let positive_count = tickers.iter().filter(|t| t.last > Decimal::ZERO).count();
                if positive_count == 0 {
                    return Err(ProbeFailure::assertion(
                        "hyperliquid core-spot all_tickers has zero positive prices",
                    ));
                }
                Ok(format!("count={} positive={positive_count}", tickers.len()))
            },
        )
        .await;

    let listing = all_tickers
        .as_deref()
        .and_then(|tickers| {
            tickers
                .iter()
                .filter(|t| {
                    t.last > Decimal::ZERO && t.quote_volume.unwrap_or(t.volume) > Decimal::ZERO
                })
                .max_by_key(|t| t.quote_volume.unwrap_or(t.volume))
                .map(|t| t.listing.clone())
        })
        .or(fallback_listing);

    let Some(listing) = listing else {
        report.record_fail(
            "core-spot.select_listing",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("no liquid hyperliquid core-spot listing found"),
        );
        return;
    };

    let _ = harness
        .run_step(
            report,
            &format!("core-spot.rest.candles({})", listing.symbol),
            REST_TIMEOUT,
            || {
                feed.candles(
                    ctx,
                    CandleQuery {
                        listing: listing.clone(),
                        timeframe: TimeFrame::Minute1,
                        adjustment: Adjustment::None,
                        start: None,
                        end: None,
                        limit: 20,
                    },
                )
            },
            |candles| check_candles(candles),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-spot.rest.order_book({})", listing.symbol),
            REST_TIMEOUT,
            || feed.order_book(ctx, listing.clone(), 20),
            check_order_book,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-spot.rest.trades({})", listing.symbol),
            REST_TIMEOUT,
            || feed.trades(ctx, listing.clone(), 20),
            |trades| check_trades(trades),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("core-spot.rest.ticker({})", listing.symbol),
            REST_TIMEOUT,
            || feed.ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;
}

async fn probe_perp_dex(
    harness: &LiveHarness,
    feed: &dyn MarketFeedAdapter,
    report: &mut VenueReport,
    catalog: &market_runtime::adapter::LoadedCatalog,
    route: &VenueRoute,
) {
    let ctx = &harness.ctx;
    let label = route.scope.as_str();
    let fallback_listing = pick_preferred_listing(catalog, route, &[], &["USDC", "USDH"]);

    let all_tickers = harness
        .run_step(
            report,
            &format!("{label}.rest.all_tickers"),
            REST_TIMEOUT,
            || feed.all_tickers(ctx, route.clone()),
            |tickers| {
                if tickers.is_empty() {
                    return Err(ProbeFailure::assertion(format!(
                        "{label} all_tickers returned empty vec"
                    )));
                }
                Ok(format!("count={}", tickers.len()))
            },
        )
        .await;

    let listing = all_tickers
        .as_deref()
        .and_then(|tickers| {
            tickers
                .iter()
                .filter(|t| t.last > Decimal::ZERO)
                .max_by_key(|t| t.quote_volume.unwrap_or(t.volume))
                .map(|t| t.listing.clone())
        })
        .or(fallback_listing);

    let Some(listing) = listing else {
        return;
    };

    let _ = harness
        .run_step(
            report,
            &format!("{label}.rest.all_perp_snapshots"),
            REST_TIMEOUT,
            || feed.all_perp_snapshots(ctx, route.clone()),
            |snaps| check_perp_snapshots(snaps, &listing),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{label}.rest.ticker({})", listing.symbol),
            REST_TIMEOUT,
            || feed.ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{label}.rest.order_book({})", listing.symbol),
            REST_TIMEOUT,
            || feed.order_book(ctx, listing.clone(), 20),
            check_order_book_lenient_empty,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{label}.rest.candles({})", listing.symbol),
            REST_TIMEOUT,
            || {
                feed.candles(
                    ctx,
                    CandleQuery {
                        listing: listing.clone(),
                        timeframe: TimeFrame::Hour1,
                        adjustment: Adjustment::None,
                        start: None,
                        end: None,
                        limit: 20,
                    },
                )
            },
            |candles| check_candles(candles),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{label}.rest.trades({})", listing.symbol),
            REST_TIMEOUT,
            || feed.trades(ctx, listing.clone(), 20),
            |trades| check_trades_allow_empty(trades),
        )
        .await;
}

async fn probe_prediction(
    harness: &LiveHarness,
    pred: &dyn PredictionAdapter,
    report: &mut VenueReport,
) -> Option<(PredictionEventRef, Vec<PredictionLegRef>, PredictionLegRef)> {
    let ctx = &harness.ctx;
    let query = PredictionEventsQuery {
        venue: VenueId::Hyperliquid,
        category: None,
        search: None,
        sort: PredictionEventsSort::Volume24h,
        cursor: None,
        page_size: 25,
    };

    let page = harness
        .run_step(
            report,
            "prediction.rest.events",
            HEAVY_REST_TIMEOUT,
            || pred.prediction_events(ctx, query.clone()),
            |p| {
                if p.events.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "hyperliquid prediction_events returned empty list",
                    ));
                }
                for card in &p.events {
                    check_no_unresolved_template_title(card.title.as_str())?;
                    check_prediction_event_card(card)?;
                }
                Ok(format!(
                    "events={} categories={}",
                    p.events.len(),
                    p.categories.len()
                ))
            },
        )
        .await?;

    let mut ranked: Vec<_> = page.events.iter().collect();
    ranked.sort_by(|a, b| {
        let a_has_prob = a.options.iter().any(|o| o.probability.is_some());
        let b_has_prob = b.options.iter().any(|o| o.probability.is_some());
        b_has_prob.cmp(&a_has_prob).then_with(|| {
            b.volume
                .unwrap_or(Decimal::ZERO)
                .cmp(&a.volume.unwrap_or(Decimal::ZERO))
        })
    });

    let candidate_event = ranked.first()?.event.clone();
    let detail: PredictionEventDetail = harness
        .run_step(
            report,
            &format!("prediction.rest.event({})", candidate_event.event_id),
            HEAVY_REST_TIMEOUT,
            || pred.prediction_event(ctx, candidate_event.clone()),
            |d| {
                check_no_unresolved_template_title(d.title.as_str())?;
                let summary =
                    check_prediction_event_detail(d, "https://app.hyperliquid.xyz/trade")?;
                Ok(format!("title=\"{}\" {summary}", d.title))
            },
        )
        .await?;

    let selected_market = detail
        .markets
        .iter()
        .find(|m| m.is_open() && m.legs.iter().any(|l| l.probability.is_some()))
        .or_else(|| {
            detail
                .markets
                .iter()
                .find(|m| m.is_open() && !m.legs.is_empty())
        })
        .or_else(|| detail.markets.iter().find(|m| !m.legs.is_empty()));

    let Some(market) = selected_market else {
        report.record_fail(
            "prediction.select_leg",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("selected hyperliquid prediction event has no legs"),
        );
        return None;
    };

    let active_leg = market
        .legs
        .iter()
        .find(|l| l.probability.is_some())
        .map(|l| l.leg.clone())
        .or_else(|| market.default_leg.clone())
        .unwrap_or_else(|| market.legs[0].leg.clone());
    let legs = vec![active_leg.clone()];

    let _ = harness
        .run_step(
            report,
            &format!("prediction.rest.series({})", active_leg.leg_id),
            REST_TIMEOUT,
            || {
                pred.prediction_series(
                    ctx,
                    detail.event.clone(),
                    legs.clone(),
                    PredictionRange::Day1,
                )
            },
            |series| check_prediction_series(series, legs.len(), true),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("prediction.rest.order_book({})", active_leg.leg_id),
            REST_TIMEOUT,
            || {
                pred.prediction_order_book(
                    ctx,
                    detail.event.clone(),
                    legs.clone(),
                    active_leg.clone(),
                )
            },
            |book| {
                let summary = check_prediction_order_book(book, false)?;
                if book.tick_size > Decimal::new(1, 4) {
                    return Err(ProbeFailure::assertion(format!(
                        "hyperliquid prediction book tick_size {} exceeds 0.0001",
                        book.tick_size
                    )));
                }
                Ok(summary)
            },
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("prediction.rest.trades({})", active_leg.leg_id),
            REST_TIMEOUT,
            || {
                pred.prediction_trades(
                    ctx,
                    detail.event.clone(),
                    legs.clone(),
                    active_leg.clone(),
                    20,
                )
            },
            |trades| check_prediction_trades(trades),
        )
        .await;

    Some((detail.event, legs, active_leg))
}

async fn probe_wallet_rest(
    harness: &LiveHarness,
    wallet: &dyn HyperliquidWalletAdapter,
    report: &mut VenueReport,
    core_spot_route: &VenueRoute,
    core_perp_route: &VenueRoute,
    wallet_routes: &[VenueRoute],
    addr: EvmAddress,
) {
    let ctx = &harness.ctx;
    let now = UnixMillis::now();
    let day_ago = now.checked_sub_ms(MS_PER_DAY).unwrap_or(UnixMillis::ZERO);
    let week_ago = now
        .checked_sub_ms(7 * MS_PER_DAY)
        .unwrap_or(UnixMillis::ZERO);
    let month_ago = now
        .checked_sub_ms(30 * MS_PER_DAY)
        .unwrap_or(UnixMillis::ZERO);

    let _ = harness
        .run_step(
            report,
            "wallet.rest.spot_state",
            REST_TIMEOUT,
            || wallet.spot_state(ctx, core_spot_route.clone(), addr),
            |state| Ok(format!("balances={}", state.balances.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.perpetual_state",
            REST_TIMEOUT,
            || wallet.perpetual_state(ctx, core_perp_route.clone(), addr),
            |state| {
                if state.margin_summary.account_value.is_sign_negative() {
                    return Err(ProbeFailure::assertion(
                        "perpetual_state account_value is negative",
                    ));
                }
                Ok(format!(
                    "account_value={} positions={}",
                    state.margin_summary.account_value,
                    state.positions.len()
                ))
            },
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.spot_pairs",
            REST_TIMEOUT,
            || wallet.spot_pairs(ctx, core_spot_route.clone()),
            |pairs| {
                if pairs.is_empty() {
                    return Err(ProbeFailure::assertion("spot_pairs returned empty vec"));
                }
                Ok(format!("pairs={}", pairs.len()))
            },
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.open_orders",
            REST_TIMEOUT,
            || wallet.open_orders(ctx, wallet_routes.to_vec(), addr),
            |orders| Ok(format!("orders={}", orders.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.historical_orders",
            REST_TIMEOUT,
            || wallet.historical_orders(ctx, wallet_routes.to_vec(), addr),
            |orders| Ok(format!("orders={}", orders.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_fills",
            REST_TIMEOUT,
            || wallet.user_fills(ctx, wallet_routes.to_vec(), addr, false),
            |fills| Ok(format!("fills={}", fills.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_fills_by_time",
            HEAVY_REST_TIMEOUT,
            || wallet.user_fills_by_time(ctx, wallet_routes.to_vec(), addr, day_ago, now),
            |fills| Ok(format!("fills_24h={}", fills.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_ledger",
            HEAVY_REST_TIMEOUT,
            || wallet.user_ledger(ctx, wallet_routes.to_vec(), addr, month_ago),
            |events| Ok(format!("events_30d={}", events.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_portfolio",
            REST_TIMEOUT,
            || wallet.user_portfolio(ctx, wallet_routes.to_vec(), addr),
            |portfolio| {
                if portfolio.periods.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "user_portfolio returned zero periods",
                    ));
                }
                Ok(format!("periods={}", portfolio.periods.len()))
            },
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_funding",
            HEAVY_REST_TIMEOUT,
            || wallet.user_funding(ctx, wallet_routes.to_vec(), addr, week_ago, now),
            |events| Ok(format!("funding_7d={}", events.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_vault_equities",
            REST_TIMEOUT,
            || wallet.user_vault_equities(ctx, wallet_routes.to_vec(), addr),
            |equities| Ok(format!("vaults={}", equities.len())),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            "wallet.rest.user_twap_slice_fills",
            REST_TIMEOUT,
            || wallet.user_twap_slice_fills(ctx, wallet_routes.to_vec(), addr),
            |fills| Ok(format!("twap_fills={}", fills.len())),
        )
        .await;
}

async fn probe_market_ws(
    harness: &LiveHarness,
    feed: &dyn MarketFeedAdapter,
    report: &mut VenueReport,
    listing: &ListingKey,
) {
    let ctx = &harness.ctx;

    let _ = harness
        .run_ws_active(
            report,
            &format!("core-perp.ws.candles({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_candles(ctx, listing.clone(), TimeFrame::Minute1, Adjustment::None),
            check_single_candle,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("core-perp.ws.order_book({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_order_book(ctx, listing.clone(), 20),
            check_order_book_update,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("core-perp.ws.trades({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_trades(ctx, listing.clone()),
            check_single_trade,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("core-perp.ws.ticker({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;
}

async fn probe_wallet_ws(
    harness: &LiveHarness,
    wallet: &dyn HyperliquidWalletAdapter,
    report: &mut VenueReport,
    wallet_routes: &[VenueRoute],
    addr: EvmAddress,
) {
    let ctx = &harness.ctx;

    let _ = harness
        .run_ws_active(
            report,
            "wallet.ws.clearinghouse_state",
            WS_ACTIVE_TIMEOUT,
            || wallet.subscribe_clearinghouse_state(ctx, wallet_routes.to_vec(), addr),
            |update| match update {
                HyperliquidWalletUpdate::ClearinghouseState { state, .. } => Ok(format!(
                    "account_value={} positions={}",
                    state.margin_summary.account_value,
                    state.positions.len()
                )),
                other => Err(ProbeFailure::assertion(format!(
                    "unexpected wallet update variant: {other:?}"
                ))),
            },
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            "wallet.ws.spot_state",
            WS_ACTIVE_TIMEOUT,
            || wallet.subscribe_spot_state(ctx, wallet_routes.to_vec(), addr),
            |update| match update {
                HyperliquidWalletUpdate::SpotState { state, .. } => {
                    Ok(format!("balances={}", state.balances.len()))
                }
                other => Err(ProbeFailure::assertion(format!(
                    "unexpected spot_state update variant: {other:?}"
                ))),
            },
        )
        .await;

    let _ = harness
        .run_ws_sporadic(
            report,
            "wallet.ws.open_orders",
            WS_SPORADIC_CONNECT_TIMEOUT,
            || wallet.subscribe_open_orders(ctx, wallet_routes.to_vec(), addr),
            |update| match update {
                HyperliquidWalletUpdate::OpenOrders {
                    orders,
                    is_snapshot,
                    ..
                } => Ok(format!("snapshot={is_snapshot} orders={}", orders.len())),
                other => Err(ProbeFailure::assertion(format!(
                    "unexpected open_orders update variant: {other:?}"
                ))),
            },
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            "wallet.ws.fast_contexts",
            WS_ACTIVE_TIMEOUT,
            || wallet.subscribe_fast_contexts(ctx, wallet_routes.to_vec()),
            |update| match update {
                HyperliquidWalletUpdate::FastAssetContexts { contexts } => {
                    if contexts.is_empty() {
                        return Err(ProbeFailure::assertion(
                            "fast_contexts returned empty slice",
                        ));
                    }
                    Ok(format!("contexts={}", contexts.len()))
                }
                other => Err(ProbeFailure::assertion(format!(
                    "unexpected fast_contexts update variant: {other:?}"
                ))),
            },
        )
        .await;
}
