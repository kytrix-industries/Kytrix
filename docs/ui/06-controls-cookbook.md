# Kytrix Standard Controls Cookbook

Because the workspace enforces zero source comments (`cargo xtask audit`), this cookbook serves as the authoritative developer reference for choosing and composing standard `ui::controls::*` primitives across `crates/widget`, `crates/widgets/*`, and `crates/kytrix`.

All imports use flat 3- or 4-segment paths (`pub_use = "forbid"` in `Cargo.toml`):
- Context & formatting: `ui::context::{UiContext, WindowBackdropRoot}`, `ui::format::*`
- Atomic controls: `ui::controls::{text, icon, surface, button, input, toggle, slider, select, menu, overlay, tooltip, tabs, feedback, forms, pane, card, list_item, chip, color_swatch, key_value, floating_notice, row_fill, row_flash, range_bar, sparkline, stacked_bar_glyph, scroll_area, virtual_list, treemap, gauge}`
- Tables (4-segment): `ui::controls::table::{spec, header, grid, text_cells, action_cells, simple}`
- Plots (4-segment): `ui::controls::plot::{scale, viewport, series, frame, subplot, hud, end_pills, ruler, hud_bar, legend, hover_card}`

---

## 1. Control Selection Matrix

| Need | Use | Never Re-implement With |
| --- | --- | --- |
| High-frequency updating text (quotes, cells, timestamps, KPIs) | `ui::controls::text::RetainedText` | Custom `FixedBoxText`, raw `set_text` layout thrash |
| Interactive list row (settings nav, picker row, popover option) | `ui::controls::list_item::ListItem` | Raw `mount_box` + `attach_row_motion` + `wire_click_handler` |
| Selectable / clickable card container | `ui::controls::card::ActionCard` | Raw `SectionCard` + manual hover/click state styles |
| KPI metric tile (label + numeric value + optional subtitle) | `ui::controls::card::StatCard` | Ad-hoc `SectionCard` + manual `TextRole` rows |
| Filter tag / status chip (optional dot, icon, removable `×`) | `ui::controls::chip::Chip` | Custom `Button` / `Badge` wrappers |
| Color picker square or dot swatch | `ui::controls::color_swatch::ColorSwatch` | Raw colored `mount_box` with hand-wired borders |
| Structured label/value breakdown (hover cards, inspectors) | `ui::controls::key_value::KeyValueList` | Manual flex rows per hover frame |
| Floating in-pane pill ("N new items", "Back to latest") | `ui::controls::floating_notice::FloatingNotice` | Custom `LocalLayer::Hud` boxes |
| Virtualized row background bar / flash highlight | `ui::controls::row_fill::RowFill` + `row_flash::RowFlashHandle` | Legacy `DepthRow` or `trigger_tick_flash` |
| Inline mini trend / progress-marker / split mode icon | `Sparkline`, `RangeBar`, `StackedBarGlyph` (+ `widget::market_glyph`) | Bespoke widget `CanvasContent` caches |
| Scrollable non-virtualized container | `ui::controls::scroll_area::ScrollArea` | Raw `.enable_scroll(..., Vertical \| Both)` or `OverlayScrollbar` |
| Virtualized uniform/variable list, feed, orderbook, or trade tape | `ui::controls::virtual_list::VirtualList<K, R>` | Hand-rolled `PARK_OFFSCREEN_Y` / slot pools |
| Tabular data (simple static columns, zero boilerplate) | `ui::controls::table::simple::SimpleTable<K>` | Legacy `DataGrid` or manual header + list rows |
| High-frequency / responsive / 2D frozen-column / custom-cell table | `ui::controls::table::grid::Table<K, R, S = ()>` + `text_cells`/`action_cells` | Duplicated table engines or `text_sync.rs` |
| 2D financial/analytics chart (line, area, bar, step, scatter, ref bands) | `ui::controls::plot::*` (`PlotFrame` + `series` + `hud` + `hover_card`) | Raw `mount_canvas` / `set_canvas` in widgets |
| Hierarchical proportional heatmap | `ui::controls::treemap::{TreemapView, TreemapPool}` | Custom squarified layout or hardcoded market colors |
| Semi-circular score/meter gauge | `ui::controls::gauge::ArcGauge` | Custom `CanvasLayer::Arc` math |
| Multi-pane OHLC candlestick engine (sole exception) | `Widget<CanvasCapability>` (`widget_candlestick` only) | Unregistered raw `ui::canvas` in any other widget or `kytrix` |

