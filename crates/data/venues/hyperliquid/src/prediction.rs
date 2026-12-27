use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use ahash::{AHashMap, AHashSet};
use data_core::{decimal::Decimal, download::BoxFuture, stream::DataStream, time::UnixMillis};
use futures::future::try_join_all;
use market_model::{
    error::MarketError,
    market::OrderBookLevel,
    prediction::{
        PredictionCandle, PredictionCategory, PredictionEventCard, PredictionEventDetail,
        PredictionEventRef, PredictionEventsPage, PredictionEventsQuery, PredictionLeg,
        PredictionLegRef, PredictionMarket, PredictionMarketRef, PredictionMarketStatus,
        PredictionOptionSummary, PredictionOracleStatus, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionRange, PredictionSeries,
        PredictionTrade, aggregate_oracle_status, sort_prediction_event_cards,
    },
    venue::VenueId,
};
use market_runtime::{
    adapter::{PredictionAdapter, VenueContext},
    ws_pool::WsMessageFilter,
};
use parking_lot::Mutex;
use serde::de::IgnoredAny;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use transport::ws::WsMessage;

use crate::{
    adapter::HyperliquidAdapter,
    catalog::{
        build_template_map, convert_book_parts, convert_candle, derive_outcome_category,
        encode_outcome_leg_id, extract_end_time, now_millis, outcome_route_for_venue,
        outcome_side_labels, parse_kv_description, resolve_outcome_title,
    },
    client::{HyperliquidClient, noop_gap},
    config::{HYPERLIQUID_MAX_ORDER_BOOK_DEPTH, parse_route},
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        CandleSnapshotInner, CandleSnapshotReq, InfoCoinReq, InfoTypeReq, WireAssetCtx, WireCandle,
        WireL2Book, WireOutcome, WireOutcomeMeta, WireOutcomeQuestion, WireOutcomeTemplates,
        WireTrade, WsCoinSub, WsSimpleSub, decode_ws_all_mids_for_targets, decode_ws_channel,
        matches_ws_channel, ws_filter_channel_and_coin,
    },
};

pub(crate) const OUTCOME_BUNDLE_TTL: Duration = Duration::from_secs(15);
pub(crate) const OUTCOME_META_TTL: Duration = Duration::from_secs(300);
pub(crate) const OUTCOME_TEMPLATES_TTL: Duration = Duration::from_secs(1_800);
const HYPERLIQUID_EXTERNAL_URL: &str = "https://app.hyperliquid.xyz/trade";
const MAX_OUTCOME_TAGS: usize = 6;
const OUTCOME_TAG_KEYS: [&str; 4] = ["competition", "sport", "underlying", "class"];

pub(crate) struct OutcomePricing {
    probability: Option<Decimal>,
    change_24h: Option<Decimal>,
    volume_24h: Option<Decimal>,
    open_interest: Option<Decimal>,
}

pub(crate) struct OutcomeSnapshot {
    fetched_at: Instant,
    meta_from_cache: bool,
    meta: Arc<WireOutcomeMeta>,
    templates: Arc<AHashMap<SmolStr, SmolStr>>,
    outcome_by_id: AHashMap<u64, usize>,
    pricing: AHashMap<SmolStr, OutcomePricing>,
    cards: Vec<PredictionEventCard>,
    categories: Vec<PredictionCategory>,
}

struct MetaCacheEntry {
    fetched_at: Instant,
    meta: Arc<WireOutcomeMeta>,
}

struct TemplatesCacheEntry {
    fetched_at: Instant,
    templates: Arc<AHashMap<SmolStr, SmolStr>>,
}

type InFlightWatchRx = watch::Receiver<Option<Result<Arc<OutcomeSnapshot>, MarketError>>>;

struct InFlightRefresh {
    epoch: u64,
    flight_id: u64,
    force_meta: bool,
    rx: InFlightWatchRx,
}

struct OutcomeCacheState {
    epoch: u64,
    next_flight_id: u64,
    snapshot: Option<Arc<OutcomeSnapshot>>,
    meta: Option<MetaCacheEntry>,
    templates: Option<TemplatesCacheEntry>,
    inflight: Option<InFlightRefresh>,
}

pub(crate) struct OutcomeSnapshotCache {
    bundle_ttl: Duration,
    meta_ttl: Duration,
    templates_ttl: Duration,
    state: Mutex<OutcomeCacheState>,
}

struct InflightCleanupGuard {
    cache: Arc<OutcomeSnapshotCache>,
    flight_id: u64,
    armed: bool,
}

impl Drop for InflightCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.cache.state.lock();
            if guard
                .inflight
                .as_ref()
                .is_some_and(|flight| flight.flight_id == self.flight_id)
            {
                guard.inflight = None;
            }
        }
    }
}

impl OutcomeSnapshotCache {
    pub(crate) fn new(initial_epoch: u64) -> Self {
        Self::with_ttls(
            initial_epoch,
            OUTCOME_BUNDLE_TTL,
            OUTCOME_META_TTL,
            OUTCOME_TEMPLATES_TTL,
        )
    }

    pub(crate) fn with_ttls(
        initial_epoch: u64,
        bundle_ttl: Duration,
        meta_ttl: Duration,
        templates_ttl: Duration,
    ) -> Self {
        Self {
            bundle_ttl,
            meta_ttl,
            templates_ttl,
            state: Mutex::new(OutcomeCacheState {
                epoch: initial_epoch,
                next_flight_id: 0,
                snapshot: None,
                meta: None,
                templates: None,
                inflight: None,
            }),
        }
    }

