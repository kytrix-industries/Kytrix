use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use arc_swap::ArcSwap;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    download::BoxFuture,
    stream::{DataStream, PushOutcome, StreamProducer},
    time::UnixMillis,
};
use futures::future::try_join_all;
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidDexClearinghouseState, HyperliquidFillDirection,
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerEvent,
        HyperliquidLeverage, HyperliquidMarginMode, HyperliquidMarginSummary, HyperliquidOpenOrder,
        HyperliquidOrderKind, HyperliquidPerpetualPosition, HyperliquidPerpetualState,
        HyperliquidPortfolio, HyperliquidPortfolioPeriod, HyperliquidPortfolioPoint,
        HyperliquidPortfolioSeries, HyperliquidSpotBalance, HyperliquidSpotPair,
        HyperliquidSpotState, HyperliquidTransferDirection, HyperliquidTwapSliceFill,
        HyperliquidUserFill, HyperliquidVaultEquity, HyperliquidWalletUpdate,
    },
    instrument::ListingKey,
    market::{PositionSide, TradeSide},
    venue::{HYPERLIQUID_CORE_PERP, VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{HyperliquidWalletAdapter, VenueContext},
    ws_pool::WsMessageFilter,
};
use smol_str::{SmolStr, format_smolstr};
use transport::ws::WsMessage;

use crate::{
    adapter::HyperliquidAdapter,
    catalog::CatalogIndex,
    client::noop_gap,
    config::{
        HYPERLIQUID_MAX_FAST_CTX_BYTES, HYPERLIQUID_MAX_FAST_CTX_COINS,
        HYPERLIQUID_MAX_FILLS_WINDOW_MS, HYPERLIQUID_MAX_PAGINATED_BATCH,
        HYPERLIQUID_MAX_PAGINATION_PAGES, HYPERLIQUID_PERP_DEX_PREFIX, ScopeKind, parse_route,
    },
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        FastAssetCtxDecoder, InfoTypeReq, InfoUserFillsByTimeReq, InfoUserFillsReq,
        InfoUserFundingReq, InfoUserLedgerReq, InfoUserReq, PatchField, WireClearinghouseState,
        WireDecimal, WireFundingLedgerEntry, WireHistoricalOrder, WireLedgerUpdate, WireLeverage,
        WireMarginSummary, WireOpenOrder, WirePortfolioEntry, WireSpotBalance,
        WireSpotClearinghouseState, WireSpotMeta, WireTwapSliceFill, WireUserFill, WireVaultEquity,
        WireWsFundingItem, WsAllDexsClearinghouseStateData, WsOpenOrdersData, WsOpenOrdersSub,
        WsSimpleSub, WsSpotStateData, WsUserFillsData, WsUserFundingsData, WsUserLedgerData,
        WsUserSub, WsUserTwapSliceFillsData, decode_ws_channel, decode_ws_channel_borrowed_str,
        matches_ws_channel, parse_opt_tx_hash, ws_filter_channel_and_user, ws_filter_open_orders,
    },
};

#[derive(Default)]
struct CachedFastPrice {
    mark_price: Option<Decimal>,
    mid_price: Option<Decimal>,
}

struct FastCtxState {
    catalog: Arc<ArcSwap<CatalogIndex>>,
    routes: Vec<VenueRoute>,
    cache: AHashMap<SmolStr, CachedFastPrice>,
    decoder: FastAssetCtxDecoder,
    dirty_all: bool,
}

fn clear_fast_ctx_cache(state: &mut FastCtxState) {
    state.cache.clear();
    state.dirty_all = false;
}

type LedgerDedupKey = (
    UnixMillis,
    Option<EvmTxHash>,
    SmolStr,
    Option<SmolStr>,
    Option<Decimal>,
    Option<Decimal>,
    Option<HyperliquidTransferDirection>,
);

struct OpenOrdersSubState {
    catalog: Arc<ArcSwap<CatalogIndex>>,
    allowed: Vec<VenueRoute>,
    expected_dex: Option<SmolStr>,
    addr: EvmAddress,
}

fn user_ws_filter(
    channels: &'static [&'static str],
    user_hex: SmolStr,
    user_optional: bool,
) -> WsMessageFilter {
    Arc::new(move |msg: &WsMessage| match msg {
        WsMessage::Text(text) => {
            ws_filter_channel_and_user(text.as_str(), channels, user_hex.as_str(), user_optional)
        }
        _ => false,
    })
}

fn handle_open_orders_frame(
    text: &str,
    st: &mut OpenOrdersSubState,
    producer: &StreamProducer<HyperliquidWalletUpdate>,
) {
    let Some(data) = decode_ws_channel::<WsOpenOrdersData>(text, &["openOrders"]) else {
        return;
    };
    if data
        .user
        .as_deref()
        .is_some_and(|raw| !addresses_match(raw, st.addr))
    {
        return;
    }
    let frame_dex = data.dex.filter(|d| !d.is_empty());
    if frame_dex.as_deref() != st.expected_dex.as_deref() {
        return;
    }
    let catalog = st.catalog.load();
    let mut orders = Vec::with_capacity(data.orders.len());
    for item in &data.orders {
        let Some(listing) = resolve_order_listing(
            &catalog,
            item.coin.as_str(),
            frame_dex.as_deref(),
            &st.allowed,
        ) else {
            continue;
        };
        if let Ok(order) = convert_open_order(listing, frame_dex.clone(), item) {
            orders.push(order);
        }
    }
    if data.is_snapshot || data.orders.is_empty() || !orders.is_empty() {
        let _ = producer.try_push(HyperliquidWalletUpdate::OpenOrders {
            address: st.addr,
            dex: frame_dex,
            is_snapshot: data.is_snapshot,
            orders,
        });
    }
}

