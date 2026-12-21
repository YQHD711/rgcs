# 阶段总结与当下状态

> 最后更新：2026-12-19（v0.4.8 之后 `main` 的最新状态）。
> 这份文档回答一个问题：**当前这个地面站到了什么程度，凭什么这么说。**
> 完整的历史过程见 [PROGRESS.md](PROGRESS.md)，逐项验收证据见 [ACCEPTANCE.md](ACCEPTANCE.md)。

---

## 1. 一句话结论

**核心飞行闭环、规划、参数、日志、固件、RTK、围栏 / Rally、MAVLink 签名、GPS 完整性、基础 RTSP 视频与串口 / DShot 直通均已落地，任务文件支持与 QGC `.plan`、Mission Planner `.waypoints` 互导。**
对标 Mission Planner / QGroundControl 的 32 个盘点条目中 🟢 20 项已对标、🟡 3 项半做或待外部验证、🔴 9 项未做（其中 SITL/HIL 启动管理、多机管理、插件/Python 脚本、macOS/iOS 属于明确不做的产品边界）。
详见 [GAP-MP-QGC.md](GAP-MP-QGC.md)。

---

## 2. 规模（真值来源：当前工作树）

| 项 | 数量 |
|---|---|
| Rust crate | 13 个（含协议层 `media`） |
| 前后端契约 | 20 份 `proto/*.md` |
| 面板 | **52 个**（含 12 个 DSL 独立面板） |
| 预设布局 | 22 套（含 **PX4 日志回顾**：日志面板默认落在 PX4 固件列表 + 自动匹配回顾 + plot） |
| DSL 定义 | 19 份 / 350 个参数项 |
| 三档累计面板 | 核心版 12 / 标准版 43 / 拓展版 52 |
| 参数元数据 | ArduPilot Copter 4691 项 / PX4 parameters.xml 3092 项 |

---

## 3. 三档发行版

| 版本 | 面板数 | 后端域 |
|---|---:|---|
| 核心版 Core | 12 | 基础飞行与参数 / 任务 / 动作；RTK、GPS 完整性、MAVLink 签名标配 |
| 标准版 Standard | 43 | + 校准、围栏 / Rally、日志、文件管理、固件、视频、天线跟踪器、声明式参数面板 |
| 拓展版 Extended（默认） | 52 | + 专业调校、Console、串口 / DShot 直通、内置 ROS 2 数据源（Foxglove Bridge 只读）、舵机 / 继电器全量配置、录制 / Foxglove 端点、MCP / AI |

单一真源为 [editions.json](../editions.json)；机制与构建命令见 [EDITIONS.md](EDITIONS.md)。

---

## 4. 当前能力清单

