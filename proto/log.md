# 日志通道 v2（控制面）

> 阶段 4 收尾。三件事：**从飞控下载日志**、**打开本机日志**（ArduPilot DataFlash / PX4 ULog / MAVLink tlog）、
> **分析日志**（飞行概要 + 事件 + 健康检查）。
>
> 只有 Lead 能改这个文件。

---

## 0. 三种日志，三套格式，一个读法

| 扩展名 | 谁写的 | 格式 | `kind` |
|---|---|---|---|
| `.bin` | ArduPilot 飞控 | DataFlash（`0xA3 0x95` 记录头 + FMT 表） | `dataflash` |
| `.ulg` | PX4 飞控 | ULog（`ULog\x01\x12\x35` 魔数 + 定义段 + 数据段） | `ulog` |
| `.tlog` | **地面站**（MP / MAVProxy / 我们） | 8 字节大端时间戳 + 一个完整 MAVLink 帧 | `tlog` |

**格式按魔数识别，不看扩展名**（用户会改名，下载到一半的文件扩展名也会撒谎）。
三种格式在服务端统一成同一个「格式表 + 记录流」模型，所以曲线/分析/界面只有一条代码路径。

`.tlog` 的时间是**墙钟微秒**，`.bin`/`.ulg` 是开机时间。时长都准，绝对零点不同。

---

## 1. 客户端 → 服务端

### `log.list` —— 列出本机日志目录里的文件
```json
{ "type": "log.list" }
```
应答是下文的 `log.files`：每条 entry 为 `{name,size,mtime,kind}`。`kind` 由服务端只读文件头
16 字节按魔数嗅探（`dataflash` / `ulog` / `tlog` / `mcap` / `unknown`，不解析全文），
扩展名白名单仍为 `.bin/.ulg/.tlog/.mcap`；`mtime` 为秒。

### `log.open` —— 解析并缓存一个日志
```json
{ "type": "log.open", "path": "sample.bin" }
```
`path` 是**相对路径**，只允许在服务端配置的日志目录（默认 `data/logs`）内。
**绝对路径与 `..` 一律拒绝**；`log.qgc.open` / `log.delete`（`source:"qgc"`）另只接受纯文件名（见下）。

### `log.qgc.list` —— 列出 QGroundControl/Logs 目录里的 `.ulg` / `.bin`（按内容 kind 分固件；2026-12-15 新增，同日扩展 `.bin`，2026-12-16 增 kind）
```json
{ "type": "log.qgc.list" }
```
目录由服务端自动识别（`RGCS_QGC_LOG_DIR` 环境变量优先；否则 Windows `%USERPROFILE%\Documents\QGroundControl\Logs`、Unix `$HOME/Documents/QGroundControl/Logs`），**不读取客户端给的路径**。只列一层普通文件中的小写 `.ulg` / `.bin` **候选**（`.px4` 固件、`.tlog`、目录等不列），按 mtime 降序、上限 500。
每条 entry 为 `{name,size,mtime,kind}`：`kind` 由 `sniff_kind` **按文件内容魔数**嗅探（只读头 16 字节，不解析全文）——DataFlash `0xA3 0x95` → `dataflash`；ULog `ULog\x01\x12\x35` → `ulog`；第 9 字节 `0xFD`/`0xFE` → `tlog`；MCAP `\x89MCAP0\r\n` → `mcap`；否则 `unknown`。**扩展名只作候选、不决定固件分类/徽标**：`.bin` 里是 ULog 会得 `ulog`，`.ulg` 里是 DataFlash 会得 `dataflash`；打开后 `log.opened` 的 `kind`/`autopilot` 同样是魔数解析结果。UI 按 `kind` 归入 ArduPilot / PX4 列表，`tlog`/`mcap`/`unknown` 归「其它文件」。
应答：
```json
{ "type": "log.qgc.list", "available": true, "directory": "C:\\Users\\asus1\\Documents\\QGroundControl\\Logs",
  "entries": [ { "name": "log_40_2026-12-2-13-06-34.ulg", "size": 4665335, "mtime": 1796360029000, "kind": "ulog" },
               { "name": "2026-05-27 18-30-14.bin", "size": 3887104, "mtime": 1796360000000, "kind": "dataflash" } ] }
```
`available:false` 表示目录不存在/不可读（`entries:[]`，不报错）；`mtime` 是**毫秒**时间戳（与 `log.list` 的秒不同）。

