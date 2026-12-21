# 完全对标 MP / QGC 的功能缺口盘点

> 日期：2026-12-14（初始盘点；后续补入串口 / DShot、地形剖面与地形跟随、引导动作、空中交通与云台 v2、GeoTAG 与 NMEA 输出现状）
> 问题：如果目标是「功能完全对标 Mission Planner + QGroundControl」，RGCS 还有哪些没做好？
> 方法：逐文件核对 52 个面板 / 13 个 crate / 20 份 proto 契约 / 命令白名单，
> 对照 MP 官方功能页（DATA/PLAN/SETUP/CONFIG/SIMULATION/Advanced）与 QGC 5.x 用户指南（Fly/Plan/Vehicle Config/Analyze/Settings）。
> 纪律：每条缺口都落到「有没有代码 / 代码走到哪一步」，不靠印象。

---

## 1. 一句话结论

**核心飞行闭环已经对齐 MP 的高频部分，部分维度（曲线字段、预设布局、PX4 版本选择、RTK）甚至超出。
「完全对标」剩下的差距：地形跟随 / GeoTAG / NMEA 输出的真机联调（代码已完成、单测通过），
飞控设置的长尾、以及若干明确不做的功能域。**（第一、二、三梯队已补齐，下表已更新状态。）

按缺口性质分三类：

| 类别 | 含义 | 数量 |
|---|---|---|
| 🟢 已对标/超出 | 有实现且有证据 | 26 项（含补齐的 3.1–3.3、3.5–3.10、3.12–3.14、4.1–4.4、5.1、5.3、5.5、5.7、5.8、5.9–5.12、5.15） |
| 🟡 半做/未验证 | 有代码但没走完整回路，或缺外部条件 | 3 项（3.4、3.11、4.5） |
| 🔴 未做 | 完全没有，其中一部分是**明确不做** | 5 项（5.2、5.4、5.6、5.13、5.14） |

> 注意：现有文档（README / SUMMARY / HANDOFF）的自我定位是「对标 MP 日常高频部分，
> 不追求全部」。本文件是**按你要求把标准抬到「完全对标」**后重新盘点的结果——
> 因此下面很多 🔴 项是项目主动选择不做的，不是遗漏。

---

## 2. 已经对标甚至超出的（不展开，只列证据锚点）

| 域 | 能力 | 证据 |
|---|---|---|
| 飞行监控 | HUD / 地图(GCJ-02) / 3D 场景 / 原始消息 / 数值表 | registry 44 面板；[ACCEPTANCE §14](ACCEPTANCE.md) 完整飞行闭环 |
| GUIDED 动作 | 改高 / 设 Home / 暂停继续 / 绕圈，白名单 + 参数校验 | `proto/command.md` §2.5–2.7；`ActionsPanel.svelte`；后端单测 |
| 曲线 | **任意 MAVLink 消息任意字段**（D-020 后）、订阅并集 | `DECISIONS D-020`；`git log 3cc4df5` |
| 参数 | 4691(AP)/3092(PX4) 元数据、参数树、Ctrl+F、按位 requires、备份 | SUMMARY §3 / §5 |
| 声明式面板 | 19 份 DSL / 350 项（其中 12 个注册为独立面板） | [PANEL_DSL](PANEL_DSL.md) |
| 固件刷写 | AP/PX4 官方索引 + 版本选择 + URL + 本地文件，擦/写/CRC/重启 | [D-014](DECISIONS.md)；真机各一次 |
| RTK | NTRIP + RTCM 注入，5 种数据源，固定/浮点/基线 | `proto/rtk.md`；RtkPanel |
| 布局 | 22 套预设（含 PX4 日志回顾）+ 自由拆分 | `presets.ts`（MP/QGC 都没有对等物） |
| 多端 | Win / Linux x64+arm64 / Android / Web | README |
| AI | MCP 15 工具 + 站内 AI | [AGENT-MCP](AGENT-MCP.md) |

---

## 3. 🔴 核心缺口：任务规划（Plan View）——差距最大的一域

MP 的 PLAN 页和 QGC 的 Plan View 是「功能完全体」的主战场，这里缺口最集中。

