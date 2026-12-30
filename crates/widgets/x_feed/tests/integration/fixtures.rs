use std::{
    collections::VecDeque,
    io::Cursor,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use bytes::Bytes;
use data_core::{
    decimal::Decimal,
    download::BoxFuture,
    stream::{DataStream, PushOutcome},
    time::UnixMillis,
    translation::{LocalTranslationService, LocalTranslationStatus, LocalTranslator},
};
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarDetail, EconomicCalendarRange,
        EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexEvent, MarketIndicesCatalog,
        NewsEvent, WalletChain, WalletSelection, WalletTransfer, XFeedEvent, XMedia, XPost,
        XPostContent, XPostReference, XPostsBatch, XRepostedPost, XSelection, XSelectionStatus,
        XTextSegment, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::{KytrixDataSource, MediaStore},
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::VenueLoadState,
    instrument::{Instrument, InstrumentSelection, ListingInfo, ListingKey, QuantityKind},
    market::{Candle, EquitySnapshot, EquityTradeStatus, Ticker},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource, VenueDirectory},
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_SPOT,
        LONGBRIDGE_US, OKX_SPOT, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    app::Window,
    controls::icon::IconName,
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{DomDumpNode, HeadlessBackend, dump_dom_nodes, node_text_style},
    math::{LogicalPoint, LogicalSize, clamp_f32, px},
    style::Clip,
    text::shaper::{TextOverflow, TextShaper, TextWrap},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::FollowOutcome,
    headless::harness::WidgetHarness,
    identity::WidgetId,
    persistence::{
        FollowGroup, PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_x_feed::{
    clock::{MILLIS_PER_DAY, ManualXFeedClock, XFeedClock},
    config::XFeedConfig,
    market::CANDLE_BAR_DURATION_MS,
    sound::X_FEED_SOUND_CUES,
    ui_types::ToolbarPopoverKind,
    widget::XFeedWidget,
};

pub fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("valid unix millis")
}

pub fn default_now_ms() -> UnixMillis {
    ts(1_766_145_600_000)
}

pub fn entitled_session(x_feed_quota: u32) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: x_feed_quota,
        },
        next_change_at: None,
    }
}

pub fn make_test_audio_hub() -> Arc<AudioHub> {
    let initial_cues = X_FEED_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid audio preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub")
        .with_cue_recording(),
    )
}

pub fn make_deterministic_png(width: u32, height: u32, seed: u8) -> Bytes {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let r = ((x.wrapping_mul(3) + u32::from(seed) * 19) % 256) as u8;
            let g = ((y.wrapping_mul(5) + u32::from(seed) * 37) % 256) as u8;
            let b = ((x.wrapping_add(y).wrapping_mul(2) + u32::from(seed) * 53) % 256) as u8;
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .expect("encode test png");
    Bytes::from(buf.into_inner())
}

pub struct MockLocalTranslationService {
    status_tx: watch::Sender<LocalTranslationStatus>,
    calls: AtomicUsize,
    ensure_calls: AtomicUsize,
    delay: Mutex<Option<Duration>>,
    fail_with: Mutex<Option<SmolStr>>,
}

impl MockLocalTranslationService {
    pub fn new(initial: LocalTranslationStatus) -> Self {
        let (status_tx, _) = watch::channel(initial);
        Self {
            status_tx,
            calls: AtomicUsize::new(0),
            ensure_calls: AtomicUsize::new(0),
            delay: Mutex::new(None),
            fail_with: Mutex::new(None),
        }
    }

    pub fn set_status(&self, status: LocalTranslationStatus) {
        let _ = self.status_tx.send(status);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    pub fn ensure_calls(&self) -> usize {
        self.ensure_calls.load(Ordering::Acquire)
    }
}

impl LocalTranslator for MockLocalTranslationService {
    fn translate_batch<'a>(
        &'a self,
        target_language: &'a str,
        items: Vec<(SmolStr, String)>,
    ) -> BoxFuture<'a, Result<Vec<(SmolStr, String)>, SmolStr>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let delay = *self.delay.lock().expect("delay lock");
        let fail_with = self.fail_with.lock().expect("fail lock").clone();
        let lang = target_language.to_owned();
        Box::pin(async move {
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            if let Some(err) = fail_with {
                return Err(err);
            }
            Ok(items
                .into_iter()
                .map(|(k, v)| (k, format!("[TR:{lang}] {v}")))
                .collect())
        })
    }
}

impl LocalTranslationService for MockLocalTranslationService {
    fn status(&self) -> LocalTranslationStatus {
        *self.status_tx.borrow()
    }

    fn subscribe_status(&self) -> watch::Receiver<LocalTranslationStatus> {
        self.status_tx.subscribe()
    }

    fn ensure_model_loaded(&self) -> LocalTranslationStatus {
        self.ensure_calls.fetch_add(1, Ordering::AcqRel);
        let current = *self.status_tx.borrow();
        if matches!(
            current,
            LocalTranslationStatus::Standby
                | LocalTranslationStatus::Failed
                | LocalTranslationStatus::ModelFileMissing
        ) {
            let _ = self.status_tx.send(LocalTranslationStatus::Loading);
            LocalTranslationStatus::Loading
        } else {
            current
        }
    }
}

pub struct ColdStartKytrixSource {
    inner: Arc<InMemoryKytrixHub>,
    gate_tx: watch::Sender<bool>,
    selections_calls: AtomicUsize,
    subscribe_x_calls: AtomicUsize,
}

impl ColdStartKytrixSource {
    pub fn new(inner: Arc<InMemoryKytrixHub>) -> Self {
        let (gate_tx, _) = watch::channel(false);
        Self {
            inner,
            gate_tx,
            selections_calls: AtomicUsize::new(0),
            subscribe_x_calls: AtomicUsize::new(0),
        }
    }

    pub fn release_gate(&self) {
        let _ = self.gate_tx.send(true);
    }

    pub fn selections_calls(&self) -> usize {
        self.selections_calls.load(Ordering::Acquire)
    }

    pub fn subscribe_x_calls(&self) -> usize {
        self.subscribe_x_calls.load(Ordering::Acquire)
    }
}