    pub(crate) fn seed_metadata(
        &self,
        epoch: u64,
        meta: WireOutcomeMeta,
        templates: WireOutcomeTemplates,
    ) {
        let now = Instant::now();
        let tpl_map = Arc::new(build_template_map(&templates));
        let meta_arc = Arc::new(meta);
        let mut guard = self.state.lock();
        if guard.epoch != epoch {
            return;
        }
        guard.meta = Some(MetaCacheEntry {
            fetched_at: now,
            meta: meta_arc,
        });
        guard.templates = Some(TemplatesCacheEntry {
            fetched_at: now,
            templates: tpl_map,
        });
    }

    pub(crate) fn clear(&self, next_epoch: u64) {
        let mut guard = self.state.lock();
        guard.epoch = next_epoch;
        guard.snapshot = None;
        guard.meta = None;
        guard.templates = None;
        guard.inflight = None;
    }

    pub(crate) async fn get_or_refresh(
        self: &Arc<Self>,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        cancel: &CancellationToken,
        force_meta_refresh: bool,
    ) -> Result<Arc<OutcomeSnapshot>, MarketError> {
        if cancel.is_cancelled() {
            return Err(MarketError::Cancelled);
        }
        let rx = {
            let mut guard = self.state.lock();
            let now = Instant::now();
            if !force_meta_refresh {
                if let Some(snap) = guard.snapshot.as_ref()
                    && now.saturating_duration_since(snap.fetched_at) < self.bundle_ttl
                {
                    return Ok(Arc::clone(snap));
                }
                if let Some(inflight) = guard.inflight.as_ref()
                    && inflight.epoch == guard.epoch
                {
                    inflight.rx.clone()
                } else {
                    self.spawn_refresh_locked(&mut guard, client, ctx, now, false)
                }
            } else if let Some(inflight) = guard.inflight.as_ref()
                && inflight.epoch == guard.epoch
                && inflight.force_meta
            {
                inflight.rx.clone()
            } else {
                self.spawn_refresh_locked(&mut guard, client, ctx, now, true)
            }
        };
        wait_for_inflight(rx, cancel).await
    }

    fn spawn_refresh_locked(
        self: &Arc<Self>,
        guard: &mut OutcomeCacheState,
        client: &Arc<HyperliquidClient>,
        ctx: &VenueContext,
        now: Instant,
        force_meta_refresh: bool,
    ) -> InFlightWatchRx {
        let epoch = guard.epoch;
        let cached_meta = if force_meta_refresh {
            None
        } else {
            guard
                .meta
                .as_ref()
                .filter(|m| now.saturating_duration_since(m.fetched_at) < self.meta_ttl)
                .map(|m| Arc::clone(&m.meta))
        };
        let cached_templates = guard
            .templates
            .as_ref()
            .filter(|t| now.saturating_duration_since(t.fetched_at) < self.templates_ttl)
            .map(|t| Arc::clone(&t.templates));

        let flight_id = guard.next_flight_id.wrapping_add(1).max(1);
        guard.next_flight_id = flight_id;
        let (tx, rx) = watch::channel(None);
        guard.inflight = Some(InFlightRefresh {
            epoch,
            flight_id,
            force_meta: force_meta_refresh,
            rx: rx.clone(),
        });

        let cache_ref = Arc::clone(self);
        let client_ref = Arc::clone(client);
        let ctx_owned = ctx.clone();
        ctx.runtime.spawn(async move {
            let mut cleanup = InflightCleanupGuard {
                cache: Arc::clone(&cache_ref),
                flight_id,
                armed: true,
            };
            let task_cancel = ctx_owned.transport.lifecycle().token().child_token();
            let meta_from_cache = cached_meta.is_some();
            let fetched_templates_fresh = cached_templates.is_none();

            let res = fetch_outcome_snapshot_parts(
                client_ref.as_ref(),
                &ctx_owned,
                &task_cancel,
                cached_meta,
                cached_templates,
            )
            .await;

            match res {
                Ok((meta, templates, spot_ctxs)) => {
                    let fetched_at = Instant::now();
                    let snap = Arc::new(build_outcome_snapshot(
                        fetched_at,
                        meta_from_cache,
                        meta,
                        templates,
                        &spot_ctxs,
                    ));
                    {
                        let mut st = cache_ref.state.lock();
                        if st.epoch == epoch {
                            if !meta_from_cache {
                                st.meta = Some(MetaCacheEntry {
                                    fetched_at,
                                    meta: Arc::clone(&snap.meta),
                                });
                            }
                            if fetched_templates_fresh {
                                st.templates = Some(TemplatesCacheEntry {
                                    fetched_at,
                                    templates: Arc::clone(&snap.templates),
                                });
                            }
                            st.snapshot = Some(Arc::clone(&snap));
                        }
                        if st
                            .inflight
                            .as_ref()
                            .is_some_and(|flight| flight.flight_id == flight_id)
                        {
                            st.inflight = None;
                        }
                    }
                    cleanup.armed = false;
                    let _ = tx.send_replace(Some(Ok(snap)));
                }
                Err(err) => {
                    {
                        let mut st = cache_ref.state.lock();
                        if st
                            .inflight
                            .as_ref()
                            .is_some_and(|flight| flight.flight_id == flight_id)
                        {
                            st.inflight = None;
                        }
                    }
                    cleanup.armed = false;
                    let _ = tx.send_replace(Some(Err(err)));
                }
            }
        });

        rx
    }
}

