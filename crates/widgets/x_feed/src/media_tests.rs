use std::{
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use ahash::AHashSet;
use bytes::Bytes;
use data_core::download::BoxFuture;
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{error::KytrixError, ports::MediaStore};
use smol_str::SmolStr;
use tokio_util::sync::CancellationToken;

use super::media::*;

struct StubMediaStore {
    payload: Mutex<Result<Bytes, KytrixError>>,
    evictions: Mutex<Vec<String>>,
    fetches: AtomicUsize,
}

impl StubMediaStore {
    fn new(payload: Result<Bytes, KytrixError>) -> Self {
        Self {
            payload: Mutex::new(payload),
            evictions: Mutex::new(Vec::new()),
            fetches: AtomicUsize::new(0),
        }
    }
}

impl MediaStore for StubMediaStore {
    fn fetch<'a>(
        &'a self,
        _url: &'a str,
        _bypass_cache: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Bytes, KytrixError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(KytrixError::Cancelled);
            }
            self.fetches.fetch_add(1, Ordering::AcqRel);
            self.payload.lock().expect("lock").clone()
        })
    }

    fn evict<'a>(&'a self, url: &'a str) -> BoxFuture<'a, ()> {
        let owned = url.to_owned();
        Box::pin(async move {
            self.evictions.lock().expect("lock").push(owned);
        })
    }
}

fn png_bytes() -> Bytes {
    let img = RgbaImage::from_pixel(2, 2, Rgba([255, 0, 0, 255]));
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .expect("png");
    Bytes::from(buf)
}

#[test]
fn plausible_media_url_enforces_host_scheme_port_and_bounds() {
    assert!(plausible_media_url("https://pbs.twimg.com/media/abc.jpg"));
    assert!(plausible_media_url(
        "https://pbs.twimg.com:443/media/abc.jpg"
    ));
    assert!(plausible_media_url(
        "https://video.twimg.com/ext_tw_video/1.jpg"
    ));

    assert!(!plausible_media_url(""));
    assert!(!plausible_media_url("http://pbs.twimg.com/media/abc.jpg"));
    assert!(!plausible_media_url(
        "https://pbs.twimg.com:8443/media/abc.jpg"
    ));
    assert!(!plausible_media_url(
        "https://user@pbs.twimg.com/media/abc.jpg"
    ));
    assert!(!plausible_media_url(
        "https://evil.example.com/media/abc.jpg"
    ));
    assert!(!plausible_media_url("https://pbs.twimg.com/media/a b.jpg"));
    assert!(!plausible_media_url(&format!(
        "https://pbs.twimg.com/{}",
        "a".repeat(MEDIA_URL_MAX_BYTES)
    )));
}

#[test]
fn media_cache_evicts_unreferenced_entries_and_enforces_max_urls() {
    let mut cache = MediaCache::new();
    let keep = SmolStr::new_static("https://pbs.twimg.com/media/keep.png");
    let drop_me = SmolStr::new_static("https://pbs.twimg.com/media/drop.png");

    cache.insert(keep.clone(), MediaEntry::Loading);
    cache.insert(drop_me.clone(), MediaEntry::Failed);
    assert_eq!(cache.len(), 2);

    let mut active = AHashSet::new();
    active.insert(keep.clone());
    let evicted = cache.retain_referenced(&active);
    assert_eq!(evicted, 1);
    assert!(cache.contains_key(keep.as_str()));
    assert!(!cache.contains_key(drop_me.as_str()));

    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn fetch_and_decode_validates_decodes_evicts_on_failure_and_respects_cancel() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let handle = rt.handle().clone();

    rt.block_on(async move {
        let ok_store = Arc::new(StubMediaStore::new(Ok(png_bytes())));
        let cancel = CancellationToken::new();
        let url = "https://pbs.twimg.com/media/ok.png";

        let asset = fetch_and_decode(ok_store.as_ref(), url, false, &handle, &cancel)
            .await
            .expect("decoded");
        assert_eq!(asset.image.width, 2);
        assert_eq!(asset.image.height, 2);

        let empty_store = Arc::new(StubMediaStore::new(Ok(Bytes::new())));
        let err_empty = fetch_and_decode(empty_store.as_ref(), url, false, &handle, &cancel)
            .await
            .expect_err("empty");
        assert_eq!(err_empty, XMediaError::Empty);
        assert_eq!(
            empty_store.evictions.lock().expect("lock").as_slice(),
            &[url]
        );

        let oversized = Bytes::from(vec![0u8; MEDIA_MAX_BYTES + 1]);
        let big_store = Arc::new(StubMediaStore::new(Ok(oversized)));
        let err_big = fetch_and_decode(big_store.as_ref(), url, false, &handle, &cancel)
            .await
            .expect_err("oversize");
        assert_eq!(err_big, XMediaError::TooLarge);
        assert_eq!(big_store.evictions.lock().expect("lock").as_slice(), &[url]);

        let bad_store = Arc::new(StubMediaStore::new(Ok(Bytes::from_static(b"not-an-image"))));
        let err_bad = fetch_and_decode(bad_store.as_ref(), url, false, &handle, &cancel)
            .await
            .expect_err("corrupt");
        assert!(matches!(err_bad, XMediaError::Decode(_)));
        assert_eq!(bad_store.evictions.lock().expect("lock").as_slice(), &[url]);

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err_cancel = fetch_and_decode(ok_store.as_ref(), url, false, &handle, &cancelled)
            .await
            .expect_err("cancelled");
        assert_eq!(err_cancel, XMediaError::Cancelled);

        let err_url = fetch_and_decode(
            ok_store.as_ref(),
            "http://evil.com/a.png",
            false,
            &handle,
            &cancel,
        )
        .await
        .expect_err("invalid url");
        assert_eq!(err_url, XMediaError::InvalidUrl);
    });
}

