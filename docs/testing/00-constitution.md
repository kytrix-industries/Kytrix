# Kytrix Testing & Quality Constitution

## 1. Philosophy & Scope

Kytrix is a **latency-critical, multi-platform desktop financial terminal** running natively on Windows 11 (Win32 + D3D12), macOS 14+ (AppKit + Metal), and Linux (Wayland + Vulkan). Testing, coverage, static auditing, and performance regression gates are architectural invariants rather than optional afterthoughts.

This constitution governs **every crate, test binary, benchmark, `xtask` orchestrator rule, Cargo profile, and CI workflow** across all 49 workspace crates (L0, L-Platform, L1–L5):

- **L0 Foundation (`crates/foundation/*`, 5 crates)**: `audio`, `config`, `i18n`, `i18n_locales`, `transport` (zero OS SDK dependencies, zero `*_ffi.rs`; `config` delegates to `platform_keyring`, `transport` delegates to `platform_proxy`, `audio` delegates to `platform_audio`).
- **L-Platform OS Abstraction & Native Backends (`crates/platform/*`, 8 zero-feature leaf crates)**:
  - 6 thin OS capability crates (`platform_keyring`, `platform_proxy`, `platform_process`, `platform_clipboard`, `platform_font`, `platform_audio`; capability trait + `#[cfg(target_os = "...")]` OS modules, exempted from Scheme A coverage).
  - 2 heavy OS crates (`platform_desktop_window`, `platform_desktop_render`; explicit per-OS modules + zero-copy data contracts, covered by Scheme A).
- **L1 Data & Protocols (`crates/data/*`, 12 crates)**: `data_core`, `market_model`, `kytrix_model`, `market_runtime`, `download`, `kytrix_client`, `venue_{binance,okx,hyperliquid,kalshi,longbridge,polymarket}`.
- **L2 UI Engine (`crates/ui`, 1 crate)**: Core math/color/theme (`SurfaceRole` + `ControlSurfaceRole` + `OverlaySurfaceRole`, `WindowBackdropMode`), layout, reactive DOM, scene/damage, text/IME (`parley` + `platform_font`), capability-gated `ui::canvas` (`CanvasCapability`), `ui::context`, `ui::format`, domain-neutral `ui::controls` (atomic controls, `VirtualList`, `CardGrid`, `Table`/`SimpleTable`, `controls/plot/*`, `Treemap`, `ArcGauge`, `Sparkline`, `RangeBar`, `StackedBarGlyph`), `ui::headless`, `ui::perf`, and pure-Rust bridges delegating OS primitives, windowing, and GPU backends (Win32/D3D12, AppKit/Metal, Wayland/Vulkan) to `crates/platform/*` (zero OS SDK dependencies, zero `*_ffi.rs`; legacy `ui::kit` and `ui::finance` permanently deleted).
- **L3 Workspace & Domain Widgets (`crates/widget`, `crates/widget_registry`, `crates/widgets/*`, 18 crates)**: Pane tree, tab strip, follow groups, `widget::headless::WidgetHarness`, and all 16 perf-gated financial widgets.
- **L4 Desktop Shell (`crates/kytrix`, 1 crate)**: `TitleBar`, `StatusBar`, `ToastHost`, workspace/connection-center popovers, unified `SplitPicker` instrument selector, stacked credentials modal, settings, and updater.
- **L5 Local AI & Quality Infrastructure (`crates/ai/*`, `crates/testing/*`, `xtask`, 4 crates)**: `llama_sys`, `local_ai`, `venue_live_tests` (live exchange protocol verification runner), and `xtask` quality orchestrator.

---

## 2. The 10 Constitutional Iron Laws