impl HyperliquidWalletAdapter for HyperliquidAdapter {
    fn spot_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidSpotState, MarketError>> {
        Box::pin(async move {
            if !matches!(parse_route(&route)?, ScopeKind::CoreSpot) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("spot_state requires core-spot route"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireSpotClearinghouseState = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "spotClearinghouseState",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let balances = map_spot_balances(&raw.balances);
            Ok(HyperliquidSpotState { balances })
        })
    }

    fn perpetual_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPerpetualState, MarketError>> {
        Box::pin(async move {
            let dex = match parse_route(&route)? {
                ScopeKind::CorePerp => None,
                ScopeKind::PerpDex(d) => Some(SmolStr::new(d)),
                _ => {
                    return Err(MarketError::InvalidRequest {
                        reason: SmolStr::new_static("perpetual_state requires perp route"),
                    });
                }
            };
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireClearinghouseState = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "clearinghouseState",
                        user: user.as_str(),
                        dex: dex.as_deref(),
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let catalog = self.catalog().load();
            let allowed = [route];
            let (
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
            ) = convert_clearinghouse_parts(&raw, dex.as_ref(), |coin| {
                resolve_dex_coin(&catalog, coin, dex.as_deref(), &allowed)
            });
            Ok(HyperliquidPerpetualState {
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
                dex_states: Vec::new(),
            })
        })
    }

    fn spot_pairs<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSpotPair>, MarketError>> {
        Box::pin(async move {
            if !matches!(parse_route(&route)?, ScopeKind::CoreSpot) {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("spot_pairs requires core-spot route"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let spot_meta: WireSpotMeta = self
                .client()
                .post_info(
                    ctx,
                    &InfoTypeReq { kind: "spotMeta" },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let mut tokens = AHashMap::with_capacity(spot_meta.tokens.len());
            for tok in &spot_meta.tokens {
                tokens.insert(tok.index, tok.name.clone());
            }
            let mut pairs = Vec::with_capacity(spot_meta.universe.len());
            for pair in &spot_meta.universe {
                if let (Some(base), Some(quote)) =
                    (tokens.get(&pair.tokens[0]), tokens.get(&pair.tokens[1]))
                {
                    pairs.push(HyperliquidSpotPair {
                        base: base.clone(),
                        quote: quote.clone(),
                    });
                }
            }
            Ok(pairs)
        })
    }

    fn open_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidOpenOrder>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let targets = partition_open_order_targets(&routes);
            if targets.is_empty() {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("open_orders requires spot or perp route"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let user_ref = user.as_str();
            let cancel_ref = &cancel;
            let futs = targets.into_iter().map(|(dex, target_routes)| async move {
                let raw: Vec<WireOpenOrder> = self
                    .client()
                    .post_info(
                        ctx,
                        &InfoUserReq {
                            kind: "frontendOpenOrders",
                            user: user_ref,
                            dex: dex.as_deref(),
                        },
                        WEIGHT_HEAVY,
                        cancel_ref,
                    )
                    .await?;
                Ok::<_, MarketError>((dex, target_routes, raw))
            });
            let batches = try_join_all(futs).await?;
            let catalog = self.catalog().load();
            let mut out = Vec::new();
            let mut seen: AHashSet<(Option<SmolStr>, u64)> = AHashSet::new();
            for (dex, target_routes, raw) in batches {
                for item in &raw {
                    let Some(listing) = resolve_order_listing(
                        &catalog,
                        item.coin.as_str(),
                        dex.as_deref(),
                        &target_routes,
                    ) else {
                        continue;
                    };
                    if seen.insert((dex.clone(), item.oid)) {
                        out.push(convert_open_order(listing, dex.clone(), item)?);
                    }
                }
            }
            Ok(out)
        })
    }

    fn historical_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidHistoricalOrder>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireHistoricalOrder> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "historicalOrders",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let catalog = self.catalog().load();
            let mut out = Vec::with_capacity(raw.len());
            for entry in &raw {
                let Some(listing) =
                    catalog.resolve_listing_for_coin(entry.order.coin.as_str(), &routes)
                else {
                    continue;
                };
                out.push(convert_historical_order(listing, entry)?);
            }
            Ok(out)
        })
    }

