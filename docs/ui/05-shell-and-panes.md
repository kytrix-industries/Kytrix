# Desktop Shell, Workspace Panes, Modal Presets & Asset Rules

## 1. Desktop Application Shell (`crates/kytrix`)

The desktop shell sits directly on `SurfaceRole::WindowBackdrop` (hardware clear color resolved via `Theme::resolved_window_backdrop_color(window.window_backdrop_mode())`: `Color::TRANSPARENT` over `PreTintedMaterial` OS dark glass, `window_backdrop_raw_blur` `#141418 @ 0.76` over Wayland `RawBlur`, or opaque `window_backdrop` `#141418` fallback) with transparent `TitleBar` (`36px`) and `StatusBar` (`24px`) bars (`VisualStyle::default()`, zero fill, blur, or hairline border):

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ TitleBar  (36px, transparent, centered [Ws|ChromeWell|Kytrix], 3x btns) │
├─────────────────────────────────────────────────────────────────────────┤
│                        ┌───────────────────┐                            │
│                        │ ToastHost (<= 3)  │ (top = 44px, 320px wide)   │
│                        └───────────────────┘                            │
│   Workspace Split Tree (GlassPanel panes, 4px radius, 1px glass rim)    │
│                                                                         │
├─────────────────────────────────────────────────────────────────────────┤
│ StatusBar (24px, transparent, CompactLabel/NumericCompact)              │
└─────────────────────────────────────────────────────────────────────────┘
```

### 1.1 `TitleBar` (`36px`), `WorkspacePopover` & `KytrixPopover`

- **Surface**: Transparent `VisualStyle::default()` directly over `WindowBackdrop` (`SurfaceRole::ShellBar` deleted).
- **Height & Insets**: `theme.chrome.titlebar` (`36px`, `TITLEBAR_HEIGHT = 36.0`), `TITLEBAR_INSET_X_PX = 4px` (aligned with `WORKSPACE_INSET_X_PX = 4px`).
- **Symmetric Side-Wing Flexbox**:
  - **`left_wing`**: `flex_grow(1.0)`, `flex_basis(0px)`, `min_width(left_safe)` (`4px` Win/Linux; `max(inset, 72px)` macOS) containing `left_drag_spacer`.
  - **`center_cluster`**: `row`, `align_center`, `gap(4px)` (`TITLEBAR_CENTER_GAP_PX = 4.0`), dead-centered (`<= 0.5px` tolerance), hosting 3 `ControlSize::Sm` (`28px`, `TITLEBAR_TRIGGER_HEIGHT = 28.0`) items:
    1. **`workspace_trigger`**: Ghost `VisualStyle::default().with_radius(theme.radius.base)` (`accent_soft` when open), `max_width: 160px` (`TITLEBAR_WORKSPACE_MAX_WIDTH = 160.0`), `16px` icon via `workspace_icon_for_index` (`NumberSquareOneFill..NumberSquareNineFill` for workspaces `1..9`, `BlueprintFill` for `10+`; `palette.text_secondary` rest / `palette.accent` open), ellipsized label, `12px` chevron. Opens `WorkspacePopover` (`264px`, `PopupSide::Bottom`, `PopupAlign::Start`), which displays `NumberSquareOneFill..NineFill` (`palette.accent` active / `palette.text_muted` inactive) for rows `1..9` and a `16×16px` empty spacer for rows `10+` so workspace names align vertically.
    2. **`command_input`**: `SearchInput` with `.chrome_well(true)` (`SurfaceRole::ChromeWell`: subtractive smoked dark glass `rgba(10, 10, 14, 0.28)` rest / `0.36` hover + `1px` `border_glass_rim`, `ControlSize::Sm` `28px`, `360px` target width `TITLEBAR_COMMAND_INPUT_WIDTH = 360.0`, `min_width: 160px`), placeholder `shell.command_input.placeholder`, focusable/clearable, Enter no-op.
    3. **`kytrix_trigger`**: Ghost compact button hosting `16×16px` `BrandAsset::SymbolSmall` inside a relative container with a zero-displacement `6×6px` `palette.success` `radius.pill` update dot when `UpdaterPhase::has_actionable_update()` is `true`, plus `12px` chevron. Opens `KytrixPopover` (`264px`, `PopupSide::Bottom`, `PopupAlign::End`, `padding: sp.sm 8px`).
  - **`right_wing`**: `flex_grow(1.0)`, `flex_basis(0px)`, `min_width(right_safe)` containing `right_drag_spacer` and `win_controls`:
    - On non-macOS (`!macos_insets`): Minimize, Maximize/Restore, and Close form **3 equidistant `38×36px` `ButtonStyle::TintOnly` buttons** (`IconSize::Xs` = `12px`, `gap: 0px`).
    - On macOS (`macos_insets == true`): native traffic lights replace window buttons (`win_controls` hidden).
  - `drag_nodes()` returns `[left_drag_spacer, right_drag_spacer]`; `compute_drag_rects` filters out zero-area rectangles.
- **`KytrixPopover` (`264px`, `PopupAlign::End`)**:
  - **Top `SectionCard` (centered column)**:
    - **Signed-in**: `56px` borderless circular avatar (`radius.pill`, resolved via shared `AvatarController` + `AvatarMediaStore` with DiceBear `GAZE` fallback seeded by `display_name_or_id`) -> plan `Badge` (`Free = BadgeTone::Success`, `Plus = BadgeTone::Info`, `Pro = BadgeTone::Accent`) -> `display_name` -> single row for `primary_identity()` (`identities[0]`): `16px` monochrome `IconName::Brand*` + `display_handle`. Clicking closes the popover and opens `SettingsModal(SettingsPageId::Account)`.
    - **Signed-out / `Invalidated` / `RefreshOutcomeUnknown`**: user silhouette + prompt + Primary `Sign in` button (`shell.kytrix_menu.sign_in`); clicking closes the popover and launches shared `BrowserLoginFlow` (`SignInWaiting` modal) directly without opening `SettingsModal`.
  - **Bottom action bar**: Left `Button::icon(IconName::GearSix, ...)` (`ControlSize::Xs`, `ButtonTone::Ghost`, `window.settings` tooltip -> opens `SettingsModal`); right plain `v{pkg_version}` text when `!has_actionable_update()`, or green `Button::new(tr.format("shell.updater.new_version_button", ...))` (`ButtonTone::Success`, `ControlSize::Xs`) -> opens `UpdaterDialog`.

### 1.2 `StatusBar` (`24px`) & `ConnectionCenter`

- **Surface**: Transparent `VisualStyle::default()` directly over `WindowBackdrop`.
- **Height**: `theme.chrome.status_bar` (`24px`).
- **Typography**: `TextRole::CompactLabel` (`UI Sans 11px`) for labels and `TextRole::NumericCompact` (`Mono 11px .tabular()`) for live latency/countdown figures.
- **Health/Connection Status**: Uses `BadgeTone::Success` (`p.success`) / `Warning` / `Danger` (and `health_color` for RTT text) — NEVER `BadgeTone::Up` / `market_up`. (Legacy `ui::finance::metric::FeedStatusPill` is deleted; candlestick's live feed status state lives privately in `widget_candlestick::status::FeedStatus`.)
- **Right-Slot Connection Center Trigger (Unified Interactive Trigger, 2 Responsive Tiers)**:
  - The entire `right_slot` is a single unified transparent interactive trigger (`VisualStyle::default()` + `theme.radius.base` at rest, `hover_veil` on hover, `active_veil` on press, and `accent_soft` across the full trigger while the `ConnectionCenter` popover is open; inner chip and summary wrappers stay transparent with `pointer_transparent = true`).
  - Tracks `root` width and `left_slot` width budget with an `8px` (`COMPACT_HYSTERESIS_PX = 8.0`) hysteresis band (`compact_mode: bool`).
  - **Expanded mode** (`!compact_mode` and at least one market venue has active WS): renders `[Active WS Venue Chips ...] | [1px×10px Divider] | [IconName::Network (12px) + "{n}/{M}"]`. Each venue chip aggregates all active WS scopes for that `VenueId` (excluding `kytrix:ws`), rendering a zero-beacon `[12px Venue Logo (IconName::Brand*)] + [max rtt_ms (NumericCompact, health-colored)]`.
  - **Compact / Zero-Active-WS mode** (`compact_mode == true` or `0` active WS venues): renders strictly the monochrome summary `[IconName::Network (12px) + "{n}/{M}"]` (`text_muted` at `0/M`, `text_secondary` at `>0/M`), with zero global health beacon and no `Kytrix Cloud` chip on the bottom bar.
- **Left-Slot Market Sessions Trigger & `SessionsPopover` (`420px`, `PopupSide::Top`, `PopupAlign::Start`)**:
  - The entire `left_slot` is a single unified transparent interactive capsule mirroring `right_slot` (`18px` height, `6px` horizontal padding, `theme.radius.base`, `FocusPolicy::TabStop`, `accesskit::Role::Button`, transparent at rest, `hover_veil` on hover, `active_veil` on press, and `accent_soft` across the full capsule while `SessionsPopover` is open; all inner children remain transparent with `pointer_transparent = true` and zero `StatusBeacon`s).
  - Renders `0..=5` user-configured pinned markets (`MAX_PINNED_MARKETS = 5`, default 4 `["XNYS", "XLON", "XSHG", "FX"]`):
    - **`1..=5` pinned**: renders each market item as `[MIC (600 NumericCompact Mono, p.text_primary)] + [status (CompactLabel, unified session semantic color)]`, separated between adjacent items by `1px × 10px` `palette.divider` vertical dividers (`a11y_label = title`, `tooltip = None`).
    - **`0` pinned**: renders a single `12px` `IconName::Calendar` (`calendar-dots`, `p.text_secondary` closed / `p.text_primary` open, `a11y_label = collapsed_trigger_a11y`, `tooltip = Some(title)`).
  - **Unified Session Semantic Colors** (`session_status_color` / `session_badge_tone` shared across `left_slot` status text and `SessionsPopover` status `Badge`): `Open` uses `p.success` / `BadgeTone::Success`, `Pre`/`Post`/`Overnight` use `p.info` / `BadgeTone::Info`, `Lunch` uses `p.warning` / `BadgeTone::Warning`, and `Closed` uses `p.text_muted` / `BadgeTone::Neutral`.
  - `SessionsPopover` (`420px` width, `PopupSide::Top`, `PopupAlign::Start`) and `ConnectionCenter` (`356px`, `PopupSide::Top`, `PopupAlign::End`) use `ui::controls::overlay::Popover` routed through `OverlayPortal` with `ScrollArea` vertical scrolling.
  - `SessionsPopover` maintains a retained, zero-churn DOM (`SessionsPopoverBody`, keyed by `theme`, `locale`, and `calendar_gen`; `viewport_h` changes resize `ScrollArea` `max_size` in-place) with a **3-tier `sync` fast path**:
    1. **Tier 1 (`eval_gen == last_eval_gen && pinned_gen == last_pinned_gen`)**: skips the row loop completely and patches only `utc_node` on `:02..:59`.
    2. **Tier 2 (`eval_gen == last_eval_gen && pinned_gen != last_pinned_gen`)**: updates the header `{Pin} {n}/5` `Badge` text in-place (constant `BadgeTone::Neutral`, zero style churn) and patches only row `pin_btn`s without touching time/status/override nodes or scroll offset.
    3. **Tier 3 (`eval_gen != last_eval_gen`)**: patches changed row leaf nodes, `header_pin_count_badge`, and `degraded_slot` visibility in-place.
    - **Header**: Left cluster (`title` + `{Pin} {n}/5` `BadgeTone::Neutral` badge via `Badge::leading_icon(IconName::Pin).tabular(true)`); right cluster (1Hz `UTC HH:MM:SS` `NumericCompact` + manual `Refresh` `Button::icon`, `ControlSize::Xs`, `TintOnly`, `IconName::Refresh`, `.set_loading` during sync).
    - **Body (`ScrollArea`)**: Up to 4 `SectionCard` groups in canonical `MarketGroup::ALL` order (`Americas`, `Europe`, `Asia-Pacific`, `Futures & FX`, omitting empty groups) covering 13 global markets (including `XNAS`). Zero `StatusBeacon`s: each row renders `[BadgeTone::Neutral Mono MIC Badge] + [Client i18n Full Name]` (`market_name_i18n_key`; unknown MIC shows only the MIC `Badge`) on top-left; `[Status Badge] + [Pin/PinFill Button::icon]` on top-right (`Pin` when unpinned with neutral tint `text_secondary` rest -> `text_primary` hover; `PinFill` when pinned with `active(true)` `palette.accent` rest -> `palette.accent_hover` hover -> `palette.accent_press` press; at the `5/5` cap, pinned rows stay interactive `PinFill` (`accent`) while unpinned rows keep `Pin` with standard `Button::disabled(true)` and `pin_limit_tooltip`); and `[Local HH:MM TZ] + [Optional DayOverride Badge]` on bottom-left beside `[Next Transition Countdown]` on bottom-right (the `DayOverride` badge uses `Badge::truncate(true)` to display `{reason}` directly when the reason already contains the localized override kind case-insensitively, `{kind} · {reason}` when distinct, or `{kind}` when reason is absent/blank, shrinking with single-line ellipsis before clipping local time or countdown and showing its full-text `Tooltip` strictly when truncated).
    - **Footer (`degraded_slot`)**: Displayed only when `is_estimated == true` (outside signed calendar coverage), showing `shell.market_hours.degraded_notice`.
    - **Zero-Wakeup Closed State**: While `SessionsPopover` is closed and the host clock stays strictly between `last_eval_sec` and `next_pinned_transition_sec`, the 1Hz background task and `StatusBar::sync()` skip timezone evaluation and UI wakeups completely.
- **Connection Center Popover & Retained Zero-Churn Architecture**:
  - `ConnectionCenter` maintains a retained, generation-gated DOM (`ConnectionCenterBody`, keyed by `theme`, `locale`, `viewport_h`, per-channel `u64` generations `market_ws_gen` / `kytrix_ws_gen` / `venue_states_gen` / `network_gen`, and `creds_mask`): steady frames return immediately with zero allocations/DOM mutations, RTT ticks patch leaf `rtt_node` text/color in-place without rebuilding cards or breaking active `Button` tooltips/hover or scroll offset, and closed-popover `kytrix_ws_rx` / `network_rx` updates skip UI wakeups.
  - `ConnectionCenter` presents two sections separated by `Separator::horizontal()`:
    - **Market Venues** (`SectionCard` per venue, `356px` popover width, plus header shortcuts to Network & Market Sources settings):
      - **Row a (Single-line Header)**: `[16px Brand Logo (IconName::Brand*)] [Name] [Status Badge (no beacon)]` on the left; right-aligned `24×24px` (`ControlSize::Xs`) `ButtonStyle::TintOnly` action buttons with localized tooltips across all 5 states (`Unloaded`: `Link`; `Loading`: `Close`; `Loaded`: `Refresh` + `ButtonTone::Danger` `LinkBreak`; `NeedsCredentials`: `PencilSimpleLine`; non-credential `Failed`: `ArrowClockwise` in `p.danger`).
      - **Row b (Failure Banner)**: Full-width `AlertBanner(AlertTone::Danger)` shown strictly for non-credential `VenueLoadState::Failed` errors (`NeedsCredentials` displays only the Warning `Badge`).
      - **Row c (API Endpoints)**: Zero-beacon rows (`API Endpoint: {scope}` / `API 端点: {scope}` left, health-colored `{ms} ms` / `...` right) shown only when `Loaded` for active WS streams or an `IdleProbe` (`probe_scope`) fallback.
      - **Row d (Route)**: `Route: {route}` / `路由: {route}` (`TextRole::Meta`, `p.text_muted`), resolved live from `network_rx` (`ConfigHub`) and current `Locale`.
    - **System Services (`Kytrix Cloud`)**: Uses the colored small brand symbol (`brand::mount_brand_symbol` -> `BrandAsset::SymbolSmall`, `16px`, never `IconName::Cloud`), aligned single-line `[16px Brand Logo] [Name] [Status Badge]` header (auto-managed, empty right action slot, no error banner), zero-beacon `API Endpoint: {scope}` + health-colored RTT row when active, and `Route: {route}` resolved via `ROUTE_KYTRIX`.

### 1.3 `ToastHost`

- Mounted inside `OverlayPortal` at `OverlayLayer::Toast` via a full-width, pointer-transparent wrapper anchored at `top = theme.chrome.titlebar + theme.spacing.sm` (`36 + 8 = 44px`), horizontally centered (`align_center()`), containing a `320px`-wide `column_reverse()` stack (newest toast at top, pushing older toasts downward).
- Displays at most **3** concurrent `ToastItem` cards (`GlassFloating` `1px` `border_glass_rim_floating`, `radius.base 4px`, `shadow_floating`, with `3px` `radius.pill` left accent bar, non-focus-stealing, auto-dismiss + manual close `X`), sliding in/out via `OverlayDirection::FromTop`.

---

## 2. Workspace Pane Skeleton (`crates/widget` & `crates/widgets/*`)

### 2.1 Standard Pane Anatomy

Each docked pane renders inside `SurfaceRole::GlassPanel` (`rgba(22, 22, 28, 0.54)`, `0px` in-app Kawase blur over OS native behind-window dark glass, `1px` `border_glass_rim` specular rim, `radius.base 4px`; active drag/drop highlights preserve `accent_border`), using `ui::controls::pane::{PaneHeader, PaneToolbar, PaneFooter}`:

| Slot | Component | Height Token | Control Size | Purpose |
| --- | --- | --- | --- | --- |
| **Header** | `PaneHeader` | `theme.chrome.pane_header` (`32px` row + `1px` divider = `33px` total, `4px` `sp.xs` horizontal padding & gap) | `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`TintOnly` chrome) | Flush-bottom `PaneTabStrip` (shared `ui::controls::tabs` Underline Tab primitive, `2px accent` bar flush on `1px` bottom divider), follow-group badge (`theme.palette.follow_groups`), `Xs`+Glass-Native `Default` `header_slot` widget controls, `TintOnly` pane actions (`DropdownMenu`, maximize, close) |
| **Toolbar** *(optional)* | `PaneToolbar` | `theme.chrome.pane_toolbar` (`32px` row + `1px` divider = `33px` total, `4px` `sp.xs` horizontal padding & gap) | `ControlSize::Xs` (`24px`) + Glass-Native `Default` | Search/filter inputs, `SegmentedControl` (`Xs`, view/filter mode only), `Button` (`Xs` + `ButtonTone::Default`; error-retry actions use `ButtonTone::Default` + `palette.danger` icon or `ButtonTone::Danger`), and unified borderless frosted `Select`/`Combobox` |
| **Body** | Widget content | Flexible (`min_size(0, 0)`) | `Sm`/`Xs` | `Table` / `SimpleTable`, orderbook, `VirtualList`, `ScrollArea` (with internal `3px -> 6px` floating overlay scrollbars, zero right-side gutter), `PlotFrame`, `Treemap`, `ArcGauge`, or `SectionCard` (`12px` padding / `8px` gap) groups |
| **Footer** *(optional)* | `PaneFooter` | `theme.chrome.pane_footer` (`32px` row + `1px` divider = `33px` total, `4px` `sp.xs` horizontal padding & gap) | `ControlSize::Xs` (`24px`) | Summary counters, sync timestamp (`NumericCompact`), pagination |

- **Pane Banner Slot Margins (`WidgetSurface` & Inline Pane Banners)**:
  - Error/warning banner slots mounted directly below `PaneHeader` and above `PaneToolbar` (`WidgetSurface::banner_slot` and analogous pane-top warning slots) use `LogicalEdges::new(sp.xs, sp.xs, sp.xs, sp.zero)` (`4px` left/top/right, `0px` bottom, no extra divider) so horizontal edges align flush with `PaneHeader`/`PaneToolbar` (`4px` `sp.xs` padding) and the bottom visual gap reuses `PaneToolbar`'s `4px` top centering inset (`(32 - 24) / 2`) for uniform `4px` margins on all four sides.
  - Inline pane banners mounted below a `PaneToolbar` divider above `0px`-padded body content use `LogicalEdges::all(sp.xs)` (`4px` on all four sides).

### 2.2 Cross-Splitter Header & Toolbar Alignment & `PaneTabStrip` Overflow

Adjacent split panes MUST align cleanly at identical `32px` header (`pane_header`) and `32px` toolbar (`pane_toolbar`) baselines with `1px` `divider` hairlines. Every widget `Button`, `Select`, `Combobox`, `Input`, and `SegmentedControl` inside `PaneHeader` `header_slot`, `PaneToolbar`, custom widget toolbars, and `FloatingCanvasToolbar` MUST use `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`ButtonTone::Default` for widget toolbar buttons/icon-buttons, unified borderless frosted triggers for `Select`/`Combobox`; while `PaneChrome` actions keep `ButtonStyle::TintOnly`), forming a cohesive borderless glass-capsule toolbar across left/right splitters with zero height drift. `ButtonTone::Ghost` is reserved for quiet inline/contextual actions (such as inline reset/cancel links or popover list-row icon actions). `PaneHeader` `left` and `header_slot` use `height_percent(1.0)` so `PaneTabStrip` fills the full `32px` content height flush to the `1px` bottom divider while `24px` buttons stay vertically centered.

`PaneTabStrip` (`crates/widget/src/tab_strip.rs`) implements browser-style staged narrow-width compression with a pinned `+` (`add_btn`) button:
- **Pinned `+` Placement**: `add_btn` is mounted directly inside `strip_root` right beside the auto-width `scroll_box` (`ScrollAxes::Horizontal`) so it hugs the last tab when spare width exists and stays pinned visible at the right edge of `strip_root` during overflow.
- **Single Tab (`n <= 1`)**: Shrinks cooperatively (`flex_shrink(1.0)`, `min_width(0px)`), truncating/ellipsizing label text first while keeping the leading icon, inline action (`Coins`), and close (`X`) intact and clickable; if narrowed past `0px` label width, `overflow_hidden()` clips trailing action/close buttons cleanly without overlapping `add_btn`.
- **Multiple Tabs (`n >= 2`)**: Tabs compress cooperatively down to the `64px` (`MULTI_TAB_MIN_WIDTH_PX`) per-tab floor (ellipsizing labels before scrolling); once `n * per_tab_min + gaps > avail_w`, horizontal scrolling engages inside `scroll_box` (`scroll_max_offset.x > 0`), with scroll-aware drag-reorder hit-testing (`node_screen_rect`) and `reorder_indicator` clamped inside `scroll_box`.

### 2.3 `FloatingCanvasToolbar` & Widget Floating HUDs

Pure canvas widgets (such as `candlestick`) that maximize uninterrupted plot area use `FloatingCanvasToolbar`:

- Mounted via `OverlaySurfaceRole::GlassFloating` (`rgba(26, 26, 33, 0.80)`, `32px` Dual-Kawase blur, `1px` `border_glass_rim_floating`, `radius.base 4px`, `shadow_floating`), compact `ControlSize::Xs` (`24px`) + Glass-Native `Default` (`ButtonTone::Default` + unified borderless frosted `Select`/`Combobox`) controls, and `LocalLayer::Hud` intra-pane stacking.
- Widget floating HUD surfaces (`candlestick` floating action/auto-Y HUDs) remain borderless (`0px` outer border) with `radius.base` (`4px`) and `shadow_tooltip` / `shadow_floating`, while standard `FloatingNotice` pills (e.g., new-items jump notice / back-to-latest) inherit `OverlaySurfaceRole::GlassFloating`.
- Internal overlays triggered from `FloatingCanvasToolbar` (e.g., Go-To-Date `Popover`, Indicator `ModalShell` `SplitPicker`) still route through `OverlayPortal` rather than `LocalLayer`.

---

## 3. `ModalShell` Presets & Structure

All dialogs and modals across `crates/kytrix`, `crates/widget`, and `crates/widgets/*` MUST use `ui::controls::overlay::ModalShell` (or `ConfirmDialog` for binary confirmations):

| `ModalPreset` | Width Range | Canonical Use Cases |
| --- | --- | --- |
| `ModalPreset::Confirm` | `400px` | Destructive confirmations, workspace recovery, reset prompts (`ConfirmDialog`) |
| `ModalPreset::Form` | `520px – 640px` | Wallet import/send, alert creation, updater progress, single-panel edit forms, stacked `LongbridgeCredentialsModal` (`520px` via `OverlayPortal`) |
| `ModalPreset::SplitPicker` | `760px – 960px` | Settings modal, unified `TradingSelector` (`760px`) with in-place venue connect cards, candlestick indicator/layout picker |

### Mandatory `ModalShell` Anatomy

1. **Surface**: `OverlaySurfaceRole::GlassModal` (`rgba(24, 24, 31, 0.86)`, `36px` blur, `1px` `border_glass_rim_floating`, `radius.base 4px`, `shadow_modal`) over `scrim` (`rgba(8, 8, 11, 0.56)`).
2. **Header (`44px`, `theme.chrome.modal_header`, `12px` horizontal padding `theme.spacing.md`)**: Left-aligned `TextRole::ModalTitle` (`15px SemiBold Sans`) + optional subtitle/badge + top-right `Button::icon` (`IconName::Close`, `ControlSize::Xs`).
3. **Body (`12px` padding, `theme.spacing.md`)**: Scrollable via `ScrollArea` (`3px -> 6px` floating `OverlayScrollbar`, zero right-side scrollbar gutter) when content overflows; grouped via `SectionCard` (`12px` padding, `8px` gap) and `SettingRow` (`Select`/`Combobox`/`RadioGroup`/`Switch`, never `SegmentedControl`).
4. **Footer (`48px`, `theme.chrome.modal_footer`, `12px` horizontal padding `theme.spacing.md`, optional)**: Right-aligned `Default`/cancel + `Primary` `accent` action buttons (`ControlSize::Md` or `Sm`), separated by `1px` `divider`.

---

## 4. `LocalLayer` Intra-Canvas Stacking Rules

When non-floating siblings must overlap inside a single clipped pane or chart canvas (e.g., chart grid behind candlesticks behind crosshairs behind a `FloatingCanvasToolbar`), use `LocalLayer` exclusively:

- `LocalLayer` (`ui::app::LocalLayer`) is applied via `Window::set_local_layer(node, layer)` / `UiContext::set_local_layer(node, layer)`:
  - `LocalLayer::Base` (`0`): Primary canvas/surface content.
- `LocalLayer::Raised` (`1`): Watermarks, secondary plot overlays, sticky headers.
- `LocalLayer::Overlay` (`2`): Crosshairs, drag drop-zone previews (`DropPreviewOverlay`), in-pane hover tooltips.
- `LocalLayer::Hud` (`3`): `FloatingCanvasToolbar`, floating corner KPI pills.

**Forbidden**: Using `LocalLayer` to simulate popovers, dropdown menus, hover cards, or modals. Anything that can extend beyond the parent pane boundary or capture focus/outside clicks MUST use `OverlayPortal` via the 7-type overlay suite.

---

## 5. Icon & SVG Asset Sourcing Rules

1. **Single Icon Gateway (`ui::controls::icon::IconName`)**: All UI icons in `crates/ui`, `crates/widget`, `crates/widgets/*`, and `crates/kytrix` must be rendered via `Icon::new(IconName::...)` (including `IconName::User` for signed-out account silhouettes; never raw SVG strings, hand-drawn user silhouettes, or external icon crates).
2. **Permitted Asset Directories** (loaded solely in `crates/ui/src/controls/icon.rs`):
   - `crates/ui/assets/phosphor-icons/assets/regular/*.svg` (all standard UI icons)
   - `crates/ui/assets/phosphor-icons/assets/fill/*.svg` (filled active/pinned icon states such as `StarFill`)
   - `crates/ui/assets/chart/*.svg` (chart series style glyphs)
   - `crates/ui/assets/branding/*.svg` (6 exchange/venue marks + 6 OAuth channel marks `google`, `github`, `microsoft`, `telegram`, `discord`, `x`, following `.agents/skills/venue-branding-svg/SKILL.md`)
3. **App Brand Marks Exception**: Only `crates/kytrix/src/brand.rs` may include top-level `assets/branding/kytrix_*.svg` (via `../../../assets/branding/kytrix_*.svg`) directly for the desktop window/brand logo (`crates/ui/assets/branding/` holds only venue marks). Zero other `.svg` `include_str!` / `include_bytes!` calls are permitted anywhere in the workspace (`cargo xtask audit` enforces this).