| # | 功能 | MP / QGC | RGCS现状 | 补齐难度 |
|---|---|---|---|---|
| 3.1 | **多边形围栏** | 都有（QGC `+Polygon` / MP 多边形） | 🟢 已补：`mission::fence` + `fence_link` + `FencePanel` 地图绘制；旧探针的 `Invalid FENCE_TOTAL` 已查明是 `FENCE_TOTAL = 顶点数 + 2`（≥5）的 off-by-two，非协议不通（`docs/P1-WIRING.md §3`） | — |
| 3.2 | **Rally 集结点** | 都有（QGC 独立 Rally 页 / MP 右键加集结点） | 🟢 已补：`mission::rally` + `rally_link` + `RallyPanel`（读取/编辑/上传/清空，`RALLY_TOTAL` 先写后推），已进「规划」预设 | — |
| 3.3 | **Survey / 走廊 / 结构扫描测绘模式** | QGC Pattern 工具一键生成蛇形航线 | 🟢 已补：Rust `mission::template` 新增 `copter_corridor`（走廊扫描）、`copter_structure`（结构立面环绕）、`copter_grid` 支持 `angle_deg`（任意朝向蛇形），均有参数校验与单测；`MapPanel`「模板」弹层动态展示模板与新参数 | — |
| 3.4 | **地形剖面图 / 地形跟随规划** | QGC 底栏 Terrain Profile | 🟡 已补：`/tiles/profile` 采样 + `TerrainProfile.svelte` 剖面；`mission.follow_terrain` 支持 `baked`（抬高海拔）与 `terrain_frame`（改 frame 10/11 实时跟随），参数校验与单测完成；真机 / SITL 跟随待联调，`baked` 段间凸起不保证 | 外部条件：飞控地形数据与真机验证 |
| 3.5 | **任务统计**（总距离/预计时间/最大遥测距离/耗电） | 都有 | 🟢 已补：Rust `mission::stats` + `mission.stats` 帧 + `MapPanel` 统计条 | — |
| 3.6 | **任务变换**（平移 / 旋转 / 重定位 / 改高度） | QGC Transform mission | 🟢 已补：Rust `mission::transfer` + `mission.transform` 帧 + `MapPanel`「变换」弹层 | — |
| 3.7 | **任务模板** | QGC 按机型筛选模板 / MP 多套生成向导 | 🟢 已补：Rust `mission::template`（7 套：环绕/测绘蛇形/走廊扫描/结构立面环绕/矩形/转场/两点，按机型筛选，参数越界报错；新增 `copter_corridor`、`copter_structure`，`copter_grid` 新增 `angle_deg`）+ `mission.templates` / `mission.template.apply` + `MapPanel`「模板」弹层 | — |
| 3.8 | **KML 导入导出** | QGC `Save as KML` | 🟢 已补（P0）：Rust `mission::io` + `MapPanel`「文件」弹层支持 KML 双向几何导入导出 | — |
| 3.9 | **任务文件 Open / Save / QGC 与 MP 格式互导** | 都有（本地存航线文件；QGC `.plan`、MP `.waypoints`） | 🟢 已补：`mission.export/import` 与 `MapPanel`「文件」弹层支持原生 `.json`、QGC `.plan`（SimpleItem，7 参数，doJumpId 映射）与 Mission Planner `.waypoints`（QGC WPL 110，home 行 + 12 列）；Rust 单测 12 项 + 前端测试 + 真实 debug gcsd / 真飞控只读 WS 33 项断言 + Edge 界面冒烟；未在 QGC / MP 客户端实际打开验证，围栏 / 集结点 / QGC ComplexItem 不参与转换 | — |
| 3.10 | ROI 地图工具 | QGC ROI 工具 | 🟢 已补：`MapPanel` 工具栏「◎ ROI」点选地图生成/原地更新 `MAV_CMD_DO_SET_ROI` 任务项（更正：ROI 命令号是 **201**，`MAV_ROI_LOCATION(3)`；205 是 `DO_MOUNT_CONTROL`，旧文档写错），`map.ts` 洋红靶环+高度标注，`roi.ts` 纯逻辑 13 项单测；Rust `has_position` 已排除 201，统计/变换不把 ROI 当航点。真机/SITL 上传回执待联调 | — |
| 3.11 | 航线与 MP 互传 | — | 🟡 MAVLink 自测闭环通过，且已支持 `.waypoints` 文件互导；仍缺 MP 客户端实测 | 需外部条件 |
| 3.12 | 高级命令（跳转/延时/改变速/样条） | 都有 | 🟢 `CMD_NAMES` 已覆盖 16/17-19/82/93/112/177/178 等 | — |
| 3.13 | **空中交通态势**（ADS-B / Remote ID） | QGC ADS-B / MP Traffic | 🟢 已补：`trafficFeed` 消费 raw 通道的 `ADSB_VEHICLE`(246) 与 `OPEN_DRONE_ID_LOCATION/BASIC_ID`(12901/12900)，degE7/mm/cdeg/cm-s 单位换算与 invalid 哨兵过滤、ICAO/UAS ID 去重、12 s TTL；`TrafficPanel`「空中交通」目标表（相对距离/方位/高度/速度），`map.ts` 青色菱形标记（地图图层开关默认关闭，避免无谓 raw 订阅）；8 项单测。**未真机验证**：需机上 ADS-B/Remote ID 接收机经 MAVLink 透传，无数据不是故障 | 外部条件：接收机 + 真机 |
| 3.14 | **相机 / 云台 v2 控制** | MP Camera Gimbal / QGC Camera | 🟢 已补：白名单与映射新增 `DO_GIMBAL_MANAGER_PITCHYAW`(1000)、`DO_SET_ROI_LOCATION`(195)、`DO_SET_CAM_TRIGG_DIST`(206)；角度模式/ROI 显式坐标/触发距离严格校验 + 4 项 Rust 单测；`CameraPanel` 支持云台 v2 角度（FOLLOW/LOCK）、ROI 指向、距离触发与立即拍照，姿态回读走 raw `GIMBAL_DEVICE_ATTITUDE_STATUS`(285) 四元数转欧拉角（5 项单测）。legacy `DO_MOUNT_CONTROL` 保留。**未真机验证**：云台动作与回执需硬件 | 外部条件：真机云台 |

