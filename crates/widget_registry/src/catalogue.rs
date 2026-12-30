use ui::canvas::CanvasCapability;
use widget::{
    contract::Widget,
    descriptor::WidgetDescriptor,
    registry::{WidgetRegistry, WidgetRegistryError},
};

pub fn all_descriptors() -> Vec<WidgetDescriptor> {
    vec![
        <widget_candlestick::widget::CandlestickWidget as Widget<CanvasCapability>>::DESCRIPTOR,
        widget_order_book::widget::OrderBookWidget::DESCRIPTOR,
        widget_market_trades::widget::MarketTradesWidget::DESCRIPTOR,
        widget_watchlist::widget::WatchlistWidget::DESCRIPTOR,
        widget_liquidations::widget::LiquidationsWidget::DESCRIPTOR,
        widget_market_heatmap::widget::MarketHeatmapWidget::DESCRIPTOR,
        widget_perpetual_metrics::widget::OpenInterestWidget::DESCRIPTOR,
        widget_perpetual_metrics::widget::TopTraderAccountRatioWidget::DESCRIPTOR,
        widget_perpetual_metrics::widget::TopTraderPositionRatioWidget::DESCRIPTOR,
        widget_perpetual_metrics::widget::LongShortAccountRatioWidget::DESCRIPTOR,
        widget_perpetual_metrics::widget::TakerVolumeWidget::DESCRIPTOR,
        widget_crypto_etf::widget::CryptoEtfWidget::DESCRIPTOR,
        widget_market_indices::widget::MarketIndicesWidget::DESCRIPTOR,
        widget_fear_and_greed::widget::FearAndGreedWidget::DESCRIPTOR,
        widget_prediction_market::widget::PredictionMarketWidget::DESCRIPTOR,
        widget_economic_calendar::widget::EconomicCalendarWidget::DESCRIPTOR,
        widget_crypto_wallets::widget::CryptoWalletsWidget::DESCRIPTOR,
        widget_hyperliquid_wallet::widget::HyperliquidWalletWidget::DESCRIPTOR,
        widget_news::widget::NewsWidget::DESCRIPTOR,
        widget_x_feed::widget::XFeedWidget::DESCRIPTOR,
    ]
}

pub fn build_registry(canvas_cap: CanvasCapability) -> Result<WidgetRegistry, WidgetRegistryError> {
    let mut registry = WidgetRegistry::new();

    registry.register_canvas_widget::<widget_candlestick::widget::CandlestickWidget>(canvas_cap)?;
    registry.register_widget::<widget_order_book::widget::OrderBookWidget>()?;
    registry.register_widget::<widget_market_trades::widget::MarketTradesWidget>()?;
    registry.register_widget::<widget_watchlist::widget::WatchlistWidget>()?;
    registry.register_widget::<widget_liquidations::widget::LiquidationsWidget>()?;
    registry.register_widget::<widget_market_heatmap::widget::MarketHeatmapWidget>()?;

    registry.register_widget::<widget_perpetual_metrics::widget::OpenInterestWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TopTraderAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TopTraderPositionRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::LongShortAccountRatioWidget>()?;
    registry.register_widget::<widget_perpetual_metrics::widget::TakerVolumeWidget>()?;

    registry.register_widget::<widget_crypto_etf::widget::CryptoEtfWidget>()?;
    registry.register_widget::<widget_market_indices::widget::MarketIndicesWidget>()?;
    registry.register_widget::<widget_fear_and_greed::widget::FearAndGreedWidget>()?;
    registry.register_widget::<widget_prediction_market::widget::PredictionMarketWidget>()?;
    registry.register_widget::<widget_economic_calendar::widget::EconomicCalendarWidget>()?;

    registry.register_widget::<widget_crypto_wallets::widget::CryptoWalletsWidget>()?;
    registry.register_widget::<widget_hyperliquid_wallet::widget::HyperliquidWalletWidget>()?;

    registry.register_widget::<widget_news::widget::NewsWidget>()?;
    registry.register_widget::<widget_x_feed::widget::XFeedWidget>()?;

    Ok(registry)
}