#[test]
fn media_cache_enforces_byte_budget_lru_and_tracks_evicted_resource_ids() {
    let mut cache = MediaCache::with_budget_bytes(32);
    let make_ready = |seed: u8| {
        let rid = next_media_resource_id();
        let img = Arc::new(ui::resources::DecodedImage {
            width: 2,
            height: 2,
            pixels: Bytes::from(vec![seed; 16]),
        });
        (
            rid,
            MediaEntry::Ready {
                resource_id: rid,
                image: img,
            },
        )
    };

    let url1 = SmolStr::new_static("https://pbs.twimg.com/media/1.png");
    let url2 = SmolStr::new_static("https://pbs.twimg.com/media/2.png");
    let url3 = SmolStr::new_static("https://pbs.twimg.com/media/3.png");

    let (rid1, e1) = make_ready(1);
    let (rid2, e2) = make_ready(2);
    let (_, e3) = make_ready(3);

    cache.insert_with_tier(url1.clone(), e1, MediaTier::Avatar);
    cache.insert_with_tier(url2.clone(), e2, MediaTier::Avatar);
    assert_eq!(cache.used_bytes(), 32);

    cache.touch(url1.as_str());
    cache.insert_with_tier(url3.clone(), e3, MediaTier::FeedTile);

    assert!(cache.used_bytes() <= cache.budget_bytes());
    assert!(cache.contains_key(url1.as_str()));
    assert!(!cache.contains_key(url2.as_str()));
    assert!(cache.contains_key(url3.as_str()));
    let evicted = cache.take_evicted_resource_ids();
    assert_eq!(evicted, vec![rid2]);

    cache.clear();
    let cleared_evicted = cache.take_evicted_resource_ids();
    assert!(cleared_evicted.contains(&rid1));
    assert_eq!(cache.used_bytes(), 0);
}

#[test]
fn fetch_and_decode_for_tier_downscales_avatar_and_feed_tile_but_keeps_lightbox_full() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let handle = rt.handle().clone();

    let big_img = RgbaImage::from_pixel(1_600, 800, Rgba([40, 120, 220, 255]));
    let mut buf = Vec::new();
    big_img
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .expect("png");
    let big_bytes = Bytes::from(buf);

    rt.block_on(async move {
        let store = Arc::new(StubMediaStore::new(Ok(big_bytes)));
        let cancel = CancellationToken::new();
        let url = "https://pbs.twimg.com/media/huge.png";

        let avatar = fetch_and_decode_for_tier(
            store.as_ref(),
            url,
            false,
            MediaTier::Avatar,
            &handle,
            &cancel,
        )
        .await
        .expect("avatar");
        assert!(avatar.image.width <= AVATAR_MAX_EDGE_PX);
        assert!(avatar.image.height <= AVATAR_MAX_EDGE_PX);
        assert_eq!(avatar.image.width, 128);
        assert_eq!(avatar.image.height, 64);

        let tile = fetch_and_decode_for_tier(
            store.as_ref(),
            url,
            false,
            MediaTier::FeedTile,
            &handle,
            &cancel,
        )
        .await
        .expect("tile");
        assert!(tile.image.width <= FEED_TILE_MAX_EDGE_PX);
        assert!(tile.image.height <= FEED_TILE_MAX_EDGE_PX);
        assert_eq!(tile.image.width, 1_024);
        assert_eq!(tile.image.height, 512);

        let full = fetch_and_decode_for_tier(
            store.as_ref(),
            url,
            false,
            MediaTier::LightboxFull,
            &handle,
            &cancel,
        )
        .await
        .expect("full");
        assert_eq!(full.image.width, 1_600);
        assert_eq!(full.image.height, 800);
    });
}