---

## 2. `RetainedText` Three Update Modes (`ui::controls::text`)

`RetainedTextHandle` eliminates redundant layout passes on 60Hz ticks by choosing the narrowest safe update path per call (`RetainedTextUpdate::{NoChange, PaintOnly, Relayout}`):

| Mode | Paint-Only Fast Path Condition | Best Used For |
| --- | --- | --- |
| `RetainedTextMode::FixedBox` | **Always paint-only** (`set_text_paint_only`) whenever width/height are fixed by parent layout (`width(px(...))`, `width_percent(1.0)`, or `flex_grow` + `flex_basis(0px)`) | Table cells (`TextCell`, `NumericCell`), axis ticks, axis pills, `KeyValueList`, fixed-width status readouts |
| `RetainedTextMode::IntrinsicMono` | Paint-only when `same_mono_width_shape(prev, next)` holds (identical character count across printable ASCII + matching non-ASCII positions); falls back to `set_text` relayout when length changes | Auto-sized `Mono` badges, `StatCard` numeric values, compact monospace counters |
| `RetainedTextMode::IntrinsicTabularSans` | Paint-only when `same_tabular_width_shape(prev, next)` holds (ASCII strings differing only in digits `0..=9`, because proportional fonts vary width for `+`/`-`/letters); falls back to `set_text` relayout otherwise | Auto-sized `UI Sans` `.tabular()` counters and percentages |

Additional in-place helpers on `RetainedTextHandle`:
- `set_color(window, color)` — skips work when color is unchanged; paint-only update.
- `set_align(window, align)` — updates text alignment in place.
- `set_dimmed_decimal(window, text, main_color, dim_color)` — styles fractional digits after `.` with `dim_color` using multi-span `TextContent` (replaces deleted `ui::finance::numeric::NumericText`).
- `sync_theme(window, theme, color)` — refreshes font/role styling on theme or locale change.

---

## 3. `VirtualList<K, R: RowSlot>` (`ui::controls::virtual_list`)

`VirtualList` separates monomorphic geometry/prefix-sum math (`VirtualListCore`) from a 2-phase typed row slot (`RowSlot`) with zero-allocation keyed slot pooling (`KeyedSlotPool`, `pub(crate)`):

1. **Implement `RowSlot`**:
   - `mount_slot(ctx, host: RowSlotHost) -> Self`: Mount fixed DOM nodes once per pool slot (`host.row_node`, optional `host.frozen_node` for 2D frozen tables, and `host.backdrop_slot.{fill_host, flash_host}`). Keep all child interactive controls `FocusPolicy::None` so keyboard focus stays on the list container (`activedescendant`).
   - `bind_slot(&mut self, ctx, meta: &RowBindMeta, item, user)`: Patch cell handles in place via `RetainedTextHandle`, `RowFillHandle::sync_geometry(window, meta.row_rect, ...)`, `SparklineCellHandle`, etc. Never allocate/clear child DOM trees inside `bind_slot`.
   - `deactivate_slot(&mut self, window)`: Reset transient motion (`RowFill::hide`, `RowFlash::reset`) when a slot is parked offscreen (`Opacity = 0.0`, `DomDumpNode::visible == false`).
   - `sync_theme(&mut self, window, theme)`: Propagate theme/scheme updates to retained handles.
2. **Data Sync vs Scroll Sync (Critical Hot-Path Rule)**:
   - On **data or height changes**: call `sync_uniform(&mut ctx, &keys, item_at, user)` (fixed height) or `sync_variable(&mut ctx, &keys, &heights, &groups, item_at, user)` (variable heights + optional `StickyGroupSpan` date/group headers).
   - On **scroll-only frames** (especially 50k variable-height lists): call `set_scroll_y(window, y)` followed by `sync_scroll(&mut ctx, &groups, item_at, user)`. This runs an `O(1)` GPU `TranslateY` motion-only path inside the overscan band and reuses the existing `O(log N)` prefix-sum table when crossing overscan—never rebuilding 50k prefix sums per frame.