### `log.qgc.open` —— 打开一份 QGC 目录日志（`.ulg` / `.bin`；`QGroundControl/Logs`，2026-12-15 新增）
```json
{ "type": "log.qgc.open", "name": "2026-05-27 18-30-14.bin" }
```
- `name` 必须是纯文件名（不含 `/`、`\`、`..`）且为小写 `.ulg` 或 `.bin`；只接受 QGroundControl/Logs 目录内的普通文件。**打开/解析本身只读**：不复制、不移动、不修改原文件；只有显式 `log.delete` + `source:"qgc"` 才会删除 QGC 原文件（不可恢复，见 `log.delete`）；`log.clean` 不会触及它。
- 成功：解析并设为 `current`，回与 `log.open` 相同的 `log.opened` 帧（多一个 `"source":"qgc"`；`path` 为文件名）。解析与 `log.open` 相同，走 `parse_any_file` **按内容魔数自动识别**：`.ulg` → `kind:"ulog"`、`autopilot:"PX4"`；`.bin` → `kind:"dataflash"`、`autopilot:"ArduPilot"`（若扩展名与内容不符，以解析结果为准）。原 `log.series`/`log.analysis`/`log.track`/`log.analyze` 等照常可用。
- 失败：`log.error`：`bad_request`（缺/非法 name、非 `.ulg`/`.bin`）、`forbidden`（目录穿越/路径越界）、`not_found`（目录不可用/文件不存在/条目不是普通文件）、`bad_format`（解析失败，用现有友好文案）、`busy`（解析线程异常）。失败不会清掉上一条 `current`。

### `log.series` —— 取几条曲线（**按视口**）
```json
{ "type": "log.series", "msg": "ATT", "fields": ["Roll", "Pitch"],
  "max_points": 1800, "t0": 110377000, "t1": 241337384 }
```
字段名**大小写不敏感**（DataFlash 里是 `Roll`，用户可能输入 `roll`）。

`t0` / `t1` 是**可选的绝对时间窗口**（微秒，与 `points` 的时间戳同一坐标系）。

## 为什么必须有时间窗口（2026-12-08 改）

第一版只有 `max_points`：打开文件时按 4000 点**一次性抽稀**，之后前端无论怎么缩放，
手里都是这 4000 个点。框选放大到 1/30 的窗口后，窗口里只剩一百多个点——
**原始采样已经丢了，再也拿不回来**，看起来就是「曲线变稀、变阶梯、像抽稀坏了」。

现在按视口取数：

- 全览：`t0`/`t1` 给整段范围，服务端按像素列取 min/max 抽到 `max_points`；
- 放大/平移：界面带着**新的窗口**重新请求，窗口内点数 ≤ `max_points` 就**原样返回，一个点都不抽**；
- 于是「放大后看到的是真实采样」与「全览时传得动」同时成立。

`max_points` 建议给 `2 × 绘图区像素宽度`（2 倍是因为每列可能要 min 和 max 两个点）。

### `log.measure` —— 双游标区间统计

```json
{"type":"log.measure","req_id":1,"path":"sample.bin","t0":1000000,"t1":2000000,"fields":[{"msg":"ATT","field":"Roll"}]}
```

`path` 必须匹配当前打开的日志名。客户端按时间先后发送绝对微秒 `t0 < t1`，一次 1–6 条曲线。逐条统计闭区间内的有限原始样本，包含同一时刻的多条记录，排除绘图补点。异常标记只在当前面板中保留。

### `log.analysis` —— 飞行概要 + 事件 + 健康检查
```json
{ "type": "log.analysis" }
```
只对**已经打开**的日志有效；没有打开时回 `log.error` / `code = "not_found"`。
结果可能上千条事件，所以**不在 `log.open` 里一起发**，由界面按需请求。

### `log.track` —— 日志里的航迹（给地图用）
```json
{ "type": "log.track", "max_points": 2000, "t0": 494529977, "t1": 521147589 }
```
`t0`/`t1` 可选，与 `log.series` 同一套语义：给了就只返回这一段。
日志面板框选放大后带着新窗口重新请求，**地图就只显示那一段航迹**（时间联动）。
服务端按三种格式各自的位置消息取点（DataFlash `GPS.Lat/Lng/Alt`、tlog
`GLOBAL_POSITION_INT`、ULog `vehicle_global_position`），**等间隔抽稀**到 `max_points`
（航迹要的是形状，不是极值，所以不用 min/max）。

应答：
```json
{ "type": "log.track", "points": [[47.3977419, 8.5456940, 488.2, 12.4], ...],
  "total": 8834, "downsampled": true, "note": "（没有定位时才有这句）" }
