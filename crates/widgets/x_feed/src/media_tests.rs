use std::{io::Cursor, sync::Arc, time::Duration};

use bytes::Bytes;
use image::{ImageFormat, Rgba, RgbaImage};
use kytrix_model::{memory::InMemoryKytrixHub, ports::MediaStore};
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use crate::media::{
    AVATAR_MAX_DIM_PX, AVATAR_RESOURCE_ID_BASE, FOLLOW_GROUP_PALETTE_LEN, LIGHTBOX_CACHE_CAP,
    LIGHTBOX_RESOURCE_ID_BASE, MediaController, MediaReadyEvent, MediaTier, THUMBNAIL_MAX_H_PX,
    THUMBNAIL_MAX_W_PX, THUMBNAIL_RESOURCE_ID_BASE, avatar_palette_index, decode_for_tier,
    initials_monogram, is_blocked_media_url,
};

fn encode_test_png(width: u32, height: u32) -> Bytes {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            img.put_pixel(
                x,
                y,
                Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255]),
            );
        }
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("png");
    Bytes::from(buf.into_inner())
}

#[test]
fn tier_downscaling_obeys_atlas_avatar_thumbnail_and_lightbox_bounds() {
    let rect_png = encode_test_png(640, 320);

    let avatar = decode_for_tier(&rect_png, MediaTier::Avatar).expect("avatar");
    assert_eq!(avatar.width, AVATAR_MAX_DIM_PX);
    assert_eq!(avatar.height, AVATAR_MAX_DIM_PX);

    let thumb = decode_for_tier(&rect_png, MediaTier::Thumbnail).expect("thumb");
    assert!(thumb.width <= THUMBNAIL_MAX_W_PX);
    assert!(thumb.height <= THUMBNAIL_MAX_H_PX);
    assert_eq!(thumb.width, THUMBNAIL_MAX_W_PX);
    assert_eq!(thumb.height, 260);

    let lightbox = decode_for_tier(&rect_png, MediaTier::Lightbox).expect("lightbox");
    assert_eq!(lightbox.width, 640);
    assert_eq!(lightbox.height, 320);

    assert!(decode_for_tier(b"not-a-valid-image", MediaTier::Avatar).is_none());
}

#[test]
fn blocked_urls_monograms_and_palette_indices_are_deterministic() {
    assert!(is_blocked_media_url(""));
    assert!(is_blocked_media_url("ftp://example.com/a.png"));
    assert!(is_blocked_media_url(
        "https://abs.twimg.com/sticky/default_profile_images/default_profile_normal.png"
    ));
    assert!(is_blocked_media_url(
        "https://ABS.TWIMG.COM/sticky/default_profile.png"
    ));
    assert!(!is_blocked_media_url(
        "https://pbs.twimg.com/profile_images/1/pic.jpg"
    ));

    assert_eq!(
        initials_monogram("Vitalik Buterin", "vitalik").as_str(),
        "VB"
    );
    assert_eq!(initials_monogram("", "@tier10k").as_str(), "TI");
    assert_eq!(initials_monogram("加密情报", "crypto").as_str(), "加");
    assert_eq!(initials_monogram("", "").as_str(), "?");

    let p1 = avatar_palette_index(123_456, "alice");
    let p2 = avatar_palette_index(123_456, "alice");
    assert_eq!(p1, p2);
    assert!(p1 < FOLLOW_GROUP_PALETTE_LEN);
    assert!(avatar_palette_index(0, "bob") < FOLLOW_GROUP_PALETTE_LEN);
}

#[test]
fn media_controller_coalesces_requests_assigns_tiered_resource_ids_and_enforces_lru() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryKytrixHub::new());
    let png = encode_test_png(200, 120);
    let avatar_url = "https://pbs.twimg.com/profile_images/1/avatar.png";
    let thumb_url = "https://pbs.twimg.com/media/1/thumb.png";
    let missing_url = "https://pbs.twimg.com/media/404.png";
    {
        let mut st = hub.state.write();
        st.media.insert(SmolStr::new(avatar_url), png.clone());
        st.media.insert(SmolStr::new(thumb_url), png.clone());
        for i in 0..(LIGHTBOX_CACHE_CAP + 3) {
            st.media.insert(
                SmolStr::new(format!("https://pbs.twimg.com/media/lb_{i}.png")),
                png.clone(),
            );
        }
    }

    let store: Arc<dyn MediaStore> = Arc::clone(&hub) as Arc<dyn MediaStore>;
    let mut ctrl = MediaController::new(rt.handle().clone(), Dispatcher::new());

    assert!(!ctrl.request(
        MediaTier::Avatar,
        "https://abs.twimg.com/sticky/default.png",
        &store
    ));
    assert!(ctrl.is_failed("https://abs.twimg.com/sticky/default.png"));

    assert!(ctrl.request(MediaTier::Avatar, avatar_url, &store));
    assert!(!ctrl.request(MediaTier::Avatar, avatar_url, &store));
    assert!(ctrl.request(MediaTier::Thumbnail, thumb_url, &store));
    assert!(ctrl.request(MediaTier::Thumbnail, missing_url, &store));

    let mut events = Vec::new();
    rt.block_on(async {
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            events.extend(ctrl.poll());
            if events.len() >= 3 {
                break;
            }
        }
    });

    let av_entry = ctrl
        .get(MediaTier::Avatar, avatar_url)
        .expect("avatar cached");
    assert_eq!(av_entry.width, AVATAR_MAX_DIM_PX);
    assert_eq!(
        av_entry.resource_id.0 & 0xFFC0_0000,
        AVATAR_RESOURCE_ID_BASE
    );

    let th_entry = ctrl
        .get(MediaTier::Thumbnail, thumb_url)
        .expect("thumb cached");
    assert_eq!(
        th_entry.resource_id.0 & 0xFFC0_0000,
        THUMBNAIL_RESOURCE_ID_BASE
    );

    assert!(ctrl.is_failed(missing_url));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, MediaReadyEvent::Failed { url, .. } if url == missing_url))
    );

    for i in 0..(LIGHTBOX_CACHE_CAP + 3) {
        let u = format!("https://pbs.twimg.com/media/lb_{i}.png");
        assert!(ctrl.request(MediaTier::Lightbox, &u, &store));
    }
    rt.block_on(async {
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = ctrl.poll();
            if ctrl.cache_len(MediaTier::Lightbox) == LIGHTBOX_CACHE_CAP {
                break;
            }
        }
    });
    assert_eq!(ctrl.cache_len(MediaTier::Lightbox), LIGHTBOX_CACHE_CAP);
    let last_lb = ctrl
        .peek(
            MediaTier::Lightbox,
            &format!(
                "https://pbs.twimg.com/media/lb_{}.png",
                LIGHTBOX_CACHE_CAP + 2
            ),
        )
        .expect("latest lightbox cached");
    assert_eq!(
        last_lb.resource_id.0 & 0xFFC0_0000,
        LIGHTBOX_RESOURCE_ID_BASE
    );
}