| # | Iron Law | Constitutional Mandate | Automated Enforcer |
| --- | --- | --- | --- |
| 1 | **Zero Test Features** | Zero test-only Cargo features (enforced by `BANNED_TEST_FEATURES` in `xtask/src/audit.rs`) and zero self dev-dependencies enabling features anywhere in the workspace. Test helpers are either unconditional modules (`kytrix_model::memory`, `market_model::memory`, `widget::headless`) or private `#[cfg(test)]` modules (`kytrix_client::fake_server_tests`). | `cargo xtask audit` (`workspace-no-test-features`) |
| 2 | **Zero Production Test Code** | Zero `pub fn verify_*` test functions in production `src/` files and zero inline `mod tests { ... }` blocks or `#![cfg(...test...)]` in production files. White-box unit tests live in out-of-line `src/**/_tests.rs` files (`#[cfg(test)] mod *_tests;`). `crates/ui/src/headless.rs` contains strictly the pure headless engine + `HostIsolationGuard`, and `crates/ui/src/perf.rs` holds `PerfSuite` + platform probes. | `cargo xtask audit` (`no-prod-verify-fns`, `src-test-module-hygiene`), `clippy::inline_modules` |
| 3 | **Humble FFI Shell (`*_ffi.rs`)** | Unmockable OS/hardware boundary calls live exclusively in thin `*_ffi.rs` files under the single allowlisted path prefix (`crates/platform/desktop_window/src/`: `windows/window_ffi.rs`, `macos/window_ffi.rs`), each `<= 150` non-empty lines. All upper crates have zero `*_ffi.rs` and zero OS SDK dependencies (`os-sdk-boundary`), and all parsing, state transitions, validation, and error mapping stay outside `*_ffi.rs` under full coverage. | `cargo xtask audit` (`ffi-shell-bounds`, `os-sdk-boundary`), `cargo xtask coverage` |
| 4 | **Scheme A High-Watermark Coverage** | All 20 L0/L1/L2/L-Platform baseline crates (`foundation` 5 + `data` 12 + `ui` 1 + `platform_desktop_window` 1 + `platform_desktop_render` 1) must pass Scheme A thresholds on every host platform: **Crate Lines `>= 95.00%`**, **Crate Regions `>= 90.00%`**, and **every measured file Lines `>= 90.00%`** (excluding `*_tests.rs`, `tests.rs`, and `*_ffi.rs`). The 6 thin OS capability crates (`platform_keyring`, `platform_proxy`, `platform_process`, `platform_clipboard`, `platform_font`, `platform_audio`) are exempted from Scheme A coverage. Mechanical `Functions = 100%` and `clone_val` / `format!("{:?}")` coverage padding are abolished. | `cargo xtask coverage` |
| 5 | **Single Integration Entry** | Each crate has at most **1** regular integration test binary (`tests/integration/main.rs` or `tests/integration.rs`), consolidating the workspace to 26 integration binaries. Only `[[test]]` with `harness = false` (`crates/ui/tests/desktop_platform.rs`, `crates/platform/desktop_window/tests/desktop_platform.rs`) and files declaring `#[global_allocator]` (`crates/foundation/i18n/tests/zero_alloc.rs`, `crates/foundation/transport/tests/rtt_zero_alloc.rs`, `crates/foundation/audio/tests/zero_alloc.rs`) are exempted. | `cargo xtask audit` (`single-integration-entry`) |
| 6 | **Separation of Invariants vs Latency** | All **477 zero-jitter structural invariants** (draw-call & `CanvasBatch` coalescing bounds, 2D frozen table hit-test & `O(1)` horizontal track, recycled row-slot zero focus hijack, plot intra-bucket/cross-bucket hover bounds, idle-frame zero redraw, zero node churn, zero layout/paint on motion-only frames, 1px glass-rim zero-extra-quad and subtractive `ChromeWell` motion invariants, arena/VRAM bounds) run deterministically in `cargo test` (`tests/integration/perf_invariants.rs` + `macos_metal.rs`/`metal_tests.rs`), backed by `thread_local!` render counters. All **467 Windows / 476 3-OS latency metrics** run in 35 `[[bench]] name = "perf_gate" harness = false` targets (19 sharing `ui::perf::PerfSuite` plus 16 pure-Rust L0/L1 suites emitting `backend = "none"` / `"cpu"`). Every interactive `*_frame_us` benchmark must step the full render pipeline (`step_window()` / `pump_frame()`) and assert genuine work (`did_paint` or `motion_only_update`). | `cargo test --workspace`, `cargo xtask perf-gate` |
| 7 | **Dual-Profile Performance Gate** | `[profile.perf-gate]` (`inherits = "release"`, `lto = "thin"`, `codegen-units = 16`, `strip = false`) drives fast local/PR latency gating; `[profile.release]` (`lto = "fat"`, `opt-level = 3`, `codegen-units = 1`, `panic = "abort"`, `strip = "debuginfo"`) remains untouched and runs via `--profile release` on nightly/manual checks. Cross-profile baseline comparison is forbidden; default regression threshold is `5.0%` paired with a **tiered minimum delta floor** (`5.0 µs` for `baseline_us >= 50.0 µs`; `(baseline_us * 0.10).max(0.25)` µs for `baseline_us < 50.0 µs`), 7-round trimmed confidence-interval non-overlap (`KYTRIX_PERF_ROUNDS=7` in baseline mode), and single-package confirmation re-run. Interactive frame redlines must stay strictly below `16,667 µs` (60Hz), and Windows D3D12 GPU shader/blur execution is gated via hardware `D3D12_QUERY_HEAP_TYPE_TIMESTAMP` readback (`last_gpu_time_us`, `win32_frosted_overlay_gpu_time_us`). | `Cargo.toml`, `cargo xtask perf-gate` |
| 8 | **Property Testing & Fault Injection** | Core math, parsers, codecs, decimal/timestamp arithmetic, capability bitmaps, UTF-8/grapheme editing, orderbook delta/gap resync, and proxy/URL rules require `proptest` invariants. Network, auth, download, keyring, clipboard, and desktop host paths must be covered via deterministic in-memory or loopback HTTP/WS fault-injection matrices (`HostIsolationGuard`, `InMemorySecretStore`, `InMemoryKytrixHub`, `InMemoryMarketHub`) with zero host side effects. | `cargo test --workspace`, `cargo xtask coverage` |
| 9 | **Zero Comments & 24-Check Static Audit** | Zero comments (`//`, `/* */`, `///`, `//!`) in any `.rs`, `.metal`, or Linux GLSL (`.glsl`, `.vert`, `.frag`) shader file (excluding external submodules `llama.cpp` and `phosphor-icons`). All 24 `cargo xtask audit` checks (including `os-sdk-boundary`, `ui-and-platform-no-features`, `font-pipeline-invariants`, `linux-vulkan-invariants`, `kytrix-protocol-alignment`, `audio-pipeline-invariants`, `frosted-backdrop-invariants`, `data-hot-parser-invariants`, `foundation-data-hygiene-invariants`, `ban-legacy-canvas-backdrop`, `macos-metal-entry-parity`, `ban-deleted-ui-namespaces`, and `ban-upper-duplicated-primitives`) operate with **zero allowlist entries**. | `cargo xtask audit` |
| 10 | **Zero-Bypass Iron Law** | Never add `#[allow(...)]`, `#[ignore]`, loosen `--max-regression-pct`, skip bench compilation, fabricate coverage padding, or weaken assertions to pass a gate. Under macOS, test execution runs single-threaded (`--test-threads=1`) for deterministic GPU/AppKit behavior. | All `cargo xtask` & CI gates |

### 2.1 Humble FFI Shell Registry (`*_ffi.rs`)

Only the following single directory prefix may contain `*_ffi.rs` files, each strictly capped at `<= 150` non-empty lines:

- `crates/platform/desktop_window/src/` (`windows/window_ffi.rs`, `macos/window_ffi.rs`)

Every `*_ffi.rs` file must contain **only** direct OS/FFI handle calls and minimal type marshaling. Validation, error mapping, fallback selection, and state management belong in the parent Rust module so `xtask coverage` instruments and verifies 100% of business logic. All upper crates (`foundation/*`, `ui`, `kytrix`) contain zero `*_ffi.rs` files and zero OS SDK dependencies.

### 2.2 Headless Test & Memory Support Boundaries

