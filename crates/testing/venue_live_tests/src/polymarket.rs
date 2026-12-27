use data_core::decimal::Decimal;
use market_model::{
    prediction::{
        PredictionEventDetail, PredictionEventRef, PredictionEventsQuery, PredictionEventsSort,
        PredictionLegRef, PredictionMarket, PredictionRange,
    },
    venue::{CapabilityId, POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use market_runtime::adapter::{PredictionAdapter, VenueAdapter};
use venue_polymarket::adapter::PolymarketAdapter;

use crate::runner::{
    LiveHarness, ProbeFailure, REST_TIMEOUT, VenueReport, WS_ACTIVE_TIMEOUT,
    WS_SPORADIC_CONNECT_TIMEOUT, check_prediction_event_card, check_prediction_event_detail,
    check_prediction_order_book, check_prediction_order_book_updates, check_prediction_series,
    check_prediction_series_ws, check_prediction_trades,
};

pub async fn run(harness: &LiveHarness) -> VenueReport {
    let mut report = VenueReport::new(VenueId::Polymarket);
    let adapter = PolymarketAdapter::new();
    let predict_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);

    let cancel = harness.ctx.transport.lifecycle().token();
    let catalog_ok = harness
        .run_step(
            &mut report,
            "load_catalog",
            REST_TIMEOUT,
            || adapter.load_catalog(&harness.ctx, &cancel),
            |loaded| {
                let Some(scope) = loaded.scopes.iter().find(|s| s.route == predict_route) else {
                    return Err(ProbeFailure::assertion(
                        "polymarket catalog missing predict scope",
                    ));
                };
                if !scope.capabilities.contains(CapabilityId::PredictionEvents)
                    || !scope
                        .capabilities
                        .contains(CapabilityId::PredictionOrderBook)
                    || !scope.capabilities.contains(CapabilityId::PredictionTrades)
                {
                    return Err(ProbeFailure::assertion(
                        "polymarket predict scope missing required capabilities",
                    ));
                }
                Ok(format!("scopes={}", loaded.scopes.len()))
            },
        )
        .await
        .is_some();

    if !catalog_ok {
        adapter.disconnect();
        return report;
    }

    let Some(pred) = adapter.prediction_feed() else {
        report.record_fail(
            "prediction_feed",
            std::time::Duration::ZERO,
            &ProbeFailure::assertion("polymarket adapter missing prediction_feed"),
        );
        adapter.disconnect();
        return report;
    };

    let query = PredictionEventsQuery {
        venue: VenueId::Polymarket,
        category: None,
        search: None,
        sort: PredictionEventsSort::Volume24h,
        cursor: None,
        page_size: 12,
    };

    let Some(page) = harness
        .run_step(
            &mut report,
            "prediction.rest.events",
            REST_TIMEOUT,
            || pred.prediction_events(&harness.ctx, query.clone()),
            |p| {
                if p.events.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "polymarket prediction_events returned empty list",
                    ));
                }
                if p.categories.is_empty() {
                    return Err(ProbeFailure::assertion(
                        "polymarket prediction_events returned zero categories",
                    ));
                }
                let mut has_v24_or_oi = false;
                for card in &p.events {
                    check_prediction_event_card(card)?;
                    if card.volume_24h.is_some() || card.open_interest.is_some() {
                        has_v24_or_oi = true;
                    }
                }
                if !has_v24_or_oi {
                    return Err(ProbeFailure::assertion(
                        "polymarket top events missing volume_24h and open_interest",
                    ));
                }
                Ok(format!(
                    "events={} categories={}",
                    p.events.len(),
                    p.categories.len()
                ))
            },
        )
        .await
    else {
        adapter.disconnect();
        return report;
    };

    let Some((event_ref, legs, active_leg)) =
        select_active_polymarket_target(harness, pred, &mut report, &page.events).await
    else {
        adapter.disconnect();
        return report;
    };

    let _ = harness
        .run_step(
            &mut report,
            &format!("prediction.rest.series({})", event_ref.event_id),
            REST_TIMEOUT,
            || {
                pred.prediction_series(
                    &harness.ctx,
                    event_ref.clone(),
                    legs.clone(),
                    PredictionRange::Day1,
                )
            },
            |series| check_prediction_series(series, legs.len(), false),
        )
        .await;

    let _ = harness
        .run_step(
            &mut report,
            &format!("prediction.rest.order_book({})", event_ref.event_id),
            REST_TIMEOUT,
            || {
                pred.prediction_order_book(
                    &harness.ctx,
                    event_ref.clone(),
                    legs.clone(),
                    active_leg.clone(),
                )
            },
            |book| check_prediction_order_book(book, true),
        )
        .await;

    let _ = harness
        .run_step(
            &mut report,
            &format!("prediction.rest.trades({})", event_ref.event_id),
            REST_TIMEOUT,
            || {
                pred.prediction_trades(
                    &harness.ctx,
                    event_ref.clone(),
                    legs.clone(),
                    active_leg.clone(),
                    20,
                )
            },
            |trades| check_prediction_trades(trades),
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
        .run_ws_sporadic(
            &mut report,
            "prediction.ws.trades",
            WS_SPORADIC_CONNECT_TIMEOUT,
            || {
                pred.subscribe_prediction_trades(
                    &harness.ctx,
                    event_ref.clone(),
                    legs.clone(),
                    active_leg.clone(),
                )
            },
            |trades| check_prediction_trades(trades),
        )
        .await;

    adapter.disconnect();
    report
}

