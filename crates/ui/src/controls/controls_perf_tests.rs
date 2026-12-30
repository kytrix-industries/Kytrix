use std::{cell::Cell, rc::Rc, sync::Arc};

use crate::{
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::{Badge, BadgeTone, ProgressBar, RatioBar},
        icon::IconName,
        input::SearchInput,
        scroll_area::ScrollArea,
        select::{Combobox, MultiCombobox, MultiSelect, Select, SelectOption},
        toggle::{CheckState, Checkbox, RadioGroup, RadioOption},
        virtual_list::{
            KeyedSlotPool, RowBindMeta, RowExtent, RowSlot, RowSlotHost, SlotBinding, VirtualList,
            VirtualListConfig,
        },
    },
    event::{InputKind, KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{ControlSize, MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{FocusPolicy, ScrollAxes},
};

#[test]
fn keyed_slot_pool_minimal_churn_eviction_dups_overflow_and_resize() {
    let mut empty_pool = KeyedSlotPool::<u32>::with_capacity(0);
    assert_eq!(empty_pool.capacity(), 0);
    assert!(empty_pool.is_empty());
    empty_pool.reconcile([1, 2, 3]);
    assert!(empty_pool.bindings().is_empty());
    assert!(empty_pool.vacated().is_empty());

    let mut pool = KeyedSlotPool::<u32>::with_capacity(4);
    assert_eq!(pool.capacity(), 4);
    assert_eq!(pool.len(), 0);
    assert!(pool.is_empty());

    pool.reconcile([10, 11, 12, 13]);
    assert_eq!(pool.len(), 4);
    assert!(!pool.is_empty());
    assert_eq!(pool.slot_of(&10), Some(0));
    assert_eq!(pool.slot_of(&11), Some(1));
    assert_eq!(pool.slot_of(&12), Some(2));
    assert_eq!(pool.slot_of(&13), Some(3));
    assert_eq!(pool.key_of(2), Some(&12));
    assert_eq!(pool.key_of(9), None);
    assert!(pool.vacated().is_empty());
    assert!(pool.bindings().iter().all(|b| !b.reused));

    pool.reconcile([11, 12, 13, 14]);
    assert_eq!(
        pool.bindings(),
        &[
            SlotBinding {
                slot: 1,
                key: 11,
                visible_index: 0,
                reused: true,
            },
            SlotBinding {
                slot: 2,
                key: 12,
                visible_index: 1,
                reused: true,
            },
            SlotBinding {
                slot: 3,
                key: 13,
                visible_index: 2,
                reused: true,
            },
            SlotBinding {
                slot: 0,
                key: 14,
                visible_index: 3,
                reused: false,
            },
        ]
    );
    assert!(pool.vacated().is_empty());
    assert_eq!(pool.slot_of(&10), None);
    assert_eq!(pool.slot_of(&14), Some(0));

    pool.reconcile([11, 12]);
    assert_eq!(pool.len(), 2);
    assert_eq!(pool.vacated(), &[0, 3]);

    pool.reconcile([12, 99]);
    assert_eq!(pool.len(), 2);
    assert!(pool.vacated().is_empty());
    assert_eq!(pool.slot_of(&12), Some(2));
    assert_eq!(pool.slot_of(&99), Some(1));

    pool.reconcile([12, 12, 77, 77, 88, 99, 100, 101]);
    assert_eq!(pool.bindings().len(), 4);
    assert_eq!(pool.bindings()[0].key, 12);
    assert_eq!(pool.bindings()[1].key, 77);
    assert_eq!(pool.bindings()[2].key, 88);
    assert_eq!(pool.bindings()[3].key, 99);

    pool.ensure_capacity(2);
    assert_eq!(pool.capacity(), 4);
    pool.ensure_capacity(6);
    assert_eq!(pool.capacity(), 6);
    assert_eq!(pool.slot_of(&12), Some(2));

    pool.clear();
    assert!(pool.is_empty());
    assert_eq!(pool.vacated().len(), 4);
    assert!(pool.bindings().is_empty());
}

struct PerfTestRowSlot {
    row: crate::tree::NodeId,
    label: crate::controls::text::RetainedTextHandle,
}

impl RowSlot for PerfTestRowSlot {
    type Item<'a> = usize;
    type Context<'a> = usize;

    fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
        let label = crate::controls::text::RetainedText::new(
            crate::controls::text::RetainedTextMode::FixedBox,
            TextRole::Body,
            ctx.theme.palette.text_primary,
        )
        .layout(LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)))
        .mount(ctx, host.row_node, "");
        Self {
            row: host.row_node,
            label,
        }
    }

    fn bind_slot(
        &mut self,
        ctx: &mut UiContext<'_>,
        _meta: &RowBindMeta,
        item: Self::Item<'_>,
        user: &mut Self::Context<'_>,
    ) {
        *user += 1;
        let _ = self.label.set_text(
            ctx.window,
            smol_str::format_smolstr!("Item {item}").as_str(),
        );
    }

    fn deactivate_slot(&mut self, _window: &mut crate::app::Window) {}

    fn sync_theme(&mut self, window: &mut crate::app::Window, theme: &Theme) {
        self.label
            .sync_theme(window, theme, theme.palette.text_primary);
    }
}