    fn user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireUserFill> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserFillsReq {
                        kind: "userFills",
                        user: user.as_str(),
                        aggregate_by_time,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(self.map_user_fills(address, &routes, &raw))
        })
    }

    fn user_fills_by_time<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidUserFill>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            if start > end {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_fills_by_time start exceeds end"),
                });
            }
            if end.as_i64() - start.as_i64() > HYPERLIQUID_MAX_FILLS_WINDOW_MS {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_fills_by_time window exceeds 90 days"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let end_ms = end.as_i64();
            let mut cursor_start = start.as_i64();
            let mut out = Vec::new();
            let mut seen: AHashSet<(u64, u64, TradeSide, UnixMillis, ListingKey)> = AHashSet::new();

            for _ in 0..HYPERLIQUID_MAX_PAGINATION_PAGES {
                let raw: Vec<WireUserFill> = self
                    .client()
                    .post_info(
                        ctx,
                        &InfoUserFillsByTimeReq {
                            kind: "userFillsByTime",
                            user: user.as_str(),
                            start_time: cursor_start,
                            end_time: end_ms,
                            aggregate_by_time: false,
                        },
                        WEIGHT_HEAVY,
                        &cancel,
                    )
                    .await?;
                let batch_len = raw.len();
                let max_ts = raw.iter().map(|item| item.time.as_i64()).max();
                for fill in self.map_user_fills(address, &routes, &raw) {
                    if seen.insert((
                        fill.tid,
                        fill.oid,
                        fill.side,
                        fill.timestamp,
                        fill.listing.clone(),
                    )) {
                        out.push(fill);
                    }
                }
                if batch_len < HYPERLIQUID_MAX_PAGINATED_BATCH {
                    break;
                }
                let Some(next_start) = advance_cursor(cursor_start, max_ts) else {
                    break;
                };
                if next_start > end_ms {
                    break;
                }
                cursor_start = next_start;
            }
            Ok(out)
        })
    }

    fn user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let mut cursor_start = start.as_i64();
            let mut out = Vec::new();
            let mut seen_counts: AHashMap<LedgerDedupKey, usize> = AHashMap::new();
            let mut page_counts: AHashMap<LedgerDedupKey, usize> = AHashMap::new();

            for _ in 0..HYPERLIQUID_MAX_PAGINATION_PAGES {
                let raw: Vec<WireLedgerUpdate> = self
                    .client()
                    .post_info(
                        ctx,
                        &InfoUserLedgerReq {
                            kind: "userNonFundingLedgerUpdates",
                            user: user.as_str(),
                            start_time: cursor_start,
                        },
                        WEIGHT_HEAVY,
                        &cancel,
                    )
                    .await?;
                let batch_len = raw.len();
                let max_ts = raw.iter().map(|item| item.time.as_i64()).max();
                page_counts.clear();
                for ev in map_ledger_events(address, &raw) {
                    let key = ledger_dedup_key(&ev);
                    let seen_prev = seen_counts.get(&key).copied().unwrap_or(0);
                    let page_seen = page_counts.entry(key).or_insert(0);
                    *page_seen += 1;
                    if *page_seen > seen_prev {
                        out.push(ev);
                    }
                }
                for (key, count) in page_counts.drain() {
                    let entry = seen_counts.entry(key).or_insert(0);
                    if count > *entry {
                        *entry = count;
                    }
                }
                if batch_len < HYPERLIQUID_MAX_PAGINATED_BATCH {
                    break;
                }
                let Some(next_start) = advance_cursor(cursor_start, max_ts) else {
                    break;
                };
                cursor_start = next_start;
            }
            Ok(out)
        })
    }

    fn user_portfolio<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidPortfolio, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WirePortfolioEntry> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "portfolio",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let periods = raw
                .into_iter()
                .filter_map(|WirePortfolioEntry(period_name, data)| {
                    let period = parse_portfolio_period(period_name.as_str())?;
                    Some(HyperliquidPortfolioSeries {
                        period,
                        account_value_history: data
                            .account_value_history
                            .into_iter()
                            .map(|(timestamp, value)| HyperliquidPortfolioPoint {
                                timestamp,
                                value: value.0,
                            })
                            .collect(),
                        pnl_history: data
                            .pnl_history
                            .into_iter()
                            .map(|(timestamp, value)| HyperliquidPortfolioPoint {
                                timestamp,
                                value: value.0,
                            })
                            .collect(),
                        volume: data.vlm.map(|v| v.0).unwrap_or(Decimal::ZERO),
                    })
                })
                .collect();
            Ok(HyperliquidPortfolio { periods })
        })
    }

    fn user_funding<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidFundingEvent>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            if start > end {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_funding start exceeds end"),
                });
            }
            if end.as_i64() - start.as_i64() > HYPERLIQUID_MAX_FILLS_WINDOW_MS {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_funding window exceeds 90 days"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let end_ms = end.as_i64();
            let mut cursor_start = start.as_i64();
            let mut out = Vec::new();
            let mut seen: AHashSet<(UnixMillis, Option<EvmTxHash>, ListingKey, Decimal)> =
                AHashSet::new();

            for _ in 0..HYPERLIQUID_MAX_PAGINATION_PAGES {
                let raw: Vec<WireFundingLedgerEntry> = self
                    .client()
                    .post_info(
                        ctx,
                        &InfoUserFundingReq {
                            kind: "userFunding",
                            user: user.as_str(),
                            start_time: cursor_start,
                            end_time: end_ms,
                        },
                        WEIGHT_HEAVY,
                        &cancel,
                    )
                    .await?;
                let batch_len = raw.len();
                let max_ts = raw.iter().map(|item| item.time.as_i64()).max();
                let catalog = self.catalog().load();
                for item in &raw {
                    let Some(listing) =
                        catalog.resolve_listing_for_coin(item.delta.coin.as_str(), &routes)
                    else {
                        continue;
                    };
                    let ev = convert_funding_ledger_entry(address, listing, item);
                    if seen.insert((ev.timestamp, ev.hash, ev.listing.clone(), ev.usdc)) {
                        out.push(ev);
                    }
                }
                if batch_len < HYPERLIQUID_MAX_PAGINATED_BATCH {
                    break;
                }
                let Some(next_start) = advance_cursor(cursor_start, max_ts) else {
                    break;
                };
                if next_start > end_ms {
                    break;
                }
                cursor_start = next_start;
            }
            Ok(out)
        })
    }

    fn user_vault_equities<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidVaultEquity>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireVaultEquity> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "userVaultEquities",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_LIGHT,
                    &cancel,
                )
                .await?;
            let mut out = Vec::with_capacity(raw.len());
            for item in raw {
                let vault_address = EvmAddress::parse_case_insensitive(item.vault_address.as_str())
                    .map_err(|_| MarketError::Protocol {
                        reason: SmolStr::new_static("invalid vaultAddress in userVaultEquities"),
                    })?;
                out.push(HyperliquidVaultEquity {
                    vault_address,
                    equity: item.equity.0,
                    locked_until: item.locked_until_timestamp,
                });
            }
            Ok(out)
        })
    }

    fn user_twap_slice_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidTwapSliceFill>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireTwapSliceFill> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "userTwapSliceFills",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let catalog = self.catalog().load();
            let mut out = Vec::with_capacity(raw.len());
            for item in &raw {
                let Some(listing) =
                    catalog.resolve_listing_for_coin(item.fill.coin.as_str(), &routes)
                else {
                    continue;
                };
                out.push(HyperliquidTwapSliceFill {
                    twap_id: item.twap_id,
                    fill: convert_user_fill(address, listing, &item.fill),
                });
            }
            Ok(out)
        })
    }

    fn subscribe_clearinghouse_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "allDexsClearinghouseState",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["allDexsClearinghouseState"], user.clone(), false);
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let Some(data) = decode_ws_channel::<WsAllDexsClearinghouseStateData>(
                            text,
                            &["allDexsClearinghouseState"],
                        ) else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.load();
                        let state = convert_all_dexs_clearinghouse_state(
                            &guard,
                            allowed,
                            &data.clearinghouse_states,
                        );
                        let _ = producer.try_push(HyperliquidWalletUpdate::ClearinghouseState {
                            address: *addr,
                            state: Box::new(state),
                        });
                    },
                )
                .await
        })
    }

    fn subscribe_spot_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "spotState",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["spotState"], user.clone(), true);
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    address,
                    noop_gap,
                    |text, addr, producer| {
                        let Some(data) = decode_ws_channel::<WsSpotStateData>(text, &["spotState"])
                        else {
                            return;
                        };
                        if data
                            .user
                            .as_deref()
                            .is_some_and(|raw| !addresses_match(raw, *addr))
                        {
                            return;
                        }
                        let Some(raw_balances) =
                            data.spot_state.map(|s| s.balances).or(data.balances)
                        else {
                            return;
                        };
                        let state = HyperliquidSpotState {
                            balances: map_spot_balances(&raw_balances),
                        };
                        let _ = producer.try_push(HyperliquidWalletUpdate::SpotState {
                            address: *addr,
                            state,
                        });
                    },
                )
                .await
        })
    }

    fn subscribe_open_orders<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let targets = partition_open_order_targets(&routes);
            if targets.is_empty() {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static(
                        "subscribe_open_orders requires spot or perp route",
                    ),
                });
            }
            let user = address.to_hex();
            let mut entries = Vec::with_capacity(targets.len());
            for (target_dex, target_routes) in targets {
                let filter_user = user.clone();
                let filter_dex = target_dex.clone();
                let filter: WsMessageFilter = Arc::new(move |msg: &WsMessage| match msg {
                    WsMessage::Text(text) => ws_filter_open_orders(
                        text.as_str(),
                        filter_user.as_str(),
                        filter_dex.as_deref(),
                    ),
                    _ => false,
                });
                let state = OpenOrdersSubState {
                    catalog: Arc::clone(self.catalog()),
                    allowed: target_routes,
                    expected_dex: target_dex,
                    addr: address,
                };
                entries.push((filter, state));
            }

            if entries.len() == 1
                && let Some((filter, state)) = entries.pop()
            {
                let dex_ref = state.expected_dex.clone();
                let sub = WsOpenOrdersSub {
                    kind: "openOrders",
                    user: user.as_str(),
                    dex: dex_ref.as_deref(),
                };
                return self
                    .client()
                    .subscribe_ws(ctx, sub, filter, state, noop_gap, handle_open_orders_frame)
                    .await;
            }

            let dex_holders: Vec<Option<SmolStr>> = entries
                .iter()
                .map(|(_, st)| st.expected_dex.clone())
                .collect();
            let multi_entries = entries
                .into_iter()
                .zip(dex_holders.iter())
                .map(|((filter, state), dex_opt)| {
                    (
                        WsOpenOrdersSub {
                            kind: "openOrders",
                            user: user.as_str(),
                            dex: dex_opt.as_deref(),
                        },
                        filter,
                        state,
                    )
                })
                .collect();
            self.client()
                .subscribe_ws_multi(ctx, multi_entries, handle_open_orders_frame)
                .await
        })
    }

    fn subscribe_user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userFills",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["userFills"], user.clone(), false);
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let Some(data) = decode_ws_channel::<WsUserFillsData>(text, &["userFills"])
                        else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.load();
                        let mut fills = Vec::with_capacity(data.fills.len());
                        for item in &data.fills {
                            if let Some(listing) =
                                guard.resolve_listing_for_coin(item.coin.as_str(), allowed)
                            {
                                fills.push(convert_user_fill(*addr, listing, item));
                            }
                        }
                        if data.is_snapshot || !fills.is_empty() {
                            let _ = producer.try_push(HyperliquidWalletUpdate::UserFills {
                                is_snapshot: data.is_snapshot,
                                fills,
                            });
                        }
                    },
                )
                .await
        })
    }

    fn subscribe_user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userNonFundingLedgerUpdates",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["userNonFundingLedgerUpdates"], user.clone(), false);
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    address,
                    noop_gap,
                    |text, addr, producer| {
                        let Some(data) = decode_ws_channel::<WsUserLedgerData>(
                            text,
                            &["userNonFundingLedgerUpdates"],
                        ) else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let events = map_ledger_events(*addr, &data.updates);
                        if data.is_snapshot || !events.is_empty() {
                            let _ = producer.try_push(HyperliquidWalletUpdate::UserLedger {
                                is_snapshot: data.is_snapshot,
                                events,
                            });
                        }
                    },
                )
                .await
        })
    }

    fn subscribe_user_fundings<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userFundings",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["userFundings"], user.clone(), false);
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let Some(data) =
                            decode_ws_channel::<WsUserFundingsData>(text, &["userFundings"])
                        else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.load();
                        let mut events = Vec::with_capacity(data.fundings.len());
                        for item in &data.fundings {
                            if let Some(ev) = convert_ws_funding_item(&guard, allowed, *addr, item)
                            {
                                events.push(ev);
                            }
                        }
                        if data.is_snapshot || !events.is_empty() {
                            let _ = producer.try_push(HyperliquidWalletUpdate::UserFundings {
                                is_snapshot: data.is_snapshot,
                                events,
                            });
                        }
                    },
                )
                .await
        })
    }

    fn subscribe_user_twap_slice_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userTwapSliceFills",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["userTwapSliceFills"], user.clone(), false);
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let Some(data) = decode_ws_channel::<WsUserTwapSliceFillsData>(
                            text,
                            &["userTwapSliceFills"],
                        ) else {
                            return;
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.load();
                        let mut fills = Vec::with_capacity(data.twap_slice_fills.len());
                        for item in &data.twap_slice_fills {
                            if let Some(listing) =
                                guard.resolve_listing_for_coin(item.fill.coin.as_str(), allowed)
                            {
                                fills.push(HyperliquidTwapSliceFill {
                                    twap_id: item.twap_id,
                                    fill: convert_user_fill(*addr, listing, &item.fill),
                                });
                            }
                        }
                        if data.is_snapshot || !fills.is_empty() {
                            let _ =
                                producer.try_push(HyperliquidWalletUpdate::UserTwapSliceFills {
                                    is_snapshot: data.is_snapshot,
                                    fills,
                                });
                        }
                    },
                )
                .await
        })
    }

    fn subscribe_fast_contexts<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let sub = WsSimpleSub {
                kind: "fastAssetCtxs",
            };
            let filter: WsMessageFilter = Arc::new(|msg: &WsMessage| match msg {
                WsMessage::Text(text) => matches_ws_channel(text.as_str(), &["fastAssetCtxs"]),
                _ => false,
            });
            let state = FastCtxState {
                catalog: Arc::clone(self.catalog()),
                routes,
                cache: AHashMap::new(),
                decoder: FastAssetCtxDecoder::default(),
                dirty_all: false,
            };
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    state,
                    clear_fast_ctx_cache,
                    |text, st, producer| {
                        let Some(encoded) =
                            decode_ws_channel_borrowed_str(text, &["fastAssetCtxs"])
                        else {
                            return;
                        };
                        let guard = st.catalog.load();
                        let catalog_loaded = !guard.is_empty();
                        let mut contexts = Vec::new();
                        let emit_full = st.dirty_all;
                        let decode_res = st.decoder.decode_each(
                            encoded.as_ref(),
                            HYPERLIQUID_MAX_FAST_CTX_BYTES,
                            |coin, patch| {
                                let listing = guard.resolve_listing_for_coin(coin, &st.routes);
                                if listing.is_none() && catalog_loaded {
                                    return;
                                }
                                let entry = if let Some(existing) = st.cache.get_mut(coin) {
                                    existing
                                } else {
                                    if st.cache.len() >= HYPERLIQUID_MAX_FAST_CTX_COINS {
                                        return;
                                    }
                                    st.cache.entry(SmolStr::new(coin)).or_default()
                                };
                                apply_patch_field(&mut entry.mark_price, patch.mark_px);
                                apply_patch_field(&mut entry.mid_price, patch.mid_px);
                                if !emit_full && let Some(listing) = listing {
                                    contexts.push(HyperliquidAssetContext {
                                        listing,
                                        mark_price: entry.mark_price,
                                        mid_price: entry.mid_price,
                                    });
                                }
                            },
                        );
                        if decode_res.is_err() {
                            st.cache.clear();
                            st.dirty_all = false;
                            producer.mark_gap();
                            return;
                        }
                        if emit_full {
                            contexts.reserve(st.cache.len());
                            for (coin, entry) in &st.cache {
                                if let Some(listing) =
                                    guard.resolve_listing_for_coin(coin.as_str(), &st.routes)
                                {
                                    contexts.push(HyperliquidAssetContext {
                                        listing,
                                        mark_price: entry.mark_price,
                                        mid_price: entry.mid_price,
                                    });
                                }
                            }
                        }
                        contexts.sort_by(|a, b| a.listing.cmp(&b.listing));
                        if !contexts.is_empty() {
                            match producer.try_push(HyperliquidWalletUpdate::FastAssetContexts {
                                contexts: Arc::from(contexts),
                            }) {
                                PushOutcome::Delivered => {
                                    st.dirty_all = false;
                                }
                                PushOutcome::BackpressureGap => {
                                    st.dirty_all = true;
                                }
                                PushOutcome::Closed => {}
                            }
                        }
                    },
                )
                .await
        })
    }
}