3. **Orderbooks & Bottom-Up Feeds**:
   - Configure `VirtualListConfig::new(label).direction(StackDirection::BottomUp).hover_overlay(HoverOverlay::CumulativeFromEdge)` for ask ladders; pair `RowFill` with `RowFlashHandle::bind_existing(fill.node())` so flashes modulate the existing fill quad without adding overlapping quads.
4. **Cursor-Following Row `HoverCard` (Zero-Glue Hot Path)**:
   - Mount row preview cards with `HoverCard::cursor_follow()` (`PopupSide::Right`, `PopupAlign::Start`, `offset(12.0)`, `margin(8.0)`, `animate_enter(true)`); all `HoverCard` instances have compile-time locked `sp.sm` (`8px`) all-sides padding and `sp.xs` (`4px`) vertical child gap (`HoverCard::padding` deleted). Never add outer margins/wrapper paddings or inflated fixed single-line heights (`18..20px`) to `HoverCard` children—let single-line rows size to intrinsic `TextRole` height so all 4 edges remain strictly symmetric at `8px`.
   - Wire both `VirtualListConfig`/`TableConfig` `.on_hover(Option<RowHoverEvent<'_, K>>)` (row enter/switch/leave with `{ key, row_index, row_rect, cursor }`) and `.on_hover_move(RowHoverEvent<'_, K>)` (opt-in intra-row pointer move, zero overhead when unregistered). `VirtualList` automatically suppresses hover over the visible vertical scrollbar hover zone (`HOVER_ZONE_PX`) and sticky headers.
   - On `on_hover(Some(ev))`: update payload text and call `show_at_point(window, ev.cursor, None, theme)`. On `on_hover_move(ev)`: call ONLY `move_to(window, ev.cursor, theme)`—bypassing payload formatting and row reconciliation for pure GPU `motion_only_update` (`!did_layout && !did_paint`).

---

## 4. `Table<K, R, S = ()>`, Atomic Cells & `SimpleTable` (`ui::controls::table::*`)

### 4.1 Choosing `SimpleTable` vs `Table`

- Use **`SimpleTable<K>`** (`ui::controls::table::simple`) when every column renders plain text, dimmed-decimal numbers, or badges (`SimpleCell::{Text, Numeric, Badge}`) and no custom row widgets or frozen columns are needed.
- Use **`Table<K, R, S = ()>`** (`ui::controls::table::grid`) when rows need `SparklineCell`, `RangeBarCell`, `CheckboxCell`, `IconActionCell`, `CompoundLabelCell`, `RowFill`/`RowFlash`, responsive breakpoints (`TableBreakpoints`), 2D frozen leading columns (`frozen_leading_cols(n)`), or a pinned summary footer (`PinnedSummarySlot` with `summary_collapse_below(320.0)`).

### 4.2 Atomic Cell Controls (`text_cells` & `action_cells`)

- `TextCell`, `NumericCell` (`set_dimmed_decimal`), `BadgeCell`, `CompoundLabelCell` (primary + secondary stacked/inline label).
- `CheckboxCell`, `IconActionCell`: Enforce `FocusPolicy::None` and `PointerDown` `Propagation::Stop` so clicking row actions never triggers focus hijacking onto recyclable row slots.
- `SparklineCell`, `RangeBarCell`: Wrap micro `NodeKind::Canvas` leaf nodes (`<= 256` vertices / `<= 384` indices) that coalesce automatically via Phase 0b-2 `TileGrid` `RenderBatch::CanvasBatch` into 1 draw call across 30+ visible rows.

### 4.3 Dual-Pane 2D Frozen Columns

Set `TableConfig::new(label, cols).frozen_leading_cols(n)` (e.g., `2` for Date + Total in ETF ledgers):
- `RowSlot::mount_slot` mounts frozen cells in `host.frozen_node.expect("frozen host")` and a fixed pool of horizontally virtualized cells in `host.row_node`.
- `RowSlot::bind_slot` reads `meta.visible_cols` (`start`, `count`, `sub_x`) and `meta.cols_window_changed` to bind only visible columns in the horizontal window.
- Intra-window horizontal scrolling updates a single GPU `TranslateX` track on header, rows, and pinned summary (`O(1)`, zero layout/paint).

---

## 5. `controls/plot/` 11-Module Composition (`ui::controls::plot::*`)