> 航点编辑基础（双击加点、右键菜单、拖拽、上传后自动回读核对）**已经做得很扎实**，
> 见 `MapPanel.svelte` 顶部三条安全措施注释。缺的是「生成」和「分析」这一层。

---

## 4. 🔴 核心缺口：Analyze / 日志分析

| # | 功能 | MP / QGC | RGCS现状 |
|---|---|---|---|
| 4.1 | Log Viewer（参数变化过滤 + GPS 飞行轨迹地图 + 状态消息） | QGC 5.1 统一 Log Viewer | 🟢 已补：`.bin/.tlog/.mcap` 解析 + 曲线 + 航迹地图（`log.track`）+ 状态消息页签 + **「参数」页签**（`logparse::params`：DataFlash `PARM` / tlog `PARAM_VALUE` / ULog `P`，相邻同值去重，搜索与「只看改过」） |
| 4.2 | 机载日志下载（FTP 优先，legacy 回退，单条删除） | QGC 5.1 | 🟢 已补：MAVFTP `ListDirectory` / `OpenFileRO` / `RemoveFile`（`mavftp::encode_path` 修正 `size` 不含 NUL）→ `LogPanel`「机载」页签列出/下载/删除（二次确认、只有 ACK 才移除条目、超时同 seq 重发） |
| 4.3 | 日志按日期/大小排序 + 自动清理 N 天前 | MP Sort TLogs / Age Map Data | 🟢 已补（P0）：日志列表排序 + 自动清理策略（`log.clean`） |
| 4.4 | GeoTAG 影像（照片打 GPS 坐标） | QGC Analyze | 🟢 已补：`geotag.ts` 把截图瞬间的本机 GPS 写进 PNG tEXt 块（GPSLatitude/Longitude/Altitude/TimeStamp/Fix/Satellites）+ JSON sidecar，`VideoPanel` 增加「GeoTAG 截图」按钮；无有效定位时只出图不写假坐标；7 项单测（CRC32/注入回读/记录边界）。未真机比对第三方 GeoTAG 工具 |
| 4.5 | 日志与 MP 解析结果对比 | — | 🟡 自测通过，缺 MP 结果样本 |

---

