# Overlays, Controls, Focus & Feedback Contracts

## 1. Central `OverlayPortal` & Interaction Architecture

### 1.1 `OverlayPortal` & `OverlayLayer` Ordering

All floating UI layers mount inside a single `Window`-owned `portal_root` managed by `OverlayPortal` and ordered strictly by semantic `OverlayLayer` (never raw `i32 z_index` values, allocated with `PORTAL_LAYER_STRIDE = 1_000_000` slots per layer and live-node compaction):

| `OverlayLayer` (ascending) | Consumers | Backdrop / Scrim |
| --- | --- | --- |
| `Floating` | `Select`, `MultiSelect`, `Combobox`, `MultiCombobox`, `DropdownMenu`, `ContextMenu`, `Popover`, `FloatingCanvasToolbar` popovers | Transparent hit-catcher (`blocked = true` outside click) |
| `HoverCard` | `HoverCard` | Non-blocking hover surface |
| `Modal` | `ModalShell`, `ConfirmDialog` (plus promoted `Floating`/`HoverCard` overlays opened while a modal is active) | `scrim` (`rgba(8, 8, 11, 0.56)`) + stacked `FocusTrap` |
| `Toast` | `ToastHost` | Non-focus-stealing top-center stack (`top = 44px`, `320px` `column_reverse()`, max 3 items, `OverlayDirection::FromTop`) |
| `Tooltip` | `Tooltip` | Pointer-transparent (`HitTest::None`) |

**Modal-Scoped Portal Layer Promotion**: When `Window::has_open_modal()` is `true`, `Window::portal_layer_for_overlay(base)` promotes `OverlayLayer::Floating` and `OverlayLayer::HoverCard` to `OverlayLayer::Modal` so popovers, context menus, and anchored hover cards triggered from inside a modal render above the modal backdrop (`scrim` + `GlassModal`). Pre-mounted `PersistentHoverCardHandle` cards likewise re-evaluate `portal_layer_for_overlay(OverlayLayer::HoverCard)` in `present_with_anchor` (`show_anchored` / `show_at_point`) and promote their portal z-order into `OverlayLayer::Modal` before appearing.

**Portal Survival & Public Portal APIs**: `Window::clear_children(window.root())` and `remove_node` preserve `portal_root` (keeping/re-mounting it as the last child of `window.root()`) so screen switches or workspace rebuilds never orphan or destroy active overlays or toasts.
- Exposed on both `Window` and `UiContext`:
  - `mount_in_portal(layer: OverlayLayer, layout, visual) -> NodeId`
  - `open_floating_overlay(owner, anchor_node, kind, placement, trap_focus, layout, visual, on_dismiss) -> (PopupId, NodeId)`
  - `open_modal_overlay(dismissible, scrim_color, panel_layout, panel_visual, on_dismiss) -> (PopupId, NodeId, NodeId)`
- Exposed on `Window` (accessed via `ctx.window` when working with `UiContext`):
  - `Window::has_open_modal(&self) -> bool`
  - `Window::portal_layer_for_overlay(&self, base: OverlayLayer) -> OverlayLayer`
  - `Window::set_overlay_placement(id, anchor_node, placement)`
  - `Window::dismiss_overlay(id) -> bool`
  - `Window::close_overlay_immediately(id) -> bool`
  - `Window::node_visual_rect(&self, node: NodeId) -> LogicalRect` (returns `node_screen_rect(node)` shifted by self and ancestor GPU `TranslateX`/`TranslateY` offsets; headless test harnesses expose `WidgetHarness::visual_rect_of(node)`)
  - `Window::on_scroll_change(node, observer)` (invokes synced overlay scrollbar observers immediately after `ScrollStore` mutations)

### 1.2 Stacked `FocusTrap` & Focus Restoration

`FocusManager` maintains `trap_stack: Vec<FocusTrapEntry>` storing `{ trap_root: NodeId, restore_focus: Option<NodeId>, restore_visible: bool }`:

- Opening a modal or menu overlay pushes a `FocusTrapEntry` capturing the currently focused trigger node and its `focus_visible` state.
- `Tab` / `Shift+Tab` cycle strictly inside the top alive `trap_root`.
- Closing the overlay (via `Esc`, outside click, action commit, or node removal) pops that `FocusTrapEntry` and restores focus to `restore_focus` (if alive and focusable) and reactivates the underlying trap if nested (e.g., closing a `Select` inside `SettingsModal` returns focus to the `Select` trigger inside `SettingsModal`).

