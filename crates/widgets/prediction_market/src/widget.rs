use std::sync::Arc;

use audio::types::{AudioPriority, SoundCueId, SoundPresetId};
use market_model::{ports::MarketDataSource, prediction::PredictionEventDetail, venue::VenueMask};
use ui::kit::icon::IconName;
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{SoundCueDescriptor, WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::WidgetConfig,
    status::WidgetStatusState,
};

use crate::{
    clock::{PredictionClock, SystemPredictionClock},
    config::{PredictionMarketTabConfig, WidgetMode},
    scene::PredictionSceneScratch,
    service::{PredictionMarketService, PredictionServiceEvent},
    store::{
        GroupedBookSnapshot, PredictionBookEngine, PredictionMarketWarm, ScannerStore, SeriesStore,
        TradeTapeRing, TranslationCache,
    },
    viewport::ChartViewport,
};

pub const WIDGET_ID: WidgetId = WidgetId::new_static("kytrix.prediction_market");
pub const CUE_WHALE_TRADE: SoundCueId = SoundCueId::new("widget.prediction_market.cue.whale_trade");
pub const PREDICTION_MARKET_SOUND_CUES: &[SoundCueDescriptor] = &[SoundCueDescriptor {
    cue_id: CUE_WHALE_TRADE,
    label_key: "widget.prediction_market.cue.whale_trade",
    default_preset: SoundPresetId::new("sonar_lock"),
    priority: AudioPriority::High,
}];

pub struct PredictionMarketWidget {
    config: PredictionMarketTabConfig,
    clock: Arc<dyn PredictionClock>,
    service: PredictionMarketService,
    scanner: ScannerStore,
    series: SeriesStore,
    book: PredictionBookEngine,
    book_snapshot: GroupedBookSnapshot,
    trades: TradeTapeRing,
    viewport: ChartViewport,
    translations: TranslationCache,
    event_detail: Option<PredictionEventDetail>,
    scene_scratch: PredictionSceneScratch,
    events_scratch: Vec<PredictionServiceEvent>,
}

impl PredictionMarketWidget {
    pub const fn tab_config(&self) -> &PredictionMarketTabConfig {
        &self.config
    }

    pub const fn scanner(&self) -> &ScannerStore {
        &self.scanner
    }

    pub const fn series(&self) -> &SeriesStore {
        &self.series
    }

    pub const fn book_snapshot(&self) -> &GroupedBookSnapshot {
        &self.book_snapshot
    }

    pub const fn trades(&self) -> &TradeTapeRing {
        &self.trades
    }

    pub const fn viewport(&self) -> &ChartViewport {
        &self.viewport
    }

    pub const fn event_detail(&self) -> Option<&PredictionEventDetail> {
        self.event_detail.as_ref()
    }

    pub const fn translations(&self) -> &TranslationCache {
        &self.translations
    }

    pub const fn scene_scratch(&self) -> &PredictionSceneScratch {
        &self.scene_scratch
    }
}