#[test]
fn virtual_list_pooled_gpu_translate_subrow_scroll_separators_empty_and_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "vl-pool",
            LogicalSize::new(px(400.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let mut vl = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        VirtualList::<usize, PerfTestRowSlot>::mount(
            &mut ctx,
            root,
            VirtualListConfig::new("pooled-list")
                .extent(RowExtent::Uniform(24.0))
                .separators(true),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("layout");
    let keys: Vec<usize> = (0..200).collect();
    let mut binds = 0usize;
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        vl.sync_uniform(&mut ctx, &keys, |idx| idx, &mut binds);
    }
    let _ = app.step_window(wid, 16.0).expect("init");
    let base_nodes = app.window(wid).expect("w").live_node_count();

    {
        let w = app.window_mut(wid).expect("w");
        assert!(vl.set_scroll_y(w, 10.5));
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        vl.sync_uniform(&mut ctx, &keys, |idx| idx, &mut binds);
    }
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);
    let slot0_row = vl.slot_for_key(&0).expect("slot 0").row;
    let win_ref = app.window(wid).expect("w");
    let ty0 = win_ref.node_motion(vl.rows_layer()).translate.y
        + win_ref.node_motion(slot0_row).translate.y;
    assert!((ty0 - (-10.5)).abs() < 0.05);
    let sub_out = app.step_window(wid, 16.0).expect("subrow");
    assert!(!sub_out.did_layout);

    app.activate_a11y(wid);
    {
        let w = app.window_mut(wid).expect("w");
        vl.set_scroll_y(w, 24.0 * 4.0 + 3.0);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        vl.sync_uniform(&mut ctx, &keys, |idx| idx, &mut binds);
        let last_idx = vl.visible_range().end - 1;
        let last_row = vl.slot_for_key(&last_idx).expect("last slot").row;
        assert_eq!(
            ctx.window.a11y_label(last_row),
            Some(format!("item {last_idx}").as_str())
        );
        vl.sync_theme(ctx.window, &theme);
    }
}