| 领域 | 已实现 |
|---|---|
| 数据源 | TCP / UDP(in,out) / 串口 / BLE / tlog / MCAP / 回放 / 合成源；断线重连；心跳与 pump 看门狗 |
| 遥测与界面 | HUD、地图（GCJ-02、多地图源）、3D 场景、曲线、原始消息、**全量数值表**（78 项快照 + 全部已收到消息的原始字段/数组展开/过滤/按消息折叠，实测真机 11 种消息 140 字段）、状态栏；可拖拽工作台、预设布局；语音播报 |
| 参数 | 拉取 / 写入队列 / 重试；中文元数据、收藏、五态提示；14 个声明式参数面板 |
| 任务与规划 | 任务上下传、地图编辑、测绘模板（网格 / 走廊 / 结构）、地形剖面与地形跟随重算（`baked` / 地形高度基准）、KML / JSON 导入导出、QGC `.plan`（SimpleItem）与 Mission Planner `.waypoints`（QGC WPL 110）互导、ROI、围栏、Rally、相机 / 云台 v2（角度 / ROI / 距离触发 + 姿态回读）、GeoTAG 影像打点（PNG tEXt + sidecar） |
| 动作与调校 | 命令白名单 + ACK、GUIDED 保持与引导动作（改高 / 设 Home / 暂停继续 / 绕圈）、空中交通态势（ADS-B / Remote ID + 地图叠加）、NMEA 0183 UDP 输出（GGA/RMC，对标 MP Ctrl-G）、手动控制、执行器测试、PID / 带宽分析、频谱、流率、虚拟摇杆 |
| 日志 | DataFlash `.bin`、`.tlog`、ULog、MCAP 导入解析与回放；字段统计 / 曲线；机载日志下载；`.tlog` / MCAP 录制；日志页拖拽导入、按时间（7/30/90 天）与大小筛选、批量导出所选与改名 |
| 文件管理 | 标准版 / 拓展版 `files` 面板：集中浏览 `data/logs` / `data/firmware` / `data/exports` / `data/tiles`（数量、占用、时间，正在解析日志标记与保护）；按根导入、下载、批量删除（二次确认）、按保留天数清理旧文件（瓦片缓存可整清）、日志改名；WS `files.list/delete/clean/rename` 与 `log.rename`，HTTP `/files/upload`（≤512 MB，原子落盘）、`/files/download`（回环或 token）；全站导出统一 `downloadBlob`（浏览器下载 + 尽力写入 `data/exports` 副本） |
| 原生分析 | 日志分析→工具 18 项（已上线 15 + 规划中 3）：14 个 ArduPilot WebTools 对标工具 + **PX4 飞行回顾**（`.ulg`：总览/12 项自动检查/10 组曲线，文件页按固件分 `ArduPilot 日志`/`PX4 日志` 两列表（合并本机日志目录 + QGroundControl/Logs，按内容魔数识别；`.ulg`→PX4 回顾、`.bin`→AP 概要；可仅列表移除或删磁盘；导入自动识别打开）；图表可单独放大（全应用弹层 + Plot 同级手势 + PX4 按视口高分辨率重算，AP 本地缩放））；OSD 屏幕；Rust USB DFU；MCP **35 个工具**（20 基础 + 15 分析 `analysis.*`；含 param.sync/progress、actuator.stop_all、cancel_command、compat.check；危险工具任何级别都强制 confirm_token） |
| 固件 | ArduPilot 官方索引 / PX4 官方版本（stable / beta）/ URL / 本机文件；bootloader 擦写、CRC、重启；AP ↔ PX4 互刷 |
| 定位与安全 | RTK / NTRIP、RTCM 注入；GNSS_INTEGRITY 干扰 / 欺骗 / 认证 / RAIM 指示；MAVLink v2 消息签名（配置、脱敏、状态计数、时间戳水位持久化、`signing` 面板实时状态/离线原始帧验签器；`signing.verify` 纯计算只验 SHA-256/48，不查 CRC/重放） |
| 视频 | 标准版 / 拓展版：RTSP-over-TCP H.264 / H.265 → RTP / AVCC(hvcC) → WebCodecs → Canvas；HUD 遥测叠加、G.711 音轨播放（PCMU/PCMA）、截图（可选含 HUD）、全屏、重连；真实笔记本摄像头与 Edge 实测通过（H.265/音频待真机验证） |
| 天线跟踪器 | 标准版 / 拓展版：按天线安装点与飞行器位置解算方位角/俯仰角/斜距，罗盘面板可视化；只给目标角度不驱动硬件，配合 NMEA 输出转发位置 |
| 诊断与配置 | MAVLink Console（SHELL 全命令透传，ArduPilot / PX4）；串口直通（TELEM / GPS / SERIAL0–9）；电调配置 / DShot 直通（三种传输共用：接口查询、ESC 扫描、通用请求，内置 AM32 / BLHeli_S 电调调参（读取/修改/写入/回读校验，只改改动字节）：ArduPilot AP_BLHeli 链路直通、PX4 SERIAL_CONTROL ESC0–7 链路桥接（`PASSTHRU_EN=1` 并重启；开机检查后即清回 0，每次重启都要重设）、本机独立串口直连 4way；PX4 另有 311 电调命令 + MAVLink shell `dshot` 命令（按用法输出自动识别新旧固件命令集）+ 逐组协议/遥测/磁极数配置）；SERVO / RELAY 全量元数据 |
| 内置 ROS 2 | 拓展版 `ros` 面板：Foxglove Bridge 只读客户端（连接/自动重连）、频道发现与 `advertise/unadvertise`、订阅管理、`ros2msg` + CDR 与 JSON 解码、Raw JSON 树、数值字段曲线；按 schema 自动切换图像（Image / CompressedImage）、栅格地图（OccupancyGrid）、激光扫描（LaserScan）、点云（PointCloud2，XY/XZ/YZ 投影）、文本 / 日志 / 诊断专用视图；富数据单条上限 16 MiB，每频道 ≤10 Hz 广播、最近 300 样本、Raw 大数组截断预览；前端核心控制帧解析已改为透传未知扩展帧全部字段 |
| 扩展 | MCP 工具层、站内 AI、可选的 Foxglove 实时端点（互通用）、MCAP 录制与回放 |

---

## 5. 验证证据（2026-12-21 本机实测）