impl Widget for PredictionMarketWidget {
    type Config = PredictionMarketTabConfig;
    type Warm = PredictionMarketWarm;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WIDGET_ID,
        "widget.names.prediction_market",
        WidgetCategory::Market,
        IconName::Compass,
        PredictionMarketTabConfig::SCHEMA_VERSION,
    )
    .with_description("widget.descriptions.prediction_market")
    .with_min_size(320.0, 260.0)
    .with_sound_cues(PREDICTION_MARKET_SOUND_CUES);

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let config = init.config.sanitized();
        let clock: Arc<dyn PredictionClock> = Arc::new(SystemPredictionClock);
        let service = PredictionMarketService::new(
            ctx.host.runtime.clone(),
            ctx.host.dispatcher.clone(),
            Arc::clone(&clock),
        );
        let (event_detail, series, viewport, translations, scanner, book_snapshot, trades) =
            match init.warm {
                Some(warm) => (
                    warm.event_detail,
                    warm.series,
                    warm.viewport,
                    warm.translations,
                    warm.scanner,
                    warm.book_snapshot,
                    warm.trades,
                ),
                None => (
                    None,
                    SeriesStore::new(),
                    ChartViewport::default(),
                    TranslationCache::new(),
                    ScannerStore::new(),
                    GroupedBookSnapshot::default(),
                    TradeTapeRing::new(),
                ),
            };
        ctx.set_status(WidgetStatusState::Ready, true);
        Self {
            config,
            clock,
            service,
            scanner,
            series,
            book: PredictionBookEngine::new(),
            book_snapshot,
            trades,
            viewport,
            translations,
            event_detail,
            scene_scratch: PredictionSceneScratch::default(),
            events_scratch: Vec::with_capacity(32),
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.config.mode == WidgetMode::Scanner
            && let Some(source) = ctx.host.service::<dyn MarketDataSource>()
        {
            let _ = self.service.poll_scanner_auto_refresh(
                ctx.is_visible(),
                &source,
                &ctx.host.venue_states,
                &self.config.scanner,
            );
        }
        self.service.drain_into(&mut self.events_scratch);
        let now_ms = self.clock.now_ms();
        let mut scanner_dirty = false;
        for ev in self.events_scratch.drain(..) {
            match ev {
                PredictionServiceEvent::ScannerVenueLoaded { venue, page } => {
                    self.scanner.replace_venue_page(venue, page, now_ms);
                    scanner_dirty = true;
                }
                PredictionServiceEvent::EventDetailLoaded { detail, .. } => {
                    let _ = self.series.sync_event_detail(
                        &detail,
                        &self.config.pinned_market_ids,
                        self.config.drilldown_market_id.as_deref(),
                    );
                    self.event_detail = Some(detail);
                }
                PredictionServiceEvent::SeriesLoaded { range, series, .. } => {
                    self.series.ingest_snapshot(range, &series);
                    if let Some((lo, hi)) = self.series.visible_time_bounds(self.config.range) {
                        self.viewport.set_data_bounds(lo, hi);
                    }
                }
                PredictionServiceEvent::SeriesLive { series, .. } => {
                    self.series.ingest_live(self.config.range, &series);
                    if let Some((lo, hi)) = self.series.visible_time_bounds(self.config.range) {
                        self.viewport.set_data_bounds(lo, hi);
                    }
                }
                PredictionServiceEvent::BookLoaded { book, .. } => {
                    if self.book.apply_snapshot(&book) {
                        self.book.group_into(
                            self.config.book_grouping_mult,
                            crate::store::DEFAULT_BOOK_WINDOW_ROWS,
                            None,
                            &mut self.book_snapshot,
                        );
                    }
                }
                PredictionServiceEvent::BookLive { updates, .. } => {
                    let mut changed = false;
                    for upd in &updates {
                        changed |= self.book.apply_update(upd);
                    }
                    if changed {
                        self.book.group_into(
                            self.config.book_grouping_mult,
                            crate::store::DEFAULT_BOOK_WINDOW_ROWS,
                            None,
                            &mut self.book_snapshot,
                        );
                    }
                }
                PredictionServiceEvent::TradesLoaded { trades, .. } => {
                    self.trades
                        .ingest_batch(&trades, self.config.whale_threshold, false);
                }
                PredictionServiceEvent::TradesLive { trades, .. } => {
                    let outcome =
                        self.trades
                            .ingest_batch(&trades, self.config.whale_threshold, true);
                    if outcome.whale_triggered
                        && self.config.whale_sound_enabled
                        && let Some(audio) = ctx.host.audio()
                    {
                        let _ = audio.play_cue(CUE_WHALE_TRADE.as_str());
                    }
                }
                PredictionServiceEvent::TranslationChunk { locale, items, .. } => {
                    self.translations.insert_batch(locale, items);
                }
                PredictionServiceEvent::ScannerVenueFailed { .. }
                | PredictionServiceEvent::EventDetailFailed { .. }
                | PredictionServiceEvent::SeriesFailed { .. }
                | PredictionServiceEvent::SeriesGapDetected { .. }
                | PredictionServiceEvent::SeriesStreamStatus { .. }
                | PredictionServiceEvent::BookFailed { .. }
                | PredictionServiceEvent::BookGapDetected { .. }
                | PredictionServiceEvent::BookStreamStatus { .. }
                | PredictionServiceEvent::TradesFailed { .. }
                | PredictionServiceEvent::TradesGapDetected { .. }
                | PredictionServiceEvent::TradesStreamStatus { .. }
                | PredictionServiceEvent::TranslationCompleted { .. }
                | PredictionServiceEvent::TranslationStatus { .. } => {}
            }
        }
        if scanner_dirty {
            self.scanner
                .apply_filter_and_sort(&self.config.scanner, now_ms);
        }
    }

    fn referenced_venues(&self) -> VenueMask {
        self.config.referenced_venues()
    }

    fn config(&self) -> Self::Config {
        self.config.clone()
    }

    fn dehydrate(&mut self, _ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        Some(PredictionMarketWarm {
            event_detail: self.event_detail.clone(),
            series: self.series.clone(),
            viewport: self.viewport,
            translations: self.translations.clone(),
            scanner: self.scanner.clone(),
            book_snapshot: self.book_snapshot.clone(),
            trades: self.trades.clone(),
        })
    }

    fn unmount(&mut self, _ctx: &mut WidgetContext<'_>) {
        self.service.shutdown();
    }
}