#[test]
fn option_list_pool_gpu_translate_zero_layout_scroll_and_multi_a11y_gate() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-gpu-pool",
            LogicalSize::new(px(720.0), px(520.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let opts_uniform: Vec<SelectOption> = (0..40)
        .map(|i| {
            SelectOption::new(format!("id-{i}"), format!("Venue #{i:02}"))
                .icon(IconName::Settings)
                .meta(format!("Tier-{}", i % 9))
        })
        .collect();
    let opts_mixed: Vec<SelectOption> = (0..20)
        .map(|i| {
            let mut o = SelectOption::new(format!("m-{i}"), format!("Mixed #{i:02}"));
            if i % 2 == 0 {
                o = o.icon(IconName::Clock).meta(format!("M{i}"));
            }
            o
        })
        .collect();

    let (mut sel_fixed, mut sel_fit, mut cb_mixed, mut ms) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root =
            WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));
        let sel_fixed = Select::new(opts_uniform.clone(), Some(0))
            .width(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let sel_fit = Select::new(opts_uniform.clone(), Some(0))
            .fit_content(true)
            .animate_enter(false)
            .mount(&mut ctx, root);
        let cb_mixed = Combobox::new(opts_mixed, Some(0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ms = MultiSelect::new(opts_uniform, vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        (sel_fixed, sel_fit, cb_mixed, ms)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.a11y_value(ms.root()), None);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel_fixed.set_selected(w, Some(1), &theme));
    }
    let fixed_out = app.step_window(wid, 16.0).expect("fixed select paint only");
    assert!(!fixed_out.did_layout);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel_fit.set_selected(w, Some(2), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("fit select");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel_fixed.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open sel");
    let vp = {
        let w = app.window(wid).expect("w");
        let panel = w.top_popup_root().expect("panel");
        let scroll_outer = w.first_child(panel).expect("scroll outer");
        w.first_child(scroll_outer).expect("vp")
    };
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_scroll_offset(vp, LogicalPoint::new(px(0.0), px(240.0))));
    }
    let scroll_out = app.step_window(wid, 16.0).expect("scroll sel");
    assert!(!scroll_out.did_layout);
    {
        let w = app.window(wid).expect("w");
        let items_col = w.first_child(vp).expect("items_col");
        let any_translated = w
            .children(items_col)
            .into_iter()
            .any(|row| w.node_motion(row).translate.y > 100.0);
        assert!(any_translated);
    }
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sel_fixed.close(w));
    }
    let _ = app.step_window(wid, 16.0).expect("close sel");

    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb_mixed.open(w, false));
    }
    let _ = app.step_window(wid, 16.0).expect("open cb");
    let (cb_search, cb_items_col) = {
        let w = app.window(wid).expect("w");
        let panel = w.top_popup_root().expect("cb panel");
        let scroll_outer = *w.children(panel).last().expect("scroll");
        let cb_vp = w.first_child(scroll_outer).expect("cb vp");
        let items_col = w.first_child(cb_vp).expect("items_col");
        let mut stack = vec![panel];
        let mut sn = None;
        while let Some(n) = stack.pop() {
            if w.editor(n).is_some() {
                sn = Some(n);
                break;
            }
            stack.extend(w.children(n));
        }
        (sn.expect("search node"), items_col)
    };
    {
        let w = app.window_mut(wid).expect("w");
        w.set_editor_text_undoable(cb_search, "Mixed #01", true);
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("filter to 1");
    {
        let w = app.window(wid).expect("w");
        let rows = w.children(cb_items_col);
        let hidden_count = rows
            .iter()
            .filter(|&&r| {
                w.visual_style(r).is_some_and(|v| v.opacity <= 0.001)
                    && w.is_pointer_transparent(r)
                    && w.focus_policy(r) == FocusPolicy::None
            })
            .count();
        assert!(hidden_count > 0);
    }
    {
        let w = app.window_mut(wid).expect("w");
        w.set_editor_text_undoable(cb_search, "no_match_zzz", true);
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("filter to 0");
    {
        let w = app.window_mut(wid).expect("w");
        w.set_editor_text_undoable(cb_search, "", true);
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("restore all");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb_mixed.close(w));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(ms.toggle(w, 2, &theme));
        assert_eq!(w.a11y_value(ms.root()), None);
        w.activate_a11y();
        assert!(ms.toggle(w, 3, &theme));
        let val = w.a11y_value(ms.root()).expect("a11y value populated");
        assert!(val.contains("Venue #00") && val.contains("Venue #03"));
        assert!(ms.set_selected(w, vec![1], &theme));
        assert_eq!(w.a11y_value(ms.root()), Some("Venue #01"));
        assert!(ms.clear(w, &theme));
        assert_eq!(w.a11y_value(ms.root()), None);
        let _ = MultiCombobox::new(Vec::new(), Vec::new());
    }
}

#[test]
fn search_input_pointer_move_no_churn_and_clear_visibility_transitions() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "search-perf",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let submitted = Rc::new(Cell::new(0u32));
    let mut search = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let sub = Rc::clone(&submitted);
        SearchInput::new("").width(px(220.0)).mount_with(
            &mut ctx,
            root,
            |_| {},
            move |_| sub.set(sub.get() + 1),
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let text_rect = app
        .window(wid)
        .expect("w")
        .node_screen_rect(search.text_node());
    for i in 0..8 {
        app.inject_input(
            wid,
            InputKind::PointerMove {
                position: LogicalPoint::new(
                    px(text_rect.origin.x.0 + 4.0 + i as f32 * 5.0),
                    text_rect.center().y,
                ),
                modifiers: Modifiers::empty(),
            },
        );
        let out = app.step_window(wid, 16.0).expect("move");
        assert!(!out.did_layout);
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(search.set_value(w, "btc", true));
    }
    let _ = app.step_window(wid, 16.0).expect("show clear");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(search.set_value(w, "btcusdt", true));
    }
    let _ = app.step_window(wid, 16.0).expect("still clear");

    let clear_r = app
        .window(wid)
        .expect("w")
        .node_screen_rect(search.clear_button());
    app.click(wid, clear_r.center().x.0, clear_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click clear");
    assert_eq!(search.value(app.window(wid).expect("w")), "");

    app.click(wid, text_rect.center().x.0, text_rect.center().y.0);
    app.type_text(wid, "eth");
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("type + enter");
    assert_eq!(submitted.get(), 1);
}

