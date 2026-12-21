# 交接说明

> 最后更新：2026-12-19。先读这一页，10 分钟把项目跑起来并知道该改哪里。
> 当下状态与证据：[SUMMARY.md](SUMMARY.md) / [ACCEPTANCE.md](ACCEPTANCE.md)；
> 对标缺口：[GAP-MP-QGC.md](GAP-MP-QGC.md)；过程记录：[PROGRESS.md](PROGRESS.md)；
> 踩坑：[PITFALLS.md](PITFALLS.md)；取舍：[DECISIONS.md](DECISIONS.md)。

---

## 1. 十分钟跑起来

前置：Rust 1.85+、Node 20+ / pnpm；可选 SITL（回归脚本需要）。

```powershell
# 前端
cd web && pnpm install && pnpm build && cd ..

# 启动后端（SITL 默认入口 TCP 5760）
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --web web/dist
# 浏览器打开 http://127.0.0.1:8080

# 三档发行版构建
node scripts/build-edition.mjs extended            # 前端 + gcsd feature
pwsh -File scripts/build-desktop.ps1 -Edition extended   # Windows NSIS 安装包
node scripts/build-android.ps1 -Edition extended   # Android APK
node scripts/clean-dev.mjs                        # 磁盘占用只读报告；--all 清 target / 临时目录等（见 DEVELOPMENT §6.1）
```