impl KytrixDataSource for ColdStartKytrixSource {
    fn account_portal_url(&self) -> &str {
        self.inner.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.inner.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.inner.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.inner.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.inner.subscribe_economic_calendar()
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.inner.fetch_economic_calendar_range(from, to)
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.inner
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.inner.subscribe_fear_and_greed()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.inner.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.inner.subscribe_market_indices(codes)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.inner.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.inner.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.inner.resolve_x_handle(handle_or_url)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.selections_calls.fetch_add(1, Ordering::AcqRel);
        let inner = Arc::clone(&self.inner);
        let mut rx = self.gate_tx.subscribe();
        Box::pin(async move {
            let _ = rx.wait_for(|&open| open).await;
            inner.x_selections().await
        })
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.inner.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.inner.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.inner.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.subscribe_x_calls.fetch_add(1, Ordering::AcqRel);
        let inner = Arc::clone(&self.inner);
        let mut rx = self.gate_tx.subscribe();
        Box::pin(async move {
            let _ = rx.wait_for(|&open| open).await;
            inner.subscribe_x().await
        })
    }
}

pub struct ScriptedMutationSource {
    inner: Arc<InMemoryKytrixHub>,
    remove_outcomes: Mutex<VecDeque<MutationOutcome<Vec<XSelection>>>>,
}

impl ScriptedMutationSource {
    pub fn new(inner: Arc<InMemoryKytrixHub>) -> Self {
        Self {
            inner,
            remove_outcomes: Mutex::new(VecDeque::new()),
        }
    }

    pub fn push_remove_outcome(&self, outcome: MutationOutcome<Vec<XSelection>>) {
        self.remove_outcomes
            .lock()
            .expect("remove outcomes lock")
            .push_back(outcome);
    }
}

impl KytrixDataSource for ScriptedMutationSource {
    fn account_portal_url(&self) -> &str {
        self.inner.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.inner.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.inner.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.inner.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.inner.subscribe_economic_calendar()
    }

    fn fetch_economic_calendar_range(
        &self,
        from: CalendarDate,
        to: CalendarDate,
    ) -> BoxFuture<'_, Result<EconomicCalendarRange, KytrixError>> {
        self.inner.fetch_economic_calendar_range(from, to)
    }

    fn fetch_economic_calendar_detail(
        &self,
        event_id: SmolStr,
        series_id: Option<SmolStr>,
        history_limit: Option<u16>,
    ) -> BoxFuture<'_, Result<EconomicCalendarDetail, KytrixError>> {
        self.inner
            .fetch_economic_calendar_detail(event_id, series_id, history_limit)
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.inner.subscribe_fear_and_greed()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.inner.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexEvent>, KytrixError>> {
        self.inner.subscribe_market_indices(codes)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.inner.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.inner.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.inner.subscribe_wallet_transfers(chain)
    }

    fn resolve_x_handle(
        &self,
        handle_or_url: SmolStr,
    ) -> BoxFuture<'_, Result<XUserProfile, KytrixError>> {
        self.inner.resolve_x_handle(handle_or_url)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.inner.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.inner.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        let scripted = self
            .remove_outcomes
            .lock()
            .expect("remove outcomes lock")
            .pop_front();
        if let Some(outcome) = scripted {
            return Box::pin(async move { outcome });
        }
        self.inner.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.inner.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.inner.subscribe_x()
    }
}

pub struct FollowLog {
    received: Mutex<Vec<InstrumentSelection>>,
}

impl FollowLog {
    pub fn new() -> Self {
        Self {
            received: Mutex::new(Vec::new()),
        }
    }

    pub fn push(&self, sel: InstrumentSelection) {
        self.received.lock().expect("follow log lock").push(sel);
    }

    pub fn snapshot(&self) -> Vec<InstrumentSelection> {
        self.received.lock().expect("follow log lock").clone()
    }

    pub fn clear(&self) {
        self.received.lock().expect("follow log lock").clear();
    }
}

pub struct FollowReceiverWidget {
    log: Option<Arc<FollowLog>>,
}

impl Widget for FollowReceiverWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("test.follow_receiver"),
        "widget.names.x_feed",
        WidgetCategory::Market,
        IconName::LineChart,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )));

    fn mount(_init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        Self {
            log: ctx.host.service::<FollowLog>(),
        }
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        if let Some(log) = &self.log {
            log.push(selection.clone());
        }
        FollowOutcome::Accepted
    }

    fn config(&self) -> Self::Config {}
}

pub struct MarketListings {
    pub binance_btc: ListingKey,
    pub binance_tao: ListingKey,
    pub binance_coin: ListingKey,
    pub okx_btc: ListingKey,
    pub okx_tao: ListingKey,
    pub hl_btc: ListingKey,
    pub lb_nvda: ListingKey,
    pub lb_coin: ListingKey,
}

fn spot_listing(
    venue: VenueId,
    scope: &'static str,
    base: &str,
    quote: &str,
    price_tick: Decimal,
) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    let key = instrument.listing_key(route);
    ListingInfo::new(
        key,
        instrument,
        SmolStr::new(format!("{base}{quote}")),
        price_tick,
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::EMPTY
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers)
            .with(CapabilityId::Candlesticks)
            .with(CapabilityId::BatchEquitySnapshots),
    )
}

fn perp_listing(venue: VenueId, scope: &'static str, base: &str, quote: &str) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let instrument = Instrument::Perpetual {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        settle: SmolStr::new(quote),
    };
    let key = instrument.listing_key(route);
    ListingInfo::new(
        key,
        instrument,
        SmolStr::new(format!("{base}{quote}")),
        Decimal::new(1, 2),
        Decimal::new(1, 4),
        QuantityKind::BaseUnits,
        CapabilitySet::EMPTY
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers)
            .with(CapabilityId::Candlesticks),
    )
}

fn make_24h_candles(now_ms: i64, start_cents: i64, delta_cents_per_bar: i64) -> Vec<Candle> {
    let base_ts = now_ms - 48 * CANDLE_BAR_DURATION_MS;
    (0..48)
        .map(|i| {
            let idx = i as i64;
            let wave = ((i % 6) as i64 - 2) * (delta_cents_per_bar.abs() / 2 + 10);
            let open_c = (start_cents + idx * delta_cents_per_bar + wave).max(10);
            let close_c = (open_c + delta_cents_per_bar).max(10);
            let high_c = open_c.max(close_c) + 25;
            let low_c = (open_c.min(close_c) - 25).max(5);
            Candle {
                open_time: ts(base_ts + idx * CANDLE_BAR_DURATION_MS),
                open: Decimal::new(open_c, 2),
                high: Decimal::new(high_c, 2),
                low: Decimal::new(low_c, 2),
                close: Decimal::new(close_c, 2),
                volume: Decimal::new(1_200, 0),
                quote_volume: Decimal::new(120_000, 0),
                is_closed: true,
            }
        })
        .collect()
}