- **`crates/data/kytrix_model::memory`**: Unconditional `InMemoryKytrixHub` + `InMemoryKytrixState` implementing `KytrixAuthService`, `KytrixDataSource`, and `MediaStore`.
- **`crates/data/market_model::memory`**: Unconditional `InMemoryMarketHub` + `InMemoryMarketState` implementing `VenueDirectory`, `CatalogReader`, `MarketDataSource`, and `HyperliquidWalletSource`.
- **`crates/widget::headless`**: Unconditional `WidgetHarness::{for_widget, for_canvas_widget, for_workspace, for_workspace_with_registry}` taking explicit `catalog: Arc<i18n::catalog::I18n>`, plus `HostSpy` and `assertions::run_standard_ui_gates()`.
- **`crates/ui::headless`**: Pure deterministic headless rendering engine (`HeadlessApp`, `HeadlessBackend`, `RgbaImage`, `SceneSnapshot` including `quad_batches`/`micro_canvas_batches`, `ImeSnapshot`, `DomDumpNode`, `HeadlessApp::canvas_capability()`, GPU timestamp readback via `last_gpu_time_us` / `flush_gpu_and_read_time_us`) and `HostIsolationGuard`. Zero `verify_*` test functions.
- **`crates/ui::perf`**: Shared `PerfSuite`, `PerfMetric`, `PerfReport`, `KYTRIX_PERF_ROUNDS` in-process sampling, `PERF_GATE_JSON:` serializer, 3 cross-platform batched internal probes (`bench_scrollbar_sync_noop_us`, `bench_scrollbar_sync_scroll_us`, `bench_theme_backdrop_resolve_1000_us`), and 10 OS-gated internal probes (`bench_pso_library_load_all_us`, `bench_win32_frosted_resize_within_cap_us`, `bench_win32_srgb_premul_resolve_partial_scissor_us`, `bench_modal_wm_size_nonblocking_us`, `bench_win32_dark_glass_profile_switch_us`, `bench_metal_warm_binary_archive_init_us`, `bench_metal_first_frame_with_readback_us`, `bench_mac_fonts_targeted_load_us`, `bench_vulkan_warm_pipeline_cache_init_us`, `bench_vulkan_first_frame_with_readback_us`, delegating to `platform_desktop_render`, `platform_desktop_window`, and `platform_font`).

---

## 3. L0–L5 49-Crate Test, Coverage & Performance Matrix

