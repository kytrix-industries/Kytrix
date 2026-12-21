use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use kytrix_model::{
    domains::{MAX_X_SEARCH_PROFILES, MAX_X_SELECTIONS},
    error::KytrixError,
    ports::MediaStore,
};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::resources::{DecodedImage, ResourceId, decode_image_bytes};

pub const MEDIA_MAX_BYTES: usize = 32 * 1_024 * 1_024;
pub const MEDIA_URL_MAX_BYTES: usize = 2_048;
pub const MAX_MEDIA_URLS: usize = 500 * 3 * 5 + MAX_X_SELECTIONS + MAX_X_SEARCH_PROFILES;

static NEXT_MEDIA_RESOURCE_ID: AtomicU32 = AtomicU32::new(100_000);

pub fn next_media_resource_id() -> ResourceId {
    ResourceId {
        0: NEXT_MEDIA_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
    }
}

pub fn plausible_media_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MEDIA_URL_MAX_BYTES
        || url.bytes().any(|byte| byte <= 0x20 || byte == 0x7f)
    {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            if port != "443" {
                return false;
            }
            host
        }
        None => authority,
    };
    matches!(host, "pbs.twimg.com" | "video.twimg.com")
}

pub fn push_plausible_url(url: &str, urls: &mut Vec<SmolStr>, seen: &mut AHashSet<SmolStr>) {
    if urls.len() >= MAX_MEDIA_URLS || !plausible_media_url(url) {
        return;
    }
    let key = SmolStr::new(url);
    if seen.insert(key.clone()) {
        urls.push(key);
    }
}

#[derive(Clone, Debug)]
pub enum MediaEntry {
    Loading,
    Ready {
        resource_id: ResourceId,
        image: Arc<DecodedImage>,
    },
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct MediaCache {
    entries: AHashMap<SmolStr, MediaEntry>,
    order: VecDeque<SmolStr>,
}

impl MediaCache {
    pub fn new() -> Self {
        Self {
            entries: AHashMap::with_capacity(256),
            order: VecDeque::with_capacity(256),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, url: &str) -> bool {
        self.entries.contains_key(url)
    }

    pub fn get(&self, url: &str) -> Option<&MediaEntry> {
        self.entries.get(url)
    }

    pub fn map(&self) -> &AHashMap<SmolStr, MediaEntry> {
        &self.entries
    }

    pub fn insert(&mut self, url: SmolStr, entry: MediaEntry) {
        if !self.entries.contains_key(&url) {
            self.order.push_back(url.clone());
        }
        self.entries.insert(url, entry);
        self.enforce_cap();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub fn retain_referenced(&mut self, active_urls: &AHashSet<SmolStr>) -> usize {
        let before = self.entries.len();
        if before == 0 {
            return 0;
        }
        self.entries.retain(|url, _| active_urls.contains(url));
        if self.entries.len() != before {
            self.order.retain(|url| self.entries.contains_key(url));
        }
        before - self.entries.len()
    }

    fn enforce_cap(&mut self) {
        while self.entries.len() > MAX_MEDIA_URLS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum XMediaError {
    #[error("the X media URL is invalid")]
    InvalidUrl,
    #[error("the X media response was empty")]
    Empty,
    #[error("the X media response is too large")]
    TooLarge,
    #[error("the X media request was cancelled")]
    Cancelled,
    #[error("the X media store failed: {0}")]
    Store(KytrixError),
    #[error("the X media image could not be decoded: {0}")]
    Decode(SmolStr),
}

#[derive(Clone, Debug)]
pub struct DecodedMediaAsset {
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
}

pub async fn fetch_and_decode(
    store: &dyn MediaStore,
    raw_url: &str,
    bypass_cache: bool,
    runtime: &Handle,
    cancellation: &CancellationToken,
) -> Result<DecodedMediaAsset, XMediaError> {
    if !plausible_media_url(raw_url) {
        return Err(XMediaError::InvalidUrl);
    }
    let bytes: Bytes = store
        .fetch(raw_url, bypass_cache, cancellation)
        .await
        .map_err(|error| match error {
            KytrixError::Cancelled => XMediaError::Cancelled,
            other => XMediaError::Store(other),
        })?;
    if bytes.is_empty() {
        store.evict(raw_url).await;
        return Err(XMediaError::Empty);
    }
    if bytes.len() > MEDIA_MAX_BYTES {
        store.evict(raw_url).await;
        return Err(XMediaError::TooLarge);
    }
    let decode_task = runtime.spawn_blocking(move || decode_image_bytes(bytes.as_ref()));
    let decoded = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(XMediaError::Cancelled),
        result = decode_task => match result {
            Ok(Ok(image)) => image,
            Ok(Err(error)) => {
                store.evict(raw_url).await;
                return Err(XMediaError::Decode(format_smolstr!("{error}")));
            }
            Err(error) => {
                return Err(XMediaError::Decode(format_smolstr!("{error}")));
            }
        }
    };
    Ok(DecodedMediaAsset {
        resource_id: next_media_resource_id(),
        image: Arc::new(decoded),
    })
}