fn make_ticker(listing: &ListingKey, now_ms: i64, open_cents: i64, last_cents: i64) -> Ticker {
    Ticker {
        listing: listing.clone(),
        timestamp: ts(now_ms),
        monotonic_id: Some(1),
        open: Decimal::new(open_cents, 2),
        high: Some(Decimal::new(open_cents.max(last_cents) + 50, 2)),
        low: Some(Decimal::new((open_cents.min(last_cents) - 50).max(1), 2)),
        last: Decimal::new(last_cents, 2),
        volume: Decimal::new(5_000, 0),
        quote_volume: None,
        mark_price: None,
        index_price: None,
    }
}

fn make_equity_snapshot(
    listing: &ListingKey,
    now_ms: i64,
    prev_cents: i64,
    last_cents: i64,
) -> EquitySnapshot {
    EquitySnapshot {
        listing: listing.clone(),
        timestamp: ts(now_ms),
        last: Decimal::new(last_cents, 2),
        prev_close: Some(Decimal::new(prev_cents, 2)),
        open: Some(Decimal::new(prev_cents, 2)),
        high: None,
        low: None,
        volume: Decimal::new(80_000, 0),
        turnover: None,
        change_pct: None,
        market_cap: None,
        volume_ratio: None,
        turnover_rate: None,
        trade_status: EquityTradeStatus::Normal,
        pre_market: None,
        post_market: None,
        overnight: None,
    }
}

pub fn setup_market_hub(now_ms: UnixMillis) -> (Arc<InMemoryMarketHub>, MarketListings) {
    let hub = Arc::new(InMemoryMarketHub::new());
    let bn_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let bn_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let binance_btc = spot_listing(
        VenueId::Binance,
        BINANCE_SPOT,
        "BTC",
        "USDT",
        Decimal::new(1, 2),
    );
    let binance_eth = spot_listing(
        VenueId::Binance,
        BINANCE_SPOT,
        "ETH",
        "USDT",
        Decimal::new(1, 2),
    );
    let binance_tao = spot_listing(
        VenueId::Binance,
        BINANCE_SPOT,
        "TAO",
        "USDT",
        Decimal::new(1, 2),
    );
    let binance_doge = spot_listing(
        VenueId::Binance,
        BINANCE_SPOT,
        "DOGE",
        "USDT",
        Decimal::new(1, 4),
    );
    let binance_coin = spot_listing(
        VenueId::Binance,
        BINANCE_SPOT,
        "COIN",
        "USDT",
        Decimal::new(1, 2),
    );
    let okx_btc = spot_listing(VenueId::Okx, OKX_SPOT, "BTC", "USDT", Decimal::new(1, 2));
    let okx_tao = spot_listing(VenueId::Okx, OKX_SPOT, "TAO", "USDT", Decimal::new(1, 2));
    let hl_btc = spot_listing(
        VenueId::Hyperliquid,
        HYPERLIQUID_CORE_SPOT,
        "BTC",
        "USDC",
        Decimal::new(1, 2),
    );
    let hl_hype = spot_listing(
        VenueId::Hyperliquid,
        HYPERLIQUID_CORE_SPOT,
        "HYPE",
        "USDC",
        Decimal::new(1, 2),
    );
    let lb_nvda = spot_listing(
        VenueId::Longbridge,
        LONGBRIDGE_US,
        "NVDA",
        "USD",
        Decimal::new(1, 2),
    );
    let lb_coin = spot_listing(
        VenueId::Longbridge,
        LONGBRIDGE_US,
        "COIN",
        "USD",
        Decimal::new(1, 2),
    );
    let perp_only = perp_listing(VenueId::Binance, BINANCE_USD_M_PERP, "PERPONLY", "USDT");

    let keys = MarketListings {
        binance_btc: binance_btc.key.clone(),
        binance_tao: binance_tao.key.clone(),
        binance_coin: binance_coin.key.clone(),
        okx_btc: okx_btc.key.clone(),
        okx_tao: okx_tao.key.clone(),
        hl_btc: hl_btc.key.clone(),
        lb_nvda: lb_nvda.key.clone(),
        lb_coin: lb_coin.key.clone(),
    };

    let spot_caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::AllTickers)
        .with(CapabilityId::Candlesticks);
    let eq_caps = CapabilitySet::EMPTY
        .with(CapabilityId::Tickers)
        .with(CapabilityId::BatchEquitySnapshots)
        .with(CapabilityId::Candlesticks);

    let all_listings = vec![
        binance_btc.clone(),
        binance_eth.clone(),
        binance_tao.clone(),
        binance_doge.clone(),
        binance_coin.clone(),
        okx_btc.clone(),
        okx_tao.clone(),
        hl_btc.clone(),
        hl_hype.clone(),
        lb_nvda.clone(),
        lb_coin.clone(),
        perp_only,
    ];

    hub.set_catalog(
        vec![
            ScopeDescriptor {
                route: bn_spot.clone(),
                capabilities: spot_caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: bn_perp,
                capabilities: spot_caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: okx_spot.clone(),
                capabilities: spot_caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: hl_spot.clone(),
                capabilities: spot_caps,
                has_catalog: true,
            },
            ScopeDescriptor {
                route: lb_us.clone(),
                capabilities: eq_caps,
                has_catalog: true,
            },
        ],
        all_listings,
    );

    let now = now_ms.as_i64();
    {
        let mut st = hub.state.write();
        st.all_tickers.insert(
            bn_spot,
            Ok(vec![
                make_ticker(&binance_btc.key, now, 9_500_000, 9_823_000),
                make_ticker(&binance_eth.key, now, 342_000, 334_500),
                make_ticker(&binance_tao.key, now, 52_000, 56_800),
                make_ticker(&binance_doge.key, now, 3_400, 3_250),
                make_ticker(&binance_coin.key, now, 28_000, 29_100),
            ]),
        );
        st.all_tickers.insert(
            okx_spot,
            Ok(vec![
                make_ticker(&okx_btc.key, now, 9_510_000, 9_835_000),
                make_ticker(&okx_tao.key, now, 51_800, 56_900),
            ]),
        );
        st.all_tickers.insert(
            hl_spot,
            Ok(vec![
                make_ticker(&hl_btc.key, now, 9_505_000, 9_810_000),
                make_ticker(&hl_hype.key, now, 2_400, 2_720),
            ]),
        );
        st.equity_snapshots.insert(
            lb_us,
            Ok(vec![
                make_equity_snapshot(&lb_nvda.key, now, 13_400, 14_150),
                make_equity_snapshot(&lb_coin.key, now, 27_500, 26_200),
            ]),
        );

        let candle_specs: &[(&ListingKey, i64, i64)] = &[
            (&binance_btc.key, 9_500_000, 6_500),
            (&binance_eth.key, 342_000, -160),
            (&binance_tao.key, 52_000, 100),
            (&binance_doge.key, 3_400, -3),
            (&binance_coin.key, 28_000, 24),
            (&okx_btc.key, 9_510_000, 6_600),
            (&okx_tao.key, 51_800, 105),
            (&hl_btc.key, 9_505_000, 6_300),
            (&hl_hype.key, 2_400, 7),
            (&lb_nvda.key, 13_400, 16),
            (&lb_coin.key, 27_500, -28),
        ];
        for &(key, start, delta) in candle_specs {
            st.candles
                .insert(key.clone(), Ok(make_24h_candles(now, start, delta)));
        }
    }

    for venue in [
        VenueId::Binance,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Longbridge,
    ] {
        hub.set_venue_state(venue, VenueLoadState::Loaded);
    }

    (hub, keys)
}

