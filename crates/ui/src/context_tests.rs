use std::sync::Arc;

use crate::{
    app::LocalLayer,
    canvas::CanvasContent,
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::icon::IconName,
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{OverlayLayer, PopupKind},
    math::{LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ImageContent},
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{OverlaySurfaceRole, SurfaceRole, TextRole, Theme},
    tooltip::TooltipContent,
    tree::{FocusPolicy, ScrollAxes},
};

#[test]
fn ui_context_mounts_styles_a11y_overlays_and_backdrop_root() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "ctx-unit",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert_eq!(ctx.theme().palette.accent, theme.palette.accent);
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        assert_ne!(ctx.root(), ctx.portal_root());

        let plain = ctx.mount_box_plain(root, LayoutStyle::default().size(px(120.0), px(40.0)));
        let rc_box = ctx.mount_box_rc(
            root,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            VisualStyle::default_arc(),
        );
        let bg_box = ctx.box_bg(
            root,
            LayoutStyle::default().size(px(30.0), px(20.0)),
            theme.palette.accent,
            theme.radius.base,
        );
        let ov_surf = ctx.mount_overlay_surface(
            root,
            OverlaySurfaceRole::GlassFloating,
            LayoutStyle::default().size(px(40.0), px(20.0)),
        );
        let surf = ctx.mount_surface(
            root,
            SurfaceRole::SectionCard,
            LayoutStyle::default().size(px(40.0), px(20.0)),
        );
        let ell = ctx.mount_ellipsis(
            root,
            "Long ellipsis text".into(),
            TextRole::Body,
            Color::WHITE,
        );
        let ic = ctx.icon(root, IconName::User, 16.0, Color::WHITE);
        let txt = ctx.text(root, "hello", TextRole::Body, Color::WHITE);
        ctx.set_text(txt, "updated");
        let canv = ctx.mount_canvas(
            root,
            CanvasContent::default(),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            crate::canvas::CanvasCapability::mint(),
        );
        let img_data = Arc::new(DecodedImage {
            width: 2,
            height: 2,
            pixels: bytes::Bytes::from(vec![255; 16]),
        });
        let img_r = ctx.mount_image(
            root,
            ImageContent::new(IconName::Check.resource_id(), Arc::clone(&img_data)),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            px(4.0),
        );
        let img_plain = ctx.mount_image(
            root,
            ImageContent::new(IconName::Close.resource_id(), img_data),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            px(0.0),
        );
        let loader = ctx.mount_brand_loader(root, LayoutStyle::default().size(px(20.0), px(20.0)));
        ctx.set_a11y(plain, accesskit::Role::Button, "btn", Some("val".into()));
        ctx.set_a11y_toggled(plain, Some(accesskit::Toggled::True));
        ctx.set_a11y_expanded(plain, Some(true));
        ctx.set_a11y_selected(plain, Some(true));
        ctx.set_a11y_multiselectable(plain, true);
        ctx.set_a11y_modal(plain, true);
        ctx.set_a11y_numeric(plain, Some((5.0, 0.0, 10.0)));
        ctx.set_a11y_hidden(rc_box, true);
        ctx.set_focusable(plain, FocusPolicy::TabStop);
        ctx.set_local_layer(plain, LocalLayer::Raised);
        ctx.set_visual_style(bg_box, VisualStyle::default());
        ctx.enable_scroll(surf, ScrollAxes::Vertical);
        ctx.set_cursor(plain, Cursor::Pointer);
        ctx.set_tooltip(plain, "tip");
        ctx.set_tooltip_content(bg_box, TooltipContent::plain("tip2"));
        ctx.set_dynamic_tooltip(ov_surf, || Some(TooltipContent::plain("dyn")));
        ctx.set_enabled(plain, true);
        ctx.set_focus_ring_only(plain);
        let _anim = ctx.animate_fill(bg_box, Color::WHITE, Color::TRANSPARENT, 0.2);

        let portal_n = ctx.mount_in_portal(
            OverlayLayer::Toast,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        let (f_id, f_node) = ctx.open_floating_overlay(
            None,
            None,
            PopupKind::Popover,
            None,
            false,
            LayoutStyle::default().size(px(60.0), px(40.0)),
            VisualStyle::default(),
            None,
        );
        let (m_id, _scrim, m_panel) = ctx.open_modal_overlay(
            true,
            theme.palette.scrim,
            LayoutStyle::default().size(px(100.0), px(80.0)),
            VisualStyle::default(),
            None,
        );
        assert!(ctx.window.is_alive(f_node));
        assert!(ctx.window.is_alive(m_panel));
        assert!(ctx.window.close_overlay_immediately(m_id));
        assert!(ctx.window.close_overlay_immediately(f_id));
        ctx.remove_node(portal_n);
        ctx.clear_children(plain);
        for n in [ell, ic, canv, img_r, img_plain, loader] {
            assert!(ctx.window.is_alive(n));
        }
    }
    let _ = app.step_window(wid, 16.0).expect("step");
}
