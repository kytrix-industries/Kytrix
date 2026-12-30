use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use arc_swap::ArcSwap;
use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    download::BoxFuture,
    stream::{DataStream, StreamProducer},
    time::UnixMillis,
};
use futures::future::try_join_all;
use market_model::{
    error::MarketError,
    hyperliquid::{
        HyperliquidBorrowLendAmount, HyperliquidBorrowLendHealth, HyperliquidBorrowLendTokenState,
        HyperliquidBorrowLendUserState, HyperliquidDailyUserVolume, HyperliquidDelegation,
        HyperliquidDelegatorReward, HyperliquidDelegatorRewardSource, HyperliquidDelegatorSummary,
        HyperliquidDexClearinghouseState, HyperliquidFillDirection, HyperliquidFillLiquidation,
        HyperliquidFundingEvent, HyperliquidHistoricalOrder, HyperliquidLedgerDetail,
        HyperliquidLedgerEvent, HyperliquidLeverage, HyperliquidLiquidatedPosition,
        HyperliquidLiquidationMethod, HyperliquidMarginMode, HyperliquidMarginSummary,
        HyperliquidOpenOrder, HyperliquidOrderKind, HyperliquidPage, HyperliquidPerpetualPosition,
        HyperliquidPerpetualState, HyperliquidPortfolio, HyperliquidPortfolioPeriod,
        HyperliquidPortfolioPoint, HyperliquidPortfolioSeries, HyperliquidSpotBalance,
        HyperliquidSpotPair, HyperliquidSpotState, HyperliquidStakingDiscount,
        HyperliquidStakingLink, HyperliquidSubAccount, HyperliquidTimeInForce,
        HyperliquidTokenAvailability, HyperliquidTransferDirection, HyperliquidTwapHistoryEntry,
        HyperliquidTwapSliceFill, HyperliquidTwapState, HyperliquidTwapStatusKind,
        HyperliquidUserAbstraction, HyperliquidUserFees, HyperliquidUserFill, HyperliquidUserRole,
        HyperliquidVaultDetails, HyperliquidVaultEquity, HyperliquidVaultRelationship,
        HyperliquidWalletUpdate,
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
        HYPERLIQUID_MAX_FILLS_PAGES_PER_CALL, HYPERLIQUID_MAX_FILLS_WINDOW_MS,
        HYPERLIQUID_MAX_HISTORICAL_ORDERS, HYPERLIQUID_MAX_LEDGER_PAGE_BATCH,
        HYPERLIQUID_MAX_ORDER_CHILDREN_DEPTH, HYPERLIQUID_MAX_PAGINATED_BATCH,
        HYPERLIQUID_MAX_PAGINATION_PAGES, HYPERLIQUID_PERP_DEX_PREFIX, ScopeKind, parse_route,
    },
    rate_limit::{WEIGHT_HEAVY, WEIGHT_LIGHT},
    wire::{
        InfoTypeReq, InfoUserFillsByTimeReq, InfoUserFillsReq, InfoUserFundingReq,
        InfoUserLedgerReq, InfoUserReq, PatchField, WireBorrowLendUserState,
        WireClearinghouseState, WireDecimal, WireDelegation, WireDelegatorReward,
        WireDelegatorSummary, WireFillLiquidation, WireFundingLedgerEntry, WireHistoricalOrder,
        WireLedgerDelta, WireLedgerUpdate, WireLeverage, WireMarginSummary, WireOpenOrder,
        WirePortfolioEntry, WireSpotBalance, WireSpotClearinghouseState, WireSpotMeta,
        WireSubAccount, WireTwapHistoryEntry, WireTwapSliceFill, WireTwapState, WireUserFees,
        WireUserFill, WireUserRole, WireVaultDetails, WireVaultEquity, WireWsFundingItem,
        WsAllDexsClearinghouseStateData, WsDecodeResult, WsOpenOrdersData, WsOpenOrdersSub,
        WsSpotStateData, WsTwapStatesData, WsUserFillsData, WsUserFundingsData, WsUserLedgerData,
        WsUserSub, WsUserTwapHistoryData, WsUserTwapSliceFillsData, decode_ws_channel_checked,
        parse_opt_tx_hash, ws_filter_channel_and_user, ws_filter_open_orders,
        ws_filter_twap_states, ws_frame_targets_other_dex, ws_frame_targets_other_user,
    },
};

const UNIX_SECONDS_CUTOFF: i64 = 10_000_000_000;

type LedgerDedupKey = (
    UnixMillis,
    Option<EvmTxHash>,
    SmolStr,
    Option<SmolStr>,
    Option<Decimal>,
    Option<Decimal>,
    Option<HyperliquidTransferDirection>,
    Option<HyperliquidLedgerDetail>,
);

struct DexScopedUserSubState {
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
    st: &mut DexScopedUserSubState,
    producer: &StreamProducer<HyperliquidWalletUpdate>,
) {
    let data = match decode_ws_channel_checked::<WsOpenOrdersData>(text, &["openOrders"]) {
        WsDecodeResult::WrongChannel => return,
        WsDecodeResult::Malformed => {
            if !ws_frame_targets_other_user(text, st.addr)
                && !ws_frame_targets_other_dex(text, st.expected_dex.as_deref())
            {
                producer.mark_gap();
            }
            return;
        }
        WsDecodeResult::Decoded(d) => d,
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
        if let Ok(order) =
            convert_open_order(&catalog, &st.allowed, listing, frame_dex.clone(), item, 0)
        {
            orders.push(order);
        }
    }
    let _ = producer.try_push(HyperliquidWalletUpdate::OpenOrders {
        address: st.addr,
        dex: frame_dex,
        is_snapshot: true,
        orders,
    });
}