pub fn make_profile(
    id: u64,
    username: &str,
    display_name: &str,
    avatar_url: &str,
    verified: bool,
) -> XUserProfile {
    XUserProfile {
        x_user_id: id,
        username: SmolStr::new(username),
        display_name: SmolStr::new(display_name),
        avatar_url: SmolStr::new(avatar_url),
        verified,
        revision: 1,
        description: SmolStr::new(format!(
            "Institutional market intelligence desk @{username}"
        )),
        followers_count: 185_000 + id * 137,
        following_count: 240,
        protected: false,
    }
}

pub fn make_selection(
    profile: XUserProfile,
    status: XSelectionStatus,
    swaps_used_30d: u32,
    swaps_limit_30d: u32,
) -> XSelection {
    let now = default_now_ms();
    XSelection {
        x_user_id: profile.x_user_id,
        status,
        swaps_used_30d,
        swaps_limit_30d,
        created_at_ms: now,
        updated_at_ms: now,
        profile: Some(profile),
    }
}

pub struct XPostBuilder {
    post: XPost,
}

impl XPostBuilder {
    pub fn new(post_id: u64, user_id: u64, ts_ms: i64, text: &str) -> Self {
        Self {
            post: XPost {
                content: XPostContent {
                    post_id,
                    timestamp_ms: ts(ts_ms),
                    x_user_id: user_id,
                    text_segments: vec![XTextSegment {
                        text: SmolStr::new(text),
                        url: None,
                    }],
                    media: Vec::new(),
                },
                edit_root_id: 0,
                is_self_thread: false,
                is_backfill: false,
                stage: 0,
                reference: None,
            },
        }
    }

    pub fn media(mut self, media: Vec<XMedia>) -> Self {
        self.post.content.media = media;
        self
    }

    pub fn quote(mut self, quote: XPostContent) -> Self {
        self.post.reference = Some(Box::new(XPostReference::Quote(quote)));
        self
    }

    pub fn repost_of(mut self, original: XPostContent, quote: Option<XPostContent>) -> Self {
        self.post.reference = Some(Box::new(XPostReference::Repost(XRepostedPost {
            content: original,
            quote,
        })));
        self
    }

    pub fn self_thread(mut self, is_thread: bool) -> Self {
        self.post.is_self_thread = is_thread;
        self
    }

    pub fn backfill(mut self, is_backfill: bool) -> Self {
        self.post.is_backfill = is_backfill;
        self
    }

    pub fn build(self) -> XPost {
        self.post
    }
}

pub fn make_photo(url: &str, width: u32, height: u32) -> XMedia {
    XMedia::Image {
        image_url: SmolStr::new(url),
        width,
        height,
    }
}

pub fn make_video(playback_url: &str, thumb_url: &str) -> XMedia {
    XMedia::Video {
        playback_url: SmolStr::new(playback_url),
        thumbnail_url: SmolStr::new(thumb_url),
        width: 1280,
        height: 720,
    }
}

pub fn make_gif(animation_url: &str, thumb_url: &str) -> XMedia {
    XMedia::Gif {
        animation_url: SmolStr::new(animation_url),
        image_url: SmolStr::new(thumb_url),
        width: 640,
        height: 360,
    }
}

pub fn register_default_media(hub: &InMemoryKytrixHub) {
    let mut st = hub.state.write();
    for idx in 1u8..=8 {
        st.media.insert(
            format_smolstr!("https://pbs.twimg.com/profile_images/{idx}/avatar.png"),
            make_deterministic_png(128, 128, idx * 7),
        );
    }
    for idx in 1u8..=8 {
        st.media.insert(
            format_smolstr!("https://pbs.twimg.com/media/photo_{idx}.png"),
            make_deterministic_png(640, 360, idx * 13 + 3),
        );
    }
}

pub fn make_1k_posts(now_ms: UnixMillis) -> (Vec<XPost>, Vec<XUserProfile>, Vec<XSelection>) {
    let base = now_ms.as_i64();
    let profiles = vec![
        make_profile(
            101,
            "tier10k",
            "Tier10k Desk",
            "https://pbs.twimg.com/profile_images/1/avatar.png",
            true,
        ),
        make_profile(
            102,
            "tree_alpha",
            "Tree Alpha",
            "https://pbs.twimg.com/profile_images/2/avatar.png",
            true,
        ),
        make_profile(
            103,
            "quant_flow",
            "Quant Flow",
            "https://pbs.twimg.com/profile_images/3/avatar.png",
            false,
        ),
        make_profile(
            104,
            "macro_wire",
            "Macro Wire",
            "https://pbs.twimg.com/profile_images/4/avatar.png",
            true,
        ),
    ];
    let selections: Vec<XSelection> = profiles
        .iter()
        .cloned()
        .map(|p| make_selection(p, XSelectionStatus::Active, 2, 30))
        .collect();

    let templates = [
        "BREAKING: $BTC spot ETF net inflows accelerate past $840M while #Crypto liquidity expands",
        "Desk flow: $ETH spot orderbooks show strong resting bids across major venues #DeFi",
        "AI compute names firm: NVDA supply chain checks point to higher Q4 rack shipments #Semis",
        "Bittensor momentum building as TAO spot volume leads altcoin rotation today #AI",
        "Market note: $DOGE retail spot turnover spikes alongside COIN equity volume #Markets",
        "Macro brief: Treasury yields steady ahead of core PCE data; watching $BTC and $ETH spot",
    ];

    let mut posts = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let ts_ms = if i < 600 {
            base - ((i as i64) * 35_000 + 20_000)
        } else {
            base - MILLIS_PER_DAY - (((i - 600) as i64) * 60_000)
        };
        let author = profiles[i % profiles.len()].x_user_id;
        let text = format!("{} [item #{i:04}]", templates[i % templates.len()]);
        let post_id = 10_000 + (1_000 - i) as u64;
        let mut builder = XPostBuilder::new(post_id, author, ts_ms, &text).backfill(true);
        if i % 11 == 0 {
            builder = builder.media(vec![make_photo(
                &format!("https://pbs.twimg.com/media/photo_{}.png", (i % 4) + 1),
                640,
                360,
            )]);
        }
        if i % 13 == 0 {
            builder = builder.quote(XPostContent {
                post_id: 90_000 + i as u64,
                timestamp_ms: ts(ts_ms - 60_000),
                x_user_id: profiles[(i + 1) % profiles.len()].x_user_id,
                text_segments: vec![XTextSegment {
                    text: SmolStr::new(
                        "Quoted desk note: liquidity remains concentrated on spot orderbooks.",
                    ),
                    url: None,
                }],
                media: Vec::new(),
            });
        }
        posts.push(builder.build());
    }
    (posts, profiles, selections)
}

