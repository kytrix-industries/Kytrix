use std::{cell::Cell, rc::Rc, sync::Arc};

use smol_str::SmolStr;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        icon::IconName,
        sparkline::{SparklineData, SparklineStyle},
        table::action_cells::{CheckboxCell, IconActionCell, RangeBarCell, SparklineCell},
    },
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{IconSize, Theme},
    tree::FocusPolicy,
};

#[test]
fn table_action_cells_enforce_zero_focus_hijack_and_update_cleanly() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "action-cells",
            LogicalSize::new(px(480.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let checked_val = Rc::new(Cell::new(false));
    let clicks = Rc::new(Cell::new(0usize));
    let cv = Rc::clone(&checked_val);
    let cl = Rc::clone(&clicks);
    let spark_vals = [10.0, 12.0, 11.5, 13.0, 14.2];

    let (mut cb, mut ic, mut sp, mut rb) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        let p = ctx.theme.palette;

        let cb = CheckboxCell::new(false, "Select row")
            .disabled(false)
            .layout(
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .justify_center()
                    .size(px(24.0), px(24.0)),
            )
            .mount_with(&mut ctx, root, move |next| {
                cv.set(next);
            });
        let ic = IconActionCell::new(IconName::Pin, "Pin row")
            .icon_size(IconSize::Xs)
            .tooltip("Pin")
            .active(false)
            .size(px(24.0))
            .mount_with(&mut ctx, root, move || {
                cl.set(cl.get() + 1);
            });
        let sp = SparklineCell::new(px(64.0), px(18.0), p.market_up)
            .style(SparklineStyle::line(p.market_up))
            .layout(LayoutStyle::default().row().align_center())
            .mount(&mut ctx, root, SparklineData::new(&spark_vals));
        let rb = RangeBarCell::new(px(64.0), px(12.0), p.accent)
            .marker(true)
            .layout(LayoutStyle::default().row().align_center())
            .mount(&mut ctx, root, 0.5);
        (cb, ic, sp, rb)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.focus_policy(cb.root()), FocusPolicy::None);
        assert_eq!(w.focus_policy(ic.root()), FocusPolicy::None);
        assert_eq!(w.focus_policy(sp.root()), FocusPolicy::None);
        assert_eq!(w.focus_policy(rb.root()), FocusPolicy::None);
    }

    let cb_r = app.window(wid).expect("w").node_screen_rect(cb.root());
    app.click(
        wid,
        cb_r.origin.x.0 + cb_r.size.width.0 * 0.5,
        cb_r.origin.y.0 + cb_r.size.height.0 * 0.5,
    );
    assert!(checked_val.get());

    let ic_r = app.window(wid).expect("w").node_screen_rect(ic.root());
    app.click(
        wid,
        ic_r.origin.x.0 + ic_r.size.width.0 * 0.5,
        ic_r.origin.y.0 + ic_r.size.height.0 * 0.5,
    );
    assert_eq!(clicks.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_checked(w, true, &theme));
        assert!(!cb.set_checked(w, true, &theme));
        assert!(cb.checked());
        assert!(cb.set_disabled(w, true, &theme));
        assert!(!cb.set_disabled(w, true, &theme));
        assert!(cb.disabled());
        cb.sync_theme(w, &theme);

        assert!(ic.set_icon(w, IconName::PinFill, &theme));
        assert!(!ic.set_icon(w, IconName::PinFill, &theme));
        assert!(ic.set_active(w, true, &theme));
        assert!(!ic.set_active(w, true, &theme));
        assert!(ic.active());
        assert!(ic.set_color(w, Some(theme.palette.warning), &theme));
        assert!(!ic.set_color(w, Some(theme.palette.warning), &theme));
        assert!(ic.set_color(w, None, &theme));
        ic.set_tooltip(w, Some(SmolStr::new_static("Unpin")));
        ic.sync_theme(w, &theme);

        assert!(w.is_alive(sp.canvas_node()));
        sp.update(
            w,
            SparklineData::new(&[1.0, 2.0, 3.0]),
            SparklineStyle::line(theme.palette.market_down),
        );
        assert!(sp.set_size(
            w,
            px(72.0),
            px(20.0),
            SparklineData::new(&spark_vals),
            SparklineStyle::line(theme.palette.market_up)
        ));
        sp.clear(w);

        assert!(w.is_alive(rb.canvas_node()));
        assert!(rb.set_value(w, 0.75, theme.palette.market_up, theme.palette.accent));
        assert!(rb.set_span(
            w,
            0.2,
            0.8,
            Some(0.6),
            theme.palette.market_down,
            theme.palette.text_primary
        ));
        assert!(rb.set_size(w, px(80.0), px(14.0)));
        rb.sync_theme(w, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("done");
}
