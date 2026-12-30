use std::{
    any::Any,
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    animation::PropertyKind,
    canvas::{BarInstance, CanvasCapability, CanvasContent, CanvasLayer, PolylineLayer},
    context::{UiContext, WindowBackdropRoot},
    controls::{
        feedback::{Badge, BadgeHandle, BadgeTone},
        icon::IconName,
        scroll_area::ScrollArea,
    },
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    runtime::types::Dispatcher,
    style::{Clip, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow},
    theme::{SurfaceRole, TextRole, ThemeConfig, ThemeSignal},
    tree::{NodeId, ScrollAxes},
};
use widget::{
    contract::{DetachMode, DetachProbe, DetachedItem, Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    identity::{SplitId, WidgetId},
    instrument_tabs::{
        DefaultTabConfig, InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot,
        InstrumentTabs, InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{
        sash_resize::{SashDragSession, SashSnapStop},
        workspace::{SASH_THICKNESS_PX, StageEnv, WorkspaceManager},
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, TabId,
        VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
    tab_strip::{PaneTabItem, PaneTabStrip, PaneTabStripConfig},
    warm_cache::WorkspaceWarmCache,
};

fn make_selection(idx: usize) -> InstrumentSelection {
    let sym = format_smolstr!("SYM{idx}USDT");
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, "usd-m-perp"),
        sym,
    ))
}

struct MergeProbeCounter(AtomicUsize);

struct HeavyStripWidget {
    strip: PaneTabStrip,
    items: Vec<PaneTabItem>,
    config: PaneTabStripConfig,
}

impl HeavyStripWidget {
    fn sync_items(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip
            .sync(&mut ctx.ui, &self.items, &self.config, false);
    }

    fn strip(&self) -> &PaneTabStrip {
        &self.strip
    }

    fn set_active(&mut self, idx: usize, ctx: &mut WidgetContext<'_>) {
        for (i, item) in self.items.iter_mut().enumerate() {
            item.active = i == idx;
        }
        self.sync_items(ctx);
    }

    fn reorder_item(&mut self, from: usize, to: usize, ctx: &mut WidgetContext<'_>) {
        if from < self.items.len() && to < self.items.len() && from != to {
            let item = self.items.remove(from);
            self.items.insert(to, item);
            self.sync_items(ctx);
        }
    }

    fn push_item(&mut self, id: TabId, label: SmolStr, ctx: &mut WidgetContext<'_>) {
        self.items.push(PaneTabItem {
            id,
            label,
            leading_icon: None,
            accented: false,
            show_dot: false,
            active: false,
            closable: true,
            inline_action: None,
        });
        self.sync_items(ctx);
    }

    fn pop_item(&mut self, ctx: &mut WidgetContext<'_>) {
        if self.items.len() > 1 {
            self.items.pop();
            self.sync_items(ctx);
        }
    }
}

impl Widget for HeavyStripWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.strip_widget"),
        "widget.names.watchlist",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut items = Vec::with_capacity(16);
        for i in 0..8 {
            items.push(PaneTabItem {
                id: TabId::new(format_smolstr!("wl-tab-{i}")),
                label: format_smolstr!("List {i}"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: i == 0,
                closable: true,
                inline_action: None,
            });
        }
        let config = PaneTabStripConfig {
            show_add_button: true,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static("Add"),
            allow_reorder: true,
            allow_detach: true,
            allow_single_detach: true,
        };
        let mut strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            std::rc::Rc::clone(&ctx.detach_sink),
            config.clone(),
        );
        strip.sync(&mut ctx.ui, &items, &config, false);
        for _ in 0..80 {
            ctx.ui.mount_box(
                init.body_slot,
                LayoutStyle::default().size(px(8.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        Self {
            strip,
            items,
            config,
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        let events = self.strip.drain_events();
        for ev in events {
            match ev {
                widget::tab_strip::TabStripEvent::Click(id) => {
                    if let Some(pos) = self.items.iter().position(|t| t.id == id) {
                        self.set_active(pos, ctx);
                    }
                }
                widget::tab_strip::TabStripEvent::Reorder {
                    from_index,
                    to_index,
                    ..
                } => {
                    self.reorder_item(from_index, to_index, ctx);
                }
                _ => {}
            }
        }
    }

    fn config(&self) -> Self::Config {}

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip.unmount(ctx.ui.window);
    }
}

struct PerfInstrumentBody;

impl InstrumentTabBehavior for PerfInstrumentBody {
    type TabConfig = DefaultTabConfig;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct PerfInstrumentWidget {
    tabs: InstrumentTabs<DefaultTabConfig, ()>,
    body: PerfInstrumentBody,
    merge_checks: Option<Arc<MergeProbeCounter>>,
}

impl PerfInstrumentWidget {
    const CAPABILITY: InstrumentCapabilitySpec =
        InstrumentCapabilitySpec::new(CapabilityId::Candlesticks);

    fn tabs(&self) -> &InstrumentTabs<DefaultTabConfig, ()> {
        &self.tabs
    }

    fn strip(&self) -> &PaneTabStrip {
        self.tabs.strip()
    }

    fn close_tab(&mut self, id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.close_tab(id, &mut self.body, ctx)
    }

    fn activate_tab(&mut self, id: &TabId, ctx: &mut WidgetContext<'_>) -> bool {
        self.tabs.activate_tab_by_id(id, &mut self.body, ctx)
    }
}

impl Widget for PerfInstrumentWidget {
    type Config = InstrumentTabsConfig<DefaultTabConfig>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.instrument"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(Self::CAPABILITY));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        for _ in 0..80 {
            ctx.ui.mount_box(
                init.body_slot,
                LayoutStyle::default().size(px(8.0), px(4.0)),
                VisualStyle::default(),
            );
        }
        let mut body = PerfInstrumentBody;
        let tabs = InstrumentTabs::mount(
            init.header_slot,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: Self::CAPABILITY,
                allow_duplicate_instruments: true,
            },
            &mut body,
            ctx,
        );
        Self {
            tabs,
            body,
            merge_checks: ctx.host.service::<MergeProbeCounter>(),
        }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn on_theme_or_locale(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.on_theme_or_locale(&mut self.body, ctx);
    }

    fn active_selection(&self) -> Option<InstrumentSelection> {
        self.tabs.active_selection()
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.tabs
            .on_follow_instrument(selection, &mut self.body, ctx)
    }

    fn peek_detach(&self, token: &str) -> Option<DetachProbe> {
        self.tabs.peek_detach(token)
    }

    fn can_accept_merge(&self, probe: &DetachProbe, ctx: &WidgetContext<'_>) -> bool {
        if let Some(c) = &self.merge_checks {
            c.0.fetch_add(1, Ordering::SeqCst);
        }
        self.tabs.can_accept_merge(probe, &self.body, ctx)
    }

    fn detach_item(
        &mut self,
        token: &str,
        mode: DetachMode,
        ctx: &mut WidgetContext<'_>,
    ) -> Option<DetachedItem> {
        self.tabs.detach_item(token, mode, &mut self.body, ctx)
    }

    fn accept_merge(
        &mut self,
        payload: Box<dyn Any>,
        drop_pos: LogicalPoint,
        ctx: &mut WidgetContext<'_>,
    ) -> bool {
        self.tabs
            .accept_merge(payload, drop_pos, &mut self.body, ctx)
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }

    fn dehydrate(&mut self, ctx: &mut WidgetContext<'_>) -> Option<Self::Warm> {
        self.tabs.dehydrate(&mut self.body, ctx)
    }

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.unmount(&mut self.body, ctx);
    }
}