| Layer | Crate (`49` total) | Unit Tests (`src/`) | Integration Tests (`tests/` — `26` bins) | Perf Benches (`[[bench]]`) | Coverage Gate | Invariants / Metrics |
| --- | --- | --- | --- | --- | --- | --- |
| **L0** | `audio` | `src/audio_tests.rs` | `tests/zero_alloc.rs` (`#[global_allocator]`) | `benches/perf_gate.rs` | Scheme A (`foundation`) | Zero heap alloc (`play_cue`/`RtMixer`) + `proptest` · **7** latency metrics |
| **L0** | `config` | `src/config_tests.rs` | `—` | `—` | Scheme A (`foundation`) | `proptest` + `InMemorySecretStore` / `MockKeyringBackend` |
| **L0** | `i18n` | `src/i18n_tests.rs` | `tests/zero_alloc.rs` (`#[global_allocator]`) | `—` | Scheme A (`foundation`) | Zero heap alloc + `proptest` format |
| **L0** | `i18n_locales` | `—` | `tests/locale_parity.rs` | `—` | Scheme A (`foundation`) | En/Zh key & placeholder parity |
| **L0** | `transport` | `src/transport_tests.rs` | `tests/rtt_zero_alloc.rs` (`#[global_allocator]`) | `—` | Scheme A (`foundation`) | `proptest` proxy/bypass + loopback HTTP/TLS |
| **L-Platform** | `platform_audio` | `src/audio_tests.rs` | `—` | `—` | `—` (thin OS crate) | `MemoryAudioBackend`, WASAPI/CoreAudio/PipeWire+ALSA |
| **L-Platform** | `platform_keyring` | `src/keyring_tests.rs` | `—` | `—` | `—` (thin OS crate) | Error & result mapping (no host keychain touches) |
| **L-Platform** | `platform_proxy` | `src/proxy_tests.rs` | `—` | `—` | `—` (thin OS crate) | WinHttp config & env key unit tests |
| **L-Platform** | `platform_process` | `src/process_tests.rs` | `—` | `—` | `—` (thin OS crate) | External URL validation & command mapping |
| **L-Platform** | `platform_clipboard` | `src/clipboard_tests.rs` | `—` | `—` | `—` (thin OS crate) | `MemoryClipboard` & UTF-16/pasteboard unit tests |
| **L-Platform** | `platform_font` | `src/font_tests.rs` | `—` | `—` | `—` (thin OS crate) | DirectWrite/CoreText core family resolution |
| **L-Platform** | `platform_desktop_window` | `src/window_tests.rs`, `src/windows/win32_tests.rs`, `src/macos/macos_tests.rs`, `src/linux/linux_tests.rs` | `tests/desktop_platform.rs` (`harness = false`) | `—` | Scheme A (`platform`) | Native Win32/AppKit/Wayland windowing, IME, A11y, stealth |
| **L-Platform** | `platform_desktop_render` | `src/packet_tests.rs`, `src/render_tests.rs`, `src/windows/d3d12_tests.rs`, `src/macos/metal_tests.rs`, `src/linux/vulkan_tests.rs` | `—` | `—` | Scheme A (`platform`) | D3D12+DComp (with `D3D12_QUERY_HEAP_TYPE_TIMESTAMP` GPU timing), Metal (`RGBA16Float`), Vulkan (`ash`) backends & 16 DXIL / 15 SPIR-V shaders |
| **L1** | `data_core` | `src/data_core_tests.rs` | `—` | `—` | Scheme A (`data`) | `proptest` `Decimal`, `UnixMillis`, addresses |
| **L1** | `download` | `src/download_tests.rs` | `—` | `—` | Scheme A (`data`) | Loopback Range/SHA-256/429/5xx/cancel |
| **L1** | `kytrix_client` | `src/{fake_server,auth,codec,endpoints,media,publish,replay_cache,wire,wire_golden,ws_client}_tests.rs` | `—` | `benches/perf_gate.rs` | Scheme A (`data`) | PKCE/DPoP/WS/Media/publish/wire mock server · **18** latency metrics (incl. `kytrix_wire_decode_fear_and_greed_dual_market_us`, `kytrix_wire_decode_wallet_transfer_{eth,sol}_us`, `kytrix_wire_decode_market_indices_catalog_256_us`, `kytrix_wire_decode_market_index_intraday_240_us`, `kytrix_wire_decode_session_state_6_identities_us`, `kytrix_wire_encode_resolve_x_handle_us`, `kytrix_wire_decode_x_resolved_profile_us`, and `kytrix_wire_decode_x_selections_200_us`) |
| **L1** | `kytrix_model` | `src/kytrix_model_tests.rs` | `—` | `—` | Scheme A (`data`) | Session/entitlements + `InMemoryKytrixHub` |
| **L1** | `market_model` | `src/market_model_tests.rs` | `—` | `—` | Scheme A (`data`) | `CapabilitySet` `proptest` + `InMemoryMarketHub` |
| **L1** | `market_runtime` | `src/market_runtime_tests.rs` | `—` | `—` | Scheme A (`data`) | Singleflight, `ArcSwap`, orderbook `proptest` |
| **L1** | `venue_binance` | `src/binance_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS codec, auth, resync, fault matrix |
| **L1** | `venue_hyperliquid` | `src/hyperliquid_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS, wallet, prediction, rate limit |
| **L1** | `venue_kalshi` | `src/kalshi_tests.rs` | `—` | `—` | Scheme A (`data`) | RSA-PSS signer, PEM normalizer, fixed-point DTO, reciprocal book, fault matrix |
| **L1** | `venue_longbridge` | `src/longbridge_tests.rs` | `—` | `—` | Scheme A (`data`) | Auth, protobuf codec, candle synth |
| **L1** | `venue_okx` | `src/okx_tests.rs` | `—` | `—` | Scheme A (`data`) | REST/WS parser, auth, depth/gap resync |
| **L1** | `venue_polymarket` | `src/polymarket_tests.rs` | `—` | `—` | Scheme A (`data`) | CLOB/categories/WS adapter fault matrix |
| **L2** | `ui` | `src/{core,window,platform,render,perf,context,format}_tests.rs`, `src/internal/*_tests.rs`, `src/controls/**/_tests.rs` | `tests/integration/main.rs` (`12` mods incl. `controls_viz.rs`, `macos_metal.rs`), `tests/desktop_platform.rs` (`harness = false`) | `benches/perf_gate.rs`, `benches/ui_benchmarks.rs` | Scheme A (`ui`) | **59** invariants / **53** latency metrics (`44` Win / `45` macOS / `40` Linux) |
| **L3** | `widget` | `—` | `tests/integration/main.rs` (`7` mods) | `benches/perf_gate.rs` | `—` | **21** invariants / **9** latency metrics |
| **L3** | `widget_registry` | `—` | `tests/integration/main.rs` | `—` | `—` | Catalog, config serde, gallery headless |
| **L3** | `widget_candlestick` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/candlestick_benchmarks.rs` | `—` | **17** invariants / **10** latency metrics |
| **L3** | `widget_order_book` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/order_book_benchmarks.rs` | `—` | **9** invariants / **10** latency metrics |
| **L3** | `widget_market_trades` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/market_trades_benchmarks.rs` | `—` | **10** invariants / **5** latency metrics |
| **L3** | `widget_watchlist` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/watchlist_benchmarks.rs` | `—` | **28** invariants / **9** latency metrics |
| **L3** | `widget_liquidations` | `src/{config,engine,symbol_picker}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/liquidations_benchmarks.rs` | `—` | **24** invariants / **14** latency metrics |
| **L3** | `widget_perpetual_metrics` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs`, `benches/perpetual_metrics_benchmarks.rs` | `—` | **9** invariants / **8** latency metrics |
| **L3** | `widget_market_heatmap` | `src/us_universe_tests.rs` | `tests/integration/main.rs` (`4` mods) | `benches/perf_gate.rs`, `benches/market_heatmap_benchmarks.rs` | `—` | **14** invariants / **10** latency metrics |
| **L3** | `widget_crypto_etf` | `—` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs` | `—` | **22** invariants / **19** latency metrics |
| **L3** | `widget_crypto_wallets` | `src/{address,alerts,config,engine,explorer,flash,format,sound,view}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs` | `—` | **24** invariants / **14** latency metrics |
| **L3** | `widget_economic_calendar` | `src/{alerts,chart,clock,config,countries,engine,flash,format,service,sound,view}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs` | `—` | **39** invariants / **24** latency metrics |
| **L3** | `widget_fear_and_greed` | `src/{analytics,config,model,scene,service,viewport}_tests.rs` | `tests/integration/main.rs` (`4` mods) | `benches/perf_gate.rs` | `—` | **21** zero-churn invariants / **14** latency metrics |
| **L3** | `widget_hyperliquid_wallet` | `src/{address_book,alerts,analytics,clock,config,coordinator,engine,flash,format,model,scene,sound,viewport}_tests.rs` | `tests/integration/main.rs` (`5` mods) | `benches/perf_gate.rs` | `—` | **27** invariants / **18** latency metrics |
| **L3** | `widget_market_indices` | `src/{clock,config,engine,flash,format,model,scene,service,widget}_tests.rs` | `tests/integration/main.rs` (`4` mods) | `benches/perf_gate.rs` | `—` | **44** invariants / **12** latency metrics |
| **L3** | `widget_news` | `src/{alerts,clock,config,engine,flash,service,sound,text,toolbar,translation}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs` | `—` | **25** invariants / **19** latency metrics |
| **L3** | `widget_prediction_market` | `src/{clock,config,distribution,math,quant,scanner,scene,service,store,viewport}_tests.rs` | `tests/integration/main.rs` (`5` mods) | `benches/perf_gate.rs` | `—` | **43** zero-churn invariants / **32** latency metrics (incl. `pm_detail_splitter_drag_book_sync_frame_us`, `pm_brand_loader_enter_exit_transition_frame_us`) |
| **L3** | `widget_x_feed` | `src/{alerts,clock,config,engine,flash,media,service,sound,translate}_tests.rs` | `tests/integration/main.rs` (`3` mods) | `benches/perf_gate.rs` | `—` | **28** invariants / **15** latency metrics |
| **L4** | `kytrix` | `src/brand_tests.rs`, `src/chrome/titlebar_tests.rs` | `tests/integration/main.rs` (`8` test mods + `harness`) | `benches/perf_gate.rs` | `—` | **13** invariants / **31** latency metrics |
| **L5** | `llama_sys` | `—` | `—` | `—` | `—` | C/FFI bindgen sys crate |
| **L5** | `local_ai` | `src/local_ai_tests.rs` | `—` | `—` | `—` | Translation pipeline, cache, errors |
| **L5** | `venue_live_tests` | `src/runner_tests.rs` | `—` | `—` | `—` | Live exchange protocol verification runner (6 venues: 4 public mandatory + 2 env-credential optional; offline `cargo test`, driven by `cargo xtask live-venue`) |
| **L5** | `xtask` | `src/{workspace,audit,coverage,live_venue,perf_gate,verify,bump,dxil,spv}_tests.rs` | `—` | `—` | `—` | Quality orchestrator self-tests |