pub fn setup_kytrix_hub(quota: u32) -> Arc<InMemoryKytrixHub> {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session(quota)));
    register_default_media(&hub);
    hub
}

pub struct HarnessOptions {
    pub source_override: Option<Arc<dyn KytrixDataSource>>,
    pub translator: Option<Arc<MockLocalTranslationService>>,
    pub config: XFeedConfig,
    pub size: (f32, f32),
    pub account_id: Option<&'static str>,
    pub follow_group: Option<FollowGroup>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            source_override: None,
            translator: None,
            config: XFeedConfig::default(),
            size: (960.0, 700.0),
            account_id: Some("acct_x_1"),
            follow_group: None,
        }
    }
}

pub fn make_x_feed_harness(
    hub: Arc<InMemoryKytrixHub>,
    market_hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualXFeedClock>,
    audio: Arc<AudioHub>,
    opts: HarnessOptions,
) -> WidgetHarness {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id,
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&opts.config).expect("encode config")),
        },
        follow_group: opts.follow_group,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("XFeedTest"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let acct = opts.account_id.map(SmolStr::new_static);
    let data_source: Arc<dyn KytrixDataSource> = opts
        .source_override
        .unwrap_or_else(|| Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
    let translator = opts.translator;
    WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(opts.size.0), px(opts.size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(acct);
            host.venue_states.sync_from_directory(market_hub.as_ref());
            services.insert::<dyn KytrixDataSource>(data_source);
            services.insert::<dyn MediaStore>(Arc::clone(&hub) as Arc<dyn MediaStore>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market_hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&market_hub) as Arc<dyn MarketDataSource>
            );
            services
                .insert::<dyn VenueDirectory>(Arc::clone(&market_hub) as Arc<dyn VenueDirectory>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert(audio);
            if let Some(tr) = translator {
                services
                    .insert::<dyn LocalTranslationService>(tr as Arc<dyn LocalTranslationService>);
            }
        },
    )
}

pub fn make_follow_linked_harness(
    hub: Arc<InMemoryKytrixHub>,
    market_hub: Arc<InMemoryMarketHub>,
    clock: Arc<ManualXFeedClock>,
    audio: Arc<AudioHub>,
    config: XFeedConfig,
    size: (f32, f32),
    group: FollowGroup,
) -> (WidgetHarness, PaneId, Arc<FollowLog>) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<XFeedWidget>()
        .expect("register x_feed");
    registry
        .register_widget::<FollowReceiverWidget>()
        .expect("register follow receiver");

    let x_pane_id = PaneId::generate();
    let x_pane = PaneSpec {
        id: x_pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(XFeedWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&config).expect("encode config")),
        },
        follow_group: Some(group),
    };
    let rx_pane = PaneSpec {
        id: PaneId::generate(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(FollowReceiverWidget::DESCRIPTOR.id.as_str()),
            config: None,
        },
        follow_group: Some(group),
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("XFeedLinked"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::clamped(0.75),
                head: Box::new(WorkspaceLayout::Pane { pane: x_pane }),
                tail: Box::new(WorkspaceLayout::Pane { pane: rx_pane }),
            },
        }],
        widget_defaults: Default::default(),
    };
    let follow_log = Arc::new(FollowLog::new());
    let follow_log_inject = Arc::clone(&follow_log);
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("acct_x_1")));
            host.venue_states.sync_from_directory(market_hub.as_ref());
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn MediaStore>(Arc::clone(&hub) as Arc<dyn MediaStore>);
            services.insert::<dyn CatalogReader>(Arc::clone(&market_hub) as Arc<dyn CatalogReader>);
            services.insert::<dyn MarketDataSource>(
                Arc::clone(&market_hub) as Arc<dyn MarketDataSource>
            );
            services
                .insert::<dyn VenueDirectory>(Arc::clone(&market_hub) as Arc<dyn VenueDirectory>);
            services.insert::<dyn XFeedClock>(Arc::clone(&clock) as Arc<dyn XFeedClock>);
            services.insert(audio);
            services.insert(follow_log_inject);
        },
    );
    h.primary_pane = x_pane_id.clone();
    (h, x_pane_id, follow_log)
}

pub fn widget_ref(h: &WidgetHarness) -> &XFeedWidget {
    h.manager
        .stage()
        .pane_widget_ref::<XFeedWidget>(&h.primary_pane)
        .expect("x_feed widget mounted")
}

pub fn wait_for_x_subscription(h: &mut WidgetHarness, hub: &InMemoryKytrixHub) {
    h.pump_until(Duration::from_secs(3), |_| {
        !hub.state.read().x_producers.is_empty()
    });
}

pub fn wait_for_posts(h: &mut WidgetHarness, min_posts: usize) {
    h.pump_until(Duration::from_secs(5), |harness| {
        widget_ref(harness).engine().posts.len() >= min_posts
    });
    h.pump_until_idle(80);
}

pub fn wait_for_sparklines(h: &mut WidgetHarness) {
    h.pump_until(Duration::from_secs(3), |harness| {
        let m = widget_ref(harness).market();
        m.sparklines_version() > 0
            && m.quotes_version() > 0
            && m.inflight_candle_count() == 0
            && m.pending_candle_count() == 0
    });
    std::thread::sleep(Duration::from_millis(40));
    h.pump_until_idle(80);
}

