# AGENTS.md

## 1. 不维护过时设计

* 不保留向后兼容。
* 过时的 API、代码、配置和架构直接删除。
* 不添加兼容层、migration、fallback 或过渡实现。
* 不为了避免重构而继续堆叠在已经不适合当前需求的架构上。

## 2. 保持简单

* 不做预防性抽象，不增加当前没有实际需求的配置层、扩展点或间接层。
* 严禁为了“未来可能需要”而增加复杂度。
* 遇到现有架构无法合理满足需求时，优先重构，而不是继续堆叠补丁。

## 3. 保持模块化

* 保持合理的模块边界和关注点分离。
* 一个模块只负责清晰、相关的一组职责。
* 不使用 `#[path = "..."]` 引入模块，使用 Rust 标准模块布局。

## 4. 优先复用成熟方案

* 优先使用项目中已有的依赖和能力。
* 在添加新依赖或自行实现之前，先检查现有依赖是否已经能够满足需求。
* 优先使用成熟且持续维护的库；除非有明确理由，否则不要重复实现已有能力。
* 在进行架构设计或技术选型前，优先查阅官方文档和成熟项目的实际实现。
* 不基于猜测设计 API、库行为或框架机制；缺乏事实依据时先查证。

## 5. 架构决策一次做到位

* 不接受“先这样，以后再换”的临时架构。
* 不为了降低当前开发成本而引入明确需要后续重构的设计。

## 6. 不写注释

* 不在代码中保留任何注释，包括行注释、块注释、文档注释和注释掉的代码。
* 代码的意图通过命名、类型和结构表达，不通过注释补充说明。
* 需要保留的背景、决策与历史写入提交说明或文档，不写进代码。
* 外部 Git submodule 中的代码不受本规则约束。

## 7. 验收标准

* 全仓测试、覆盖率、静态审计与性能门禁规范以 `docs/testing/00-constitution.md` 为唯一权威来源。
* 所有涉及代码、资源或构建配置变更的任务在交付前均须通过以下全局验收流程（仅纯文档改动可豁免）：
  * 修改代码前，先采集性能基线：`cargo xtask perf-gate --save-baseline target/perf-baseline.json`（基线文件仅保存在 `target/` 下，不得提交进仓库）。
  * 完成全部修改后，以下全局命令必须全部通过（也可直接运行 `cargo xtask verify --baseline target/perf-baseline.json --full-perf` 统一编排执行；日常迭代可使用 `cargo xtask verify --fast`）：
    * `cargo +nightly fmt --all -- --check`
    * `cargo xtask audit`
    * `cargo +nightly clippy --workspace --all-targets -- -D warnings`
    * `cargo test --workspace`（macOS 下使用 `cargo test --workspace -- --test-threads=1`）
    * `cargo xtask coverage`（L0/L1/L2 + L-Platform 共 18 个基石 crate 满足 A 方案双阈值：Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%）
    * `cargo xtask perf-gate --baseline target/perf-baseline.json`（默认使用 `[profile.perf-gate]` 与 5% 回归阈值；涉及发布级延迟验证时可追加 `cargo xtask perf-gate --profile release`）
    * Windows 下另须通过 `cargo xtask verify-dxil`（Linux 下为 `cargo xtask verify-spv`）
    * `cargo xtask live-venue --changed`（`cargo xtask verify` 步骤 `[8/8]` 自动执行）：基于 `cargo metadata --format-version 1` 精确计算 6 个 `venue_*` crate 的内部 workspace 依赖闭包（normal + build，如 `venue_*`、`transport`、`platform_proxy`、`platform_keyring`、`config`、`data_core`、`market_model`、`market_runtime`、`i18n`）与外部第三方依赖闭包，结合 `Cargo.lock` 变更集合、根 `Cargo.toml`（`[workspace.dependencies]` 键级 diff 及 `[profile.*]`/`[patch.*]`）、`.cargo/config.toml`、`rust-toolchain.toml` 与 `crates/testing/venue_live_tests/` 变动精准触发受影响交易所；未触及任何交易所代码或其底层依赖时自动 `[SKIP]` 且不发起网络请求。现网验证仅对瞬态网络/超时/限流错误执行有界退避重试（默认 `--retries 2`），凡协议解码错误（`MarketError::Protocol`）、非法请求（`MarketError::InvalidRequest`）、凭证缺失（`MarketError::CredentialsRequired`）或语义不变量失败均**零重试立即快速失败**。
* 触及对应子目录时，须在此基础上叠加执行该子目录 `AGENTS.md` 规定的专属门禁（如 `--group foundation`、`--group data`、`--crate ui`、`--group platform`）。
* 凡变更触及任一交易所 crate 或其底层依赖（包括 `transport`/`platform_proxy`/`market_runtime` 等内部传递依赖及对应外部 `Cargo.lock` 依赖），最终交付前**严禁**在 `cargo xtask verify` 中使用 `--skip-live-venue` 跳过现网协议门禁。
* 所有验收命令必须在最后一次改动后验证通过；严禁通过新增 `#[allow(...)]`、跳过或忽略测试（`#[ignore]`）、在触及交易所或其底层依赖时使用 `--skip-live-venue`、放宽 `perf-gate` 回归阈值（`--max-regression-pct`）或人为刷分/逃避覆盖率等方式绕过失败。
* 若因宿主环境或工具链缺失导致任一命令无法执行，必须如实报告阻塞原因，不得声称验收通过。

## 8. 数值边界与热路径安全

* 禁止对动态边界直接调用裸 `f32::clamp` / `f64::clamp`：
  * 在 `crates/ui` 及上层 crate（`widget`、`widgets/*`、`kytrix`）中，凡 `min` / `max` 非编译期有序常量时，优先使用 `ui::math::{clamp_f32, clamp_f64}`，或在局部先清洗有限性并保证 `lo <= hi`。
  * 在 `crates/platform/*` 等零 `ui` 依赖 crate 中，对浮点及 OS/驱动/字体返回的外部上下界（如 Vulkan surface extent、OpenType `fvar` 轴、atlas 尺寸）必须显式校验有限性并用 `hi = hi.max(lo)` 强制有序后再 clamp。
* 防 IEEE-754 舍入倒挂与 `NaN` 漏判：
  * 禁止以 `(lo + span) - len` 形式计算上界并与 `lo` 配对 clamp（多 DPI 小数缩放下 1 ULP 舍入会导致 `lo > hi` panic）；必须改写为 `lo + (span - len).max(0.0)` 并 `.max(lo)`。
  * 数值前置早退禁止写 `if x <= threshold { return; }`（`NaN <= threshold` 为 `false` 会放行 `NaN`），必须写 `if !(x.is_finite() && x > threshold) { return; }`。
* 热路径防御的冷热拆分：在 `perf-gate` 覆盖的帧/循环热路径中添加边界校验时，采用极简 `#[inline(always)]` 快路径（如先判 `min <= max` 再调用 `.clamp` 并检验 `is_finite()`，让 LLVM 消除 panic 分支）配合 `#[cold] #[inline(never)]` 非有限兜底，并将循环不变的边界清洗外提；禁止为此引入 `#[allow(clippy::manual_clamp)]`。
* 跨 OS `#[cfg(target_os = "...")]` 代码修改：在单平台宿主机修改未参与当前编译的 `windows/`、`macos/`、`linux/` 模块时，须逐行核对导入、类型、可见性与对应 `*_tests.rs` 单元测试，避免破坏三端 CI。