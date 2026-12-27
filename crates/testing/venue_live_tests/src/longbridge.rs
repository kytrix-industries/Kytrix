use data_core::decimal::Decimal;
use market_model::{
    instrument::ListingKey,
    market::{Adjustment, CandleQuery, TimeFrame},
    venue::{LONGBRIDGE_US, VenueId, VenueRoute},
};
use market_runtime::adapter::VenueAdapter;
use venue_longbridge::adapter::LongbridgeAdapter;

use crate::runner::{
    HEAVY_REST_TIMEOUT, LiveHarness, ProbeFailure, REST_TIMEOUT, VenueReport,
    WS_SPORADIC_CONNECT_TIMEOUT, check_candles, check_catalog_scope,
    check_order_book_lenient_empty, check_order_book_update, check_single_candle,
    check_single_trade, check_ticker, check_trades_allow_empty, pick_preferred_listing,
};

pub async fn run(harness: &LiveHarness, has_credentials: bool) -> VenueReport {
    if !has_credentials {
        return VenueReport::skipped(VenueId::Longbridge, "SKIPPED (credentials not configured)");
    }

    let mut report = VenueReport::new(VenueId::Longbridge);
    let adapter = LongbridgeAdapter::new();
    let us_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let cancel = harness.ctx.transport.lifecycle().token();
    let Some(catalog) = harness
        .run_step(
            &mut report,
            "load_catalog",
            HEAVY_REST_TIMEOUT,
            || adapter.load_catalog(&harness.ctx, &cancel),
            |loaded| {
                let us_count = check_catalog_scope(loaded, &us_route)?;
                Ok(format!(
                    "scopes={} us_trading={us_count}",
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
            &ProbeFailure::assertion("longbridge adapter missing market_feed"),
        );
        adapter.disconnect();
        return report;
    };

    let Some(primary) = pick_preferred_listing(
        &catalog,
        &us_route,
        &["AAPL/USD", "MSFT/USD", "NVDA/USD", "SPY/USD"],
        &["USD"],
    ) else {
        report.record_fail(
            "us.select_listing",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("no longbridge us equity listing found"),
        );
        adapter.disconnect();
        return report;
    };

    let mut batch_listings: Vec<ListingKey> = vec![primary.clone()];
    for sym in ["MSFT/USD", "NVDA/USD", "SPY/USD"] {
        if batch_listings.len() >= 3 {
            break;
        }
        if let Some(key) = pick_preferred_listing(&catalog, &us_route, &[sym], &[])
            && !batch_listings.contains(&key)
        {
            batch_listings.push(key);
        }
    }

    let ctx = &harness.ctx;

    let _ = harness
        .run_step(
            &mut report,
            &format!("us.rest.candles({})", primary.symbol),
            REST_TIMEOUT,
            || {
                feed.candles(
                    ctx,
                    CandleQuery {
                        listing: primary.clone(),
                        timeframe: TimeFrame::Day1,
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
            &mut report,
            &format!("us.rest.ticker({})", primary.symbol),
            REST_TIMEOUT,
            || feed.ticker(ctx, primary.clone()),
            check_ticker,
        )
        .await;

    let _ = harness
        .run_step(
            &mut report,
            "us.rest.batch_equity_snapshots",
            REST_TIMEOUT,
            || feed.batch_equity_snapshots(ctx, batch_listings.clone()),
            |snaps| {
                if snaps.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "batch_equity_snapshots returned empty vec",
                    ));
                }
                for snap in snaps {
                    if snap.last.is_sign_negative() {
                        return Err(ProbeFailure::assertion(format!(
                            "equity snapshot {} has negative last {}",
                            snap.listing.symbol, snap.last
                        )));
                    }
                    if let Some(pc) = snap.prev_close
                        && pc <= Decimal::ZERO
                    {
                        return Err(ProbeFailure::assertion(format!(
                            "equity snapshot {} has non-positive prev_close {}",
                            snap.listing.symbol, pc
                        )));
                    }
                }
                Ok(format!("snapshots={}", snaps.len()))
            },
        )
        .await;

    let _ = harness
        .run_step(
            &mut report,
            &format!("us.rest.order_book({})", primary.symbol),
            REST_TIMEOUT,
            || feed.order_book(ctx, primary.clone(), 10),
            check_order_book_lenient_empty,
        )
        .await;

    let _ = harness
        .run_step(
            &mut report,
            &format!("us.rest.trades({})", primary.symbol),
            REST_TIMEOUT,
            || feed.trades(ctx, primary.clone(), 20),
            |trades| check_trades_allow_empty(trades),
        )
        .await;

    let _ = harness
        .run_ws_sporadic(
            &mut report,
            &format!("us.ws.ticker({})", primary.symbol),
            WS_SPORADIC_CONNECT_TIMEOUT,
            || feed.subscribe_ticker(ctx, primary.clone()),
            check_ticker,
        )
        .await;

    let _ = harness
        .run_ws_sporadic(
            &mut report,
            &format!("us.ws.order_book({})", primary.symbol),
            WS_SPORADIC_CONNECT_TIMEOUT,
            || feed.subscribe_order_book(ctx, primary.clone(), 10),
            check_order_book_update,
        )
        .await;

    let _ = harness
        .run_ws_sporadic(
            &mut report,
            &format!("us.ws.trades({})", primary.symbol),
            WS_SPORADIC_CONNECT_TIMEOUT,
            || feed.subscribe_trades(ctx, primary.clone()),
            check_single_trade,
        )
        .await;

    let _ = harness
        .run_ws_sporadic(
            &mut report,
            &format!("us.ws.candles({})", primary.symbol),
            WS_SPORADIC_CONNECT_TIMEOUT,
            || feed.subscribe_candles(ctx, primary.clone(), TimeFrame::Minute1, Adjustment::None),
            check_single_candle,
        )
        .await;

    adapter.disconnect();
    report
}