### 1.3 Dynamic Anchoring & Viewport Clamping

Popups and popovers store `(anchor_node: Option<NodeId>, placement: PopupPlacement)`. On every layout, scroll, or resize pass, `Window::apply_popups()` recomputes the anchor rectangle from `self.node_screen_rect(anchor_node)`:

- Automatically flips along the primary axis (`Bottom <-> Top`, `Right <-> Left`) when insufficient viewport space exists.
- Clamps along the cross axis within viewport margins so floating panels never clip off-screen.

### 1.4 Web-Safe Outside-Click Interception, `Esc` & Menu Keyboard Rules

1. **Outside-Click Interception (`blocked = true`)**:
   - Clicking outside a non-modal `PopupKind::Popover` (not hitting the popup or its owner) pops the non-modal stack AND returns `blocked = true`, swallowing that first `PointerDown` so underlying controls/buttons are never accidentally triggered.
   - Clicking the owner trigger closes the popup with `blocked = true`.
   - Clicking a modal scrim either dismisses (`dismissible: true`) or stays open (`dismissible: false`), always returning `blocked = true`.
2. **Single-Layer `Esc`**:
   - `Esc` pops strictly **one** top dismissible overlay layer and restores focus to the prior trap/trigger. Global shell shortcuts in `crates/kytrix` must defer `KeyCode::Escape` to `window.handle_input` whenever an `OverlayPortal` layer is open.
3. **Menu/Select Keyboard Navigation & Silent Initial Focus**:
   - Inside `Select`, `MultiSelect`, `Combobox`, `MultiCombobox`, `DropdownMenu`, and `ContextMenu`, `ArrowUp` / `ArrowDown` (plus `Home` / `End` in `Select`, `MultiSelect`, `DropdownMenu`, `ContextMenu`) move **visual highlight only** without committing/toggling selection or closing the popup.
   - `Enter` (and `Space` in `Select`/`MultiSelect`/`DropdownMenu`/`ContextMenu`) commits the currently highlighted item and closes the overlay for single-select `Select`, `Combobox`, `DropdownMenu`, and `ContextMenu`. In `MultiSelect` and `MultiCombobox`, activating an option (`Click` / `Enter`, plus `Space` in `MultiSelect`) toggles that option in-place without closing the popup (closed via `Esc`, trigger click, or outside click). In `MultiCombobox`, focus stays on `SearchInput` so `Space`, `Home`, and `End` edit the query normally while `ArrowUp`/`ArrowDown` move the highlight and `Enter` toggles while preserving the search query and original option order.
   - `DropdownMenu` (pointer click) and `ContextMenu` (right-click) open with **silent initial focus** on the panel container (`FocusPolicy::PointerOnly`, `focus_visible = false`, no row highlighted), keeping `Enter`/`Space` inert until keyboard arrow navigation begins (`ArrowDown`/`Home` highlights item `0`, `ArrowUp`/`End` highlights last item with `focus_visible = true`). Keyboard-opened `DropdownMenu` focuses row `0` immediately (`focus_visible = true`).

---

## 2. Closed 7-Type Overlay Suite

Upper crates may ONLY use these 7 overlay constructs. All custom popups, inline expanding fake dropdowns, duplicate `hover_card.rs` implementations, and custom modal backdrops are prohibited:

