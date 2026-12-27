# crates/data AGENTS.md

## 1. 测试架构与覆盖率要求（遵循 `docs/testing/00-constitution.md`）

* `crates/data/` 目录下的每一个 Crate（含 `data_core`、`market_model`、`market_runtime`、`venues/*`、`kytrix_model`、`kytrix_client`、`download`），其生产代码（`src/**/*.rs`，仅自动豁免 `*_tests.rs`、`tests.rs` 与 `*_ffi.rs`）在当前宿主平台的测试覆盖率必须达到 **A 方案双阈值**：**Crate Lines ≥ 95.00%、Crate Regions ≥ 90.00%、单文件 Lines ≥ 90.00%**。
* 禁止在全仓引入任何测试专用 Cargo feature；内存桩（`kytrix_model::memory::InMemoryKytrixHub`、`market_model::memory::InMemoryMarketHub`）为常规无 feature 模块，`kytrix_client` 内部桩隔离在 `#[cfg(test)] mod fake_server_tests;` 中。
* 单元测试必须放在独立的外置 `*_tests.rs` 文件中（禁止内联 `mod tests { ... }`），核心数据结构与协议状态机引入 `proptest` 不变量，禁止使用 `clone_val` / `format!("{:?}")` 刷覆盖率；所有外部协议编解码、鉴权签名、重连指数退避、Singleflight 连接去重、背压断档重同步、Range 断点续传、SHA-256 流式校验、OAuth/DPoP/Loopback 回调与全部错误分支，均须通过确定性内存桩或本地回环 HTTP/WS Mock Server 充分覆盖。
* 禁止未使用的 `#[derive(...)]`、禁止不可达分支、禁止隐式全局状态或静默吞错。
* 验收命令：`cargo xtask coverage --group data`（或按单 Crate：`cargo xtask coverage --crate <name>`）与 `cargo xtask audit`。

## 2. 交易所现网协议测试门禁（变更精确触发）

* **6 家交易所覆盖矩阵**（由 `crates/testing/venue_live_tests` 经真实 `transport::Transport`、`platform_proxy`、`market_runtime::ws_pool::WsConnectionPool` 与各 `VenueAdapter` 端到端直连现网验证）：
  * **4 家公开现网必过**：`binance`（`venue_binance`）、`okx`（`venue_okx`）、`hyperliquid`（`venue_hyperliquid`）、`polymarket`（`venue_polymarket`），覆盖全量公开 REST 与 WS 协议面（行情、盘口、成交、K 线、合约统计、预测市场、公开钱包读接口等）。
  * **2 家凭证门控可选**：
    * `kalshi`（`venue_kalshi`）：需环境变量 `KYTRIX_LIVE_KALSHI_API_KEY` +（`KYTRIX_LIVE_KALSHI_PRIVATE_KEY` 或 `KYTRIX_LIVE_KALSHI_PRIVATE_KEY_PATH`）。
    * `longbridge`（`venue_longbridge`）：需环境变量 `KYTRIX_LIVE_LONGBRIDGE_APP_KEY` + `KYTRIX_LIVE_LONGBRIDGE_APP_SECRET` + `KYTRIX_LIVE_LONGBRIDGE_ACCESS_TOKEN`（可选 `KYTRIX_LIVE_LONGBRIDGE_REGION`）。
    * 配置凭证时执行完整现网校验；未配置时明确输出 `SKIPPED` 并返回成功。
* **精确依赖闭包触发条件**（基于 `cargo metadata --format-version 1` 的 normal + build 完整传递依赖图）：
  * 修改 `crates/data/venues/<venue>/**` 或 `crates/testing/venue_live_tests/src/<venue>.rs` → 仅触发该单一交易所；修改 `crates/testing/venue_live_tests/` 下其他公共文件 → 触发全部 6 家交易所。
  * 修改任意内部传递依赖 crate（如 `transport`、`platform_proxy`、`platform_keyring`、`config`、`data_core`、`market_model`、`market_runtime`、`i18n`）→ 触发所有依赖该 crate 的交易所。
  * 修改 `Cargo.lock` → 与基线对比精确解析变更/新增/移除的外部 crate，仅触发 `external_deps` 闭包命中该集合的交易所（修改 `parley`、`ash`、`taffy` 等非交易所依赖不会误触发）。
  * 修改根 `Cargo.toml` → `[profile.*]` 或 `[patch.*]` 变更触发全部 6 家；仅 `[workspace.dependencies]` 变更时按受影响键精确匹配各交易所 `external_deps` / `internal_deps`；修改 `.cargo/config.toml` 或 `rust-toolchain.toml` 触发全部 6 家。
  * 未命中上述任何依赖闭包时输出 `[SKIP]`，零网络请求直接通过。
* **验收命令**：
  * `cargo xtask live-venue --changed [--base <ref>]`（默认安全模式，亦由 `cargo xtask verify` 步骤 `[8/8]` 自动编排）
  * `cargo xtask live-venue --venue <name>...`（定向验证指定一家或多家交易所，如 `--venue hyperliquid`）
  * `cargo xtask live-venue --all`（全量 6 家交易所现网验证）
  * `cargo xtask live-venue --changed --dry-run`（仅打印依赖闭包判定的触发交易所与原因，不访问网络）
  * 可选 `--retries <n>` 指定瞬态网络错误最大重试次数（默认 `2`）
* **协议错误零重试与离线单测铁律**：
  * 仅对瞬态故障（`MarketError::Timeout`、`MarketError::RateLimited`、`MarketError::Network { retryable: true, .. }` 及首帧前 WS 断连/超时）执行指数退避重试；凡 `MarketError::Protocol`、`MarketError::InvalidRequest`、`MarketError::CredentialsRequired` 或语义/不变量断言失败均**零重试立即快速失败**。
  * 触及交易所代码或其底层依赖的变更交付前必须通过 `cargo xtask live-venue --changed`（严禁使用 `--skip-live-venue` 跳过）。`cargo test -p venue_live_tests` 必须保持纯离线，严禁在单元测试中发起现网请求。

## 3. 性能第一优先原则

* 高频行情热路径数据结构必须保持极简紧凑 `Copy` 布局（如 `OrderBookLevel` 严格 32 字节、`Candle` 扁平 `Copy`、地址采用定长字节数组 `EvmAddress([u8; 20])` / `SolanaAddress([u8; 32])`、`CapabilitySet` 采用位图掩码），杜绝 `Native* -> Domain*` 双重映射税与无意义的堆拷贝。
* 目录与快照读取采用无锁 `ArcSwap`，WebSocket 连接池采用按 Key 的 Singleflight 去重，流式数据通道严禁静默丢帧（背压时显式发出 `GapDetected` 触发重同步）。
* 下载与媒体缓存全程使用异步 `tokio::fs` 与单遍流式 SHA-256 校验，严禁在异步工作线程中持锁执行同步磁盘或网络 I/O。

## 4. 代码质量与验收

* 生产与测试 `.rs` 文件保持零注释。
* 除根目录 `AGENTS.md` 与 `docs/testing/00-constitution.md` 验收标准外，必须通过 `cargo xtask audit`、本目录覆盖率门禁（`cargo xtask coverage --group data`）与变更触发的现网协议门禁（`cargo xtask live-venue --changed`）。