```
- `points` 是 `[lat, lon, alt_m, t_s]`；**用数组不是对象**：2000 个点 × 4 字段，
  对象写法会把帧撑大一倍多，而这条帧是随日志一起过来的
- `total` 是抽稀前的有效点数（`(0,0)` 的"未定位占位"已剔除）
- `t0`/`t1` 回显窗口；缺省（等于 `null`）= 整段
- `downsampled` 为真表示按 `max_points` 等间隔抽稀过

### `log.params` —— 参数变化历史（Log Viewer「参数」页签）
```json
{ "type": "log.params" }
```
只对已经打开的日志有效；没打开时回 `log.error` / `not_found`。
来源：DataFlash `PARM`、tlog `PARAM_VALUE`、ULog `P` 记录（只有初始快照，没有时间）。
应答（`log.params.data`）：
```json
{ "type": "log.params.data",
  "params": [ { "name": "ARMING_CHECK", "changed": true,
                "points": [[0.0, 1.0], [42.5, 0.0]] } ],
  "total": 812, "changed": 2, "note": "" }
```
- `points` 是 `[t_s, value]`：`t_s` 相对日志起点（秒）；ULog 只有初始值时是 `[[0, value]]`
- 同一参数的相邻同值已合并（tlog 连接后 `PARAM_VALUE` 会全量重发，不去重会显示成"每个都变了"）
- `changed = true` 表示飞行中改过（`points` 多于一条）
- ULog 的 `note` 会说明「只有初始快照」；日志完全没有参数记录时 `params` 为空且 `note` 给原因

### `log.delete` —— 批量删除日志文件（app 日志目录 / 显式 QGC 原文件）
```json
{ "type": "log.delete", "names": ["old.bin"] }
{ "type": "log.delete", "names": ["2026-05-27 18-30-14.bin"], "source": "qgc" }
```
- 缺省（或 `source:"app"`）：只删 app 日志目录（`--log-dir`，导入/下载副本所在目录）内的 `.bin/.ulg/.tlog/.mcap` 普通文件；`log.deleted` 形状不变（无 `source`）。
- `source:"qgc"`：**显式**删除 `QGroundControl/Logs` 里选中的原文件，**不可恢复，前端必须二次确认**。只允许 QGC 目录内、小写 `.ulg`/`.bin` 的普通文件；`/`、`\`、`..`、盘符/绝对路径、越界、符号链接/目录、其它扩展名逐条拒绝并给中文原因。与 app 删除相同：**当前打开的日志不删**（先关闭再删）、**部分失败不整体失败**（`removed`/`failed` 同形状），响应额外带 `source:"qgc"`；app 目录完全不受影响。
- 安全边界：名字必须是纯文件名（不含路径分隔符/`..`/盘符），canonicalize 后仍在目标目录内；只删普通文件（不跟随符号链接删到别处）；缺目录/缺文件逐条失败不 panic。

### `log.clean` —— 按保留天数清理旧日志
```json
{ "type": "log.clean", "days": 30, "dry_run": true }
```
`days` 必须是 **1–3650** 的整数（0 不是「删全部」，而是非法参数）。
`dry_run = true` 只列候选，不删任何文件；确认弹层先用它预览。

安全边界与 app 目录的 `log.delete` 相同：只扫日志目录一层、只认 `.bin/.ulg/.tlog/.mcap`、
拒绝绝对路径与 `..`、正在解析的文件不删、mtime 读不到的文件不删。
自动清理由设置里的 `log_retention_days` 控制（0 = 关闭，默认）：
启动时清一次，之后每 24h 检查；本帧用于日志面板的「手动立即清理」。

### `log.remote.list` —— 请飞控报出机载日志列表
```json
{ "type": "log.remote.list" }
```
走 MAVLink 的 `LOG_REQUEST_LIST`（ArduPilot 与 PX4 都实现这套传输协议）。
**必须有链路**（没有链路回 `log.error` / `code = "not_supported"`）。

### `log.remote.download` —— 下载一个机载日志到本机日志目录
```json
{ "type": "log.remote.download", "id": 3 }
```
`id` 来自 `log.remote.entries`。一次只能下一份（`busy`）。
落盘文件名由服务端决定（`remote-YYYYMMDD-HHMMSS-<id>.<扩展名>`），扩展名**看首包的魔数**：
ULog 魔数 → `.ulg`，DataFlash 记录头 → `.bin`，否则 `.bin` 并记一条 note。

### `log.remote.cancel` —— 取消正在进行的下载
```json
{ "type": "log.remote.cancel" }
```

### `log.remote.erase` —— 删除飞控上的一条机载日志
```json
{ "type": "log.remote.erase", "id": 3 }
```
走 MAVFTP `RemoveFile`（opcode 8），**不可撤销**，界面必须先二次确认并展示文件名/大小。
- 只允许删日志目录里的文件：ArduPilot 固定 `/APM/LOGS/<id 补 8 位>.BIN`；
  PX4 用列表阶段遍历出来的 `@MAV_LOG/<日期>/<文件>`（没列过表会回 `not_found`）。
- 下载/列表/删除在途时回 `log.error` / `busy`。
- 结果由 `log.remote.erased` 回来：**只有飞控 ACK 才是真删掉**，NAK/超时都算失败。
- 路径类请求（Open/List/Remove）的 `size` 字段是**路径字节数，不含 NUL**：
  ArduPilot 校验 `strnlen(data) == size`，把 NUL 算进去会被 NAK 3（InvalidDataSize）。

### `log.close`
```json
{ "type": "log.close" }
```

---

## 2. 服务端 → 客户端

### `log.files`
```json
{ "type": "log.files", "files": [ { "name": "sample.bin", "size": 3887104, "mtime": 1796000000, "kind": "dataflash" },
                                  { "name": "disguised.ulg", "size": 123456, "mtime": 1796000100, "kind": "ulog" } ] }
