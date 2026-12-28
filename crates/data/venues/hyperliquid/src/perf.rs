use std::sync::Arc;

use ahash::AHashMap;
use data_core::{address::EvmAddress, decimal::Decimal};
use market_model::{
    hyperliquid::{
        HyperliquidAssetContext, HyperliquidPerpetualState, HyperliquidTwapState,
        HyperliquidUserFill,
    },
    market::{MarketTrade, OrderBookLevel},
    venue::VenueRoute,
};
use smol_str::SmolStr;

use crate::{
    catalog::{CatalogIndex, build_catalog_from_wire, convert_book_parts, convert_trade},
    config::HYPERLIQUID_MAX_FAST_CTX_BYTES,
    wallet::{
        apply_patch_field, convert_all_dexs_clearinghouse_state, convert_twap_states,
        convert_user_fill,
    },
    wallet_cache::CachedFastEntry,
    wire::{
        FastAssetCtxDecoder, PatchField, WireL2Book, WireOutcomeMeta, WireOutcomeTemplates,
        WirePerpMeta, WireSpotMeta, WireTrade, WireUserFill, WsAllDexsClearinghouseStateData,
        WsTwapStatesData, decode_ws_channel, decode_ws_channel_borrowed_str,
        ws_filter_channel_and_coin,
    },
};

pub struct BenchCatalog {
    index: Arc<CatalogIndex>,
}

pub struct BenchFastCtxRunner {
    decoder: FastAssetCtxDecoder,
    cache: AHashMap<SmolStr, (Option<Decimal>, Option<Decimal>)>,
    gated_cache: AHashMap<SmolStr, CachedFastEntry>,
}

impl Default for BenchFastCtxRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl BenchFastCtxRunner {
    pub fn new() -> Self {
        Self {
            decoder: FastAssetCtxDecoder::default(),
            cache: AHashMap::with_capacity(512),
            gated_cache: AHashMap::with_capacity(512),
        }
    }

    pub fn apply_ws_frame(&mut self, frame: &str) -> usize {
        let Some(encoded) = decode_ws_channel_borrowed_str(frame, &["fastAssetCtxs"]) else {
            return 0;
        };
        let mut applied = 0usize;
        let cache = &mut self.cache;
        let _ = self.decoder.decode_each(
            encoded.as_ref(),
            HYPERLIQUID_MAX_FAST_CTX_BYTES,
            |coin, patch| {
                let entry = if let Some(slot) = cache.get_mut(coin) {
                    slot
                } else {
                    cache.entry(SmolStr::new(coin)).or_insert((None, None))
                };
                match patch.mark_px {
                    PatchField::Absent | PatchField::Invalid => {}
                    PatchField::Null => entry.0 = None,
                    PatchField::Value(d) => entry.0 = Some(d),
                }
                match patch.mid_px {
                    PatchField::Absent | PatchField::Invalid => {}
                    PatchField::Null => entry.1 = None,
                    PatchField::Value(d) => entry.1 = Some(d),
                }
                applied += 1;
            },
        );
        applied
    }

    pub fn apply_ws_frame_gated(&mut self, catalog: &BenchCatalog, frame: &str) -> usize {
        let Some(encoded) = decode_ws_channel_borrowed_str(frame, &["fastAssetCtxs"]) else {
            return 0;
        };
        let catalog_ptr = Arc::as_ptr(&catalog.index) as usize;
        let mut emitted: Vec<HyperliquidAssetContext> = Vec::new();
        let cache = &mut self.gated_cache;
        let _ = self.decoder.decode_each(
            encoded.as_ref(),
            HYPERLIQUID_MAX_FAST_CTX_BYTES,
            |coin, patch| {
                let entry = if let Some(slot) = cache.get_mut(coin) {
                    if slot.catalog_ptr != catalog_ptr {
                        slot.listing = catalog.index.resolve_any_listing_for_coin(coin);
                        slot.catalog_ptr = catalog_ptr;
                    }
                    slot
                } else {
                    let listing = catalog.index.resolve_any_listing_for_coin(coin);
                    cache.entry(SmolStr::new(coin)).or_insert(CachedFastEntry {
                        listing,
                        catalog_ptr,
                        mark_price: None,
                        mid_price: None,
                    })
                };
                let prev_mark = entry.mark_price;
                let prev_mid = entry.mid_price;
                apply_patch_field(&mut entry.mark_price, patch.mark_px);
                apply_patch_field(&mut entry.mid_price, patch.mid_px);
                if (entry.mark_price != prev_mark || entry.mid_price != prev_mid)
                    && let Some(listing) = entry.listing.as_ref()
                {
                    emitted.push(HyperliquidAssetContext {
                        listing: listing.clone(),
                        mark_price: entry.mark_price,
                        mid_price: entry.mid_price,
                    });
                }
            },
        );
        emitted.len()
    }
}