async fn wait_for_inflight(
    mut rx: InFlightWatchRx,
    cancel: &CancellationToken,
) -> Result<Arc<OutcomeSnapshot>, MarketError> {
    if let Some(res) = rx.borrow().as_ref() {
        return res.clone();
    }
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MarketError::Cancelled),
            changed = rx.changed() => {
                if changed.is_err() {
                    return rx.borrow().clone().unwrap_or(Err(MarketError::Cancelled));
                }
                if let Some(res) = rx.borrow().as_ref() {
                    return res.clone();
                }
            }
        }
    }
}

async fn fetch_outcome_snapshot_parts(
    client: &HyperliquidClient,
    ctx: &VenueContext,
    cancel: &CancellationToken,
    cached_meta: Option<Arc<WireOutcomeMeta>>,
    cached_templates: Option<Arc<AHashMap<SmolStr, SmolStr>>>,
) -> Result<
    (
        Arc<WireOutcomeMeta>,
        Arc<AHashMap<SmolStr, SmolStr>>,
        Vec<WireAssetCtx>,
    ),
    MarketError,
> {
    let meta_fut = async {
        if let Some(meta) = cached_meta {
            Ok(meta)
        } else {
            let raw: WireOutcomeMeta = client
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeMeta",
                    },
                    WEIGHT_HEAVY,
                    cancel,
                )
                .await?;
            Ok(Arc::new(raw))
        }
    };
    let templates_fut = async {
        if let Some(tpls) = cached_templates {
            Ok(tpls)
        } else {
            let raw: WireOutcomeTemplates = client
                .post_info(
                    ctx,
                    &InfoTypeReq {
                        kind: "outcomeTemplates",
                    },
                    WEIGHT_HEAVY,
                    cancel,
                )
                .await?;
            Ok(Arc::new(build_template_map(&raw)))
        }
    };
    let ctxs_fut = async {
        let (_, spot_ctxs): (IgnoredAny, Vec<WireAssetCtx>) = client
            .post_info(
                ctx,
                &InfoTypeReq {
                    kind: "spotMetaAndAssetCtxs",
                },
                WEIGHT_HEAVY,
                cancel,
            )
            .await?;
        Ok::<_, MarketError>(spot_ctxs)
    };
    tokio::try_join!(meta_fut, templates_fut, ctxs_fut)
}

fn build_outcome_snapshot(
    fetched_at: Instant,
    meta_from_cache: bool,
    meta: Arc<WireOutcomeMeta>,
    templates: Arc<AHashMap<SmolStr, SmolStr>>,
    spot_ctxs: &[WireAssetCtx],
) -> OutcomeSnapshot {
    let pricing = build_outcome_pricing(spot_ctxs);
    let mut outcome_by_id: AHashMap<u64, usize> = AHashMap::with_capacity(meta.outcomes.len());
    for (idx, outcome) in meta.outcomes.iter().enumerate() {
        outcome_by_id.insert(outcome.outcome, idx);
    }

    let mut grouped_ids: AHashSet<u64> = AHashSet::new();
    let mut cards: Vec<PredictionEventCard> =
        Vec::with_capacity(meta.questions.len() + meta.outcomes.len());
    for q in &meta.questions {
        for &id in &q.named_outcomes {
            grouped_ids.insert(id);
        }
        if let Some(fb) = q.fallback_outcome {
            grouped_ids.insert(fb);
        }
        cards.push(build_question_card(
            q,
            &meta.outcomes,
            &outcome_by_id,
            &templates,
            &pricing,
        ));
    }
    for o in &meta.outcomes {
        if !grouped_ids.contains(&o.outcome) {
            cards.push(build_standalone_card(o, &templates, &pricing));
        }
    }

    let mut categories: Vec<PredictionCategory> = Vec::new();
    let mut seen_cats: AHashSet<SmolStr> = AHashSet::new();
    for card in &cards {
        if seen_cats.insert(card.category.key.clone()) {
            categories.push(card.category.clone());
        }
    }

    OutcomeSnapshot {
        fetched_at,
        meta_from_cache,
        meta,
        templates,
        outcome_by_id,
        pricing,
        cards,
        categories,
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}

fn resolve_event_detail_from_snapshot(
    event: &PredictionEventRef,
    snap: &OutcomeSnapshot,
) -> Result<Option<PredictionEventDetail>, MarketError> {
    if let Some(raw_qid) = event.event_id.as_str().strip_prefix("q:") {
        let qid = raw_qid
            .parse::<u64>()
            .map_err(|_| MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid question event id"),
            })?;
        return Ok(snap
            .meta
            .questions
            .iter()
            .find(|q| q.question == qid)
            .map(|q| {
                build_question_detail(
                    event.clone(),
                    q,
                    &snap.meta.outcomes,
                    &snap.outcome_by_id,
                    &snap.templates,
                    &snap.pricing,
                )
            }));
    }
    if let Some(raw_oid) = event.event_id.as_str().strip_prefix("o:") {
        let oid = raw_oid
            .parse::<u64>()
            .map_err(|_| MarketError::InvalidRequest {
                reason: SmolStr::new_static("invalid outcome event id"),
            })?;
        return Ok(snap
            .outcome_by_id
            .get(&oid)
            .and_then(|&idx| snap.meta.outcomes.get(idx))
            .map(|o| build_standalone_detail(event.clone(), o, &snap.templates, &snap.pricing)));
    }
    Err(MarketError::InvalidRequest {
        reason: SmolStr::new_static("unknown hyperliquid prediction event id format"),
    })
}

