# 发行版（Editions）：核心版 / 标准版 / 拓展版

> 单一真源：仓库根 [editions.json](../editions.json)。面板分配、默认档、后端域都在那里；改版本边界只改这一处并跑门禁。

## 1. 三个版本

| 版本 | id | 定位 | 面板数 | 后端可选域 |
|---|---|---|---|---|
| 核心版 Core | `core` | 最基础的飞行监控、参数、任务与动作；**RTK、GPS 完整性与 MAVLink 签名全系标配** | 12 | 无（不含 ai / recorder / firmware / logtools / tuning） |
| 标准版 Standard | `standard` | 核心版 + 日常作业、校准、日志分析、文件管理、固件刷写、RTSP 视频（H.264 / H.265 / HUD / G.711）与天线跟踪器；**RTK / 签名面板标配** | 43 | firmware、logtools、tuning |
| 拓展版 Extended | `extended`（默认） | 标准版 + 专业调校、MAVLink 控制台、串口 / DShot 直通、**内置 ROS 2 数据源（Foxglove Bridge 只读）**、舵机/继电器全量配置、MCAP/Foxglove、站内 AI；**RTK / 签名面板标配** | 52 | 全部 |

每档在 `editions.json` 的 `panels` 是相对上一档的增量（core 列全部本档面板，standard/extended 列追加面板）。当前分配：

- **core（12）**：hud、map、plot、status、messages、params、actions、table、raw、rtk、gnss（“GPS 完整性”：解析 MAVLink 441 GNSS_INTEGRITY 的干扰/欺骗/认证/RAIM 指示）、signing（“MAVLink 签名”：实时状态/计数 + 离线原始帧 SHA-256/48 验签）。地图面板内只保留基础航点编辑/上传/下载，模板、统计、变换、KML/JSON 导入导出、ROI 工具在核心版不渲染。
- **standard（追加 31）**：camera、fence、rally、accelcal、compasscal、calib、osd、rc、airframe、actuators、preflight、wizard、backup、log、**files**（文件管理：本机日志 / 固件缓存 / 导出文件 / 瓦片缓存统一浏览、导入、下载、改名与清理）、scene3d、firmware、**video**、**tracker**（天线指向解算：方位角 / 俯仰角 / 斜距，只给角度不驱动硬件），以及 12 个常用声明式参数面板（飞行模式、失效保护、遥控输入、围栏参数、串口、消息速率、日志记录、EKF、通知、返航、电机、降落）。
- **extended（追加 9）**：pid、spectrum、streamrates、joystick、console、passthrough（串口直通 + DShot/BLHeli 4way 直通）、ros（内置 ROS 2 数据源：Foxglove Bridge 只读客户端 / Topic 浏览 / Raw / 曲线）、def-servo、def-relay。

## 2. 后端：Cargo feature

`gcsd` / `server` 共用：

```toml
[features]
default = ["edition-extended"]
edition-core = []
edition-standard = ["edition-core", "domain-firmware", "domain-logtools", "domain-tuning", "server/edition-standard"]
edition-extended = ["edition-standard", "domain-ai", "domain-recorder", "domain-ros", "server/edition-extended"]
```

| 域 feature | 排除/保留内容 |
|---|---|
| `domain-ai` | 站内 AI、MCP 路由、`agent_bridge`；core/standard 排除 `agent` crate |
| `domain-recorder` | MCAP 录制、Foxglove 端点、`--record`/`--foxglove-listen`、`mcap:` 回放；core/standard 排除 `recorder`/`mcap`/`foxglove`。`--source mcap:` 在非 recorder 档明确报错 |
| `domain-ros` | 内置 ROS 2 数据源（`ros2.rs` / `ros_bridge.rs` + `tokio-tungstenite`）、`ros` 面板；仅拓展版启用，core/standard 的 WS 命令回 `not_supported` |
| `domain-firmware` | 固件刷写、`/firmware/*` 路由；core 排除 `firmware` crate |
| `domain-logtools` | 日志文件分析（`log.list/open/series/track/params/...`、`/logs/import`、gcsd `replay`）；core 排除 `logparse`，对应 WS 请求回 `log.error/not_supported`；`log.remote.*` 机载日志下载协议与 `--record-tlog` 仍保留 |
| `domain-tuning` | 当前没有独立 server 路由；standard 起链接 `tuning` crate（`gcsd` 重新导出） |