| # | Overlay Component | Module | Surface | Trigger & Dismissal | Selection / Sizing Rule |
| --- | --- | --- | --- | --- | --- |
| 1 | `Select` / `MultiSelect` | `ui::controls::select::{Select, MultiSelect}` | `GlassFloating` | Click / `Space` / `Enter` on trigger; `Esc` / trigger / outside-click (`blocked = true`) | **Strictly `< 12` options**; unified borderless frosted-glass trigger (`SelectTone` deleted; open state shifts to borderless warm-titanium `accent_soft` + `accent` text/chevron), supports `ControlSize`, `fit_content`, optional `leading_icon` & `meta`, `3px -> 6px` floating `OverlayScrollbar` when overflowing (hidden when fitting, zero right-side scrollbar gutter). `MultiSelect` renders sorted first-item `trigger_text` + compact `16px` borderless `BadgeTone::Neutral` `+N` badge (ellipsis on first item before `+N`) + optional `clearable(bool)` `16×16px` `×` button (`FocusPolicy::None`), toggles in-place without closing, `SelectHandle` / `MultiSelectHandle` |
| 2 | `Combobox` / `MultiCombobox` | `ui::controls::select::{Combobox, MultiCombobox}` | `GlassFloating` | Click trigger; embedded `SearchInput` filter + empty state | **Required for `>= 12` or searchable options**; unified borderless frosted-glass trigger (`SelectTone` deleted), `ArrowUp`/`ArrowDown` highlight + `Enter` commit/toggle; `3px -> 6px` floating `OverlayScrollbar` when overflowing (hidden when fitting, zero right-side scrollbar gutter). `MultiCombobox` keeps `SearchInput` focus, toggles in-place preserving search query and option order, supports `clearable(bool)` and compact `16px` borderless `BadgeTone::Neutral` `+N` badge, `ComboboxHandle` / `MultiComboboxHandle` |
| 3 | `DropdownMenu` / `ContextMenu` | `ui::controls::menu` | `GlassFloating` | Anchor button (`DropdownMenu`) or right-click pointer (`ContextMenu`) | `sp.xs` (`4px`) popup padding; silent container focus on pointer/context-menu open; `MenuItem`, `MenuEntry`, icons, `Kbd` shortcuts, dividers, danger tone, keyboard navigation, `MenuHandle` |
| 4 | `Popover` | `ui::controls::overlay::Popover` | `GlassFloating` | Anchored to `NodeId` (`open_anchored`) or persistent portal mount (`mount_persistent`) | `sp.sm` (`8px`) default padding; arbitrary rich interactive content (e.g., workspace/venue/go-to popovers); dynamic anchoring + `Esc`, `PopoverHandle` / `PersistentHoverCardHandle` |
| 5 | `HoverCard` | `ui::controls::overlay::HoverCard` | `GlassFloating` | Hover (`attach` / `open_anchored`) or persistent portal mount (`mount_persistent`) | Compile-time locked `sp.sm` (`8px`) padding on all 4 sides + `sp.xs` (`4px`) vertical child gap (`HoverCard::padding` setter permanently deleted); direct children MUST NOT add outer margins/wrapper paddings or inflated fixed single-line heights (single-line rows use intrinsic `TextRole` height; absolute badge/icon rows `<= 16px`) so all 4 edges stay strictly symmetric at `8px`; rich non-blocking hover preview replacing all duplicate widget `hover_card.rs` files; `HoverCard::cursor_follow()` preset (`Right`/`Start`, `offset(12.0)`, `margin(8.0)`, `animate_enter(true)`) for list/table row previews; `HoverCardHandle`, or `PersistentHoverCardHandle` (`OverlayLayer::HoverCard`, root anchored at `(0, 0)` and positioned via DPI-snapped GPU `TranslateX`/`TranslateY` for pure `motion_only_update` cursor-follow with zero layout/paint/node-churn; query screen bounds via `screen_rect` / `Window::node_visual_rect` / `WidgetHarness::visual_rect_of`) |
| 6 | `Tooltip` | `ui::controls::tooltip::Tooltip` | `GlassFloating` (`1px` `border_glass_rim_floating`, `radius.base`) | `0.42s` hover delay (`0.30s` warm window) | `TextRole::Meta` text, pointer-transparent (`HitTest::None`), `shadow_tooltip` |
| 7 | `ModalShell` / `ConfirmDialog` | `ui::controls::overlay` | `GlassModal` + `scrim` | Modal trigger; `Esc` / backdrop (if `dismissible`) | `ModalPreset`: `Confirm` (`400px`), `Form` (`520..=640px`), `SplitPicker` (`760..=960px`); `44px` header + `X` + `12px` (`sp.md`) body & header/footer horizontal padding + optional `48px` footer, `ModalHandle` |

---

## 3. Visibility Lockdown & `LocalLayer`

To enforce the closed overlay suite structurally at compile time:
- **Locked to `pub(crate)`**:
  - `Window::set_z_index`, `Window::set_popup_root`, `Window::active_focus_trap`
  - `Theme::overlay_surface_visual` (along with `OverlaySurfaceRole` and `UiContext::mount_overlay_surface`)
  - `Theme::control_surface_visual` (along with `ControlSurfaceRole`)
  - `OverlayScrollbar`, `OverlayScrollbarHandle`, and `KeyedSlotPool` (managed strictly inside `ScrollArea`, `VirtualList`, `Table`, and `Select`/`Combobox`)