struct RichChartPaneWidget {
    strip: PaneTabStrip,
    chart_node: NodeId,
    canvas_cap: CanvasCapability,
    price_node: NodeId,
    stat_badges: [BadgeHandle; 2],
    candles: Vec<BarInstance>,
    ma_pts: Vec<LogicalPoint>,
}

impl RichChartPaneWidget {
    fn build_chart(&self, ctx: &UiContext<'_>) -> CanvasContent {
        let mut content = CanvasContent::default();
        content.layers.push(CanvasLayer::Bars(self.candles.clone()));
        content
            .layers
            .push(CanvasLayer::Polyline(PolylineLayer::new(
                self.ma_pts.clone(),
                px(1.5),
                ctx.theme.series_color(1),
            )));
        content
    }

    fn tick_live(&mut self, seq: u64, ctx: &mut WidgetContext<'_>) {
        let up = seq.is_multiple_of(2);
        let delta = ((seq % 40) as f32) * 0.6;
        let last_idx = self.candles.len() - 1;
        let x = (last_idx as f32) * 2.4;
        let h = 28.0 + delta;
        self.candles[last_idx] = BarInstance::candle(
            x,
            1.8,
            140.0 - h * 0.4,
            140.0 + h * 0.4,
            140.0 - h * 0.65,
            140.0 + h * 0.65,
            ctx.ui.theme.market_color(up),
        );
        if let Some(last_pt) = self.ma_pts.last_mut() {
            last_pt.y = px(136.0 + (seq as f32 * 0.15).sin() * 22.0);
        }
        let price = 98_400.0 + (seq % 97) as f64 + 0.25;
        let _ = ctx
            .ui
            .window
            .set_text_paint_only(self.price_node, format_smolstr!("{price:.2}"));
        let tone = if up { BadgeTone::Up } else { BadgeTone::Down };
        let pct = if up {
            format_smolstr!("+{:.2}%", 1.10 + (seq % 20) as f32 * 0.05)
        } else {
            format_smolstr!("-{:.2}%", 1.10 + (seq % 20) as f32 * 0.05)
        };
        self.stat_badges[0].set_content(ctx.ui.window, pct, tone, &ctx.ui.theme);
        let content = self.build_chart(&ctx.ui);
        ctx.ui
            .window
            .set_canvas(self.chart_node, content, self.canvas_cap);
    }
}