## 5. 🔴 核心缺口：飞控设置 / 系统

| # | 功能 | MP / QGC | RGCS现状 |
|---|---|---|---|
| 5.1 | **MAVLink Console**（直接发命令到飞控） | QGC Analyze 独立工具 | 🟢 已补：`console_link` 全命令透传（不做白名单/二次确认，仅拒绝空命令与队列已满）+ `SERIAL_CONTROL` 分片 + `ConsolePanel` 终端；已进「链路诊断」预设 |
| 5.2 | **SITL / HIL 启动管理** | MP SIMULATION / QGC 外部 | 🔴 明确不做（PLAN §1.2），但有只读 mock 源不违反边界 |
| 5.3 | **视频流 + 仪表叠加** | 都有（QGC 核心特性 / MP HUD 视频） | 🟢 已补（标准版/拓展版，核心版不含）：Rust `crates/media` + `server::video*` 拉 RTSP-over-TCP → RTP 重组 → `/video/ws` 二进制帧；`VideoPanel` WebCodecs 解码到 Canvas，截图/全屏/断线重连。**H.264 + H.265/HEVC**（`h265.rs` 解包 AP/FU + `hevc.rs` 生成 hvcC，`hvc1.*` codec 串透传 WebCodecs）；**HUD 遥测叠加**（`videoOverlay.ts` 高度/速度/空速/升降/航向/油门/电量/GPS/模式/姿态，画布半透明叠加，位置/透明度/字段可配，截图可选含 HUD，localStorage 持久化）；**音频**（SDP 识别 PCMU/PCMA → RTSP 第二次 SETUP interleaved=2-3 → DV kind=3 G.711 帧 → 前端 `G711Sink` Web Audio 播放，默认静音需用户手势解锁、音量可调）。`video.configure/get/state` 控制帧，URL 凭据不广播。已验证：Rust media 74 项 + server 235 项 + 前端 459 项全通过，含 H.265 解包/hvcC/G.711 解码/叠加/音频帧解析单测。仍未做/待验：RTSP/UDP、Digest/rtsps、PLI/NACK、WebRTC/MSE 降级；真实相机/浏览器、真实 H.265 流与音轨的端到端人工验证 | 🟢 已对标 |
| 5.4 | **多机管理** | QGC 支持多载具 / MP Follow Me 等 | 🔴 明确不做（单机地面站） |
| 5.5 | **语音播报**（事件/低电量语音） | MP Speech | 🟢 已补：`voice.ts`（Web Speech API，zh-CN，不支持时安全降级；默认关闭、纯前端 `localStorage` 开关 `rgcs.voiceAlerts`）播报链路丢失/恢复、解锁/上锁、飞行模式切换、低电量（阈值默认 20%，滞回 3%，一次锁存）与 ERROR 及以上 STATUSTEXT；设置面板有开关与阈值；25 项纯逻辑单测。真实浏览器/真机 TTS 未人工验证 | — |
| 5.6 | **插件机制 / Python 脚本** | MP 插件 dll + Python 脚本 | 🔴 明确不做（有意的取舍，行为可审计） |
| 5.7 | **NMEA 输出** | MP Ctrl-G 输出 2Hz NMEA 到串口 | 🟢 已补：`nmea.rs` 把本机 GPS 编成 GGA/RMC 经 UDP 输出（默认 2Hz、可配 1..10Hz），对标 MP Ctrl-G；`nmea.configure/get` 控制帧 + `NmeaPanel`（standard 档）；默认关闭、单播目标校验、无定位不发；10 项 Rust + 6 项前端单测。**走 UDP 而非串口**（浏览器无串口权限，由外部串口服务器转接）；未接天线跟踪器实物验证 |
| 5.8 | **天线跟踪器** | MP Antenna Tracker | 🟢 已补（标准版/拓展版）：`server::tracker` 按天线安装点（用户配置经纬度/海拔 MSL）与飞行器实时位置（GPS_RAW_INT 优先、回落 GLOBAL_POSITION_INT）用球面初始方位角 + Haversine + 曲率修正俯仰解算方位角/俯仰角/地面距离/斜距，5 Hz 广播 `tracker.state`；`TrackerPanel` 罗盘指针 + 俯仰刻度 + 距离读数 + 「用当前 GPS」一键填入，配置坐标无效或 (0,0) 不产出假指向。控制帧 `tracker.configure/get`，默认关闭、只改内存状态；**只给目标角度，不驱动舵机/硬件**（由外部跟踪器固件执行，配合 NMEA 输出面板转发飞行器位置）。Rust 单测 5 项 + 前端 6 项；未接真实天线跟踪器硬件验证 | 🟢 已对标 |
| 5.9 | **GPS 欺骗/干扰指示** | QGC 5.1 | 🟢 已补（严格 A 方案，仅解析 MAVLink `GNSS_INTEGRITY`）：`mav-core` 已切到 all 方言（all.xml 含 development.xml），gcsd pump 捕获 GNSS_INTEGRITY（MAVLink 441：接收机 id、系统错误位、干扰/欺骗/认证/RAIM 状态、RAIM HFOM/VFOM、四项质量字段），映射为保留原始数值的 `gnss.integrity` 控制帧并广播，Hub 缓存最新快照；server 新增 `gnss.get` 应答（同帧附 age_ms，无快照时 available:false）。Web：`decode.ts` 严格类型守卫 + `studio/gnssFeed.ts`（ingest / classify）+ `GnssPanel`「GPS 完整性」进入 core（累计 11/39/46 面板），`gnss` 归入预设 rtk；DETECTED / RAIM FAILED / 认证 ERROR / system_errors 非零显示警告，MITIGATED / DISABLED / INITIALIZING / UNKNOWN 按规则注意事项，5 s 无更新视为过期、10 s 无上报提示固件/接收机可能不支持或未启用，255 / 65535 显示不可用；注明仅展示接收机上报、不等于任务安全结论。**未真机验证**：只有固件/接收机确实发送 GNSS_INTEGRITY 时才有数据（不解析 UBX/NMEA、不从其它遥测推断），见 proto/gnss.md | — |
| 5.10 | **MAVLink 签名指示 + 密钥管理** | QGC 5.1 | 🟢 已补（协议层 + 设置 + 状态指示）：`mav-core` 启用 `mav2-message-signing`，`MavSession::start_with_signing` 出站一律 MAVLink v2 签名帧（link_id + 单调 48-bit 时间戳 + SHA-256/48），入站用 crate `SigningData::verify_signature` 验签并按 (link_id,sysid,compid) 流内防重放；坏签名/篡改/重放与未签名帧只计数并跳过、读循环继续；`allow_unsigned` 默认 false（开启签名后严格拒收未签名 v2/v1），签名默认关闭不改变旧行为。`SigningOptions` / `SigningCounters` / 共享 AtomicU64 水位；gcsd 每次建链重读 settings、计数变化广播 `signing.status`（无密钥）、`hello.signing` + `signing.get` 应答；时间戳水位落盘 `<data_dir>/signing-state.json`（1 Hz tick + 链路结束补写，重启/时钟回退从持久化值之上起步）。设置新增 enabled/key(64 hex)/link_id(0..255)/allow_unsigned；GET/POST 响应与审计补丁脱敏（key 置空 + `mavlink_signing_key_set`），非法 key/越界 link_id 400 不落盘；保存后若链路已连接自动同端点重连生效；`SettingsDock` 新增签名区块与状态徽标（`signingFeed`）。验证：mav-core session 签名集成测试 6 项 + signing 单测 5 项、server settings 单测、web test-signing 4 项，均通过；真机联调：已在真实 PX4 1.18.0-rc（COM14）上用 SETUP_SIGNING 配置 32 字节随机密钥并与 RGCS 严格模式同密钥连接，`rx_signed`/`tx_signed` 持续增长且 `rx_bad/rx_rejected/rx_unsigned` 为 0，实时面板同步显示；测试后已发送带当前密钥签名的零密钥 SETUP_SIGNING 禁用签名并清除 RGCS 测试密钥，恢复原始未签名状态。边界：跨设备时钟偏差未专门测试；签名不加密、不替代飞控端配置。详见 `proto/signing.md` | — |
| 5.11 | 参数 Favorites tab | QGC 5.1 Full/Modified/Favorites | 🟢 已补：`paramsFeed` 完整基表 + `ParamsPanel` 收藏星标与「收藏视图」（只列全部收藏、缺失收藏提示、收藏内关键词/分组筛选）；`paramFavorites`（localStorage `rgcs.paramFavorites`，容错/降级内存）纯逻辑单测 11 项 | — |
| 5.12 | 冷门参数组 SERVO_* / RELAY_* | MP 全覆盖 | 🟢 已补：`def-servo`「舵机配置」（`servo.json`，177 项）与 `def-relay`「继电器配置」（`relay.json`，32 项）已注册并进「舵机与继电器」预设；2026-12-15 用 ArduPilot 官方 `apm.pdef.xml` 替换本地 250 个 SERVO/RELAY 参数定义（`SERVOx_FUNCTION` 枚举恢复完整 128 项，RELAY 引脚/功能/掩码同步补全）并补中文枚举词典；`check-dsl-types`/`check-i18n` 通过。真机写入未实测 | — |
| 5.13 | PX4 component metadata 在线下发 | QGC 会解析缓存 | 🔴 未做（老板子才需要） |
| 5.14 | macOS / iOS 客户端 | QGC 全平台 | 🔴 明确不做 macOS；iOS 无 |
| 5.15 | **串口直通 + DShot（BLHeli 4way）直通** | MP 串口直通 / 外置 BLHeliSuite 经飞控直通电调 | 🟢 已补（拓展版 `passthrough` 面板，后端三档编译）：串口直通走 `SERIAL_CONTROL` 的 TELEM1/2、GPS1/2、SERIAL0–9（按设备号与 Console 的 SHELL 分流），支持波特率/超时/EXCLUSIVE、70 字节分片、零长度 RESPOND\|MULTI 轮询、文本/HEX 收发与回包缓冲；DShot 直通实现 ArduPilot `AP_BLHeli` 替代协议：`MavSession` 原始字节通道 + 读取 `RawTap`，直通期间暂停 MAVLink 出站与心跳判据、pump 看门狗改用内部存活拍，退出发 `InterfaceExit` 并留 10 秒心跳宽限、120 秒空闲自动退出；面板提供接口查询（0x31/0x32/0x33）、逐通道 ESC 扫描（0x35 DeviceReset + 0x37 DeviceInitFlash，显示设备签名）与通用 4way 原始请求（含 ACK/CRC 错误说明）。验证：Rust 单测 14 项 + 真实 debug gcsd 与假飞控（MAVLink + 4way 应答）WS 端到端 14 项断言通过；**未在真实电调/真机验证**；内置 AM32 / BLHeli_S 电调调参（读取 / 修改 / 写入并回读校验；BLHeli_32 / Bluejay / JESC 只读拒绝写入），不含固件刷写，详见 `proto/passthrough.md` | — |

