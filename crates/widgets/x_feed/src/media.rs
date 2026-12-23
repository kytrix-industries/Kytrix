use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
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
pub const DEFAULT_MEDIA_BUDGET_BYTES: usize = 64 * 1_024 * 1_024;
pub const AVATAR_MAX_EDGE_PX: u32 = 128;
pub const FEED_TILE_MAX_EDGE_PX: u32 = 1_024;
pub const MEDIA_URL_MAX_BYTES: usize = 2_048;
pub const MAX_MEDIA_URLS: usize = 500 * 3 * 5 + MAX_X_SELECTIONS + MAX_X_SEARCH_PROFILES;

static NEXT_MEDIA_RESOURCE_ID: AtomicU32 = AtomicU32::new(100_000);

pub fn next_media_resource_id() -> ResourceId {
    ResourceId {
        0: NEXT_MEDIA_RESOURCE_ID.fetch_add(1, Ordering::Relaxed),
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub enum MediaTier {
    Avatar = 0,
    #[default]
    FeedTile = 1,
    LightboxFull = 2,
}

impl MediaTier {
    pub const fn max_edge_px(self) -> Option<u32> {
        match self {
            Self::Avatar => Some(AVATAR_MAX_EDGE_PX),
            Self::FeedTile => Some(FEED_TILE_MAX_EDGE_PX),
            Self::LightboxFull => None,
        }
    }
}

pub fn downscale_decoded_image(image: DecodedImage, max_edge: u32) -> DecodedImage {
    let src_w = image.width;
    let src_h = image.height;
    if max_edge == 0 || src_w == 0 || src_h == 0 || (src_w <= max_edge && src_h <= max_edge) {
        return image;
    }
    let expected_len = (src_w as usize)
        .saturating_mul(src_h as usize)
        .saturating_mul(4);
    if image.pixels.len() != expected_len {
        return image;
    }

    let (dst_w, dst_h) = if src_w >= src_h {
        let dw = max_edge;
        let dh = ((u64::from(src_h) * u64::from(max_edge) + u64::from(src_w) / 2)
            / u64::from(src_w))
        .max(1) as u32;
        (dw, dh)
    } else {
        let dh = max_edge;
        let dw = ((u64::from(src_w) * u64::from(max_edge) + u64::from(src_h) / 2)
            / u64::from(src_h))
        .max(1) as u32;
        (dw, dh)
    };

    let src = image.pixels.as_ref();
    let src_w_us = src_w as usize;
    let dst_w_us = dst_w as usize;
    let dst_h_us = dst_h as usize;
    let mut out = vec![0u8; dst_w_us * dst_h_us * 4];

    for dy in 0..dst_h_us {
        let y0 = (dy * src_h as usize) / dst_h_us;
        let y1 = (((dy + 1) * src_h as usize).div_ceil(dst_h_us))
            .min(src_h as usize)
            .max(y0 + 1);
        for dx in 0..dst_w_us {
            let x0 = (dx * src_w_us) / dst_w_us;
            let x1 = (((dx + 1) * src_w_us).div_ceil(dst_w_us))
                .min(src_w_us)
                .max(x0 + 1);
            let mut r = 0u64;
            let mut g = 0u64;
            let mut b = 0u64;
            let mut a = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row_off = sy * src_w_us * 4;
                for sx in x0..x1 {
                    let idx = row_off + sx * 4;
                    r += u64::from(src[idx]);
                    g += u64::from(src[idx + 1]);
                    b += u64::from(src[idx + 2]);
                    a += u64::from(src[idx + 3]);
                    count += 1;
                }
            }
            let half = count / 2;
            let dst_idx = (dy * dst_w_us + dx) * 4;
            out[dst_idx] = ((r + half) / count) as u8;
            out[dst_idx + 1] = ((g + half) / count) as u8;
            out[dst_idx + 2] = ((b + half) / count) as u8;
            out[dst_idx + 3] = ((a + half) / count) as u8;
        }
    }

    DecodedImage {
        width: dst_w,
        height: dst_h,
        pixels: Bytes::from(out),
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

impl MediaEntry {
    fn decoded_bytes(&self) -> usize {
        match self {
            Self::Ready { image, .. } => image.byte_len(),
            Self::Loading | Self::Failed => 0,
        }
    }

    fn resource_id(&self) -> Option<ResourceId> {
        match self {
            Self::Ready { resource_id, .. } => Some(*resource_id),
            Self::Loading | Self::Failed => None,
        }
    }
}

#[derive(Clone, Debug)]
struct MediaCacheSlot {
    entry: MediaEntry,
    tier: MediaTier,
    bytes: usize,
    last_used_seq: u64,
}

#[derive(Clone, Debug)]
pub struct MediaCache {
    entries: AHashMap<SmolStr, MediaCacheSlot>,
    budget_bytes: usize,
    used_bytes: usize,
    access_seq: u64,
    evicted_resource_ids: Vec<ResourceId>,
}

impl Default for MediaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaCache {
    pub fn new() -> Self {
        Self::with_budget_bytes(DEFAULT_MEDIA_BUDGET_BYTES)
    }

    pub fn with_budget_bytes(budget_bytes: usize) -> Self {
        Self {
            entries: AHashMap::with_capacity(128),
            budget_bytes: budget_bytes.max(1),
            used_bytes: 0,
            access_seq: 0,
            evicted_resource_ids: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub const fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub const fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn contains_key(&self, url: &str) -> bool {
        self.entries.contains_key(url)
    }

    pub fn get(&self, url: &str) -> Option<&MediaEntry> {
        self.entries.get(url).map(|slot| &slot.entry)
    }

    pub fn tier_of(&self, url: &str) -> Option<MediaTier> {
        self.entries.get(url).map(|slot| slot.tier)
    }

    pub fn touch(&mut self, url: &str) {
        if let Some(slot) = self.entries.get_mut(url) {
            self.access_seq = self.access_seq.wrapping_add(1).max(1);
            slot.last_used_seq = self.access_seq;
        }
    }

    pub fn take_evicted_resource_ids(&mut self) -> Vec<ResourceId> {
        std::mem::take(&mut self.evicted_resource_ids)
    }

    pub fn insert(&mut self, url: SmolStr, entry: MediaEntry) {
        self.insert_with_tier(url, entry, MediaTier::FeedTile);
    }

    pub fn insert_with_tier(&mut self, url: SmolStr, entry: MediaEntry, tier: MediaTier) {
        let new_bytes = entry.decoded_bytes();
        let new_rid = entry.resource_id();
        self.access_seq = self.access_seq.wrapping_add(1).max(1);
        let seq = self.access_seq;

        if let Some(prev) = self.entries.insert(
            url.clone(),
            MediaCacheSlot {
                entry,
                tier,
                bytes: new_bytes,
                last_used_seq: seq,
            },
        ) {
            self.used_bytes = self.used_bytes.saturating_sub(prev.bytes);
            if let Some(old_rid) = prev.entry.resource_id()
                && Some(old_rid) != new_rid
            {
                self.evicted_resource_ids.push(old_rid);
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(new_bytes);
        self.enforce_budget(Some(url.as_str()));
    }

    pub fn clear(&mut self) {
        for slot in self.entries.values() {
            if let Some(rid) = slot.entry.resource_id() {
                self.evicted_resource_ids.push(rid);
            }
        }
        self.entries.clear();
        self.used_bytes = 0;
        self.access_seq = 0;
    }

    pub fn retain_referenced(&mut self, active_urls: &AHashSet<SmolStr>) -> usize {
        let before = self.entries.len();
        if before == 0 {
            return 0;
        }
        let mut removed_bytes = 0usize;
        let evicted_rids = &mut self.evicted_resource_ids;
        self.entries.retain(|url, slot| {
            if active_urls.contains(url) {
                true
            } else {
                removed_bytes = removed_bytes.saturating_add(slot.bytes);
                if let Some(rid) = slot.entry.resource_id() {
                    evicted_rids.push(rid);
                }
                false
            }
        });
        self.used_bytes = self.used_bytes.saturating_sub(removed_bytes);
        before - self.entries.len()
    }

    fn enforce_budget(&mut self, protected: Option<&str>) {
        while self.used_bytes > self.budget_bytes {
            let oldest = self
                .entries
                .iter()
                .filter(|(k, slot)| slot.bytes > 0 && protected != Some(k.as_str()))
                .min_by_key(|(_, slot)| slot.last_used_seq)
                .map(|(k, _)| k.clone());
            let Some(evict_key) = oldest else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
                if let Some(rid) = removed.entry.resource_id() {
                    self.evicted_resource_ids.push(rid);
                }
            }
        }
        while self.entries.len() > MAX_MEDIA_URLS {
            let oldest = self
                .entries
                .iter()
                .filter(|(k, _)| protected != Some(k.as_str()))
                .min_by_key(|(_, slot)| slot.last_used_seq)
                .map(|(k, _)| k.clone());
            let Some(evict_key) = oldest else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
                if let Some(rid) = removed.entry.resource_id() {
                    self.evicted_resource_ids.push(rid);
                }
            }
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
    pub tier: MediaTier,
}

pub async fn fetch_and_decode(
    store: &dyn MediaStore,
    raw_url: &str,
    bypass_cache: bool,
    runtime: &Handle,
    cancellation: &CancellationToken,
) -> Result<DecodedMediaAsset, XMediaError> {
    fetch_and_decode_for_tier(
        store,
        raw_url,
        bypass_cache,
        MediaTier::FeedTile,
        runtime,
        cancellation,
    )
    .await
}

pub async fn fetch_and_decode_for_tier(
    store: &dyn MediaStore,
    raw_url: &str,
    bypass_cache: bool,
    tier: MediaTier,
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
    let max_edge = tier.max_edge_px();
    let decode_task = runtime.spawn_blocking(move || {
        let decoded = decode_image_bytes(bytes.as_ref())?;
        Ok::<DecodedImage, ui::error::ResourceError>(match max_edge {
            Some(limit) => downscale_decoded_image(decoded, limit),
            None => decoded,
        })
    });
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
        tier,
    })
}