```
每条 entry 增 `kind`：`sniff_kind` 只读文件头 16 字节按魔数嗅探（`dataflash` / `ulog` / `tlog` / `mcap` / `unknown`），不解析全文；扩展名仍只作列表白名单（`.bin/.ulg/.tlog/.mcap`），**固件分类/徽标以 `kind` 为准**（伪装扩展名按内容归类）。`mtime` 仍为秒。

### `log.opened` —— 解析摘要
```json
{ "type": "log.opened",
  "path": "sample.bin",
  "kind": "dataflash",
  "autopilot": "ArduPilot",
  "records": 93772,
  "formats": 187,
  "kinds": 65,
  "params": 812,
  "duration_s": 634.2,
  "parse_ms": 40,
  "messages": [ { "name": "ATT", "count": 1310, "fields": ["TimeUS","DesRoll","Roll"] } ],
  "truncated_tail": true }
```
- `kind` = `dataflash` / `ulog` / `tlog`
- `autopilot` = `ArduPilot` / `PX4` / `unknown`（tlog 里没有"谁写的"信息，不猜）
- `truncated_tail` 表示文件末尾有掉电截断（**正常现象**，不是解析失败，见 PITFALLS A8）

### `log.series.data`
```json
{ "type": "log.series.data", "msg": "ATT", "total": 1310, "t0": 110377000, "t1": 241337384,
  "series": [ { "field": "Roll", "points": [[110377000, 0.13], [110477000, -0.27]] } ],
  "downsampled": true }