fn ledger_dedup_key(ev: &HyperliquidLedgerEvent) -> LedgerDedupKey {
    (
        ev.timestamp,
        ev.hash,
        ev.kind.clone(),
        ev.asset.clone(),
        ev.amount,
        ev.value,
        ev.transfer_direction,
    )
}

fn validate_routes(routes: &[VenueRoute]) -> Result<(), MarketError> {
    if routes.is_empty() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("at least one hyperliquid route is required"),
        });
    }
    for route in routes {
        let _ = parse_route(route)?;
    }
    Ok(())
}

fn addresses_match(raw: &str, expected: EvmAddress) -> bool {
    EvmAddress::parse_case_insensitive(raw).is_ok_and(|parsed| parsed == expected)
}

fn apply_patch_field(slot: &mut Option<Decimal>, field: PatchField) {
    match field {
        PatchField::Absent | PatchField::Invalid => {}
        PatchField::Null => *slot = None,
        PatchField::Value(dec) => *slot = Some(dec),
    }
}

fn parse_order_kind(
    order_type: Option<&SmolStr>,
    trigger_px: Option<WireDecimal>,
) -> Result<HyperliquidOrderKind, MarketError> {
    match order_type.map(SmolStr::as_str) {
        Some("Market") => Ok(HyperliquidOrderKind::Market),
        Some(
            kind @ ("Stop Market" | "Stop Limit" | "Take Profit Market" | "Take Profit Limit"),
        ) => {
            let trigger_price = trigger_px
                .map(|v| v.0)
                .ok_or_else(|| MarketError::Protocol {
                    reason: SmolStr::new_static("trigger order missing triggerPx"),
                })?;
            Ok(match kind {
                "Stop Market" => HyperliquidOrderKind::StopMarket { trigger_price },
                "Stop Limit" => HyperliquidOrderKind::StopLimit { trigger_price },
                "Take Profit Market" => HyperliquidOrderKind::TakeProfitMarket { trigger_price },
                _ => HyperliquidOrderKind::TakeProfitLimit { trigger_price },
            })
        }
        _ => Ok(HyperliquidOrderKind::Limit),
    }
}

