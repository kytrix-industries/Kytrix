# crates/kytrix AGENTS.md

## 1. 宪法遵循义务

`crates/kytrix` 作为桌面外壳层（TitleBar、StatusBar、ToastHost、Settings、Selectors、Updater），必须严格遵守 `docs/ui/00-constitution.md` 至 `docs/ui/05-shell-and-panes.md`：

* **外壳表面与高度**：
  * `TitleBar`（`theme.chrome.titlebar` = `40px`，`TITLEBAR_INSET_X_PX = 4px`，左侧仅保留单一 `ControlSize::Md = 32px` 的 `workspace_trigger`，中间为连续无打断的 `center_drag_spacer`，右侧放置可选 `update_badge`（`ControlSize::Xs = 24px`）与窗口/设置控制区）与 `StatusBar`（`theme.chrome.status_bar` = `24px`）根节点使用完全透明的 `VisualStyle::default()`（无背景填充、无模糊、无 `1px` 边框；`SurfaceRole::ShellBar` 已删除）。
  * `StatusBar` 左侧为统一的透明交互式市场时段触发胶囊（`left_slot`：`18px` 高、左右 `6px` 内边距、`radius.base`、静止透明 / 悬停 `hover_veil` / 按下 `active_veil` / 弹窗打开时整区铺底 `accent_soft`，内部子节点全透明且 `pointer_transparent`，零 `StatusBeacon`），支持 `0..=5` 个置顶市场（`MAX_PINNED_MARKETS = 5`，默认 4 项 `["XNYS", "XLON", "XSHG", "FX"]`；每项显示 `MIC 代码 (600 NumericCompact Mono text_primary) + 统一语义着色状态`（盘中 `success`、盘前/盘后/夜盘 `info`、午休 `warning`、休市 `text_muted`），市场间以 `1px × 10px` `palette.divider` 竖线分隔；置顶 0 个时显示单个 `12px IconName::Calendar`），点击展开 `420px` 保留型零抖动 `SessionsPopover`（头部标题旁带 `{Pin} {n}/5` 恒定 `BadgeTone::Neutral` 徽章 + 1Hz UTC 时钟 + `Refresh`；`ScrollArea` 垂直滚动、按 `MarketGroup::ALL` 划分 4 个 `SectionCard` 组共 13 个全球市场（含 `XNAS`）；行顶左为 `[Neutral Mono MIC Badge] + [客户端 i18n 全名]`（未知 MIC 仅显示 MIC Badge），顶右为统一语义色 `Status Badge` + 中性 `Pin`/`PinSlash` 按钮（无 active accent 锁定，达 `5/5` 上限时未置顶保持 `Pin` 并启用标准 `Button::disabled(true)`），第二行本地时间旁放置可选 `DayOverride` 徽章与倒计时；采用 `eval_gen`/`pinned_gen` 三级 `sync` 快路径原地修补并保留滚动偏移；关闭态下 1Hz 定时任务在下次状态切换前实现零时区求值与零 UI 唤醒）。
  * `StatusBar` 右侧为统一的透明交互式 Connection Center 触发按钮（`right_slot`：静止透明、悬停 `hover_veil`、按下 `active_veil`、弹窗打开时整区铺底 `accent_soft`，内部容器透明且 `pointer_transparent`），采用两档响应式布局（`8px` 宽度迟滞带 `COMPACT_HYSTERESIS_PX`）：宽屏且存在活跃市场 WS 时展示零 beacon 的 `[12px Venue Logo + Health-Colored RTT ...]` | `[1px×10px Divider]` | `[单色 IconName::Network (12px) + "{n}/{M}"]`（`0/M` 使用 `text_muted`，`>0/M` 使用 `text_secondary`），窄屏或 0 活跃 WS 时收敛为单色 `[IconName::Network (12px) + "{n}/{M}"]`；`Kytrix Cloud`（彩色小号品牌符号 `BrandAsset::SymbolSmall`、零 beacon 端点延迟与 `ROUTE_KYTRIX` 路由）统一收入连接中心弹窗底部的 `System Services` 分区，不在底部状态栏渲染总健康灯或云服务 chip；弹窗内采用按 generation 门控的零抖动驻留 DOM 原地修补（关闭态下 `kytrix_ws_rx` 与 `network_rx` 变更不唤醒 UI）。
  * `TitleBar` 设置图标使用 `IconName::Settings`（`"gear"`）；非 macOS 下右上角「设置 / 最小化 / 最大化 / 关闭」统一为 4 个紧密等距（`gap: 0px`）的 `38×40px` `ButtonStyle::TintOnly`（`IconSize::Xs 12px`）按钮（设置弹窗打开时图标着色 `palette.accent`，无竖分割线）；macOS 隐藏窗口三键时设置按钮保持 `ControlSize::Xs`（`24×24px`）`TintOnly` `gear`，右侧留白 `4px`。
  * 桌面窗体启用 `frosted_backdrop: true`，通过 `theme.resolved_canvas_color(window.frosted_backdrop_active())` 统一驱动硬件清屏色（磨砂激活 `#16161A @ 0.64`，降级态 `#16161A @ 1.0`），并响应 `InputKind::BackdropBlurAvailabilityChanged` 动态刷新；原 `chrome/backdrop.rs`、`CircadianBackdropController` 及 15s 后台定时唤醒已彻底删除（严禁回流裸 RGB/Hex 或昼夜氛围灯代码）。
  * 连接/健康/校验状态徽章与提示必须使用 `BadgeTone::Success` / `theme.palette.success`（严禁借用 `BadgeTone::Up` / `market_up` 表示连接成功）。
