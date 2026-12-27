use data_core::error::LocalizedError;
use smol_str::SmolStr;
use thiserror::Error;

use crate::{
    instrument::ListingKey,
    venue::{CapabilityId, VenueId, VenueRoute},
};

const _: () = assert!(std::mem::size_of::<MarketError>() <= 32);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsupportedCapability {
    pub route: VenueRoute,
    pub capability: CapabilityId,
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum MarketError {
    #[error("venue {0:?} is not loaded")]
    VenueNotLoaded(VenueId),
    #[error("credentials are required for venue {0:?}")]
    CredentialsRequired(VenueId),
    #[error("capability {:?} is unsupported on route {:?}", .0.capability, .0.route)]
    UnsupportedCapability(Box<UnsupportedCapability>),
    #[error("listing not found: {0:?}")]
    ListingNotFound(Box<ListingKey>),
    #[error("no orderbook exists for this market")]
    NoOrderBook,
    #[error("rate limited by venue")]
    RateLimited,
    #[error("network error: {reason}")]
    Network { reason: SmolStr, retryable: bool },
    #[error("request timed out")]
    Timeout,
    #[error("protocol error: {reason}")]
    Protocol { reason: SmolStr },
    #[error("invalid request: {reason}")]
    InvalidRequest { reason: SmolStr },
    #[error("request cancelled")]
    Cancelled,
    #[error("market service closed")]
    ServiceClosed,
}

impl MarketError {
    pub fn unsupported_capability(route: VenueRoute, capability: CapabilityId) -> Self {
        Self::UnsupportedCapability(Box::new(UnsupportedCapability { route, capability }))
    }

    pub fn listing_not_found(listing: ListingKey) -> Self {
        Self::ListingNotFound(Box::new(listing))
    }

    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited
                | Self::Timeout
                | Self::Network {
                    retryable: true,
                    ..
                }
        )
    }
}

impl LocalizedError for MarketError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::VenueNotLoaded(_) => "common.market_not_loaded",
            Self::CredentialsRequired(_) => {
                "window.market_participants.credentials_required_message"
            }
            Self::UnsupportedCapability(_) => "error.market.unsupported_capability",
            Self::ListingNotFound(_) => "error.market.listing_not_found",
            Self::NoOrderBook => "error.market.no_order_book",
            Self::RateLimited => "error.market.rate_limited",
            Self::Network { .. } => "error.market.network",
            Self::Timeout => "error.market.timeout",
            Self::Protocol { .. } => "error.market.protocol",
            Self::InvalidRequest { .. } => "error.market.invalid_request",
            Self::Cancelled => "error.market.cancelled",
            Self::ServiceClosed => "error.market.service_closed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VenueLoadState {
    Unloaded,
    Loading,
    Loaded,
    Failed(MarketError),
}