pub fn push_live_post(hub: &InMemoryKytrixHub, post: XPost, profiles: Vec<XUserProfile>) {
    let st = hub.state.read();
    let mut delivered = 0usize;
    for prod in &st.x_producers {
        if prod.is_closed() {
            continue;
        }
        let outcome = prod.try_push(XFeedEvent::Post {
            post: post.clone(),
            profiles: profiles.clone(),
        });
        assert_eq!(outcome, PushOutcome::Delivered, "live push channel full");
        delivered += 1;
    }
    assert!(delivered > 0, "no active x_producers to receive live post");
}

pub fn seed_posts_chunked(
    h: &mut WidgetHarness,
    hub: &InMemoryKytrixHub,
    posts: &[XPost],
    profiles: &[XUserProfile],
) {
    if posts.is_empty() {
        return;
    }
    let start_count = widget_ref(h).engine().posts.len();
    let chunk_size = 32usize;
    let mut pushed = 0usize;
    for chunk in posts.chunks(chunk_size) {
        let include_profiles = pushed == 0;
        {
            let st = hub.state.read();
            for prod in &st.x_producers {
                for (idx, post) in chunk.iter().enumerate() {
                    let profs = if include_profiles && idx == 0 {
                        profiles.to_vec()
                    } else {
                        Vec::new()
                    };
                    let outcome = prod.try_push(XFeedEvent::Post {
                        post: post.clone(),
                        profiles: profs,
                    });
                    assert_eq!(outcome, PushOutcome::Delivered, "chunked seed overflow");
                }
            }
        }
        pushed += chunk.len();
        std::thread::sleep(Duration::from_millis(25));
        h.pump_frame(16.6);
    }
    let expected = (start_count + posts.len()).min(widget_x_feed::engine::MAX_SESSION_POSTS);
    wait_for_posts(h, expected);
}

pub fn is_descendant(window: &Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = window.parent(node) else {
            return false;
        };
        node = parent;
    }
}

pub fn node_visual_center(h: &WidgetHarness, node: NodeId) -> (f32, f32) {
    let r = h.rect_of(node);
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut cur = node;
    loop {
        let m = h.window().node_motion(cur);
        tx += m.translate.x;
        ty += m.translate.y;
        let Some(parent) = h.window().parent(cur) else {
            break;
        };
        let off = h.window().scroll_offset(parent);
        tx -= off.x.0;
        ty -= off.y.0;
        cur = parent;
    }
    (
        r.origin.x.value() + tx + r.size.width.value() * 0.5,
        r.origin.y.value() + ty + r.size.height.value() * 0.5,
    )
}

pub fn slot_visual_rect(h: &WidgetHarness, slot_idx: usize) -> (f32, f32, f32, f32) {
    let view = widget_ref(h).view().expect("view");
    let root = view.row_slot_root(slot_idx).expect("slot root");
    let r = painted_unclipped_rect(h.window(), root);
    (r[0], r[1], r[2] - r[0], r[3] - r[1])
}

pub fn slot_body_click_point(h: &WidgetHarness, slot_idx: usize) -> (f32, f32) {
    let (x, y, w, height) = slot_visual_rect(h, slot_idx);
    let cx = x + clamp_f32(w * 0.38, 20.0, 160.0);
    let cy = y + clamp_f32(16.0, 4.0, (height * 0.4).max(4.0));
    (cx, cy)
}

pub fn find_slot_for_post_id(h: &WidgetHarness, post_id: u64) -> Option<usize> {
    let view = widget_ref(h).view()?;
    (0..view.row_slot_count()).find(|&idx| view.row_slot_post_id(idx) == Some(post_id))
}

pub fn first_visible_post_slot(h: &WidgetHarness) -> usize {
    let view = widget_ref(h).view().expect("view");
    let vp = h.rect_of(view.rows_viewport());
    let vp_top = vp.origin.y.value();
    let vp_bottom = vp_top + vp.size.height.value();
    (0..view.row_slot_count())
        .filter(|&idx| view.row_slot_post_id(idx).is_some())
        .filter_map(|idx| {
            let (_, y, _, height) = slot_visual_rect(h, idx);
            let cy = y + height * 0.5;
            (y >= vp_top + 24.0 && cy <= vp_bottom - 4.0).then_some((y, idx))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, idx)| idx)
        .or_else(|| {
            (0..view.row_slot_count()).find(|&idx| {
                if view.row_slot_post_id(idx).is_none() {
                    return false;
                }
                let (_, y, _, height) = slot_visual_rect(h, idx);
                let cy = y + height * 0.5;
                cy >= vp_top + 4.0 && cy <= vp_bottom - 4.0
            })
        })
        .expect("visible post slot")
}

pub fn click_slot_body(h: &mut WidgetHarness, slot_idx: usize) {
    let (sx, sy) = slot_body_click_point(h, slot_idx);
    h.click(sx, sy);
    h.pump_until_idle(80);
}

pub fn right_click_slot(h: &mut WidgetHarness, slot_idx: usize) {
    let (sx, sy) = slot_body_click_point(h, slot_idx);
    let pos = LogicalPoint::new(px(sx), px(sy));
    h.headless.inject_input(
        h.win,
        InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerDown {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.headless.inject_input(
        h.win,
        InputKind::PointerUp {
            position: pos,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    h.pump_until_idle(40);
}

pub fn click_node_visual(h: &mut WidgetHarness, node: NodeId) {
    let (cx, cy) = node_visual_center(h, node);
    h.click(cx, cy);
    h.pump_until_idle(60);
}

pub fn click_text_in_subtree(h: &mut WidgetHarness, root: NodeId, needle: &str) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && n.text.as_deref().is_some_and(|t| t.contains(needle))
        })
        .unwrap_or_else(|| panic!("no text node containing {needle:?} inside {root:?}"));
    let (cx, cy) = node_visual_center(h, node.id);
    h.click(cx, cy);
    h.pump_until_idle(60);
}

pub fn click_a11y_in_subtree(
    h: &mut WidgetHarness,
    root: NodeId,
    role: accesskit::Role,
    label_needle: &str,
) {
    let node = h
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, root)
                && n.a11y_role == Some(role)
                && n.a11y_label
                    .as_deref()
                    .is_some_and(|l| l.contains(label_needle))
        })
        .unwrap_or_else(|| {
            panic!(
                "no visible a11y node role={role:?} label containing {label_needle:?} inside {root:?}"
            )
        });
    let (cx, cy) = node_visual_center(h, node.id);
    h.click(cx, cy);
    h.pump_until_idle(60);
}