impl Widget<CanvasCapability> for RichChartPaneWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.rich_chart"),
        "widget.names.candlestick",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(
        init: WidgetInit<Self::Config, Self::Warm, CanvasCapability>,
        ctx: &mut WidgetContext<'_>,
    ) -> Self {
        let items = vec![
            PaneTabItem {
                id: TabId::new_static("rc-btc"),
                label: SmolStr::new_static("BTCUSDT"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: true,
                closable: true,
                inline_action: None,
            },
            PaneTabItem {
                id: TabId::new_static("rc-eth"),
                label: SmolStr::new_static("ETHUSDT"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: false,
                closable: true,
                inline_action: None,
            },
            PaneTabItem {
                id: TabId::new_static("rc-sol"),
                label: SmolStr::new_static("SOLUSDT"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: false,
                closable: true,
                inline_action: None,
            },
        ];
        let cfg = PaneTabStripConfig {
            show_add_button: true,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static("Add"),
            allow_reorder: true,
            allow_detach: false,
            allow_single_detach: false,
        };
        let mut strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            std::rc::Rc::clone(&ctx.detach_sink),
            cfg.clone(),
        );
        strip.sync(&mut ctx.ui, &items, &cfg, false);

        ctx.ui.set_layout_style(
            init.body_slot,
            LayoutStyle::default().column().fill().overflow_hidden(),
        );
        let toolbar = ctx.ui.mount_box(
            init.body_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(28.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .flex_shrink(0.0),
            ctx.ui.theme.surface_visual(SurfaceRole::SectionCard),
        );
        let price_node = ctx.ui.mount_text_styled(
            toolbar,
            "98400.25",
            ctx.ui
                .theme
                .text_style(TextRole::Numeric, ctx.ui.theme.palette.text_primary)
                .tabular(),
            LayoutStyle::default().width(px(86.0)),
        );
        let b0 = Badge::new("+1.25%")
            .tone(BadgeTone::Up)
            .tabular(true)
            .mount(&mut ctx.ui, toolbar);
        let b1 = Badge::new("15m")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx.ui, toolbar);
        for stat in ["O 98210", "H 98890", "L 97920", "V 42.8K"] {
            ctx.ui.mount_text_styled(
                toolbar,
                stat,
                ctx.ui
                    .theme
                    .text_style(TextRole::Meta, ctx.ui.theme.palette.text_secondary)
                    .tabular(),
                LayoutStyle::default(),
            );
        }

        let mut candles = Vec::with_capacity(240);
        let mut ma_pts = Vec::with_capacity(120);
        for i in 0..240usize {
            let x = (i as f32) * 2.4;
            let h = 18.0 + ((i * 13) % 52) as f32;
            candles.push(BarInstance::candle(
                x,
                1.8,
                140.0 - h * 0.4,
                140.0 + h * 0.4,
                140.0 - h * 0.65,
                140.0 + h * 0.65,
                ctx.ui.theme.market_color(i.is_multiple_of(2)),
            ));
            if i.is_multiple_of(2) {
                ma_pts.push(LogicalPoint::new(
                    px(x),
                    px(138.0 + (i as f32 * 0.08).sin() * 28.0),
                ));
            }
        }
        let mut content = CanvasContent::default();
        content.layers.push(CanvasLayer::Bars(candles.clone()));
        content
            .layers
            .push(CanvasLayer::Polyline(PolylineLayer::new(
                ma_pts.clone(),
                px(1.5),
                ctx.ui.theme.series_color(1),
            )));
        let chart_node = ctx.ui.mount_canvas(
            init.body_slot,
            content,
            LayoutStyle::default()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(80.0)),
            init.cap,
        );

        Self {
            strip,
            chart_node,
            canvas_cap: init.cap,
            price_node,
            stat_badges: [b0, b1],
            candles,
            ma_pts,
        }
    }

    fn config(&self) -> Self::Config {}

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip.unmount(ctx.ui.window);
    }
}

struct BookRowNodes {
    price: NodeId,
    qty: NodeId,
    total: NodeId,
    bar: NodeId,
}

struct RichBookPaneWidget {
    strip: PaneTabStrip,
    rows: Vec<BookRowNodes>,
}

impl RichBookPaneWidget {
    fn tick_live(&mut self, seq: u64, ctx: &mut WidgetContext<'_>) {
        for offset in 0..8usize {
            let idx = ((seq as usize) + offset * 3) % self.rows.len();
            let row = &self.rows[idx];
            let base = 98_400.0 + (idx as f64) * 0.5 + ((seq % 9) as f64) * 0.1;
            let qty = 0.250 + (((seq as usize + idx * 7) % 80) as f64) * 0.031;
            let tot = qty * (idx as f64 + 1.0);
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.price, format_smolstr!("{base:.2}"));
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.qty, format_smolstr!("{qty:.3}"));
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.total, format_smolstr!("{tot:.2}"));
            let fill = 0.15 + (((seq as usize + idx * 11) % 85) as f32) / 100.0;
            ctx.ui
                .window
                .set_motion_scalar(row.bar, PropertyKind::ScaleX, fill);
        }
    }
}

impl Widget for RichBookPaneWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.rich_book"),
        "widget.names.order_book",
        WidgetCategory::Market,
        IconName::Activity,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let items = vec![
            PaneTabItem {
                id: TabId::new_static("rb-book"),
                label: SmolStr::new_static("Order Book"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: true,
                closable: true,
                inline_action: None,
            },
            PaneTabItem {
                id: TabId::new_static("rb-trades"),
                label: SmolStr::new_static("Trades"),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: false,
                closable: true,
                inline_action: None,
            },
        ];
        let cfg = PaneTabStripConfig {
            show_add_button: false,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static("Add"),
            allow_reorder: true,
            allow_detach: false,
            allow_single_detach: false,
        };
        let mut strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            std::rc::Rc::clone(&ctx.detach_sink),
            cfg.clone(),
        );
        strip.sync(&mut ctx.ui, &items, &cfg, false);

        ctx.ui.set_layout_style(
            init.body_slot,
            LayoutStyle::default().column().fill().overflow_hidden(),
        );
        let hdr = ctx.ui.mount_box(
            init.body_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(22.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
            VisualStyle::default(),
        );
        for title in ["Price", "Size", "Total"] {
            ctx.ui.mount_text_styled(
                hdr,
                title,
                ctx.ui
                    .theme
                    .text_style(TextRole::Meta, ctx.ui.theme.palette.text_muted),
                LayoutStyle::default(),
            );
        }

        let scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0)),
            )
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx.ui, init.body_slot);
        let vp = scroll.viewport();
        let mut rows = Vec::with_capacity(28);
        let mut right_ts = ctx
            .ui
            .theme
            .text_style(TextRole::NumericCompact, ctx.ui.theme.palette.text_primary)
            .tabular();
        right_ts.align = TextAlign::End;
        for i in 0..28usize {
            let is_bid = i >= 14;
            let row = ctx.ui.mount_box(
                vp,
                LayoutStyle::default()
                    .row()
                    .relative()
                    .width_percent(1.0)
                    .height(px(19.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .flex_shrink(0.0)
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            );
            let bar_col = if is_bid {
                ctx.ui.theme.palette.market_up_soft
            } else {
                ctx.ui.theme.palette.market_down_soft
            };
            let bar = ctx.ui.mount_box(
                row,
                LayoutStyle::default()
                    .absolute()
                    .inset_all(px(0.0))
                    .width_percent(1.0)
                    .height_percent(1.0),
                VisualStyle::default().with_background(bar_col),
            );
            ctx.ui
                .window
                .set_motion_scalar(bar, PropertyKind::ScaleX, 0.35);
            let price_col = ctx.ui.theme.market_color(is_bid);
            let price = ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{:.2}", 98_400.0 + (i as f64) * 0.5),
                ctx.ui
                    .theme
                    .text_style(TextRole::NumericCompact, price_col)
                    .tabular(),
                LayoutStyle::default().width(px(80.0)),
            );
            let qty = ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{:.3}", 0.5 + (i as f64) * 0.12),
                right_ts.clone(),
                LayoutStyle::default().width(px(64.0)),
            );
            let total = ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{:.2}", 12.0 + (i as f64) * 1.4),
                right_ts.clone(),
                LayoutStyle::default().width(px(72.0)),
            );
            rows.push(BookRowNodes {
                price,
                qty,
                total,
                bar,
            });
        }

        Self { strip, rows }
    }

    fn config(&self) -> Self::Config {}

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip.unmount(ctx.ui.window);
    }
}

