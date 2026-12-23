use std::sync::Arc;

use bytes::Bytes;

use crate::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName, IconRasterCache, rasterize_icon_with_budget},
        surface::CanvasRoot,
    },
    math::{LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn icon_cache_read_hit_eviction_and_tint_only_update_node() {
    let mut cache = IconRasterCache::new(512);
    assert!(cache.get((IconName::Check, 16)).is_none());
    let built = cache.get_or_insert((IconName::Check, 16), &mut || {
        Arc::new(DecodedImage {
            width: 8,
            height: 8,
            pixels: Bytes::from(vec![255; 256]),
        })
    });
    let hit_read = cache.get((IconName::Check, 16)).expect("read hit");
    assert!(Arc::ptr_eq(&built, &hit_read));
    let hit_write = cache.get_or_insert((IconName::Check, 16), &mut || {
        panic!("must hit existing entry")
    });
    assert!(Arc::ptr_eq(&built, &hit_write));

    let img_a = rasterize_icon_with_budget(IconName::Settings, 16, 8 * 1024 * 1024);
    let img_b = rasterize_icon_with_budget(IconName::Settings, 16, 8 * 1024 * 1024);
    assert!(Arc::ptr_eq(&img_a, &img_b));
    let img_c = rasterize_icon_with_budget(IconName::Settings, 16, 4 * 1024 * 1024);
    assert!(Arc::ptr_eq(&img_a, &img_c));
    let _ = rasterize_icon_with_budget(IconName::Settings, 16, 8 * 1024 * 1024);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "icon-tint-fast-path",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let icon_node = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row());
        Icon::new(IconName::Star)
            .size(px(16.0))
            .color(theme.palette.text_secondary)
            .mount(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let ptr0 = Arc::clone(
        &app.window(wid)
            .expect("w")
            .image_content(icon_node)
            .expect("img")
            .image,
    );

    {
        let w = app.window_mut(wid).expect("w");
        Icon::new(IconName::Star)
            .size(px(16.0))
            .color(theme.palette.text_secondary)
            .update_node(w, icon_node, theme.palette.text_secondary);
    }
    let noop_out = app.step_window(wid, 16.0).expect("noop");
    assert!(noop_out.idle);

    {
        let w = app.window_mut(wid).expect("w");
        Icon::new(IconName::Star)
            .size(px(16.0))
            .color(theme.palette.accent)
            .update_node(w, icon_node, theme.palette.text_secondary);
        let cur = w.image_content(icon_node).expect("img");
        assert!(Arc::ptr_eq(&ptr0, &cur.image));
        assert_eq!(cur.tint, theme.palette.accent);

        let snapped = Arc::new(DecodedImage {
            width: 15,
            height: 15,
            pixels: Bytes::from(vec![255; 15 * 15 * 4]),
        });
        w.set_image(
            icon_node,
            ImageContent::new(IconName::Star.resource_id(), Arc::clone(&snapped))
                .with_fit(ImageFit::Contain)
                .with_tint(theme.palette.accent),
        );
        Icon::new(IconName::Star)
            .size(px(16.0))
            .color(theme.palette.danger)
            .update_node(w, icon_node, theme.palette.text_secondary);
        let after_snap_tint = w.image_content(icon_node).expect("img");
        assert!(Arc::ptr_eq(&snapped, &after_snap_tint.image));
        assert_eq!(after_snap_tint.tint, theme.palette.danger);

        Icon::new(IconName::Check)
            .size(px(20.0))
            .color(theme.palette.success)
            .update_node(w, icon_node, theme.palette.text_secondary);
        let swapped = w.image_content(icon_node).expect("img");
        assert_eq!(swapped.resource_id, IconName::Check.resource_id());
        assert_eq!(swapped.image.width, 20);

        w.remove_node(icon_node);
        Icon::new(IconName::Check).size(px(20.0)).update_node(
            w,
            icon_node,
            theme.palette.text_secondary,
        );
    }
}