常用验证：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --offline                 # 1080 passed (2026-12-19)
cd web; pnpm check; pnpm lint; pnpm test; pnpm format:check; pnpm build   # 381 passed
node scripts/check-dsl-types.mjs; node scripts/check-doc-counts.mjs; ...
powershell -File scripts/pre-commit.ps1          # 提交前门禁（以脚本内 Step 为准）
```

回归脚本（需要 SITL + gcsd 在跑，或按脚本提示准备端口）：

- `node scripts/regression.mjs`：端到端业务回归；
- `node scripts/transport-e2e.mjs`：传输层；
- `node scripts/video-browser-e2e.mjs`：视频浏览器 E2E（假 RTSP 或 `--rtsp-url`）；
- `node scripts/probe-check.mjs`：验证探针自检。

连真机串口：`gcsd --source serial:COM7:57600 --web web/dist`（Windows COM10+ 自动规范为 `\\.\COM10`）。
局域网需 `--listen 0.0.0.0:8080 --token <随机串>` 并在浏览器带 `?token=`。

---

## 2. 代码地图：改什么去哪里

| 想改什么 | 去哪里 | 注意 |
|---|---|---|
| MAVLink 编解码 / 方言 / 签名 | `crates/mav-core`（`session.rs`、`signing.rs`） | v1/v2 必须逐帧判断（PITFALLS A1）；签名开启后出站固定 v2 签名帧 |
| 传输（tcp/udp/串口/BLE/回放） | `crates/transport` | Windows 串口需 `\\.\` 前缀（PITFALLS E2b） |
| 遥测字段 | `crates/telemetry/src/fields.rs` + `proto/frames.md` | 两处同时改，用 `check-frame-fields` / `check-raw-contract` 验证 |
| WebSocket / REST 控制面 | `crates/server/src/lib.rs` + `hub.rs` + `*_cmd.rs` | 新命令要注册 Hub 通道并在 `clear_link_channels` 清空 |
| gcsd 链路装配与 pump | `crates/gcsd/src/lib.rs` | 命令通道在 pump 内创建、注册到 Hub；链路结束发终止帧 |
| 串口直通 | `crates/gcsd/src/console_link.rs`（`SerialPassthrough`）+ `lib.rs` pump | MAVLink `SERIAL_CONTROL`；SHELL 与串口设备按 device 分流，见 `proto/passthrough.md` |
| DShot / BLHeli 4way 直通 | `crates/gcsd/src/blheli_link.rs` + `rawgate.rs` + `mav-core/src/session.rs` | 原始字节绕过 MAVLink；直通期间挂起心跳超时判断、看门狗用 `Hub::pump_ticks` |
| 参数 | `crates/params` | 拉取状态机 + 串行写入队列 |
| 任务 | `crates/mission` | seq=0 是 home（PITFALLS A7） |
| 日志解析 / 导出 | `crates/logparse` | DataFlash / tlog / ULog / MCAP；日志下载在 `gcsd/src/log_link.rs` |
| 固件刷写 | `crates/firmware` + `server/src/firmware_api.rs` | bootloader 协议与 PX4 版本索引 |
| 视频 | `crates/media`（RTSP/SDP/RTP/H264/H265/G711 协议）+ `server/src/video*.rs` + `web/src/studio/videoFeed.ts` / `videoOverlay.ts` / `audioSink.ts` / `panels/VideoPanel.svelte` | H.264 + H.265 RTSP/TCP Basic、HUD 叠加、G.711 音频；Chromium WebCodecs / Web Audio；RTSP-UDP/Digest/RTSPS 未做 |
| 天线跟踪器 | `server/src/tracker.rs` + `web/src/studio/trackerFeed.ts` / `trackerView.ts` / `panels/TrackerPanel.svelte` | 球面方位角 + Haversine + 曲率俯仰解算；只给角度不驱动硬件 |
| 调校 | `crates/tuning` | PID / 带宽 / 频谱 |
| MCP / AI | `crates/agent` + `gcsd/src/agent_bridge.rs` | 仅拓展版 `domain-ai` |
| 面板注册 / 预设 | `web/src/studio/registry.ts`、`presets.ts`、`editions.json` | 新面板要分档、进预设，并跑 `check-doc-counts` / `test-edition` / `test-presets` |
| 声明式参数面板 | `web/src/studio/panels/defs/*.json` | 一份 JSON 驱动 `PanelEditor.svelte`；字段类型见 PANEL_DSL |
| 参数元数据 | `data/apm.pdef.xml`、`data/px4/*.xml` | 外部来源数据；更新后跑 `check-dsl-types` / `check-i18n` |
| 地图 | `web/src/render/map.ts`、`server/src/tiles.rs` | GCJ-02 先偏移再投影（PROVIDERS §0） |
| 原生壳 | `desktop/`（Tauri 2，spawn `gcsd` sidecar）；Android 内嵌 `gcsd::run` | sidecar 文件必须带 target triple 后缀 |

---

## 3. 铁律

1. **契约单点维护**：`proto/*.md` 是真相；改帧格式同时改 `protocol.rs` / `decode.ts` 并跑契约检查。
2. **面板优先声明式**：常用配置用 JSON 定义；复杂交互才写独立 Svelte 面板，并遵守三档分档与预设覆盖测试。
3. **测出来的才算数**：任何「应该没问题」都要落到命令或数字；未验证项如实写进 SUMMARY / GAP / ACCEPTANCE。
4. **升级不能静默改行为**：兼容旧 `localStorage` 前缀、数据目录与 `rgcs.*` 标识。

---

## 4. 已知边界（别当成已完成）

| 项 | 状态 | 缺什么 |
|---|---|---|
| 与 Mission Planner 互传航线 | 🟡 自测闭环通过 | MP 客户端实测 |
| 与 MP 日志解析对比 | 🟡 自测通过 | MP 结果样本 |
| 真机局域网 / iPad | 🟡 服务端 + 鉴权已验证 | 真实设备与防火墙放行 |
| Android APK | 🟡 构建脚本与目标编译通过 | 真机验证；本地 `scripts/build-android.ps1 -Edition ...` |
| 多边形围栏 / Rally | 🟢 已修复过渡 STATUSTEXT 误中止并完成上传握手 | SITL 回归历史 12 项中 1 条旧断言待同步 |
| 遥控通道有数据渲染 / 相机云台动作 / 六面校准完整回路 | 🟡 依赖硬件 | 真机或接收机 / 云台 / 场地 |
| MAVLink 签名 | 🟢 协议、设置、假飞控冒烟通过；真实 PX4 1.18.0-rc 同密钥联调通过（测试后恢复默认关闭） | 跨设备时钟偏差未专门测试 |
| GPS 完整性 | 🟡 解析、面板、单测完成 | 实际发送 `GNSS_INTEGRITY` 的接收机 / 固件 |
| SERVO / RELAY 参数 | 🟡 官方 pdef 已替换、面板齐备 | 真机写入验证 |
| 串口 / DShot 直通 | 🟡 假飞控 WS 端到端 14 项通过；电调调参假电调单测 19 项通过 | 真实串口外设 / 电调 / 飞控；含 AM32 / BLHeli_S 电调调参，不含固件刷写（BLHeli_32 / Bluejay / JESC 拒绝写入） |
| 地形剖面 / 地形跟随重算 | 🟡 协议、纯计算、前端交互与单测完成 | 真机地形数据 / 固件跟随联调；`baked` 段间凸起不保证 |
| GeoTAG 影像打点 / NMEA 输出 | 🟢 代码 + 单测完成 | GeoTAG 用 PNG tEXt（非 EXIF），第三方工具兼容性待验；NMEA 走 UDP，需外部串口服务器转接 |
| 空中交通（ADS-B / Remote ID） | 🟡 raw 解析、去重/TTL、面板与地图标记、8 项单测完成 | 机上接收机经 MAVLink 透传才能见到目标；只展示不做避让结论，地图图层默认关闭 |
| 相机 / 云台 v2（角度 / ROI / 距离触发 + 姿态回读） | 🟡 白名单/映射/校验 + 4 项 Rust、5 项前端单测完成 | 真机云台动作与回执；只放行角度模式（JSON 不传 NaN） |
| 天线跟踪器（指向解算 + 罗盘面板） | 🟢 代码 + 单测完成 | 只给目标角度不驱动硬件；未接真实跟踪器；PX4 component metadata 在线下发仍 🔴 未做，见 GAP |
| SITL/HIL 启动管理、多机管理、插件/Python、macOS/iOS | ⛔ 明确不做 | 产品边界 |

---

## 5. 出问题先看哪里

| 现象 | 先查 | 多半是 |
|---|---|---|
| 回归某项超时 | SITL 是否还在跑 | SITL 在最后一个 GCS 断开后会退出 |
| 页面空白 | 浏览器 console / `/healthz` | 后端没起或 `web/dist` 未构建 |
| 参数表空 | 顶栏链路状态 | 没连上飞控 / 回放源没有参数 |
| 局域网打不开 | `--listen` → `--token` + `?token=` → 防火墙 | 鉴权或防火墙 |
| 直通把链路弄断 | 是否同时开了串口直通与 DShot 直通 / 飞控是否支持 BLHeli 4way | 两者互斥；需 `SERVO_BLH_AUTO` 或 `SERVO_BLH_MASK` 且未解锁 |
| 视频无画面 | 浏览器是否 Chromium 内核（WebCodecs）、RTSP 源是否 H.264/H.265 over TCP | Linux WebKitGTK 不支持 WebCodecs |
| 视频无声音 | 音轨是否 PCMU/PCMA、是否点了「音频开」解锁 Web Audio、浏览器是否支持 AudioContext | AAC/Opus 音轨当前忽略 |
| 天线跟踪器无指向 | 是否配置有效天线坐标并启用、飞行器是否有 GPS 定位（fix≥2）、可配合 NMEA 输出把位置发给外部跟踪器 | 只解算不驱动硬件 |

更详细的设计与决策按需跳转各文档；修改前先读对应 `proto/*.md` 与 PITFALLS 相关条目。
