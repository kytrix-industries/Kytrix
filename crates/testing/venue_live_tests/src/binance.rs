use market_model::{
    instrument::ListingKey,
    market::{Adjustment, CandleQuery, StatisticsTimeFrame, StatsQuery, TimeFrame},
    venue::{BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, VenueId, VenueRoute},
};
use market_runtime::adapter::{MarketFeedAdapter, PerpStatsAdapter, VenueAdapter};
use venue_binance::adapter::BinanceAdapter;

use crate::runner::{
    HEAVY_REST_TIMEOUT, LiveHarness, ProbeFailure, REST_TIMEOUT, VenueReport, WS_ACTIVE_TIMEOUT,
    WS_SPORADIC_CONNECT_TIMEOUT, check_all_tickers, check_candles, check_catalog_scope,
    check_force_order, check_open_interest, check_order_book, check_order_book_update,
    check_perp_snapshots, check_ratio_points, check_single_candle, check_single_trade,
    check_taker_volume, check_ticker, check_trades, pick_preferred_listing,
};

pub async fn run(harness: &LiveHarness) -> VenueReport {
    let mut report = VenueReport::new(VenueId::Binance);
    let adapter = BinanceAdapter::new();
    let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);

    let cancel = harness.ctx.transport.lifecycle().token();
    let Some(catalog) = harness
        .run_step(
            &mut report,
            "load_catalog",
            HEAVY_REST_TIMEOUT,
            || adapter.load_catalog(&harness.ctx, &cancel),
            |loaded| {
                let spot_count = check_catalog_scope(loaded, &spot_route)?;
                let perp_count = check_catalog_scope(loaded, &perp_route)?;
                for scope in &loaded.scopes {
                    if scope.route != spot_route && scope.route != perp_route {
                        let _ = check_catalog_scope(loaded, &scope.route)?;
                    }
                }
                Ok(format!(
                    "scopes={} spot_trading={spot_count} perp_trading={perp_count}",
                    loaded.scopes.len()
                ))
            },
        )
        .await
    else {
        adapter.disconnect();
        return report;
    };

    check_metadata(&adapter, &catalog.scopes, &mut report);

    let Some(feed) = adapter.market_feed() else {
        report.record_fail(
            "market_feed",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("binance adapter missing market_feed"),
        );
        adapter.disconnect();
        return report;
    };

    if let Some(spot_listing) = pick_preferred_listing(
        &catalog,
        &spot_route,
        &["BTC/USDT", "ETH/USDT", "BTC/USDC"],
        &["USDT", "USDC"],
    ) {
        probe_market_scope(
            harness,
            feed,
            &mut report,
            "spot",
            &spot_route,
            &spot_listing,
            false,
        )
        .await;
    } else {
        report.record_fail(
            "spot.select_listing",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("no binance spot listing found in catalog"),
        );
    }

    if let Some(perp_listing) = pick_preferred_listing(
        &catalog,
        &perp_route,
        &["BTC/USDT:USDT", "ETH/USDT:USDT", "BTC/USDC:USDC"],
        &["USDT", "USDC"],
    ) {
        probe_market_scope(
            harness,
            feed,
            &mut report,
            "usd-m-perp",
            &perp_route,
            &perp_listing,
            true,
        )
        .await;

        if let Some(stats) = adapter.perp_stats() {
            probe_perp_stats(harness, stats, &mut report, "usd-m-perp", &perp_listing).await;
        } else {
            report.record_fail(
                "usd-m-perp.perp_stats",
                std::time::Duration::ZERO,
                &ProbeFailure::assertion("binance adapter missing perp_stats"),
            );
        }
    } else {
        report.record_fail(
            "usd-m-perp.select_listing",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("no binance usd-m-perp listing found in catalog"),
        );
    }

    for extra_scope in &catalog.scopes {
        if extra_scope.route == spot_route || extra_scope.route == perp_route {
            continue;
        }
        let label = extra_scope.route.scope.as_str();
        if let Some(listing) =
            pick_preferred_listing(&catalog, &extra_scope.route, &[], &["USD", "USDT"])
        {
            let is_perp = extra_scope
                .capabilities
                .contains(CapabilityId::PerpSnapshots);
            probe_market_scope(
                harness,
                feed,
                &mut report,
                label,
                &extra_scope.route,
                &listing,
                is_perp,
            )
            .await;
            if extra_scope
                .capabilities
                .contains(CapabilityId::OpenInterest)
                && let Some(stats) = adapter.perp_stats()
            {
                probe_perp_stats(harness, stats, &mut report, label, &listing).await;
            }
        }
    }

    adapter.disconnect();
    report
}

