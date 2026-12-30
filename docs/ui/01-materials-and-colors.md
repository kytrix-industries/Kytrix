# Materials & Three-Tier Semantic Color System

## 1. Dark-Only 100% Glass-Native Surface Stack

Kytrix uses a single dark-only **Glass-Native** material hierarchy built on a **Hybrid Layered Frosted Glass** architecture governed by the 3-state `WindowBackdropMode::{PreTintedMaterial, RawBlur, Opaque}` contract:

- **Windows (`PreTintedMaterial`)**: Layer-0 `Windows.UI.Composition` non-linear soft-shoulder dark glass (`HostBackdropBrush -> GaussianBlur(20.0) -> [HDR ColorMatrix(1/m, clamp)] -> GammaTransfer(concave soft-shoulder) -> ColorMatrix(Rec.709 super-saturation + pure neutral #161616 floor + HDR scale)`: 3 nodes SDR, 4 nodes HDR/ACM) maps `#000000 -> #161616` and smoothly caps `#FFFFFF` / 1000-nit HDR highlights at `#464646` (within `<= 2/255` SDR/HDR parity across natural backdrops) while preserving macOS-grade wallpaper chroma and luminance flow; Kytrix clears `WindowBackdrop` to `Color::TRANSPARENT` and resolves linear premultiplied output through `P_SRGB_PREMUL_RESOLVE` into an `R8G8B8A8_UNORM` swapchain (`RGB_srgb <= A`, zero AA halos).
- **macOS 15 (`PreTintedMaterial`)**: Layer-0 `NSVisualEffectView` (`NSVisualEffectMaterial::Sidebar`, `BehindWindow`, `Active`, inheriting `NSAppearanceNameDarkAqua`) provides Finder-sidebar-grade adaptive dark vibrancy while Metal renders 1-pass directly to `MTLPixelFormat::RGBA16Float` + `kCGColorSpaceLinearSRGB` (`wantsExtendedDynamicRangeContent = false`) over `Color::TRANSPARENT` clear.
- **Linux Wayland (`RawBlur`)**: `ext_background_effect_manager_v1` behind-window raw blur uses `window_backdrop_raw_blur` (`#141418 @ 0.76`, mathematically guaranteeing `RGB_srgb <= A` across all AA coverages) with 1-pass Vulkan rendering.
- **Fallback / Headless / Reduce Transparency (`Opaque`)**: Clears directly to opaque `palette.window_backdrop` (`#141418 @ 1.0`).

Macro glass containers (`GlassPanel`, `ChromeWell`, `GlassFloating`, `GlassModal`, and `Tooltip`) carry a subtle `1px` specular glass rim (`border_glass_rim` / `border_glass_rim_floating`) to anchor glass planes cleanly against dark and bright wallpapers. All micro surfaces and interactive controls (`SectionCard`, crate-internal `ControlSurfaceRole::{InputWell, Control, FlatRow}`, buttons, toggles, badges, alerts, `Kbd`) remain strictly **borderless (`0px`) at rest** and distinguish hierarchy through calibrated translucent glass fills.

Upper crates (`widget`, `widgets/*`, `kytrix`) may only construct macro/section surfaces through the 4 public `SurfaceRole` tiers or standard `ui::controls` wrappers (direct references to `border_glass_rim` / `border_glass_rim_floating` are forbidden outside `crates/ui`). Control micro-surfaces (`ControlSurfaceRole::{InputWell, Control, FlatRow}`) and floating glass surfaces (`OverlaySurfaceRole::{GlassFloating, GlassModal}`) are `pub(crate)` in `crates/ui`, accessible externally solely through standard `ui::controls` and the closed 7-type overlay suite (`Select`, `Combobox`, `DropdownMenu`/`ContextMenu`, `Popover`, `HoverCard`, `Tooltip`, `ModalShell`/`ConfirmDialog`).

### 1.1 Public `SurfaceRole` (4 Macro/Section Tiers)

