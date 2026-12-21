use widget::{contract::Widget, persistence::WidgetConfig};

use crate::{config::MarketIndicesConfig, widget::MarketIndicesWidget};

#[test]
fn descriptor_uses_schema_v2_and_macro_category() {
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.id.as_str(),
        "kytrix.market_indices"
    );
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.config_schema_version,
        MarketIndicesConfig::SCHEMA_VERSION
    );
}
