use std::{
    collections::VecDeque,
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
};

use ahash::{AHashMap, AHashSet};
use bytes::Bytes;
use kytrix_model::{ports::MediaStore, session::AccountIdentity};
use smallvec::SmallVec;
use smol_str::SmolStr;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use ui::{
    math::{ScaleFactor, clamp_f32},
    resources::{DecodedImage, ParsedSvg, ResourceId, decode_image_bytes},
    runtime::types::Dispatcher,
};

pub const AVATAR_RESOURCE_ID_BASE: u32 = 0xFD00_0000;
const MAX_REMOTE_AVATAR_DIM_PX: u32 = 256;
const MAX_L1_CACHE_ENTRIES: usize = 64;

enum ReadyAvatar {
    Loaded {
        url: SmolStr,
        image: Arc<DecodedImage>,
    },
    Failed {
        url: SmolStr,
    },
    FallbackLoaded {
        seed: SmolStr,
        dim: u32,
        image: Arc<DecodedImage>,
    },
}

pub fn display_name_or_id(identity: &AccountIdentity) -> &str {
    if identity.display_name.trim().is_empty() {
        identity.user_id.as_str()
    } else {
        identity.display_name.as_str()
    }
}

fn json_escape_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn generate_gaze_avatar_svg(seed: &str) -> String {
    static STYLE: OnceLock<Option<dicebear_core::Style>> = OnceLock::new();
    let style = STYLE
        .get_or_init(|| dicebear_core::Style::from_str(dicebear_styles::GAZE).ok())
        .as_ref();
    let Some(style) = style else {
        return String::new();
    };
    let escaped = json_escape_string(seed);
    let payload = format!("{{\"seed\":{escaped}}}");
    let options = payload.parse().unwrap_or_default();
    dicebear_core::Avatar::new(style, options)
        .map(|avatar| avatar.to_svg().to_owned())
        .unwrap_or_default()
}

pub fn rasterize_svg_rgba(svg: &str, size_px: u32) -> Option<(u32, u32, Vec<u8>)> {
    if size_px == 0 || svg.trim().is_empty() {
        return None;
    }
    let dim = size_px.min(1024);
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let natural = tree.size();
    let nw = natural.width().max(1.0);
    let nh = natural.height().max(1.0);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(dim, dim)?;
    let transform = resvg::tiny_skia::Transform::from_scale(dim as f32 / nw, dim as f32 / nh);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some((dim, dim, pixmap.take()))
}

fn decode_and_resize_avatar(bytes: &[u8]) -> Option<DecodedImage> {
    let decoded = decode_image_bytes(bytes).ok()?;
    let src_w = decoded.width;
    let src_h = decoded.height;
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let expected_len = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(4))?;
    if decoded.pixels.len() != expected_len {
        return None;
    }
    if src_w == src_h && src_w <= MAX_REMOTE_AVATAR_DIM_PX {
        return Some(decoded);
    }

    let side = src_w.min(src_h);
    let crop_x = (src_w - side) / 2;
    let crop_y = (src_h - side) / 2;
    let target = side.min(MAX_REMOTE_AVATAR_DIM_PX);
    let src = decoded.pixels.as_ref();
    let mut out = vec![0u8; (target as usize) * (target as usize) * 4];

    if side == target {
        let row_bytes = (target as usize) * 4;
        for dy in 0..target {
            let src_start = (((crop_y + dy) as usize) * (src_w as usize) + (crop_x as usize)) * 4;
            let dst_start = (dy as usize) * row_bytes;
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
    } else {
        let ratio = side as f32 / target as f32;
        let max_coord = (side - 1) as f32;
        for dy in 0..target {
            let sy_f = (dy as f32 + 0.5) * ratio - 0.5;
            let sy0 = clamp_f32(sy_f.floor(), 0.0, max_coord) as u32;
            let sy1 = (sy0 + 1).min(side - 1);
            let fy = clamp_f32(sy_f - sy0 as f32, 0.0, 1.0);
            let wy0 = 1.0 - fy;
            let row0 = ((crop_y + sy0) as usize) * (src_w as usize);
            let row1 = ((crop_y + sy1) as usize) * (src_w as usize);
            for dx in 0..target {
                let sx_f = (dx as f32 + 0.5) * ratio - 0.5;
                let sx0 = clamp_f32(sx_f.floor(), 0.0, max_coord) as u32;
                let sx1 = (sx0 + 1).min(side - 1);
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

                let dst = ((dy as usize) * (target as usize) + (dx as usize)) * 4;
                for c in 0..4 {
                    let v = src[i00 + c] as f32 * w00
                        + src[i10 + c] as f32 * w10
                        + src[i01 + c] as f32 * w01
                        + src[i11 + c] as f32 * w11;
                    out[dst + c] = clamp_f32(v.round(), 0.0, 255.0) as u8;
                }
            }
        }
    }

    Some(DecodedImage::from_linear_premul_srgba8(
        target,
        target,
        Bytes::from(out),
    ))
}