async fn select_active_polymarket_target(
    harness: &LiveHarness,
    pred: &dyn PredictionAdapter,
    report: &mut VenueReport,
    cards: &[market_model::prediction::PredictionEventCard],
) -> Option<(PredictionEventRef, Vec<PredictionLegRef>, PredictionLegRef)> {
    let mut ranked: Vec<_> = cards.iter().collect();
    ranked.sort_by(|a, b| {
        b.liquidity
            .unwrap_or(Decimal::ZERO)
            .cmp(&a.liquidity.unwrap_or(Decimal::ZERO))
            .then_with(|| {
                b.volume
                    .unwrap_or(Decimal::ZERO)
                    .cmp(&a.volume.unwrap_or(Decimal::ZERO))
            })
    });

    for card in ranked.into_iter().take(5) {
        let event_ref = card.event.clone();
        let detail = harness
            .run_step(
                report,
                &format!("prediction.rest.event({})", event_ref.event_id),
                REST_TIMEOUT,
                || pred.prediction_event(&harness.ctx, event_ref.clone()),
                validate_event_detail,
            )
            .await?;

        if let Some((legs, active_leg)) = pick_open_market_legs(&detail) {
            return Some((detail.event, legs, active_leg));
        }
    }

    report.record_fail(
        "prediction.select_active_market",
        std::time::Duration::ZERO,
        &ProbeFailure::assertion("no open polymarket market with active leg found in top events"),
    );
    None
}

fn validate_event_detail(detail: &PredictionEventDetail) -> Result<String, ProbeFailure> {
    check_prediction_event_detail(detail, "https://polymarket.com/event/")
}

fn pick_open_market_legs(
    detail: &PredictionEventDetail,
) -> Option<(Vec<PredictionLegRef>, PredictionLegRef)> {
    let low_prob = Decimal::new(5, 2);
    let high_prob = Decimal::new(95, 2);

    let mut open_markets: Vec<&PredictionMarket> = detail
        .markets
        .iter()
        .filter(|m| m.is_open() && !m.legs.is_empty())
        .collect();
    open_markets.sort_by(|a, b| {
        let a_balanced = a.legs.iter().any(|l| {
            l.probability
                .is_some_and(|p| p >= low_prob && p <= high_prob)
        });
        let b_balanced = b.legs.iter().any(|l| {
            l.probability
                .is_some_and(|p| p >= low_prob && p <= high_prob)
        });
        b_balanced.cmp(&a_balanced).then_with(|| {
            b.liquidity
                .unwrap_or(Decimal::ZERO)
                .cmp(&a.liquidity.unwrap_or(Decimal::ZERO))
                .then_with(|| {
                    b.volume_24h
                        .or(b.volume)
                        .unwrap_or(Decimal::ZERO)
                        .cmp(&a.volume_24h.or(a.volume).unwrap_or(Decimal::ZERO))
                })
        })
    });

    let market = open_markets.into_iter().next()?;
    let active_leg = market
        .default_leg
        .clone()
        .or_else(|| market.legs.first().map(|l| l.leg.clone()))?;
    let legs: Vec<PredictionLegRef> = market.legs.iter().map(|l| l.leg.clone()).collect();
    Some((legs, active_leg))
}