pub fn click_switch_in_popover(h: &mut WidgetHarness, popover_panel: NodeId, a11y_label: &str) {
    let nodes = h.dom_nodes();
    let switch_node = nodes
        .iter()
        .find(|n| {
            n.visible
                && is_descendant(h.window(), n.id, popover_panel)
                && n.a11y_role == Some(accesskit::Role::Switch)
                && n.a11y_label.as_deref() == Some(a11y_label)
        })
        .unwrap_or_else(|| {
            panic!("no visible Switch with a11y_label {a11y_label:?} inside {popover_panel:?}")
        })
        .id;
    let (cx, cy) = node_visual_center(h, switch_node);
    h.click(cx, cy);
    h.pump_until_idle(100);
}

pub fn open_toolbar_popover(h: &mut WidgetHarness, kind: ToolbarPopoverKind) -> NodeId {
    let tb = widget_ref(h).toolbar().expect("toolbar");
    if tb.active_popover_kind() == Some(kind)
        && let Some(panel) = tb.active_popover_panel()
    {
        return panel;
    }
    if tb.active_popover_panel().is_some() {
        close_toolbar_popover(h);
    }
    let tb = widget_ref(h).toolbar().expect("toolbar");
    let btn = match kind {
        ToolbarPopoverKind::Filter => tb.filter_trigger_node(),
        ToolbarPopoverKind::Market => tb.market_trigger_node(),
        ToolbarPopoverKind::Alerts => tb.alerts_trigger_node(),
        ToolbarPopoverKind::Ai => tb.ai_trigger_node(),
    };
    h.click_node(btn);
    h.pump_until_idle(60);
    let tb = widget_ref(h).toolbar().expect("toolbar");
    assert_eq!(tb.active_popover_kind(), Some(kind));
    tb.active_popover_panel().expect("toolbar popover open")
}

pub fn close_toolbar_popover(h: &mut WidgetHarness) {
    if widget_ref(h)
        .toolbar()
        .and_then(|tb| tb.active_popover_panel())
        .is_some()
    {
        h.key_tap(KeyCode::Escape, Modifiers::empty());
        h.pump_until_idle(60);
    }
}

pub fn wheel_feed_down(h: &mut WidgetHarness, steps: usize, step_dy: f32) {
    let vp = widget_ref(h).view().expect("view").rows_viewport();
    let r = h.rect_of(vp);
    let cx = r.origin.x.value() + r.size.width.value() * 0.5;
    let cy = r.origin.y.value() + r.size.height.value() * 0.5;
    for _ in 0..steps {
        h.wheel_px(cx, cy, 0.0, step_dy, Modifiers::empty());
    }
}

pub fn icons_in_subtree(window: &Window, root: NodeId) -> Vec<IconName> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(img) = window.image_content(node)
            && let Some(icon) = IconName::from_resource_id(img.resource_id)
        {
            out.push(icon);
        }
        for child in window.children(node) {
            stack.push(child);
        }
    }
    out
}

