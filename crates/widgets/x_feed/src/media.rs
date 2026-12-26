use std::{
    collections::VecDeque,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use kytrix_model::ports::MediaStore;
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::{
    math::clamp_f32,
    resources::{DecodedImage, ResourceId, decode_image_bytes},
    runtime::types::Dispatcher,
};

pub const MEDIA_RESOURCE_ID_BASE: u32 = 0xFC00_0000;
pub const AVATAR_RESOURCE_ID_BASE: u32 = 0xFC00_0000;
pub const THUMBNAIL_RESOURCE_ID_BASE: u32 = 0xFC40_0000;
pub const LIGHTBOX_RESOURCE_ID_BASE: u32 = 0xFC80_0000;
const RESOURCE_OFFSET_MASK: u32 = 0x003F_FFFF;

pub const AVATAR_MAX_DIM_PX: u32 = 96;
pub const THUMBNAIL_MAX_W_PX: u32 = 520;
pub const THUMBNAIL_MAX_H_PX: u32 = 300;
pub const LIGHTBOX_MAX_DIM_PX: u32 = 2048;

pub const AVATAR_CACHE_CAP: usize = 128;
pub const THUMBNAIL_CACHE_CAP: usize = 48;
pub const LIGHTBOX_CACHE_CAP: usize = 8;
pub const NEGATIVE_CACHE_CAP: usize = 256;
pub const FOLLOW_GROUP_PALETTE_LEN: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaTier {
    Avatar,
    Thumbnail,
    Lightbox,
}

impl MediaTier {
    const fn index(self) -> usize {
        match self {
            Self::Avatar => 0,
            Self::Thumbnail => 1,
            Self::Lightbox => 2,
        }
    }

    const fn base_id(self) -> u32 {
        match self {
            Self::Avatar => AVATAR_RESOURCE_ID_BASE,
            Self::Thumbnail => THUMBNAIL_RESOURCE_ID_BASE,
            Self::Lightbox => LIGHTBOX_RESOURCE_ID_BASE,
        }
    }

    const fn cache_cap(self) -> usize {
        match self {
            Self::Avatar => AVATAR_CACHE_CAP,
            Self::Thumbnail => THUMBNAIL_CACHE_CAP,
            Self::Lightbox => LIGHTBOX_CACHE_CAP,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CachedMediaImage {
    pub resource_id: ResourceId,
    pub image: Arc<DecodedImage>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub enum MediaReadyEvent {
    Loaded {
        tier: MediaTier,
        url: SmolStr,
        resource_id: ResourceId,
        image: Arc<DecodedImage>,
    },
    Failed {
        tier: MediaTier,
        url: SmolStr,
    },
}

enum RawDecodeMessage {
    Loaded {
        tier: MediaTier,
        url: SmolStr,
        image: Arc<DecodedImage>,
    },
    Failed {
        tier: MediaTier,
        url: SmolStr,
    },
}

struct LruSlot {
    entry: CachedMediaImage,
    last_used_seq: u64,
}

pub fn is_blocked_media_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return true;
    }
    let after_scheme = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else {
        return true;
    };
    let host_end = after_scheme
        .find(['/', '?', '#', ':'])
        .unwrap_or(after_scheme.len());
    let host = &after_scheme[..host_end];
    host.is_empty() || host.eq_ignore_ascii_case("abs.twimg.com")
}

pub fn initials_monogram(display_name: &str, username: &str) -> SmolStr {
    let primary = display_name.trim();
    let fallback = username.trim().trim_start_matches('@');
    let source = if !primary.is_empty() {
        primary
    } else {
        fallback
    };
    if source.is_empty() {
        return SmolStr::new_static("?");
    }

    let words: Vec<&str> = source
        .split(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | '.'))
        .filter(|w| !w.is_empty())
        .collect();

    let first_alnum = |s: &str| -> Option<char> { s.chars().find(|c| c.is_alphanumeric()) };

    if let Some(first_ch) = words.first().and_then(|w| first_alnum(w)) {
        if !first_ch.is_ascii() {
            let mut buf = [0u8; 4];
            return SmolStr::new(first_ch.encode_utf8(&mut buf));
        }
        if words.len() >= 2
            && let Some(second_ch) = words[1..].iter().find_map(|w| first_alnum(w))
            && second_ch.is_ascii()
        {
            let pair = [
                first_ch.to_ascii_uppercase() as u8,
                second_ch.to_ascii_uppercase() as u8,
            ];
            if let Ok(s) = std::str::from_utf8(&pair) {
                return SmolStr::new_inline(s);
            }
        }
        let mut ascii_chars = words[0].chars().filter(char::is_ascii_alphanumeric);
        let c0 = ascii_chars.next();
        let c1 = ascii_chars.next();
        if let (Some(a), Some(b)) = (c0, c1) {
            let pair = [a.to_ascii_uppercase() as u8, b.to_ascii_uppercase() as u8];
            if let Ok(s) = std::str::from_utf8(&pair) {
                return SmolStr::new_inline(s);
            }
        }
        let single = [first_ch.to_ascii_uppercase() as u8];
        if let Ok(s) = std::str::from_utf8(&single) {
            return SmolStr::new_inline(s);
        }
    }

    SmolStr::new_static("?")
}

pub fn avatar_palette_index(x_user_id: u64, username: &str) -> usize {
    let hash = if x_user_id != 0 {
        let mut x = x_user_id.wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    } else {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for &b in username.as_bytes() {
            h ^= u64::from(b.to_ascii_lowercase());
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    };
    (hash as usize) % FOLLOW_GROUP_PALETTE_LEN
}

fn bilinear_resample_rect(
    src: &[u8],
    src_w: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    if crop_w == dst_w && crop_h == dst_h {
        let row_bytes = (dst_w as usize) * 4;
        for dy in 0..dst_h {
            let src_start = (((crop_y + dy) as usize) * (src_w as usize) + (crop_x as usize)) * 4;
            let dst_start = (dy as usize) * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
        return out;
    }

    let ratio_x = crop_w as f32 / dst_w as f32;
    let ratio_y = crop_h as f32 / dst_h as f32;
    let max_x = crop_w.saturating_sub(1) as f32;
    let max_y = crop_h.saturating_sub(1) as f32;

    for dy in 0..dst_h {
        let sy_f = (dy as f32 + 0.5) * ratio_y - 0.5;
        let sy0 = clamp_f32(sy_f.floor(), 0.0, max_y) as u32;
        let sy1 = (sy0 + 1).min(crop_h.saturating_sub(1));
        let fy = clamp_f32(sy_f - sy0 as f32, 0.0, 1.0);
        let wy0 = 1.0 - fy;
        let row0 = ((crop_y + sy0) as usize) * (src_w as usize);
        let row1 = ((crop_y + sy1) as usize) * (src_w as usize);

        for dx in 0..dst_w {
            let sx_f = (dx as f32 + 0.5) * ratio_x - 0.5;
            let sx0 = clamp_f32(sx_f.floor(), 0.0, max_x) as u32;
            let sx1 = (sx0 + 1).min(crop_w.saturating_sub(1));
            let fx = clamp_f32(sx_f - sx0 as f32, 0.0, 1.0);
            let wx0 = 1.0 - fx;

            let i00 = (row0 + (crop_x + sx0) as usize) * 4;
            let i10 = (row0 + (crop_x + sx1) as usize) * 4;
            let i01 = (row1 + (crop_x + sx0) as usize) * 4;
            let i11 = (row1 + (crop_x + sx1) as usize) * 4;

            let w00 = wx0 * wy0;
            let w10 = fx * wy0;
            let w01 = wx0 * fy;
            let w11 = fx * fy;

            let dst = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            for c in 0..4 {
                let v = src[i00 + c] as f32 * w00
                    + src[i10 + c] as f32 * w10
                    + src[i01 + c] as f32 * w01
                    + src[i11 + c] as f32 * w11;
                out[dst + c] = clamp_f32(v.round(), 0.0, 255.0) as u8;
            }
        }
    }

    out
}

fn validate_decoded(decoded: &DecodedImage) -> bool {
    if decoded.width == 0 || decoded.height == 0 {
        return false;
    }
    let expected = (decoded.width as usize)
        .checked_mul(decoded.height as usize)
        .and_then(|n| n.checked_mul(4));
    expected.is_some_and(|len| decoded.pixels.len() == len)
}

pub fn downscale_center_crop_square(decoded: DecodedImage, max_dim: u32) -> Option<DecodedImage> {
    if !validate_decoded(&decoded) || max_dim == 0 {
        return None;
    }
    let src_w = decoded.width;
    let src_h = decoded.height;
    if src_w == src_h && src_w <= max_dim {
        return Some(decoded);
    }
    let side = src_w.min(src_h);
    let crop_x = (src_w - side) / 2;
    let crop_y = (src_h - side) / 2;
    let target = side.min(max_dim).max(1);
    let out = bilinear_resample_rect(
        decoded.pixels.as_ref(),
        src_w,
        crop_x,
        crop_y,
        side,
        side,
        target,
        target,
    );
    Some(DecodedImage::from_linear_premul_srgba8(
        target,
        target,
        Bytes::from(out),
    ))
}

pub fn downscale_fit_bounds(decoded: DecodedImage, max_w: u32, max_h: u32) -> Option<DecodedImage> {
    if !validate_decoded(&decoded) || max_w == 0 || max_h == 0 {
        return None;
    }
    let src_w = decoded.width;
    let src_h = decoded.height;
    if src_w <= max_w && src_h <= max_h {
        return Some(decoded);
    }
    let scale = (max_w as f32 / src_w as f32).min(max_h as f32 / src_h as f32);
    let dst_w = clamp_f32((src_w as f32 * scale).round(), 1.0, max_w as f32) as u32;
    let dst_h = clamp_f32((src_h as f32 * scale).round(), 1.0, max_h as f32) as u32;
    let out = bilinear_resample_rect(
        decoded.pixels.as_ref(),
        src_w,
        0,
        0,
        src_w,
        src_h,
        dst_w,
        dst_h,
    );
    Some(DecodedImage::from_linear_premul_srgba8(
        dst_w,
        dst_h,
        Bytes::from(out),
    ))
}

pub fn decode_for_tier(bytes: &[u8], tier: MediaTier) -> Option<DecodedImage> {
    let decoded = decode_image_bytes(bytes).ok()?;
    match tier {
        MediaTier::Avatar => downscale_center_crop_square(decoded, AVATAR_MAX_DIM_PX),
        MediaTier::Thumbnail => {
            downscale_fit_bounds(decoded, THUMBNAIL_MAX_W_PX, THUMBNAIL_MAX_H_PX)
        }
        MediaTier::Lightbox => {
            downscale_fit_bounds(decoded, LIGHTBOX_MAX_DIM_PX, LIGHTBOX_MAX_DIM_PX)
        }
    }
}

pub struct MediaController {
    runtime: Handle,
    dispatcher: Dispatcher,
    session_cancel: CancellationToken,
    caches: [AHashMap<SmolStr, LruSlot>; 3],
    use_seq: u64,
    in_flight: AHashSet<(MediaTier, SmolStr)>,
    negative_cache: AHashSet<SmolStr>,
    negative_order: VecDeque<SmolStr>,
    ready_tx: Sender<RawDecodeMessage>,
    ready_rx: Receiver<RawDecodeMessage>,
    next_offsets: [u32; 3],
    media_gen: u64,
}

impl Drop for MediaController {
    fn drop(&mut self) {
        self.session_cancel.cancel();
    }
}

impl MediaController {
    pub fn new(runtime: Handle, dispatcher: Dispatcher) -> Self {
        let (ready_tx, ready_rx) = mpsc::channel();
        Self {
            runtime,
            dispatcher,
            session_cancel: CancellationToken::new(),
            caches: [AHashMap::new(), AHashMap::new(), AHashMap::new()],
            use_seq: 0,
            in_flight: AHashSet::new(),
            negative_cache: AHashSet::new(),
            negative_order: VecDeque::new(),
            ready_tx,
            ready_rx,
            next_offsets: [1, 1, 1],
            media_gen: 0,
        }
    }

    pub const fn media_gen(&self) -> u64 {
        self.media_gen
    }

    pub fn cache_len(&self, tier: MediaTier) -> usize {
        self.caches[tier.index()].len()
    }

    pub fn negative_cache_len(&self) -> usize {
        self.negative_cache.len()
    }

    pub fn is_failed(&self, url: &str) -> bool {
        self.negative_cache.contains(url)
    }

    pub fn is_in_flight(&self, tier: MediaTier, url: &str) -> bool {
        self.in_flight.contains(&(tier, SmolStr::new(url)))
    }

    pub fn peek(&self, tier: MediaTier, url: &str) -> Option<CachedMediaImage> {
        self.caches[tier.index()].get(url).map(|s| s.entry.clone())
    }

    pub fn get(&mut self, tier: MediaTier, url: &str) -> Option<CachedMediaImage> {
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let slot = self.caches[tier.index()].get_mut(url)?;
        slot.last_used_seq = seq;
        Some(slot.entry.clone())
    }

    pub fn request(&mut self, tier: MediaTier, url: &str, store: &Arc<dyn MediaStore>) -> bool {
        let trimmed = url.trim();
        if is_blocked_media_url(trimmed) {
            self.record_negative(SmolStr::new(trimmed));
            return false;
        }
        if self.negative_cache.contains(trimmed) || self.caches[tier.index()].contains_key(trimmed)
        {
            return false;
        }
        let url_key = SmolStr::new(trimmed);
        if !self.in_flight.insert((tier, url_key.clone())) {
            return false;
        }

        let store = Arc::clone(store);
        let rt = self.runtime.clone();
        let disp = self.dispatcher.clone();
        let tx = self.ready_tx.clone();
        let cancel = self.session_cancel.child_token();

        self.runtime.spawn(async move {
            let fetched = store.fetch(url_key.as_str(), false, &cancel).await;
            if cancel.is_cancelled() {
                return;
            }
            let decoded = match fetched {
                Ok(bytes) => rt
                    .spawn_blocking(move || decode_for_tier(&bytes, tier))
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            if cancel.is_cancelled() {
                return;
            }
            let msg = match decoded {
                Some(img) => RawDecodeMessage::Loaded {
                    tier,
                    url: url_key,
                    image: Arc::new(img),
                },
                None => RawDecodeMessage::Failed { tier, url: url_key },
            };
            if tx.send(msg).is_ok() {
                disp.wake();
            }
        });
        true
    }

    pub fn poll(&mut self) -> Vec<MediaReadyEvent> {
        let mut events = Vec::new();
        while let Ok(msg) = self.ready_rx.try_recv() {
            match msg {
                RawDecodeMessage::Loaded { tier, url, image } => {
                    self.in_flight.remove(&(tier, url.clone()));
                    let resource_id = self.alloc_resource_id(tier);
                    let cached = CachedMediaImage {
                        resource_id,
                        width: image.width,
                        height: image.height,
                        image: Arc::clone(&image),
                    };
                    self.insert_lru(tier, url.clone(), cached);
                    self.media_gen = self.media_gen.wrapping_add(1);
                    events.push(MediaReadyEvent::Loaded {
                        tier,
                        url,
                        resource_id,
                        image,
                    });
                }
                RawDecodeMessage::Failed { tier, url } => {
                    self.in_flight.remove(&(tier, url.clone()));
                    self.record_negative(url.clone());
                    self.media_gen = self.media_gen.wrapping_add(1);
                    events.push(MediaReadyEvent::Failed { tier, url });
                }
            }
        }
        events
    }

    pub fn clear(&mut self) {
        self.session_cancel.cancel();
        self.session_cancel = CancellationToken::new();
        self.in_flight.clear();
        for cache in &mut self.caches {
            cache.clear();
        }
        self.negative_cache.clear();
        self.negative_order.clear();
        while self.ready_rx.try_recv().is_ok() {}
        self.media_gen = self.media_gen.wrapping_add(1);
    }

    fn alloc_resource_id(&mut self, tier: MediaTier) -> ResourceId {
        let idx = tier.index();
        let offset = self.next_offsets[idx];
        let mut next = offset.wrapping_add(1) & RESOURCE_OFFSET_MASK;
        if next == 0 {
            next = 1;
        }
        self.next_offsets[idx] = next;
        ResourceId {
            0: tier.base_id() | offset,
        }
    }

    fn insert_lru(&mut self, tier: MediaTier, url: SmolStr, entry: CachedMediaImage) {
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let idx = tier.index();
        let cap = tier.cache_cap();
        if let Some(existing) = self.caches[idx].get_mut(url.as_str()) {
            existing.entry = entry;
            existing.last_used_seq = seq;
            return;
        }
        if self.caches[idx].len() >= cap {
            let evict_key = self.caches[idx]
                .iter()
                .min_by_key(|(_, slot)| slot.last_used_seq)
                .map(|(k, _)| k.clone());
            if let Some(key) = evict_key {
                self.caches[idx].remove(&key);
            }
        }
        self.caches[idx].insert(
            url,
            LruSlot {
                entry,
                last_used_seq: seq,
            },
        );
    }

    fn record_negative(&mut self, url: SmolStr) {
        if url.is_empty() || self.negative_cache.contains(url.as_str()) {
            return;
        }
        while self.negative_cache.len() >= NEGATIVE_CACHE_CAP {
            if let Some(oldest) = self.negative_order.pop_front() {
                self.negative_cache.remove(&oldest);
            } else {
                break;
            }
        }
        if self.negative_cache.insert(url.clone()) {
            self.negative_order.push_back(url);
        }
    }
}
