mod adversarial_probes;
mod fixtures;
mod headless_behavior;
mod layout_locks;
mod perf_invariants;

use market_model::venue::{CapabilityId, VenueId};
use widget::{
    contract::Widget,
    descriptor::{InstrumentCapabilitySpec, InstrumentRole},
};
use widget_hyperliquid_wallet::{
    config::HYPERLIQUID_WALLET_SCHEMA_VERSION, sound::HYPERLIQUID_WALLET_SOUND_CUES,
    widget::HyperliquidWalletWidget,
};

#[test]
fn descriptor_exports_v3_publish_only_contract() {
    let desc = HyperliquidWalletWidget::DESCRIPTOR;
    assert_eq!(desc.id.as_str(), "kytrix.hyperliquid_wallet");
    assert_eq!(
        desc.config_schema_version,
        HYPERLIQUID_WALLET_SCHEMA_VERSION
    );
    assert_eq!(desc.config_schema_version.get(), 3);
    assert_eq!(
        desc.instrument_role,
        InstrumentRole::PublishOnly(
            InstrumentCapabilitySpec::new(CapabilityId::Tickers).with_venue(VenueId::Hyperliquid),
        )
    );
    assert_eq!(desc.sound_cues, HYPERLIQUID_WALLET_SOUND_CUES);
    assert_eq!(desc.sound_cues.len(), 3);
}