```
- `points` 是 `[time_us, value]`，**按时间升序**（前端靠这个做二分查找与连线；
  抽稀每桶取 min/max 时必须按时间顺序输出，不是按值的顺序——这条踩过，见 PITFALLS A13）
- `total` 是这个窗口里的**原始点数**（抽稀前）。界面可据此判断"还能不能再放大"
- `t0`/`t1` 原样回显窗口，便于界面确认这批数据属于哪个视口
- `downsampled` 为真表示按 `max_points` 抽稀过（按像素列取 min/max，保留尖峰）
- 取不到数值的字段（字符串/数组）**不出现在 `series` 里**，而不是给一条全 0 的假曲线

### `log.measure.data`

```json
{"type":"log.measure.data","req_id":1,"rows":[{"msg":"ATT","field":"Roll","stats":{"count":2,"first":3,"last":1,"min":1,"max":3,"mean":2}}]}
```

按请求顺序返回。首末值按记录顺序取值，均值为样本算术平均值。字段缺失或无有效样本时 `stats` 为 null。请求失败时返回同一 `req_id`、空 `rows` 与 `error` 说明。

### `log.analysis.data`
```json
{ "type": "log.analysis.data",
  "kind": "ulog",
  "autopilot": "PX4",
  "firmware": "1.14.0 (px4_fmu-v6x)",
  "duration_s": 123.4,
  "records": 200312,
  "messages": 118,
  "params": 1420,
  "flight": {
    "airborne_s": 61.2,
    "max_alt_m": 120.5,
    "max_speed_ms": 18.2,
    "distance_m": 1203.4,
    "modes": [ { "t_s": 0.0, "name": "MANUAL" }, { "t_s": 12.3, "name": "AUTO_MISSION" } ]
  },
  "events": [ { "t_s": 3.0, "level": "warn", "text": "EKF variance" } ],
  "checks": [ { "level": "warn", "name": "GPS", "detail": "全程未取得 3D 定位" } ],
  "notes": [ "时间轴是地面站墙钟（tlog），与飞控开机时间不同" ] }
```
- `level` = `info` / `warn` / `error`（`events` 与 `checks` 都是）
- `flight` 的数值取不到时是 `0`（不是 `null`），并在 `notes` 里说明缺什么
- `events` 最多 1000 条（按时序，超出截尾并在 `notes` 里说明）
- `modes` 的 `name` 来自静态模式表（ArduPilot 按机型、PX4 按 `commander_state`）；
  表里没有的值原样以数字给出，例如 `"mode 27"`

### `log.remote.entries` —— 机载日志列表
```json
{ "type": "log.remote.entries",
  "entries": [ { "id": 3, "size": 1234567, "time_utc": 1700000000, "last": true } ],
  "complete": true }
```
- `time_utc` 是飞控报的 Unix 秒（0 = 飞控没对时）
- `complete = false` 表示只收到一部分（超时），界面要说"列表不完整"而不是假装完整

### `log.download.progress` —— 下载进度
```json
{ "type": "log.download.progress", "id": 3, "received": 655360, "total": 1234567,
  "state": "running", "name": "", "message": "" }