fn convert_open_order(
    listing: ListingKey,
    dex: Option<SmolStr>,
    raw: &WireOpenOrder,
) -> Result<HyperliquidOpenOrder, MarketError> {
    Ok(HyperliquidOpenOrder {
        listing,
        dex,
        order_id: raw.oid,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        orig_quantity: raw.orig_sz.map(|v| v.0),
        price: raw.limit_px.0,
        kind: parse_order_kind(raw.order_type.as_ref(), raw.trigger_px)?,
        reduce_only: raw.reduce_only,
        is_trigger: raw.is_trigger,
        is_position_tpsl: raw.is_position_tpsl,
        timestamp: raw.timestamp,
    })
}

fn convert_historical_order(
    listing: ListingKey,
    entry: &WireHistoricalOrder,
) -> Result<HyperliquidHistoricalOrder, MarketError> {
    let quantity = entry.order.orig_sz.unwrap_or(entry.order.sz).0;
    Ok(HyperliquidHistoricalOrder {
        listing,
        order_id: entry.order.oid,
        side: entry.order.side.into_trade_side(),
        quantity,
        price: entry.order.limit_px.0,
        kind: parse_order_kind(entry.order.order_type.as_ref(), entry.order.trigger_px)?,
        reduce_only: entry.order.reduce_only,
        status: entry.status.clone(),
        timestamp: entry.status_timestamp,
    })
}