fn physical_dim(logical_size_px: f32, scale: ScaleFactor) -> u32 {
    let l = if logical_size_px.is_finite() && logical_size_px > 1.0 {
        logical_size_px
    } else {
        1.0
    };
    let s = if scale.value().is_finite() && scale.value() > 1.0 {
        scale.value()
    } else {
        1.0
    };
    clamp_f32((l * s).round(), 1.0, 1024.0) as u32
}

type FallbackEntry = (u32, ResourceId, Arc<DecodedImage>);

pub struct AvatarController {
    remote_images: AHashMap<SmolStr, (ResourceId, Arc<DecodedImage>)>,
    fallback_rasters: AHashMap<SmolStr, SmallVec<[FallbackEntry; 2]>>,
    fallback_in_flight: AHashSet<(SmolStr, u32)>,
    in_flight: AHashSet<SmolStr>,
    failed_urls: AHashSet<SmolStr>,
    failed_order: VecDeque<SmolStr>,
    executor: Option<(Handle, Dispatcher)>,
    placeholder: (ResourceId, Arc<DecodedImage>),
    session_cancel: CancellationToken,
    ready_tx: Sender<ReadyAvatar>,
    ready_rx: Receiver<ReadyAvatar>,
    next_id_offset: u32,
    avatar_gen: u64,
}

impl Default for AvatarController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AvatarController {
    fn drop(&mut self) {
        self.session_cancel.cancel();
    }
}

impl AvatarController {
    pub fn new() -> Self {
        let (ready_tx, ready_rx) = mpsc::channel();
        let placeholder_img = Arc::new(DecodedImage::from_linear_premul_srgba8(
            1,
            1,
            Bytes::from_static(&[38, 38, 46, 220]),
        ));
        Self {
            remote_images: AHashMap::with_capacity(8),
            fallback_rasters: AHashMap::with_capacity(8),
            fallback_in_flight: AHashSet::with_capacity(4),
            in_flight: AHashSet::with_capacity(4),
            failed_urls: AHashSet::with_capacity(4),
            failed_order: VecDeque::with_capacity(4),
            executor: None,
            placeholder: (
                ResourceId {
                    0: AVATAR_RESOURCE_ID_BASE,
                },
                placeholder_img,
            ),
            session_cancel: CancellationToken::new(),
            ready_tx,
            ready_rx,
            next_id_offset: 1,
            avatar_gen: 0,
        }
    }

    pub fn set_executor(&mut self, runtime: Handle, dispatcher: Dispatcher) {
        self.executor = Some((runtime, dispatcher));
    }

    pub const fn avatar_gen(&self) -> u64 {
        self.avatar_gen
    }

    pub fn has_failed_url(&self, url: &str) -> bool {
        self.failed_urls.contains(url)
    }

    pub fn clear_session(&mut self) {
        self.session_cancel.cancel();
        self.session_cancel = CancellationToken::new();
        self.in_flight.clear();
        self.fallback_in_flight.clear();
        self.failed_urls.clear();
        self.failed_order.clear();
        self.remote_images.clear();
        self.avatar_gen = self.avatar_gen.wrapping_add(1);
    }