```
- `state` = `starting` / `running` / `done` / `error` / `cancelled`
- `done` 时 `name` 是落盘文件名（随后界面自己发 `log.list` 刷新），`message` 为空
- `error` 时 `message` 说明原因（超时 / 序号错乱 / 写盘失败）

### `log.remote.erased` —— 机载日志删除结果
```json
{ "type": "log.remote.erased", "id": 3, "path": "/APM/LOGS/00000003.BIN", "ok": true, "message": "" }
```
- `ok = true`：飞控 ACK 确认已删；界面把这条从列表里去掉
- `ok = false`：飞控 NAK 或超时（重发 3 次仍无应答），`message` 是人话原因；
  **条目必须留在列表里**（飞控上还在）
- 服务端预先拒绝（`busy` / `not_found` / 路径不在白名单 `denied`）仍走 `log.error`

### `log.deleted`
```json
{ "type": "log.deleted", "removed": ["old.bin"], "failed": [ { "name": "x.bin", "reason": "文件正在被解析" } ] }
```
`source:"qgc"` 的删除响应额外带 `source:"qgc"`（app 目录删除的响应形状不变，无该字段）：
```json
{ "type": "log.deleted", "source": "qgc", "removed": ["2026-05-27 18-30-14.bin"],
  "failed": [ { "name": "log_40_2026-12-2-13-06-34.ulg", "reason": "文件正在被解析，先关掉它再删" } ] }
```
部分失败不整体失败：成功的进 `removed`，失败的逐条进 `failed`（中文原因）；前端收到 `source:"qgc"` 时额外刷新 `log.qgc.list`（app 删除仍只刷 `log.list`）。

### `log.cleaned`
```json
{ "type": "log.cleaned", "days": 30, "dry_run": false,
  "candidates": [ { "name": "old.bin", "size": 3887104, "mtime": 1796000000 } ],
  "removed": ["old.bin"],
  "failed": [ { "name": "open.bin", "reason": "文件正在被解析，先关掉它再删" } ],
  "freed_bytes": 3887104 }