pub(crate) fn infer_outcome_tick_size(bids: &[OrderBookLevel], asks: &[OrderBookLevel]) -> Decimal {
    let mut max_scale = 4u32;
    for lvl in bids.iter().chain(asks.iter()) {
        let scale = lvl.price.normalize().scale();
        if scale > max_scale {
            max_scale = scale;
        }
    }
    Decimal::new(1, max_scale.min(6))
}

fn infer_market_tick_size(legs: &[PredictionLeg]) -> Decimal {
    let mut max_scale = 4u32;
    for leg in legs {
        if let Some(prob) = leg.probability {
            let scale = prob.normalize().scale();
            if scale > max_scale {
                max_scale = scale;
            }
        }
    }
    Decimal::new(1, max_scale.min(5))
}

fn convert_prediction_candles(raw: &[WireCandle], now: UnixMillis) -> Vec<PredictionCandle> {
    let mut candles = Vec::with_capacity(raw.len());
    for item in raw {
        let c = convert_candle(item, now);
        let open = c.open.clamp(Decimal::ZERO, Decimal::ONE);
        let close = c.close.clamp(Decimal::ZERO, Decimal::ONE);
        let body_hi = open.max(close);
        let body_lo = open.min(close);
        let high = c.high.clamp(Decimal::ZERO, Decimal::ONE).max(body_hi);
        let low = c.low.clamp(Decimal::ZERO, Decimal::ONE).min(body_lo);
        candles.push(PredictionCandle {
            timestamp: c.open_time,
            open,
            high,
            low,
            close,
            volume: c.volume.max(Decimal::ZERO),
            open_interest: None,
        });
    }
    candles.sort_unstable_by_key(|c| c.timestamp);
    candles.dedup_by_key(|c| c.timestamp);
    candles
}

