# Materials & Three-Tier Semantic Color System

## 1. Dark-Only 100% Glass-Native Surface Stack

Kytrix uses a single dark-only **Glass-Native** material hierarchy built on a **Hybrid Layered Frosted Glass** architecture. When OS behind-window blur is active (`frosted_backdrop`), the window clears directly to premultiplied linear `canvas_frosted` (`#16161A @ 0.64`) over zero-copy OS compositor blur (`Windows.UI.Composition` `HostBackdropBrush + D2D1GaussianBlur(28.0)`, macOS `NSVisualEffectView` `BehindWindow` / `UnderWindowBackground` / `Active`, or Wayland `ext_background_effect_manager_v1`), falling back seamlessly to opaque `#16161A @ 1.0` (`palette.canvas`) when degraded or headless. Every panel, overlay, card, and interactive control sits over this uniform frosted canvas (`GlassPanel`, `GlassFloating`, `GlassModal`, and translucent `SectionCard`). Opaque grey control fills and decorative rest borders are permanently retired: all containers and controls are **borderless (`0px`) at rest** and distinguish hierarchy through a linear-calibrated lifted white-glass (and semantic color-glass) alpha ladder.

Upper crates (`widget`, `widgets/*`, `kytrix`) may only construct surfaces through public `SurfaceRole` or standard `ui::controls` wrappers. Floating glass surfaces (`GlassFloating`, `GlassModal`) are crate-internal (`pub(crate) enum OverlaySurfaceRole`) and accessible externally solely through the closed 7-type overlay suite (`Select`, `Combobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, `ModalShell`/`ConfirmDialog`).

### 1.1 Public `SurfaceRole`

| Role | Fill / Base (Premultiplied Linear) | Backdrop Blur | Border | Radius | Notes |
| --- | --- | --- | --- | --- | --- |
| `SurfaceRole::Canvas` | `VisualStyle::default()` (clear color: `canvas_frosted` `#16161A @ 0.64` when frosted, `canvas` `#16161A @ 1.0` fallback via `Theme::resolved_canvas_color`) | None | None | `0px` (`none`) | Root clear surface over OS behind-window blur (`28px` D2D1 / `UnderWindowBackground` / Wayland blur); desktop `TitleBar` (`40px`) and `StatusBar` (`24px`) sit transparently on `Canvas` via `VisualStyle::default()` |
| `SurfaceRole::GlassPanel` | `rgba(34, 34, 42, 0.78)` (`palette.glass_panel`) | None (`0px`) | None (`0px`) | `4px` (`radius.base`) | Workspace docked panes and primary borderless glass containers; relies on OS behind-window blur (`~0.92` effective opacity) with zero in-app Kawase passes so steady workspace ticks stay 100% partial-scissor (active drag/drop highlights preserve `accent_border`) |
| `SurfaceRole::SectionCard` | `WHITE @ 0.007` (`palette.section_card`) | None | None (`0px`) | `4px` (`radius.base`) | Borderless translucent grouping sub-panels inside panes, settings sections, and cards (`12px` padding, `8px` gap) |
| `SurfaceRole::InputWell` | `WHITE @ 0.012` (`palette.input_well`) | None | None (`0px` at rest) | `4px` (`radius.base`) | Borderless lifted frosted-glass surface for `TextInput`, `SearchInput`, `SecretInput`, `NumberInput`, `Combobox` search input, and `SegmentedControl` tracks (inputs render `1px` `accent`/`danger` stroke + glow strictly on `:focus-within` / `invalid`) |
| `SurfaceRole::Control` | `WHITE @ 0.015` rest (`palette.control`, hover `WHITE @ 0.028`, press `WHITE @ 0.008`) | None | None (`0px`) | `4px` (`radius.base`) | Unified borderless frosted-glass interactive surface for `Button(Default)`, `Select`/`MultiSelect`/`Combobox`/`MultiCombobox` triggers, `TabBar` active tab, `Badge(Neutral)`, `Kbd`, and `TitleBar` triggers |
| `SurfaceRole::FlatRow` | `Color::TRANSPARENT` rest | None | None (`0px`) | `4px` (`radius.base`) | List rows, menu items, table rows, and `Button(Ghost)`; hover uses `hover_veil` (`WHITE @ 0.018`), press uses luminous `active_veil` (`WHITE @ 0.008`) |

### 1.2 Crate-Internal `OverlaySurfaceRole`

| Role | Fill / Base | Backdrop Blur | Border | Radius | Shadow & Scrim |
| --- | --- | --- | --- | --- | --- |
| `OverlaySurfaceRole::GlassFloating` | `rgba(32, 32, 40, 0.84)` (`palette.glass_floating`) | `32px` | None (`0px`) | `4px` (`radius.base`) | `shadow_floating` (`offset (0, 12)`, `blur 28px`, `spread -2px`, `BLACK @ 0.68`); `shadow_tooltip` (`offset (0, 6)`, `blur 16px`, `spread -2px`, `BLACK @ 0.56`) for `Tooltip` |
| `OverlaySurfaceRole::GlassModal` | `rgba(30, 30, 38, 0.88)` (`palette.glass_modal`) | `36px` | None (`0px`) | `4px` (`radius.base`) | `shadow_modal` (`offset (0, 18)`, `blur 42px`, `spread -4px`, `BLACK @ 0.78`); backdrop `scrim` `rgba(8, 8, 11, 0.64)` |

`Theme::overlay_surface_visual(&self, role: OverlaySurfaceRole) -> VisualStyle` is `pub(crate)` so upper crates cannot fabricate arbitrary floating glass boxes outside `OverlayPortal`. `Tooltip` and widget floating HUDs (`candlestick` floating action/auto-Y HUDs, `liquidations`/`market_trades` `jump_pill`) are also borderless (`0px` outer border), separated from the canvas by frosted fills and elevation shadows while preserving WCAG contrast (`text_primary >= 10.0`, `text_secondary`/`market_*` `>= 4.5`) and `GlassPanel > Canvas` luminance separation.

---

## 2. Hybrid Layered Frosted Glass (`Theme::resolved_canvas_color` & Dual-Source `P_BD_COMP`)

- **Canvas Clear Color**: `CANVAS_FROSTED_ALPHA = 0.64` (`palette.canvas_frosted = Color::rgba8(22, 22, 26, 163)`), with opaque fallback `palette.canvas = #16161A` (`alpha = 1.0`). `Theme::resolved_canvas_color(&self, frosted_active: bool) -> Color` selects `canvas_frosted` when `config.frosted_backdrop && host.backdrop_blur_available() && renderer.supports_translucent_surface()` is true, and `canvas` otherwise (including RDP, disabled OS transparency, macOS Reduce Transparency, unsupported Wayland/Vulkan, and Headless). Window focus loss (`WM_KILLFOCUS` / inactive window) preserves active frosted glass.
- **Zero-Kawase Docked Panes (`SurfaceRole::GlassPanel`)**: Docked panes render in a single batched `EffectQuad` pass (`rgba(34, 34, 42, 0.78)`) with `backdrop_blur = 0.0` (0 Kawase passes, 0 offscreen copies, 0 auxiliary backdrop VRAM when no floating overlay is open).
- **Dual-Source Blending Overlays (`P_BD_COMP`)**: `OverlaySurfaceRole::GlassFloating` (`32px` Dual-Kawase, `rgba(32, 32, 40, 0.84)`) and `OverlaySurfaceRole::GlassModal` (`36px` Dual-Kawase, `rgba(30, 30, 38, 0.88)`) composite blurred in-app content via Dual-Source Blending (`color0 = float4(rgb_premul, sa) * mask`, `color1 = float4(0, 0, 0, mask)`, `Src = ONE`, `Dst = INV_SRC1_ALPHA`, premultiplied-safe dithering `rgb <= sa`) so rounded AA corners and underlying translucent canvas alpha (`0.64`) are preserved without double-alpha compounding or dark halos.

---

## 3. Three-Tier `TerminalPalette` Tokens

### 3.1 Tier 1 & 2: Glass-Native Surfaces, Veils, Dividers & Shadows

Because Kytrix composites in premultiplied linear RGB (`Color::to_premul_linear`), translucent `WHITE @ α` fills are calibrated in linear space so every lifted frosted step remains crisp over the uniform frosted obsidian canvas while maintaining WCAG contrast (`text_primary >= 10.0`, `text_secondary` / semantic foregrounds `>= 4.5`):

| Token | Value (Linear Alpha / Hex) | Usage |
| --- | --- | --- |
| `canvas` | `#16161A` | Opaque fallback window background & clear color (Headless / degraded OS) |
| `canvas_frosted` | `rgba8(22, 22, 26, 163)` (`#16161A @ 0.64`) | Translucent frosted window clear tint over OS behind-window blur |
| `glass_panel` | `rgba(34, 34, 42, 0.78)` | Borderless docked workspace panes |
| `section_card` | `WHITE @ 0.007` | Borderless grouped settings/sub-section cards & `RadioCard` rest |
| `input_well` | `WHITE @ 0.012` | Borderless frosted-glass input field & `SegmentedControl` track rest |
| `input_hover` | `WHITE @ 0.022` | Lifted frosted-glass input field hover (no border) |
| `control` | `WHITE @ 0.015` | Default frosted-glass control fill (`Button(Default)`, `Select`/`Combobox` trigger, active `TabBar`, `Badge(Neutral)`, `Kbd`) |
| `control_hover` | `WHITE @ 0.028` | Hovered frosted-glass control fill; also `SegmentedControl` sliding capsule and unchecked `Switch`/`Checkbox`/`Radio` rest |
| `control_press` | `WHITE @ 0.008` | Pressed luminous-attenuation frosted fill (lower luminance than `control`, zero black mud, zero press scale) |
| `control_elevated` | `WHITE @ 0.042` | Elevated hover fill for unchecked `Switch`/`Checkbox`/`Radio` micro-controls |
| `glass_floating` | `rgba(32, 32, 40, 0.84)` | Borderless popovers, menus, selects, hover cards, tooltips, floating HUDs |
| `glass_modal` | `rgba(30, 30, 38, 0.88)` | Borderless `ModalShell` & `ConfirmDialog` |
| `scrim` | `rgba(8, 8, 11, 0.64)` | Modal backdrop dimmer |
| `hover_veil` | `WHITE @ 0.018` | Transparent `FlatRow`, `Button(Ghost)`, `MenuItem`, and inactive tab hover fill |
| `active_veil` | `WHITE @ 0.008` | Transparent `FlatRow`, `Button(Ghost)`, `MenuItem`, and inactive tab pressed attenuation fill |
| `divider` | `WHITE @ 0.06` | `1px` structural horizontal/vertical `Separator` |
| `grid_line` | `WHITE @ 0.04` | Chart/table hairline grid |
| `shadow_floating` | `(0, 12)`, blur `28px`, spread `-2px`, `BLACK @ 0.68` | Floating overlays & floating HUD cards |
| `shadow_modal` | `(0, 18)`, blur `42px`, spread `-4px`, `BLACK @ 0.78` | Modals & dialogs |
| `shadow_tooltip` | `(0, 6)`, blur `16px`, spread `-2px`, `BLACK @ 0.56` | Tooltips & compact chart HUD pills |

Obsolete opaque/decorative-border tokens (`control_subtle`, `border_subtle`, `border_default`, `border_glass_rim_strong`, `success_border`, `warning_border`, `danger_border`, `info_border`, `market_up_border`, `market_down_border`) are permanently deleted. Functional strokes remain strictly limited to structural `Separator` (`divider`), `grid_line`, input `:focus-within`/`invalid` strokes, keyboard `:focus-visible` rings, active drag/drop pane highlights (`accent_border`), `TabBar` underline indicators, and photo-overlay `media_badge_border`.

### 3.2 Tier 3: Text Hierarchy & Warm Titanium Accent

| Token | Value | Role |
| --- | --- | --- |
| `text_primary` | `#EDEBE6` | Primary headings, active labels, key figures |
| `text_secondary` | `#A9A7A3` | Body copy, inactive tab labels, icons |
| `text_muted` | `#858380` | Placeholders, metadata, timestamps, scrollbar rest thumb |
| `text_dim` | `#575554` | Disabled text, subtle axis ticks |
| `accent` | `#DDD6C7` | Primary warm titanium accent (active CTA, focused input border, checked toggle fill) |
| `accent_hover` | `#EAE4D8` | Primary accent hover |
| `accent_press` | `#C4BCB0` | Primary accent press |
| `accent_soft` | `#DDD6C7 @ 0.08` | Borderless active/open/selected warm-titanium translucent glass fill |
| `accent_soft_hover` | `#DDD6C7 @ 0.13` | Hovered active/open warm-titanium glass fill |
| `accent_soft_press` | `#DDD6C7 @ 0.05` | Pressed active/open warm-titanium attenuation fill |
| `accent_border` | `#DDD6C7 @ 0.34` | Strictly functional drag/drop target highlight and blockquote accent bar (never decorative control/card borders) |
| `on_accent` | `#151311` | High-contrast ink on `accent` fills |
| `focus_ring` | `#DDD6C7 @ 0.68` | `:focus-visible` keyboard focus outline |

### 3.3 Constant System State Colors vs Market Semantic Colors

**Hard Architectural Boundary**: System operational status (`success`, `warning`, `danger`, `info`) MUST NEVER flip when the user switches `MarketColorScheme` between `International` (green up / red down) and `Asia` (red up / green down). Semantic buttons (`Buy`, `Sell`, `Danger`), `Badge`, and `AlertBanner` are borderless translucent colored glass (`*_soft` rest `@ 0.09`; interactive button hover `@ 0.15`, press `@ 0.05`).

| Category | Token | Hex / Derivation | Allowed Usage |
| --- | --- | --- | --- |
| **System State (Constant)** | `success` / `success_soft` | `#3CCB8C` / `@ 0.09` | Connected WebSocket, healthy venue, saved/verified state, `ProgressBar` success, `AlertBanner` success, `BadgeTone::Success` |
| **System State (Constant)** | `warning` / `warning_soft` | `#E5A84B` / `@ 0.09` | Degraded latency, stale cache, non-destructive caution |
| **System State (Constant)** | `danger` / `danger_soft` | `#EF6E78` / `@ 0.09` | Validation errors, connection failures, destructive actions, `ProgressBar` danger |
| **System State (Constant)** | `info` / `info_soft` | `#7DA5D8` / `@ 0.09` | Informational notices, updates, neutral callouts |
| **Market Direction (`MarketColorScheme`)** | `market_up` / `market_up_soft` | `International`: `#3CCB8C`; `Asia`: `#EF6E78` (`@ 0.09`) | Price gain, positive PnL, bid side, bullish candlestick, `ButtonTone::Buy`, `BadgeTone::Up` |
| **Market Direction (`MarketColorScheme`)** | `market_down` / `market_down_soft` | `International`: `#EF6E78`; `Asia`: `#3CCB8C` (`@ 0.09`) | Price drop, negative PnL, ask side, bearish candlestick, `ButtonTone::Sell`, `BadgeTone::Down` |

---

## 4. Follow Groups & Data-Viz Semantic Scales in `Theme`

All widget-level palettes are absorbed into `TerminalPalette` so upper crates never instantiate `Color::hex` / `Color::rgb8` / `Color::srgb`:

### 4.1 `follow_groups: [FollowGroupPalette; 9]`

Each entry provides `{ foreground: Color, background: Color, border: Color, dot: Color }` where `background = fg @ 0.06` and `border = fg @ 0.34`:

| Group | Accent Hex | Group | Accent Hex | Group | Accent Hex |
| --- | --- | --- | --- | --- | --- |
| `1` | `#66D2FF` | `4` | `#FF9FB0` | `7` | `#4EE2CF` |
| `2` | `#56E0AA` | `5` | `#CAB6FF` | `8` | `#F5A3FF` |
| `3` | `#FCD052` | `6` | `#FFAC66` | `9` | `#DDD6C7` |

### 4.2 Data-Visualization Semantic Scales

- **`chart_series: [Color; 6]`**: `[#E5A84B, #7DA5D8, #B29AF0, #5CC2B6, #E57A9E, #A8A6A1]` (accessible via `Theme::series_color(index)`).
- **`sentiment_scale: [Color; 5]`**: `[danger (#EF6E78), #E58E5C, warning (#E5A84B), #74C69D, success (#3CCB8C)]` (5-step Fear-to-Greed scale).
- **`severity_scale: [Color; 4]`**: `[info (#7DA5D8), warning (#E5A84B), #E5805B, danger (#EF6E78)]` (4-step intensity/alert scale).
- **`chart_canvas: Color`**: `#101216` deep obsidian plot backdrop for candlestick/chart panes.
- **`media_badge_bg: Color` / `media_badge_border: Color`**: `rgba(16, 18, 22, 0.82)` and `WHITE @ 0.14` dark translucent media overlay badge tokens for `x` and media cards.
