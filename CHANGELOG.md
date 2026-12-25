# 更新日志（Changelog）

本文件记录值得用户注意的变更。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。
更早版本与完整发布附件见 [GitHub Releases](https://github.com/YQHD711/rgcs/releases)。

## [0.6.0] - 2026-12-25

相对 v0.5.0（2026-12-20）的变更：

### Added


- **统一连接管理（D-026）**：后端 `gcsd::link` 成为连接生命周期唯一所有者——候选规划（用户候选 → 上次成功 → 默认枚举）、自动探测（命中必须是一帧 CRC 正确的完整 MAVLink 帧；用户候选/上次成功先试、默认枚举兜底；`link.status` 带 `probe_done/probe_total` 进度）、可配置重试间隔（设置面板「失败重试间隔（秒）」/ `settings.link_retry_s`，默认 3 s，`0`=只试一轮）、`last_ok`/`recent` 持久化到 `data/link-state.json`；`link.status` 新增 `source`、`retry_attempt`、`retry_in_s`、`retry_interval_s`、`probe_done`、`probe_total`、`last_ok`、`recent`、`candidates`。
- **自动探测全候选高并发（D-027）**：preferred（用户候选 + 上次成功）与 fallback（默认枚举）合并后同时探测（并发上限 32），首个完整有效 MAVLink 帧命中、其余立即取消；串口组在 3 s 总窗口内循环重开/换波特率重试（1.2 s slice + 120 ms 间隔），TCP 整窗 1.2 s、UDP 3 s。新增 `gcsd --no-serial`（auto 默认枚举跳过本机串口，SITL 探针隔离真机用）。实测真机冷启动（过期 last_ok）从 ~9.4 s 降到 **39 ms**，热启动 **38.6 ms**。
- **全局界面 i18n（P1 / D-028）**：英文作为源语言（`web/src/locales/en.json`）+ `zh-CN.json`，扩展 `lang.svelte.ts` 为唯一全局 locale（`t()` / `currentLocale()`，默认 zh-CN，旧 `rgcs.lang` 兼容）；顶栏、更多菜单、连接弹窗、`linkUi`/`linkTraffic` 文案、预设显示名全部走词典，切换语言全外壳即时生效。新增 `scripts/check-ui-i18n.mjs`（key/占位符/引用/硬编码 baseline 只许降不许升）接入 CI 与 pre-commit；`pnpm test` 510 → 519。SettingsDock/各面板正文（P3）与后端错误码协议（P2）后续迁移。
- **Rust 后端 i18n（D-032）**：新增 `crates/i18n`（`be.*` 词典 **2239 条**、`i18n::tr!`、task-local/线程级 locale、`i18n::blocking`）；前端 WS `lang.set` + `rgcs.locale` cookie + HTTP `locale_scope`；已迁 **logtools、server（HTTP + WS 控制域）、gcsd、mission、media、telemetry、recorder、firmware、logparse、tuning、transport、params、mav-core、agent**；`mission/template.rs` 改 key 源数据；日志/断言/测试/示例与诊断英文；新增 `check-rust-i18n.mjs` 门禁（第 11 项）。`cargo test --workspace` 1250 passed / 4 ignored；**rust 硬编码 53788 → 0 字**；`be.*` 2501 key。web 余 666 字内部逻辑值（不显示）。
- **全量前端国际化（D-031）**：剩余 142 个文件全部迁入 en/zh 词典（合计 **7189 key**）；`paramNames.ts`、19 个声明式 `defs/*.json`、地图源名、文件管理根标签、DFU 提示、`command.error`/`passthrough.error` 已知 code 全部本地化；EN 下 20/20 预设整页无中文、无裸 key，切回中文正常。入口 HTML 加 `Cache-Control: no-cache` 防止升级后 WebView2 用旧前端。Rust 后端界面文案随后已由 D-032 全量迁移（见上）。
- **设置域本地化（P3 首块 / D-030）**：`SettingsDock` 整块文案走 `settings.*` 词典（en/zh 各 375 key），`signingBadge(state, locale)`、缩放「自动」、`parseRetryInput` 的 `errorKey` 接当前 locale，校验/成功/失败提示随语言即时重渲染；`/settings` 的 400/403/500 响应新增 `error_code` + `error_params`（18 个 `settings.*` 码，`error` 改英文回退，旧字段保留），前端按 `errors.settings.*` 渲染。EN 设置抽屉整块 CJK=0；web 单测 → 526。
- **连接族错误码（P2 / D-029）**：`link.status` 新增 `error_code` + `error_params`（`error` 保留为英文回退，建链成功后一起清空）；`gcsd::link::LinkFailure` 统一发稳定码（`link.autoprobe_failed{groups}`、`link.tcp_refused{endpoint}`、`link.serial_access_denied`、`link.serial_not_found`、`link.serial_open_failed`、`link.tcp_timeout`、`link.port_busy`、`link.open_failed`、`link.interrupted`、`link.interrupted_detail`、`link.bad_endpoint`）；`link.error` 的 `message` 改为英文回退（code 不变），`bt.error` 增 `error_code=bt.scan_failed` 与 `error_params{detail}`。前端新增 `linkErrorText()` / `linkCommandErrorText()`，按 `errors.<code>` 词典（en/zh-CN 各 262 key）渲染 `.lerr`、tooltip 与 `linkNote`；旧后端/未知码回退原 `error`。连接弹窗 EN 模式下红色错误块不再显示中文；SITL 探针 25/25、web 单测 519 → 523。
- **连接面板统一消费 `link.status`**：探测中/重试中显示进度与倒计时，任何 `connecting`/`disconnected` 阶段都有「停止/断开」入口（修复自动探测没找到端口时无法停止的 bug）；连接面板的「最近使用」「上次连通」改由后端提供，去掉 localStorage 重复状态。
- **SITL 连接探针**：`scripts/link-probe.mjs`（真实 ArduCopter SITL 25 项：auto 命中、掉线按间隔重连、SITL 重启后自动重连、等待中停止、auto 失败重试中停止），接入 `probe-check.mjs --only link`。
- **调校 / 日志算法**：ARX-OE 模型对比与四折验证门控、AutoTune 分阶段波形与合格扫描窗、
  三轴角速率瞬态 / 频响分析、外环 P 增益对比与连续模型搜索；离线 PID 候选对比。
- **日志**：游标间原始采样测量与异常区间标注；统一健康摘要与 DataFlash 采样定位；
  机载日志筛选 / 排序、分页 PX4 列表与下载队列；飞行事件按文本与严重级别过滤。
- **任务 / 引导**：guided 动作与地形跟随规划；按航段检查地形越障。
- **感知 / 链路**：ADS-B 与 Remote ID 交通、相机云台 v2；GeoTAG 图片标注；NMEA 0183 UDP 输出。
- **视频**：H.265、HUD、音频与天线跟踪器。

### Fixed

- 自动连接：TCP 探测窗口由 800 ms 改为整窗 1.2 s，避免冷启动 ArduCopter SITL 首帧（实测约 1.0 s）被漏掉、以及探测超时断开导致刚启动的 SITL 退出；探测命中不再把任意 `0xFD`/`0xFE` 字节当 MAVLink。
- 自动连接：修复旧 `last-link.txt` 的串口波特率过期（如 `serial:COM14:57600`）时默认枚举组被整组丢掉、永不尝试 115200 的问题；`last_ok` 端口在默认组里时沿用默认波特率顺序；串口组每个尝试等满 1.2 s 再换波特率/重开，避免错波特率下约 130 ms 一次 DTR 复位把 USB CDC 打到掉线。
- 连接弹窗：`.linkpop` 限制在视口内（`max-height: calc(100dvh - 48px)`）并可纵向滚动，不再被底部裁掉；支持点击弹窗外部遮罩、按 `Esc`、点右上角「×」关闭（不再只能再点顶栏「连接」）。
- 参数：写入后回读校验；PX4 整数精度与掩码保持；参数行可读性。
- 调校：修正四折中位数；恢复严格 clippy 门禁；撤回旧版步长搜索 UI 选项。
- Android 构建：mobile 端 `RunConfig` 初始化补 `no_serial` 字段（修复 Android 打包编译 E0063）。

### Changed

- 移动端横屏触控布局与日志工作区空间回收；Studio 刷新飞行参数并集成地形预览。
- 工程治理（2026-12-23）：对齐 rustfmt / prettier 基线；仓库卫生与测试夹具单真源；
  提交规范 / DCO 覆盖 main；新增成熟度评估与架构决策记录。详见该日期的治理提交。

## [0.5.0] - 2026-12-20

### Added

- 任务规划：凹多边形与双网格测绘、相机间距计算、航点复制与批量改速、上传前后任务差异核对；
  QGC `.plan` 往返保留规划 Home、围栏与集结点附件，测绘与走廊按文件内已生成指令展开。
- 地图与飞行页：紧凑状态栏；离线底图框选与缓存覆盖检查；可离线回读的航线高程剖面。
- 配置与调校：整合电机 / 输出与舵机 / 继电器入口；遥控校准与手动编辑；传感器安装位置与角度可视化；
  PID 暂存与回读验证。
- 日志复盘：机载下载结果直接打开分析；DataFlash / ULog 事件点击可同步定位曲线与地图。

## [0.4.9] - 2026-12-19

### Added

- 集中式文件管理面板：统一浏览 `data/logs`、`data/firmware`、`data/exports`、`data/tiles` 的数量 / 占用 / 时间，
  支持按根导入、下载、批量删除（二次确认）、按保留天数清理与日志改名；正在解析的日志受保护。
- 统一导出与保存：所有面板导出统一走 `downloadBlob`，浏览器直接下载并尽力写入服务端 `data/exports`。
- 开发磁盘治理：`node scripts/clean-dev.mjs`（默认只读报告；`--clean` / `--all` / `--data-logs`）。

### Changed

- 构建与首屏：中文参数字典拆为独立 chunk；sourcemap 改为显式开启；静态资源 gzip / brotli；
  release 启用 thin LTO、单 CGU 与 strip。
- 安全与架构加固：通用上传同名拒绝覆盖；瓦片清理跳过符号链接；补充服务职责、共享状态所有权、
  危险操作契约与平台验证矩阵；面板跨组件依赖检查纳入 CI；修复 Core 档 `log.rename` 不可达分支。

## [0.4.8] - 2026-12-18

### Added

- 内置电调调参与三种 4way 传输（ArduPilot `AP_BLHeli`、PX4 `SERIAL_CONTROL` ESC 桥接、本机独立串口）；
  内置 AM32 / BLHeli_S（含 Bluejay）调参，读写逐字节回读校验；三种 DShot 通道配置。
- 顶栏真实 MAVLink 上下行流量 HUD（1 秒窗口、1 Hz 刷新）；server `stats` 新增 `rx/tx_bytes_per_s`、`rx/tx_frames_per_s`。

### Fixed

- PX4 电调直通握手超时与诊断；BLE（T10）遥测断断续续（改用 BLE 专用流率、报文新鲜度看门狗、限速参数请求）。

## 更早版本

- [v0.4.3](https://github.com/YQHD711/rgcs/releases/tag/v0.4.3)（2026-12-16）及更早：见 GitHub Releases 与 README 历史发布记录。