impl PredictionAdapter for HyperliquidAdapter {
    fn prediction_events<'a>(
        &'a self,
        ctx: &'a VenueContext,
        query: PredictionEventsQuery,
    ) -> BoxFuture<'a, Result<PredictionEventsPage, MarketError>> {
        Box::pin(async move {
            if query.venue != VenueId::Hyperliquid {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("prediction query venue is not hyperliquid"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let snap = self
                .outcome_cache()
                .get_or_refresh(self.client_arc(), ctx, &cancel, false)
                .await?;

            let search_lower = query
                .search
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            let mut filtered: Vec<PredictionEventCard> = snap
                .cards
                .iter()
                .filter(|card| {
                    let cat_ok = query.category.as_ref().is_none_or(|c| {
                        card.category.key.eq_ignore_ascii_case(c.as_str())
                            || card.category.label.eq_ignore_ascii_case(c.as_str())
                    });
                    let search_ok = search_lower.as_deref().is_none_or(|needle| {
                        contains_ascii_case_insensitive(card.title.as_str(), needle)
                            || contains_ascii_case_insensitive(card.event.event_id.as_str(), needle)
                            || card.options.iter().any(|opt| {
                                contains_ascii_case_insensitive(opt.label.as_str(), needle)
                            })
                            || card
                                .tags
                                .iter()
                                .any(|tag| contains_ascii_case_insensitive(tag.as_str(), needle))
                    });
                    cat_ok && search_ok
                })
                .cloned()
                .collect();

            sort_prediction_event_cards(&mut filtered, query.sort, now_millis().as_i64());

            let offset = match query.cursor.as_deref() {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| MarketError::InvalidRequest {
                        reason: SmolStr::new_static("invalid prediction cursor"),
                    })?,
                None => 0,
            };
            let page_size = query.page_size.max(1);
            let end = offset.saturating_add(page_size).min(filtered.len());
            let page_events = if offset < filtered.len() {
                filtered[offset..end].to_vec()
            } else {
                Vec::new()
            };
            let next_cursor = (end < filtered.len()).then(|| format_smolstr!("{end}"));

            Ok(PredictionEventsPage {
                events: page_events,
                categories: snap.categories.clone(),
                next_cursor,
            })
        })
    }

    fn prediction_event<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
    ) -> BoxFuture<'a, Result<PredictionEventDetail, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let cancel = ctx.transport.lifecycle().token();
            let snap = self
                .outcome_cache()
                .get_or_refresh(self.client_arc(), ctx, &cancel, false)
                .await?;
            if let Some(detail) = resolve_event_detail_from_snapshot(&event, &snap)? {
                return Ok(detail);
            }
            if snap.meta_from_cache {
                let fresh = self
                    .outcome_cache()
                    .get_or_refresh(self.client_arc(), ctx, &cancel, true)
                    .await?;
                if let Some(detail) = resolve_event_detail_from_snapshot(&event, &fresh)? {
                    return Ok(detail);
                }
            }
            let reason = if event.event_id.as_str().starts_with("q:") {
                SmolStr::new_static("prediction question not found")
            } else {
                SmolStr::new_static("prediction outcome not found")
            };
            Err(MarketError::InvalidRequest { reason })
        })
    }

    fn prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
        range: PredictionRange,
    ) -> BoxFuture<'a, Result<Vec<PredictionSeries>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let (interval, lookback_ms) = prediction_range_params(range);
            let now = now_millis();
            let end_ms = now.as_i64();
            let start_ms = end_ms.saturating_sub(lookback_ms).max(0);
            let cancel = ctx.transport.lifecycle().token();

            let mut coin_legs = Vec::with_capacity(legs.len());
            for leg in legs {
                let coin = leg_to_outcome_coin(&leg)?;
                coin_legs.push((coin, leg));
            }

            let cancel_ref = &cancel;
            let futs = coin_legs.into_iter().map(|(coin, leg)| async move {
                let req = CandleSnapshotReq {
                    kind: "candleSnapshot",
                    req: CandleSnapshotInner {
                        coin: coin.as_str(),
                        interval,
                        start_time: start_ms,
                        end_time: end_ms,
                    },
                };
                let raw: Vec<WireCandle> = self
                    .client()
                    .post_info(ctx, &req, WEIGHT_HEAVY, cancel_ref)
                    .await?;
                let candles = convert_prediction_candles(&raw, now);
                let points = candles
                    .iter()
                    .map(|c| PredictionPricePoint {
                        timestamp: c.timestamp,
                        probability: c.close,
                    })
                    .collect();
                Ok::<_, MarketError>(PredictionSeries {
                    leg,
                    points,
                    candles,
                })
            });
            try_join_all(futs).await
        })
    }

    fn subscribe_prediction_series<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        legs: Vec<PredictionLegRef>,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionSeries>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            if legs.is_empty() {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("prediction series subscription requires legs"),
                });
            }
            let mut coin_legs: Vec<(SmolStr, PredictionLegRef)> = Vec::with_capacity(legs.len());
            for leg in legs {
                let coin = leg_to_outcome_coin(&leg)?;
                coin_legs.push((coin, leg));
            }
            let sub = WsSimpleSub { kind: "allMids" };
            let filter: WsMessageFilter = Arc::new(|msg: &WsMessage| match msg {
                WsMessage::Text(text) => matches_ws_channel(text.as_str(), &["allMids"]),
                _ => false,
            });
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    coin_legs,
                    noop_gap,
                    |text, targets, producer| {
                        let ts = now_millis();
                        let Some(batch) = decode_ws_all_mids_for_targets(text, targets, ts) else {
                            return;
                        };
                        if !batch.is_empty() {
                            let _ = producer.try_push(batch);
                        }
                    },
                )
                .await
        })
    }

    fn prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<PredictionOrderBook, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
            let cancel = ctx.transport.lifecycle().token();
            let raw: WireL2Book = self
                .client()
                .post_info(
                    ctx,
                    &InfoCoinReq {
                        kind: "l2Book",
                        coin: coin.as_str(),
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let limit = HYPERLIQUID_MAX_ORDER_BOOK_DEPTH as usize;
            let (timestamp, bids, asks) = convert_book_parts(&raw, limit);
            let tick_size = infer_outcome_tick_size(&bids, &asks);
            Ok(PredictionOrderBook {
                leg,
                tick_size,
                bids,
                asks,
                last_trade_price: None,
                timestamp,
            })
        })
    }

    fn subscribe_prediction_order_book<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionOrderBookUpdate>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
            let sub = WsCoinSub {
                kind: "l2Book",
                coin: coin.as_str(),
            };
            let filter_coin = coin.clone();
            let filter: WsMessageFilter = Arc::new(move |msg: &WsMessage| match msg {
                WsMessage::Text(text) => ws_filter_channel_and_coin(
                    text.as_str(),
                    &["l2Book"],
                    "coin",
                    filter_coin.as_str(),
                ),
                _ => false,
            });
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    coin.clone(),
                    noop_gap,
                    |text, target_coin, producer| {
                        let Some(data) = decode_ws_channel::<WireL2Book>(text, &["l2Book"]) else {
                            return;
                        };
                        if data.coin != *target_coin {
                            return;
                        }
                        let limit = HYPERLIQUID_MAX_ORDER_BOOK_DEPTH as usize;
                        let (timestamp, bids, asks) = convert_book_parts(&data, limit);
                        let _ = producer.try_push(vec![PredictionOrderBookUpdate::Replace {
                            bids,
                            asks,
                            timestamp,
                        }]);
                    },
                )
                .await
        })
    }

    fn prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<PredictionTrade>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let _ = parse_route(&leg.market.event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
            if limit == 0 {
                return Ok(Vec::new());
            }
            let cancel = ctx.transport.lifecycle().token();
            let raw: Vec<WireTrade> = self
                .client()
                .post_info(
                    ctx,
                    &InfoCoinReq {
                        kind: "recentTrades",
                        coin: coin.as_str(),
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(raw
                .iter()
                .take(limit)
                .map(|trade| convert_prediction_trade(trade, leg.clone()))
                .collect())
        })
    }

    fn subscribe_prediction_trades<'a>(
        &'a self,
        ctx: &'a VenueContext,
        event: PredictionEventRef,
        _legs: Vec<PredictionLegRef>,
        leg: PredictionLegRef,
    ) -> BoxFuture<'a, Result<DataStream<Vec<PredictionTrade>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&event.route)?;
            let _ = parse_route(&leg.market.event.route)?;
            let coin = leg_to_outcome_coin(&leg)?;
            let sub = WsCoinSub {
                kind: "trades",
                coin: coin.as_str(),
            };
            let filter_coin = coin.clone();
            let filter: WsMessageFilter = Arc::new(move |msg: &WsMessage| match msg {
                WsMessage::Text(text) => ws_filter_channel_and_coin(
                    text.as_str(),
                    &["trades"],
                    "coin",
                    filter_coin.as_str(),
                ),
                _ => false,
            });
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (coin.clone(), leg),
                    noop_gap,
                    |text, (target_coin, leg), producer| {
                        let Some(data) = decode_ws_channel::<Vec<WireTrade>>(text, &["trades"])
                        else {
                            return;
                        };
                        let trades: Vec<PredictionTrade> = data
                            .iter()
                            .filter(|item| item.coin == *target_coin)
                            .map(|item| convert_prediction_trade(item, leg.clone()))
                            .collect();
                        if !trades.is_empty() {
                            let _ = producer.try_push(trades);
                        }
                    },
                )
                .await
        })
    }
}