pub(crate) fn parse_fill_direction(raw: &str) -> Option<HyperliquidFillDirection> {
    match raw {
        "Open Long" => Some(HyperliquidFillDirection::OpenLong),
        "Close Long" => Some(HyperliquidFillDirection::CloseLong),
        "Open Short" => Some(HyperliquidFillDirection::OpenShort),
        "Close Short" => Some(HyperliquidFillDirection::CloseShort),
        "Long > Short" => Some(HyperliquidFillDirection::LongToShort),
        "Short > Long" => Some(HyperliquidFillDirection::ShortToLong),
        "Liquidated Cross Long" => Some(HyperliquidFillDirection::LiquidatedCrossLong),
        "Liquidated Cross Short" => Some(HyperliquidFillDirection::LiquidatedCrossShort),
        "Liquidated Isolated Long" => Some(HyperliquidFillDirection::LiquidatedIsolatedLong),
        "Liquidated Isolated Short" => Some(HyperliquidFillDirection::LiquidatedIsolatedShort),
        "Partial Borrow Liquidation" => Some(HyperliquidFillDirection::PartialBorrowLiquidation),
        "Backstop Borrow Liquidation" => Some(HyperliquidFillDirection::BackstopBorrowLiquidation),
        "Auto-Deleveraging" => Some(HyperliquidFillDirection::AutoDeleveraging),
        "Settlement" => Some(HyperliquidFillDirection::Settlement),
        "Net Child Vaults" => Some(HyperliquidFillDirection::NetChildVaults),
        "Buy" => Some(HyperliquidFillDirection::Buy),
        "Sell" => Some(HyperliquidFillDirection::Sell),
        "Spot Dust Conversion" => Some(HyperliquidFillDirection::SpotDustConversion),
        _ => None,
    }
}

pub(crate) fn convert_user_fill(
    address: EvmAddress,
    listing: ListingKey,
    raw: &WireUserFill,
) -> HyperliquidUserFill {
    let liquidation = raw.liquidation.as_ref().map(|l| &l.method).is_some();
    HyperliquidUserFill {
        address,
        listing,
        tid: raw.tid,
        oid: raw.oid,
        hash: parse_opt_tx_hash(raw.hash.as_str()),
        timestamp: raw.time,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        price: raw.px.0,
        start_position: raw.start_position.0,
        closed_pnl: raw.closed_pnl.0,
        fee: raw.fee.0,
        fee_token: raw.fee_token.clone(),
        crossed: raw.crossed,
        liquidation,
        direction: raw.dir.as_deref().and_then(parse_fill_direction),
    }
}

fn map_spot_balances(raw: &[WireSpotBalance]) -> Vec<HyperliquidSpotBalance> {
    raw.iter()
        .map(|bal| HyperliquidSpotBalance {
            asset: bal.coin.clone(),
            total: bal.total.0,
            hold: bal.hold.0,
            entry_ntl: bal.entry_ntl.map(|v| v.0),
        })
        .collect()
}

fn convert_margin_summary(raw: &WireMarginSummary) -> HyperliquidMarginSummary {
    HyperliquidMarginSummary {
        account_value: raw.account_value.map(|v| v.0).unwrap_or(Decimal::ZERO),
        total_ntl_pos: raw.total_ntl_pos.map(|v| v.0).unwrap_or(Decimal::ZERO),
        total_raw_usd: raw.total_raw_usd.map(|v| v.0).unwrap_or(Decimal::ZERO),
        total_margin_used: raw.total_margin_used.map(|v| v.0).unwrap_or(Decimal::ZERO),
    }
}