- **Capability-Gated 2D Vector Canvas (`CanvasCapability`)**:
  - `Window::create_canvas`, `Window::set_canvas`, and `UiContext::mount_canvas` require a zero-sized unforgeable `ui::canvas::CanvasCapability` token minted only by `RuntimeContext::canvas_capability()` (`crates/kytrix/src/app/desktop.rs`) and `HeadlessApp::canvas_capability()` (`crates/widget/src/headless/harness.rs`).
  - Standard widgets implement `Widget<()>` and compose `ui::controls::{plot,sparkline,range_bar,stacked_bar_glyph,treemap,gauge}`; only `CandlestickWidget` implements `Widget<CanvasCapability>` via `WidgetRegistry::register_canvas_widget` in `crates/widget_registry/src/catalogue.rs`.
- **Deleted Legacy APIs (no backward compatibility; banned in upper crates by `cargo xtask audit`)**:
  - `ui::kit::*` (including `GlassOverlay`, `wire_click_handler`, `attach_row_motion`) and `ui::finance::*` (including `DataGrid`, `DepthRow`, `NumericText`, `FeedStatusPill`, `MarketModeGlyph`)
  - `Window::open_popup`, `Window::open_owned_popup`, `Window::set_focus_trap`, `Window::z_index`, `Window::discard_popup`, `Window::close_popup`
  - `UiContext::set_popup_root`, `UiContext::set_z_index`
- **Publicly Exposed Intra-Canvas Layering (`LocalLayer`)**:
  ```rust
  #[repr(u8)]
  #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
  pub enum LocalLayer {
      #[default]
      Base = 0,
      Raised = 1,
      Overlay = 2,
      Hud = 3,
  }
  ```
  Upper crates use `UiContext::set_local_layer(&mut self, node: NodeId, layer: LocalLayer)` or `Window::set_local_layer(&mut self, node: NodeId, layer: LocalLayer)` strictly for local intra-canvas / intra-pane stacking (e.g., chart crosshairs, watermarks, floating canvas toolbar over a candlestick canvas).

---

## 4. Full Control & `*Handle` Catalog

### 4.1 Runtime `*Handle` Updates

Controls return or bind strongly-typed `*Handle` structs so upper crates mutate visual/interactive state (`disabled`, `loading`, `value`, `selected`, `checked`, `options`, `open`/`close`) in place without tearing down and rebuilding parent DOM subtrees:

| Family | Controls | Runtime Handle & Key Methods |
| --- | --- | --- |
| **Text, Icons & Surfaces** | `RetainedText` (`ui::controls::text`), `Icon` (`ui::controls::icon`), `GlassPanel`, `Separator`, `StatusBeacon`, `EmptyState` (`ui::controls::surface`), `RowFill`, `RowFlash` (`ui::controls::{row_fill,row_flash}`) | `RetainedTextHandle` (`set_text`, `set_color`, `set_align`, `set_text_content`, `set_dimmed_decimal`, `sync_theme`), `RowFillHandle` (`sync_geometry`, `set_color`, `hide`), `RowFlashHandle` (`mount_overlay`, `bind_existing`, `trigger`, `reset`) |
| **Buttons** | `Button` (`Button::new`, `Button::icon`, `Button::mount_custom`, `Button::mount_custom_with`) | `ButtonHandle` (`set_disabled`, `set_loading`, `set_label`, `set_icon`, `set_tone`, `set_style`, `set_tint_colors`, `set_active`, `sync_theme`; optional `width_px`/`height_px`/`max_width_px`/`padding_x_px`/`stop_pointer_down_propagation`) |
| **Inputs** | `TextInput`, `SearchInput`, `SecretInput`, `NumberInput` | `TextInputHandle` (`set_placeholder`), `SearchInputHandle` (`set_placeholder`), `SecretInputHandle` (`is_masked`, `set_masked`), `NumberInputHandle` (`value`, `numeric_value`, `set_value`, `set_numeric_value`, `set_disabled`, `set_invalid`, `set_loading`, `focus`) |
| **Toggles & Choice** | `Checkbox`, `Switch`, `RadioGroup`, `RadioCard`, `SegmentedControl`, `Chip`, `ColorSwatch` | `CheckboxHandle` (`set_state`, `set_disabled`); `SwitchHandle` (`set_checked`, `set_disabled`); `RadioGroupHandle` (`set_selected`, `set_disabled`); `SegmentedControlHandle` (`set_selected`, `set_disabled`, `set_labels`, `sync_theme`); `ChipHandle` (`set_label`, `set_tone`, `set_active`, `set_visible`, `set_disabled`); `ColorSwatchHandle` (`set_color`, `set_selected`, `set_disabled`) |
| **Range & Micro-Viz** | `Slider` (`ui::controls::slider`), `Sparkline` (`ui::controls::sparkline`), `RangeBar` (`ui::controls::range_bar`), `StackedBarGlyph` (`ui::controls::stacked_bar_glyph`) | `SliderHandle` (zero-layout GPU `set_motion_rect` drag + `set_text_paint_only` value slot), `SparklineHandle` (`update`, `set_size`, `clear`; coalesced via `MicroBatch` `CanvasBatch`), `RangeBarHandle` (`set_value`, `set_span`, `set_size`, `sync_theme`; `MicroBatch`), `StackedBarGlyphHandle` (`update`) |
| **Overlays & Nav** | `Select`, `MultiSelect`, `Combobox`, `MultiCombobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `ModalShell`/`ConfirmDialog`, `TabBar` | `SelectHandle`, `ComboboxHandle` (`set_selected`, `set_options`, `set_disabled`, `open`, `close`); `MultiSelectHandle`, `MultiComboboxHandle` (`selected`, `set_selected`, `toggle`, `select_all`, `clear`, `set_options`, `set_disabled`, `open`, `close`); `MenuHandle` (`close`); `PopoverHandle` (`dismiss`); `HoverCardHandle` (`dismiss`); `PersistentHoverCardHandle` (`root`, `is_visible`, `screen_rect`, `show_anchored`, `show_at_point`, `move_to`, `hide`, `apply_theme`, `unmount`; GPU `TranslateX`/`TranslateY` positioning); `ModalHandle` (`dismiss`); `TabBarHandle` (`set_active`, `set_disabled`) |
| **Feedback** | `Badge`, `AlertBanner`, `ProgressBar`, `RatioBar`, `ToastHost`, `FloatingNotice`, `BrandLoader`, `Spinner` | `BadgeHandle` (`set_content`), `AlertBannerHandle` (`set_content`), `ProgressBarHandle` (`set_value`), `RatioBarHandle` (`set_ratio`), `ToastHost` (`push`, `dismiss`, `tick`), `FloatingNoticeHandle` (`show`, `hide`, `set_visible`, `set_text`); use `BrandLoader` for standalone loading surfaces (`24px`/`32px`/`36px`) and `Spinner` strictly for `12–16px` inline controls |
| **Cards, Lists & Panes** | `SectionCard`, `ActionCard`, `StatCard` (`ui::controls::card`), `ListItem` (`ui::controls::list_item`), `KeyValueList` (`ui::controls::key_value`), `SettingRow`, `FormField`, `Kbd`, `PaneHeader`, `PaneToolbar`, `PaneFooter`, `FloatingCanvasToolbar` | `ActionCardHandle` (`set_selected`, `set_disabled`), `StatCardHandle` (`set_value`, `set_value_color`, `set_subtitle`), `ListItemHandle` (`set_selected`, `set_disabled`, `set_label`), `KeyValueListHandle` (`sync`, `sync_theme`), `FormFieldHandle` (`set_error`, `set_helper`) |
| **Scrolling, Virtual Lists & Tables** | `ScrollArea` (`ui::controls::scroll_area`), `VirtualList<K, R: RowSlot>` (`ui::controls::virtual_list`), `Table<K, R, S = ()>`, `SimpleTable<K>` & atomic cells (`ui::controls::table::*`) | `ScrollAreaHandle` (`outer`, `viewport`, `is_vertical_scrollbar_visible`, `is_horizontal_scrollbar_visible`, `sync_theme`), `VirtualListHandle` (`sync_uniform`, `sync_variable`, `sync_scroll`, `sync_scroll_motion_only`, `set_scroll_y`, `scroll_to_index`, `scroll_to_key`, `stats`), `TableHandle` (`sync_rows`, `sync_rows_variable`, `sync_summary`, `set_scroll_x`, `set_scroll_y`, `set_sort`, `set_columns`, `prewarm_slots`, `stats`), `SimpleTableHandle`; zero-layout GPU `rect_override` overlay scrollbars managed internally (`OverlayScrollbar` / `KeyedSlotPool` `pub(crate)`) |
| **Plots & Data-Viz** | `ui::controls::plot::{scale,viewport,series,frame,subplot,hud,end_pills,ruler,hud_bar,legend,hover_card}`, `TreemapView` / `TreemapPool` (`ui::controls::treemap`), `ArcGauge` (`ui::controls::gauge`) | `PlotFrameHandle` (`sync_data`, `set_base_canvas`, `set_hover_canvas`, `clear_hover_canvas`, `stats`), `PlotHudHandle` (`update_pointer_motion`, `update_bucket_text`, `hide`), `PlotHoverCardHandle`, `PlotLegendHandle`, `EndPillsHandle`, `PlotRulerHandle`, `PlotHudBarHandle`, `SubplotStackHandle`, `ArcGaugeHandle` (`set_value`, `set_reference_value`, `set_bands`, `sync_theme`) |

### 4.2 Input Control Specialization

- **`TextInput` / `SearchInput` `.chrome_well(bool)`**: Opt-in recessed smoked dark-glass shell surface (`SurfaceRole::ChromeWell`: `rgba(10, 10, 14, 0.28)` rest / `0.36` hover + `1px` `border_glass_rim`) for translucent shell chrome such as `TitleBar`'s global `command_input`, preventing additive white wash-out over bright behind-window content.
- **`SearchInput`**: Built-in leading `IconName::Search` + trailing clear `IconName::Close` button (shown when non-empty).
- **`SecretInput`**: Backed by `TextEditor` (`masked: true`) with `•` bullet rendering, `Ctrl+C`/`Ctrl+X` suppression, exact cursor/IME/selection mapping, and `IconName::Eye`/`IconName::EyeOff` toggle.
- **`NumberInput`**: `TextRole::Numeric` (`Mono` + `.tabular()`), optional unit/suffix, stepper/arrow increment/decrement, and min/max/step clamping.

### 4.3 `Button`, `SegmentedControl` & Single Underline `TabBar` Contracts

- **`Button` (`ui::controls::button`)**:
  - Unified button primitive covering both text buttons (`Button::new(label)`) and square icon-only buttons (`Button::icon(icon, a11y_label)`, `Button::square_layout(dim)`). Legacy `IconButton` / `IconButtonHandle` / `IconButtonStyle` / `IconTintColors` are deleted.
  - `ButtonTone` converges to 7 borderless Glass-Native tones (`ButtonTone::Secondary` deleted): `Primary` (solid warm titanium `accent` + `on_accent`), `Default` (lifted frosted white-glass `control`, hover `control_hover`, pressed luminous attenuation `control_press`), `Ghost` (`Color::TRANSPARENT` rest, hover `hover_veil`, pressed `active_veil`), and borderless translucent semantic glass `Buy` (`market_up_soft`), `Sell` (`market_down_soft`), `Danger` (`danger_soft`), `Success` (`success_soft`).
  - `ButtonStyle::{Surface, TintOnly}` applies to both `Button::new` and `Button::icon`: `TintOnly` renders a transparent container (`0px` fill at rest/hover/press, `:focus-visible` ring only; horizontal padding tightened to `sp.xs 4px` for text buttons, `0px` square `dim × dim` for `Button::icon`) and smoothly animates label + icon foregrounds (`Default`/`Ghost` -> `neutral`, `Primary`/`active` -> `accent` / `accent_hover` / `accent_press`, `Danger` -> `text_secondary` / `danger` / `danger @ 0.75`, `Buy`/`Sell` -> `market_up`/`market_down`, overridable via `ButtonTintColors`).
  - Both `ButtonTone::Default` and `ButtonTone::Ghost` with `.active(true)` transition to borderless warm-titanium glass (`accent_soft` / `accent_soft_hover` / `accent_soft_press`) + `accent` text/icon in `Surface` mode (or `accent` foreground in `TintOnly`).
  - All button/toggle press states use pure-optical luminous attenuation with **zero press scaling** (`MotionTokens::press_scale` deleted) to keep text and icons pixel-snapped across all DPI scales.
- **`SegmentedControl` (`ui::controls::button`)**:
  - Outer borderless `SurfaceRole::InputWell` (`WHITE @ 0.012`) track enforces exact height (`Xs = 24px`, `Sm = 28px`, `Md = 32px`), `padding: sp.xxs (2px)`, `.relative().overflow_hidden()`, `radius.base`.
  - Inner option buttons use `height_percent(1.0)` (`20 / 24 / 28px`), with a borderless frosted sliding capsule (`palette.control_hover` + `radius.base`) mounted underneath that transitions `(x, width)` over `~160ms EaseOut` (snapping immediately when `reduce_motion` is true) and auto-realigns on layout/size changes.
  - `SegmentedControl` (always `UI Sans`) is **strictly restricted to view/filter mode switching** (e.g., chart timeframe, side filter `All / Long / Short`, log level filter). For order book, market trade, and force-order stream mode switching, `SegmentedControl (ControlSize::Xs)` hosts `StackedBarGlyph` (`ui::controls::stacked_bar_glyph`, mapped to market semantics via `widget::market_glyph`), a shared `16×16px` (`IconSize::Sm`) integer-grid `CanvasLayer::Bars` vector glyph adapting to `MarketColorScheme::{International, Asia}` and active/inactive state. Settings rows (`SettingRow`) MUST NEVER use `SegmentedControl` for configuration choices; use `Select` (`<12` options), `Combobox` (`>=12` options), `RadioGroup`/`RadioCard` (2–4 explicit options), or `Switch` (binary immediate toggle).
- **`TabBar` (`ui::controls::tabs`)**:
  - Single standard Underline Tab primitive only (`TabStyle` / `Segmented` / `CompactPanel` are deleted): active borderless frosted `palette.control` fill + `text_primary`, inactive transparent fill + `text_muted`, pure-optical hover/press/focus-ring motion, and a `2px` `accent` bottom indicator.
  - Supports `ControlSize::Xs` / `ControlSize::Sm` and `flush_bottom(bool)` (`height_percent(1.0)`), exporting shared underline primitives (`underline_tab_container_layout`, `underline_tab_item_layout`, `underline_tab_visual`, `underline_tab_state_style`, `underline_tab_indicator_layout`, `underline_tab_indicator_visual`, `animate_underline_tab_indicator`) consumed by `crates/widget`'s `PaneTabStrip`.

---

## 5. Focus Rings, Input Glow & Floating Overlay Scrollbars

1. **`:focus-visible` vs Pointer Click**:
   - Non-input interactive controls (`Button`, `Checkbox`, `Switch`, `RadioGroup`, `SegmentedControl`, `Select`, `TabBar`, `MenuItem`) draw the `2px` (`offset 2px`) `focus_ring` exterior outline **ONLY when `focus_visible == true`** (keyboard `Tab`/arrow navigation). Mouse clicks produce **zero** focus ring.
2. **Focused Input Glow, Hover/Focus Adornment Tinting & Real Focus Lifecycle**:
   - Input controls (`TextInput`, `SearchInput`, `SecretInput`, `NumberInput`, `Combobox` input) sit on borderless frosted-glass `SurfaceRole::InputWell` inside panes (`0px` visible border at rest and hover; hover brightens cleanly to `input_hover`), or on subtractive `SurfaceRole::ChromeWell` (`1px` `border_glass_rim` at rest and hover; hover darkens to `chrome_well_hover`) when `.chrome_well(true)` is enabled on translucent shell chrome. Strictly on `:focus-within` (`match_focus_within`) or `invalid == true`, they draw a crisp `1px` `accent` (or `danger`) border paired with a soft outer glow (`ShadowStyle { offset: (0, 0), blur: 6px, spread: 1px, color: accent @ 0.18 }` or `danger @ 0.18`) — never static `.focused(true)` paint overrides (`.focused(true)` requests mount-time focus only), cleanly expanded in damage rects.
   - Across all 4 input controls, prefix icons (`leading_icon`, `Search`, `Lock`), suffix adornments (`NumberInput` `unit` text and trailing `Clear`/`Eye`/`-/+` accessory buttons), and `Placeholder` text rest at `palette.text_muted` and smoothly transition to `100% palette.accent` on hover or `:focus-within` (or `palette.danger` when `invalid == true`; inert at `text_muted` when `disabled` or `loading`). Trailing accessory buttons layer direct-hover (`accent_hover` / `danger`) and direct-press (`accent_press` / `danger @ 0.75`) feedback on top of the container hover/focus state without reacting to text-area presses.
   - Clicking anywhere outside the focused node / its `match_focus_within` subtree (unless focus transfers to another focusable control) or receiving `WindowFocusChanged { focused: false }` immediately calls `blur()` and dispatches `FocusOut` while preserving `trap_stack` for open modals/popovers. Internal accessory buttons (`SearchInput` clear `X`, `SecretInput` eye toggle, `NumberInput` `+/-`) use `FocusPolicy::None` so interacting with them keeps `text_node` focused.
3. **Zero-Layout Floating `OverlayScrollbar` (`pub(crate)` in `ui::controls::scrollbar`)**:
   - **Zero-layout GPU `rect_override` motion engine**: `OverlayScrollbar` is `pub(crate)` inside `crates/ui` and owned internally by `ScrollArea`, `VirtualList`, `Table`, and `Select`/`Combobox`. It mounts `thumb` and invisible `hit_target` once on `LocalLayer::Overlay` and drives all visibility, hover expansion, wheel pulse, and scroll position exclusively via GPU `rect_override` (`set_motion_rect` / `set_motion_scalar` / `animate_scalar` / `animate_color`) — zero `set_layout_style` calls or DOM rebuilds after mount, `0.1px` sub-pixel dirty filtering, and main-axis `set_motion_scalar` updates on scroll that never interrupt active `140ms` cross-axis hover animations.
   - **Rest geometry**: `3px` slim pill (`theme.radius.pill`), `2px` `right`/`bottom` edge inset (`6px` corner clearance when `ScrollAxes::Both`), `min 20px` length, `text_muted @ 0.45`, no track; hidden (`rect_override = [0.0; 4]`, `Opacity = 0.0`, non-hittable) when content fits (releasing pointer capture if content shrinks below overflow mid-drag).
   - **Hover & drag expansion**: `12px` edge hover strip expands smoothly (`~140ms EaseOut`, instant snap under `reduce_motion`) to `6px` wide and `+6px` each end (`min 32px`, `text_secondary @ 0.90`; `1.0` opacity while dragging).
   - **Hit target & click-through track**: `10px × exp_len` `hit_target` (`Cursor::Pointer`, `PointerDown Primary` capture, `Propagation::Stop`), while empty track space inside the `12px` strip remains 100% click-through to underlying content.
   - **Wheel-scroll pulse**: Active user scrolling pulses opacity `0.45 -> 0.78 -> 0.45` (`0.50s` hold delay + `0.25s EaseIn` decay) keeping `3px` width unchanged; never triggered on initial reveal or live stream appends at `offset == 0`.
   - **Zero right-side gutters & persistent `*Handle` APIs**: `Select`, `MultiSelect`, `Combobox`, `MultiCombobox`, `VirtualList`, `Table`, selectors, and dialogs never reserve right-side scrollbar gutters. Public scroll metrics live in `ui::controls::scroll_area::ScrollbarMetrics`; `ScrollAreaHandle` exposes read-only `is_vertical_scrollbar_visible()` / `is_horizontal_scrollbar_visible()`. Legacy `DataGrid`, `always_visible`, `always_show_scrollbar`, `scrollbar_width`, and `mount_virtual_with` are deleted, and `cargo xtask audit` bans `always_visible`, `always_show_scrollbar`, `scrollbar_width`, and raw `.enable_scroll(..., ScrollAxes::Vertical | Both)` (`upper-raw-vertical-scroll`; `ScrollAxes::Horizontal` remains allowed).

---

## 6. Non-Blocking Feedback Hierarchy

| Scenario | Mandatory Component | Rules |
| --- | --- | --- |
| **Transient async / save / copy / network status** | `ToastHost` (`ToastItem`, `ToastTone`) | Max **3** stacked toasts anchored top-center below `TitleBar` (`top = theme.chrome.titlebar + sp.sm = 44px`, `320px` `column_reverse()` stack, `OverlayDirection::FromTop`); `GlassFloating` (`1px` `border_glass_rim_floating`, `radius.base` `4px`) card with `3px` `radius.pill` accent bar; never steals focus |
| **Persistent inline panel / modal warning or status** | `AlertBanner` (`AlertTone`) | Non-blocking borderless translucent colored-glass banner (`Success` uses `p.success` / `p.success_soft`; `Info`/`Warning`/`Danger` use system tokens) |
| **Field-level validation error or guidance** | `FormField` | Label + optional required indicator + input slot + inline error (`p.danger`) or helper text (`TextRole::Meta`) |
| **Irreversible / destructive / blocking decision** | `ConfirmDialog` / `ModalShell` (`ModalPreset::Confirm`, `400px`) | Only use modal dialogs when user confirmation or structured input is genuinely required |
