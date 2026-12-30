use std::{cell::Cell, hint::black_box, rc::Rc, sync::Arc, time::Instant};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{App, Window},
    canvas::{
        BarInstance, CanvasContent, CanvasLayer, DiscInstance, PolylineLayer, TessellatedCanvas,
        build_tessellated_canvas,
    },
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::BrandLoader,
        gauge::ArcGauge,
        input::SearchInput,
        key_value::KeyValueRow,
        overlay::{HoverCard, Popover},
        plot::{
            frame::{PlotFrame, PlotFrameConfig, PlotFrameSync},
            hover_card::PlotHoverCardHandle,
            hud::{PlotBucketReadout, PlotHudHandle, PlotPointerInput, PlotSnapDot},
            scale::{AxisScale, compute_nice_scale},
            series::{LayerPool, SeriesData, build_series_canvas, push_horizontal_grid},
            viewport::PlotViewport,
        },
        row_fill::{RowFill, RowFillAnchor, RowFillHandle},
        row_flash::{RowFlashHandle, RowFlashSpec},
        scroll_area::ScrollArea,
        select::{MultiCombobox, SelectOption},
        slider::Slider,
        sparkline::{SparklineData, SparklineStyle},
        surface::GlassPanel,
        table::{
            action_cells::{RangeBarCell, RangeBarCellHandle, SparklineCell, SparklineCellHandle},
            grid::{Table, TableConfig},
            spec::{ColumnAlign, ColumnSpec},
            text_cells::{NumericCell, NumericCellHandle, TextCell, TextCellHandle},
        },
        treemap::{
            TREEMAP_GUTTER, TreemapColorValue, TreemapItem, compute_treemap_layout,
            fit_treemap_top_k,
        },
        virtual_list::{
            RowBindMeta, RowExtent, RowSlot, RowSlotHost, VirtualList, VirtualListConfig,
        },
    },
    event::{
        InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase, WindowBackdropMode,
    },
    format::format_price,
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{PopupAlign, PopupSide},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        atlas::{GlyphAtlas, GlyphKey},
        shaper::{TextShaper, TextStyle},
    },
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

