use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
#[cfg(test)]
use std::time::Duration;

use arc_swap::ArcSwap;
use data_core::{address::EvmAddress, download::BoxFuture, time::UnixMillis};
use market_model::{
    error::MarketError,
    hyperliquid::HyperliquidUserFill,
    instrument::ListingKey,
    market::{Adjustment, Ticker, TimeFrame},
    venue::{VenueId, VenueRoute},
};
use market_runtime::adapter::{
    HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
    PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;
use transport::proxy::router::RouteKey;
use url::Url;

use crate::{
    catalog::{CatalogIndex, convert_ticker, fetch_full_catalog},
    client::{HyperliquidClient, ROUTE_KEY_HYPERLIQUID},
    config::{
        HYPERLIQUID_MAX_ORDER_BOOK_DEPTH, HyperliquidEndpoints, RateLimitConfig,
        SUPPORTED_TIMEFRAMES, parse_route,
    },
    market_feed::build_spot_coin_symbols,
    prediction::OutcomeSnapshotCache,
    wallet::convert_user_fill,
    wallet_cache::{FastCtxHub, UserRoleCache, VaultDetailsCache},
    wire::{WireAssetCtx, WireSpotMeta, WireUserFill},
};

pub struct HyperliquidAdapter {
    client: Arc<HyperliquidClient>,
    catalog: Arc<ArcSwap<CatalogIndex>>,
    outcome_cache: Arc<OutcomeSnapshotCache>,
    vault_details_cache: Arc<VaultDetailsCache>,
    user_role_cache: Arc<UserRoleCache>,
    fast_ctx_hub: Arc<FastCtxHub>,
    epoch: AtomicU64,
}

impl Default for HyperliquidAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl HyperliquidAdapter {
    pub fn new() -> Self {
        Self::with_config(HyperliquidEndpoints::default(), RateLimitConfig::default())
    }

    pub fn with_config(endpoints: HyperliquidEndpoints, rate_limit: RateLimitConfig) -> Self {
        Self {
            client: Arc::new(HyperliquidClient::new(endpoints, rate_limit)),
            catalog: Arc::new(ArcSwap::from_pointee(CatalogIndex::default())),
            outcome_cache: Arc::new(OutcomeSnapshotCache::new(1)),
            vault_details_cache: Arc::new(VaultDetailsCache::new(1)),
            user_role_cache: Arc::new(UserRoleCache::new(1)),
            fast_ctx_hub: Arc::new(FastCtxHub::new(1)),
            epoch: AtomicU64::new(1),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_wallet_cache_configs(
        mut self,
        vault_ttl: Duration,
        vault_neg_ttl: Duration,
        vault_max: usize,
        role_ttl: Duration,
        role_missing_ttl: Duration,
        role_max: usize,
    ) -> Self {
        let epoch = self.epoch.load(Ordering::Acquire);
        self.vault_details_cache = Arc::new(VaultDetailsCache::with_config(
            epoch,
            vault_ttl,
            vault_neg_ttl,
            vault_max,
        ));
        self.user_role_cache = Arc::new(UserRoleCache::with_config(
            epoch,
            role_ttl,
            role_missing_ttl,
            role_max,
        ));
        self
    }

    #[cfg(test)]
    pub(crate) fn with_outcome_cache_ttls(
        mut self,
        bundle_ttl: Duration,
        meta_ttl: Duration,
        templates_ttl: Duration,
    ) -> Self {
        let epoch = self.epoch.load(Ordering::Acquire);
        self.outcome_cache = Arc::new(OutcomeSnapshotCache::with_ttls(
            epoch,
            bundle_ttl,
            meta_ttl,
            templates_ttl,
        ));
        self
    }

    pub(crate) fn client(&self) -> &HyperliquidClient {
        self.client.as_ref()
    }

    pub(crate) fn client_arc(&self) -> &Arc<HyperliquidClient> {
        &self.client
    }

    pub(crate) fn outcome_cache(&self) -> &Arc<OutcomeSnapshotCache> {
        &self.outcome_cache
    }

    pub(crate) fn vault_details_cache(&self) -> &Arc<VaultDetailsCache> {
        &self.vault_details_cache
    }

    pub(crate) fn user_role_cache(&self) -> &Arc<UserRoleCache> {
        &self.user_role_cache
    }

    pub(crate) fn fast_ctx_hub(&self) -> &Arc<FastCtxHub> {
        &self.fast_ctx_hub
    }

    pub(crate) fn catalog(&self) -> &Arc<ArcSwap<CatalogIndex>> {
        &self.catalog
    }

    pub(crate) fn resolve_wire_coin(&self, listing: &ListingKey) -> Result<SmolStr, MarketError> {
        self.catalog.load().resolve_wire_coin(listing)
    }

    pub(crate) fn build_spot_tickers(
        &self,
        route: &VenueRoute,
        spot_meta: &WireSpotMeta,
        ctxs: &[WireAssetCtx],
        ts: UnixMillis,
    ) -> Vec<Ticker> {
        let coin_symbols = build_spot_coin_symbols(spot_meta);
        let catalog = self.catalog.load();
        let allowed = [route.clone()];
        let mut out = Vec::with_capacity(ctxs.len());
        for ctx_item in ctxs {
            let Some(coin) = ctx_item.coin.as_ref() else {
                continue;
            };
            if coin.starts_with('#') {
                continue;
            }
            let Some(listing) = coin_symbols
                .get(coin)
                .map(|sym| ListingKey::new(route.clone(), sym.clone()))
                .or_else(|| catalog.resolve_listing_for_coin(coin.as_str(), &allowed))
            else {
                continue;
            };
            out.push(convert_ticker(listing, ctx_item, ts));
        }
        out
    }

    pub(crate) fn build_outcome_tickers(
        &self,
        route: &VenueRoute,
        ctxs: &[WireAssetCtx],
        ts: UnixMillis,
    ) -> Vec<Ticker> {
        let catalog = self.catalog.load();
        let allowed = [route.clone()];
        let mut out = Vec::new();
        for ctx_item in ctxs {
            let Some(coin) = ctx_item.coin.as_ref().filter(|c| c.starts_with('#')) else {
                continue;
            };
            if let Some(listing) = catalog.resolve_listing_for_coin(coin.as_str(), &allowed) {
                out.push(convert_ticker(listing, ctx_item, ts));
            }
        }
        out
    }

    pub(crate) fn map_user_fills(
        &self,
        address: EvmAddress,
        routes: &[VenueRoute],
        raw: &[WireUserFill],
    ) -> Vec<HyperliquidUserFill> {
        let catalog = self.catalog.load();
        let mut out = Vec::with_capacity(raw.len());
        for item in raw {
            if let Some(listing) = catalog.resolve_listing_for_coin(item.coin.as_str(), routes) {
                out.push(convert_user_fill(address, listing, item));
            }
        }
        out
    }
}

impl VenueAdapter for HyperliquidAdapter {
    fn venue_id(&self) -> VenueId {
        VenueId::Hyperliquid
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        let url = Url::parse(self.client.endpoints().ws_url.as_str()).ok()?;
        Some(VenueProbeTarget {
            route_key: RouteKey::new_static(ROUTE_KEY_HYPERLIQUID),
            url,
            label: SmolStr::new_static("Hyperliquid"),
            short_label: SmolStr::new_static("HL"),
        })
    }

    fn load_catalog<'a>(
        &'a self,
        ctx: &'a VenueContext,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async move {
            let epoch = self.epoch.load(Ordering::Acquire);
            let (loaded, index, outcome_meta, outcome_templates) =
                fetch_full_catalog(&self.client, ctx, cancel).await?;
            if self.epoch.load(Ordering::Acquire) != epoch || cancel.is_cancelled() {
                return Err(MarketError::Cancelled);
            }
            self.catalog.store(Arc::new(index));
            self.outcome_cache
                .seed_metadata(epoch, outcome_meta, outcome_templates);
            Ok(loaded)
        })
    }

    fn disconnect(&self) {
        let next_epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.catalog.store(Arc::new(CatalogIndex::default()));
        self.outcome_cache.clear(next_epoch);
        self.vault_details_cache.clear(next_epoch);
        self.user_role_cache.clear(next_epoch);
        self.fast_ctx_hub.clear(next_epoch);
    }

    fn supported_timeframes(&self, route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        let _ = parse_route(route)?;
        Ok(SUPPORTED_TIMEFRAMES.to_vec())
    }

    fn supported_adjustments(&self, route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        let _ = parse_route(route)?;
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, route: &VenueRoute) -> Result<u16, MarketError> {
        let _ = parse_route(route)?;
        Ok(HYPERLIQUID_MAX_ORDER_BOOK_DEPTH)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        Some(self)
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        Some(self)
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        Some(self)
    }
}
