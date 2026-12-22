# crates/platform AGENTS.md

## 1. 架构定位与 8 个零 Feature 叶节点 Crate（遵循 `docs/testing/00-constitution.md`）

`crates/platform/*` 集中托管 Kytrix 全仓全部 OS 原生 SDK 依赖与平台实现，按职责划分为 **6 个薄 OS 能力 crate + 2 个重型 OS crate**，共 8 个彼此完全独立的叶节点 crate：

* **6 个薄 OS 能力 crate**（跨平台能力 Trait + 显式 `#[cfg(target_os = "...")] pub mod {windows,macos,linux}`）：
  * `platform_keyring`（`crates/platform/keyring`）：凭据存取抽象（`Keyring`）与 OS Keyring 后端。
  * `platform_proxy`（`crates/platform/proxy`）：系统代理来源抽象（`SystemProxySource`）、WinHTTP IE 代理与环境变量探针。
  * `platform_process`（`crates/platform/process`）：分离进程拉起、安全外链校验/打开（`ProcessLauncher`）与 OS 更新安装器原语。
  * `platform_clipboard`（`crates/platform/clipboard`）：剪贴板抽象（`Clipboard`）、内存桩（`MemoryClipboard`）与 Win32/AppKit/Wayland 实现。
  * `platform_font`（`crates/platform/font`）：系统核心字体路径解析（`SystemFontLocator`）与 DirectWrite/CoreText 实现。
  * `platform_audio`（`crates/platform/audio`）：音频输出流/设备抽象（`AudioOutputBackend` / `AudioOutputStream`）、确定性内存桩（`MemoryAudioBackend` / `NullAudioBackend`）与 WASAPI（`IAudioClient3`）/ CoreAudio（`AudioUnit`）/ Linux（PipeWire 动态加载 + ALSA 回退）原生音频后端。
* **2 个重型 OS crate**（不抽跨平台 HAL Trait，提供显式分平台模块与零拷贝 POD/句柄契约）：
  * `platform_desktop_window`（`crates/platform/desktop_window`）：Win32 / AppKit / Wayland 原生窗口、事件循环、无边框 Chrome、IME、AccessKit、光标与测试隐身守卫（`Win32StealthGuard` / `MacOsStealthGuard`）。
  * `platform_desktop_render`（`crates/platform/desktop_render`）：D3D12+DComp / Metal / Vulkan（`ash`）渲染后端、着色器（HLSL/DXIL/Metal/GLSL+SPIR-V）与零拷贝 `FramePacket` / `AtlasSource` 契约。

铁律约束：
* **零跨平台互依赖**：8 个 `crates/platform/*` crate 之间**零依赖**，且对 `foundation/*`、`data/*`、`ui`、`kytrix` **零依赖**。
* **零 `[features]`**：全部 8 个 `crates/platform/*/Cargo.toml` 必须声明 `[lints] workspace = true` 且严禁任何 `[features]` 段（由 `cargo xtask audit` `ui-and-platform-no-features` 强制校验）。
* **`os-sdk-boundary` 铁律**：全仓除 `crates/platform/*`（以及 `crates/ai/llama_sys` 与 `xtask`）外，严禁任何 crate 依赖 `windows`、`objc2*`、`core-foundation*`、`block2`、`dispatch2`、`wayland-*`、`calloop*`、`xkbcommon`、`accesskit_{windows,macos,unix}`、`keyring`、`wgpu`、`raw-window-handle`、`pollster`、`ash`、`libc`、`alsa` 或 `libloading`（由 `cargo xtask audit` `os-sdk-boundary` 零白名单校验）。

## 2. Humble FFI Shell（`*_ffi.rs`）、覆盖率与测试分层

* **Humble FFI Shell 唯一白名单**：全仓仅 `crates/platform/desktop_window/src/` 允许保留 `*_ffi.rs` 文件（`windows/window_ffi.rs` 与 `macos/window_ffi.rs`），单文件非空代码行严格 `<= 150` 行；其余 6 个薄能力 crate 不得保留 `*_ffi.rs`。所有参数校验、状态转换与错误映射必须留在常规模块中。
* **分层覆盖率门禁**：
  * `platform_desktop_window` 与 `platform_desktop_render` 纳入全仓 **19 个 A 方案基线 crate**，在三端宿主平台上均必须满足：**Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%**（仅自动豁免 `*_tests.rs`、`tests.rs` 与 `*_ffi.rs`）。
  * 6 个薄 OS 能力 crate（`platform_keyring`、`platform_proxy`、`platform_process`、`platform_clipboard`、`platform_font`、`platform_audio`）自动豁免 Scheme A 覆盖率门禁，但须在 `src/*_tests.rs` 中覆盖纯逻辑、错误映射与内存/注入桩边界（严禁触碰宿主机 Keyring、宿主机剪贴板、宿主机音频设备或拉起真实外部进程）。