---

## 6. 🔴 固件刷写的长尾

| 功能 | MP / QGC | RGCS现状 |
|---|---|---|
| SiK 电台 / PX4 Flow 固件升级 | QGC 有 | 🔴 无 |
| Reboot to ROM Bootloader（USB DFU）/ Flash ChibiOS Bootloader | QGC Advanced | 🔴 无（厂家私有 DFU 链明确不做） |
| PX4 `bootloader.bin` 首刷独立入口 | QGC 有 | 🔴 无（AUDIT §11.1 已记录，老板子升级 PX4 1.18 需要先刷 BL） |

> 主流程（AP/PX4 互刷 + 版本索引）**超出 MP**，别误判为缺口。

---

## 7. 🟡 半做 / 未验证（有代码，但没走完）

这几项文档已如实标注，按纪律不标记为完成，但也不是「完全没做」：

| 项 | 卡在哪 |
|---|---|
| 六面加速度计校准完整回路 | 需人翻转机身；只验证了触发 |
| 电机真的转动 / 相机云台动作 | 需硬件；SITL 无电机/云台，命令不回执 |
| 遥控通道**有数据**时的渲染 | 需 RC 接收机；只验证过空状态 |
| 校准命令完整回路 | 会改 SITL 传感器状态，未执行 |
| 位标签与固件一致性 | 用面板 `bits` 覆盖，但没匹配 4.x pdef 交叉验证 |
| 与 MP 参数零差异 | 脚本就绪，缺 MP ConfigRawParams 导出 |
| 几小时级稳定性 | 只测到 10 分钟 |
| Android APK | Rust 侧编译通过，缺 Gradle 依赖下载（网络） |