All non-candlestick charts compose the 11 domain-neutral plot modules without touching `CanvasCapability`:

| Module | Responsibility |
| --- | --- |
| `scale` | `PlotRect`, `AxisScale::{Linear, Logit, Log}`, `NiceScale`, `compute_nice_scale`, `prob_to_logit`, `logit_to_prob` (all `NaN`/extreme safe) |
| `viewport` | `PlotViewport` domain zoom/pan, anchor zoom, `is_at_latest`, `x_to_px`, `px_to_x` |
| `series` | `LayerPool` buffer recycling, `SeriesKind` (9 kinds: `Line`, `Area`, `Step`, `Bar`, `StackedDivergenceBar`, `ScatterMarkers`, `RefLine`, `RefBand`, `TipGlow`), `build_series_canvas`, `push_horizontal_grid`, `push_vertical_grid`, `push_vertical_crosshair` |
| `frame` | `PlotFrame` + `PlotFrameHandle`: owns persistent `base_canvas` + `hover_canvas` layers, left/right/X axis tick pools, zoom/pan pointer routing, and `FloatingNotice` back-to-latest pill |
| `subplot` | `SubplotStack` + `SubplotStackHandle`: multi-pane synced X-axis plot layout with proportional height weights |
| `hud` | `PlotHudHandle`: GPU-motion crosshairs, snap dots, and X/left/right axis readout pills (`update_pointer_motion` is motion-only; `update_bucket_text` is paint-only on bucket changes) |
| `end_pills` | `EndPillsHandle`: collision-avoiding right-edge series end labels |
| `ruler` | `PlotRulerHandle`: Shift-drag range measurement overlay (`begin`, `update`, `clear`) |
| `hud_bar` | `PlotHudBarHandle`: priority-ordered inline OHLC/series readout strip with narrow-width graceful hiding |
| `legend` | `PlotLegendHandle`: interactive toggle/solo/hover series legend |
| `hover_card` | `PlotHoverCardHandle`: persistent portal `HoverCard` + `KeyValueList` with motion-only cursor follow and zero backdrop blur when hidden |

**Steady-State Hover Split (Mandatory)**:
- **Intra-bucket pointer move**: Call ONLY `hud.update_pointer_motion(...)` and `hover_card.present(...)` with unchanged rows -> `!did_layout && !did_paint && motion_only_update && canvas_geom_uploads == 0`.
- **Cross-bucket pointer move**: Update ONLY `frame.set_hover_canvas(...)`, `hud.update_bucket_text(...)`, and `hover_card.present(...)` -> `!did_layout && base_canvas_rebuilds == 0`.

---

## 6. `Treemap`, `ArcGauge` & `CanvasCapability`

- **`Treemap`** (`ui::controls::treemap`): Domain-neutral `TreemapColorValue::{Diverging { normalized }, Sequential { normalized }, Categorical(usize), Solid(Color)}` + `TreemapColorResolver` + `treemap_legend_stops` + `TreemapView` / retained `TreemapPool`. Domain-specific normalization (e.g., market delta vs funding APR) lives in the widget's `model.rs`.
- **`ArcGauge`** (`ui::controls::gauge`): `ArcGauge::new(value: f32, label).range(min, max).reference_value(Option<f32>).bands(Vec<GaugeBand>)` with `ArcGaugeHandle::{set_value, set_reference_value, set_bands, sync_theme}`.
- **`CanvasCapability` & `Widget<Cap: WidgetCap = ()>`**:
  - Every standard widget implements `impl Widget for MyWidget` (defaults to `Cap = ()`) and registers via `WidgetRegistry::register_widget::<MyWidget>()`. It cannot obtain a `CanvasCapability` at compile time.
  - Only `widget_candlestick::widget::CandlestickWidget` implements `impl Widget<CanvasCapability>` and receives its token via `WidgetRegistry::register_canvas_widget` in `crates/widget_registry/src/catalogue.rs`.
  - `cargo xtask audit` (`ban-upper-duplicated-primitives`) statically enforces that `canvas_capability()` only appears in `crates/kytrix/src/app/desktop.rs` and `crates/widget/src/headless/harness.rs`, `register_canvas_widget` only appears in `registry.rs`/`harness.rs`/`catalogue.rs`, and `crates/kytrix/src/**` contains zero raw `ui::canvas` primitives.