**RTK 不做 feature 开关**：`rtk` 面板在 core，`/rtk/*`、NTRIP/RTCM 注入与 gcsd RTK 分支三档都编译。

`hello` 帧带 `edition` 字段（`core`/`standard`/`extended`），`gcsd --version` 输出如 `gcsd 0.3.0 (edition: core)`。

## 3. 前端：构建期 `VITE_EDITION`

- `web/src/studio/edition.ts` 读取 `editions.json`，以构建期环境变量 `VITE_EDITION` 选择发行版；未设置/非法回退 `default`（extended），所以现有开发与全部测试默认仍是全量。
- `registry.ts` 导出按当前档过滤后的 `PANELS` / `PANEL_GROUPS`；`presets.ts` 的 `PRESETS` 按档裁剪（非法面板剔除、split 重新归一化、全禁用预设移除）；`panelMigration.sanitizeLayout` 让低档打开高档保存的布局时不白屏。
- `App.svelte`：`AiDock` 仅 extended 挂载；顶栏显示当前发行版名。`MapPanel.svelte`：`editionAtLeast('standard')` 控制模板/统计/变换/文件/ROI 工具。
- 能力门控是构建期常量（`VITE_EDITION`）；三档前端资源的按档拆包结果见 web 构建产物（`web/dist`）。

## 4. 构建与验证

```powershell
# 构建某档：先前端（VITE_EDITION）再后端（--no-default-features --features edition-<id>）
node scripts/build-edition.mjs core
node scripts/build-edition.mjs standard
node scripts/build-edition.mjs extended      # 默认；最后执行以恢复 web/dist 与 target/debug/gcsd.exe
# 只做前端 / 只做后端
node scripts/build-edition.mjs core --web-only
node scripts/build-edition.mjs core --rust-only
```

- 前端测试：`pnpm test`（含 `scripts/test-edition.mjs`：清单与 registry 面板一一对应、累计 12/43/52、RTK/GNSS/signing 全档、三档预设裁剪、别名、布局净化）。
- 后端：`cargo check -p gcsd --no-default-features --features edition-{core,standard,extended} --all-targets --offline`；`cargo tree -p gcsd --no-default-features --features edition-core -i agent`（firmware/recorder/tuning/logparse/mcap/foxglove 同理）应显示不在依赖树。
- CI（`.github/workflows/ci.yml`）在 rust job 里额外检查 core/standard 编译，在 web job 里额外构建 core/standard 前端。

## 4.1 视频功能（Standard / Extended）

- 视频源是**标准版与拓展版**能力，核心版不含 `video` 面板；RTK 不因此变化（仍三档标配）。
- 协议与接线见 [proto/video.md](../proto/video.md)：Rust `crates/media`（纯协议）+ `server::video*` 从 RTSP-over-TCP 拉 H.264 / H.265 → RTP 重组 / AVCC(hvcC) → 共享分发；可选 G.711 PCMU/PCMA 音轨（interleaved=2–3）转 `kind=3` 二进制帧；控制帧 `video.configure/video.get/video.state`（经 `/ws`），数据面独立 `GET /video/ws`。
- 前端 `videoFeed.ts` + `VideoPanel.svelte`：WebCodecs 解码到 Canvas、HUD 遥测叠加（字段 / 位置 / 透明度可配，截图可选含 HUD）、音频默认静音需用户手势解锁、截图、全屏、断线重连；URL 存本机 localStorage；WebCodecs 不可用（如 Linux WebKitGTK）时面板给出不支持提示。
- 当前能力边界：仅 RTSP/TCP interleaved、仅 Basic 认证（无 Digest/rtsps）、无 UDP 组播、无 PLI 关键帧请求、无 RTP 重排序缓冲；H.265 / HUD / 音频已实现但待真实相机与浏览器人工验证；详见 proto/video.md §5。

## 5. 分支与发布约定

