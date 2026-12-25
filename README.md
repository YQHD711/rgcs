# RGCS — Rust Ground Control Station

[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange.svg?logo=rust)](Cargo.toml)
[![License: GPL v3+](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Svelte 5](https://img.shields.io/badge/UI-Svelte%205%20%2B%20TypeScript-ff3e00.svg)](web/package.json)
[![Release](https://img.shields.io/github/v/release/YQHD711/rgcs)](https://github.com/YQHD711/rgcs/releases)

**RGCS 是用 Rust 编写的高性能、跨平台 ArduPilot / PX4 地面站。**
后端以 Rust（Tokio 异步运行时）实现 MAVLink 协议栈、链路管理、参数 / 任务 / 日志 / 固件 / 视频与安全能力，
编译为单个无运行时依赖的 `gcsd` 二进制；前端使用 Svelte 5 + TypeScript，桌面壳使用 Tauri 2。
同一份 Rust 内核同时服务浏览器、Windows 桌面、Linux（含 Jetson）与 Android。

> **为什么是 Rust**：内存安全与零 GC 停顿让地面站在长时间遥测与日志解析中保持稳定；
> 零成本抽象与无运行时让 `gcsd` 以单个可执行文件分发；`tokio` + `axum` 提供高并发 WebSocket 与多客户端推送；
> 所有协议解析都配有单元测试——当前工作区 **1243 项 Rust 测试、0 失败**，`clippy -D warnings` 零告警。

## 亮点

- **Rust 内核**：14 个 crate，覆盖 MAVLink v1/v2（含 v2 消息签名）、传输、遥测聚合、参数、任务、日志解析、固件刷写、调校、媒体协议、MCP / AI 与主守护进程 `gcsd`。
- **一套后端、四种形态**：Web、Windows 桌面（Tauri 2）、Linux / Jetson、Android 共用同一套 `gcsd` 与前端。
- **内置 Studio 工作台（拓展版）**：把 Foxglove Studio 式的分析体验直接做进 RGCS——可拖拽布局、20 套预设、多曲线 Plot、Raw Messages、Table、3D、视频、参数与日志分析、时间轴回放、MCAP 录制，全部在本地完成，不把数据交给外部 Foxglove 软件。
- **内置 ROS 2 数据源（拓展版）**：直接连接 `foxglove_bridge`（只读 WebSocket 客户端），内置 Topic/Schema 浏览器、订阅管理与专用视图——`sensor_msgs/Image` / `CompressedImage` 图像、`OccupancyGrid` 栅格地图、`LaserScan` 激光扫描、`PointCloud2` 点云（XY/XZ/YZ 投影）、`std_msgs/String` / `rcl_interfaces/Log` 文本日志、`DiagnosticArray` 诊断，并保留 Raw JSON 树与数值曲线；支持 `ros2msg` + CDR 与 JSON，不依赖外部 Foxglove Studio。
- **原生日志分析工具（标准版/拓展版）**：用 RGCS 自己的 Rust 算法 + Svelte 视图对标 ArduPilot WebTools 与 PX4 Flight Review 的效果——日志分析面板「工具」页签已含 15 个原生工具（含 PX4 飞行回顾 `.ulg` 原生分析 + 按固件自动分类的日志列表，按日志类型自动匹配）：一期 MAGFit、滤波器审查、PID 审查、滤波器工具、硬件报告、日志查找器；二期流统计、旋转检查、S 曲线规划、运动学工具、空速拟合、地理围栏生成器、推力曲线、解析调参（三期 AI/视频/实时/SysID 在目录中标注）；独立「OSD 屏幕」面板（离线 JSON/.param + 链路读写）、固件面板 USB DFU 入口；DFU/OSD 不依赖浏览器 WebUSB/WebSerial。设计与验收见 [docs/NATIVE-ANALYSIS.md](docs/NATIVE-ANALYSIS.md)。
- **三档发行版**：核心版 Core / 标准版 Standard / 拓展版 Extended，按档裁剪面板与后端 Cargo feature（[EDITIONS.md](docs/EDITIONS.md)）。
- **统一连接管理**：自动探测把用户候选（`settings.auto_connect`）、上次成功端点与默认枚举**全部候选同时高并发**（上限 32，首个完整 CRC 正确的 MAVLink 帧胜出，其余立即取消；串口 3 s 窗口内循环重开重试）；失败重试间隔可在设置面板配置（默认 3 s，`0` = 只试一轮）；探测中/重试中可随时停止；`link.status` 带探测进度、重试倒计时与 `last_ok/recent`（D-026/D-027）；连接弹窗在视口内可滚动，可点外部 / `Esc` / 「×」关闭。
- **全局界面 i18n（P1/P2/P3 首块，D-028/D-029/D-030）**：英文源词典 `web/src/locales/en.json` + `zh-CN.json` 各 7189 key（默认 zh-CN，可一键切换、即切即生效）；外壳（顶栏/更多菜单/连接弹窗/预设显示名）与连接文案走 `t('key', {params})`；连接族错误改为稳定 `error_code` + `error_params` + 英文回退，前端按 `errors.<code>` 渲染 `.lerr`/tooltip（EN 下连接弹窗含错误块无中文）；`scripts/check-ui-i18n.mjs` 守 key/占位符/引用与硬编码中文 baseline（只许降不许升）。D-031 已全量迁完剩余 142 个前端文件（面板/分析视图/数据层/声明式 defs/参数名/地图源名/文件根/DFU/命令与 passthrough 已知错误）；EN 下 20/20 预设整页无中文、无裸 key。**Rust 后端 i18n（D-032，全量清零）**：新增 `crates/i18n`（`be.*` **2501 条**）+ WS `lang.set`/cookie/HTTP locale 传播，已迁 logtools、server（HTTP + WS 控制域）、gcsd、mission、media、telemetry、recorder、firmware、logparse、tuning、transport、params、mav-core、agent；`mission/template.rs` 改 key 源数据，日志/断言/测试/示例/诊断英文；**rust 硬编码 0 字**；web 余 666 字均为内部逻辑值/匹配模式（不显示）。
- **完整飞行链路**：TCP / UDP / 串口 / BLE，遥测 HUD、地图（GCJ-02、多源瓦片）、曲线、3D 场景、原始消息、**全量数值表**（78 项归一化快照 + 全部已收到消息的原始字段，数组逐项展开、非数值一并展示、可按消息/字段过滤）、任务上下传、命令白名单与 ACK。
- **参数与日志**：ArduPilot pdef 4691 项 / PX4 `parameters.xml` 3092 项中文参数元数据；DataFlash `.bin`、`.tlog`、ULog、MCAP 导入与回放；**集中式文件管理面板**（日志 / 固件缓存 / 导出文件 / 瓦片缓存四类目录统一浏览占用、导入、下载、改名、批量删除与旧文件清理）与统一导出落盘。
- **固件刷写**：ArduPilot / PX4 `.apj` / `.px4` / `.bin` 经 bootloader 擦写与 CRC 校验，支持 AP ↔ PX4 互刷与 PX4 官方版本列表。
- **安全与诊断**：MAVLink v2 消息签名（面板内配置启用/密钥/Link ID/严格模式 + 实时状态/计数 + 离线原始帧验签器）、`GNSS_INTEGRITY` 干扰 / 欺骗指示、MAVLink Console（ArduPilot / PX4 shell）、串口直通，电调配置 / DShot 直通（飞控链路 ArduPilot BLHeli 4way / PX4 `SERIAL_CONTROL` ESC 通道，或本机独立串口直连；含 AM32 / BLHeli_S 电调调参与 PX4 电调指令）。
- **拓展能力**：RTK / NTRIP 与 RTCM 注入、RTSP-over-TCP H.264 视频（WebCodecs）、测绘航线模板 / KML / ROI、QGC `.plan` 与 Mission Planner `.waypoints` 任务互导、围栏与 Rally、舵机 / 继电器全量配置、PID / 频谱 / 流率调校、MCP 工具层与站内 AI。

## 当前状态

**最新发布：[v0.6.0](https://github.com/YQHD711/rgcs/releases/tag/v0.6.0)**。历史版本的归档内容与附件文件名保持发布时原貌（包内界面、目录与附件名可能仍是改名前的品牌）；新构建统一为 `RGCS-*`。
发布流水线为三档产出 `gcsd` 后端归档（Windows / Linux x64 / Linux arm64）与 `web-dist-<edition>.tar.gz`；
Windows NSIS 安装包与 Android APK 由仓库脚本本地构建。

**v0.6.0 新内容（相对 v0.5.0）**

- **全量中英双语界面（i18n）**：前端 en/zh-CN 词典各 **7189 key**（顶部外壳、连接弹窗、设置抽屉、20 个预设的全部面板、声明式 defs、参数名与地图源名）；后端新增 `crates/i18n`（`be.*` **2501 key**）与 WS `lang.set` / `rgcs.locale` cookie / HTTP `locale_scope`，logtools 分析结果、服务器错误、固件/任务/参数/agent 等用户可见文案随语言即时切换。EN 下 20/20 预设整页无中文；Rust 后端硬编码中文基线 **0**；新增 `scripts/check-rust-i18n.mjs` 门禁（第 11 项）。入口 HTML 增加 `Cache-Control: no-cache` 修复升级后 WebView2 仍用旧前端缓存的问题。
- **统一连接管理（D-026 / D-027）**：`gcsd::link` 统一候选规划（用户候选 → 上次成功 → 默认枚举）、全候选高并发自动探测（首个有效 MAVLink 帧命中即取消其余，串口组 1.2 s slice）、可配置失败重试间隔（settings `link_retry_s` / 设置面板，「0 = 只试一轮」）、`last_ok`/`recent` 持久化、`link.status` 诊断字段；连接弹窗显示探测进度/重试倒计时与「停止/断开」；新增 `scripts/link-probe.mjs`（真实 SITL 25 项，已接 `probe-check`）。修复过期 `last_ok` 波特率阻塞 115200 枚举与串口反复重开致 USB CDC 掉线。
- **连接错误结构化**：`link.status` 新增 `error_code` + `error_params`（`error` 保留为英文回退）；命令/OSD/校时/文件/分析等错误与 `/settings` 响应带稳定错误码，前端按 `errors.<code>` 词典渲染（中英即时切换，旧后端回退原文）。
- **分析 / 日志 / 任务 / 视频 / 感知**：ARX-OE 模型对比与四折验证、AutoTune 分阶段波形、角速率/频响分析、外环 P 增益对比与连续模型搜索、离线 PID 候选；日志游标测量与异常区间、健康摘要、机载日志下载/筛选/排序/分页；guided 动作与地形跟随、越障检查；ADS-B / Remote ID、云台 v2、GeoTAG、NMEA 0183；H.265/HUD/音频/天线跟踪器。
- **工程与构建**：`zh-dict` 拆分、gzip/brotli 在线压缩、release LTO；`check-ui-i18n` 硬编码中文 baseline 只降不升；rustfmt/prettier 基线对齐、DCO/提交规范覆盖 main；修复 CI 新稳定版 Rust 1.101 的 clippy lint。

**v0.5.0 新内容（相对 v0.4.9）**

- **任务规划**支持凹多边形与双网格测绘、相机间距计算、航点复制和批量改速。上传前后可核对任务差异。QGC `.plan` 往返保留规划 Home、围栏与集结点附件，测绘和走廊按文件内已生成的任务指令展开。
- **地图和飞行页**增加紧凑状态栏、离线底图框选与缓存覆盖检查，以及可离线回读的航线高程剖面。
- **配置与调校**整合电机、输出与舵机、继电器入口，支持遥控校准和手动编辑、传感器安装位置与角度可视化，以及 PID 暂存和回读验证。
- **日志复盘**支持从机载下载结果直接打开分析。点击 ArduPilot DataFlash 或 PX4 ULog 中的事件可同步定位曲线和地图。

**v0.4.9 新内容（相对 v0.4.8）**：

- **集中式文件管理面板**（标准版 / 拓展版，面板总数 51）：统一浏览 `data/logs`、`data/firmware`、`data/exports`、`data/tiles` 的数量 / 占用 / 时间，支持按根导入、下载、批量删除（二次确认）、按保留天数清理旧文件与日志改名；正在解析的日志受保护（拒绝删除 / 清理 / 改名）。协议见 [proto/files.md](proto/files.md)。日志页同时新增拖拽导入、按时间与大小筛选、批量导出所选与重命名。
- **统一导出与保存**：所有面板导出统一走 `downloadBlob`——浏览器直接下载，同时尽力把副本写入服务端 `data/exports`（桌面 App / Android 可用），避免 Android 下载失败或无落盘。
- **构建与首屏优化**：前端把 ~1.6 MB 参数中文词典拆为独立 `zh-dict` chunk（主入口 2.17 MB → 约 585 kB，gzip 约 212 kB），sourcemap 改为 `RGCS_SOURCEMAP=1` 才生成（`web/dist` 约 10 MB → 3.4 MB）；后端对静态资源启用 gzip / brotli 在线压缩；release profile 启用 `lto = "thin"`、`codegen-units = 1`、`strip = "symbols"`。
- **开发磁盘占用治理**：新增 `node scripts/clean-dev.mjs`（默认只读报告；`--clean` 清理仓库根 `*.log`、`.tmp/`、`web/dist`、`web/.vite`、`data/tiles` 与忽略的 Android 构建目录；`--all` 另清 `target/`、`desktop/target/` 与工作区根 `../.tmp`；`--data-logs` 需显式开启）。本次实测清理约 245 GB（Cargo 构建产物 249.9 GB + 临时目录 11.6 GB 等）。详见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。
- **安全与架构加固**：通用文件上传同名时拒绝覆盖；瓦片清理跳过符号链接；补充服务职责、共享状态所有权、危险操作契约和平台验证矩阵；面板跨组件依赖检查纳入 CI；修复 Core 档 `log.rename` 不可达分支。

**v0.4.8 新内容（相对 v0.4.3）**：

- **内置电调调参 & 三种 4way 传输**（拓展版）：电调配置 / DShot 直通面板，共用 4way 请求与内置 AM32 / BLHeli_S（含 Bluejay）调参——读取 / 修改 / 写入并逐字节回读校验、只保留改动字节，接口查询、ESC 扫描与通用原始请求；三种传输为 ArduPilot `AP_BLHeli` 链路直通、PX4 `SERIAL_CONTROL` ESC0–7 链路桥接（`blheli.px4.*`）与本机独立串口直连（`escserial.*`）；PX4 DShot 按定时器组配置协议 / 遥测 / 磁极数并经 311 下发蜂鸣 / 旋向 / 3D，`dshot` shell 命令自动识别新旧固件命令集（PX4 ≥1.18 仅 `start / telemetry / stop / status`），写入类操作强制先勾「螺旋桨已拆除」；ESC 通道按 `PWM_AUX_FUNCn` / `PWM_MAIN_FUNCn` 显示「通道 → 输出 → 电机」映射；
- **PX4 电调直通握手超时修复与诊断**：初始化帧后等待约 2 秒启动（`settling` 期间请求排队不计超时），握手 300 ms 重发并持续累积解析迟到 / 分片回复，删除单步超时、统一等整条请求截止（前端超时 2.5–8 s，适配 BLE / 数传慢链路）；打开前检查解锁 / `PASSTHRU_EN` / 通道映射，打开后自动 `serialpassthrough status` 比对 `device_id` 并提供「检查 PX4 状态」「查看 PX4 日志」；固件未编译 `serialpassthrough`（`command not found`）直接给出原因与出路；
- **BLE（T10）遥测断断续续修复**：新增 37 msg/s 的 `BLE_STREAM_RATES`（ATTITUDE 15 Hz，仅 BLE 端点用）；BLE 看门狗改看任一合法 MAVLink 报文新鲜度，不再因心跳偶发连丢而断链；BLE 参数改用 `request_all_paced`（单读 index 0 后限速补发，不再发 `PARAM_REQUEST_LIST`；首次全量约 38–43 s，换取同步期间姿态稳定 ~15 Hz）；USB / TCP / UDP 不变；
- **顶栏真实 MAVLink 上下行流量 HUD**：显示 `下行 ↓ x KB/s · n 帧/s` / `上行 ↑ x KB/s · n 帧/s`（全部报文、v1/v2 真实帧长、1 秒窗口、1 Hz 刷新）；原「8 fps · seq · 丢 · 字段」实为页面快照指标，改名「页面诊断」移入悬停详情与「消息流速率」面板；server `stats` 新增 `rx_bytes_per_s / rx_frames_per_s / tx_bytes_per_s / tx_frames_per_s`；
- **修复**：MAVLink 终端页面滚动被卡在最底的问题；代码审查四项（PX4 shell 写入类快捷命令 / 4way 写入统一受「螺旋桨已拆除」联锁、写入失败 `needsReread`、`escserial.list` 死代码、超时错误提示同步）；
- 详见 [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) §49–§53 与 [docs/PITFALLS.md](docs/PITFALLS.md) F33–F34。

**v0.4.3 新内容（相对 v0.4.0）**：

- **原生日志分析**：新增原生 **PX4 飞行回顾**（`px4_review`，仅 `.ulg`）：PX4 Flight Review 风格的总览、12 项自动检查与姿态/高度/速度/电池/执行器/振动/EKF/GPS/RC/CPU 曲线；**按固件自动分类的日志列表**：文件页合并本机日志目录 + `QGroundControl/Logs`，按**文件内容魔数**自动识别为 **`ArduPilot 日志` / `PX4 日志`** 两个列表（不再按地面站/来源分；`.ulg`→PX4 回顾、`.bin`→AP 概要 + 17 个 AP 工具，工具页自动筛选并选中）；tlog/mcap/未识别折叠「其它文件」；列表支持勾选后「仅从列表移除」（保留磁盘、localStorage、可恢复）或「同时删除磁盘文件」（含 QGroundControl 原文件，显式确认不可恢复；当前打开先关闭）；「导入」= 复制进本机日志库并自动识别/打开/匹配分析；点击消息/字段/`＋` 自动关闭分析回到原始消息视图（自动选首条消息）；QGC 目录 49 `.ulg`+2 `.bin` 与本机日志目录均按内容分类；工具页 18 项（已上线 15 / 规划中 3）、面板 50 不变；**新增第 22 套预设「PX4 日志回顾」**（日志面板默认落在 PX4 固件列表；打开日志自动显示匹配的 PX4 回顾 / AP 概要，右侧大曲线；原「日志分析」预设默认 ArduPilot 日志列表）；MCP 增 `analysis.px4_review`；**图表可单独放大**：所有分析图表（PX4 回顾 18 张 + AP 14 个工具共 61 处）右上角 ⤢ → 全应用遮罩弹层，手势与「日志分析」大曲线 Plot 同级（左键框选放大 / 右键或 Shift 平移 / 滚轮缩放 / 双击或按钮复位 / 触屏双指缩放单指平移 / 悬浮读数 / Y 自适应）；PX4 回顾按当前可见时间区间向后端重算高分辨率（`px4_review` 的 `time_start_s/time_end_s/max_points=2000`，只更新弹层，主界面总览/检查/窗口不变；AP 工具弹层本地缩放）；同时修掉左侧栏 5 个页签被滚动条截掉的裁剪问题；详见 [docs/NATIVE-ANALYSIS.md](docs/NATIVE-ANALYSIS.md) §3.2.1/§7.6/§7.8/§7.9/§7.10 与 [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) §44–§46；
- **MCP（P0 + P1.5，35 个工具 = 20 基础 + 15 分析）**：`param.get` 诚实状态（`source: live|meta-only|stale`、`ready`、`stage`、`received/total`、`last_updated`、`value` 可 null + `value_state`；全无值 `isError` 不再看起来成功）+ 新增 `param.sync` / `param.progress`；危险工具 `guided.goto` / `actuator.test` / `command.send` **任何权限级别（含 `full`）都强制 `confirm_token`**（`full` 不再绕过危险确认），armed 前后双查；新增安全动作 `actuator.stop_all` / `cancel_command`；审计记录 `who/level/armed_before/executed` 与 function/value/command 等扁平字段（`data/agent-audit.jsonl`）；新增 `compat.check`（EGO `max_vel`/`max_acc` 或 YAML vs PX4 `MPC_*`，`g·tan(MPC_TILTMAX_AIR)` 倾角加速度，返回超限幅度、binding 与改 EGO/改飞控建议）；见 [proto/agent.md](proto/agent.md) §1.1–1.4、[docs/AGENT-MCP.md](docs/AGENT-MCP.md) §5.4 与 [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) §47；
- **高缩放下拉修复**：UI 缩放 125%/150%/175%/200% 时预设下拉不再被截断、可滚到最底并点选最后一项（`fancySelect.ts` 视口单位按布局 px 换算）；
- **修复**：删除当前打开日志被拒后的错误摘要不再被 `log.files`/`log.qgc.list` 刷新回包立即清掉；PX4 工具提示去掉「只读选择」旧措辞；`analysisCatalog` / 预设文案同步固件列表。

**v0.4.0 新内容（相对 v0.3.0）**：

- **原生日志分析工具套件**（标准版/拓展版）：一期 6 个（MAGFit、FilterReview、PIDReview、FilterTool、HardwareReport、LogFinder）+ 二期 8 个（StreamStats、RotationCheck、SCurveTool、KinematicTool、AirspeedFit、GeofenceGenerator、ThrustExpo、AnalyticTune）共 14 个原生工具（Rust 算法 + 真实黄金对标 + 原生视图）；工具页支持时间区间框选与逐工具提示；OSD 屏幕与原生 USB DFU；见 [docs/NATIVE-ANALYSIS.md](docs/NATIVE-ANALYSIS.md)；
- **MCP**：14 个分析工具接入为独立只读 MCP 工具 `analysis.<id>`，总工具数 15→29；新增 `proto/agent.md` 契约、`docs/MCP-CLIENT-SETUP.md` 与 Claude Code / Codex / Cursor 三端配置模板（stdio 默认、HTTP 备选）；
- **蓝牙修复**：识别 Microchip BM70/RN4870 透传服务、按属性选 write type、正确唤醒与整帧写入；修复 T10 连上但参数拉不到（真机 1062/1062 参数）；
- **任务格式互导**：QGC `.plan` / Mission Planner `.waypoints` 导入导出；
- MAVLink v2 消息签名与设置界面（协议层 + 状态广播 + 防重放水位落盘）；
- `GNSS_INTEGRITY`（MAVLink 441）GPS 干扰 / 欺骗 / 认证 / RAIM 指示面板（核心版标配）；
- SERVO / RELAY 参数元数据升级为 ArduPilot 官方完整定义（`SERVOx_FUNCTION` 128 项枚举等），新增全量数值表；
- 串口直通（`SERIAL_CONTROL` 的 TELEM / GPS / SERIAL0–9）与电调配置 / DShot 直通（三种传输共用 4way 请求与内置 AM32 / BLHeli_S 电调调参：读取 / 修改 / 写入并逐字节回读校验，只保留改动字节，含接口查询、ESC 扫描与通用请求；传输方式为 ArduPilot `AP_BLHeli` 链路直通、PX4 `SERIAL_CONTROL` ESC0–7 链路桥接（需 `PASSTHRU_EN=1` 并重启；PX4 开机检查后即清回 0，每次重启都要重设），或本机独立串口直连 4way 接口（不经飞控链路，回放/离线亦可用）；PX4 另支持按定时器组配置 DShot/BDShot 协议与遥测、磁极数，经 `MAV_CMD_CONFIGURE_ACTUATOR(311)` 下发蜂鸣/旋向/3D，MAVLink shell 执行 `dshot` 命令并在面板内自动识别新旧固件命令集）；
- 内置 ROS 2 数据源（拓展版）：Foxglove Bridge 只读客户端、`ros2msg` + CDR / JSON 解码、Topic/Schema 浏览、订阅、专用视图、Raw 树与数值曲线；
- 预设优化：新增串口与直通、ROS 2 数据专用布局（v0.4.0 时 21 套，v0.4.3 增至 22 套）；
- 全仓品牌与包名统一为 **RGCS**（仓库、Tauri 产品名、Android 包名、任务文件格式 `rgcs-mission`、`rgcs.*` 本机偏好键；安装包/APK 归档统一 `RGCS-*`）。

功能盘点与对标缺口见 [docs/GAP-MP-QGC.md](docs/GAP-MP-QGC.md)（🟢 24 / 🟡 4 / 🔴 6，其中 4 项为明确不做）。

## 三档发行版

| 版本 | 面板数 | 内容 |
|---|---:|---|
| **核心版 Core** | 12 | 飞行监控、地图、任务与动作、参数、原始消息、数值表、RTK、GPS 完整性、MAVLink 签名 |
| **标准版 Standard** | 43 | 核心版 + 相机、围栏、Rally、校准、装机检查、备份、日志、文件管理、3D、固件刷写、RTSP 视频（H.264 / H.265、HUD 叠加、G.711 音频）、天线跟踪器、12 个声明式参数面板 |
| **拓展版 Extended**（默认） | 52 | 标准版 + PID / 频谱 / 流率 / 虚拟摇杆、MAVLink Console、串口 / DShot 直通、舵机与继电器全量配置、**内置 Studio 工作台**（对标 Foxglove Studio：布局分屏 / Plot / Raw / Table / 3D / 时间轴回放 / MCAP 录制）、**内置 ROS 2 数据源**、站内 AI |

**52 个面板**（含 12 个声明式项），**20 套预设布局**。执行器集中管理电机、输出、舵机和继电器，传感器调校统一管理传感器配置和校准。

其中 **12 个声明式面板**（一份 JSON 驱动，7 种字段类型）覆盖常用飞控参数配置，复杂交互面板为独立 Svelte 组件。RTK、GPS 完整性与 MAVLink 签名三档标配；视频属于标准版与拓展版。
面板分配以根目录 [editions.json](editions.json) 为单一真源，详见 [docs/EDITIONS.md](docs/EDITIONS.md)。

## 下载与安装

从 [Releases](https://github.com/YQHD711/rgcs/releases) 下载对应产物：

| 平台 | 产物 | 说明 |
|---|---|---|
| Windows | `RGCS-{Core,Standard,Extended}_<ver>_windows-x64.zip` | `gcsd.exe` + `web/`，解压后运行 `gcsd.exe --web web` |
| Linux x64 / arm64 | `RGCS-{Core,Standard,Extended}_<ver>_linux-{x64,arm64}.tar.gz` | 同上，适合服务器 / Jetson Orin |
| 纯前端 | `web-dist-{core,standard,extended}.tar.gz` | 交给任意 `gcsd --web <目录>` 托管 |
| Windows 安装包 | `scripts/build-desktop.ps1 -Edition <core\|standard\|extended>` | 生成 NSIS 安装程序 `RGCS-<English>_<ver>_x64-setup.exe`（支持 `/S /D=<目录>` 静默安装） |
| Android | `scripts/build-android.ps1 -Edition <core\|standard\|extended>` | 生成 arm64-v8a APK（minSdk 24，内嵌 gcsd） |

目标平台：**Windows x64、Linux x64、Linux aarch64（Jetson Orin）、Android、Web**；不提供 macOS / iOS。

## 快速开始

从源码构建并启动 Web 版（Rust 1.85+、Node 20+ / pnpm）：

```powershell
cd web
pnpm install
pnpm build
cd ..

# 后端：连 SITL / 真机串口 / 局域网
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --web web/dist
cargo run -p gcsd -- --source serial:COM7:57600 --web web/dist
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --listen 0.0.0.0:8080 --token <随机串> --web web/dist

# 录制与回放
cargo run -p gcsd -- --source tcp:127.0.0.1:5760 --record data/run.mcap --record-tlog data/run.tlog
cargo run -p gcsd -- --source mcap:data/run.mcap --listen 127.0.0.1:8080 --web web/dist
```

浏览器打开 `http://127.0.0.1:8080`。SITL 默认入口是 TCP 5760；Windows COM10 以上会自动规范为 `\\.\COM10`。
按发行版构建：`node scripts/build-edition.mjs <core|standard|extended>`。

开发期磁盘占用报告与清理：`node scripts/clean-dev.mjs`（只读报告）；`--clean` 清理根日志 / `.tmp/` / `web/dist` / 瓦片缓存 / 忽略的 Android 构建目录；`--all` 另清 `target/`、`desktop/target/` 与工作区根 `../.tmp`（重新编译较慢）；`--data-logs` 显式清理本机日志库。默认不生成 sourcemap，需要时设 `RGCS_SOURCEMAP=1`。

## 功能一览

| 领域 | 能力 |
|---|---|
| 链路与遥测 | TCP / UDP / 串口 / BLE / tlog / MCAP / 回放数据源；60+ 遥测字段；断线重连、链路看门狗、慢客户端丢帧；动态消息流率请求 |
| 飞行与操作 | HUD、姿态 / 地图 / 3D 场景、命令白名单 + ACK、GUIDED 位置目标保持与引导动作（改高 / 设 Home / 暂停继续 / 绕圈）、空中交通态势（ADS-B / Remote ID，地图可叠加标记）、NMEA 0183 UDP 输出（GGA/RMC，对标 MP Ctrl-G）、手动控制虚拟摇杆、执行器 / 电机测试 |
| 参数 | ArduPilot 4691 项 / PX4 3092 项中文元数据；读取 / 写入 / 重试 / 校验；收藏视角；14 个声明式参数面板（7 种字段类型） |
| 任务与规划 | 任务上下传、地图编辑、测绘模板（网格 / 走廊 / 结构）、地形剖面与地形跟随重算（`baked` / 地形高度基准）、KML / JSON 导入导出、QGC `.plan` 与 Mission Planner `.waypoints` 互导（SimpleItem / 12 列任务项）、ROI、围栏、Rally、Home 与返航 / 降落命令、相机 / 云台 v2（角度 / ROI / 距离触发 + 姿态回读）、GeoTAG 影像打点（坐标写入 PNG + JSON sidecar） |
| 校准与装机 | 加速度计六面校准、罗盘校准、传感器校准合集、RC / 机架 / 执行器、装机检查、配置备份恢复 |
| 日志与分析 | DataFlash `.bin` / `.tlog` / ULog / MCAP；曲线、字段统计、机载日志下载；回放控制；日志导入与回放 |
| 固件 | ArduPilot 官方索引、PX4 版本索引（stable / beta）、URL、本机文件；bootloader 擦写、CRC 校验、AP ↔ PX4 互刷 |
| 定位与安全 | RTK / NTRIP、RTCM 注入、RTK 数据面；GPS 完整性（GNSS_INTEGRITY）、MAVLink v2 签名（会话验签/防重放/时间戳水位 + 前端实时状态与离线原始帧验签）、围栏与失效保护参数面板 |
| 视频与载荷 | RTSP-over-TCP H.264 → WebCodecs 解码、截图、全屏、重连、按需关键帧；相机 / 云台 / 载荷命令 |
| 专业调校 | PID / 带宽分析、频谱与 IMU 振动、消息流率、参数调校、舵机 / 继电器全量配置、串口 / DShot 直通、MAVLink Console |
| ROS 2 接入 | 拓展版内置只读 Foxglove Bridge 客户端：频道发现 / 订阅、`ros2msg` + CDR / JSON 解码；按 schema 自动切换图像 / 压缩图像 / 栅格地图 / 激光扫描 / 点云（三向投影）/ 文本 / 日志 / 诊断专用视图，另有完整 Raw JSON 树与数值曲线（专用视图载荷上限 16 MiB；每频道页面 ≤10 Hz、保留最近 300 样本）；只订阅不发布，数据在 RGCS 内部处理 |
| 扩展 | MCP 工具层、站内 AI 助手、MCAP 录制与回放、`.tlog` 录制。内置 Studio 工作台不依赖外部软件；Foxglove WebSocket 端点 / MCAP 外部打开仅作为可选的对外互通 |
| 界面 | 52 个面板、22 套预设（含 PX4 日志回顾）、可拖拽分屏布局、全局界面中英 i18n（P1：外壳词典化；P2：连接错误码 + 词典渲染；P3/P3 全量：设置/全部面板/defs/参数名/地图源；参数/枚举可切英原文对照）、暗色主题、语音播报、触屏与移动端适配 |

## 架构

```
飞控 ── MAVLink ──► transport ──► mav-core ──► gcsd ──► server (axum + WebSocket) ──► web (Svelte 5)
                                      │          │
                                      ▼          ├── telemetry / params / mission / logparse / firmware / tuning
                                 recorder     ├── media (RTSP / H264 / RTP)
                                              └── agent (MCP + AI)
RGCS 桌面壳 desktop/ (Tauri 2) ── spawn sidecar gcsd ──┘
Android ── 内嵌 gcsd::run + WebView ────────────────────┘
```

| 路径 | 内容 |
|---|---|
| `crates/mav-core` | MAVLink v1/v2、all 方言、会话监督、v2 消息签名、流率请求 |
| `crates/transport` | `Duplex` 抽象：TCP / UDP / 串口 / BLE / tlog |
| `crates/telemetry` | 遥测聚合与单位归一 |
| `crates/server` | axum HTTP + WebSocket，二进制遥测帧 + JSON 控制帧 |
| `crates/params` / `mission` / `logparse` | 参数索引与写入、任务状态机、日志解析 |
| `crates/firmware` / `tuning` / `recorder` / `agent` | 固件刷写、调校算法、MCAP 录制、MCP / AI |
| `crates/media` | RTSP / SDP / RTP / H.264 协议层 |
| `crates/gcsd` | Rust 主程序（同时是 lib，供桌面壳与 Android 内嵌） |
| `web` | Vite + Svelte 5 + TypeScript，Canvas 2D 自绘 |
| `desktop` | Tauri 2 原生外壳（Windows NSIS / MSI） |
| `proto/` | 前后端契约 20 份：frames / params / raw / replay / mission / command / log / firmware / rtk / tiles / foxglove / video / tracker / console / signing / gnss / passthrough / ros / rally / fence |

## 验证

全部测试在本机（Windows，最近一轮 2026-12-23）通过：

| 层 | 命令 | 结果 |
|---|---|---|
| Rust 测试 | `cargo test --workspace --offline` | **1243 passed / 0 failed / 3 ignored**（61 个测试目标） |
| Rust 静态检查 | `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| 前端逻辑测试 | `cd web; pnpm test` | **526 passed / 0 failed** |
| 前端检查与构建 | `pnpm check`、`pnpm lint`、`pnpm format:check`、`pnpm build` | 0 errors / 3 个既有 CSS warning，构建通过 |
| 连接管理 SITL 探针 | `node scripts/link-probe.mjs`（真实 ArduCopter SITL，`probe-check --only link`） | **25/25 通过**：auto 探测命中/诊断落盘、掉线按 1 s 重连、SITL 重启后自动重连、等待中停止、auto 失败重试中停止 |
| 契约与架构检查 | `check-dsl-types`、`check-proto-types`、`check-frame-fields`、`check-i18n`、`check-ui-i18n`、`check-rust-i18n`、`check-cmd-numbers`、`check-panel-aliases`、`check-panel-boundaries`、`check-doc-counts`、`check-arch-boundaries` | 11/11 通过（含全局界面 i18n 与 Rust 后端 `be.*` 词典/引用门禁） |
| 直通端到端冒烟 | 假飞控（MAVLink v2 + BLHeli 4way）+ 真实 debug gcsd + WebSocket | 14 项断言通过 |
| ROS 2 数据源 | 假 Foxglove Bridge 集成测试 + 真实 debug gcsd / 假桥 Node WS 冒烟 + Edge headless 浏览器实测（图像像素 / 栅格 / 扫描 / 点云 / 文本）+ `test-ros.mjs` 8 项 | 9 项 WS 断言、6 项浏览器断言与全部单测通过；未在真实 ROS 2 环境实测 |
| 真机签名联调 | 真机 PX4 1.18.0-rc（COM14）`SETUP_SIGNING` + 已安装 RGCS 严格模式 `link_id=1` + Edge 实时签名面板 | 同密钥后 `state=signed`、8s 内 `rx_signed=3436` / `tx_signed=24`、`rx_unsigned/rx_bad/rx_rejected=0`；实时面板 `rx_signed 6899→7223` 增长；测试后飞控与 RGCS 均恢复未签名默认状态 |
| 视频端到端 | 假 RTSP 源 + Edge WebCodecs；真实笔记本摄像头（640×480 H.264） | 28 项断言通过 |

更完整的历史证据与复现命令见 [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md)。提交前可运行 `pwsh -File scripts/pre-commit.ps1`。

**工程治理基线（2026-12-24 更新）**：成熟度评估、对标 QGC / Mission Planner 的差距与路线图见 [docs/MATURITY-2026-12-23.md](docs/MATURITY-2026-12-23.md)；模块边界、自动门禁与治理快照见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) §6/§7。新提交须符合 Conventional Commits 并带 `Signed-off-by`（`pwsh -File scripts/install-git-hooks.ps1` 启用本地 `commit-msg` 钩子；CI `commit-policy` 覆盖 PR 与 main push；口径见 [CONTRIBUTING.md](CONTRIBUTING.md) §1）；`node scripts/check-arch-boundaries.mjs` 守依赖方向、edition 预算与模块体量；用户可见变更记录在 [CHANGELOG.md](CHANGELOG.md)，架构决策见 [docs/DECISIONS.md](docs/DECISIONS.md)（D-021..D-026）；统一连接管理见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) §8。

## 已知边界

- 单机单链路地面站：不做多机编队、不做 SITL / HIL 启动管理、不做插件机制 / Python 脚本；
- 平台只覆盖 Windows / Linux / Android / Web，不做 macOS 与 iOS；
- 视频仅支持 RTSP-over-TCP、H.264、Basic 认证与 WebCodecs（Chromium 内核）；音频、仪表叠加、H.265、RTSP over UDP、Digest / RTSPS、PLI / NACK、WebRTC / MSE 降级尚未实现；
- MAVLink 签名认证完整性但不加密，密钥以明文存于本机设置文件；已在真实飞控 PX4 1.18.0-rc 上完成同密钥签名联调（测试后恢复为默认关闭并清除测试密钥）；测试用密钥不得用于真实飞行；
- GPS 完整性仅展示接收机上报的 `GNSS_INTEGRITY`，不解析 UBX / NMEA、不做安全结论；依赖固件实际发送该消息；
- 串口直通与 DShot（BLHeli 4way）直通已在假飞控上端到端验证，尚未在真实电调 / 飞控上实测；电调配置提供接口查询、ESC 识别、通用 4way 请求以及 AM32 / BLHeli_S 内置电调调参（BLHeli_32 / Bluejay / JESC 只读提示并拒绝写入，不含固件刷写）；除 ArduPilot 链路直通外，新增 PX4 `SERIAL_CONTROL` ESC 通道 4way 桥接（`blheli.px4.*`，需 PX4 v1.18+ 固件开启 `CONFIG_DRIVERS_SERIALPASSTHROUGH` / `CONFIG_SERIALPASSTHROUGH_BITBANG` 且 `PASSTHRU_EN=1` 重启；开机检查后即清回 0，每次重启都要重设）与本机独立串口 4way（`escserial.*`，直接读写 COM/tty，不依赖飞控链路），两者与原有链路直通互斥或独立、均已有 Rust / 前端单测与编译校验，尚未在真实 PX4 硬件 / 电调上实测；
- ROS 2 数据源仅支持普通 `ws://` 的 Foxglove Bridge、`ros2msg` + CDR 与 JSON；不支持 `wss://`、`ros2idl`、ROS 1、向 ROS 发布或服务调用；专用视图读取完整载荷（单条上限 16 MiB），通用 Raw 对超过 4096 项的原始数组保留截断预览；图像支持 rgb8/bgr8/rgba8/bgra8/mono8/mono16/32FC1，点云绘制最多抽样 40000 点；页面广播按频道限速 ≤10 Hz；已在假 Foxglove Bridge / Node WebSocket 与真实 Edge 浏览器端到端测试，未在真实 ROS 2 环境实测；
- 地形跟随的 `baked` 模式只保证采样点处离地（采样间隔约 90 m），段间凸起不保证；`terrain_frame` 需飞控加载地形数据，尚未真机联调；GeoTAG 写 PNG tEXt 块（非 EXIF，第三方工具兼容性待验）、NMEA 走 UDP（浏览器无串口权限，需外部串口服务器转接，天线跟踪器实物未验）；天线跟踪、PX4 component metadata 在线下发尚未实现（见 [docs/GAP-MP-QGC.md](docs/GAP-MP-QGC.md)）；
- 空中交通态势依赖机上 ADS-B / Remote ID 接收机经 MAVLink 透传（`ADSB_VEHICLE` / `OPEN_DRONE_ID_*`），无数据不是故障；只做展示不做避让结论，地图标记需手动开启图层（默认关闭以省带宽）；云台 v2 只放行角度模式（JSON 通道不传 NaN，速率模式的"单轴不设置"无法表达），ROI 坐标必须显式给出；云台动作与姿态回读尚未真机验证；
- 任务互导：QGC `.plan` 仅支持 `SimpleItem`（`ComplexItem` 的 Survey / CorridorScan / StructureScan 等明确拒绝），MP `.waypoints` 仅支持 `QGC WPL 110`；围栏、集结点与 planned home 不进入草稿；未在真实 QGC / Mission Planner 客户端打开文件验证（格式对照官方文档、QGC 当前序列化源码与官方示例）；
- 需要真实硬件才能完成的验证（六面校准全流程、电机 / 云台实际动作、RC 有数据渲染、真机互传航线 / 日志对比等）在文档中如实标注为待验证。

## 文档

- [proto/ros.md](proto/ros.md) —— 内置 ROS 2 数据源（Foxglove Bridge 只读）协议契约
- [docs/SUMMARY.md](docs/SUMMARY.md) —— 当下状态与证据总结（先看这个）
- [docs/GAP-MP-QGC.md](docs/GAP-MP-QGC.md) —— 对标 Mission Planner / QGroundControl 的缺口盘点
- [docs/EDITIONS.md](docs/EDITIONS.md) —— 三档发行版能力边界、Cargo feature、构建与发布
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) —— 开发环境、架构、构建、调试、约定与发布
- [docs/HANDOFF.md](docs/HANDOFF.md) —— 交接：十分钟跑起来、代码地图、已知边界
- [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) —— 验收清单：结论、数字与复现命令
- [docs/PROGRESS.md](docs/PROGRESS.md) —— 进度与实测记录
- [docs/DECISIONS.md](docs/DECISIONS.md) —— 架构决策记录
- [docs/STUDIO.md](docs/STUDIO.md) / [docs/PANEL_DSL.md](docs/PANEL_DSL.md) —— 面板工作台与声明式面板
- [docs/PITFALLS.md](docs/PITFALLS.md) —— 踩过的坑与根因
- [docs/PROVIDERS.md](docs/PROVIDERS.md) / [docs/I18N.md](docs/I18N.md) / [docs/AGENT-MCP.md](docs/AGENT-MCP.md) —— 地图源、国际化、MCP 与站内 AI
- 协议契约：[proto/](proto/)（[签名](proto/signing.md)、[GPS 完整性](proto/gnss.md)、[串口与 DShot 直通](proto/passthrough.md)、[视频](proto/video.md) 等）
- [CONTRIBUTING.md](CONTRIBUTING.md) / [SECURITY.md](SECURITY.md) —— 贡献方式（DCO `Signed-off-by`）与漏洞报告

## 贡献与许可证

欢迎提交 Issue 与 Pull Request。提交请使用 `git commit -s` 附加 `Signed-off-by`；
改动前后分别运行 Rust 与前端测试及契约检查，详细流程见 [CONTRIBUTING.md](CONTRIBUTING.md)。

本项目以 **GNU General Public License v3.0 or later** 发布，全文见 [LICENSE](LICENSE)。
选择 GPLv3 与 ArduPilot / PX4 / QGroundControl / Mission Planner 生态一致；修改版分发需一并提供源码。
第三方依赖以 MIT / Apache-2.0 为主，唯一的 copyleft 依赖是 `serialport`（MPL-2.0，文件级，与 GPL 兼容）。