**Workspace Totals**: **49** crates · **20** Scheme A coverage crates · **26** integration test binaries · **35** `perf_gate` benchmark packages · **477** structural invariants (`cargo test`) · **467** Windows (**476** 3-OS) latency metrics (`cargo xtask perf-gate`).

---

## 4. Cargo Profiles, `xtask` CLI & Audit Rules

### 4.1 Workspace Cargo Profiles (`Cargo.toml`)

```toml
[profile.dev.package."*"]
opt-level = 2
debug = 0

[profile.perf-gate]
inherits = "release"
lto = "thin"
codegen-units = 16
strip = false

[profile.release]
lto = "fat"
opt-level = 3
codegen-units = 1
panic = "abort"
strip = "debuginfo"
```

### 4.2 `xtask` Subcommand Contracts

| Command | Flags & Scope | Purpose |
| --- | --- | --- |
| `cargo xtask audit` | Zero flags | Executes all 24 zero-allowlist static checks across the workspace. |
| `cargo xtask coverage` | `[--group foundation\|data\|ui\|platform \| --crate <name> \| --changed [--base <ref>]]` | Single parallel `cargo test --no-run` + direct binary execution + Scheme A thresholds (`>= 95%` crate lines, `>= 90%` crate regions, `>= 90%` file lines). |
| `cargo xtask live-venue` | `[--changed [--base <ref>] \| --all \| --venue <name>...] [--retries <n>] [--dry-run]` | Dependency-closure change-triggered (default `--changed`) live exchange protocol gate invoking `cargo run --package venue_live_tests -- --venues <csv> --retries <n>` across `{binance, okx, hyperliquid, polymarket, kalshi, longbridge}`. Computes normal+build `internal_deps` and `external_deps` per `venue_*` via `cargo metadata --format-version 1`, diffs `Cargo.lock` and root `Cargo.toml` keys cleanly, skips with `[SKIP]` when unaffected, retries transient network errors up to `--retries` (default `2`), and fails fast with zero retries on protocol/request/invariant errors. |
| `cargo xtask perf-gate` | `[--profile perf-gate\|release] [--package <pkg>]... [--changed [--base <ref>]] [--rounds <n>] [--baseline <path>] [--save-baseline <path>] [--max-regression-pct <pct>]` | Single parallel `cargo bench --no-run` for `perf_gate` targets + single-process per-package `KYTRIX_PERF_ROUNDS` sampling (`7` rounds by default in baseline mode) + redline & tiered-floor (`5.0 µs` for `>= 50 µs`, `(base * 0.10).max(0.25)` µs for `< 50 µs`) CI-separated baseline regression gate. |
| `cargo xtask verify` | `[--fast] [--baseline <path>] [--full-perf] [--base <ref>] [--skip-dxil] [--skip-spv] [--skip-live-venue]` | Orchestrates `fmt` -> `audit` -> `clippy` -> `test` -> `coverage` -> `perf-gate` -> `verify-dxil` (Windows) / `verify-spv` (Linux) -> `live-venue --changed`. |
| `cargo xtask verify-dxil` | Zero flags (Windows) | Recompiles all 16 D3D12 HLSL entry points (including `fs_srgb_premul_resolve`) in `crates/platform/desktop_render/src/windows/shaders/` via `dxc.exe` and compares byte-for-byte against committed `.dxil` binaries. |
| `cargo xtask verify-spv` | Zero flags (Linux) | Recompiles all 15 Vulkan GLSL shaders in `crates/platform/desktop_render/src/linux/shaders/` via `glslangValidator -V`, validates both compiled and committed `.spv` binaries via `spirv-val --target-env vulkan1.3`, verifies SPIR-V magic/execution-model/entry-point parity, and checks byte-for-byte equality when the generator version word matches. |
| `cargo xtask bump-version` | `<major\|minor\|patch>` | Updates workspace/packager versions and scaffolds `release_notes/vX.Y.Z/`. |

### 4.3 The 24 `cargo xtask audit` Checks (Zero Allowlist)