| Role | Fill / Base (Premultiplied Linear) | Backdrop Blur | Border | Radius | Notes |
| --- | --- | --- | --- | --- | --- |
| `SurfaceRole::WindowBackdrop` | `VisualStyle::default()` (clear color via `Theme::resolved_window_backdrop_color(mode)`: `TRANSPARENT` for `PreTintedMaterial`, `window_backdrop_raw_blur` `#141418 @ 0.76` for `RawBlur`, `window_backdrop` `#141418 @ 1.0` for `Opaque`) | None | None | `0px` (`none`) | Root clear surface over OS behind-window material; desktop `TitleBar` (`36px`), `StatusBar` (`24px`), and `4px` workspace/splitter grooves expose `WindowBackdrop` cleanly |
| `SurfaceRole::GlassPanel` | `rgba(22, 22, 28, 0.54)` (`palette.glass_panel`) | None (`0px`) | `1px` `border_glass_rim` (`WHITE @ 0.032`) | `4px` (`radius.base`) | Workspace docked panes and primary macro glass containers; zero in-app Kawase passes so steady workspace ticks stay 100% partial-scissor (active drag/drop highlights preserve `accent_border`) |
| `SurfaceRole::SectionCard` | `WHITE @ 0.008` (`palette.section_card`) | None | None (`0px`) | `4px` (`radius.base`) | Borderless translucent grouping sub-panels inside panes, settings sections, and cards (`12px` padding, `8px` gap) |
| `SurfaceRole::ChromeWell` | `rgba(10, 10, 14, 0.28)` rest (`palette.chrome_well`, hover `rgba(10, 10, 14, 0.36)`) | None (`0px`) | `1px` `border_glass_rim` (`WHITE @ 0.032`) | `4px` (`radius.base`) | Subtractive recessed smoked dark-glass slot for translucent shell controls (`TitleBar` `SearchInput` with `.chrome_well(true)`); hover deepens smoke rather than flashing white; `:focus-within` shifts border to `accent` + `6px` glow |

### 1.2 Crate-Internal `ControlSurfaceRole` (3 Micro-Control Tiers, `pub(crate)`)

Resolved via `Theme::control_surface_visual(&self, role: ControlSurfaceRole)` (`build_control_surfaces`, statically audited by `frosted-backdrop-invariants` for strictly `0px` border and `0px` blur):

| Role | Fill / Base (Premultiplied Linear) | Backdrop Blur | Border | Radius | Notes |
| --- | --- | --- | --- | --- | --- |
| `ControlSurfaceRole::InputWell` | `WHITE @ 0.012` (`palette.input_well`) | None | None (`0px` at rest) | `4px` (`radius.base`) | Borderless lifted frosted-glass surface for in-panel `TextInput`, `SearchInput`, `SecretInput`, `NumberInput`, `Combobox` search input, and `SegmentedControl` tracks (inputs render `1px` `accent`/`danger` stroke + glow strictly on `:focus-within` / `invalid`) |
| `ControlSurfaceRole::Control` | `WHITE @ 0.016` rest (`palette.control`, hover `WHITE @ 0.030`, press `WHITE @ 0.009`) | None | None (`0px`) | `4px` (`radius.base`) | Unified borderless frosted-glass interactive surface for `Button(Default)`, `Select`/`MultiSelect`/`Combobox`/`MultiCombobox` triggers, `TabBar` active tab, `Badge(Neutral)`, and `Kbd` |
| `ControlSurfaceRole::FlatRow` | `Color::TRANSPARENT` rest | None | None (`0px`) | `4px` (`radius.base`) | List rows, `ListItem`, `VirtualList`/`Table` rows, menu items, and `Button(Ghost)`; hover uses `hover_veil` (`WHITE @ 0.018`), press uses luminous `active_veil` (`WHITE @ 0.009`) |

### 1.3 Crate-Internal `OverlaySurfaceRole` (2 Floating Glass Tiers, `pub(crate)`)

| Role | Fill / Base | Backdrop Blur | Border | Radius | Shadow & Scrim |
| --- | --- | --- | --- | --- | --- |
| `OverlaySurfaceRole::GlassFloating` | `rgba(26, 26, 33, 0.80)` (`palette.glass_floating`) | `32px` | `1px` `border_glass_rim_floating` (`WHITE @ 0.048`) | `4px` (`radius.base`) | `shadow_floating` (`offset (0, 12)`, `blur 28px`, `spread -2px`, `BLACK @ 0.68`); `shadow_tooltip` (`offset (0, 6)`, `blur 16px`, `spread -2px`, `BLACK @ 0.56`) for `Tooltip` |
| `OverlaySurfaceRole::GlassModal` | `rgba(24, 24, 31, 0.86)` (`palette.glass_modal`) | `36px` | `1px` `border_glass_rim_floating` (`WHITE @ 0.048`) | `4px` (`radius.base`) | `shadow_modal` (`offset (0, 18)`, `blur 42px`, `spread -4px`, `BLACK @ 0.78`); backdrop `scrim` `rgba(8, 8, 11, 0.56)` |