fn convert_leverage(raw: &WireLeverage) -> Option<HyperliquidLeverage> {
    let mode = if raw.kind.eq_ignore_ascii_case("cross") {
        HyperliquidMarginMode::Cross
    } else if raw.kind.eq_ignore_ascii_case("isolated") {
        HyperliquidMarginMode::Isolated
    } else {
        return None;
    };
    Some(HyperliquidLeverage {
        mode,
        value: raw.value,
    })
}

pub(crate) fn convert_clearinghouse_parts<F>(
    raw: &WireClearinghouseState,
    dex: Option<&SmolStr>,
    mut resolve_coin: F,
) -> (
    HyperliquidMarginSummary,
    HyperliquidMarginSummary,
    Decimal,
    Decimal,
    Vec<HyperliquidPerpetualPosition>,
)
where
    F: FnMut(&str) -> Option<ListingKey>,
{
    let margin_summary = convert_margin_summary(&raw.margin_summary);
    let cross_margin_summary = convert_margin_summary(&raw.cross_margin_summary);
    let cross_maintenance_margin_used = raw
        .cross_maintenance_margin_used
        .map(|v| v.0)
        .unwrap_or(Decimal::ZERO);
    let withdrawable = raw.withdrawable.map(|v| v.0).unwrap_or(Decimal::ZERO);
    let mut positions = Vec::with_capacity(raw.asset_positions.len());
    for wrapper in &raw.asset_positions {
        let pos = &wrapper.position;
        let szi = pos.szi.0;
        if szi.is_zero() {
            continue;
        }
        let Some(listing) = resolve_coin(pos.coin.as_str()) else {
            continue;
        };
        let (side, size) = if szi.is_sign_positive() {
            (PositionSide::Long, szi)
        } else {
            (PositionSide::Short, szi.abs())
        };
        let position_value = pos.position_value.map(|v| v.0);
        let mark_price = position_value.and_then(|pv| pv.abs().checked_div(size));
        let funding_since_open = pos
            .cum_funding
            .as_ref()
            .map(|cf| cf.since_open.0)
            .unwrap_or(Decimal::ZERO);
        positions.push(HyperliquidPerpetualPosition {
            listing,
            dex: dex.cloned(),
            size,
            side,
            entry_price: pos.entry_px.map(|v| v.0),
            mark_price,
            liquidation_price: pos.liquidation_px.map(|v| v.0),
            position_value,
            unrealized_pnl: pos.unrealized_pnl.0,
            margin: pos.margin_used.map(|v| v.0),
            funding_since_open,
            leverage: pos.leverage.as_ref().and_then(convert_leverage),
            return_on_equity: pos.return_on_equity.map(|v| v.0),
            max_leverage: pos.max_leverage,
        });
    }
    (
        margin_summary,
        cross_margin_summary,
        cross_maintenance_margin_used,
        withdrawable,
        positions,
    )
}

pub(crate) fn resolve_dex_coin(
    catalog: &CatalogIndex,
    coin: &str,
    dex: Option<&str>,
    allowed: &[VenueRoute],
) -> Option<ListingKey> {
    if let Some(d) = dex {
        let dex_route = VenueRoute::new(
            VenueId::Hyperliquid,
            format_smolstr!("{HYPERLIQUID_PERP_DEX_PREFIX}{d}"),
        );
        if !allowed.contains(&dex_route) {
            return None;
        }
        let dex_allowed = [dex_route];
        if !coin.contains(':') {
            let prefixed = format_smolstr!("{d}:{coin}");
            if let Some(key) = catalog.resolve_listing_for_coin(prefixed.as_str(), &dex_allowed) {
                return Some(key);
            }
        }
        return catalog.resolve_listing_for_coin(coin, &dex_allowed);
    }
    catalog.resolve_listing_for_coin(coin, allowed)
}

fn resolve_order_listing(
    catalog: &CatalogIndex,
    coin: &str,
    dex: Option<&str>,
    allowed: &[VenueRoute],
) -> Option<ListingKey> {
    resolve_dex_coin(catalog, coin, dex, allowed)
}

pub(crate) fn convert_all_dexs_clearinghouse_state(
    catalog: &CatalogIndex,
    allowed: &[VenueRoute],
    entries: &[(SmolStr, WireClearinghouseState)],
) -> HyperliquidPerpetualState {
    let core_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let allow_core = allowed.contains(&core_route);
    let mut root = HyperliquidPerpetualState::default();
    for (dex_name, raw_state) in entries {
        if dex_name.is_empty() {
            if !allow_core {
                continue;
            }
            let (
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
            ) = convert_clearinghouse_parts(raw_state, None, |coin| {
                catalog.resolve_listing_for_coin(coin, allowed)
            });
            root.margin_summary = margin_summary;
            root.cross_margin_summary = cross_margin_summary;
            root.cross_maintenance_margin_used = cross_maintenance_margin_used;
            root.withdrawable = withdrawable;
            root.positions.extend(positions);
        } else {
            let dex_some = Some(dex_name.clone());
            let (
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
            ) = convert_clearinghouse_parts(raw_state, dex_some.as_ref(), |coin| {
                resolve_dex_coin(catalog, coin, Some(dex_name.as_str()), allowed)
            });
            root.positions.extend(positions.iter().cloned());
            root.dex_states.push(HyperliquidDexClearinghouseState {
                dex: dex_name.clone(),
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
            });
        }
    }
    root
}