- **只有一条主干 `main` + 短期 `feat/*` / `fix/*` 分支**；版本差异是构建配置，不建 core/standard/extended 长期分支。
- 同一版本号（workspace 单一版本来源）的一个 tag（如 `v0.3.0`）产出三套产物：`RGCS-Core_0.3.0_*`、`RGCS-Standard_0.3.0_*`、`RGCS-Extended_0.3.0_*`；修复发 `0.3.1` 时三套一起重发，版本不漂移。
- 需要并行维护旧 minor 时才从 tag 切 `release/0.3`，只接受从 main cherry-pick 的修复。
- 发版与打包现状（完整流程见 [DEVELOPMENT.md §7](DEVELOPMENT.md)）：
  - `scripts/build-edition.mjs <core|standard|extended>` 仍负责产出 `web/dist` 与 `target/debug/gcsd`（前端按 `VITE_EDITION` 构建；组件/静态资源的按档拆包见 web 构建产物）。
  - 桌面与 Android 壳已按档接入：`desktop/Cargo.toml` 定义 `edition-core` / `edition-standard` / `edition-extended`（默认 extended），并向仅存在于移动 target 的 `gcsd` 转发对应 edition feature（`gcsd` 的默认 features 已关，避免与 extended 取并集）；`desktop/src/lib.rs` 把只有 recorder 域存在的 `RunConfig.record` / `foxglove_listen` 用 `#[cfg(feature = "domain-recorder")]` 对齐。`scripts/build-desktop.ps1 -Edition <id>` 按同档构建前端（`VITE_EDITION`）、`gcsd` sidecar（`--no-default-features --features edition-<id>`）与 Tauri 壳，并把安装包归档为 `dist/desktop/<Core|Standard|Extended>/RGCS-<English>_<ver>_x64-setup.exe`（或 `_x64_en-US.msi` 等）；`scripts/build-android.ps1 -Edition <id>` 按同档构建前端与内嵌后端/APK，并把 APK 归档为 `dist/android/<Core|Standard|Extended>/RGCS-<English>_<ver>_arm64-v8a[-debug].apk`。
  - `.github/workflows/release.yml`：`push` tag `v*` 或手动 `workflow_dispatch`（`edition=all|core|standard|extended`）触发；先跑门禁（Rust fmt/clippy/test、前端 tsc/check/test/lint/format/build、契约脚本），再构建 `edition × windows-latest / ubuntu-latest / ubuntu-24.04-arm` 的 `gcsd` 与各档前端包 `web-dist-<edition>.tar.gz`；仅 `refs/tags/v*` 上运行 release job（`contents: write`）创建/更新 GitHub Release 并上传全部 artifacts。同一 tag 同一版本产出三档，如 `RGCS-Core_0.3.0_windows-x64.zip`、`RGCS-Core_0.3.0_linux-x64.tar.gz`、`RGCS-Core_0.3.0_linux-arm64.tar.gz`（归档内含同名目录与 `gcsd` / `gcsd.exe`）。
  - NSIS/MSI 安装包与 Android APK 仍需在具备 Windows 桌面工具链 / Android SDK·NDK·JDK17 的机器上由上述脚本本地构建，再用 `gh release upload <tag> <file>` 手动上传到对应 Release（workflow 中已注明，不在 CI 中强行构建）。
  - 已验证范围（2026-12-15 更新）：`desktop` 三档 feature 的 Windows `cargo check` 通过；Android（`aarch64-linux-android`）目标 `edition-core` / `edition-extended` `cargo check` 通过；GitHub Actions `v0.3.0` 发布流水线已成功产出三档 `gcsd` 归档与 `web-dist`；`scripts/build-desktop.ps1 -Edition extended` 已实跑产出 `dist/desktop/Extended/RGCS-Extended_0.3.0_x64-setup.exe` 并完成本机升级安装（安装后 `gcsd --version` 为 `0.3.0 (edition: extended)`，能启动桌面端并拉起 sidecar）。MSI、Android APK 实包仍未实跑。
- 许可证：GPL-3.0-or-later。每档对外分发二进制时，按许可证提供对应 tag 的完整源码与构建说明。