`Theme::overlay_surface_visual(&self, role: OverlaySurfaceRole) -> VisualStyle` is `pub(crate)` so upper crates cannot fabricate arbitrary floating glass boxes outside `OverlayPortal`. `Tooltip`, `FloatingCanvasToolbar`, and `FloatingNotice` share `GlassFloating` styling (`glass_floating` + `1px border_glass_rim_floating`), while widget floating HUDs (`candlestick` floating action/auto-Y HUDs) remain borderless (`0px`). Every foreground token is dual-bound verified across the Windows white-backdrop ceiling (`#464646`), dark-backdrop floor (`#161616`), Wayland `RawBlur` (`#141418 @ 0.76` over `#FFFFFF`), and `Opaque` (`#141418`) (`GlassPanel`: `text_primary >= 10.5`, `text_secondary >= 6.8`, `text_muted >= 4.5`; `WindowBackdrop`: `text_primary >= 7.7`, `text_secondary >= 4.9`; all 4 semantic `*_soft` badges `>= 4.5` WCAG AA).

---

## 2. Hybrid Layered Frosted Glass (`WindowBackdropMode` & Dual-Source `P_BD_COMP`)

- **3-State `WindowBackdropMode`**: `Theme::resolved_window_backdrop_color(&self, mode: WindowBackdropMode) -> Color` maps `PreTintedMaterial => Color::TRANSPARENT`, `RawBlur => palette.window_backdrop_raw_blur` (`WINDOW_BACKDROP_RAW_BLUR_ALPHA = 0.76`, `#141418 @ 0.76`), and `Opaque => palette.window_backdrop` (`#141418 @ 1.0`). `DesktopApp` resolves the effective mode from `config.frosted_backdrop`, `host.window_backdrop_mode()`, and `renderer.supports_translucent_surface()`, downgrading cleanly to `Opaque` under RDP, disabled OS transparency, macOS Reduce Transparency, unsupported Wayland/Vulkan, or Headless. Window focus loss (`WM_KILLFOCUS` / inactive window) preserves active frosted glass.
- **Zero-Kawase Docked Panes (`SurfaceRole::GlassPanel`)**: Docked panes render in a single batched `EffectQuad` pass (`rgba(22, 22, 28, 0.54)` + `1px border_glass_rim`, interior SDF fast-skip in `quad` shaders) with `backdrop_blur = 0.0` (0 Kawase passes, 0 offscreen copies, 0 extra quads, 0 damage-rect expansion, 100% partial-scissor preservation).
- **Dual-Source Blending Overlays (`P_BD_COMP`)**: `OverlaySurfaceRole::GlassFloating` (`32px` Dual-Kawase, `rgba(26, 26, 33, 0.80)`) and `OverlaySurfaceRole::GlassModal` (`36px` Dual-Kawase, `rgba(24, 24, 31, 0.86)`) composite blurred in-app content via Dual-Source Blending (`color0 = float4(rgb_premul, sa) * mask`, `color1 = float4(0, 0, 0, mask)`, `Src = ONE`, `Dst = INV_SRC1_ALPHA`, premultiplied-safe dithering `rgb <= sa`) so rounded AA corners and underlying transparent/translucent canvas alpha are preserved without double-alpha compounding or dark halos.

---

## 3. Three-Tier `TerminalPalette` Tokens

### 3.1 Tier 1 & 2: Glass-Native Surfaces, Veils, Rims, Dividers & Shadows

Because Kytrix composites in premultiplied linear RGB (`Color::to_premul_linear`), translucent `WHITE @ α` and smoked dark-glass fills are calibrated in linear space so every surface layer stays cohesive across both pure-white and pure-black behind-window backdrops while meeting dual-bound WCAG AA / APCA targets:

| Token | Value (Linear Alpha / Hex) | Usage |
| --- | --- | --- |
| `window_backdrop` | `#141418` | Opaque fallback window background & clear color (Headless / degraded OS / Reduce Transparency) |
| `window_backdrop_raw_blur` | `rgba(20, 20, 24, 0.76)` (`WINDOW_BACKDROP_RAW_BLUR_ALPHA = 0.76`) | Compensated dark clear tint over raw untinted compositor blur (Linux Wayland `RawBlur`) |
| `glass_panel` | `rgba(22, 22, 28, 0.54)` | Docked workspace panes (paired with `1px border_glass_rim` inside `SurfaceRole::GlassPanel`) |
| `chrome_well` | `rgba(10, 10, 14, 0.28)` | Subtractive recessed smoked dark-glass rest fill for translucent shell inputs (`SurfaceRole::ChromeWell`) |
| `chrome_well_hover` | `rgba(10, 10, 14, 0.36)` | Subtractive hover fill for `SurfaceRole::ChromeWell` |
| `section_card` | `WHITE @ 0.008` | Borderless grouped settings/sub-section cards & `RadioCard` rest |
| `input_well` | `WHITE @ 0.012` | Borderless frosted-glass in-panel input field & `SegmentedControl` track rest |
| `input_hover` | `WHITE @ 0.022` | Lifted frosted-glass in-panel input field hover (no border) |
| `control` | `WHITE @ 0.016` | Default frosted-glass control fill (`Button(Default)`, `Select`/`Combobox` trigger, active `TabBar`, `Badge(Neutral)`, `Kbd`) |
| `control_hover` | `WHITE @ 0.030` | Hovered frosted-glass control fill; also `SegmentedControl` sliding capsule and unchecked `Switch`/`Checkbox`/`Radio` rest |
| `control_press` | `WHITE @ 0.009` | Pressed luminous-attenuation frosted fill (lower luminance than `control`, zero black mud, zero press scale) |
| `control_elevated` | `WHITE @ 0.044` | Elevated hover fill for unchecked `Switch`/`Checkbox`/`Radio` micro-controls |
| `glass_floating` | `rgba(26, 26, 33, 0.80)` | Popovers, menus, selects, hover cards, tooltips, floating HUDs (paired with `1px border_glass_rim_floating` in `OverlaySurfaceRole::GlassFloating` / `Tooltip`) |
| `glass_modal` | `rgba(24, 24, 31, 0.86)` | `ModalShell` & `ConfirmDialog` (paired with `1px border_glass_rim_floating`) |
| `scrim` | `rgba(8, 8, 11, 0.56)` | Modal backdrop dimmer |
| `hover_veil` | `WHITE @ 0.018` | Transparent `FlatRow`, `Button(Ghost)`, `MenuItem`, and inactive tab hover fill |
| `active_veil` | `WHITE @ 0.009` | Transparent `FlatRow`, `Button(Ghost)`, `MenuItem`, and inactive tab pressed attenuation fill |
| `border_glass_rim` | `WHITE @ 0.032` | `crates/ui`-only `1px` specular glass rim for `SurfaceRole::GlassPanel` & `SurfaceRole::ChromeWell` (banned in upper crates) |
| `border_glass_rim_floating` | `WHITE @ 0.048` | `crates/ui`-only `1px` elevated specular glass rim for `GlassFloating`, `GlassModal`, and `Tooltip` (banned in upper crates) |
| `divider` | `WHITE @ 0.05` | `1px` structural horizontal/vertical `Separator` |
| `grid_line` | `WHITE @ 0.035` | Chart/table hairline grid |
| `shadow_floating` | `(0, 12)`, blur `28px`, spread `-2px`, `BLACK @ 0.68` | Floating overlays & floating HUD cards |
| `shadow_modal` | `(0, 18)`, blur `42px`, spread `-4px`, `BLACK @ 0.78` | Modals & dialogs |
| `shadow_tooltip` | `(0, 6)`, blur `16px`, spread `-2px`, `BLACK @ 0.56` | Tooltips & compact chart HUD pills |

Obsolete opaque/decorative-border and legacy frosted tokens (`control_subtle`, `border_subtle`, `border_default`, `border_glass_rim_strong`, `success_border`, `warning_border`, `danger_border`, `info_border`, `market_up_border`, `market_down_border`, `CANVAS_FROSTED_ALPHA`, `canvas_frosted`, `frosted_backdrop_active`, `set_frosted_backdrop_active`, `chart_canvas`) are permanently deleted. Outside `crates/ui`'s macro glass rims, functional strokes remain strictly limited to structural `Separator` (`divider`), `grid_line`, input `:focus-within`/`invalid` strokes, keyboard `:focus-visible` rings, active drag/drop pane highlights (`accent_border`), `TabBar` underline indicators, and photo-overlay `media_badge_border`.