| 层 | 命令 | 结果 |
|---|---|---|
| Rust 全量测试 | `cargo test --workspace --offline` | **1142 passed / 0 failed / 3 ignored** |
| Rust clippy | `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| 格式 | `cargo fmt --all -- --check` | 通过 |
| 嵌入档编译 | `cargo check -p gcsd --no-default-features --features edition-core` / `edition-standard` | 通过 |
| 前端测试 | `cd web; npm test` | **459 passed / 0 failed**（含 `test-files.mjs` 5 项、`test-edition.mjs` 12/43/52、地形跟随结果关联 2 项、交通态势 8 项、云台姿态回读 5 项、NMEA 输出 6 项、GeoTAG 7 项、视频 HUD 9 项、音频 6 项、跟踪器 6 项） |
| 前端检查 | `npm run check` / `npm run lint` / `npm run format:check` / `npm run build` | 0 errors / 3 个既有 warning，构建通过；主入口 677.01 kB（gzip 245.86 kB）、`zh-dict` 独立 chunk 1,594.92 kB（gzip 463.88 kB） |
| 契约 | `check-dsl-types` / `check-proto-types` / `check-frame-fields` / `check-i18n` / `check-cmd-numbers` / `check-panel-aliases` / `check-doc-counts` | 全部通过 |
| 直通端到端 | 假飞控（MAVLink v2 + BLHeli 4way 应答）+ 真实 debug gcsd + WS | 14 项断言通过 |
| ROS 2 接入 | Rust 假 Foxglove Bridge 集成测试 + 真实 debug gcsd / 假桥 Node WS 冒烟 + Edge headless 浏览器实测（图像像素 / 栅格 / 扫描 / 点云 / 文本）+ `test-ros.mjs` 8 项 | 全部通过（ROS 2 `ros2msg`+CDR / JSON / 富数据专用视图 / 限速 / 错误 / 重连）；未在真实 ROS 2 环境实测 |
| 视频端到端 | 假 RTSP 源 + Edge WebCodecs；真实笔记本摄像头 640×480 | 28 项断言通过 |
| 签名冒烟 | 真实 debug gcsd + 假 TCP 飞控；新增离线验签 WS + Edge 面板冒烟 | 既有设置/重连/水位通过；新增 `signing.verify` 39 项 WS 断言 + 22 项离线浏览器断言通过；并在真实 PX4 1.18.0-rc 上完成同密钥签名联调（`rx_signed`/`tx_signed` 持续增长、`rx_bad`/`rx_rejected`/`rx_unsigned` 均为 0，实时面板 11 项断言通过），测试后已恢复默认关闭 |
| 文件管理 | Rust `files_ws` 单测 7 项 + 前端 `test-files.mjs` 5 项 + 真实 debug `gcsd` HTTP/WS 冒烟 9 项 | 通过（上传 / 下载 / 越界拒绝 / 扩展名白名单 / WS 列表）；尚未做浏览器 UI 端到端 |
| 开发磁盘清理 | `node scripts/clean-dev.mjs --all` | 清理约 245 GB（`target` 211.9 GB + `desktop/target` 38.0 GB + 临时目录 11.6 GB + 日志 / 瓦片 / dist 等） |

未闭环项

- 与 Mission Planner 客户端互传航线 / 日志解析对比：缺 MP 客户端样本；
- QGC `.plan` / Mission Planner `.waypoints`：已按官方文档、QGC 当前源码与官方示例结构实现并通过 Rust / 前端单测、真实 debug `gcsd` + 真飞控只读 WS 33 项断言与 Edge 浏览器界面冒烟；尚未在 QGC / MP 本机客户端实际打开文件验证，QGC `ComplexItem`（Survey 等）不在互导范围；
- 视频增强：H.265/HEVC 解码、HUD 遥测叠加、G.711 音频已补；RTSP/UDP、Digest / RTSPS、PLI / NACK、WebRTC / MSE 降级仍待做；
- 地形跟随真机 / SITL 联调（`baked` 只保证采样点处离地，`terrain_frame` 需飞控地形数据）；GNSS_INTEGRITY 真实接收机验证；SERVO / RELAY 真机写入；串口 / DShot 直通真实电调与飞控验证；
- 空中交通态势需机上 ADS-B / Remote ID 接收机经 MAVLink 透传才能见到目标（无数据不是故障）；云台 v2 角度 / ROI / 距离触发与姿态回读需真实云台验证，只放行角度模式（JSON 通道不传 NaN）；
- GeoTAG 写 PNG tEXt 块（非 EXIF），需与第三方 GeoTAG/图库工具比对兼容性；NMEA 输出走 UDP（浏览器无串口权限，需外部串口服务器转接）；天线跟踪器（5.8）只解算指向角度、不驱动硬件，实物未验证；
- 硬件相关：六面校准完整回路、电机 / 云台实际动作、RC 有数据渲染、真机局域网 / Android 设备等。

---

## 6. 明确不做

- SITL / HIL 启动管理；
- 多机管理（当前单机单链路架构）；
- 插件机制 / Python 脚本；
- macOS / iOS 客户端。

---

## 7. 三条贯穿全程的纪律

1. **契约单点维护**：`proto/*.md` + `protocol.rs` + `decode.ts` 同步修改，并用契约脚本 / 探针验证。
2. **面板优先声明式**：常用配置面板由 JSON 定义驱动，复杂交互面板才写独立 Svelte 组件。
3. **测出来的才算数**：任何「应该没问题」都要落到一条命令或一个数字；未验证的项如实标注。
