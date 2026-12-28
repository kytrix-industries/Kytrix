use std::{path::PathBuf, sync::Arc};

use market_model::ports::{
    CatalogReader, HyperliquidWalletSource, MarketDataSource, VenueDirectory,
};
use widget::services::WidgetHost;
use widget_hyperliquid_wallet::{
    address_book::HyperliquidAddressBookStore,
    coordinator::{CoordinatorConfig, CoordinatorSources, HyperliquidWalletCoordinator},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HyperliquidAddressBookRecovery {
    pub backup_path: PathBuf,
    pub reason: String,
}

pub struct WidgetHostRuntimeHandles {
    hyperliquid_address_book: Arc<HyperliquidAddressBookStore>,
    hyperliquid_coordinator: Arc<HyperliquidWalletCoordinator>,
}

impl WidgetHostRuntimeHandles {
    pub fn install(
        host: &WidgetHost,
        hyperliquid_wallets_path: PathBuf,
    ) -> (Self, Option<HyperliquidAddressBookRecovery>) {
        let (address_book, recovery) =
            match HyperliquidAddressBookStore::open_at(hyperliquid_wallets_path) {
                Ok((store, rec)) => (
                    Arc::new(store),
                    rec.map(|info| HyperliquidAddressBookRecovery {
                        backup_path: info.backup_path,
                        reason: info.reason.to_string(),
                    }),
                ),
                Err(_) => (
                    Arc::new(HyperliquidAddressBookStore::in_memory_empty()),
                    None,
                ),
            };
        host.services
            .insert::<HyperliquidAddressBookStore>(Arc::clone(&address_book));

        let coordinator = HyperliquidWalletCoordinator::new(
            CoordinatorConfig::default(),
            host.runtime.clone(),
            Arc::clone(&address_book),
            CoordinatorSources {
                wallet_source: host.service::<dyn HyperliquidWalletSource>(),
                market_source: host.service::<dyn MarketDataSource>(),
                catalog: host.service::<dyn CatalogReader>(),
                venue_directory: host.service::<dyn VenueDirectory>(),
            },
            None,
        );
        host.services
            .insert::<HyperliquidWalletCoordinator>(Arc::clone(&coordinator));

        (
            Self {
                hyperliquid_address_book: address_book,
                hyperliquid_coordinator: coordinator,
            },
            recovery,
        )
    }

    pub fn shutdown(&self) {
        self.hyperliquid_coordinator.shutdown();
        let _ = self.hyperliquid_address_book.shutdown();
    }
}

impl Drop for WidgetHostRuntimeHandles {
    fn drop(&mut self) {
        self.shutdown();
    }
}