1. `upper-tokens`: Forbids bare `Color::*`, bare font overrides, bare `px(...)` radii, `Density`/`UiDensity`, `mono_ts`, `*hover_card*.rs`, deleted popup APIs, `always_visible`/`always_show_scrollbar`/`scrollbar_width`, deleted `PredictionEventDialog`/`PredictionSelector`/`prediction_selector`/`SelectorKind::Prediction`, `border_glass_rim`/`border_glass_rim_floating`/`border_glass_rim_strong`, legacy frosted symbols (`CANVAS_FROSTED_ALPHA`, `canvas_frosted`, `frosted_backdrop_active`, `set_frosted_backdrop_active`), zero-width/legacy widget borders, and `.with_background(...chart_contrast_ink)` inside `crates/widgets/*/src/**` across `crates/{widget,widget_registry,kytrix,widgets/*}/src/**`.
2. `upper-raw-vertical-scroll`: Forbids `.enable_scroll(..., ScrollAxes::Vertical | Both)` in upper production crates (`ScrollAxes::Horizontal` remains allowed).
3. `zero-comments`: Forbids `//` and `/* ... */` in all `.rs` under `crates/` & `xtask/` (excluding `llama.cpp` and `phosphor-icons` submodules), `.metal` under `crates/platform/desktop_render/src/macos/shaders/`, and `.glsl`/`.vert`/`.frag` under `crates/platform/desktop_render/src/linux/shaders/`.
4. `svg-assets`: Restricts `.svg` includes strictly to `crates/ui/src/controls/icon.rs` and `crates/kytrix/src/brand.rs`.
5. `ui-and-platform-no-features`: Forbids any `[features]` / `[features.*]` section in `crates/ui/Cargo.toml` and all `crates/platform/*/Cargo.toml`.
6. `win32-dcomp-invariants`: Requires `WS_EX_NOREDIRECTIONBITMAP` in `crates/platform/desktop_window/src/windows/window.rs` and the full 5-node luminosity-compressed dark glass pipeline (`CreateHostBackdropBrush`, `CLSID_D2D1GaussianBlur`, `CLSID_D2D1Saturation`, `CLSID_D2D1ColorMatrix`, `CLSID_D2D1Blend`, `D2D1_BLEND_MODE_DARKEN`) in `crates/platform/desktop_window/src/windows/composition.rs`; forbids `CreateSolidBrush`, `FillRect`, `KYTRIX_CANVAS_BG_COLORREF`, and `DwmFlush` in `crates/platform/desktop_window/src/windows/window.rs`; and forbids `WS_EX_NOREDIRECTIONBITMAP`, `IDCompositionRectangleClip`, and `SetClip` in `crates/platform/desktop_render/src/windows/`.
7. `macos-metal-invariants`: Forbids `wgpu` `"metal"` feature in `Cargo.toml` and `wgpu`/`raw-window-handle`/`pollster`/`CVDisplayLink`/`presentDrawable_atTime`/`presentAtTime` in `crates/ui/Cargo.toml`, `crates/platform/desktop_{window,render}/Cargo.toml`, `crates/platform/desktop_window/src/macos`, and `crates/platform/desktop_render/src/macos`.
8. `linux-vulkan-invariants`: Forbids `wgpu`, `raw-window-handle`, `pollster`, `gpu-allocator`, `vk-mem`, and `vk_mem` across all workspace `Cargo.toml` manifests and in `crates/platform/desktop_{window,render}` / `crates/ui` production sources.
9. `workspace-no-test-features`: Forbids test-only Cargo feature names (`BANNED_TEST_FEATURES` in `xtask/src/audit.rs`) in `[features]` or `[dev-dependencies]`, and forbids self dev-dependencies enabling features.
10. `no-prod-verify-fns`: Forbids bare `pub fn verify_*` in non-test production `crates/**/src/**/*.rs` (excluding `*_tests.rs`, `tests.rs`, `*_ffi.rs`, and `#[cfg(test)]` items).
11. `src-test-module-hygiene`: Forbids `#![cfg(...test...)]`, `#[test]` outside `*_tests.rs`/`tests.rs`, inline `#[cfg(...test...)] mod foo { ... }`, and non-`*_tests` test modules in production `src/`.
12. `ffi-shell-bounds`: Enforces the single allowlisted directory prefix (`crates/platform/desktop_window/src/`) and `<= 150` non-empty lines for every `*_ffi.rs` file (`windows/window_ffi.rs`, `macos/window_ffi.rs`).
13. `single-integration-entry`: Enforces `<= 1` regular integration entry per crate (`tests/*.rs` or `tests/<dir>/main.rs`), exempting only `harness = false` and `#[global_allocator]` files.
14. `os-sdk-boundary`: Scans all workspace package `Cargo.toml` manifests (`crates/**` and `xtask/Cargo.toml`, exempting only `crates/platform/*` and `crates/ai/llama_sys/Cargo.toml`), forbidding any dependency (including `dev-dependencies`, `build-dependencies`, `target.*` tables, `[dependencies.<pkg>]` subtables, and `package = "..."` renames) on `windows`, `objc2`, `objc2-*`, `core-foundation`, `core-foundation-sys`, `block2`, `dispatch2`, `wayland-client`, `wayland-protocols`, `calloop`, `calloop-wayland-source`, `xkbcommon`, `accesskit_windows`, `accesskit_macos`, `accesskit_unix`, `keyring`, `wgpu`, `raw-window-handle`, `pollster`, `ash`, `libc`, `alsa`, or `libloading`.
15. `font-pipeline-invariants`: Enforces subpixel-sharp 1-Bpp font pipeline invariants across production code (skipping `#[cfg(test)]` items and `*_tests.rs`/`tests.rs`): forbids `DARKEN_LUT` in `crates/ui/src/text/*.rs`; forbids mapping `AtlasKind::Mask` to `DXGI_FORMAT_R8G8B8A8_UNORM`, `DXGI_FORMAT_R8G8B8A8_UNORM_SRGB`, `MTLPixelFormat::RGBA8Unorm`, `MTLPixelFormat::RGBA8Unorm_sRGB`, `vk::Format::R8G8B8A8_UNORM`, `vk::Format::R8G8B8A8_SRGB`, `Format::R8G8B8A8_UNORM`, or `Format::R8G8B8A8_SRGB` in `crates/platform/desktop_render/src/**`; forbids hardcoded empty `normalized_coords` slices (`[0i16; 0]`, `normalized_coords(&[])`) in `crates/ui/src/text/atlas.rs`; and forbids `detail_title_node` in `crates/kytrix/src/settings/modal.rs`.
16. `kytrix-protocol-alignment`: Enforces `kytrix.v1` canonical wire/auth/widget alignment across the workspace: forbids `kytrix_proto` in any workspace `Cargo.toml`; forbids `prost` in `crates/data/kytrix_client/`, `crates/data/kytrix_model/`, and `crates/kytrix/` (`Cargo.toml` & `*.rs`, while `crates/data/venues/longbridge/` retains `prost`); forbids legacy auth/entitlement/X-search symbols (`WalletKind`, `AccountWalletKind`, `CopyWalletAddress`, `TopicLimitExceeded`, `financial_index_topic_limit`, `entitlement_catalog`, `financial_indices`, `cryptocurrency_etf`, `financial_calendar`, `ethereum_wallet_monitoring`, `solana_wallet_monitoring`, `coin_market_cap_fear_and_greed_index`, `evaluate_global_sessions`, `EquityRegion`, `SearchXUsers`, `search_x_users`, `XUsers`, `MAX_X_SEARCH_QUERY_LEN`, `MAX_X_SEARCH_PROFILES`, `validate_x_search_query`, `InvalidSearchQuery`, `valid_search_query`) in non-test `crates/` source files; forbids `/dashboard#` and legacy `"resource"` OAuth query/form pairs in non-test `crates/data/kytrix_client/src/*.rs`; and forbids `REFRESH_INTERVAL` in non-test `crates/widgets/{crypto_etf,economic_calendar,fear_and_greed,market_indices,x_feed}/src/*.rs`.
17. `audio-pipeline-invariants`: Enforces the unified low-latency audio pipeline architecture across the workspace: forbids `rodio`, `cpal`, `hound`, `kira`, `firewheel`, and `oddio` in any workspace `Cargo.toml` manifest; forbids `audio` feature definitions in `crates/widgets/*/Cargo.toml`, `crates/widget_registry/Cargo.toml`, and `crates/kytrix/Cargo.toml`; requires `crates/foundation/audio/build.rs` and `include!(concat!(env!("OUT_DIR"), "/generated_presets.rs"))` in `crates/foundation/audio/src/catalog.rs` for dynamic `.flac` preset codegen; forbids manual `.flac` and `.wav`/`.mp3`/`.ogg`/`.opus`/`.aac`/`.m4a` `include_bytes!` everywhere in `crates/` (including `catalog.rs`); and forbids legacy audio symbols (`NewsSoundPlayer`, `DefaultNewsSoundPlayer`, `LiquidationsSoundPlayer`, `DefaultLiquidationsSoundPlayer`, `CalendarSoundPlayer`, `RodioCalendarSoundPlayer`, `synthesize_chime_samples`, `synthesize_tone_samples`, `decode_wav_samples`, `AudioBus`, `ui_volume`) in non-test production `src/` files.
18. `frosted-backdrop-invariants`: Enforces the 3-state Glass-Native Frosted architecture across non-test production `crates/` sources: forbids reintroducing deprecated ambient/circadian/single-alpha frosted symbols; requires `NSVisualEffectView` + `NSVisualEffectMaterial::Sidebar` + `NSVisualEffectState::Active` + `NSAppearanceNameDarkAqua` + `.setWantsLayer(true)` and forbids `NSVisualEffectMaterial::UnderWindowBackground` / `NSAppearanceNameVibrantDark` in `crates/platform/desktop_window/src/macos/window.rs`; requires `MTLPixelFormat::RGBA16Float` + `kCGColorSpaceLinearSRGB` + `.setWantsExtendedDynamicRangeContent(false)` in `crates/platform/desktop_render/src/macos/presenter.rs`; requires `ext_background_effect_manager_v1` in `crates/platform/desktop_window/src/linux/window.rs`; and forbids `.with_backdrop_blur(` in `build_surfaces`/`build_control_surfaces`/`SurfaceRole::GlassPanel` as well as `.with_border(` on micro surfaces (`WindowBackdrop`, `SectionCard`, and all `ControlSurfaceRole` variants `InputWell`, `Control`, `FlatRow`) in `crates/ui/src/theme.rs`.
19. `data-hot-parser-invariants`: Enforces zero-blocking and zero-intermediate-DOM hot-path discipline in `crates/data/*/src/**`: forbids synchronous `std::fs` and blocking `std::thread::sleep` / `thread::sleep`; forbids `serde_json::Value` and `from_value` in venue crates, `kytrix_client/src/ws/`, and `market_runtime/src/`; and forbids `RwLock<CatalogIndex>` in venue crates (requiring wait-free `ArcSwap<CatalogIndex>`).
20. `foundation-data-hygiene-invariants`: Forbids `#[allow(...)]` and `#[cfg_attr(..., allow(...))]` across `crates/foundation` and `crates/data`, and forbids `std::sync::{Mutex, RwLock}` in L0/L1 production code (requiring `parking_lot` or lock-free atomics / `ArcSwap`).
21. `ban-legacy-canvas-backdrop`: Forbids legacy window-backdrop symbols (`SurfaceRole::Canvas`, `CanvasBackdropMode`, `CanvasBackdropModeChanged`, `CanvasRoot`, `resolved_canvas_color`, `CANVAS_RAW_BLUR_ALPHA`, `canvas_raw_blur`, `apply_canvas_theme`, `canvas_backdrop_mode`, `set_canvas_backdrop_mode`, `canvas_background_rgb`) across all workspace `.rs` files (excluding `xtask/src/audit*.rs`).
22. `macos-metal-entry-parity`: Statically verifies every vertex and fragment shader entry listed in `PSO_SPECS` inside `crates/platform/desktop_render/src/macos/pipeline.rs` exists in `crates/platform/desktop_render/src/macos/shaders/*.metal`.
23. `ban-deleted-ui-namespaces`: Forbids resurrecting `crates/ui/src/kit` or `crates/ui/src/finance` directories or referencing `kit::` / `mod kit` / `finance::` / `mod finance` anywhere in workspace `.rs` files (excluding `xtask/src/audit*.rs`).
24. `ban-upper-duplicated-primitives`: Scans upper production `src/` (`crates/{widget,widget_registry,kytrix,widgets/*}/src/**`, excluding `tests/`/`benches/`/`examples/`/`*_tests.rs`/`#[cfg(test)]`): forbids `FixedBoxText`, `PARK_OFFSCREEN_Y`, `mount_user_silhouette`; restricts `canvas_capability` to `crates/kytrix/src/app/desktop.rs` and `crates/widget/src/headless/harness.rs`; restricts `register_canvas_widget` to `crates/widget/src/registry.rs`, `crates/widget/src/headless/harness.rs`, and `crates/widget_registry/src/catalogue.rs`; and forbids `mount_canvas`, `create_canvas`, `set_canvas`, and `CanvasContent` in `crates/kytrix/src/**`.