fn convert_prediction_trade(raw: &WireTrade, leg: PredictionLegRef) -> PredictionTrade {
    let price = raw.px.0;
    let size = raw.sz.0;
    PredictionTrade {
        trade_id: format_smolstr!("{}", raw.tid),
        leg,
        price,
        size,
        notional: price.checked_mul(size).unwrap_or(Decimal::ZERO),
        side: raw.side.into_trade_side(),
        timestamp: raw.time,
    }
}

fn non_empty_smolstr(raw: &str) -> Option<SmolStr> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| SmolStr::new(trimmed))
}

fn leg_to_outcome_coin(leg: &PredictionLegRef) -> Result<SmolStr, MarketError> {
    let enc = leg
        .leg_id
        .as_str()
        .parse::<u64>()
        .map_err(|_| MarketError::InvalidRequest {
            reason: SmolStr::new_static("invalid hyperliquid outcome leg id"),
        })?;
    Ok(format_smolstr!("#{enc}"))
}

fn prediction_range_params(range: PredictionRange) -> (&'static str, i64) {
    match range {
        PredictionRange::Hour1 => ("1m", 3_600_000),
        PredictionRange::Hour6 => ("5m", 6 * 3_600_000),
        PredictionRange::Day1 => ("15m", 24 * 3_600_000),
        PredictionRange::Week1 => ("1h", 7 * 86_400_000),
        PredictionRange::Month1 => ("4h", 30 * 86_400_000),
        PredictionRange::All => ("1d", 365 * 86_400_000),
    }
}

fn build_outcome_pricing(ctxs: &[WireAssetCtx]) -> AHashMap<SmolStr, OutcomePricing> {
    let mut map = AHashMap::new();
    for ctx in ctxs {
        let Some(coin) = ctx.coin.as_ref().filter(|c| c.starts_with('#')) else {
            continue;
        };
        let raw_prob = ctx.mid_px.map(|m| m.0).unwrap_or(ctx.mark_px.0);
        let probability =
            (raw_prob >= Decimal::ZERO && raw_prob <= Decimal::ONE).then_some(raw_prob);
        let prev = ctx.prev_day_px.0;
        let change_24h = probability
            .and_then(|p| (prev > Decimal::ZERO && prev <= Decimal::ONE).then_some(p - prev));
        let volume_24h = ctx
            .day_ntl_vlm
            .map(|v| v.0)
            .filter(|v| !v.is_sign_negative());
        let open_interest = ctx
            .circulating_supply
            .map(|v| v.0)
            .filter(|v| !v.is_sign_negative());
        map.insert(
            coin.clone(),
            OutcomePricing {
                probability,
                change_24h,
                volume_24h,
                open_interest,
            },
        );
    }
    map
}

fn extract_outcome_tags(
    kv: &AHashMap<&str, &str>,
    venue: Option<&str>,
    category: &PredictionCategory,
) -> Vec<SmolStr> {
    let mut tags = Vec::with_capacity(MAX_OUTCOME_TAGS);
    for key in OUTCOME_TAG_KEYS {
        if tags.len() >= MAX_OUTCOME_TAGS {
            break;
        }
        if let Some(val) = kv.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
            && !val.eq_ignore_ascii_case(category.label.as_str())
            && !tags.iter().any(|t: &SmolStr| t.eq_ignore_ascii_case(val))
        {
            tags.push(SmolStr::new(val));
        }
    }
    if tags.len() < MAX_OUTCOME_TAGS
        && let Some(v) = venue.map(str::trim).filter(|s| !s.is_empty())
        && !v.eq_ignore_ascii_case(category.label.as_str())
        && !tags.iter().any(|t: &SmolStr| t.eq_ignore_ascii_case(v))
    {
        tags.push(SmolStr::new(v));
    }
    tags
}

fn merge_max_opt(prev: Option<Decimal>, next: Option<Decimal>) -> Option<Decimal> {
    match (prev, next) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (None, Some(b)) => Some(b),
        (prev, None) => prev,
    }
}

fn question_member_ids(question: &WireOutcomeQuestion) -> Vec<u64> {
    let mut member_ids: Vec<u64> = question.named_outcomes.clone();
    if let Some(fb) = question.fallback_outcome
        && !member_ids.contains(&fb)
    {
        member_ids.push(fb);
    }
    member_ids
}