---

## 8. 明确的取舍（做得到但选择不做）

这些不是「没做好」，是产品边界。要完全对标就得推翻这些决定：

1. SITL / HIL 启动管理、多机管理、macOS / iOS 客户端（README 硬边界）；冷门配置面板已补齐（5.12），视频基础链路已实现（5.3）
2. MP 插件机制（扩展性 vs 可审计，有意取舍）
3. AI 不接管控制回路、不做「AI 自动飞」、不做多机 agent（AGENT-MCP §11）
4. 恢复出厂等无回滚路径的操作

---

## 9. 补齐路线图（按性价比排序）

如果目标是**尽可能接近完全对标**，建议顺序：

**第一梯队（低难度、纯前端、见效快）**
1. ✅ 任务统计（3.5）+ 任务变换（3.6）+ KML 导入导出（3.8）—— 计算与几何都落到 Rust（`mission::stats/transfer/io`）
2. ⬜ 自定义告警阈值（对应 MP Warning Manager，`MP-PLUGINS-COMPARISON §2①`，约半天）
3. ✅ 日志按日期/大小管理 + 自动清理（4.3，P0）
4. ✅ 消息速率目标/实际并排反馈 —— streamrates 面板已有

**第二梯队（中难度，需要协议实现）**
5. ✅ Rally 集结点（3.2）
6. ✅ 任务文件 Open/Save + 航线模板（3.9 / 3.7）
7. ✅ 多边形围栏（3.1）—— 判据已由 ArduPilot 源码查明：`FENCE_TOTAL = 顶点数 + 2`（≥5）
8. ✅ MAVLink Console（5.1）
9. ✅ Log Viewer 的参数变化 tab + GPS 轨迹视图（4.1）