* **测试组织**：
  * 单元测试放在独立外置 `src/**/_tests.rs`（禁止内联 `mod tests`、禁止无 `#[cfg(test)]` 的 `pub fn verify_*`）。
  * `crates/platform/desktop_window/tests/desktop_platform.rs`（`harness = false`）承载主线程原生窗口/AppKit/Wayland 底层探针。
  * `crates/platform/desktop_render` 与 `crates/platform/desktop_window` 严格遵守 `[workspace.lints.clippy]`（禁止 `pub use`，模块根仅声明 `mod` / `pub mod`）。

## 3. 原生平台不变式与验收门禁

* **Win32/DComp 不变式**（`win32-dcomp-invariants`）：要求 `desktop_window/src/windows/window.rs` 使用 `WS_EX_NOREDIRECTIONBITMAP`、要求 `desktop_window/src/windows/composition.rs` 使用 `CreateHostBackdropBrush` 与 `CLSID_D2D1GaussianBlur`；禁止 `desktop_window/src/windows/window.rs` 使用 `CreateSolidBrush` / `FillRect` / `KYTRIX_CANVAS_BG_COLORREF` / `DwmFlush`；禁止 `desktop_render/src/windows/` 使用 `WS_EX_NOREDIRECTIONBITMAP`，并禁止 `desktop_render/src/windows/dcomp.rs` 使用 `IDCompositionRectangleClip` / `SetClip`。
* **混合分层磨砂玻璃不变式**（`frosted-backdrop-invariants`）：要求 `desktop_window/src/macos/window.rs` 使用 `NSVisualEffectView` 与 `NSVisualEffectState::Active`（失焦不退化），要求 `desktop_window/src/linux/window.rs` 绑定 `ext_background_effect_manager_v1`；全仓生产代码严禁回流已删除的昼夜氛围灯符号（`GpuAmbientBackdrop`、`P_AMBIENT`、`AmbientCache` 等）。
* **macOS/Metal 不变式**（`macos-metal-invariants`）：禁止在 `desktop_{window,render}/Cargo.toml` 及 `macos` 模块中使用 `wgpu`、`raw-window-handle`、`pollster`、`CVDisplayLink`、`presentDrawable_atTime`、`presentAtTime`。
* **Linux/Vulkan 不变式**（`linux-vulkan-invariants`）：全仓 `Cargo.toml` 与 `crates/platform/desktop_{window,render}` / `crates/ui` 生产源码严禁 `wgpu`、`raw-window-handle`、`pollster`、`gpu-allocator`、`vk-mem`、`vk_mem`；Linux 渲染仅允许在 `desktop_render` 内使用薄绑定 `ash` 与 Wayland 表面句柄。
* **零注释与 DXIL/SPIR-V 一致性**：所有 `.rs` 文件、`crates/platform/desktop_render/src/macos/shaders/*.metal` 与 `crates/platform/desktop_render/src/linux/shaders/*.{glsl,vert,frag}` 严禁任何注释（`zero-comments`）；修改 `desktop_render/src/windows/shaders/` 下的 15 个 HLSL/DXIL 时，Windows 下必须通过 `cargo xtask verify-dxil`；修改 `desktop_render/src/linux/shaders/` 下的 15 个 GLSL/SPIR-V 时，Linux 下必须通过 `cargo xtask verify-spv`。
* **专属验收命令**：
  * `cargo xtask audit`
  * `cargo xtask coverage --group platform`
  * `cargo test -p platform_keyring -p platform_proxy -p platform_process -p platform_clipboard -p platform_font -p platform_audio -p platform_desktop_window -p platform_desktop_render`（macOS 下附加 `-- --test-threads=1`）
  * Windows 下另须通过 `cargo xtask verify-dxil`
  * Linux 下另须通过 `cargo xtask verify-spv`