struct WatchlistRowNodes {
    price: NodeId,
    change: NodeId,
    vol: NodeId,
}

struct RichWatchlistPaneWidget {
    strip: PaneTabStrip,
    rows: Vec<WatchlistRowNodes>,
}

impl RichWatchlistPaneWidget {
    fn tick_live(&mut self, seq: u64, ctx: &mut WidgetContext<'_>) {
        for offset in 0..10usize {
            let idx = ((seq as usize) + offset * 3) % self.rows.len();
            let row = &self.rows[idx];
            let up = (seq as usize + idx).is_multiple_of(2);
            let px_val = 120.0 + (idx as f64) * 15.5 + ((seq % 17) as f64) * 0.11;
            let pct_val = 0.25 + ((seq + idx as u64) % 45) as f64 * 0.12;
            let vol_val = 14.0 + ((seq + idx as u64 * 5) % 85) as f64 * 0.9;
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.price, format_smolstr!("{px_val:.2}"));
            let sign = if up { "+" } else { "-" };
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.change, format_smolstr!("{sign}{pct_val:.2}%"));
            ctx.ui
                .window
                .set_text_color(row.change, ctx.ui.theme.market_color(up));
            let _ = ctx
                .ui
                .window
                .set_text_paint_only(row.vol, format_smolstr!("{vol_val:.1}M"));
        }
    }
}

impl Widget for RichWatchlistPaneWidget {
    type Config = ();
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("perf.rich_list"),
        "widget.names.watchlist",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let items: Vec<PaneTabItem> = ["Core", "Perps", "DeFi", "Macro"]
            .into_iter()
            .enumerate()
            .map(|(i, lbl)| PaneTabItem {
                id: TabId::new(format_smolstr!("rl-tab-{i}")),
                label: SmolStr::new_static(lbl),
                leading_icon: None,
                accented: false,
                show_dot: false,
                active: i == 0,
                closable: true,
                inline_action: None,
            })
            .collect();
        let cfg = PaneTabStripConfig {
            show_add_button: true,
            add_button_disabled: false,
            add_button_tooltip: SmolStr::new_static("Add"),
            allow_reorder: true,
            allow_detach: false,
            allow_single_detach: false,
        };
        let mut strip = PaneTabStrip::mount(
            &mut ctx.ui,
            init.header_slot,
            ctx.pane_id.clone(),
            std::rc::Rc::clone(&ctx.detach_sink),
            cfg.clone(),
        );
        strip.sync(&mut ctx.ui, &items, &cfg, false);

        ctx.ui.set_layout_style(
            init.body_slot,
            LayoutStyle::default().column().fill().overflow_hidden(),
        );
        let scroll = ScrollArea::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0)
                    .min_height(px(0.0)),
            )
            .axes(ScrollAxes::Vertical)
            .mount(&mut ctx.ui, init.body_slot);
        let vp = scroll.viewport();
        let symbols = [
            "BTCUSDT", "ETHUSDT", "SOLUSDT", "BNBUSDT", "XRPUSDT", "ADAUSDT", "DOGEUSDT",
            "AVAXUSDT",
        ];
        let mut sym_ts = ctx
            .ui
            .theme
            .text_style(TextRole::ControlLabel, ctx.ui.theme.palette.text_primary);
        sym_ts.overflow = TextOverflow::Ellipsis;
        let mut num_ts = ctx
            .ui
            .theme
            .text_style(TextRole::NumericCompact, ctx.ui.theme.palette.text_primary)
            .tabular();
        num_ts.align = TextAlign::End;

        let mut rows = Vec::with_capacity(32);
        for i in 0..32usize {
            let row = ctx.ui.mount_box(
                vp,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(22.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .align_center()
                    .justify_between()
                    .gap(px(6.0), px(0.0))
                    .flex_shrink(0.0)
                    .clip(Clip::Bounds),
                VisualStyle::default().with_radius(ctx.ui.theme.radius.base),
            );
            ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{}-{i:02}", symbols[i % symbols.len()]),
                sym_ts.clone(),
                LayoutStyle::default().flex_grow(1.0).min_width(px(40.0)),
            );
            let price = ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{:.2}", 120.0 + (i as f64) * 15.5),
                num_ts.clone(),
                LayoutStyle::default().width(px(72.0)),
            );
            let mut chg_ts = ctx
                .ui
                .theme
                .text_style(
                    TextRole::NumericCompact,
                    ctx.ui.theme.market_color(i.is_multiple_of(2)),
                )
                .tabular();
            chg_ts.align = TextAlign::End;
            let change = ctx.ui.mount_text_styled(
                row,
                if i.is_multiple_of(2) {
                    "+1.42%"
                } else {
                    "-0.88%"
                },
                chg_ts,
                LayoutStyle::default().width(px(60.0)),
            );
            let vol = ctx.ui.mount_text_styled(
                row,
                format_smolstr!("{:.1}M", 18.5 + (i as f64) * 2.1),
                num_ts.clone(),
                LayoutStyle::default().width(px(56.0)),
            );
            rows.push(WatchlistRowNodes { price, change, vol });
        }

        Self { strip, rows }
    }

    fn config(&self) -> Self::Config {}

    fn unmount(&mut self, ctx: &mut WidgetContext<'_>) {
        self.strip.unmount(ctx.ui.window);
    }
}