**第三梯队（高难度 / 需外部条件）**
10. ✅ Survey / 走廊 / 结构扫描生成（3.3）—— `mission::template` 的 `copter_grid` 支持任意朝向（`angle_deg`），并新增 `copter_corridor`（走廊扫描）与 `copter_structure`（结构立面环绕）
11. 🟡 地形剖面图 / 地形跟随重算（3.4）—— 剖面与 `baked` / `terrain_frame` 已落地，待真机联调
12. ⬜ 固件长尾（第 6 节）；✅ 语音播报（5.5）、GeoTAG（4.4）、NMEA 输出（5.7，UDP 待实物验证）、天线跟踪器（5.8，指向解算 + 罗盘面板，不驱动硬件）
13. ⬜ 多机 / SITL 管理 / 插件机制 —— 这些要推翻既有产品边界，先做决策（DECISIONS）再动手（视频链路见 5.3：H.264/H.265 + HUD 叠加 + G.711 音频已补；录制/RTSP-UDP/Digest/RTSPS/PLI-NACK/WebRTC-MSE 降级仍待做）。已完成的安全与诊断项：MAVLink 签名（5.10）、GNSS_INTEGRITY（5.9）、串口 / DShot 直通（5.15）

**需要外部条件、写代码解决不了的**（按 HANDOFF §6）：位标签交叉验证需 4.x pdef；
与 MP 零差异需 MP 导出样本；校准/电机/云台需硬件；航线与 MP 客户端互传需外部实测。
（原「多边形围栏判据需 ArduPilot 源码」已解决。）

---

## 10. 校准「完全对标」的预期

严格说，**MP 和 QGC 本身也不是功能对等的两款产品**：
- QGC 强在 Plan View 的模式生成、Vehicle Config 引导、Analyze 工具集、多机与跨平台；
- MP 强在长尾配置、插件/脚本、SITL 管理、语音/NMEA/天线跟踪这类「极客」功能。

RGCS目前是「单机、飞行闭环扎实、监控与参数体验好」的形态。要宣称完全对标，
**最小可感知差距是 Plan View 的高级工具（第 3 节）和 Analyze 的类目（第 4 节）**——
这两块补齐，用户从 MP/QGC 迁移时的「功能缺失感」会大幅下降；
剩下的是长尾与产品取舍，按 DECISIONS 流程逐条决策即可。