    pub fn ensure_loaded(
        &mut self,
        identity: &AccountIdentity,
        avatar_store: &Arc<dyn MediaStore>,
        runtime: &Handle,
        dispatcher: &Dispatcher,
    ) {
        if self.executor.is_none() {
            self.executor = Some((runtime.clone(), dispatcher.clone()));
        }
        let Some(url) = identity.primary_avatar_url() else {
            return;
        };
        if url.is_empty()
            || self.failed_urls.contains(url)
            || self.remote_images.contains_key(url)
            || self.in_flight.contains(url)
        {
            return;
        }

        let url_key = SmolStr::new(url);
        self.in_flight.insert(url_key.clone());

        let store = Arc::clone(avatar_store);
        let rt = runtime.clone();
        let disp = dispatcher.clone();
        let tx = self.ready_tx.clone();
        let cancel = self.session_cancel.child_token();

        runtime.spawn(async move {
            let fetched = store.fetch(url_key.as_str(), false, &cancel).await;
            if cancel.is_cancelled() {
                return;
            }
            let decoded = match fetched {
                Ok(bytes) => rt
                    .spawn_blocking(move || decode_and_resize_avatar(&bytes))
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            if cancel.is_cancelled() {
                return;
            }
            let msg = match decoded {
                Some(img) => ReadyAvatar::Loaded {
                    url: url_key,
                    image: Arc::new(img),
                },
                None => ReadyAvatar::Failed { url: url_key },
            };
            if tx.send(msg).is_ok() {
                disp.wake();
            }
        });
    }

    pub fn poll_ready(&mut self) -> bool {
        let mut loaded_any = false;
        while let Ok(msg) = self.ready_rx.try_recv() {
            match msg {
                ReadyAvatar::Loaded { url, image } => {
                    self.in_flight.remove(url.as_str());
                    if self.remote_images.len() >= MAX_L1_CACHE_ENTRIES
                        && let Some(evict_key) = self.remote_images.keys().next().cloned()
                    {
                        self.remote_images.remove(&evict_key);
                    }
                    let id = self.alloc_resource_id();
                    self.remote_images.insert(url, (id, image));
                    self.avatar_gen = self.avatar_gen.wrapping_add(1);
                    loaded_any = true;
                }
                ReadyAvatar::Failed { url } => {
                    self.in_flight.remove(url.as_str());
                    if !self.failed_urls.contains(url.as_str()) {
                        if self.failed_urls.len() >= MAX_L1_CACHE_ENTRIES
                            && let Some(oldest) = self.failed_order.pop_front()
                        {
                            self.failed_urls.remove(&oldest);
                        }
                        if self.failed_urls.insert(url.clone()) {
                            self.failed_order.push_back(url);
                        }
                    }
                    self.avatar_gen = self.avatar_gen.wrapping_add(1);
                    loaded_any = true;
                }
                ReadyAvatar::FallbackLoaded { seed, dim, image } => {
                    self.fallback_in_flight.remove(&(seed.clone(), dim));
                    let already_cached = self
                        .fallback_rasters
                        .get(&seed)
                        .is_some_and(|entries| entries.iter().any(|(d, _, _)| *d == dim));
                    if !already_cached {
                        if self.fallback_rasters.len() >= MAX_L1_CACHE_ENTRIES
                            && !self.fallback_rasters.contains_key(&seed)
                            && let Some(evict_key) = self.fallback_rasters.keys().next().cloned()
                        {
                            self.fallback_rasters.remove(&evict_key);
                        }
                        let id = self.alloc_resource_id();
                        self.fallback_rasters
                            .entry(seed)
                            .or_default()
                            .push((dim, id, image));
                        self.avatar_gen = self.avatar_gen.wrapping_add(1);
                        loaded_any = true;
                    }
                }
            }
        }
        loaded_any
    }

    pub fn resolve_for_identity(
        &mut self,
        identity: &AccountIdentity,
        logical_size_px: f32,
        scale: ScaleFactor,
    ) -> (ResourceId, Arc<DecodedImage>) {
        if let Some(url) = identity.primary_avatar_url() {
            if let Some((id, img)) = self.remote_images.get(url) {
                return (*id, Arc::clone(img));
            }
            if self.in_flight.contains(url) {
                return (self.placeholder.0, Arc::clone(&self.placeholder.1));
            }
        }

        let seed = display_name_or_id(identity);
        let dim = physical_dim(logical_size_px, scale);
        if let Some(entries) = self.fallback_rasters.get(seed)
            && let Some((_, id, img)) = entries.iter().find(|(d, _, _)| *d == dim)
        {
            return (*id, Arc::clone(img));
        }

        if let Some((runtime, dispatcher)) = &self.executor {
            let key = (SmolStr::new(seed), dim);
            if self.fallback_in_flight.insert(key.clone()) {
                let (seed_key, dim_val) = key;
                let tx = self.ready_tx.clone();
                let disp = dispatcher.clone();
                let cancel = self.session_cancel.child_token();
                runtime.spawn_blocking(move || {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let svg = generate_gaze_avatar_svg(seed_key.as_str());
                    if cancel.is_cancelled() {
                        return;
                    }
                    let decoded = ParsedSvg::parse(svg.as_bytes())
                        .and_then(|parsed| parsed.rasterize(dim_val, dim_val))
                        .unwrap_or_else(|_| {
                            DecodedImage::from_linear_premul_srgba8(
                                1,
                                1,
                                Bytes::from_static(&[0, 0, 0, 0]),
                            )
                        });
                    if cancel.is_cancelled() {
                        return;
                    }
                    if tx
                        .send(ReadyAvatar::FallbackLoaded {
                            seed: seed_key,
                            dim: dim_val,
                            image: Arc::new(decoded),
                        })
                        .is_ok()
                    {
                        disp.wake();
                    }
                });
            }
            return (self.placeholder.0, Arc::clone(&self.placeholder.1));
        }

        let svg = generate_gaze_avatar_svg(seed);
        let decoded = ParsedSvg::parse(svg.as_bytes())
            .and_then(|parsed| parsed.rasterize(dim, dim))
            .unwrap_or_else(|_| {
                DecodedImage::from_linear_premul_srgba8(1, 1, Bytes::from_static(&[0, 0, 0, 0]))
            });
        let img = Arc::new(decoded);
        let id = self.alloc_resource_id();
        if self.fallback_rasters.len() >= MAX_L1_CACHE_ENTRIES
            && let Some(evict_key) = self.fallback_rasters.keys().next().cloned()
        {
            self.fallback_rasters.remove(&evict_key);
        }
        self.fallback_rasters
            .entry(SmolStr::new(seed))
            .or_default()
            .push((dim, id, Arc::clone(&img)));
        (id, img)
    }

    fn alloc_resource_id(&mut self) -> ResourceId {
        let offset = self.next_id_offset;
        self.next_id_offset = self.next_id_offset.wrapping_add(1) & 0x00FF_FFFF;
        if self.next_id_offset == 0 {
            self.next_id_offset = 1;
        }
        ResourceId {
            0: AVATAR_RESOURCE_ID_BASE | offset,
        }
    }
}