* **弹窗、设置与选择器规范**：
  * 全部模态窗口（Settings、unified `SplitPicker` `TradingSelector`/`PredictionSelector`、stacked `LongbridgeCredentialsModal`、Updater、Workspace Recovery）必须通过 `OverlayPortal` 使用 `ModalShell`（预设 `Confirm 400px` / `Form 520–640px`（`LongbridgeCredentialsModal` 为 `520px`）/ `SplitPicker 760–960px`（`TradingSelector` `760px`、`PredictionSelector` `960px`，未连接数据源右侧原地展示连接卡），`44px` 头部 + `X` + `12px` body 与 header/footer 水平内边距 + 可选 `48px` 页脚）或 `ConfirmDialog`。
  * 全部弹出面板（`ConnectionCenter`、`workspace_popover`、`StatusBar` `SessionsPopover`）必须使用 `ui::controls::overlay::Popover`（默认内边距 `sp.sm = 8px`；`SessionsPopover` 宽 `420px`，`PopupSide::Top` + `PopupAlign::Start`；`ConnectionCenter` 宽 `356px`，`PopupSide::Top` + `PopupAlign::End`）。
  * 全部垂直滚动列表、选择器（`TradingSelector`、`PredictionSelector`）、更新说明（`updater/dialog.rs`）、设置页与弹出面板统一使用 `ScrollArea`（`ScrollAreaHandle`）或持久化 `OverlayScrollbar`（`OverlayScrollbarHandle`：`3px` 静止胶囊 / `12px` 边缘悬停区 `140ms EaseOut` 展宽至 `6px` 且两端各延展 `6px` / `10px × exp_len` 命中目标与空白轨道 100% 点击穿透 / 零右侧滚动条预留槽）；禁止调用 `always_visible`、`always_show_scrollbar`、`scrollbar_width` 或对垂直滚动使用裸 `.enable_scroll(..., ScrollAxes::Vertical | Both)`（由 `cargo xtask audit` `upper-raw-vertical-scroll` 强制拦截；单行水平条允许 `ScrollAxes::Horizontal`）。
  * 设置页统一采用 `SectionCard`（默认内边距 `sp.md = 12px`、间距 `sp.sm = 8px`）+ `SettingRow`（右对齐定宽 `Select` `<12`、`Combobox` `>=12`、`RadioGroup` 或 `Switch`）；禁止在 `SettingRow` 中使用 `SegmentedControl`，禁止保留内联展开假下拉（`mount_dropdown_trigger`/`mount_dropdown_list`）或残缺密码框（`mount_secret_field`，统一改用原生遮罩 `SecretInput`）；输入框禁用静态 `.focused(true)` 视觉覆写，点击外部或窗口失焦时应自然失焦。
* **非阻塞反馈与全局快捷键路由**：
  * 异步保存/网络错误统一路由至顶部正中（`TitleBar` 下方 `top = 48px`、`320px` 宽 `column_reverse()`、`OverlayDirection::FromTop`）的 `ToastHost`（最多 3 条、不抢占焦点）、`AlertBanner` 或 `FormField` 行内错误，禁止阻塞式 `SaveError` 对话框（`mount_save_error_dialog`）。
  * `ShellApp::handle_global_shortcut` 在任意 `OverlayPortal` 浮层打开时不得提前吞掉 `KeyCode::Escape`，必须交由 `window.handle_input` 逐层弹出最顶层浮层并恢复焦点。
* **零裸 Token 与图标边界**：
  * 生产代码严禁出现裸 `Color::*`、裸字体大小/族、裸 `px(...)` 圆角、`Density` / `UiDensity` 及被锁定的底层弹窗 API。
  * 仅 `crates/kytrix/src/brand.rs` 允许加载仓库顶层 `assets/branding/kytrix_*.svg` 品牌标识（`crates/ui/assets/branding/` 仅存放交易场所/venue 标识）；其余 UI 图标一律通过 `ui::kit::icon::IconName` 使用。

## 2. 工程、测试与审计门禁（遵循 `docs/testing/00-constitution.md`）

* 零注释：所有 `.rs` 文件严禁任何注释。
* 集成测试收拢为单一入口 `crates/kytrix/tests/integration/main.rs`（`8` 个测试模块 + `harness` 辅助模块，基于 `widget::headless::WidgetHarness`、`InMemoryKytrixHub`、`InMemoryMarketHub`），包含 `tests/integration/perf_invariants.rs` 中的 `13` 项零抖动结构性不变量；性能门禁 `benches/perf_gate.rs` 包含 `21` 项延迟红线指标；白盒单测位于 `src/brand_tests.rs` 与 `src/chrome/titlebar_tests.rs`。
* 除根目录 `AGENTS.md` 全局验收标准外，验收必过 `cargo xtask audit`、`cargo test -p kytrix`、`cargo xtask perf-gate --package kytrix` 与 `cargo build -p kytrix --examples`。
