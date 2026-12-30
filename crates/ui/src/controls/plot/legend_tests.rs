use std::{cell::RefCell, rc::Rc, sync::Arc};

use smol_str::SmolStr;

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::plot::legend::{PlotLegendHandle, PlotLegendItem},
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::Theme,
};

#[test]
fn plot_legend_handles_toggle_solo_hover_keyboard_and_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "plot-legend",
            LogicalSize::new(px(480.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();

    let toggled: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let soloed: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let hovered: Rc<RefCell<Vec<Option<&'static str>>>> = Rc::new(RefCell::new(Vec::new()));

    let mut legend = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut legend = PlotLegendHandle::mount(&mut ctx, root, 4);
        let t = Rc::clone(&toggled);
        let s = Rc::clone(&soloed);
        let h = Rc::clone(&hovered);
        legend.on_toggle(move |id| t.borrow_mut().push(id));
        legend.on_solo(move |id| s.borrow_mut().push(id));
        legend.on_hover(move |id| h.borrow_mut().push(id));
        legend
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(legend.visible_count(), 0);

    let items = [
        PlotLegendItem {
            id: "btc",
            label: SmolStr::new_static("BTC"),
            color: theme.palette.chart_series[0],
            dashed: false,
            visible: true,
        },
        PlotLegendItem {
            id: "eth",
            label: SmolStr::new_static("ETH"),
            color: theme.palette.chart_series[1],
            dashed: true,
            visible: false,
        },
    ];
    {
        let w = app.window_mut(wid).expect("w");
        legend.sync(w, &items);
    }
    let _ = app.step_window(wid, 16.0).expect("synced");
    assert_eq!(legend.visible_count(), 2);

    let dom = app.dump_dom(wid);
    let btc_node = dom
        .iter()
        .find(|n| n.a11y_label.as_deref() == Some("BTC"))
        .expect("btc chip");
    let cx = btc_node.x + btc_node.width * 0.5;
    let cy = btc_node.y + btc_node.height * 0.5;

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(cx), px(cy)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hovered.borrow().last().copied().flatten(), Some("btc"));

    app.click(wid, cx, cy);
    assert_eq!(toggled.borrow().as_slice(), &["btc"]);

    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::ALT,
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(cx), px(cy)),
            button: PointerButton::Primary,
            modifiers: Modifiers::ALT,
        },
    );
    assert_eq!(soloed.borrow().as_slice(), &["btc"]);

    let btc_id = btc_node.id;
    app.window_mut(wid).expect("w").focus_node(btc_id, true);
    app.inject_input(
        wid,
        InputKind::Key {
            code: KeyCode::Enter,
            state: KeyState::Down,
            repeat: false,
            text: None,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::Key {
            code: KeyCode::Space,
            state: KeyState::Down,
            repeat: false,
            text: None,
            modifiers: Modifiers::ALT,
        },
    );
    assert_eq!(toggled.borrow().len(), 2);
    assert_eq!(soloed.borrow().len(), 2);

    app.inject_input(
        wid,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(470.0), px(110.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert_eq!(hovered.borrow().last().copied().flatten(), None);

    {
        let w = app.window_mut(wid).expect("w");
        legend.sync(w, &items[..1]);
        assert_eq!(legend.visible_count(), 1);
        legend.sync_theme(w, &theme);
        w.remove_node(legend.root());
        legend.sync(w, &items);
        legend.sync_theme(w, &theme);
    }
}