fn handle_twap_states_frame(
    text: &str,
    st: &mut DexScopedUserSubState,
    producer: &StreamProducer<HyperliquidWalletUpdate>,
) {
    let data = match decode_ws_channel_checked::<WsTwapStatesData>(text, &["twapStates"]) {
        WsDecodeResult::WrongChannel => return,
        WsDecodeResult::Malformed => {
            if !ws_frame_targets_other_user(text, st.addr)
                && !ws_frame_targets_other_dex(text, st.expected_dex.as_deref())
            {
                producer.mark_gap();
            }
            return;
        }
        WsDecodeResult::Decoded(d) => d,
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
    let states = convert_twap_states(
        &catalog,
        &st.allowed,
        st.addr,
        frame_dex.as_ref(),
        &data.states,
    );
    let _ = producer.try_push(HyperliquidWalletUpdate::TwapStates {
        address: st.addr,
        dex: frame_dex,
        states,
    });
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
            let catalog = self.catalog().load();
            Ok(convert_spot_state(&catalog, &raw))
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
            let (collateral_token_index, collateral_token) = catalog.dex_collateral(dex.as_deref());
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
                collateral_token_index,
                collateral_token,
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
                        out.push(convert_open_order(
                            &catalog,
                            &target_routes,
                            listing,
                            dex.clone(),
                            item,
                            0,
                        )?);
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
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidHistoricalOrder>, MarketError>> {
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
            self.client().debit_returned_items(raw.len());
            let truncated = raw.len() >= HYPERLIQUID_MAX_HISTORICAL_ORDERS;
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
            Ok(HyperliquidPage {
                items: out,
                truncated,
            })
        })
    }

    fn user_fills<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        aggregate_by_time: bool,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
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
            self.client().debit_returned_items(raw.len());
            let truncated = raw.len() >= HYPERLIQUID_MAX_PAGINATED_BATCH;
            Ok(HyperliquidPage {
                items: self.map_user_fills(address, &routes, &raw),
                truncated,
            })
        })
    }

    fn user_fills_by_time<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: UnixMillis,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidUserFill>, MarketError>> {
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
            let mut truncated = false;
            let mut raw_seen: AHashSet<(u64, u64, TradeSide, UnixMillis)> = AHashSet::new();
            let mut seen: AHashSet<(u64, u64, TradeSide, UnixMillis, ListingKey)> = AHashSet::new();

            for page_idx in 0..HYPERLIQUID_MAX_FILLS_PAGES_PER_CALL {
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
                self.client().debit_returned_items(raw.len());
                let batch_len = raw.len();
                let max_ts = raw.iter().map(|item| item.time.as_i64()).max();
                let mut raw_added = 0usize;
                for item in &raw {
                    if raw_seen.insert((item.tid, item.oid, item.side.into_trade_side(), item.time))
                    {
                        raw_added += 1;
                    }
                }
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
                if max_ts.is_none_or(|ts| ts <= cursor_start) {
                    truncated = true;
                }
                let Some(next_start) = advance_cursor(cursor_start, max_ts) else {
                    break;
                };
                if next_start > end_ms || (raw_added == 0 && max_ts.is_some_and(|ts| ts >= end_ms))
                {
                    break;
                }
                if page_idx + 1 >= HYPERLIQUID_MAX_FILLS_PAGES_PER_CALL {
                    truncated = true;
                    break;
                }
                cursor_start = next_start;
            }
            Ok(HyperliquidPage {
                items: out,
                truncated,
            })
        })
    }

    fn user_ledger<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
        start: UnixMillis,
        end: Option<UnixMillis>,
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidLedgerEvent>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            if let Some(end_ts) = end
                && start > end_ts
            {
                return Err(MarketError::InvalidRequest {
                    reason: SmolStr::new_static("user_ledger start exceeds end"),
                });
            }
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let end_ms = end.map(UnixMillis::as_i64);
            let mut cursor_start = start.as_i64();
            let mut out = Vec::new();
            let mut truncated = false;
            let mut seen_counts: AHashMap<LedgerDedupKey, usize> = AHashMap::new();
            let mut page_counts: AHashMap<LedgerDedupKey, usize> = AHashMap::new();

            for page_idx in 0..HYPERLIQUID_MAX_PAGINATION_PAGES {
                let raw: Vec<WireLedgerUpdate> = self
                    .client()
                    .post_info(
                        ctx,
                        &InfoUserLedgerReq {
                            kind: "userNonFundingLedgerUpdates",
                            user: user.as_str(),
                            start_time: cursor_start,
                            end_time: end_ms,
                        },
                        WEIGHT_HEAVY,
                        &cancel,
                    )
                    .await?;
                self.client().debit_returned_items(raw.len());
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
                if batch_len < HYPERLIQUID_MAX_LEDGER_PAGE_BATCH {
                    break;
                }
                if max_ts.is_none_or(|ts| ts <= cursor_start) {
                    truncated = true;
                }
                if page_idx + 1 >= HYPERLIQUID_MAX_PAGINATION_PAGES {
                    truncated = true;
                    break;
                }
                let Some(next_start) = advance_cursor(cursor_start, max_ts) else {
                    break;
                };
                if end_ms.is_some_and(|hi| next_start > hi) {
                    break;
                }
                cursor_start = next_start;
            }
            Ok(HyperliquidPage {
                items: out,
                truncated,
            })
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
    ) -> BoxFuture<'a, Result<HyperliquidPage<HyperliquidFundingEvent>, MarketError>> {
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
            let mut truncated = false;
            let mut seen: AHashSet<(UnixMillis, Option<EvmTxHash>, ListingKey, Decimal)> =
                AHashSet::new();

            for page_idx in 0..HYPERLIQUID_MAX_PAGINATION_PAGES {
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
                self.client().debit_returned_items(raw.len());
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
                if batch_len < HYPERLIQUID_MAX_LEDGER_PAGE_BATCH {
                    break;
                }
                if max_ts.is_none_or(|ts| ts <= cursor_start) {
                    truncated = true;
                }
                if page_idx + 1 >= HYPERLIQUID_MAX_PAGINATION_PAGES {
                    truncated = true;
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
            Ok(HyperliquidPage {
                items: out,
                truncated,
            })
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
                    WEIGHT_HEAVY,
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
            self.client().debit_returned_items(raw.len());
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

    fn user_abstraction<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserAbstraction, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: SmolStr = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "userAbstraction",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(parse_user_abstraction(raw.as_str()))
        })
    }

    fn borrow_lend_user_state<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidBorrowLendUserState, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireBorrowLendUserState = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "borrowLendUserState",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let catalog = self.catalog().load();
            let tokens = raw
                .token_to_state
                .into_iter()
                .map(|(token_index, entry)| {
                    let asset = resolve_token_asset(&catalog, &[], token_index);
                    HyperliquidBorrowLendTokenState {
                        token_index,
                        asset,
                        borrow: HyperliquidBorrowLendAmount {
                            basis: entry.borrow.basis.0,
                            value: entry.borrow.value.0,
                        },
                        supply: HyperliquidBorrowLendAmount {
                            basis: entry.supply.basis.0,
                            value: entry.supply.value.0,
                        },
                    }
                })
                .collect();
            Ok(HyperliquidBorrowLendUserState {
                tokens,
                health: parse_borrow_lend_health(raw.health.as_str()),
                health_factor: raw.health_factor.map(|v| v.0),
            })
        })
    }

    fn delegator_summary<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidDelegatorSummary, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireDelegatorSummary = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "delegatorSummary",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(HyperliquidDelegatorSummary {
                delegated: raw.delegated.0,
                undelegated: raw.undelegated.0,
                total_pending_withdrawal: raw.total_pending_withdrawal.0,
                pending_withdrawals_count: raw.n_pending_withdrawals,
            })
        })
    }

    fn delegations<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidDelegation>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireDelegation> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "delegations",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let mut out = Vec::with_capacity(raw.len());
            for item in raw {
                let validator = EvmAddress::parse_case_insensitive(item.validator.as_str())
                    .map_err(|_| MarketError::Protocol {
                        reason: SmolStr::new_static("invalid validator address in delegations"),
                    })?;
                out.push(HyperliquidDelegation {
                    validator,
                    amount: item.amount.0,
                    locked_until: item.locked_until_timestamp,
                });
            }
            Ok(out)
        })
    }

    fn delegator_rewards<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidDelegatorReward>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Vec<WireDelegatorReward> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "delegatorRewards",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            self.client().debit_returned_items(raw.len());
            Ok(raw
                .into_iter()
                .map(|item| HyperliquidDelegatorReward {
                    timestamp: item.time,
                    source: parse_delegator_reward_source(item.source.as_str()),
                    total_amount: item.total_amount.0,
                })
                .collect())
        })
    }

    fn vault_details<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        vault_address: EvmAddress,
    ) -> BoxFuture<'a, Result<Option<Arc<HyperliquidVaultDetails>>, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            self.vault_details_cache()
                .get_or_fetch(self.client_arc(), ctx, vault_address, &cancel)
                .await
        })
    }

    fn sub_accounts<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<Vec<HyperliquidSubAccount>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: Option<Vec<WireSubAccount>> = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "subAccounts",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            let Some(entries) = raw else {
                return Ok(Vec::new());
            };
            let catalog = self.catalog().load();
            let (collateral_token_index, collateral_token) = catalog.dex_collateral(None);
            let mut out = Vec::with_capacity(entries.len());
            for sub in &entries {
                let sub_account_user = EvmAddress::parse_case_insensitive(
                    sub.sub_account_user.as_str(),
                )
                .map_err(|_| MarketError::Protocol {
                    reason: SmolStr::new_static("invalid subAccountUser address in subAccounts"),
                })?;
                let master =
                    EvmAddress::parse_case_insensitive(sub.master.as_str()).map_err(|_| {
                        MarketError::Protocol {
                            reason: SmolStr::new_static("invalid master address in subAccounts"),
                        }
                    })?;
                let (
                    margin_summary,
                    cross_margin_summary,
                    cross_maintenance_margin_used,
                    withdrawable,
                    positions,
                ) = convert_clearinghouse_parts(&sub.clearinghouse_state, None, |coin| {
                    catalog.resolve_listing_for_coin(coin, &routes)
                });
                let clearinghouse_state = HyperliquidPerpetualState {
                    collateral_token_index,
                    collateral_token: collateral_token.clone(),
                    margin_summary,
                    cross_margin_summary,
                    cross_maintenance_margin_used,
                    withdrawable,
                    positions,
                    dex_states: Vec::new(),
                };
                let spot_state = convert_spot_state(&catalog, &sub.spot_state);
                out.push(HyperliquidSubAccount {
                    name: sub.name.clone(),
                    sub_account_user,
                    master,
                    clearinghouse_state,
                    spot_state,
                });
            }
            Ok(out)
        })
    }

    fn user_role<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserRole, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            self.user_role_cache()
                .get_or_fetch(self.client_arc(), ctx, address, &cancel)
                .await
        })
    }

    fn user_fees<'a>(
        &'a self,
        ctx: &'a VenueContext,
        route: VenueRoute,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<HyperliquidUserFees, MarketError>> {
        Box::pin(async move {
            let _ = parse_route(&route)?;
            let cancel = ctx.transport.lifecycle().token();
            let user = address.to_hex();
            let raw: WireUserFees = self
                .client()
                .post_info(
                    ctx,
                    &InfoUserReq {
                        kind: "userFees",
                        user: user.as_str(),
                        dex: None,
                    },
                    WEIGHT_HEAVY,
                    &cancel,
                )
                .await?;
            Ok(convert_user_fees(&raw))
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
                        let data = match decode_ws_channel_checked::<WsAllDexsClearinghouseStateData>(
                            text,
                            &["allDexsClearinghouseState"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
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
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, address),
                    noop_gap,
                    |text, (cat, addr), producer| {
                        let data = match decode_ws_channel_checked::<WsSpotStateData>(
                            text,
                            &["spotState"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
                        };
                        if data
                            .user
                            .as_deref()
                            .is_some_and(|raw| !addresses_match(raw, *addr))
                        {
                            return;
                        }
                        let guard = cat.load();
                        let state = if let Some(spot_state) = data.spot_state.as_ref() {
                            convert_spot_state(&guard, spot_state)
                        } else if let Some(balances) = data.balances {
                            let flat = WireSpotClearinghouseState {
                                balances,
                                portfolio_margin_enabled: data.portfolio_margin_enabled,
                                portfolio_margin_ratio: data.portfolio_margin_ratio,
                                token_to_available_after_maintenance: data
                                    .token_to_available_after_maintenance,
                            };
                            convert_spot_state(&guard, &flat)
                        } else {
                            producer.mark_gap();
                            return;
                        };
                        let _ = producer.try_push(HyperliquidWalletUpdate::SpotState {
                            address: *addr,
                            state: Box::new(state),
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
                let state = DexScopedUserSubState {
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
                .subscribe_ws_multi(ctx, multi_entries, noop_gap, handle_open_orders_frame)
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
                        let data = match decode_ws_channel_checked::<WsUserFillsData>(
                            text,
                            &["userFills"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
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
                        let data = match decode_ws_channel_checked::<WsUserLedgerData>(
                            text,
                            &["userNonFundingLedgerUpdates"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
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
                        let data = match decode_ws_channel_checked::<WsUserFundingsData>(
                            text,
                            &["userFundings"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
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
                        let data = match decode_ws_channel_checked::<WsUserTwapSliceFillsData>(
                            text,
                            &["userTwapSliceFills"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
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

    fn subscribe_twap_states<'a>(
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
                        "subscribe_twap_states requires spot or perp route",
                    ),
                });
            }
            let user = address.to_hex();
            let mut entries = Vec::with_capacity(targets.len());
            for (target_dex, target_routes) in targets {
                let filter_user = user.clone();
                let filter_dex = target_dex.clone();
                let filter: WsMessageFilter = Arc::new(move |msg: &WsMessage| match msg {
                    WsMessage::Text(text) => ws_filter_twap_states(
                        text.as_str(),
                        filter_user.as_str(),
                        filter_dex.as_deref(),
                    ),
                    _ => false,
                });
                let state = DexScopedUserSubState {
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
                    kind: "twapStates",
                    user: user.as_str(),
                    dex: dex_ref.as_deref(),
                };
                return self
                    .client()
                    .subscribe_ws(ctx, sub, filter, state, noop_gap, handle_twap_states_frame)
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
                            kind: "twapStates",
                            user: user.as_str(),
                            dex: dex_opt.as_deref(),
                        },
                        filter,
                        state,
                    )
                })
                .collect();
            self.client()
                .subscribe_ws_multi(ctx, multi_entries, noop_gap, handle_twap_states_frame)
                .await
        })
    }

    fn subscribe_user_twap_history<'a>(
        &'a self,
        ctx: &'a VenueContext,
        routes: Vec<VenueRoute>,
        address: EvmAddress,
    ) -> BoxFuture<'a, Result<DataStream<HyperliquidWalletUpdate>, MarketError>> {
        Box::pin(async move {
            validate_routes(&routes)?;
            let user = address.to_hex();
            let sub = WsUserSub {
                kind: "userTwapHistory",
                user: user.as_str(),
            };
            let filter = user_ws_filter(&["userTwapHistory"], user.clone(), false);
            let catalog = Arc::clone(self.catalog());
            self.client()
                .subscribe_ws(
                    ctx,
                    sub,
                    filter,
                    (catalog, routes, address),
                    noop_gap,
                    |text, (cat, allowed, addr), producer| {
                        let data = match decode_ws_channel_checked::<WsUserTwapHistoryData>(
                            text,
                            &["userTwapHistory"],
                        ) {
                            WsDecodeResult::WrongChannel => return,
                            WsDecodeResult::Malformed => {
                                if !ws_frame_targets_other_user(text, *addr) {
                                    producer.mark_gap();
                                }
                                return;
                            }
                            WsDecodeResult::Decoded(d) => d,
                        };
                        if !addresses_match(data.user.as_str(), *addr) {
                            return;
                        }
                        let guard = cat.load();
                        let history = convert_twap_history(&guard, allowed, *addr, &data.history);
                        if data.is_snapshot || !history.is_empty() {
                            let _ = producer.try_push(HyperliquidWalletUpdate::UserTwapHistory {
                                is_snapshot: data.is_snapshot,
                                history,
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
            self.fast_ctx_hub()
                .subscribe(self.client_arc(), self.catalog(), ctx, routes)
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
        ev.detail.clone(),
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

pub(crate) fn apply_patch_field(slot: &mut Option<Decimal>, field: PatchField) {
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

fn parse_time_in_force(raw: Option<&SmolStr>) -> Option<HyperliquidTimeInForce> {
    match raw.map(SmolStr::as_str) {
        Some("Gtc") => Some(HyperliquidTimeInForce::Gtc),
        Some("Ioc") => Some(HyperliquidTimeInForce::Ioc),
        Some("Alo") => Some(HyperliquidTimeInForce::Alo),
        Some("FrontendMarket") => Some(HyperliquidTimeInForce::FrontendMarket),
        Some("LiquidationMarket") => Some(HyperliquidTimeInForce::LiquidationMarket),
        _ => None,
    }
}

fn clean_trigger_condition(raw: Option<&SmolStr>) -> Option<SmolStr> {
    let text = raw?;
    if text.is_empty() || text.eq_ignore_ascii_case("N/A") {
        None
    } else {
        Some(text.clone())
    }
}

fn clean_non_empty(raw: Option<&SmolStr>) -> Option<SmolStr> {
    raw.filter(|s| !s.is_empty()).cloned()
}

fn convert_open_order(
    catalog: &CatalogIndex,
    allowed: &[VenueRoute],
    listing: ListingKey,
    dex: Option<SmolStr>,
    raw: &WireOpenOrder,
    depth: usize,
) -> Result<HyperliquidOpenOrder, MarketError> {
    let mut children = Vec::new();
    if depth < HYPERLIQUID_MAX_ORDER_CHILDREN_DEPTH && !raw.children.is_empty() {
        children.reserve(raw.children.len());
        for child in &raw.children {
            let child_listing =
                resolve_order_listing(catalog, child.coin.as_str(), dex.as_deref(), allowed)
                    .unwrap_or_else(|| listing.clone());
            children.push(convert_open_order(
                catalog,
                allowed,
                child_listing,
                dex.clone(),
                child,
                depth + 1,
            )?);
        }
    }
    Ok(HyperliquidOpenOrder {
        listing,
        dex,
        order_id: raw.oid,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        orig_quantity: raw.orig_sz.map(|v| v.0),
        price: raw.limit_px.0,
        kind: parse_order_kind(raw.order_type.as_ref(), raw.trigger_px)?,
        tif: parse_time_in_force(raw.tif.as_ref()),
        trigger_condition: clean_trigger_condition(raw.trigger_condition.as_ref()),
        cloid: clean_non_empty(raw.cloid.as_ref()),
        reduce_only: raw.reduce_only,
        is_trigger: raw.is_trigger,
        is_position_tpsl: raw.is_position_tpsl,
        timestamp: raw.timestamp,
        children,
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
        tif: parse_time_in_force(entry.order.tif.as_ref()),
        trigger_condition: clean_trigger_condition(entry.order.trigger_condition.as_ref()),
        cloid: clean_non_empty(entry.order.cloid.as_ref()),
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

fn convert_fill_liquidation(raw: &WireFillLiquidation) -> HyperliquidFillLiquidation {
    let method = match raw.method.as_deref() {
        Some("market") => HyperliquidLiquidationMethod::Market,
        Some("backstop") => HyperliquidLiquidationMethod::Backstop,
        _ => HyperliquidLiquidationMethod::Other,
    };
    HyperliquidFillLiquidation {
        liquidated_user: raw
            .liquidated_user
            .as_deref()
            .and_then(|s| EvmAddress::parse_case_insensitive(s).ok()),
        mark_price: raw.mark_px.map(|v| v.0),
        method,
    }
}

pub(crate) fn convert_user_fill(
    address: EvmAddress,
    listing: ListingKey,
    raw: &WireUserFill,
) -> HyperliquidUserFill {
    HyperliquidUserFill {
        address,
        listing,
        tid: raw.tid,
        oid: raw.oid,
        hash: raw.hash.as_deref().and_then(parse_opt_tx_hash),
        timestamp: raw.time,
        side: raw.side.into_trade_side(),
        quantity: raw.sz.0,
        price: raw.px.0,
        start_position: raw.start_position.0,
        closed_pnl: raw.closed_pnl.0,
        fee: raw.fee.0,
        fee_token: raw.fee_token.clone(),
        builder_fee: raw.builder_fee.map(|v| v.0),
        twap_id: raw.twap_id,
        crossed: raw.crossed,
        liquidation: raw.liquidation.as_ref().map(convert_fill_liquidation),
        direction: raw.dir.as_deref().and_then(parse_fill_direction),
    }
}

fn resolve_token_asset(
    catalog: &CatalogIndex,
    balances: &[WireSpotBalance],
    token_index: u32,
) -> SmolStr {
    if let Some(bal) = balances.iter().find(|b| b.token == Some(token_index)) {
        return bal.coin.clone();
    }
    if let Some(name) = catalog.token_name(token_index) {
        return name;
    }
    if token_index == 0 {
        SmolStr::new_static("USDC")
    } else {
        format_smolstr!("TOKEN#{token_index}")
    }
}

fn convert_spot_state(
    catalog: &CatalogIndex,
    raw: &WireSpotClearinghouseState,
) -> HyperliquidSpotState {
    let balances = raw
        .balances
        .iter()
        .map(|bal| HyperliquidSpotBalance {
            asset: bal.coin.clone(),
            token_index: bal.token,
            total: bal.total.0,
            hold: bal.hold.0,
            entry_ntl: bal.entry_ntl.map(|v| v.0),
        })
        .collect();
    let available_after_maintenance = raw
        .token_to_available_after_maintenance
        .iter()
        .map(|&(token_index, available)| HyperliquidTokenAvailability {
            token_index,
            asset: resolve_token_asset(catalog, &raw.balances, token_index),
            available: available.0,
        })
        .collect();
    HyperliquidSpotState {
        balances,
        portfolio_margin_enabled: raw.portfolio_margin_enabled,
        portfolio_margin_ratio: raw.portfolio_margin_ratio.map(|v| v.0),
        available_after_maintenance,
    }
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
        raw_usd: raw.raw_usd.map(|v| v.0),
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
        let funding_all_time = pos
            .cum_funding
            .as_ref()
            .and_then(|cf| cf.all_time)
            .map(|v| v.0);
        let funding_since_open = pos
            .cum_funding
            .as_ref()
            .map(|cf| cf.since_open.0)
            .unwrap_or(Decimal::ZERO);
        let funding_since_change = pos
            .cum_funding
            .as_ref()
            .and_then(|cf| cf.since_change)
            .map(|v| v.0);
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
            funding_all_time,
            funding_since_open,
            funding_since_change,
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
    let core_allowed = [core_route];
    let (core_col_idx, core_col_name) = catalog.dex_collateral(None);
    let mut root = HyperliquidPerpetualState {
        collateral_token_index: core_col_idx,
        collateral_token: core_col_name,
        ..HyperliquidPerpetualState::default()
    };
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
                catalog.resolve_listing_for_coin(coin, &core_allowed)
            });
            root.margin_summary = margin_summary;
            root.cross_margin_summary = cross_margin_summary;
            root.cross_maintenance_margin_used = cross_maintenance_margin_used;
            root.withdrawable = withdrawable;
            if root.positions.is_empty() {
                root.positions = positions;
            } else {
                root.positions.extend(positions);
            }
        } else {
            let dex_route = VenueRoute::new(
                VenueId::Hyperliquid,
                format_smolstr!("{HYPERLIQUID_PERP_DEX_PREFIX}{dex_name}"),
            );
            let dex_is_allowed = allowed.contains(&dex_route);
            let dex_allowed = [dex_route];
            let dex_some = Some(dex_name.clone());
            let (dex_col_idx, dex_col_name) = catalog.dex_collateral(Some(dex_name.as_str()));
            let (
                margin_summary,
                cross_margin_summary,
                cross_maintenance_margin_used,
                withdrawable,
                positions,
            ) = convert_clearinghouse_parts(raw_state, dex_some.as_ref(), |coin| {
                if !dex_is_allowed {
                    return None;
                }
                if !coin.contains(':') {
                    let prefixed = format_smolstr!("{dex_name}:{coin}");
                    if let Some(key) =
                        catalog.resolve_listing_for_coin(prefixed.as_str(), &dex_allowed)
                    {
                        return Some(key);
                    }
                }
                catalog.resolve_listing_for_coin(coin, &dex_allowed)
            });
            root.positions.extend(positions.iter().cloned());
            root.dex_states.push(HyperliquidDexClearinghouseState {
                dex: dex_name.clone(),
                collateral_token_index: dex_col_idx,
                collateral_token: dex_col_name,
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
        hash: item.hash.as_deref().and_then(parse_opt_tx_hash),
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
                hash: hash.as_deref().and_then(parse_opt_tx_hash),
                usdc: usdc.0,
                position_size: szi.0,
                funding_rate: funding_rate.0,
            })
        }
    }
}

fn build_ledger_detail(d: &WireLedgerDelta) -> Option<HyperliquidLedgerDetail> {
    match d.kind.as_str() {
        "liquidation" => {
            let leverage_mode = d.leverage_type.as_deref().and_then(|lt| {
                if lt.eq_ignore_ascii_case("cross") {
                    Some(HyperliquidMarginMode::Cross)
                } else if lt.eq_ignore_ascii_case("isolated") {
                    Some(HyperliquidMarginMode::Isolated)
                } else {
                    None
                }
            });
            let positions = d
                .liquidated_positions
                .iter()
                .map(|p| HyperliquidLiquidatedPosition {
                    coin: p.coin.clone(),
                    size: p.szi.0,
                })
                .collect();
            Some(HyperliquidLedgerDetail::Liquidation {
                leverage_mode,
                account_value: d.account_value.map(|v| v.0),
                liquidated_ntl_pos: d.liquidated_ntl_pos.map(|v| v.0),
                positions,
            })
        }
        "borrowLend" => Some(HyperliquidLedgerDetail::BorrowLend {
            operation: d.operation.clone(),
            interest_amount: d.interest_amount.map(|v| v.0),
        }),
        "cStakingTransfer" => d
            .is_deposit
            .map(|is_deposit| HyperliquidLedgerDetail::StakingTransfer { is_deposit }),
        "vaultDeposit"
        | "vaultWithdraw"
        | "vaultCreate"
        | "vaultDistribution"
        | "vaultLeaderCommission" => Some(HyperliquidLedgerDetail::Vault {
            vault: d
                .vault
                .as_deref()
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok()),
            commission: d.commission.map(|v| v.0),
        }),
        _ if d.vault.is_some() => Some(HyperliquidLedgerDetail::Vault {
            vault: d
                .vault
                .as_deref()
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok()),
            commission: d.commission.map(|v| v.0),
        }),
        "send"
        | "spotTransfer"
        | "internalTransfer"
        | "subAccountTransfer"
        | "subAccountSpotTransfer"
        | "withdraw"
        | "deposit"
        | "usdTransfer" => {
            let source = d
                .user
                .as_deref()
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok());
            let destination = d
                .destination
                .as_deref()
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok());
            let fee = d.fee.map(|v| v.0);
            if source.is_some() || destination.is_some() || fee.is_some() {
                Some(HyperliquidLedgerDetail::Transfer {
                    source,
                    destination,
                    fee,
                })
            } else {
                None
            }
        }
        _ => None,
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
        let detail = build_ledger_detail(d);

        out.push(HyperliquidLedgerEvent {
            address,
            hash: item.hash.as_deref().and_then(parse_opt_tx_hash),
            kind: d.kind.clone(),
            asset,
            amount,
            value,
            transfer_direction,
            timestamp: item.time,
            detail,
        });
    }
    out
}

pub(crate) fn derive_transfer_direction(
    address: EvmAddress,
    d: &WireLedgerDelta,
) -> Option<HyperliquidTransferDirection> {
    if matches!(d.kind.as_str(), "liquidation" | "borrowLend") {
        return None;
    }
    if d.kind.as_str() == "cStakingTransfer" {
        return d.is_deposit.map(|is_dep| {
            if is_dep {
                HyperliquidTransferDirection::Outgoing
            } else {
                HyperliquidTransferDirection::Incoming
            }
        });
    }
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

fn parse_user_abstraction(raw: &str) -> HyperliquidUserAbstraction {
    match raw {
        "default" => HyperliquidUserAbstraction::Default,
        "disabled" => HyperliquidUserAbstraction::Disabled,
        "unifiedAccount" => HyperliquidUserAbstraction::UnifiedAccount,
        "portfolioMargin" => HyperliquidUserAbstraction::PortfolioMargin,
        "dexAbstraction" => HyperliquidUserAbstraction::DexAbstraction,
        _ => HyperliquidUserAbstraction::Unknown,
    }
}

fn parse_borrow_lend_health(raw: &str) -> HyperliquidBorrowLendHealth {
    match raw {
        "healthy" => HyperliquidBorrowLendHealth::Healthy,
        "atRisk" => HyperliquidBorrowLendHealth::AtRisk,
        "marketLiquidatable" | "liquidatable" => HyperliquidBorrowLendHealth::MarketLiquidatable,
        "backstopLiquidatable" => HyperliquidBorrowLendHealth::BackstopLiquidatable,
        _ => HyperliquidBorrowLendHealth::Unknown,
    }
}

fn parse_delegator_reward_source(raw: &str) -> HyperliquidDelegatorRewardSource {
    match raw {
        "delegation" => HyperliquidDelegatorRewardSource::Delegation,
        "commission" => HyperliquidDelegatorRewardSource::Commission,
        _ => HyperliquidDelegatorRewardSource::Other,
    }
}

pub(crate) fn convert_vault_details(
    raw: &WireVaultDetails,
) -> Result<HyperliquidVaultDetails, MarketError> {
    let vault_address =
        EvmAddress::parse_case_insensitive(raw.vault_address.as_str()).map_err(|_| {
            MarketError::Protocol {
                reason: SmolStr::new_static("invalid vaultAddress in vaultDetails"),
            }
        })?;
    let leader = EvmAddress::parse_case_insensitive(raw.leader.as_str()).map_err(|_| {
        MarketError::Protocol {
            reason: SmolStr::new_static("invalid leader address in vaultDetails"),
        }
    })?;
    let relationship = match raw.relationship.as_ref() {
        None => HyperliquidVaultRelationship::Normal,
        Some(rel) => match rel.kind.as_str() {
            "normal" => HyperliquidVaultRelationship::Normal,
            "parent" => {
                let mut child_addresses = Vec::new();
                if let Some(data) = rel.data.as_ref() {
                    child_addresses.reserve(data.child_addresses.len());
                    for raw_child in &data.child_addresses {
                        if let Ok(addr) = EvmAddress::parse_case_insensitive(raw_child.as_str()) {
                            child_addresses.push(addr);
                        }
                    }
                }
                HyperliquidVaultRelationship::Parent { child_addresses }
            }
            "child" => match rel
                .data
                .as_ref()
                .and_then(|d| d.parent.as_deref())
                .and_then(|p| EvmAddress::parse_case_insensitive(p).ok())
            {
                Some(parent) => HyperliquidVaultRelationship::Child { parent },
                None => HyperliquidVaultRelationship::Unknown,
            },
            _ => HyperliquidVaultRelationship::Unknown,
        },
    };
    Ok(HyperliquidVaultDetails {
        vault_address,
        name: raw.name.clone(),
        leader,
        description: raw.description.clone(),
        apr: raw.apr.0,
        leader_fraction: raw.leader_fraction.0,
        leader_commission: raw.leader_commission.0,
        max_distributable: raw.max_distributable.0,
        max_withdrawable: raw.max_withdrawable.0,
        tvl: raw.tvl,
        follower_count: raw.follower_count,
        is_closed: raw.is_closed,
        allow_deposits: raw.allow_deposits,
        always_close_on_withdraw: raw.always_close_on_withdraw,
        relationship,
    })
}

pub(crate) fn convert_user_role(raw: &WireUserRole) -> Result<HyperliquidUserRole, MarketError> {
    match raw.role.as_str() {
        "user" => Ok(HyperliquidUserRole::User),
        "vault" => Ok(HyperliquidUserRole::Vault),
        "missing" => Ok(HyperliquidUserRole::Missing),
        "subAccount" => {
            let master_str = raw
                .data
                .as_ref()
                .and_then(|d| d.master.as_deref())
                .ok_or_else(|| MarketError::Protocol {
                    reason: SmolStr::new_static("subAccount userRole missing data.master"),
                })?;
            let master = EvmAddress::parse_case_insensitive(master_str).map_err(|_| {
                MarketError::Protocol {
                    reason: SmolStr::new_static("invalid master address in userRole"),
                }
            })?;
            Ok(HyperliquidUserRole::SubAccount { master })
        }
        "agent" => {
            let user_str = raw
                .data
                .as_ref()
                .and_then(|d| d.user.as_deref())
                .ok_or_else(|| MarketError::Protocol {
                    reason: SmolStr::new_static("agent userRole missing data.user"),
                })?;
            let user = EvmAddress::parse_case_insensitive(user_str).map_err(|_| {
                MarketError::Protocol {
                    reason: SmolStr::new_static("invalid user address in userRole"),
                }
            })?;
            Ok(HyperliquidUserRole::Agent { user })
        }
        _ => Ok(HyperliquidUserRole::Unknown),
    }
}

fn parse_ymd_u32(raw: &str) -> u32 {
    let bytes = raw.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return 0;
    }
    let y = u32::from(bytes[0] - b'0') * 1000
        + u32::from(bytes[1] - b'0') * 100
        + u32::from(bytes[2] - b'0') * 10
        + u32::from(bytes[3] - b'0');
    let m = u32::from(bytes[5] - b'0') * 10 + u32::from(bytes[6] - b'0');
    let d = u32::from(bytes[8] - b'0') * 10 + u32::from(bytes[9] - b'0');
    y * 10_000 + m * 100 + d
}

fn convert_user_fees(raw: &WireUserFees) -> HyperliquidUserFees {
    let mut daily_user_volume = Vec::with_capacity(raw.daily_user_vlm.len());
    let mut volume_14d = Decimal::ZERO;
    let mut maker_volume_14d = Decimal::ZERO;
    for day in &raw.daily_user_vlm {
        let user_cross = day.user_cross.0;
        let user_add = day.user_add.0;
        volume_14d += user_cross + user_add;
        maker_volume_14d += user_add;
        daily_user_volume.push(HyperliquidDailyUserVolume {
            date_ymd: parse_ymd_u32(day.date.as_str()),
            user_cross,
            user_add,
            exchange: day.exchange.0,
        });
    }
    let mut vip_tier = 0u8;
    if let Some(schedule) = raw.fee_schedule.as_ref() {
        for (idx, tier) in schedule.tiers.vip.iter().enumerate() {
            if volume_14d >= tier.ntl_cutoff.0 {
                vip_tier = u8::try_from(idx + 1).unwrap_or(u8::MAX);
            }
        }
    }
    let active_staking_discount =
        raw.active_staking_discount
            .as_ref()
            .map(|sd| HyperliquidStakingDiscount {
                bps_of_max_supply: sd.bps_of_max_supply.0,
                discount: sd.discount.0,
            });
    let staking_link = raw
        .staking_link
        .as_ref()
        .and_then(|link| match link.kind.as_str() {
            "tradingUser" => link
                .staking_user
                .as_deref()
                .or(link.peer.as_deref())
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok())
                .map(|staking_user| HyperliquidStakingLink::TradingUser { staking_user }),
            "stakingUser" => link
                .trading_user
                .as_deref()
                .or(link.peer.as_deref())
                .and_then(|s| EvmAddress::parse_case_insensitive(s).ok())
                .map(|trading_user| HyperliquidStakingLink::StakingUser { trading_user }),
            _ => None,
        });
    HyperliquidUserFees {
        user_cross_rate: raw.user_cross_rate.map(|v| v.0).unwrap_or(Decimal::ZERO),
        user_add_rate: raw.user_add_rate.map(|v| v.0).unwrap_or(Decimal::ZERO),
        user_spot_cross_rate: raw
            .user_spot_cross_rate
            .map(|v| v.0)
            .unwrap_or(Decimal::ZERO),
        user_spot_add_rate: raw.user_spot_add_rate.map(|v| v.0).unwrap_or(Decimal::ZERO),
        active_referral_discount: raw
            .active_referral_discount
            .map(|v| v.0)
            .unwrap_or(Decimal::ZERO),
        active_staking_discount,
        staking_link,
        volume_14d,
        maker_volume_14d,
        vip_tier,
        daily_user_volume,
    }
}

pub(crate) fn convert_twap_states(
    catalog: &CatalogIndex,
    allowed: &[VenueRoute],
    default_addr: EvmAddress,
    dex: Option<&SmolStr>,
    raw: &[(u64, WireTwapState)],
) -> Vec<HyperliquidTwapState> {
    let mut out = Vec::with_capacity(raw.len());
    for (twap_id, state) in raw {
        let Some(listing) = resolve_order_listing(
            catalog,
            state.coin.as_str(),
            dex.map(SmolStr::as_str),
            allowed,
        ) else {
            continue;
        };
        let address =
            EvmAddress::parse_case_insensitive(state.user.as_str()).unwrap_or(default_addr);
        out.push(HyperliquidTwapState {
            twap_id: *twap_id,
            listing,
            dex: dex.cloned(),
            address,
            side: state.side.into_trade_side(),
            size: state.sz.0,
            executed_size: state.executed_sz.0,
            executed_notional: state.executed_ntl.0,
            minutes: state.minutes,
            reduce_only: state.reduce_only,
            randomize: state.randomize,
            timestamp: state.timestamp,
        });
    }
    out
}

fn parse_twap_status_kind(raw: &str) -> HyperliquidTwapStatusKind {
    match raw {
        "activated" => HyperliquidTwapStatusKind::Activated,
        "terminated" => HyperliquidTwapStatusKind::Terminated,
        "finished" => HyperliquidTwapStatusKind::Finished,
        "waitingForTrigger" => HyperliquidTwapStatusKind::WaitingForTrigger,
        "stopped" => HyperliquidTwapStatusKind::Stopped,
        "error" => HyperliquidTwapStatusKind::Error,
        _ => HyperliquidTwapStatusKind::Unknown,
    }
}

fn normalize_twap_history_timestamp(raw: i64) -> UnixMillis {
    if (0..UNIX_SECONDS_CUTOFF).contains(&raw) {
        UnixMillis::from_secs(raw).unwrap_or(UnixMillis::ZERO)
    } else {
        UnixMillis::new(raw).unwrap_or(UnixMillis::ZERO)
    }
}

fn convert_twap_history(
    catalog: &CatalogIndex,
    allowed: &[VenueRoute],
    default_addr: EvmAddress,
    raw: &[WireTwapHistoryEntry],
) -> Vec<HyperliquidTwapHistoryEntry> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some(listing) = catalog.resolve_listing_for_coin(entry.state.coin.as_str(), allowed)
        else {
            continue;
        };
        let address =
            EvmAddress::parse_case_insensitive(entry.state.user.as_str()).unwrap_or(default_addr);
        out.push(HyperliquidTwapHistoryEntry {
            timestamp: normalize_twap_history_timestamp(entry.time),
            status: parse_twap_status_kind(entry.status.status.as_str()),
            status_description: clean_non_empty(entry.status.description.as_ref()),
            listing,
            address,
            side: entry.state.side.into_trade_side(),
            size: entry.state.sz.0,
            executed_size: entry.state.executed_sz.0,
            executed_notional: entry.state.executed_ntl.0,
            minutes: entry.state.minutes,
            reduce_only: entry.state.reduce_only,
            randomize: entry.state.randomize,
            started_at: entry.state.timestamp,
        });
    }
    out
}