pub fn bench_ws_demux_filter(frames: &[&str], target_coin: &str) -> usize {
    let mut matched = 0usize;
    for frame in frames {
        if ws_filter_channel_and_coin(frame, &["l2Book"], "coin", target_coin)
            || ws_filter_channel_and_coin(frame, &["trades"], "coin", target_coin)
            || ws_filter_channel_and_coin(
                frame,
                &["activeAssetCtx", "activeSpotAssetCtx"],
                "coin",
                target_coin,
            )
            || ws_filter_channel_and_coin(frame, &["candle"], "s", target_coin)
        {
            matched += 1;
        }
    }
    matched
}

pub fn bench_decode_l2_book(
    frame: &str,
    depth: usize,
) -> Option<(Vec<OrderBookLevel>, Vec<OrderBookLevel>)> {
    let book = decode_ws_channel::<WireL2Book>(frame, &["l2Book"])?;
    let (_, bids, asks) = convert_book_parts(&book, depth);
    Some((bids, asks))
}

pub fn bench_decode_trades(frame: &str) -> Vec<MarketTrade> {
    let Some(raw) = decode_ws_channel::<Vec<WireTrade>>(frame, &["trades"]) else {
        return Vec::new();
    };
    raw.iter().map(convert_trade).collect()
}

pub fn bench_build_catalog(
    perp_meta_json: &str,
    spot_meta_json: &str,
    dex_meta_jsons: &[(&str, &str)],
    outcome_meta_json: &str,
    outcome_templates_json: &str,
) -> Option<(usize, BenchCatalog)> {
    let core_perp_meta: WirePerpMeta = serde_json::from_str(perp_meta_json).ok()?;
    let spot_meta: WireSpotMeta = serde_json::from_str(spot_meta_json).ok()?;
    let mut dex_metas = Vec::with_capacity(dex_meta_jsons.len());
    for &(dex, raw) in dex_meta_jsons {
        let parsed: WirePerpMeta = serde_json::from_str(raw).ok()?;
        dex_metas.push((SmolStr::new(dex), parsed));
    }
    let outcome_meta: WireOutcomeMeta = serde_json::from_str(outcome_meta_json).ok()?;
    let outcome_templates: WireOutcomeTemplates =
        serde_json::from_str(outcome_templates_json).ok()?;
    let (loaded, index) = build_catalog_from_wire(
        core_perp_meta,
        spot_meta,
        dex_metas,
        &outcome_meta,
        &outcome_templates,
    );
    Some((
        loaded.listings.len(),
        BenchCatalog {
            index: Arc::new(index),
        },
    ))
}

pub fn bench_map_user_fills(
    catalog: &BenchCatalog,
    address: EvmAddress,
    routes: &[VenueRoute],
    fills_json: &str,
) -> Option<Vec<HyperliquidUserFill>> {
    let raw: Vec<WireUserFill> = serde_json::from_str(fills_json).ok()?;
    let mut out = Vec::with_capacity(raw.len());
    for item in &raw {
        if let Some(listing) = catalog
            .index
            .resolve_listing_for_coin(item.coin.as_str(), routes)
        {
            out.push(convert_user_fill(address, listing, item));
        }
    }
    Some(out)
}

pub fn bench_decode_all_dexs_clearinghouse(
    catalog: &BenchCatalog,
    routes: &[VenueRoute],
    frame: &str,
) -> Option<HyperliquidPerpetualState> {
    let data = decode_ws_channel::<WsAllDexsClearinghouseStateData>(
        frame,
        &["allDexsClearinghouseState"],
    )?;
    Some(convert_all_dexs_clearinghouse_state(
        &catalog.index,
        routes,
        &data.clearinghouse_states,
    ))
}

pub fn bench_decode_twap_states(
    catalog: &BenchCatalog,
    routes: &[VenueRoute],
    address: EvmAddress,
    frame: &str,
) -> Option<Vec<HyperliquidTwapState>> {
    let data = decode_ws_channel::<WsTwapStatesData>(frame, &["twapStates"])?;
    let dex = data.dex.filter(|d| !d.is_empty());
    Some(convert_twap_states(
        &catalog.index,
        routes,
        address,
        dex.as_ref(),
        &data.states,
    ))
}