```
`dry_run = true` 时 `removed` 为空、`freed_bytes = 0`。
`candidates` 里带 `reason` 的条目表示「命中了年龄条件但跳过」，不会出现在 `removed` 里。
部分失败不整体失败：成功删掉的照常列在 `removed`，失败的逐条给原因。

### `log.error`
```json
{ "type": "log.error", "code": "not_found", "message": "..." }
```
`code` 取值：`not_found` / `denied` / `bad_format` / `busy` / `not_supported` / `timeout` / `internal`

---

## 3. HTTP：把外部文件放进日志目录

`POST /logs/import?name=<文件名>`，请求体是**原始字节**（不是 multipart），成功回 JSON：

```json
{ "ok": true, "name": "2026-01-02 flight.ulg", "size": 4321987, "kind": "ulog" }
```
成功响应增 `kind`：写完后按内容魔数嗅探（同 `log.files`；扩展名只作落盘白名单，不决定固件分类）。

规则：

1. `name` 只取**文件名部分**（`/`、`\\`、`..` 一律剥掉），扩展名白名单 `.bin` / `.ulg` / `.tlog` / `.mcap`；
2. 上限 512 MB（超过回 413）；
3. 同名覆盖（用户重新导入同一份文件时不该报错）；
4. 只写不读：写完后前端自己发 `log.list`；响应带 `kind`（按写后内容嗅探）。

**为什么需要**：桌面壳/浏览器拿到的文件在用户的随便哪个目录里。没有这个端点，用户得先手动
把日志拷进 `data/logs`——而这恰恰是最容易被忘掉、然后以为"日志功能坏了"的一步。

---

## 4. 规则

1. **路径白名单**：只接受相对路径，解析后必须仍在日志目录内（canonicalize 后比较前缀）。
   任何绝对路径、`..`、符号链接逃逸一律 `denied`。
2. **一次只缓存一个日志**。`log.open` 新文件会替换旧的（用户是在分析，不是比对）。
3. **解析放阻塞线程**（`spawn_blocking`）：4 MB 文件 40 ms，放 async 线程里会卡住整个 WS。
4. **抽稀按像素列取 min/max**（与 Plot 面板一致），不要等间隔抽样 —— 那会抹平尖峰。
5. 回放模式（`--source mcap:`）也能用日志通道：两者互不干扰（回放是遥测源，日志是文件分析）。
6. **下载产物直接进日志目录**，所以下载完不用拷来拷去；但下载**不做**解压/转换 ——
   落盘的就是飞控发出来的字节，与 MP/QGC 下载到的东西逐字节一致。
7. **本机写操作只有三个**：`log.delete`、`log.clean`、`/logs/import`。其中 `log.delete` 缺省只删 app 日志目录；带 `source:"qgc"` 时才显式删除 `QGroundControl/Logs` 内的 `.ulg`/`.bin` 原文件（不可恢复，需二次确认）；`log.clean` 与 `/logs/import` 只作用于 app 日志目录；打开/解析/列表（`log.qgc.open`/`log.qgc.list`）不修改 QGC 原文件。
   唯一会改飞控存储的是 `log.remote.erase`（用户二次确认后发 MAVFTP RemoveFile，只删日志文件）。
   自动清理默认关闭（`log_retention_days = 0`）；开启后启动清一次、之后每 24h 一次。

### 0.1 三种格式的内存与耗时（实测，release）

| 格式 | 文件 | 解析 | 峰值内存 |
|---|---|---|---|
| DataFlash | 82.6 MB | 274 ms | ≈ 文件大小 × 2（blob + 记录索引）|
| ULog | 4.5 MB | 9–16 ms | ≈ 文件大小 × 1.2 |
| tlog | 34.7 MB | 737 ms | **62 MB**（单趟转换；两趟版本是 454 MB）|

> tlog 是**地面站**录的链路全量帧，同一次飞行它比飞控内部日志大一个数量级。
> 分析飞行本身优先用 `.bin` / `.ulg`；tlog 用来回答「当时界面看到了什么」。

---

## 5. 下载速度（2026-12-10 实测，PX4 1.18 / Pixhawk 6C / USB）

`log.remote.download` 走 **MAVFTP BurstReadFile**（不是 `LOG_REQUEST_DATA`）：
后者是「发 90 B 等 90 B」，吞吐 = 90 B / RTT；前者一次请求、飞控按 35 KB 一段
连续灌包，吞吐 = 链路能给的带宽。

| 文件 | 耗时 | 吞吐 |
|---|---|---|
| 529 KB `.ulg` | 2.0 s | 264 KB/s |
| 2.8 MB `.ulg` | 7.7–8.2 s | 340–361 KB/s |

同一条链路上，独立探针（`cargo run -p gcsd --example ftp_speed`，只做 FTP 不做别的）
是 325 KB/s —— 说明**瓶颈不在 gcsd 的处理**，而在「PX4 每 35 KB 收一次 burst 请求」这条
协议节奏上。想再快只能提高链路波特率或换 `LOG_REQUEST_DATA` 之外的通道。

**协议实现的三个硬约束**（写错任何一个都会退化成 0 B/s，详见 PITFALLS E8）：

1. **ACK 的 `data` 没有 error 前缀** —— 只有 NAK 的 `data[0]` 才是错误码；
2. **PX4 的 `BurstReadFile` 请求里 `size` 必须 ≤ 239** —— 固件只用它做合法性检查
   （`size > 239` → NAK 3），真正的长度由飞控按 35 KB 分段决定；
3. **RESET 与 OPEN 必须串行** —— 等 RESET 的应答到了再发 OPEN，否则 PX4 回 103；
4. **路径类请求的 `size` 不含 NUL** —— Open/List/Remove 的 `size` 是路径字节数，
   ArduPilot 校验 `strnlen(data) == size`，多 1 字节回 NAK 3（InvalidDataSize）。

回归口径：

```bash
# 需要飞控在 COM14 上；id 用 log.remote.entries 里的编号
node scripts/log-speed-probe.mjs ws://127.0.0.1:8080/ws 134
# 期望：kbps ≥ 150（USB），stalls 不随文件变大而增加
```

**列表**：PX4 的日志列表是遍历 `@MAV_LOG` 下的日期目录得到的（`LOG_REQUEST_LIST` 报的
size 与真实文件大小对不上）。每个目录靠「静默 150 ms 或空应答」推进，20 个目录约 6 s。