fn check_metadata(
    adapter: &BinanceAdapter,
    scopes: &[market_model::venue::ScopeDescriptor],
    report: &mut VenueReport,
) {
    let started = std::time::Instant::now();
    for scope in scopes {
        let tfs = match adapter.supported_timeframes(&scope.route) {
            Ok(v) if !v.is_empty() => v,
            Ok(_) => {
                report.record_fail(
                    "metadata",
                    started.elapsed(),
                    &ProbeFailure::assertion(format!(
                        "empty timeframes for {}",
                        scope.route.scope.as_str()
                    )),
                );
                return;
            }
            Err(err) => {
                report.record_fail("metadata", started.elapsed(), &ProbeFailure::Market(err));
                return;
            }
        };
        if adapter
            .supported_adjustments(&scope.route)
            .map_or(true, |v| v.is_empty())
        {
            report.record_fail(
                "metadata",
                started.elapsed(),
                &ProbeFailure::assertion(format!(
                    "empty adjustments for {}",
                    scope.route.scope.as_str()
                )),
            );
            return;
        }
        if adapter
            .order_book_depth(&scope.route)
            .map_or(true, |d| d == 0)
        {
            report.record_fail(
                "metadata",
                started.elapsed(),
                &ProbeFailure::assertion(format!(
                    "zero order_book_depth for {}",
                    scope.route.scope.as_str()
                )),
            );
            return;
        }
        if !tfs.contains(&TimeFrame::Minute1) {
            report.record_fail(
                "metadata",
                started.elapsed(),
                &ProbeFailure::assertion(format!(
                    "missing 1m timeframe for {}",
                    scope.route.scope.as_str()
                )),
            );
            return;
        }
    }
    report.record_pass(
        "metadata",
        started.elapsed(),
        &format!("validated {} scope(s)", scopes.len()),
    );
}

async fn probe_market_scope(
    harness: &LiveHarness,
    feed: &dyn MarketFeedAdapter,
    report: &mut VenueReport,
    scope_label: &str,
    route: &VenueRoute,
    listing: &ListingKey,
    is_perp: bool,
) {
    let ctx = &harness.ctx;

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.rest.candles({})", listing.symbol),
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
            &format!("{scope_label}.rest.order_book({})", listing.symbol),
            REST_TIMEOUT,
            || feed.order_book(ctx, listing.clone(), 20),
            check_order_book,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.rest.trades({})", listing.symbol),
            REST_TIMEOUT,
            || feed.trades(ctx, listing.clone(), 20),
            |trades| check_trades(trades),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.rest.ticker({})", listing.symbol),
            REST_TIMEOUT,
            || feed.ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.rest.all_tickers"),
            HEAVY_REST_TIMEOUT,
            || feed.all_tickers(ctx, route.clone()),
            |tickers| check_all_tickers(tickers, listing),
        )
        .await;

    if is_perp {
        let _ = harness
            .run_step(
                report,
                &format!("{scope_label}.rest.all_perp_snapshots"),
                HEAVY_REST_TIMEOUT,
                || feed.all_perp_snapshots(ctx, route.clone()),
                |snaps| check_perp_snapshots(snaps, listing),
            )
            .await;
    }

    let _ = harness
        .run_ws_active(
            report,
            &format!("{scope_label}.ws.candles({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_candles(ctx, listing.clone(), TimeFrame::Minute1, Adjustment::None),
            check_single_candle,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("{scope_label}.ws.order_book({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_order_book(ctx, listing.clone(), 20),
            check_order_book_update,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("{scope_label}.ws.trades({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_trades(ctx, listing.clone()),
            check_single_trade,
        )
        .await;

    let _ = harness
        .run_ws_active(
            report,
            &format!("{scope_label}.ws.ticker({})", listing.symbol),
            WS_ACTIVE_TIMEOUT,
            || feed.subscribe_ticker(ctx, listing.clone()),
            check_ticker,
        )
        .await;

    if is_perp {
        let _ = harness
            .run_ws_sporadic(
                report,
                &format!("{scope_label}.ws.force_orders"),
                WS_SPORADIC_CONNECT_TIMEOUT,
                || feed.subscribe_force_orders(ctx, route.clone()),
                check_force_order,
            )
            .await;
    }
}

async fn probe_perp_stats(
    harness: &LiveHarness,
    stats: &dyn PerpStatsAdapter,
    report: &mut VenueReport,
    scope_label: &str,
    listing: &ListingKey,
) {
    let ctx = &harness.ctx;
    let query = StatsQuery {
        listing: listing.clone(),
        timeframe: StatisticsTimeFrame::Minute5,
        limit: 10,
    };

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.stats.open_interest({})", listing.symbol),
            REST_TIMEOUT,
            || stats.open_interest(ctx, query.clone()),
            |pts| check_open_interest(pts),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!(
                "{scope_label}.stats.top_trader_account_ratio({})",
                listing.symbol
            ),
            REST_TIMEOUT,
            || stats.top_trader_account_ratio(ctx, query.clone()),
            |pts| check_ratio_points(pts),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!(
                "{scope_label}.stats.top_trader_position_ratio({})",
                listing.symbol
            ),
            REST_TIMEOUT,
            || stats.top_trader_position_ratio(ctx, query.clone()),
            |pts| check_ratio_points(pts),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!(
                "{scope_label}.stats.long_short_account_ratio({})",
                listing.symbol
            ),
            REST_TIMEOUT,
            || stats.long_short_account_ratio(ctx, query.clone()),
            |pts| check_ratio_points(pts),
        )
        .await;

    let _ = harness
        .run_step(
            report,
            &format!("{scope_label}.stats.taker_volume({})", listing.symbol),
            REST_TIMEOUT,
            || stats.taker_volume(ctx, query.clone()),
            |pts| check_taker_volume(pts),
        )
        .await;
}