fn partition_open_order_targets(routes: &[VenueRoute]) -> Vec<(Option<SmolStr>, Vec<VenueRoute>)> {
    let mut core_routes = Vec::new();
    let mut dex_routes: Vec<(SmolStr, VenueRoute)> = Vec::new();
    let mut seen_dex: AHashSet<SmolStr> = AHashSet::new();
    for route in routes {
        if let Ok(scope) = parse_route(route) {
            match scope {
                ScopeKind::CorePerp | ScopeKind::CoreSpot => core_routes.push(route.clone()),
                ScopeKind::PerpDex(d) => {
                    let name = SmolStr::new(d);
                    if seen_dex.insert(name.clone()) {
                        dex_routes.push((name, route.clone()));
                    }
                }
                ScopeKind::OutcomeCore | ScopeKind::OutcomeVenue => {}
            }
        }
    }
    let mut targets = Vec::new();
    if !core_routes.is_empty() {
        targets.push((None, core_routes));
    }
    for (dex, route) in dex_routes {
        targets.push((Some(dex), vec![route]));
    }
    targets
}

pub(crate) fn advance_cursor(cursor_start: i64, max_ts: Option<i64>) -> Option<i64> {
    match max_ts {
        Some(ts) if ts > cursor_start => Some(ts),
        Some(ts) => Some(cursor_start.max(ts).saturating_add(1)),
        None => None,
    }
}

fn parse_portfolio_period(raw: &str) -> Option<HyperliquidPortfolioPeriod> {
    match raw {
        "day" => Some(HyperliquidPortfolioPeriod::Day),
        "week" => Some(HyperliquidPortfolioPeriod::Week),
        "month" => Some(HyperliquidPortfolioPeriod::Month),
        "allTime" => Some(HyperliquidPortfolioPeriod::AllTime),
        "perpDay" => Some(HyperliquidPortfolioPeriod::PerpDay),
        "perpWeek" => Some(HyperliquidPortfolioPeriod::PerpWeek),
        "perpMonth" => Some(HyperliquidPortfolioPeriod::PerpMonth),
        "perpAllTime" => Some(HyperliquidPortfolioPeriod::PerpAllTime),
        _ => None,
    }
}

fn convert_funding_ledger_entry(
    address: EvmAddress,
    listing: ListingKey,
    item: &WireFundingLedgerEntry,
) -> HyperliquidFundingEvent {
    HyperliquidFundingEvent {
        address,
        listing,
        timestamp: item.time,
        hash: parse_opt_tx_hash(item.hash.as_str()),
        usdc: item.delta.usdc.0,
        position_size: item.delta.szi.0,
        funding_rate: item.delta.funding_rate.0,
    }
}

fn convert_ws_funding_item(
    catalog: &CatalogIndex,
    allowed: &[VenueRoute],
    address: EvmAddress,
    item: &WireWsFundingItem,
) -> Option<HyperliquidFundingEvent> {
    match item {
        WireWsFundingItem::Nested(entry) => {
            let listing = catalog.resolve_listing_for_coin(entry.delta.coin.as_str(), allowed)?;
            Some(convert_funding_ledger_entry(address, listing, entry))
        }
        WireWsFundingItem::Flat {
            time,
            hash,
            coin,
            usdc,
            szi,
            funding_rate,
        } => {
            let listing = catalog.resolve_listing_for_coin(coin.as_str(), allowed)?;
            Some(HyperliquidFundingEvent {
                address,
                listing,
                timestamp: *time,
                hash: parse_opt_tx_hash(hash.as_str()),
                usdc: usdc.0,
                position_size: szi.0,
                funding_rate: funding_rate.0,
            })
        }
    }
}

fn map_ledger_events(address: EvmAddress, raw: &[WireLedgerUpdate]) -> Vec<HyperliquidLedgerEvent> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let d = &item.delta;
        let usdc = d.usdc.map(|v| v.0);
        let usdc_value = d.usdc_value.map(|v| v.0);
        let net_withdrawn = d.net_withdrawn_usd.map(|v| v.0);
        let requested_usd = d.requested_usd.map(|v| v.0);
        let raw_amount = d.amount.map(|v| v.0);

        let usd_fallback = usdc.or(net_withdrawn).or(requested_usd);
        let amount = raw_amount.or(usd_fallback);
        let value = usdc_value.or(usd_fallback);
        let asset = d
            .token
            .clone()
            .or_else(|| d.coin.clone())
            .or_else(|| usd_fallback.map(|_| SmolStr::new_static("USDC")));
        let transfer_direction = derive_transfer_direction(address, d);

        out.push(HyperliquidLedgerEvent {
            address,
            hash: parse_opt_tx_hash(item.hash.as_str()),
            kind: d.kind.clone(),
            asset,
            amount,
            value,
            transfer_direction,
            timestamp: item.time,
        });
    }
    out
}

pub(crate) fn derive_transfer_direction(
    address: EvmAddress,
    d: &crate::wire::WireLedgerDelta,
) -> Option<HyperliquidTransferDirection> {
    let dest_is_me = d
        .destination
        .as_deref()
        .is_some_and(|raw| addresses_match(raw, address));
    let src_is_me = d
        .user
        .as_deref()
        .is_some_and(|raw| addresses_match(raw, address));
    if dest_is_me && src_is_me {
        return None;
    }
    if dest_is_me && !src_is_me {
        return Some(HyperliquidTransferDirection::Incoming);
    }
    if src_is_me && d.destination.is_some() {
        return Some(HyperliquidTransferDirection::Outgoing);
    }
    match d.kind.as_str() {
        "deposit" | "vaultDistribution" | "vaultWithdraw" | "spotGenesis" | "rewardsClaim" => {
            Some(HyperliquidTransferDirection::Incoming)
        }
        "withdraw" | "vaultDeposit" | "vaultCreate" => Some(HyperliquidTransferDirection::Outgoing),
        "accountClassTransfer" | "usdClassTransfer" => d.to_perp.map(|to_perp| {
            if to_perp {
                HyperliquidTransferDirection::Incoming
            } else {
                HyperliquidTransferDirection::Outgoing
            }
        }),
        _ => None,
    }
}
