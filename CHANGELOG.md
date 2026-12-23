# 更新日志（Changelog）

本文件记录值得用户注意的变更。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。
更早版本与完整发布附件见 [GitHub Releases](https://github.com/YQHD711/rgcs/releases)。

## [Unreleased]

自 v0.5.0（2026-12-20）以来尚未发版的变更：

### Added

- **调校 / 日志算法**：ARX-OE 模型对比与四折验证门控、AutoTune 分阶段波形与合格扫描窗、
  三轴角速率瞬态 / 频响分析、外环 P 增益对比与连续模型搜索；离线 PID 候选对比。
- **日志**：游标间原始采样测量与异常区间标注；统一健康摘要与 DataFlash 采样定位；
  机载日志筛选 / 排序、分页 PX4 列表与下载队列；飞行事件按文本与严重级别过滤。
- **任务 / 引导**：guided 动作与地形跟随规划；按航段检查地形越障。
- **感知 / 链路**：ADS-B 与 Remote ID 交通、相机云台 v2；GeoTAG 图片标注；NMEA 0183 UDP 输出。
- **视频**：H.265、HUD、音频与天线跟踪器。

### Fixed

- 参数：写入后回读校验；PX4 整数精度与掩码保持；参数行可读性。
- 调校：修正四折中位数；恢复严格 clippy 门禁；撤回旧版步长搜索 UI 选项。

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