fn build_standalone_card(
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventCard {
    let kv = parse_kv_description(outcome.description.as_str());
    let title = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let route = outcome_route_for_venue(outcome.venue.as_deref());
    let category = derive_outcome_category(&kv, outcome.venue.as_deref());
    let tags = extract_outcome_tags(&kv, outcome.venue.as_deref(), &category);
    let labels = outcome_side_labels(outcome, &kv);
    let mut options = Vec::with_capacity(labels.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    let mut open_interest: Option<Decimal> = None;
    let mut primary_change: Option<Decimal> = None;
    for (idx, label) in labels.into_iter().enumerate() {
        let entry = encode_outcome_leg_id(outcome.outcome, idx).and_then(|enc| {
            let coin = format_smolstr!("#{enc}");
            pricing.get(&coin)
        });
        if let Some(v) = entry.and_then(|p| p.volume_24h) {
            total_volume = total_volume.saturating_add(v);
            has_volume = true;
        }
        open_interest = merge_max_opt(open_interest, entry.and_then(|p| p.open_interest));
        let delta = entry.and_then(|p| p.change_24h);
        if idx == 0 {
            primary_change = delta;
        }
        options.push(PredictionOptionSummary {
            label,
            probability: entry.and_then(|p| p.probability),
            change_24h: delta,
        });
    }

    let volume = has_volume.then_some(total_volume);
    PredictionEventCard {
        event: PredictionEventRef {
            route,
            event_id: format_smolstr!("o:{}", outcome.outcome),
        },
        title,
        category,
        tags,
        oracle_status: PredictionOracleStatus::Active,
        options,
        volume,
        volume_24h: volume,
        change_24h: primary_change,
        best_bid: None,
        best_ask: None,
        spread: None,
        liquidity: None,
        open_interest,
        end_time: extract_end_time(&kv),
    }
}

fn build_question_card(
    question: &WireOutcomeQuestion,
    outcomes: &[WireOutcome],
    outcome_by_id: &AHashMap<u64, usize>,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventCard {
    let kv = parse_kv_description(question.description.as_str());
    let title = resolve_outcome_title(question.name.as_str(), &kv, templates);
    let first_outcome = question
        .named_outcomes
        .first()
        .or(question.fallback_outcome.as_ref())
        .and_then(|id| outcome_by_id.get(id).and_then(|&idx| outcomes.get(idx)));
    let venue = first_outcome.and_then(|o| o.venue.as_deref());
    let route = outcome_route_for_venue(venue);
    let category = derive_outcome_category(&kv, venue);
    let tags = extract_outcome_tags(&kv, venue, &category);
    let settled: AHashSet<u64> = question.settled_named_outcomes.iter().copied().collect();

    let member_ids = question_member_ids(question);
    let mut options = Vec::with_capacity(member_ids.len());
    let mut oracle_statuses = Vec::with_capacity(member_ids.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    let mut total_oi = Decimal::ZERO;
    let mut has_oi = false;
    for id in member_ids {
        oracle_statuses.push(if settled.contains(&id) {
            PredictionOracleStatus::Resolved
        } else {
            PredictionOracleStatus::Active
        });
        let (label, side_count) = match outcome_by_id.get(&id).and_then(|&idx| outcomes.get(idx)) {
            Some(o) => {
                let o_kv = parse_kv_description(o.description.as_str());
                let count = if o.side_specs.is_empty() {
                    2
                } else {
                    o.side_specs.len()
                };
                (
                    resolve_outcome_title(o.name.as_str(), &o_kv, templates),
                    count,
                )
            }
            None => (format_smolstr!("Outcome {id}"), 2),
        };
        let mut yes_probability = None;
        let mut yes_change = None;
        let mut member_oi: Option<Decimal> = None;
        for side_idx in 0..side_count {
            let entry = encode_outcome_leg_id(id, side_idx).and_then(|enc| {
                let coin = format_smolstr!("#{enc}");
                pricing.get(&coin)
            });
            if side_idx == 0 {
                yes_probability = entry.and_then(|p| p.probability);
                yes_change = entry.and_then(|p| p.change_24h);
            }
            if let Some(v) = entry.and_then(|p| p.volume_24h) {
                total_volume = total_volume.saturating_add(v);
                has_volume = true;
            }
            member_oi = merge_max_opt(member_oi, entry.and_then(|p| p.open_interest));
        }
        if let Some(oi) = member_oi {
            total_oi = total_oi.saturating_add(oi);
            has_oi = true;
        }
        options.push(PredictionOptionSummary {
            label,
            probability: yes_probability,
            change_24h: yes_change,
        });
    }

    let headline_change = options
        .iter()
        .max_by_key(|opt| opt.probability)
        .and_then(|opt| opt.change_24h);
    let volume = has_volume.then_some(total_volume);

    PredictionEventCard {
        event: PredictionEventRef {
            route,
            event_id: format_smolstr!("q:{}", question.question),
        },
        title,
        category,
        tags,
        oracle_status: aggregate_oracle_status(oracle_statuses),
        options,
        volume,
        volume_24h: volume,
        change_24h: headline_change,
        best_bid: None,
        best_ask: None,
        spread: None,
        liquidity: None,
        open_interest: has_oi.then_some(total_oi),
        end_time: extract_end_time(&kv),
    }
}

fn build_outcome_market(
    event: &PredictionEventRef,
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
    fallback_end_time: Option<UnixMillis>,
    open: bool,
    headline: bool,
) -> PredictionMarket {
    let kv = parse_kv_description(outcome.description.as_str());
    let label = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let market_ref = PredictionMarketRef {
        event: event.clone(),
        market_id: format_smolstr!("{}", outcome.outcome),
    };
    let side_labels = outcome_side_labels(outcome, &kv);
    let mut legs = Vec::with_capacity(side_labels.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    let mut open_interest: Option<Decimal> = None;
    let mut change_24h: Option<Decimal> = None;
    for (idx, side_label) in side_labels.into_iter().enumerate() {
        let Some(enc) = encode_outcome_leg_id(outcome.outcome, idx) else {
            continue;
        };
        let leg_id = format_smolstr!("{enc}");
        let coin = format_smolstr!("#{enc}");
        let entry = pricing.get(&coin);
        if let Some(v) = entry.and_then(|p| p.volume_24h) {
            total_volume = total_volume.saturating_add(v);
            has_volume = true;
        }
        open_interest = merge_max_opt(open_interest, entry.and_then(|p| p.open_interest));
        if idx == 0 {
            change_24h = entry.and_then(|p| p.change_24h);
        }
        legs.push(PredictionLeg {
            leg: PredictionLegRef {
                market: market_ref.clone(),
                leg_id,
            },
            label: side_label,
            probability: entry.and_then(|p| p.probability),
        });
    }
    let default_leg = legs.first().map(|l| l.leg.clone());
    let (status, oracle_status) = if open {
        (PredictionMarketStatus::Open, PredictionOracleStatus::Active)
    } else {
        (
            PredictionMarketStatus::Resolved,
            PredictionOracleStatus::Resolved,
        )
    };
    let resolved_outcome = if open {
        None
    } else {
        legs.iter()
            .find(|l| l.probability == Some(Decimal::ONE))
            .map(|l| l.label.clone())
    };
    let volume = has_volume.then_some(total_volume);
    let tick_size = Some(infer_market_tick_size(&legs));
    let description = non_empty_smolstr(outcome.description.as_str());
    let end_time = extract_end_time(&kv).or(fallback_end_time);
    PredictionMarket {
        market: market_ref,
        label,
        group_key: SmolStr::new_static("outcomes"),
        group_label: SmolStr::new_static("Outcomes"),
        status,
        oracle_status,
        resolved_outcome,
        headline,
        volume,
        volume_24h: volume,
        liquidity: None,
        open_interest,
        change_24h,
        best_bid: None,
        best_ask: None,
        tick_size,
        close_time: None,
        end_time,
        description,
        condition_id: None,
        legs,
        default_leg,
    }
}

fn build_standalone_detail(
    event: PredictionEventRef,
    outcome: &WireOutcome,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventDetail {
    let kv = parse_kv_description(outcome.description.as_str());
    let title = resolve_outcome_title(outcome.name.as_str(), &kv, templates);
    let category = derive_outcome_category(&kv, outcome.venue.as_deref());
    let tags = extract_outcome_tags(&kv, outcome.venue.as_deref(), &category);
    let market = build_outcome_market(&event, outcome, templates, pricing, None, true, true);
    PredictionEventDetail {
        event,
        title,
        description: market.description.clone(),
        resolution_source: None,
        external_url: Some(SmolStr::new_static(HYPERLIQUID_EXTERNAL_URL)),
        oracle_status: market.oracle_status,
        tags,
        mutually_exclusive: None,
        volume: market.volume,
        volume_24h: market.volume_24h,
        liquidity: market.liquidity,
        open_interest: market.open_interest,
        close_time: None,
        end_time: market.end_time,
        markets: vec![market],
    }
}

fn build_question_detail(
    event: PredictionEventRef,
    question: &WireOutcomeQuestion,
    outcomes: &[WireOutcome],
    outcome_by_id: &AHashMap<u64, usize>,
    templates: &AHashMap<SmolStr, SmolStr>,
    pricing: &AHashMap<SmolStr, OutcomePricing>,
) -> PredictionEventDetail {
    let kv = parse_kv_description(question.description.as_str());
    let title = resolve_outcome_title(question.name.as_str(), &kv, templates);
    let first_outcome = question
        .named_outcomes
        .first()
        .or(question.fallback_outcome.as_ref())
        .and_then(|id| outcome_by_id.get(id).and_then(|&idx| outcomes.get(idx)));
    let venue = first_outcome.and_then(|o| o.venue.as_deref());
    let category = derive_outcome_category(&kv, venue);
    let tags = extract_outcome_tags(&kv, venue, &category);
    let question_end_time = extract_end_time(&kv);
    let settled: AHashSet<u64> = question.settled_named_outcomes.iter().copied().collect();
    let member_ids = question_member_ids(question);
    let mut markets = Vec::with_capacity(member_ids.len());
    let mut total_volume = Decimal::ZERO;
    let mut has_volume = false;
    let mut total_oi = Decimal::ZERO;
    let mut has_oi = false;
    for (idx, id) in member_ids.into_iter().enumerate() {
        if let Some(o) = outcome_by_id
            .get(&id)
            .and_then(|&o_idx| outcomes.get(o_idx))
        {
            let is_open = !settled.contains(&id);
            let market = build_outcome_market(
                &event,
                o,
                templates,
                pricing,
                question_end_time,
                is_open,
                idx == 0,
            );
            if let Some(v) = market.volume {
                total_volume = total_volume.saturating_add(v);
                has_volume = true;
            }
            if let Some(oi) = market.open_interest {
                total_oi = total_oi.saturating_add(oi);
                has_oi = true;
            }
            markets.push(market);
        }
    }
    let oracle_status = aggregate_oracle_status(markets.iter().map(|m| m.oracle_status));
    let volume = has_volume.then_some(total_volume);
    let end_time = question_end_time.or_else(|| markets.iter().find_map(|m| m.end_time));
    PredictionEventDetail {
        event,
        title,
        description: non_empty_smolstr(question.description.as_str()),
        resolution_source: None,
        external_url: Some(SmolStr::new_static(HYPERLIQUID_EXTERNAL_URL)),
        oracle_status,
        tags,
        mutually_exclusive: None,
        volume,
        volume_24h: volume,
        liquidity: None,
        open_interest: has_oi.then_some(total_oi),
        close_time: None,
        end_time,
        markets,
    }
}