fn rich_pane_spec(id: &'static str, widget_id: &'static str) -> PaneSpec {
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static(widget_id),
            config: None,
        },
        follow_group: None,
    }
}

fn instrument_pane_spec(id: &'static str, selections: &[usize], active_tab: usize) -> PaneSpec {
    let tabs = selections
        .iter()
        .map(|&i| InstrumentTabEntry {
            id: TabId::new(format_smolstr!("inst-{id}-{i}")),
            selection: Some(make_selection(i)),
            pinned: true,
            config: DefaultTabConfig,
        })
        .collect();
    let cfg = InstrumentTabsConfig { tabs, active_tab };
    PaneSpec {
        id: PaneId::new_static(id),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new_static("perf.instrument"),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode")),
        },
        follow_group: None,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Widget Engine Perf Gate",
            LogicalSize::new(px(1440.0), px(820.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let store = i18n_locales::catalog::embedded();
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme,
        Translate::new(Arc::clone(&store), Locale::En),
    );
    let merge_checks = Arc::new(MergeProbeCounter(AtomicUsize::new(0)));
    host.services.insert(Arc::clone(&merge_checks));

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<HeavyStripWidget>()
        .expect("reg strip");
    registry
        .register_widget::<PerfInstrumentWidget>()
        .expect("reg inst");

    let canvas = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        WindowBackdropRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let p_strip = PaneId::new_static("p-strip");
    let p_inst_a = PaneId::new_static("p-inst-a");
    let p_inst_b = PaneId::new_static("p-inst-b");
    let ws_id = WorkspaceId::new_static("ws-perf");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Perf"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Vertical,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: p_strip.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("perf.strip_widget"),
                            config: None,
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Horizontal,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: instrument_pane_spec("p-inst-a", &[0, 1, 2], 0),
                    }),
                    tail: Box::new(WorkspaceLayout::Pane {
                        pane: instrument_pane_spec("p-inst-b", &[10, 11], 0),
                    }),
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut manager = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        WorkspaceManager::mount(
            window,
            reactive,
            canvas,
            doc,
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        )
    };

    let tick_and_step = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, dt: f64| {
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager.tick_pending(window, reactive, &registry, &host);
        }
        headless.step_window(win, dt).expect("step")
    };

    let pump_idle = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager| {
        for _ in 0..45 {
            let out = tick_and_step(headless, manager, 16.6);
            if out.idle && !manager.is_animating(headless.window(win).expect("win")) {
                break;
            }
        }
    };

    pump_idle(&mut headless, &mut manager);

    let backend_name = headless
        .window(win)
        .expect("win")
        .last_render_stats()
        .backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<HeavyStripWidget>().expect("w");
                for i in 8..16 {
                    w.push_item(
                        TabId::new(format_smolstr!("wl-tab-{i}")),
                        format_smolstr!("List {i}"),
                        ctx,
                    );
                }
            });
    }
    pump_idle(&mut headless, &mut manager);

    suite.measure_batched_us("tab_strip_noop_sync_16_tabs_us", 10, 101, 2.5, || {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                any.downcast_mut::<HeavyStripWidget>()
                    .expect("w")
                    .sync_items(ctx);
            });
        black_box(window.live_node_count());
    });

    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<HeavyStripWidget>().expect("w");
                for _ in 0..8 {
                    w.pop_item(ctx);
                }
            });
    }
    pump_idle(&mut headless, &mut manager);

    let mut sw_i = 0usize;
    suite.measure_us("tab_strip_active_switch_frame_us", 5, 31, 450.0, || {
        sw_i = (sw_i + 1) % 8;
        {
            let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
            manager
                .stage_mut()
                .with_pane_widget(&p_strip, window, reactive, &host, |any, ctx| {
                    any.downcast_mut::<HeavyStripWidget>()
                        .expect("w")
                        .set_active(sw_i, ctx);
                });
        }
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        assert!(out.did_paint);
        black_box(out.did_paint);
    });
    pump_idle(&mut headless, &mut manager);

    let (pill0_pt, reorder_targets) = {
        let strip = manager
            .stage()
            .pane_widget_ref::<HeavyStripWidget>(&p_strip)
            .expect("w")
            .strip();
        let w = headless.window(win).expect("win");
        let r0 = w
            .node_geometry(strip.tab_node_at(0).expect("p0"))
            .expect("r0")
            .world_rect;
        let targets: Vec<LogicalPoint> = (1..7)
            .map(|i| {
                let r = w
                    .node_geometry(strip.tab_node_at(i).expect("pi"))
                    .expect("ri")
                    .world_rect;
                LogicalPoint::new(
                    px(r.origin.x.value() + r.size.width.value() - 2.0),
                    r0.center().y,
                )
            })
            .collect();
        (
            LogicalPoint::new(px(r0.origin.x.value() + 14.0), r0.center().y),
            targets,
        )
    };
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: pill0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let start_reorder_pt = reorder_targets[0];
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: start_reorder_pt,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let _ = tick_and_step(&mut headless, &mut manager, 16.6);
    let mut rh_step = 0usize;
    suite.measure_us("tab_strip_reorder_hover_frame_us", 5, 31, 250.0, || {
        rh_step += 1;
        let pos = reorder_targets[rh_step % reorder_targets.len()];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.motion_only_update);
    });
    headless.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Escape,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: pill0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);

    let (tab_a0_pt, rect_a, rect_b) = {
        let w = headless.window(win).expect("win");
        let strip = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
            .expect("a")
            .strip();
        let t0 = w
            .node_geometry(strip.tab_node_at(0).expect("t0"))
            .expect("t0")
            .world_rect;
        let ra = w
            .node_geometry(manager.stage().pane_container(&p_inst_a).expect("a"))
            .expect("ra")
            .world_rect;
        let rb = w
            .node_geometry(manager.stage().pane_container(&p_inst_b).expect("b"))
            .expect("rb")
            .world_rect;
        (
            LogicalPoint::new(px(t0.origin.x.value() + 18.0), t0.center().y),
            ra,
            rb,
        )
    };
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: tab_a0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(tab_a0_pt.x.value()), px(tab_a0_pt.y.value() + 55.0)),
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);
    let sweep_points = [
        LogicalPoint::new(px(rect_a.origin.x.value() + 24.0), rect_a.center().y),
        LogicalPoint::new(
            px(rect_a.origin.x.value() + rect_a.size.width.value() - 24.0),
            rect_a.center().y,
        ),
        LogicalPoint::new(rect_a.center().x, px(rect_a.origin.y.value() + 44.0)),
        LogicalPoint::new(
            rect_a.center().x,
            px(rect_a.origin.y.value() + rect_a.size.height.value() - 24.0),
        ),
        rect_b.center(),
        LogicalPoint::new(
            px(rect_b.origin.x.value() + 60.0),
            px(rect_b.origin.y.value() + 14.0),
        ),
    ];
    let mut sweep_idx = 0usize;
    suite.measure_us("detach_drag_sweep_frame_us", 5, 31, 350.0, || {
        sweep_idx = (sweep_idx + 1) % sweep_points.len();
        let pt = sweep_points[sweep_idx];
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: pt,
                modifiers: Modifiers::empty(),
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        black_box(out.motion_only_update);
    });
    {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        let _ = manager
            .stage_mut()
            .cancel_pane_drag(window, reactive, &host);
    }
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: tab_a0_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    pump_idle(&mut headless, &mut manager);

    {
        let b_ids = manager
            .stage()
            .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_b)
            .expect("b")
            .tabs()
            .tab_ids();
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .with_pane_widget(&p_inst_b, window, reactive, &host, |any, ctx| {
                let w = any.downcast_mut::<PerfInstrumentWidget>().expect("b");
                for id in &b_ids {
                    let _ = w.activate_tab(id, ctx);
                }
            });
        let mut temp_warm = WorkspaceWarmCache::default();
        let single_cfg = InstrumentTabsConfig::<DefaultTabConfig>::single(make_selection(50));
        assert!(manager.stage_mut().set_pane_content(
            &p_inst_a,
            PaneContentSpec::Widget {
                widget_id: SmolStr::new_static("perf.instrument"),
                config: Some(VersionedWidgetConfig::encode(&single_cfg).expect("enc")),
            },
            &mut StageEnv::new(window, reactive, &registry, &host),
            &mut temp_warm,
        ));
    }
    pump_idle(&mut headless, &mut manager);

    let pane_b_center = headless
        .window(win)
        .expect("win")
        .node_geometry(manager.stage().pane_container(&p_inst_b).expect("b"))
        .expect("rb")
        .world_rect
        .center();
    let merge_rounds = if cfg!(debug_assertions) { 3 } else { 11 };
    suite.measure_probe_us("cross_pane_merge_commit_frame_us", 1200.0, || {
        let mut samples: Vec<Duration> = Vec::with_capacity(merge_rounds);
        for round in 0..merge_rounds {
            let sole_id = manager
                .stage()
                .pane_widget_ref::<PerfInstrumentWidget>(&p_inst_a)
                .expect("a")
                .tabs()
                .tab_ids()[0]
                .clone();
            let t0 = Instant::now();
            let ok = {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.detach_and_merge(
                    &p_inst_a,
                    sole_id.as_str(),
                    &p_inst_b,
                    pane_b_center,
                    &mut StageEnv::new(window, reactive, &registry, &host),
                )
            };
            assert!(ok);
            let _ = tick_and_step(&mut headless, &mut manager, 16.6);
            let elapsed = t0.elapsed();
            if round >= 1 {
                samples.push(elapsed);
            }
            pump_idle(&mut headless, &mut manager);
            {
                let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
                manager.stage_mut().with_pane_widget(
                    &p_inst_b,
                    window,
                    reactive,
                    &host,
                    |any, ctx| {
                        let w = any.downcast_mut::<PerfInstrumentWidget>().expect("b");
                        let _ = w.close_tab(&sole_id, ctx);
                    },
                );
                let mut temp_warm = WorkspaceWarmCache::default();
                let single_cfg =
                    InstrumentTabsConfig::<DefaultTabConfig>::single(make_selection(50));
                let _ = manager.stage_mut().set_pane_content(
                    &p_inst_a,
                    PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("perf.instrument"),
                        config: Some(VersionedWidgetConfig::encode(&single_cfg).expect("enc")),
                    },
                    &mut StageEnv::new(window, reactive, &registry, &host),
                    &mut temp_warm,
                );
            }
            pump_idle(&mut headless, &mut manager);
        }
        samples.sort();
        samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
    });

    let mut snap_session = SashDragSession::new(
        SplitId::next(),
        SplitOrientation::Horizontal,
        SplitRatio::HALF,
        LogicalPoint::new(px(720.0), px(400.0)),
        LogicalSize::new(px(1440.0), px(820.0)),
        (200.0, 200.0),
        true,
    );
    let snap_sweep_x: [f32; 8] = [360.0, 480.0, 720.0, 740.0, 755.0, 960.0, 1080.0, 732.0];
    suite.measure_batched_us("sash_snap_solve_1000_iters_us", 10, 101, 15.0, || {
        let mut acc = 0u32;
        for iter in 0..1000usize {
            let x = snap_sweep_x[iter & 7];
            let outcome = snap_session.solve(LogicalPoint::new(px(x), px(400.0)), true);
            acc = acc.wrapping_add(u32::from(outcome.ratio.bps()));
        }
        black_box(acc);
    });

    pump_idle(&mut headless, &mut manager);
    let h_split = manager.stage().tree().split_ids()[1];
    let h_sash = manager.stage().sash_node(h_split).expect("h sash");
    let (h_sash_center, h_extent) = {
        let w = headless.window(win).expect("win");
        let sr = w.node_geometry(h_sash).expect("sash geom").world_rect;
        let container = w.parent(h_sash).expect("container");
        let cr = w
            .node_geometry(container)
            .expect("container geom")
            .world_rect;
        (sr.center(), cr.size.width.value() - SASH_THICKNESS_PX)
    };
    let h_orig = manager.stage().tree().ratio(h_split).expect("ratio");
    let sweep_positions: Vec<LogicalPoint> = SashSnapStop::ALL
        .iter()
        .map(|stop| {
            let dx = (stop.ratio().get() - h_orig.get()) * h_extent;
            LogicalPoint::new(px(h_sash_center.x.value() + dx), h_sash_center.y)
        })
        .collect();
    headless.inject_input(
        win,
        InputKind::PointerDown {
            position: h_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);
    let mut stop_idx = 0usize;
    suite.measure_us("sash_drag_resize_sweep_frame_us", 5, 31, 750.0, || {
        stop_idx = (stop_idx + 1) % sweep_positions.len();
        headless.inject_input(
            win,
            InputKind::PointerMove {
                position: sweep_positions[stop_idx],
                modifiers: Modifiers::SHIFT,
            },
        );
        let out = tick_and_step(&mut headless, &mut manager, 16.6);
        assert!(out.did_paint);
        black_box(out.did_paint);
    });
    headless.inject_input(
        win,
        InputKind::PointerUp {
            position: h_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::SHIFT,
        },
    );
    pump_idle(&mut headless, &mut manager);

    let mut rich_headless = HeadlessApp::new(HeadlessBackend::Auto);
    let rich_win = rich_headless
        .create_window(
            "Widget Engine Rich Multi-Pane Perf Gate",
            LogicalSize::new(px(1600.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .expect("rich win");
    let rich_theme = ThemeSignal::new(rich_headless.reactive_mut(), ThemeConfig::default());
    let rich_host = WidgetHost::new(
        rich_headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        rich_theme,
        Translate::new(store, Locale::En),
    );
    let mut rich_registry = WidgetRegistry::new();
    rich_registry
        .register_canvas_widget::<RichChartPaneWidget>(rich_headless.canvas_capability())
        .expect("reg rich chart");
    rich_registry
        .register_widget::<RichBookPaneWidget>()
        .expect("reg rich book");
    rich_registry
        .register_widget::<RichWatchlistPaneWidget>()
        .expect("reg rich list");

    let rich_canvas = {
        let th = rich_host.current_theme(rich_headless.reactive());
        let mut ui = UiContext::new(rich_headless.window_mut(rich_win).expect("rich win"), th);
        WindowBackdropRoot::mount(&mut ui, LayoutStyle::default().column())
    };

    let rp_chart_1 = PaneId::new_static("rp-chart-1");
    let rp_book_1 = PaneId::new_static("rp-book-1");
    let rp_list_1 = PaneId::new_static("rp-list-1");
    let rp_chart_2 = PaneId::new_static("rp-chart-2");
    let rp_book_2 = PaneId::new_static("rp-book-2");
    let rp_list_2 = PaneId::new_static("rp-list-2");

    let rich_ws_id = WorkspaceId::new_static("ws-rich-6pane");
    let rich_doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(rich_ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: rich_ws_id,
            name: SmolStr::new_static("Rich 6-Pane"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: rich_pane_spec("rp-chart-1", "perf.rich_chart"),
                    }),
                    tail: Box::new(WorkspaceLayout::Split {
                        orientation: SplitOrientation::Vertical,
                        ratio: SplitRatio::HALF,
                        head: Box::new(WorkspaceLayout::Pane {
                            pane: rich_pane_spec("rp-book-1", "perf.rich_book"),
                        }),
                        tail: Box::new(WorkspaceLayout::Pane {
                            pane: rich_pane_spec("rp-list-1", "perf.rich_list"),
                        }),
                    }),
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::HALF,
                    head: Box::new(WorkspaceLayout::Pane {
                        pane: rich_pane_spec("rp-chart-2", "perf.rich_chart"),
                    }),
                    tail: Box::new(WorkspaceLayout::Split {
                        orientation: SplitOrientation::Vertical,
                        ratio: SplitRatio::HALF,
                        head: Box::new(WorkspaceLayout::Pane {
                            pane: rich_pane_spec("rp-book-2", "perf.rich_book"),
                        }),
                        tail: Box::new(WorkspaceLayout::Pane {
                            pane: rich_pane_spec("rp-list-2", "perf.rich_list"),
                        }),
                    }),
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut rich_manager = {
        let (window, reactive) = rich_headless
            .window_and_reactive_mut(rich_win)
            .expect("rich win");
        WorkspaceManager::mount(
            window,
            reactive,
            rich_canvas,
            rich_doc,
            &rich_registry,
            &rich_host,
            FollowMissingTabPolicy::PreviewSlot,
        )
    };

    let rich_step = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager, dt: f64| {
        {
            let (window, reactive) = headless
                .window_and_reactive_mut(rich_win)
                .expect("rich win");
            manager.tick_pending(window, reactive, &rich_registry, &rich_host);
        }
        headless.step_window(rich_win, dt).expect("rich step")
    };
    let rich_pump_idle = |headless: &mut HeadlessApp, manager: &mut WorkspaceManager| {
        for _ in 0..45 {
            let out = rich_step(headless, manager, 16.6);
            if out.idle && !manager.is_animating(headless.window(rich_win).expect("rich win")) {
                break;
            }
        }
    };
    rich_pump_idle(&mut rich_headless, &mut rich_manager);

    let mut live_tick_seq = 0u64;
    suite.measure_us("multi_pane_6_live_tick_frame_us", 3, 21, 1_200.0, || {
        live_tick_seq += 1;
        {
            let (window, reactive) = rich_headless
                .window_and_reactive_mut(rich_win)
                .expect("rich win");
            let stage = rich_manager.stage_mut();
            stage.with_pane_widget(&rp_chart_1, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichChartPaneWidget>()
                    .expect("chart1")
                    .tick_live(live_tick_seq, ctx);
            });
            stage.with_pane_widget(&rp_book_1, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichBookPaneWidget>()
                    .expect("book1")
                    .tick_live(live_tick_seq, ctx);
            });
            stage.with_pane_widget(&rp_list_1, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichWatchlistPaneWidget>()
                    .expect("list1")
                    .tick_live(live_tick_seq, ctx);
            });
            stage.with_pane_widget(&rp_chart_2, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichChartPaneWidget>()
                    .expect("chart2")
                    .tick_live(live_tick_seq + 3, ctx);
            });
            stage.with_pane_widget(&rp_book_2, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichBookPaneWidget>()
                    .expect("book2")
                    .tick_live(live_tick_seq + 3, ctx);
            });
            stage.with_pane_widget(&rp_list_2, window, reactive, &rich_host, |any, ctx| {
                any.downcast_mut::<RichWatchlistPaneWidget>()
                    .expect("list2")
                    .tick_live(live_tick_seq + 3, ctx);
            });
        }
        let out = rich_step(&mut rich_headless, &mut rich_manager, 16.6);
        assert!(
            out.did_paint,
            "multi_pane_6_live_tick_frame_us must paint live updates"
        );
        black_box(out.render_stats.draw_calls);
    });
    rich_pump_idle(&mut rich_headless, &mut rich_manager);

    let root_split = rich_manager.stage().tree().split_ids()[0];
    let root_sash = rich_manager
        .stage()
        .sash_node(root_split)
        .expect("root sash");
    let (root_sash_center, root_extent) = {
        let w = rich_headless.window(rich_win).expect("rich win");
        let sr = w
            .node_geometry(root_sash)
            .expect("root sash geom")
            .world_rect;
        let container = w.parent(root_sash).expect("root container");
        let cr = w
            .node_geometry(container)
            .expect("root container geom")
            .world_rect;
        (sr.center(), cr.size.width.value() - SASH_THICKNESS_PX)
    };
    let root_orig = rich_manager
        .stage()
        .tree()
        .ratio(root_split)
        .expect("ratio");
    let rich_sweep_ratios: [f32; 8] = [0.30, 0.40, 0.52, 0.64, 0.70, 0.58, 0.46, 0.36];
    let rich_sweep_positions: Vec<LogicalPoint> = rich_sweep_ratios
        .iter()
        .map(|&target| {
            let dx = (target - root_orig.get()) * root_extent;
            LogicalPoint::new(px(root_sash_center.x.value() + dx), root_sash_center.y)
        })
        .collect();
    rich_headless.inject_input(
        rich_win,
        InputKind::PointerDown {
            position: root_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    rich_pump_idle(&mut rich_headless, &mut rich_manager);
    let mut rich_sash_idx = 0usize;
    suite.measure_us("sash_drag_rich_panes_frame_us", 3, 21, 3_000.0, || {
        rich_sash_idx = (rich_sash_idx + 1) % rich_sweep_positions.len();
        rich_headless.inject_input(
            rich_win,
            InputKind::PointerMove {
                position: rich_sweep_positions[rich_sash_idx],
                modifiers: Modifiers::empty(),
            },
        );
        let out = rich_step(&mut rich_headless, &mut rich_manager, 16.6);
        assert!(
            out.did_paint,
            "sash_drag_rich_panes_frame_us must paint resized rich panes"
        );
        assert!(
            out.did_layout,
            "sash_drag_rich_panes_frame_us must relayout resized rich panes"
        );
        black_box(out.render_stats.draw_calls);
    });
    rich_headless.inject_input(
        rich_win,
        InputKind::PointerUp {
            position: root_sash_center,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    rich_pump_idle(&mut rich_headless, &mut rich_manager);

    suite.finish();
}