---

## 5. Multi-Tier Verification Workflows

### 5.1 Tier 0 — Local Fast Iteration (`cargo xtask verify --fast`)

Executed during active development. Runs formatting, all 24 static `audit` checks, workspace `clippy --all-targets -- -D warnings`, full `cargo test --workspace` (including all 477 structural invariants), plus `coverage --changed` and `perf-gate --changed` computed over the reverse transitive closure of modified files (`xtask/src/workspace.rs`), `verify-dxil` on Windows / `verify-spv` on Linux, and `live-venue --changed` (zero-cost `[SKIP]` whenever no venue crate or underlying venue dependency closure changed).

```powershell
cargo xtask verify --fast
```

### 5.2 Tier 1 — Pre-Delivery Full Acceptance (`cargo xtask verify`)

Executed before completing any code, asset, or build-configuration change:

```powershell
# 1. Capture pre-edit baseline (stored under target/, never committed)
cargo xtask perf-gate --save-baseline target/perf-baseline.json

# 2. Run full verification after final edits (includes step [8/8] live-venue --changed)
cargo xtask verify --baseline target/perf-baseline.json --full-perf
```

Equivalent explicit command sequence (plus macOS `--test-threads=1` rule and example compile check):

```powershell
cargo +nightly fmt --all -- --check
cargo xtask audit
cargo +nightly clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask coverage
cargo xtask perf-gate --baseline target/perf-baseline.json
cargo xtask verify-dxil
cargo xtask verify-spv
cargo xtask live-venue --changed
cargo build --package kytrix --examples
```