#[test]
fn progress_bar_and_ratio_bar_gpu_motion_rect_zero_layout_and_scroll_sync() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "bars-gpu-motion",
            LogicalSize::new(px(480.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (scroll_vp, mut prog, mut ratio, mut zero_ratio, mut zero_prog) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let sa = ScrollArea::new()
            .layout(LayoutStyle::default().size(px(300.0), px(120.0)))
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx, root);
        let vp = sa.viewport();
        let prog = ProgressBar::new(0.25).height(px(6.0)).mount(&mut ctx, vp);
        let ratio = RatioBar::new(0.5).height(px(6.0)).mount(&mut ctx, vp);
        ctx.mount_box(
            vp,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(320.0))
                .flex_shrink(0.0),
            Default::default(),
        );
        let zero_host = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(0.0), px(0.0)),
            Default::default(),
        );
        let zero_ratio = RatioBar::new(0.5)
            .height(px(0.0))
            .mount(&mut ctx, zero_host);
        let zero_prog = ProgressBar::new(0.5)
            .height(px(0.0))
            .mount(&mut ctx, zero_host);
        (vp, prog, ratio, zero_ratio, zero_prog)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let prog_fill = app.window(wid).expect("w").children(prog.root())[0];
    let ratio_kids = app.window(wid).expect("w").children(ratio.root());
    let (up_node, down_node) = (ratio_kids[0], ratio_kids[1]);

    let track_r = app.window(wid).expect("w").node_screen_rect(prog.root());
    let r0 = app
        .window(wid)
        .expect("w")
        .node_motion(prog_fill)
        .rect_override()
        .expect("prog rect");
    assert!((r0[2] - track_r.size.width.0 * 0.25).abs() < 0.5);

    for next in [0.0f32, 0.75, 1.0] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(prog.set_value(w, next));
            assert!(!prog.set_value(w, next));
        }
        let out = app.step_window(wid, 16.0).expect("prog tick");
        assert!(!out.did_layout);
        let rr = app
            .window(wid)
            .expect("w")
            .node_motion(prog_fill)
            .rect_override()
            .expect("prog rect");
        assert!((rr[2] - track_r.size.width.0 * next).abs() < 0.5);
    }

    for next in [0.0f32, 1.0, 0.4] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(ratio.set_ratio(w, next));
            assert!(!ratio.set_ratio(w, next));
        }
        let out = app.step_window(wid, 16.0).expect("ratio tick");
        assert!(!out.did_layout);
    }
    let up_r = app
        .window(wid)
        .expect("w")
        .node_motion(up_node)
        .rect_override()
        .expect("up rect");
    let dn_r = app
        .window(wid)
        .expect("w")
        .node_motion(down_node)
        .rect_override()
        .expect("down rect");
    assert!((dn_r[0] - (up_r[0] + up_r[2]) - 2.0).abs() < 0.5);

    let y_before = up_r[1];
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_scroll_offset(scroll_vp, LogicalPoint::new(px(0.0), px(20.0))));
    }
    let _ = app.step_window(wid, 16.0).expect("scroll sync");
    let y_after = app
        .window(wid)
        .expect("w")
        .node_motion(up_node)
        .rect_override()
        .expect("up rect scrolled")[1];
    assert!((y_before - y_after - 20.0).abs() < 0.5);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = zero_ratio.set_ratio(w, 0.2);
        let _ = zero_prog.set_value(w, 0.2);
        w.remove_node(prog.root());
        w.remove_node(ratio.root());
        assert!(!prog.set_value(w, 0.5));
        assert!(!ratio.set_ratio(w, 0.5));
    }
}

#[test]
fn checkbox_and_radio_group_paint_only_opacity_zero_layout() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "toggle-paint-only",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let (mut cb, mut rg) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let cb = Checkbox::new("Accept", CheckState::Unchecked)
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, root, || {});
        let rg = RadioGroup::new(
            vec![
                RadioOption::new("a", "Alpha").description("First"),
                RadioOption::new("b", "Beta").description("Second"),
            ],
            Some(0),
        )
        .card_style(true)
        .mount_with(&mut ctx, root, |_| {});
        (cb, rg)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    for next in [
        CheckState::Checked,
        CheckState::Indeterminate,
        CheckState::Unchecked,
    ] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(cb.set_state(w, next, &theme));
            let chk_op = w.visual_style(cb.check_node()).expect("chk").opacity;
            let dsh_op = w.visual_style(cb.dash_node()).expect("dsh").opacity;
            assert_eq!(chk_op > 0.5, matches!(next, CheckState::Checked));
            assert_eq!(dsh_op > 0.5, matches!(next, CheckState::Indeterminate));
        }
        let out = app.step_window(wid, 16.0).expect("cb step");
        assert!(!out.did_layout);
    }

    for next in [Some(1), None, Some(0)] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(rg.set_selected(w, next, &theme));
        }
        let out = app.step_window(wid, 16.0).expect("rg step");
        assert!(!out.did_layout);
    }
}