fn main() {
    PerfSuite::spin_warmup_cpu();

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let canvas_cap = headless.canvas_capability();
    let win = headless
        .create_window(
            "perf-gate-dashboard",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("headless window");

    let (anim_node, leaf_text, a11y_target) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut first_cell = root;
        let mut last_btn = root;
        for r in 0..80 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1200.0))
                    .height(px(18.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..10 {
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(110.0)).height(px(16.0)),
                    VisualStyle::default().with_background(Color::hex(0x1C2331)),
                );
                ctx.set_a11y(cell, accesskit::Role::Button, format!("c-{r}-{c}"), None);
                if r == 0 && c == 0 {
                    first_cell = cell;
                }
                last_btn = cell;
            }
        }
        let boundary = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(260.0))
                .height(px(24.0))
                .clip(Clip::Bounds),
            VisualStyle::default(),
        );
        let text_node = ctx.mount_text(
            boundary,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        (first_cell, text_node, last_btn)
    };

    let init_out = headless.step_window(win, 16.0).expect("init frame");
    let backend = init_out.render_stats.backend_name;
    let mut suite = PerfSuite::new(backend);

    {
        let w = headless.window_mut(win).expect("w");
        w.animate_scalar(
            Some(anim_node),
            PropertyKind::Opacity,
            0.3,
            1.0,
            TransitionCurve::Timed {
                duration_s: 60.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Infinite,
            },
            0.0,
        );
    }
    let _ = headless.step_window(win, 16.0).expect("motion prime");
    suite.measure_us("motion_only_step_800_us", 3, 25, 250.0, || {
        let o = headless.step_window(win, 16.0).expect("motion step");
        assert!(o.motion_only_update);
        black_box(o.motion_only_update);
    });

    headless
        .window_mut(win)
        .expect("w")
        .cancel_node_animations(anim_node);
    let _ = headless.step_window(win, 16.0).expect("settle");

    let mut seq = 0u64;
    suite.measure_us("incremental_layout_800_us", 3, 20, 400.0, || {
        seq += 1;
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_text(
            leaf_text,
            format!("BTC-USDT {:.2}", 98400.0 + (seq % 97) as f64),
        );
        let o = headless.step_window(win, 16.0).expect("layout step");
        assert!(o.did_paint);
        black_box(o.layout_report.roots_computed);
    });

    headless.activate_a11y(win);
    let _ = headless.take_a11y_update(win).expect("initial a11y");
    let mut a11y_seq = 0u64;
    suite.measure_batched_us("a11y_incremental_1_of_800_us", 3, 25, 5.0, || {
        a11y_seq += 1;
        headless
            .window_mut(win)
            .expect("w")
            .set_a11y_value(a11y_target, Some(SmolStr::from(format!("v{a11y_seq}"))));
        let upd = headless.take_a11y_update(win).expect("inc a11y");
        black_box(upd.nodes.len());
    });

    {
        let mut app = App::new();
        let id = app.create_window(
            "rx",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        );
        let mut w = Window::new(
            id,
            "rx",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        );
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = Rc::new(Cell::new(0usize));
        for _ in 0..100 {
            let a = Rc::clone(&acc);
            rt.create_effect(&mut w, None, move |rt, _| {
                a.set(a.get().wrapping_add(*rt.read(sig).expect("sig")));
            });
        }
        let mut i = 0usize;
        suite.measure_batched_us("reactive_fanout_100_us", 5, 30, 10.0, || {
            i = i.wrapping_add(1);
            rt.write(sig, i);
            rt.flush(&mut w);
        });
        black_box(acc.get());
    }

    {
        let cwin = headless
            .create_window(
                "perf-chart",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("chart win");
        {
            let w = headless.window_mut(cwin).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = ctx.root();
            let mut content = CanvasContent::default();
            let mut bars = Vec::with_capacity(2000);
            let mut pts = Vec::with_capacity(1000);
            for i in 0..2000 {
                let x = (i as f32) * 0.6;
                let h = 40.0 + ((i * 17) % 180) as f32;
                let col = if i % 2 == 0 {
                    Color::hex(0x2EA043)
                } else {
                    Color::hex(0xF85149)
                };
                bars.push(BarInstance::candle(
                    x,
                    4.0,
                    300.0 - h * 0.4,
                    300.0 + h * 0.4,
                    300.0 - h * 0.6,
                    300.0 + h * 0.6,
                    col,
                ));
                if i < 1000 {
                    pts.push(LogicalPoint::new(
                        px(x * 2.0),
                        px(320.0 + (i as f32 * 0.05).sin() * 120.0),
                    ));
                }
            }
            content.layers.push(CanvasLayer::Bars(bars));
            content
                .layers
                .push(CanvasLayer::Polyline(PolylineLayer::new(
                    pts,
                    px(1.5),
                    Color::hex(0x58A6FF),
                )));
            ctx.mount_canvas(
                root,
                content,
                LayoutStyle::default().width(px(1200.0)).height(px(640.0)),
                canvas_cap,
            );
        }
        let _ = headless.step_window(cwin, 16.0).expect("chart init");
        suite.measure_us("chart_2000_candles_us", 2, 15, 1_000.0, || {
            headless.window_mut(cwin).expect("w").mark_scene_dirty();
            let o = headless.step_window(cwin, 16.0).expect("chart step");
            assert!(o.did_paint);
            black_box(o.render_stats.canvas_triangles);
        });
    }

    {
        let weights: Vec<f64> = (0..4000)
            .map(|i| 1_000_000.0 / ((i as f64) + 1.0).powf(2.2))
            .collect();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0));
        suite.measure_batched_us("treemap_4000_us", 2, 15, 200.0, || {
            let rects = compute_treemap_layout(&weights, bounds, 1.0);
            black_box(rects.len());
        });
    }

    {
        let items: Vec<TreemapItem> = (0..30)
            .map(|i| TreemapItem {
                id: SmolStr::from(format!("sym-{i}")),
                title: SmolStr::from(format!("ASSET{i:02}")),
                subtitle: SmolStr::from(if i % 2 == 0 { "+2.45%" } else { "-1.18%" }),
                detail: SmolStr::new_static(""),
                weight: 1_000_000.0 / ((i as f64) + 1.0).powf(1.35),
                color: match i % 3 {
                    0 => TreemapColorValue::positive(1.0),
                    1 => TreemapColorValue::negative(1.0),
                    _ => TreemapColorValue::Neutral,
                },
                highlighted: false,
                dimmed: false,
            })
            .collect();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0));
        let mut scratch = Vec::with_capacity(30);
        let mut fitted = Vec::with_capacity(30);
        fit_treemap_top_k(
            &items,
            bounds,
            TREEMAP_GUTTER,
            30,
            &mut scratch,
            &mut fitted,
        );
        suite.measure_batched_us("treemap_top30_fit_us", 5, 30, 25.0, || {
            fit_treemap_top_k(
                &items,
                bounds,
                TREEMAP_GUTTER,
                30,
                &mut scratch,
                &mut fitted,
            );
            black_box(fitted.len());
        });
    }

    {
        let gwin = headless
            .create_window(
                "perf-grid",
                LogicalSize::new(px(1200.0), px(900.0)),
                ScaleFactor::ONE,
            )
            .expect("grid win");
        struct BenchGridRow {
            sym: TextCellHandle,
            vals: [NumericCellHandle; 5],
        }
        impl RowSlot for BenchGridRow {
            type Item<'a> = usize;
            type Context<'a> = ();

            fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
                let p = ctx.theme.palette;
                let inner = ctx.mount_box(
                    host.row_node,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .align_center(),
                    VisualStyle::default(),
                );
                let sym = TextCell::new(TextRole::ControlLabel, p.text_primary)
                    .layout(LayoutStyle::default().flex_grow(1.2).flex_basis(px(0.0)))
                    .mount(ctx, inner, "");
                let vals = std::array::from_fn(|_| {
                    NumericCell::new(p.text_primary)
                        .layout(LayoutStyle::default().flex_grow(1.0).flex_basis(px(0.0)))
                        .mount(ctx, inner, "")
                });
                Self { sym, vals }
            }

            fn bind_slot(
                &mut self,
                ctx: &mut UiContext<'_>,
                _meta: &RowBindMeta,
                item: Self::Item<'_>,
                _user: &mut Self::Context<'_>,
            ) {
                let _ = self.sym.set_text(ctx.window, "BTC-USDT");
                let txt = format_price(98_000.0 + (item % 500) as f64 * 0.25, 2);
                let main_c = ctx.theme.palette.text_primary;
                let dim_c = ctx.theme.palette.text_muted;
                for cell in &mut self.vals {
                    let _ = cell.set_dimmed_decimal(ctx.window, txt.as_str(), main_c, dim_c);
                }
            }

            fn deactivate_slot(&mut self, _window: &mut Window) {}

            fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
                self.sym
                    .sync_theme(window, theme, theme.palette.text_primary);
                for cell in &mut self.vals {
                    cell.sync_theme(window, theme, theme.palette.text_primary);
                }
            }
        }

        let theme = Theme::dark();
        let cols = vec![
            ColumnSpec::flex("c0", "Sym", 1.2),
            ColumnSpec::flex("c1", "Last", 1.0).align(ColumnAlign::End),
            ColumnSpec::flex("c2", "Chg", 1.0).align(ColumnAlign::End),
            ColumnSpec::flex("c3", "High", 1.0).align(ColumnAlign::End),
            ColumnSpec::flex("c4", "Low", 1.0).align(ColumnAlign::End),
            ColumnSpec::flex("c5", "Vol", 1.1).align(ColumnAlign::End),
        ];
        let keys: Vec<usize> = (0..50_000).collect();
        let row_h = theme.chrome.row_height.0.max(1.0);
        suite.measure_us("virtual_grid_50k_mount_us", 2, 15, 800.0, || {
            let w = headless.window_mut(gwin).expect("w");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let mut grid = Table::<usize, BenchGridRow>::mount(
                &mut ctx,
                root,
                TableConfig::new("bench-grid", cols.clone()).row_height(row_h),
            );
            let _ = grid.set_scroll_y(ctx.window, 500_000.0);
            grid.sync_rows(&mut ctx, &keys, |idx| idx, &mut ());
            black_box(grid.visible_range());
        });

        let mut scroll_grid = {
            let w = headless.window_mut(gwin).expect("w");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let mut grid = Table::<usize, BenchGridRow>::mount(
                &mut ctx,
                root,
                TableConfig::new("bench-scroll", cols).row_height(row_h),
            );
            grid.sync_rows(&mut ctx, &keys, |idx| idx, &mut ());
            grid
        };
        let _ = headless.step_window(gwin, 16.0).expect("grid scroll init");
        let _ = headless
            .step_window(gwin, 16.0)
            .expect("grid scroll settle");
        let mut scroll_row = 0usize;
        suite.measure_us("virtual_grid_50k_scroll_frame_us", 3, 25, 1_000.0, || {
            scroll_row = (scroll_row + 5) % 49_000;
            {
                let w = headless.window_mut(gwin).expect("w");
                let mut ctx = UiContext::new(w, Arc::clone(&theme));
                let _ = scroll_grid.set_scroll_y(ctx.window, scroll_row as f32 * row_h + 7.0);
                scroll_grid.sync_rows(&mut ctx, &keys, |idx| idx, &mut ());
                black_box(scroll_grid.visible_range().start);
            }
            let o = headless.step_window(gwin, 16.0).expect("grid scroll frame");
            assert!(
                o.did_paint,
                "virtual_grid_50k_scroll_frame_us must paint on scroll"
            );
            black_box(o.render_stats.draw_calls);
        });
        headless
            .trim_idle_resources(gwin)
            .expect("trim grid resources");
    }

    {
        let win1080 = headless
            .create_window(
                "perf-terminal-1080p",
                LogicalSize::new(px(1920.0), px(1080.0)),
                ScaleFactor::ONE,
            )
            .expect("1080p terminal window");
        let quote_node = {
            let w = headless.window_mut(win1080).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let header = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1920.0))
                    .height(px(48.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(10.0)),
            );
            let quote = ctx.mount_text(
                header,
                "BTC-USDT 98,432.50",
                TextRole::ControlLabel,
                ctx.theme.palette.text_primary,
                LayoutStyle::default().width(px(220.0)).height(px(24.0)),
            );
            for r in 0..40 {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width(px(1920.0))
                        .height(px(22.0))
                        .clip(Clip::Bounds),
                    VisualStyle::default().with_background(Color::hex(0x141923)),
                );
                for c in 0..8 {
                    let _ = ctx.mount_box(
                        row,
                        LayoutStyle::default().width(px(220.0)).height(px(18.0)),
                        VisualStyle::default().with_background(if (r + c) % 2 == 0 {
                            Color::hex(0x1C2331)
                        } else {
                            Color::hex(0x18202D)
                        }),
                    );
                }
            }
            quote
        };
        let _ = headless.step_window(win1080, 16.0).expect("1080p init");
        suite.measure_us("terminal_1080p_full_repaint_us", 2, 15, 1_200.0, || {
            headless.window_mut(win1080).expect("w").mark_scene_dirty();
            let o = headless.step_window(win1080, 16.0).expect("1080p full");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });
        let mut tick_seq = 0u64;
        suite.measure_us("terminal_1080p_partial_quote_tick_us", 3, 25, 600.0, || {
            tick_seq += 1;
            let _ = headless
                .window_mut(win1080)
                .expect("w")
                .set_text_paint_only(
                    quote_node,
                    format!("BTC-USDT {:.2}", 98_400.0 + (tick_seq % 99) as f64),
                );
            let o = headless.step_window(win1080, 16.0).expect("1080p tick");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });
        headless
            .trim_idle_resources(win1080)
            .expect("trim idle resources");
    }

    {
        let swin = headless
            .create_window(
                "perf-overlay-scrollbar",
                LogicalSize::new(px(640.0), px(400.0)),
                ScaleFactor::ONE,
            )
            .expect("scrollbar win");
        let sa = {
            let w = headless.window_mut(swin).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(
                &mut ctx,
                LayoutStyle::default().row().gap(px(16.0), px(0.0)),
            );
            let sa = ScrollArea::new()
                .layout(LayoutStyle::default().size(px(240.0), px(200.0)))
                .axes(ScrollAxes::Vertical)
                .mount(&mut ctx, root);
            ctx.mount_box(
                sa.viewport(),
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1200.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            sa
        };
        let _ = headless.step_window(swin, 16.0).expect("sb init");

        let host_r = headless
            .window(swin)
            .expect("w")
            .node_screen_rect(sa.outer());
        let host_right = host_r.origin.x.0 + host_r.size.width.0;
        let host_y = host_r.origin.y.0;

        headless.inject_input(
            swin,
            InputKind::Scroll {
                position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = headless.step_window(swin, 16.0).expect("wheel");

        suite.measure_probe_us("scrollbar_sync_noop_us", 2.0, || {
            ui::perf::bench_scrollbar_sync_noop_us(40)
        });
        suite.measure_probe_us("scrollbar_sync_scroll_us", 2.0, || {
            ui::perf::bench_scrollbar_sync_scroll_us(40)
        });

        let (sb_warm, sb_iters) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (3usize, 25usize)
        };
        suite.measure_probe_us("scrollbar_hover_motion_frame_us", 300.0, || {
            headless.inject_input(
                swin,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
                    modifiers: Modifiers::empty(),
                },
            );
            let _ = headless.step_window(swin, 200.0).expect("collapse settle");
            headless.inject_input(
                swin,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(host_right - 4.0), px(host_y + 40.0)),
                    modifiers: Modifiers::empty(),
                },
            );
            let _ = headless.step_window(swin, 1.0).expect("hover expand prime");
            for _ in 0..sb_warm {
                let o = headless
                    .step_window(swin, 1.0)
                    .expect("hover expand warmup");
                assert!(
                    o.motion_only_update,
                    "scrollbar_hover_motion_frame_us warmup was not motion_only_update"
                );
            }
            let mut samples = Vec::with_capacity(sb_iters);
            for _ in 0..sb_iters {
                let t0 = Instant::now();
                let o = headless.step_window(swin, 1.0).expect("hover expand anim");
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
                assert!(
                    o.motion_only_update,
                    "scrollbar_hover_motion_frame_us frame was not motion_only_update"
                );
                black_box(o.motion_only_update);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });
        headless
            .trim_idle_resources(swin)
            .expect("trim sb idle resources");
    }

    {
        let ms_win = headless
            .create_window(
                "perf-multi-select",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("multi-select window");
        let ms_theme = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::International,
            reduce_motion: true,
        });
        let opts_2k: Vec<SelectOption> = (0..2000)
            .map(|i| {
                SelectOption::new(format!("id-{i}"), format!("Venue #{i:04} Spot/Perp"))
                    .trigger_label(format!("V-{i:04}"))
                    .meta(format!("Tier-{}", i % 7))
            })
            .collect();
        let mut mc = {
            let w = headless.window_mut(ms_win).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&ms_theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            for i in 0..200 {
                let b = ctx.mount_box(
                    root,
                    LayoutStyle::default().size(px(16.0), px(16.0)),
                    VisualStyle::default(),
                );
                ctx.set_a11y(b, accesskit::Role::Button, format!("sib-{i}"), None);
            }
            MultiCombobox::new(opts_2k, vec![0, 1])
                .animate_enter(false)
                .mount(&mut ctx, root)
        };
        let _ = headless.step_window(ms_win, 16.0).expect("ms init");

        let (warm_cnt, sample_cnt) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (2usize, 15usize)
        };
        suite.measure_probe_us("multi_combobox_2k_open_us", 1_200.0, || {
            for _ in 0..warm_cnt {
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.open(w, false);
                }
                let _ = headless.step_window(ms_win, 16.0).expect("open warm");
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.close(w);
                }
                let _ = headless.step_window(ms_win, 16.0).expect("close warm");
            }
            let mut samples = Vec::with_capacity(sample_cnt);
            for _ in 0..sample_cnt {
                let t0 = Instant::now();
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.open(w, false);
                }
                let o = headless.step_window(ms_win, 16.0).expect("open bench");
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
                black_box(o.render_stats.draw_calls);
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.close(w);
                }
                let _ = headless.step_window(ms_win, 16.0).expect("close bench");
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(mc.open(w, false));
        }
        let _ = headless.step_window(ms_win, 16.0).expect("mc open");
        let (search_node, vp_node) = {
            let w = headless.window(ms_win).expect("w");
            let panel = w.top_popup_root().expect("mc panel");
            let scroll_outer = *w.children(panel).last().expect("scroll outer");
            let vp = w.first_child(scroll_outer).expect("vp");
            let mut stack = vec![panel];
            let mut sn: Option<NodeId> = None;
            while let Some(n) = stack.pop() {
                if w.editor(n).is_some() {
                    sn = Some(n);
                    break;
                }
                for c in w.children(n) {
                    stack.push(c);
                }
            }
            (sn.expect("search node"), vp)
        };

        let mut filter_toggle = false;
        suite.measure_us("multi_combobox_2k_filter_2k_us", 2, 15, 900.0, || {
            filter_toggle = !filter_toggle;
            let q = if filter_toggle { "15" } else { "tier-3" };
            {
                let w = headless.window_mut(ms_win).expect("w");
                w.set_editor_text_undoable(search_node, q, true);
            }
            headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
            let o = headless.step_window(ms_win, 16.0).expect("filter bench");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            w.set_editor_text_undoable(search_node, "", true);
        }
        headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
        let _ = headless.step_window(ms_win, 16.0).expect("restore 2k");

        suite.measure_us("multi_combobox_2k_toggle_us", 2, 15, 500.0, || {
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.toggle(w, 2, &ms_theme);
            }
            let o = headless.step_window(ms_win, 16.0).expect("toggle bench");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });

        let mut scroll_y = 0.0f32;
        suite.measure_us("multi_combobox_2k_scroll_step_us", 2, 15, 600.0, || {
            scroll_y = if scroll_y < 1500.0 {
                scroll_y + 300.0
            } else {
                0.0
            };
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = w.set_scroll_offset(vp_node, LogicalPoint::new(px(0.0), px(scroll_y)));
            }
            let o = headless.step_window(ms_win, 16.0).expect("scroll bench");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });
        headless
            .trim_idle_resources(ms_win)
            .expect("trim ms resources");
    }

    {
        let bl_win = headless
            .create_window(
                "perf-brand-loader-1080p",
                LogicalSize::new(px(1920.0), px(1080.0)),
                ScaleFactor::ONE,
            )
            .expect("brand loader 1080p window");
        {
            let w = headless.window_mut(bl_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let holder = ctx.mount_box(
                root,
                LayoutStyle::default().column().gap(px(0.0), px(12.0)),
                VisualStyle::default(),
            );
            BrandLoader::new(px(36.0)).mount(&mut ctx, holder);
            let row = ctx.mount_box(
                holder,
                LayoutStyle::default().row().gap(px(12.0), px(0.0)),
                VisualStyle::default(),
            );
            for _ in 0..8 {
                BrandLoader::new(px(24.0)).mount(&mut ctx, row);
            }
        }
        let _ = headless.step_window(bl_win, 16.0).expect("bl init");
        suite.measure_us("brand_loader_motion_step_1080p_us", 3, 25, 400.0, || {
            let o = headless.step_window(bl_win, 16.0).expect("bl motion step");
            assert!(o.motion_only_update);
            black_box(o.motion_only_update);
        });
        headless
            .trim_idle_resources(bl_win)
            .expect("trim bl resources");
    }

    {
        let sl_win = headless
            .create_window(
                "perf-slider-drag",
                LogicalSize::new(px(640.0), px(360.0)),
                ScaleFactor::ONE,
            )
            .expect("slider perf window");
        let slider = {
            let w = headless.window_mut(sl_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            Slider::new(0.0, 100.0, 25.0)
                .step(1.0)
                .width(px(280.0))
                .label("Master")
                .value_text(|v| format_smolstr!("{v:.0}%"))
                .mount_with(&mut ctx, root, |v| {
                    black_box(v);
                })
        };
        let _ = headless.step_window(sl_win, 16.0).expect("slider init");
        let track_r = headless
            .window(sl_win)
            .expect("w")
            .node_screen_rect(slider.track());
        let hit_r = headless
            .window(sl_win)
            .expect("w")
            .node_screen_rect(slider.hit_node());
        let y = hit_r.center().y.0;
        let x0 = track_r.origin.x.0 + 12.0;
        let span = (track_r.size.width.0 - 24.0).max(1.0);
        headless.inject_input(
            sl_win,
            InputKind::PointerDown {
                position: LogicalPoint::new(px(x0), px(y)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = headless.step_window(sl_win, 16.0).expect("slider down");
        let mut drag_seq = 0u64;
        suite.measure_us("ui_slider_drag_step_us", 3, 25, 300.0, || {
            drag_seq = drag_seq.wrapping_add(1);
            let frac = ((drag_seq % 40) as f32) / 39.0;
            headless.inject_input(
                sl_win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x0 + span * frac), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let o = headless
                .step_window(sl_win, 16.0)
                .expect("slider drag step");
            assert!(o.did_paint);
            black_box(o.did_paint);
        });
        headless.inject_input(
            sl_win,
            InputKind::PointerUp {
                position: LogicalPoint::new(px(x0), px(y)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        headless
            .trim_idle_resources(sl_win)
            .expect("trim slider resources");
    }

    suite.measure_us("font_targeted_first_shape_us", 1, 15, 200.0, || {
        let mut shaper = TextShaper::new();
        let style = TextStyle::default();
        let shaped = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style, None);
        black_box(shaped.width);
    });

    {
        let mut shaper = TextShaper::new();
        let style = TextStyle::default().with_size(px(14.0));
        let sample = shaper.shape(
            "BTC-USDT 98,432.50 永续合约外观服务器管理新增代理0123456789",
            &[],
            &style,
            None,
        );
        let mut glyph_pool = Vec::new();
        for line in &sample.lines {
            for run in &line.runs {
                for g in &run.glyphs {
                    if g.glyph_id != 0 {
                        glyph_pool.push((
                            run.font_data.clone(),
                            run.font_key,
                            g.glyph_id,
                            run.skew_deg,
                            run.embolden,
                            run.normalized_coords.clone(),
                        ));
                    }
                }
            }
        }
        let mut rast_atlas = GlyphAtlas::new(1024, 4);
        if let Some((fd, fk, gid, skew, emb, coords)) = glyph_pool.first() {
            let warm_key = GlyphKey::new(*fk, *gid, 14.0, 0, *skew, *emb, true, coords);
            let _ = rast_atlas.get_or_rasterize(fd, warm_key, coords, 0);
        }
        let mut rast_seq = 0u32;
        suite.measure_us("glyph_rasterize_native_100_us", 2, 15, 400.0, || {
            rast_seq = rast_seq.wrapping_add(1);
            let size_px = 11.0 + (rast_seq % 200) as f32 * 0.25;
            for i in 0..100usize {
                let (fd, fk, gid, skew, emb, coords) = &glyph_pool[i % glyph_pool.len()];
                let key = GlyphKey::new(*fk, *gid, size_px, 0, *skew, *emb, true, coords);
                black_box(rast_atlas.get_or_rasterize(fd, key, coords, 0));
            }
        });

        let mut hit_atlas = GlyphAtlas::new(1024, 4);
        let mut hit_items = Vec::with_capacity(1000);
        for i in 0..1000usize {
            let (fd, fk, gid, skew, emb, coords) = &glyph_pool[i % glyph_pool.len()];
            let key = GlyphKey::new(*fk, *gid, 14.0, 0, *skew, *emb, true, coords);
            let _ = hit_atlas.get_or_rasterize(fd, key, coords, 0);
            hit_items.push((fd.clone(), key, coords.clone()));
        }
        suite.measure_batched_us("glyph_atlas_cache_hit_1000_us", 3, 25, 40.0, || {
            for (fd, key, coords) in &hit_items {
                black_box(hit_atlas.get_or_rasterize(fd, *key, coords, 0));
            }
        });

        let mut fast_shaper = TextShaper::new();
        let _ = fast_shaper.shape("BTC-USDT 0.00 永续", &[], &style, None);
        let labels: Vec<String> = (0..4000usize)
            .map(|i| format!("BTC-永续 #{i:04}"))
            .collect();
        let mut label_off = 0usize;
        suite.measure_batched_us("fast_shaper_cjk_latin_200_us", 2, 20, 45.0, || {
            let base = label_off;
            label_off = (label_off + 200) % 3800;
            for i in 0..200usize {
                let shaped = fast_shaper.shape(&labels[base + i], &[], &style, None);
                black_box(shaped.width);
            }
        });
    }

    #[cfg(target_os = "windows")]
    {
        let pso_iters = if cfg!(debug_assertions) { 3 } else { 9 };
        suite.measure_probe_us("pso_library_load_all_us", 5_000.0, || {
            ui::perf::bench_pso_library_load_all_us(pso_iters)
        });
        let resize_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("win32_frosted_resize_within_cap_us", 50.0, || {
            ui::perf::bench_win32_frosted_resize_within_cap_us(resize_iters)
        });
        let resolve_iters = if cfg!(debug_assertions) { 3 } else { 25 };
        suite.measure_probe_us(
            "win32_srgb_premul_resolve_partial_scissor_us",
            400.0,
            || ui::perf::bench_win32_srgb_premul_resolve_partial_scissor_us(resolve_iters),
        );
        let wm_iters = if cfg!(debug_assertions) { 5 } else { 40 };
        suite.measure_probe_us("modal_wm_size_nonblocking_us", 50.0, || {
            ui::perf::bench_modal_wm_size_nonblocking_us(wm_iters)
        });
        let glass_iters = if cfg!(debug_assertions) { 2 } else { 9 };
        suite.measure_probe_us("win32_dark_glass_profile_switch_us", 500.0, || {
            ui::perf::bench_win32_dark_glass_profile_switch_us(glass_iters)
        });
    }

    {
        let fwin = headless
            .create_window(
                "perf-frosted-workspace",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("frosted workspace win");
        let quote_node = {
            let w = headless.window_mut(fwin).expect("w");
            w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
            let mut ctx = UiContext::new(w, Theme::dark());
            assert_eq!(ctx.window.clear_color(), Color::TRANSPARENT);
            let root = WindowBackdropRoot::mount(
                &mut ctx,
                LayoutStyle::default().row().gap(px(8.0), px(8.0)),
            );
            let mut quote = root;
            for p_idx in 0..4 {
                let panel = GlassPanel::new()
                    .layout(
                        LayoutStyle::default()
                            .column()
                            .width(px(300.0))
                            .height(px(680.0))
                            .gap(px(0.0), px(4.0)),
                    )
                    .mount(&mut ctx, root);
                for r in 0..16 {
                    let row = ctx.mount_box(
                        panel,
                        LayoutStyle::default()
                            .row()
                            .width(px(280.0))
                            .height(px(22.0)),
                        VisualStyle::default(),
                    );
                    let txt = ctx.mount_text(
                        row,
                        "BTC-USDT 98,432.50",
                        TextRole::Numeric,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default().width(px(200.0)).height(px(20.0)),
                    );
                    if p_idx == 0 && r == 0 {
                        quote = txt;
                    }
                }
            }
            quote
        };
        let _ = headless.step_window(fwin, 16.0).expect("frosted init");
        assert_eq!(
            headless
                .inspect_scene(fwin)
                .expect("frosted scene")
                .backdrop_blur_count,
            0
        );
        let tel_before = headless.gpu_telemetry(fwin).unwrap_or_default();
        let mut f_seq = 0u64;
        suite.measure_us(
            "ui_frosted_workspace_tick_partial_scissor_us",
            3,
            25,
            500.0,
            || {
                f_seq += 1;
                let _ = headless.window_mut(fwin).expect("w").set_text_paint_only(
                    quote_node,
                    format!("BTC-USDT {:.2}", 98_400.0 + (f_seq % 97) as f64),
                );
                let o = headless.step_window(fwin, 16.0).expect("frosted tick");
                assert!(o.did_paint);
                black_box(o.render_stats.draw_calls);
            },
        );
        let tel_after = headless.gpu_telemetry(fwin).unwrap_or_default();
        assert_eq!(
            headless
                .inspect_scene(fwin)
                .expect("frosted scene")
                .backdrop_blur_count,
            0
        );
        assert!(tel_after.partial_scissor_frames > tel_before.partial_scissor_frames);
        headless
            .trim_idle_resources(fwin)
            .expect("trim frosted workspace");

        let owin = headless
            .create_window(
                "perf-frosted-overlay",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("frosted overlay win");
        {
            let w = headless.window_mut(owin).expect("w");
            w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
            let theme = Theme::dark();
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width(px(1200.0))
                        .height(px(640.0)),
                )
                .mount(&mut ctx, root);
            let mut content = CanvasContent::default();
            let mut bars = Vec::with_capacity(800);
            let mut pts = Vec::with_capacity(400);
            for i in 0..800 {
                let x = (i as f32) * 1.4;
                let h = 30.0 + ((i * 13) % 140) as f32;
                bars.push(BarInstance::candle(
                    x,
                    2.5,
                    260.0 - h * 0.4,
                    260.0 + h * 0.4,
                    260.0 - h * 0.6,
                    260.0 + h * 0.6,
                    theme.market_color(i % 2 == 0),
                ));
                if i < 400 {
                    pts.push(LogicalPoint::new(
                        px(x * 2.5),
                        px(280.0 + (i as f32 * 0.05).sin() * 90.0),
                    ));
                }
            }
            content.layers.push(CanvasLayer::Bars(bars));
            content
                .layers
                .push(CanvasLayer::Polyline(PolylineLayer::new(
                    pts,
                    px(1.5),
                    theme.series_color(1),
                )));
            let anchor = ctx.mount_box(
                panel,
                LayoutStyle::default().size(px(120.0), px(28.0)),
                VisualStyle::default(),
            );
            ctx.mount_canvas(
                panel,
                content,
                LayoutStyle::default().width(px(1160.0)).height(px(540.0)),
                canvas_cap,
            );
            let _ = Popover::new()
                .width(px(360.0))
                .animate_enter(false)
                .open_anchored(
                    &mut ctx,
                    anchor,
                    |c, body| {
                        for idx in 0..6 {
                            c.mount_text(
                                body,
                                format!("Frosted Overlay Item #{idx}"),
                                TextRole::Body,
                                c.theme.palette.text_primary,
                                LayoutStyle::default(),
                            );
                        }
                    },
                    None,
                );
        }
        let init_overlay = headless.step_window(owin, 16.0).expect("overlay init");
        assert!(
            headless
                .inspect_scene(owin)
                .expect("overlay scene")
                .backdrop_blur_count
                >= 1
        );
        black_box(init_overlay.render_stats.draw_calls);
        suite.measure_us(
            "ui_frosted_overlay_dual_source_backdrop_us",
            2,
            15,
            1_200.0,
            || {
                headless.window_mut(owin).expect("w").mark_scene_dirty();
                let o = headless.step_window(owin, 16.0).expect("overlay step");
                assert!(o.did_paint);
                black_box(o.render_stats.draw_calls);
            },
        );
        #[cfg(target_os = "windows")]
        {
            let (gpu_warm, gpu_iters) = if cfg!(debug_assertions) {
                (1usize, 3usize)
            } else {
                (3usize, 15usize)
            };
            suite.measure_probe_us("win32_frosted_overlay_gpu_time_us", 2_000.0, || {
                for _ in 0..gpu_warm {
                    headless.window_mut(owin).expect("w").mark_scene_dirty();
                    let o = headless.step_window(owin, 16.0).expect("gpu overlay warm");
                    assert!(o.did_paint && o.did_render);
                    let _ = headless.flush_gpu_and_read_time_us(owin);
                }
                let mut samples = Vec::with_capacity(gpu_iters);
                for _ in 0..gpu_iters {
                    headless.window_mut(owin).expect("w").mark_scene_dirty();
                    let o = headless.step_window(owin, 16.0).expect("gpu overlay step");
                    assert!(o.did_paint && o.did_render);
                    let gpu_us = headless
                        .flush_gpu_and_read_time_us(owin)
                        .expect("windows d3d12 gpu timestamp");
                    assert!(
                        gpu_us.is_finite() && gpu_us > 0.0,
                        "win32_frosted_overlay_gpu_time_us expected finite positive GPU time, got {gpu_us}"
                    );
                    samples.push(gpu_us);
                }
                samples.sort_by(f64::total_cmp);
                samples[samples.len() / 2]
            });
        }
        headless
            .trim_idle_resources(owin)
            .expect("trim frosted overlay");

        let rwin = headless
            .create_window(
                "perf-glass-panel-rim-1080p",
                LogicalSize::new(px(1920.0), px(1080.0)),
                ScaleFactor::ONE,
            )
            .expect("rim 1080p win");
        let rim_search = {
            let w = headless.window_mut(rwin).expect("w");
            w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
            let theme = Theme::dark();
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let top = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(36.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            );
            let search = SearchInput::new("BTC-USDT")
                .width(px(360.0))
                .chrome_well(true)
                .mount(&mut ctx, top);
            let grid = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1912.0))
                    .height(px(1016.0))
                    .gap(px(4.0), px(4.0)),
                VisualStyle::default(),
            );
            for p_idx in 0..4 {
                let panel = GlassPanel::new()
                    .layout(
                        LayoutStyle::default()
                            .column()
                            .width(px(475.0))
                            .height(px(1016.0))
                            .gap(px(0.0), px(4.0)),
                    )
                    .mount(&mut ctx, grid);
                if p_idx < 2 {
                    let plot = ctx.mount_box(
                        panel,
                        LayoutStyle::default().width(px(460.0)).height(px(420.0)),
                        VisualStyle::default(),
                    );
                    let mut content = CanvasContent::default();
                    let mut bars = Vec::with_capacity(120);
                    for i in 0..120 {
                        let x = (i as f32) * 3.6;
                        let h = 24.0 + ((i * 11) % 90) as f32;
                        bars.push(BarInstance::candle(
                            x,
                            2.2,
                            200.0 - h * 0.4,
                            200.0 + h * 0.4,
                            200.0 - h * 0.6,
                            200.0 + h * 0.6,
                            theme.market_color(i % 2 == 0),
                        ));
                    }
                    content.layers.push(CanvasLayer::Bars(bars));
                    ctx.mount_canvas(
                        plot,
                        content,
                        LayoutStyle::default().width(px(460.0)).height(px(420.0)),
                        canvas_cap,
                    );
                }
                for r in 0..12 {
                    ctx.mount_text(
                        panel,
                        format!("PANEL-{p_idx} ROW-{r:02} 98,432.50"),
                        TextRole::Numeric,
                        theme.palette.text_primary,
                        LayoutStyle::default().width(px(300.0)).height(px(20.0)),
                    );
                }
            }
            search
        };
        let _ = headless.step_window(rwin, 16.0).expect("rim 1080p init");
        assert_eq!(
            headless
                .inspect_scene(rwin)
                .expect("rim 1080p scene")
                .backdrop_blur_count,
            0
        );
        suite.measure_us(
            "ui_glass_panel_rim_full_repaint_1080p_us",
            2,
            15,
            1_200.0,
            || {
                headless.window_mut(rwin).expect("w").mark_scene_dirty();
                let o = headless.step_window(rwin, 16.0).expect("rim 1080p step");
                assert!(o.did_paint);
                black_box(o.render_stats.draw_calls);
            },
        );
        let cw_center = headless
            .window(rwin)
            .expect("w")
            .node_rect(rim_search.root())
            .expect("cw rect")
            .center();
        let outside_pt = LogicalPoint::new(px(4.0), px(4.0));
        let mut cw_toggle = false;
        suite.measure_us(
            "ui_frosted_chrome_well_hover_motion_us",
            3,
            25,
            600.0,
            || {
                cw_toggle = !cw_toggle;
                headless.inject_input(
                    rwin,
                    InputKind::PointerMove {
                        position: if cw_toggle { cw_center } else { outside_pt },
                        modifiers: Modifiers::empty(),
                    },
                );
                let o1 = headless.step_window(rwin, 16.0).expect("cw hover trigger");
                let o2 = headless.step_window(rwin, 16.0).expect("cw hover motion");
                assert!(!o1.did_layout && !o2.did_layout);
                assert!(o2.motion_only_update);
                black_box(o2.render_stats.draw_calls);
            },
        );
        headless
            .trim_idle_resources(rwin)
            .expect("trim rim 1080p win");

        suite.measure_probe_us("ui_theme_backdrop_resolve_1000_us", 12.0, || {
            ui::perf::bench_theme_backdrop_resolve_1000_us(50)
        });
    }

    #[cfg(target_os = "macos")]
    {
        let warm_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("metal_warm_binary_archive_init_us", 15_000.0, || {
            ui::perf::bench_metal_warm_binary_archive_init_us(warm_iters)
        });
        let rb_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("metal_first_frame_with_readback_us", 25_000.0, || {
            ui::perf::bench_metal_first_frame_with_readback_us(rb_iters)
        });
        let mf_iters = if cfg!(debug_assertions) { 2 } else { 9 };
        suite.measure_probe_us("mac_fonts_targeted_load_us", 15_000.0, || {
            ui::perf::bench_mac_fonts_targeted_load_us(mf_iters)
        });

        let cards_win = headless
            .create_window(
                "perf-1000-cards-metal",
                LogicalSize::new(px(1440.0), px(900.0)),
                ScaleFactor::new(2.0),
            )
            .expect("1000 cards win");
        let motion_card = {
            let w = headless.window_mut(cards_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let mut first = root;
            for r in 0..40 {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width(px(1400.0))
                        .height(px(20.0)),
                    VisualStyle::default(),
                );
                for c in 0..25 {
                    let card = ctx.mount_box(
                        row,
                        LayoutStyle::default().width(px(52.0)).height(px(18.0)),
                        VisualStyle::default()
                            .with_background(Color::hex(0x1C2331))
                            .with_radius(px(4.0))
                            .with_border(px(1.0), Color::hex(0x2D3748))
                            .with_shadow(ui::style::ShadowStyle {
                                offset: LogicalPoint::new(px(0.0), px(2.0)),
                                blur: px(4.0),
                                spread: px(0.0),
                                color: Color::rgba8(0, 0, 0, 96),
                            }),
                    );
                    if r == 0 && c == 0 {
                        first = card;
                    }
                }
            }
            first
        };
        let _ = headless.step_window(cards_win, 16.0).expect("cards init");
        suite.measure_us("ui_1000_cards_metal_frame_us", 2, 15, 12_000.0, || {
            headless
                .window_mut(cards_win)
                .expect("w")
                .mark_scene_dirty();
            let o = headless.step_window(cards_win, 16.0).expect("cards frame");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });
        {
            let w = headless.window_mut(cards_win).expect("w");
            w.animate_scalar(
                Some(motion_card),
                PropertyKind::Opacity,
                0.3,
                1.0,
                TransitionCurve::Timed {
                    duration_s: 60.0,
                    easing: Easing::Linear,
                    repeat: RepeatMode::Infinite,
                },
                0.0,
            );
        }
        let _ = headless
            .step_window(cards_win, 16.0)
            .expect("cards motion prime");
        suite.measure_us("ui_motion_only_frame_us", 3, 25, 4_000.0, || {
            let o = headless.step_window(cards_win, 16.0).expect("cards motion");
            assert!(o.motion_only_update);
            black_box(o.motion_only_update);
        });
        headless.trim_idle_resources(cards_win).expect("trim cards");

        let bd_win = headless
            .create_window(
                "perf-backdrop-blur-metal",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::new(2.0),
            )
            .expect("bd win");
        let bd_bg = {
            let w = headless.window_mut(bd_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let bg = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1280.0), px(720.0)),
                VisualStyle::default().with_background(Color::hex(0x161B26)),
            );
            let _ = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(64.0), px(64.0))
                    .size(px(480.0), px(320.0)),
                VisualStyle::default()
                    .with_background(Color::rgba8(34, 34, 42, 200))
                    .with_radius(px(8.0))
                    .with_backdrop_blur(px(12.0)),
            );
            bg
        };
        let _ = headless.step_window(bd_win, 16.0).expect("bd init");
        let mut bd_seq = 0u8;
        suite.measure_us("ui_backdrop_blur_metal_frame_us", 2, 15, 10_000.0, || {
            bd_seq = bd_seq.wrapping_add(1);
            let w = headless.window_mut(bd_win).expect("w");
            let _ = w.set_visual_style(
                bd_bg,
                VisualStyle::default().with_background(Color::rgba8(
                    20 + (bd_seq % 40),
                    28,
                    40,
                    255,
                )),
            );
            let o = headless.step_window(bd_win, 16.0).expect("bd step");
            assert!(o.did_paint);
            black_box(o.render_stats.draw_calls);
        });
        headless.trim_idle_resources(bd_win).expect("trim bd");

        let dense_win = headless
            .create_window(
                "perf-chart-dense-metal",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("dense chart win");
        {
            let w = headless.window_mut(dense_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = ctx.root();
            let mut content = CanvasContent::default();
            let mut bars = Vec::with_capacity(2500);
            let mut pts = Vec::with_capacity(1500);
            for i in 0..2500 {
                let x = (i as f32) * 0.5;
                let h = 40.0 + ((i * 19) % 180) as f32;
                let col = if i % 2 == 0 {
                    Color::hex(0x2EA043)
                } else {
                    Color::hex(0xF85149)
                };
                bars.push(BarInstance::candle(
                    x,
                    3.5,
                    300.0 - h * 0.4,
                    300.0 + h * 0.4,
                    300.0 - h * 0.6,
                    300.0 + h * 0.6,
                    col,
                ));
                if i < 1500 {
                    pts.push(LogicalPoint::new(
                        px(x * 1.5),
                        px(320.0 + (i as f32 * 0.04).sin() * 120.0),
                    ));
                }
            }
            content.layers.push(CanvasLayer::Bars(bars));
            content.layers.push(CanvasLayer::Polyline(
                PolylineLayer::new(pts, px(1.5), Color::hex(0x58A6FF)).with_glow(6.0, 0.35),
            ));
            content
                .layers
                .push(CanvasLayer::ActiveGlow(ui::canvas::ActiveBarGlow {
                    shape: ui::canvas::ActiveBarGlowShape::SolidCandle {
                        x_center: 1200.0,
                        body_width: 4.0,
                        open_y: 260.0,
                        close_y: 340.0,
                        wick_width: 1.5,
                        wick_top: 230.0,
                        wick_bottom: 370.0,
                    },
                    color: Color::hex(0x2EA043),
                    inner_sigma: 2.0,
                    outer_sigma: 8.0,
                    inner_alpha: 0.45,
                    outer_alpha: 0.25,
                }));
            ctx.mount_canvas(
                root,
                content,
                LayoutStyle::default().width(px(1200.0)).height(px(640.0)),
                canvas_cap,
            );
        }
        let init_dense = headless.step_window(dense_win, 16.0).expect("dense init");
        assert!(init_dense.render_stats.canvas_triangles >= 5_000);
        suite.measure_us("chart_dense_metal_frame_us", 2, 15, 12_000.0, || {
            headless
                .window_mut(dense_win)
                .expect("w")
                .mark_scene_dirty();
            let o = headless.step_window(dense_win, 16.0).expect("dense step");
            assert!(o.did_paint);
            black_box(o.render_stats.canvas_triangles);
        });
        headless.trim_idle_resources(dense_win).expect("trim dense");
    }

    #[cfg(target_os = "linux")]
    {
        let warm_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("vulkan_warm_pipeline_cache_init_us", 25_000.0, || {
            ui::perf::bench_vulkan_warm_pipeline_cache_init_us(warm_iters)
        });
        let rb_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("vulkan_first_frame_with_readback_us", 50_000.0, || {
            ui::perf::bench_vulkan_first_frame_with_readback_us(rb_iters)
        });
    }

    {
        let wake_win = headless
            .create_window(
                "perf-rect-override-wake",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("wake win");
        let ov_node = {
            let w = headless.window_mut(wake_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            for _r in 0..80 {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width(px(1200.0))
                        .height(px(18.0))
                        .clip(Clip::Bounds),
                    VisualStyle::default().with_background(Color::hex(0x141923)),
                );
                for _ in 0..10 {
                    let _ = ctx.mount_box(
                        row,
                        LayoutStyle::default().width(px(110.0)).height(px(16.0)),
                        VisualStyle::default().with_background(Color::hex(0x1C2331)),
                    );
                }
            }
            let ov = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default().with_background(Color::hex(0x38BDF8)),
            );
            ctx.window.set_motion_scalar(ov, PropertyKind::Opacity, 0.0);
            ctx.window.set_motion_rect(ov, [120.0, 80.0, 260.0, 24.0]);
            ov
        };
        let _ = headless.step_window(wake_win, 16.0).expect("wake init");
        let (warm_cnt, sample_cnt) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (3usize, 25usize)
        };
        suite.measure_probe_us("ui_rect_override_wake_damage_frame_us", 500.0, || {
            for _ in 0..warm_cnt {
                {
                    let w = headless.window_mut(wake_win).expect("w");
                    w.set_motion_scalar(ov_node, PropertyKind::Opacity, 1.0);
                    w.set_motion_rect(ov_node, [120.0, 80.0, 260.0, 24.0]);
                }
                let o = headless.step_window(wake_win, 16.0).expect("wake warm");
                assert!(o.did_paint && !o.did_layout);
                {
                    let w = headless.window_mut(wake_win).expect("w");
                    w.set_motion_scalar(ov_node, PropertyKind::Opacity, 0.0);
                    w.mark_paint_dirty(ov_node);
                }
                let cull = headless.step_window(wake_win, 16.0).expect("cull warm");
                assert!(cull.did_paint && !cull.did_layout);
                assert_eq!(
                    headless
                        .window(wake_win)
                        .expect("w")
                        .gpu_motion_slot(ov_node),
                    ui::animation::GpuMotionSlot::IDENTITY
                );
            }
            let mut samples = Vec::with_capacity(sample_cnt);
            for _ in 0..sample_cnt {
                let t0 = Instant::now();
                {
                    let w = headless.window_mut(wake_win).expect("w");
                    w.set_motion_scalar(ov_node, PropertyKind::Opacity, 1.0);
                    w.set_motion_rect(ov_node, [120.0, 80.0, 260.0, 24.0]);
                }
                let o = headless.step_window(wake_win, 16.0).expect("wake bench");
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
                assert!(o.did_paint && !o.did_layout);
                let dmg = o.damage_rect.expect("wake damage");
                assert!(dmg[0] <= 120.0 && dmg[0] + dmg[2] >= 380.0);
                black_box(o.render_stats.draw_calls);
                {
                    let w = headless.window_mut(wake_win).expect("w");
                    w.set_motion_scalar(ov_node, PropertyKind::Opacity, 0.0);
                    w.mark_paint_dirty(ov_node);
                }
                let cull = headless.step_window(wake_win, 16.0).expect("cull bench");
                assert!(cull.did_paint && !cull.did_layout);
                assert_eq!(
                    headless
                        .window(wake_win)
                        .expect("w")
                        .gpu_motion_slot(ov_node),
                    ui::animation::GpuMotionSlot::IDENTITY
                );
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });
        headless
            .trim_idle_resources(wake_win)
            .expect("trim wake win");
    }

    {
        let hwin = headless
            .create_window(
                "perf-persistent-hover-follow",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("hover follow win");
        let theme = Theme::dark();
        let mut hover_card = {
            let w = headless.window_mut(hwin).expect("w");
            w.set_window_backdrop_mode(WindowBackdropMode::PreTintedMaterial);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width(px(1200.0))
                        .height(px(640.0)),
                )
                .mount(&mut ctx, root);
            for idx in 0..8 {
                ctx.mount_text(
                    panel,
                    format!("Glass Panel Row #{idx} 98,432.50"),
                    TextRole::Numeric,
                    theme.palette.text_primary,
                    LayoutStyle::default().width(px(320.0)).height(px(22.0)),
                );
            }
            HoverCard::new()
                .side(PopupSide::Right)
                .align(PopupAlign::Start)
                .offset(12.0)
                .margin(8.0)
                .width(px(220.0))
                .animate_enter(false)
                .mount_persistent(&mut ctx, |c, body| {
                    for row in 0..3 {
                        c.mount_text(
                            body,
                            format!("Hover Metric #{row}"),
                            TextRole::Body,
                            c.theme.palette.text_primary,
                            LayoutStyle::default().width(px(180.0)).height(px(18.0)),
                        );
                    }
                })
        };
        let _ = headless.step_window(hwin, 16.0).expect("hover init");
        let card_size = LogicalSize::new(px(220.0), px(80.0));
        {
            let w = headless.window_mut(hwin).expect("w");
            hover_card.show_at_point(
                w,
                LogicalPoint::new(px(200.0), px(200.0)),
                Some(card_size),
                &theme,
            );
        }
        let show_out = headless.step_window(hwin, 16.0).expect("hover show");
        assert!(show_out.did_paint);
        assert!(
            headless
                .inspect_scene(hwin)
                .expect("hover scene")
                .backdrop_blur_count
                >= 1
        );
        let mut h_seq = 0usize;
        suite.measure_us(
            "ui_persistent_hover_card_cursor_follow_motion_only_us",
            3,
            25,
            600.0,
            || {
                h_seq = h_seq.wrapping_add(1);
                let cx = 200.0 + ((h_seq % 40) as f32) * 6.0;
                let cy = 160.0 + ((h_seq % 20) as f32) * 4.0;
                {
                    let w = headless.window_mut(hwin).expect("w");
                    hover_card.show_at_point(
                        w,
                        LogicalPoint::new(px(cx), px(cy)),
                        Some(card_size),
                        &theme,
                    );
                }
                let o = headless.step_window(hwin, 16.0).expect("hover follow");
                assert!(o.motion_only_update && !o.did_layout && !o.did_paint);
                black_box(o.render_stats.draw_calls);
            },
        );
        headless
            .trim_idle_resources(hwin)
            .expect("trim hover follow win");
    }

    {
        let gwin = headless
            .create_window(
                "perf-arc-gauge-tess",
                LogicalSize::new(px(320.0), px(220.0)),
                ScaleFactor::new(2.0),
            )
            .expect("gauge perf win");
        let arc_content = {
            let w = headless.window_mut(gwin).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let gauge = ArcGauge::new(72.0, "Greed")
                .size(px(240.0), px(160.0))
                .reference_value(Some(64.0))
                .mount(&mut ctx, root);
            ctx.window
                .canvas_content(gauge.arc_node())
                .expect("arc content")
                .clone()
        };
        let mut tess = TessellatedCanvas::default();
        build_tessellated_canvas(
            &mut tess,
            &arc_content,
            LogicalPoint::ZERO,
            ScaleFactor::new(2.0),
        );
        suite.measure_batched_us("ui_arc_gauge_annular_tessellate_us", 5, 40, 150.0, || {
            build_tessellated_canvas(
                &mut tess,
                &arc_content,
                LogicalPoint::ZERO,
                ScaleFactor::new(2.0),
            );
            black_box(tess.indices.len());
        });
    }

    {
        struct VarRow {
            title: TextCellHandle,
            meta: NumericCellHandle,
        }
        impl RowSlot for VarRow {
            type Item<'a> = usize;
            type Context<'a> = ();

            fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
                let p = ctx.theme.palette;
                let row = ctx.mount_box(
                    host.row_node,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .align_center()
                        .justify_between(),
                    VisualStyle::default(),
                );
                let title = TextCell::new(TextRole::ControlLabel, p.text_primary)
                    .layout(LayoutStyle::default().width(px(220.0)).flex_shrink(0.0))
                    .mount(ctx, row, "");
                let meta = NumericCell::new(p.text_muted)
                    .layout(LayoutStyle::default().width(px(100.0)).flex_shrink(0.0))
                    .mount(ctx, row, "");
                Self { title, meta }
            }

            fn bind_slot(
                &mut self,
                ctx: &mut UiContext<'_>,
                _meta: &RowBindMeta,
                item: Self::Item<'_>,
                _user: &mut Self::Context<'_>,
            ) {
                let _ = self
                    .title
                    .set_text(ctx.window, &format_smolstr!("Feed #{item:05}"));
                let _ = self
                    .meta
                    .set_text(ctx.window, &format_smolstr!("{}.25", item % 999));
            }

            fn deactivate_slot(&mut self, _window: &mut Window) {}

            fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
                self.title
                    .sync_theme(window, theme, theme.palette.text_primary);
                self.meta
                    .sync_theme(window, theme, theme.palette.text_muted);
            }
        }

        let vwin = headless
            .create_window(
                "perf-vlist-var-50k",
                LogicalSize::new(px(480.0), px(520.0)),
                ScaleFactor::ONE,
            )
            .expect("vlist win");
        let theme = Theme::dark();
        let keys: Vec<usize> = (0..50_000).collect();
        let heights: Vec<f32> = (0..50_000)
            .map(|i| match i % 4 {
                0 => 28.0,
                1 => 44.0,
                2 => 64.0,
                _ => 36.0,
            })
            .collect();
        let mut list = {
            let w = headless.window_mut(vwin).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let mut l = VirtualList::<usize, VarRow>::mount(
                &mut ctx,
                root,
                VirtualListConfig::new("var-50k").extent(RowExtent::Variable),
            );
            l.sync_variable(&mut ctx, &keys, &heights, &[], |i| i, &mut ());
            l
        };
        let _ = headless.step_window(vwin, 16.0).expect("vlist init");
        let mut offset = 0.0f32;
        suite.measure_us(
            "virtual_list_variable_50k_scroll_frame_us",
            3,
            25,
            250.0,
            || {
                offset = (offset + 200.0) % 1_800_000.0;
                {
                    let w = headless.window_mut(vwin).expect("w");
                    let mut ctx = UiContext::new(w, Arc::clone(&theme));
                    let _ = list.set_scroll_y(ctx.window, offset);
                    let _ = list.sync_scroll(&mut ctx, &[], |i| i, &mut ());
                }
                let o = headless.step_window(vwin, 16.0).expect("vlist scroll");
                assert!(o.did_paint || o.motion_only_update);
                black_box(o.render_stats.draw_calls);
            },
        );
        headless.trim_idle_resources(vwin).expect("trim vlist win");
    }

    {
        struct TickRow {
            fill: RowFillHandle,
            flash: RowFlashHandle,
            sym: TextCellHandle,
            px: NumericCellHandle,
            chg: NumericCellHandle,
            spark: SparklineCellHandle,
            range: RangeBarCellHandle,
        }
        impl RowSlot for TickRow {
            type Item<'a> = (usize, u64, &'a [f64]);
            type Context<'a> = ();

            fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
                let p = ctx.theme.palette;
                let fill = RowFill::new(p.market_up.with_opacity(0.08))
                    .anchor(RowFillAnchor::Trailing)
                    .mount(ctx, host.backdrop_slot.fill_host);
                let flash = RowFlashHandle::bind_existing(fill.node());
                let row = ctx.mount_box(
                    host.row_node,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height_percent(1.0)
                        .align_center()
                        .gap(px(6.0), px(0.0)),
                    VisualStyle::default(),
                );
                let sym = TextCell::new(TextRole::ControlLabel, p.text_primary)
                    .layout(LayoutStyle::default().width(px(88.0)).flex_shrink(0.0))
                    .mount(ctx, row, "");
                let px_c = NumericCell::new(p.text_primary)
                    .layout(LayoutStyle::default().width(px(96.0)).flex_shrink(0.0))
                    .mount(ctx, row, "");
                let chg = NumericCell::new(p.market_up)
                    .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
                    .mount(ctx, row, "");
                let spark = SparklineCell::new(px(76.0), px(16.0), p.market_up)
                    .layout(LayoutStyle::default().width(px(84.0)).flex_shrink(0.0))
                    .mount(ctx, row, SparklineData::new(&[]));
                let range = RangeBarCell::new(px(64.0), px(6.0), p.accent)
                    .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
                    .mount(ctx, row, 0.5);
                Self {
                    fill,
                    flash,
                    sym,
                    px: px_c,
                    chg,
                    spark,
                    range,
                }
            }

            fn bind_slot(
                &mut self,
                ctx: &mut UiContext<'_>,
                meta: &RowBindMeta,
                item: Self::Item<'_>,
                _user: &mut Self::Context<'_>,
            ) {
                let (idx, seq, pts) = item;
                let p = ctx.theme.palette;
                self.fill.sync_geometry(
                    ctx.window,
                    meta.row_rect,
                    ((idx % 9) + 1) as f32 * 0.08,
                    false,
                );
                let _ = self
                    .sym
                    .set_text(ctx.window, &format_smolstr!("SYM{idx:02}"));
                let price_val = 98_000.0 + idx as f64 * 12.5 + (seq % 17) as f64 * 0.05;
                let _ = self.px.set_text(ctx.window, &format_price(price_val, 2));
                let _ = self.chg.set_text(
                    ctx.window,
                    &format_smolstr!("+{:.2}%", 0.15 + ((idx + seq as usize) % 50) as f64 * 0.05),
                );
                let col = if idx % 2 == 0 {
                    p.market_up
                } else {
                    p.market_down
                };
                self.spark.update(
                    ctx.window,
                    SparklineData::new(pts),
                    SparklineStyle::line(col),
                );
                let _ = self.range.set_value(
                    ctx.window,
                    ((idx + seq as usize) % 10) as f32 * 0.1,
                    col,
                    p.text_primary,
                );
            }

            fn deactivate_slot(&mut self, window: &mut Window) {
                self.fill.hide(window);
                self.flash.reset(window, 0.0);
            }

            fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
                self.sym
                    .sync_theme(window, theme, theme.palette.text_primary);
                self.px
                    .sync_theme(window, theme, theme.palette.text_primary);
                self.chg.sync_theme(window, theme, theme.palette.market_up);
                self.range.sync_theme(window, theme);
            }
        }

        let twin = headless
            .create_window(
                "perf-table-60hz-30rows",
                LogicalSize::new(px(480.0), px(760.0)),
                ScaleFactor::ONE,
            )
            .expect("table tick win");
        let theme = Theme::dark();
        let keys: Vec<usize> = (0..120).collect();
        let sparks: Vec<Vec<f64>> = (0..120)
            .map(|r| {
                (0..12)
                    .map(|i| 50.0 + ((i + r) as f64 * 0.4).sin() * 8.0)
                    .collect()
            })
            .collect();
        let cols = vec![
            ColumnSpec::fixed("s", "Sym", 88.0),
            ColumnSpec::fixed("p", "Last", 96.0).align(ColumnAlign::End),
            ColumnSpec::fixed("c", "Chg", 72.0).align(ColumnAlign::End),
            ColumnSpec::fixed("sp", "7D", 84.0).align(ColumnAlign::End),
            ColumnSpec::fixed("rg", "Pos", 72.0).align(ColumnAlign::End),
        ];
        let mut tbl = {
            let w = headless.window_mut(twin).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let mut t = Table::<usize, TickRow>::mount(
                &mut ctx,
                root,
                TableConfig::new("tick-30", cols).row_height(24.0),
            );
            t.sync_rows(
                &mut ctx,
                &keys,
                |i| (i, 0u64, sparks[i].as_slice()),
                &mut (),
            );
            t
        };
        let _ = headless.step_window(twin, 16.0).expect("tick init");
        let mut tick_seq = 0u64;
        suite.measure_us("table_60hz_inplace_tick_30rows_us", 3, 25, 350.0, || {
            tick_seq += 1;
            {
                let w = headless.window_mut(twin).expect("w");
                for idx in 0..3 {
                    let row_k = ((tick_seq as usize) + idx) % 30;
                    if let Some(slot) = tbl.slot_for_key_mut(&row_k) {
                        let _ = slot
                            .px
                            .set_text(w, &format_price(98_000.0 + (tick_seq % 97) as f64 * 0.1, 2));
                        slot.flash.trigger(
                            w,
                            Some(theme.palette.market_up),
                            RowFlashSpec::default(),
                        );
                    }
                }
            }
            let o = headless.step_window(twin, 16.0).expect("tick frame");
            assert!(o.did_paint || o.motion_only_update);
            black_box(o.render_stats.draw_calls);
        });

        let mut spark_scroll = 0.0f32;
        suite.measure_us(
            "sparkline_canvas_batch_30rows_scroll_us",
            3,
            25,
            250.0,
            || {
                spark_scroll = (spark_scroll + 24.0) % 1_800.0;
                {
                    let w = headless.window_mut(twin).expect("w");
                    let mut ctx = UiContext::new(w, Arc::clone(&theme));
                    let _ = tbl.set_scroll_y(ctx.window, spark_scroll);
                    tbl.sync_rows(
                        &mut ctx,
                        &keys,
                        |i| (i, tick_seq, sparks[i].as_slice()),
                        &mut (),
                    );
                }
                let o = headless.step_window(twin, 16.0).expect("spark scroll");
                assert!(o.did_paint || o.motion_only_update);
                black_box(o.render_stats.draw_calls);
            },
        );
        headless.trim_idle_resources(twin).expect("trim tick win");
    }

    {
        struct FrozenRow {
            f0: TextCellHandle,
            f1: NumericCellHandle,
            cells: Vec<NumericCellHandle>,
        }
        impl RowSlot for FrozenRow {
            type Item<'a> = usize;
            type Context<'a> = ();

            fn mount_slot(ctx: &mut UiContext<'_>, host: RowSlotHost) -> Self {
                let p = ctx.theme.palette;
                let f_host = host.frozen_node.expect("frozen host");
                let f0 = TextCell::new(TextRole::ControlLabel, p.text_primary)
                    .layout(LayoutStyle::default().width(px(84.0)).flex_shrink(0.0))
                    .mount(ctx, f_host, "");
                let f1 = NumericCell::new(p.text_primary)
                    .layout(LayoutStyle::default().width(px(72.0)).flex_shrink(0.0))
                    .mount(ctx, f_host, "");
                let cells = (0..10)
                    .map(|_| {
                        NumericCell::new(p.text_secondary)
                            .layout(LayoutStyle::default().width(px(88.0)).flex_shrink(0.0))
                            .mount(ctx, host.row_node, "")
                    })
                    .collect();
                Self { f0, f1, cells }
            }

            fn bind_slot(
                &mut self,
                ctx: &mut UiContext<'_>,
                meta: &RowBindMeta,
                item: Self::Item<'_>,
                _user: &mut Self::Context<'_>,
            ) {
                let _ = self
                    .f0
                    .set_text(ctx.window, &format_smolstr!("2026-{:03}", item % 365));
                let _ = self.f1.set_text(ctx.window, &format_smolstr!("{item}.0"));
                for (si, cell) in self.cells.iter_mut().enumerate() {
                    if si < meta.visible_cols.count {
                        let ci = meta.visible_cols.start + si;
                        let _ = cell.set_text(ctx.window, &format_smolstr!("{}.{}", item % 99, ci));
                    } else {
                        let _ = cell.set_text(ctx.window, "");
                    }
                }
            }

            fn deactivate_slot(&mut self, _window: &mut Window) {}

            fn sync_theme(&mut self, window: &mut Window, theme: &Theme) {
                self.f0
                    .sync_theme(window, theme, theme.palette.text_primary);
                self.f1
                    .sync_theme(window, theme, theme.palette.text_primary);
                for c in &mut self.cells {
                    c.sync_theme(window, theme, theme.palette.text_secondary);
                }
            }
        }

        let fwin = headless
            .create_window(
                "perf-table-frozen-2d",
                LogicalSize::new(px(640.0), px(420.0)),
                ScaleFactor::ONE,
            )
            .expect("frozen 2d win");
        let theme = Theme::dark();
        let keys: Vec<usize> = (0..200).collect();
        const FROZEN_SCROLL_IDS: [&str; 24] = [
            "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13",
            "c14", "c15", "c16", "c17", "c18", "c19", "c20", "c21", "c22", "c23",
        ];
        let mut cols = vec![
            ColumnSpec::fixed("f0", "Date", 84.0),
            ColumnSpec::fixed("f1", "Net", 72.0).align(ColumnAlign::End),
        ];
        for (i, &id) in FROZEN_SCROLL_IDS.iter().enumerate() {
            cols.push(ColumnSpec::fixed(id, format_smolstr!("E{i}"), 88.0));
        }
        let mut tbl = {
            let w = headless.window_mut(fwin).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let mut t = Table::<usize, FrozenRow>::mount(
                &mut ctx,
                root,
                TableConfig::new("frozen-2d-bench", cols)
                    .frozen_leading_cols(2)
                    .row_height(24.0),
            );
            t.sync_rows(&mut ctx, &keys, |i| i, &mut ());
            t
        };
        let _ = headless.step_window(fwin, 16.0).expect("frozen init");
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        suite.measure_us("table_frozen_2d_scroll_frame_us", 3, 25, 300.0, || {
            sx = (sx + 18.0) % 1_200.0;
            sy = (sy + 24.0) % 3_600.0;
            {
                let w = headless.window_mut(fwin).expect("w");
                let mut ctx = UiContext::new(w, Arc::clone(&theme));
                let _ = tbl.set_scroll_x(ctx.window, sx);
                let _ = tbl.set_scroll_y(ctx.window, sy);
                tbl.sync_rows(&mut ctx, &keys, |i| i, &mut ());
            }
            let o = headless.step_window(fwin, 16.0).expect("frozen 2d scroll");
            assert!(o.did_paint || o.motion_only_update);
            black_box(o.render_stats.draw_calls);
        });
        headless.trim_idle_resources(fwin).expect("trim frozen win");
    }

    {
        let pwin = headless
            .create_window(
                "perf-plot-hover",
                LogicalSize::new(px(640.0), px(360.0)),
                ScaleFactor::ONE,
            )
            .expect("plot win");
        let theme = Theme::dark();
        let xs: Vec<f64> = (0..180).map(|i| i as f64).collect();
        let ys: Vec<f64> = (0..180)
            .map(|i| 100.0 + (i as f64 * 0.11).sin() * 20.0 + (i as f64) * 0.04)
            .collect();
        let vp = PlotViewport::new(0.0, 179.0);
        let y_scale = compute_nice_scale(75.0, 130.0, 5, AxisScale::Linear);
        let mut pool = LayerPool::new();

        let (mut frame, mut hud, mut card) = {
            let w = headless.window_mut(pwin).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let frame = PlotFrame::mount(&mut ctx, root, PlotFrameConfig::new("bench-plot"));
            let hud = PlotHudHandle::mount(
                &mut ctx,
                frame.plot_host(),
                frame.left_axis_node(),
                frame.right_axis_node(),
                frame.x_axis_node(),
                2,
            );
            let card = PlotHoverCardHandle::mount(&mut ctx, frame.plot_host(), px(180.0), 3);
            (frame, hud, card)
        };
        let _ = headless.step_window(pwin, 16.0).expect("plot init");
        let rect = frame.plot_rect(headless.window(pwin).expect("w"));
        {
            let mut base = build_series_canvas(
                &mut pool,
                rect,
                vp,
                y_scale.clone(),
                &[SeriesData::line(&xs, &ys, theme.palette.accent)],
            );
            let grid_ys: Vec<f32> = y_scale
                .ticks
                .iter()
                .map(|&v| rect.value_to_y(v, y_scale.min, y_scale.max, AxisScale::Linear))
                .collect();
            push_horizontal_grid(
                &mut base,
                &mut pool,
                rect,
                &grid_ys,
                theme.palette.grid_line,
                true,
            );
            let w = headless.window_mut(pwin).expect("w");
            frame.sync_data(
                w,
                PlotFrameSync {
                    base_canvas: Some(base),
                    ..Default::default()
                },
            );
        }
        let _ = headless.step_window(pwin, 16.0).expect("plot base");

        let b_idx = 60usize;
        let bx = vp.x_to_px(xs[b_idx], rect);
        let by = rect.value_to_y(ys[b_idx], y_scale.min, y_scale.max, AxisScale::Linear);
        let fixed_rows = [
            KeyValueRow::new("Bucket", "60"),
            KeyValueRow::new("Value", "108.45"),
        ];
        {
            let mut hover = CanvasContent::new();
            hover.push_discs(vec![DiscInstance::new(
                LogicalPoint::new(px(bx), px(by)),
                4.5,
                theme.palette.accent,
            )]);
            let w = headless.window_mut(pwin).expect("w");
            frame.set_hover_canvas(w, hover);
            hud.update_bucket_text(
                w,
                PlotBucketReadout {
                    x_label: Some("T+60"),
                    right_label: Some("108.45"),
                    ..Default::default()
                },
            );
            hud.update_pointer_motion(
                w,
                PlotPointerInput {
                    plot_rect: rect,
                    x_px: bx,
                    y_px: Some(by),
                    dots: &[PlotSnapDot {
                        x_px: bx,
                        y_px: by,
                        color: theme.palette.accent,
                    }],
                    x_pill_x_px: Some(bx),
                    left_pill_y_px: None,
                    right_pill_y_px: Some(by),
                },
            );
            card.present(
                w,
                LogicalPoint::new(px(bx + 12.0), px(by)),
                &fixed_rows,
                None,
            );
        }
        let _ = headless.step_window(pwin, 16.0).expect("plot hover prime");

        let mut intra_seq = 0usize;
        suite.measure_us(
            "plot_hover_intrabucket_motion_frame_us",
            3,
            25,
            120.0,
            || {
                intra_seq = intra_seq.wrapping_add(1);
                let dy = ((intra_seq % 20) as f32) * 2.0 - 20.0;
                {
                    let w = headless.window_mut(pwin).expect("w");
                    hud.update_pointer_motion(
                        w,
                        PlotPointerInput {
                            plot_rect: rect,
                            x_px: bx + 0.5,
                            y_px: Some(by + dy),
                            dots: &[PlotSnapDot {
                                x_px: bx,
                                y_px: by,
                                color: theme.palette.accent,
                            }],
                            x_pill_x_px: Some(bx),
                            left_pill_y_px: None,
                            right_pill_y_px: Some(by + dy),
                        },
                    );
                    card.present(
                        w,
                        LogicalPoint::new(px(bx + 12.0), px(by + dy)),
                        &fixed_rows,
                        None,
                    );
                }
                let o = headless.step_window(pwin, 16.0).expect("intrabucket step");
                assert!(o.motion_only_update && !o.did_layout && !o.did_paint);
                black_box(o.render_stats.draw_calls);
            },
        );

        let mut cross_seq = 0usize;
        suite.measure_us(
            "plot_hover_crossbucket_paint_frame_us",
            3,
            25,
            400.0,
            || {
                cross_seq = cross_seq.wrapping_add(1);
                let idx = 20 + (cross_seq % 120);
                let cx = vp.x_to_px(xs[idx], rect);
                let cy = rect.value_to_y(ys[idx], y_scale.min, y_scale.max, AxisScale::Linear);
                let idx_str = format_smolstr!("{idx}");
                let val_str = format_smolstr!("{:.2}", ys[idx]);
                let x_str = format_smolstr!("T+{idx}");
                let rows = [
                    KeyValueRow::new("Bucket", idx_str.as_str()),
                    KeyValueRow::new("Value", val_str.as_str()),
                ];
                {
                    let mut hover = CanvasContent::new();
                    hover.push_discs(vec![DiscInstance::new(
                        LogicalPoint::new(px(cx), px(cy)),
                        4.5,
                        theme.palette.accent,
                    )]);
                    let w = headless.window_mut(pwin).expect("w");
                    frame.set_hover_canvas(w, hover);
                    hud.update_bucket_text(
                        w,
                        PlotBucketReadout {
                            x_label: Some(x_str.as_str()),
                            right_label: Some(val_str.as_str()),
                            ..Default::default()
                        },
                    );
                    hud.update_pointer_motion(
                        w,
                        PlotPointerInput {
                            plot_rect: rect,
                            x_px: cx,
                            y_px: Some(cy),
                            dots: &[PlotSnapDot {
                                x_px: cx,
                                y_px: cy,
                                color: theme.palette.accent,
                            }],
                            x_pill_x_px: Some(cx),
                            left_pill_y_px: None,
                            right_pill_y_px: Some(cy),
                        },
                    );
                    card.present(w, LogicalPoint::new(px(cx + 12.0), px(cy)), &rows, None);
                }
                let o = headless.step_window(pwin, 16.0).expect("crossbucket step");
                assert!(o.did_paint && !o.did_layout);
                black_box(o.render_stats.draw_calls);
            },
        );
        headless.trim_idle_resources(pwin).expect("trim plot win");
    }

    suite.finish();
}