On macOS, run `cargo test --workspace -- --test-threads=1`. `cargo xtask verify` automatically handles `--test-threads=1`, runs `verify-dxil` on Windows, runs `verify-spv` on Linux, and runs `live-venue --changed` as step `[8/8]`.

**Change-Triggered Live Venue Protocol Gate (`cargo xtask live-venue`)**:
- Computes exact normal + build `internal_deps` and `external_deps` closures for all 6 `venue_*` packages via `cargo metadata --format-version 1` (`binance`, `okx`, `hyperliquid`, `polymarket` public mandatory; `kalshi` and `longbridge` env-credential gated with clean `SKIPPED` when unconfigured).
- Direct `crates/data/venues/<venue>/**` or `crates/testing/venue_live_tests/src/<venue>.rs` edits trigger only that venue; shared internal deps (`transport`, `platform_proxy`, `platform_keyring`, `config`, `data_core`, `market_model`, `market_runtime`, `i18n`), shared `venue_live_tests` harness files, `.cargo/config.toml`, `rust-toolchain.toml`, and `[profile.*]` / `[patch.*]` changes trigger all affected venues; `Cargo.lock` and `[workspace.dependencies]` changes are diffed per crate key against each venue's exact closure so non-venue edits (`ui`, `parley`, `ash`, `taffy`, new workspace members) skip with zero network traffic.
- Transient network/timeout/rate-limit errors retry up to `--retries` (default `2`) with exponential backoff; `MarketError::Protocol`, `MarketError::InvalidRequest`, `MarketError::CredentialsRequired`, and invariant failures fail fast with **zero retries**.
- Whenever a task modifies venue code or any underlying venue dependency, `--skip-live-venue` **must not** be used for final delivery. Inspect triggers without network I/O via `cargo xtask live-venue --changed --dry-run`, or probe explicitly via `--venue <name>...` / `--all`.

### 5.3 Tier 2 — 3-OS Parallel CI DAG (`.github/workflows/ci.yml`)

GitHub Actions executes a fail-fast, **100% offline** parallel DAG on `push` and `pull_request` across `windows-2025` (`windows-x64`), `macos-26` (`macos-arm64`), and `ubuntu-24.04` (`linux-x64`) (live exchange probes are intentionally never auto-run on `push`/`pull_request` because GitHub US runners receive HTTP 451 from Binance):

```text
                ┌──► clippy-and-test (Win / macOS / Linux)
lint-and-audit ─┼──► coverage (Win / macOS / Linux, all 20 crates)
(ubuntu-24.04)  └──► perf-gate (Win / macOS / Linux, [profile.perf-gate] + Win verify-dxil + Linux verify-spv)

release-perf-check  (nightly schedule + workflow_dispatch when run_live_venue=false, Win / macOS / Linux, --profile release)
live-venue-protocol (manual workflow_dispatch when run_live_venue=true, ubuntu-24.04, cargo xtask live-venue)
```

1. **`lint-and-audit`** (`ubuntu-24.04`): Fails fast in minutes on `cargo +nightly fmt --all -- --check` and `cargo xtask audit`.
2. **`clippy-and-test`** (`needs: lint-and-audit`, 3-OS matrix): `cargo +nightly clippy --workspace --all-targets -- -D warnings` + `cargo test --workspace` (`-- --test-threads=1` on macOS).
3. **`coverage`** (`needs: lint-and-audit`, 3-OS matrix): `cargo xtask coverage` across all 20 L0/L1/L2/L-Platform baseline crates under Scheme A.
4. **`perf-gate`** (`needs: lint-and-audit`, 3-OS matrix): `cargo xtask perf-gate` across all 35 packages under `[profile.perf-gate]`, plus `cargo xtask verify-dxil` on Windows and `cargo xtask verify-spv` on Linux.
5. **`release-perf-check`** (`schedule` nightly + `workflow_dispatch` when `run_live_venue == false`, 3-OS matrix): `cargo xtask perf-gate --profile release` verifying Fat-LTO production binary latency redlines.
6. **`live-venue-protocol`** (`workflow_dispatch` when `run_live_venue == true`, `ubuntu-24.04`): Manual live exchange protocol probe running `cargo xtask live-venue` over `inputs.live_venues` (default `all`), forwarding optional `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` and Kalshi/Longbridge credential secrets when configured.