#[test]
fn select_dynamic_trigger_icon_and_fill_width_zero_churn_invariants() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "select-dyn-fill-perf",
            LogicalSize::new(px(640.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let venue_opts = vec![
        SelectOption::new("all", "All Venues"),
        SelectOption::new("poly", "Polymarket").icon(IconName::BrandPolymarket),
        SelectOption::new("kalshi", "Kalshi").icon(IconName::BrandKalshi),
    ];
    let cat_opts = vec![
        SelectOption::new("all", "All Categories"),
        SelectOption::new("pol", "Politics & Elections"),
        SelectOption::new("cry", "Crypto"),
    ];

    let (mut venue_sel, mut fill_sel) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .width(px(560.0))
                .gap(px(8.0), px(0.0)),
        );
        let venue_sel = Select::new(venue_opts, Some(0))
            .size(ControlSize::Xs)
            .width(px(160.0))
            .animate_enter(false)
            .mount(&mut ctx, root);
        let fill_sel = Select::new(cat_opts, Some(0))
            .size(ControlSize::Xs)
            .fit_content(true)
            .fill_width(true)
            .animate_enter(false)
            .mount(&mut ctx, root);
        (venue_sel, fill_sel)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let base_nodes = app.window(wid).expect("w").live_node_count();

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.set_selected(w, Some(1), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("none to some");
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.set_selected(w, Some(2), &theme));
    }
    let swap_out = app.step_window(wid, 16.0).expect("some to some");
    assert!(!swap_out.did_layout);
    assert!(swap_out.did_paint);
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    {
        let w = app.window_mut(wid).expect("w");
        assert!(venue_sel.set_selected(w, Some(0), &theme));
    }
    let _ = app.step_window(wid, 16.0).expect("some to none");
    assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);

    for next in [Some(1), Some(2), Some(0)] {
        {
            let w = app.window_mut(wid).expect("w");
            assert!(fill_sel.set_selected(w, next, &theme));
        }
        let out = app.step_window(wid, 16.0).expect("fill select switch");
        assert!(!out.did_layout);
        assert!(out.did_paint);
        assert_eq!(app.window(wid).expect("w").live_node_count(), base_nodes);
    }
}

#[test]
fn badge_fixed_width_paint_only_and_tooltip_guard() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let wid = app
        .create_window(
            "badge-fixed-width",
            LogicalSize::new(px(400.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let (mut fixed_badge, mut dot_badge) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = WindowBackdropRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .width(px(300.0))
                .gap(px(8.0), px(0.0)),
        );
        let fixed_badge = Badge::new("WS")
            .tone(BadgeTone::Success)
            .fixed_width(px(40.0))
            .height(px(16.0))
            .mount(&mut ctx, root);
        ctx.window
            .set_tooltip(fixed_badge.root(), Some("Custom stream details".into()));
        let dot_badge = Badge::new("Live")
            .tone(BadgeTone::Info)
            .live_dot(true)
            .fixed_width(px(64.0))
            .mount(&mut ctx, root);
        (fixed_badge, dot_badge)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    {
        let w = app.window_mut(wid).expect("w");
        fixed_badge.set_content(w, "REST", BadgeTone::Warning, &theme);
        assert_eq!(w.tooltip(fixed_badge.root()), Some("Custom stream details"));
    }
    let out1 = app.step_window(wid, 16.0).expect("color and text change");
    assert!(!out1.did_layout);
    assert!(out1.did_paint);

    {
        let w = app.window_mut(wid).expect("w");
        fixed_badge.set_content(w, "SYNC", BadgeTone::Warning, &theme);
        dot_badge.set_content(w, "Degraded", BadgeTone::Danger, &theme);
    }
    let out2 = app.step_window(wid, 16.0).expect("same color text change");
    assert!(!out2.did_layout);
    assert!(out2.did_paint);
}