pub fn maybe_export_shot(h: &mut WidgetHarness, filename: &str) {
    let Ok(dir) = std::env::var("KYTRIX_X_FEED_EXPORT_SHOTS_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let dir_path = PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir_path);
    h.save_png(dir_path.join(filename));
}

pub fn painted_unclipped_rect(window: &Window, node: NodeId) -> [f32; 4] {
    let geom = window.node_geometry(node).expect("node geometry");
    let wr = geom.world_rect;
    let mut tx = 0.0f32;
    let mut ty = 0.0f32;
    let mut sx = 0.0f32;
    let mut sy = 0.0f32;
    let mut cur = Some(node);
    let mut is_self = true;
    while let Some(anc) = cur {
        let m = window.node_motion(anc);
        tx += m.translate.x;
        ty += m.translate.y;
        if !is_self {
            let off = window.scroll_offset(anc);
            sx += off.x.0;
            sy += off.y.0;
        }
        is_self = false;
        cur = window.parent(anc);
    }
    let x0 = wr.origin.x.value() + tx - sx;
    let y0 = wr.origin.y.value() + ty - sy;
    [
        x0,
        y0,
        x0 + wr.size.width.value(),
        y0 + wr.size.height.value(),
    ]
}

pub fn painted_clipped_rect(window: &Window, node: NodeId) -> Option<[f32; 4]> {
    let mut r = painted_unclipped_rect(window, node);
    let mut cur = window.parent(node);
    while let Some(anc) = cur {
        if let Some(ls) = window.layout_style(anc)
            && matches!(ls.clip, Clip::Bounds | Clip::Rounded(_))
        {
            let cr = painted_unclipped_rect(window, anc);
            r[0] = r[0].max(cr[0]);
            r[1] = r[1].max(cr[1]);
            r[2] = r[2].min(cr[2]);
            r[3] = r[3].min(cr[3]);
        }
        cur = window.parent(anc);
    }
    ((r[2] - r[0]) > 1.0 && (r[3] - r[1]) > 1.0).then_some(r)
}

fn is_motion_visible(window: &Window, mut node: NodeId) -> bool {
    loop {
        if window
            .node_motion(node)
            .opacity
            .is_some_and(|op| op <= 0.001)
        {
            return false;
        }
        if window
            .visual_style(node)
            .is_some_and(|v| v.opacity <= 0.001)
        {
            return false;
        }
        let Some(parent) = window.parent(node) else {
            return true;
        };
        node = parent;
    }
}

fn layer_partition(
    window: &Window,
    node_map: &AHashMap<NodeId, DomDumpNode>,
    portal_children: &[NodeId],
    node: NodeId,
) -> (usize, i32) {
    let portal_idx = portal_children
        .iter()
        .position(|&pc| is_descendant(window, node, pc))
        .map_or(0, |idx| idx + 1);
    let mut max_z = 0i32;
    let mut cur = Some(node);
    while let Some(id) = cur {
        if let Some(dn) = node_map.get(&id) {
            max_z = max_z.max(dn.z_index);
            cur = dn.parent;
        } else {
            break;
        }
    }
    (portal_idx, max_z)
}

pub fn assert_no_feed_content_under_sticky_header(h: &WidgetHarness) {
    let window = h.window();
    let view = widget_ref(h).view().expect("view");
    let rows_viewport = view.rows_viewport();
    let sticky_clip = view
        .sticky_clip_host()
        .expect("x_feed must mount sticky_clip_host");
    let rows_layer = view.rows_layer();
    let sticky_root = view.sticky_header_node();

    assert!(
        is_descendant(window, sticky_clip, rows_viewport),
        "sticky_clip_host must be inside rows_viewport subtree"
    );
    assert!(
        is_descendant(window, rows_layer, sticky_clip),
        "rows_layer must sit under sticky_clip_host subtree"
    );
    assert!(
        matches!(
            window.layout_style(sticky_clip).map(|ls| ls.clip),
            Some(Clip::Bounds)
        ),
        "sticky_clip_host must have Clip::Bounds"
    );
    assert!(
        matches!(
            window.layout_style(rows_layer).map(|ls| ls.clip),
            Some(Clip::None)
        ),
        "rows_layer must have Clip::None"
    );
    for idx in 0..view.row_slot_count() {
        if let Some(canvas) = view.row_slot_sparkline_canvas(idx) {
            assert!(
                is_descendant(window, canvas, rows_layer),
                "row sparkline canvas must be inside rows_layer subtree"
            );
        }
    }

    let vp_rect = painted_unclipped_rect(window, rows_viewport);
    let sticky_rect = painted_unclipped_rect(window, sticky_root);
    let sticky_screen_bottom = sticky_rect[3];
    let sticky_bottom = sticky_screen_bottom - vp_rect[1];
    if sticky_bottom <= 0.5 {
        return;
    }

    let all_nodes = dump_dom_nodes(window);
    let sticky_z = all_nodes
        .iter()
        .find(|n| n.id == sticky_root)
        .map_or(0, |n| n.z_index);
    let rows_z = all_nodes
        .iter()
        .find(|n| n.id == rows_layer)
        .map_or(0, |n| n.z_index);
    assert!(
        sticky_z > rows_z,
        "sticky header z_index ({sticky_z}) must sit above rows_layer ({rows_z})"
    );
    assert!(
        sticky_rect[1] <= vp_rect[1] + 0.5
            && sticky_screen_bottom <= vp_rect[1] + widget_x_feed::text::DAY_HEADER_HEIGHT_PX + 0.5,
        "sticky header bounds {:?} outside top of viewport {:?}",
        sticky_rect,
        vp_rect
    );

    for dn in &all_nodes {
        if !dn.visible
            || !is_descendant(window, dn.id, rows_layer)
            || !is_motion_visible(window, dn.id)
        {
            continue;
        }
        let non_empty = match dn.kind {
            "Text" => window
                .text_content(dn.id)
                .is_some_and(|tc| !tc.text.trim().is_empty()),
            "Image" => window.image_content(dn.id).is_some(),
            _ => false,
        };
        if !non_empty {
            continue;
        }
        let Some(clipped) = painted_clipped_rect(window, dn.id) else {
            continue;
        };
        assert!(
            clipped[1] >= vp_rect[1] - 0.5 && clipped[3] <= vp_rect[3] + 0.5,
            "feed {} node {:?} ({:?}) escapes viewport bounds: clipped={:?} vp={:?}",
            dn.kind,
            dn.id,
            dn.text,
            clipped,
            vp_rect
        );
    }
}

pub fn assert_no_painted_text_overflow_or_overlap(h: &WidgetHarness) {
    let window = h.window();
    let all_nodes = dump_dom_nodes(window);
    let node_map: AHashMap<NodeId, DomDumpNode> =
        all_nodes.iter().map(|n| (n.id, n.clone())).collect();
    let portal_children = window.children(window.portal_root());
    let active_portal_layer = if portal_children.is_empty() {
        None
    } else {
        Some(portal_children.len())
    };

    let mut shaper = TextShaper::new();
    shaper.set_locale(window.locale());

    let mut visible_texts: Vec<(NodeId, String, (usize, i32), [f32; 4])> = Vec::new();
    for dn in &all_nodes {
        if !dn.visible || dn.kind != "Text" || !is_motion_visible(window, dn.id) {
            continue;
        }
        let Some(tc) = window.text_content(dn.id) else {
            continue;
        };
        if tc.text.trim().is_empty() {
            continue;
        }
        let Some(geom) = window.node_geometry(dn.id) else {
            continue;
        };
        let Some(clipped) = painted_clipped_rect(window, dn.id) else {
            continue;
        };
        let local_w = geom.local_rect.size.width.0;
        let local_h = geom.local_rect.size.height.0;
        assert!(
            local_w > 1.0 && local_h > 1.0,
            "squished non-empty visible text node {:?} ({:?}): local_w={local_w:.2} local_h={local_h:.2}",
            dn.id,
            tc.text
        );
        let style = node_text_style(window, dn.id).expect("text style");
        let max_w = Some(local_w.max(1.0) + 0.01);
        let shaped = shaper.shape(&tc.text, &tc.spans, &style, max_w);
        assert!(
            shaped.height <= local_h + 1.25,
            "painted text height overflow on {:?} ({:?}): shaped.height={:.2} > local_h={:.2} (local_w={:.2})",
            dn.id,
            tc.text,
            shaped.height,
            local_h,
            local_w
        );
        if window.editor(dn.id).is_none()
            && style.wrap == TextWrap::NoWrap
            && style.overflow == TextOverflow::Clip
        {
            let unconstrained = shaper.shape(&tc.text, &tc.spans, &style, None);
            assert!(
                unconstrained.width <= local_w + 1.25,
                "painted text horizontal clip on {:?} ({:?}): unconstrained.width={:.2} > local_w={:.2}",
                dn.id,
                tc.text,
                unconstrained.width,
                local_w
            );
        }
        let part = layer_partition(window, &node_map, &portal_children, dn.id);
        visible_texts.push((dn.id, tc.text.to_string(), part, clipped));
    }

    for i in 0..visible_texts.len() {
        for j in (i + 1)..visible_texts.len() {
            let (id_a, txt_a, part_a, ra) = &visible_texts[i];
            let (id_b, txt_b, part_b, rb) = &visible_texts[j];
            if part_a != part_b {
                continue;
            }
            if let Some(top_portal) = active_portal_layer
                && part_a.0 != 0
                && part_a.0 != top_portal
            {
                continue;
            }
            let ox = ra[2].min(rb[2]) - ra[0].max(rb[0]);
            let oy = ra[3].min(rb[3]) - ra[1].max(rb[1]);
            assert!(
                ox <= 1.0 || oy <= 1.0,
                "overlapping painted texts in layer {:?}: {:?} ({id_a:?} [{:.1},{:.1},{:.1},{:.1}]) vs {:?} ({id_b:?} [{:.1},{:.1},{:.1},{:.1}]) ox={:.2} oy={:.2}",
                part_a,
                txt_a,
                ra[0],
                ra[1],
                ra[2],
                ra[3],
                txt_b,
                rb[0],
                rb[1],
                rb[2],
                rb[3],
                ox,
                oy
            );
        }
    }
}