### 3.2 Tier 3: Calibrated Warm-Titanium Text Hierarchy & Accent

| Token | Value | Role |
| --- | --- | --- |
| `text_primary` | `#F6F4EF` | Primary headings, active labels, key figures (`>= 10.5:1` on `GlassPanel`, `>= 7.7:1` on pure-white `WindowBackdrop` ceiling) |
| `text_secondary` | `#C8C5BE` | Body copy, inactive tab labels, icons (`>= 6.8:1` on `GlassPanel`, `>= 4.9:1` on pure-white `WindowBackdrop` ceiling) |
| `text_muted` | `#A3A09A` | Placeholders, metadata, timestamps, scrollbar rest thumb (`>= 4.5:1` WCAG AA on `GlassPanel`) |
| `text_dim` | `#76736E` | Disabled text, subtle axis ticks |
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

**Hard Architectural Boundary**: System operational status (`success`, `warning`, `danger`, `info`) MUST NEVER flip when the user switches `MarketColorScheme` between `International` (green up / red down) and `Asia` (red up / green down). Semantic buttons (`Buy`, `Sell`, `Success`, `Danger`), `Badge`, and `AlertBanner` are borderless translucent colored glass (`*_soft` rest `@ 0.045` linear so every badge clears `>= 4.5:1` WCAG AA even over `#464646` Windows white-ceiling and Linux `RawBlur 0.76` glass; interactive button hover `@ 0.11`, press `@ 0.035`).

| Category | Token | Hex / Derivation | Allowed Usage |
| --- | --- | --- | --- |
| **System State (Constant)** | `success` / `success_soft` | `#42D696` / `@ 0.045` | Connected WebSocket, healthy venue, saved/verified state, `ProgressBar` success, `AlertBanner` success, `BadgeTone::Success`, `ButtonTone::Success` |
| **System State (Constant)** | `warning` / `warning_soft` | `#ECB054` / `@ 0.045` | Degraded latency, stale cache, non-destructive caution |
| **System State (Constant)** | `danger` / `danger_soft` | `#FC929B` / `@ 0.045` | Validation errors, connection failures, destructive actions, `ProgressBar` danger |
| **System State (Constant)** | `info` / `info_soft` | `#90BAEE` / `@ 0.045` | Informational notices, updates, neutral callouts |
| **Market Direction (`MarketColorScheme`)** | `market_up` / `market_up_soft` | `International`: `#42D696`; `Asia`: `#FC929B` (`@ 0.045`) | Price gain, positive PnL, bid side, bullish candlestick, `ButtonTone::Buy`, `BadgeTone::Up` |
| **Market Direction (`MarketColorScheme`)** | `market_down` / `market_down_soft` | `International`: `#FC929B`; `Asia`: `#42D696` (`@ 0.045`) | Price drop, negative PnL, ask side, bearish candlestick, `ButtonTone::Sell`, `BadgeTone::Down` |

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
- **`sentiment_scale: [Color; 5]`**: `[danger (#FC929B), #E58E5C, warning (#ECB054), #74C69D, success (#42D696)]` (5-step Fear-to-Greed scale).
- **`severity_scale: [Color; 4]`**: `[info (#90BAEE), warning (#ECB054), #E5805B, danger (#FC929B)]` (4-step intensity/alert scale).
- **`chart_contrast_ink: Color`**: `#101216` decoupled opaque dark ink strictly for high-luminance chart tag foregrounds and hover dimming masks (`cargo xtask audit` forbids passing `chart_contrast_ink` to `.with_background(...)` in `crates/widgets/*`; all chart plots — `candlestick`, `prediction_market`, `market_indices` — stay transparent over `GlassPanel`, and `chart_canvas` is permanently deleted).
- **`media_badge_bg: Color` / `media_badge_border: Color`**: `rgba(16, 18, 22, 0.82)` and `WHITE @ 0.14` dark translucent media overlay badge tokens for `x` and media cards.
