# 任务（航点）协议 v1

> 阶段 3。数据模型在 `crates/mission`，协议编解码也在这里；**地图端交互**在前端。
>
> 只有 Lead 能改这个文件。

---

## 1. 坐标：**int32 度的 1e7 倍**

`MISSION_ITEM_INT` 的 `x`/`y` 是 `int32`，单位是**度 × 1e7**（PITFALLS B1）。

| 浮点度 | int32 |
|---|---|
| `47.3977419` | `473977419` |
| `-122.0800351` | `-1220800351` |
| `-0.0000001` | `-1` |

**截断方向是向零（trunc），不是 floor**。用 `as i32` 在 Rust 里就是向零，符合要求；
但**不要**用 `f64::floor()`——负数会偏一个单位（`-0.0000001` 会变成 `-1` 而 floor 给 `-1`…
注意 `-1.5e-7` floor 得 `-1`、trunc 得 `0`，两者不同）。

反过来（int32 → 度）直接除 1e7，**不要做任何取整**。

## 2. 载具命令（`MAV_CMD`）

| 命令 | 含义 | 关键参数 |
|---|---|---|
| `NAV_WAYPOINT` (16) | 航点 | param1 = 停留秒数，2 = 接受半径 |
| `NAV_TAKEOFF` (22) | 起飞 | param1 = 最小俯仰，param7 = 高度 |
| `NAV_LAND` (21) | 降落 | param7 = 高度（通常 0） |
| `NAV_RETURN_TO_LAUNCH` (20) | 返航 | — |
| `NAV_LOITER_UNLIM` (17) | 无限盘旋 | param3 = 半径 |
| `NAV_LOITER_TURNS` (18) | 盘旋 N 圈 | param1 = 圈数 |
| `NAV_LOITER_TIME` (19) | 盘旋 N 秒 | param1 = 秒数 |
| `NAV_SPLINE_WAYPOINT` (82) | 样条航点 | — |
| `DO_JUMP` (177) | 跳转 | param1 = 目标序号，param2 = 次数 |

**frame 字段**（坐标系）必须原样保留：`MAV_FRAME_GLOBAL_RELATIVE_ALT_INT`(6) 是相对 home 的高度，
`MAV_FRAME_GLOBAL_INT`(5) 是绝对高度。**混用会让飞机飞错高度**，且界面上看不出差别。

## 3. 协议流程（不许"现代化"）

```
下载：
  地面站 → MISSION_REQUEST_LIST
  飞控   → MISSION_COUNT { count }
  地面站 → MISSION_REQUEST_INT { seq=0 }
  飞控   → MISSION_ITEM_INT { seq=0 }
  ...逐条...
面积小、条数少，但**必须逐条**——这是协议本身，不要发明批量。

上传：
  地面站 → MISSION_COUNT { count }
                  飞控 → MISSION_REQUEST_INT { seq=0 }   ← 注意方向：飞控来要
  地面站 → MISSION_ITEM_INT { seq=0 }
  ...
  飞控 → MISSION_ACK { type=MAV_MISSION_ACCEPTED }
```

**超时重传**：每条 `MISSION_REQUEST_INT` 3 秒无应答重发，最多 3 次，之后放弃并回。
飞控对重复的 seq 是幂等的（会再发一次 item），所以重传安全。

## 4. 与地图的交互（阶段 3 前端）

- 增删改航点后**必须重新上传**，不要假设飞控会自动同步
- 上传前与飞控端的现有任务做 diff（下载一份比对），避免覆盖别人的编辑
- 航点序号从 0 开始，`seq=0` 通常是 home 或第一个航点（依 `MISSION_COUNT` 的语义）

## 5. 验收
与 Mission Planner 互传同一航线，**飞控端下载后逐点坐标精确相等**（int32 完全相等，不是"差不多"）。

---

## 6. WebSocket 控制帧（前后端契约）

> 与 `proto/params.md` 同级：任务操作是低频、带状态机的，走 JSON 控制帧，不走遥测定长帧。

### 客户端 → 服务端

| 帧 | 含义 |
|---|---|
| `{"type":"mission.download"}` | 从飞控下载当前任务 |
| `{"type":"mission.upload","items":[{...}]}` | 上传一条任务（items 为空 = 清空任务） |
| `{"type":"mission.current"}` | 查询服务端缓存的任务与当前航点 |
| `{"type":"mission.stats",...}` | 统计当前草稿（纯计算，不碰飞控） |
| `{"type":"mission.transform",...}` | 对当前草稿做几何变换，返回新 items（纯计算） |
| `{"type":"mission.follow_terrain",...}` | 按地形剖面高程重算航点高度（地形跟随，纯计算） |
| `{"type":"mission.export",...}` | 把本地草稿导出成 RGCS JSON / KML / QGC .plan / MP .waypoints（纯计算） |
| `{"type":"mission.import",...}` | 从 RGCS JSON / KML / QGC .plan / MP .waypoints 导入草稿（纯计算） |

### 统计与变换（纯计算帧）

> **请求关联 `req_id`（可选）**：`mission.stats`、`mission.transform`、`mission.follow_terrain`、
> `mission.templates`、`mission.template.apply`、`mission.export`、`mission.import` 七条纯计算请求都接受可选的顶层
> `req_id`（数字或字符串，原样保留）。服务端在对应的成功答复帧（`mission.stats.result` /
> `mission.transform.result` / `mission.follow_terrain.result` / `mission.templates.result` / `mission.template.result` /
> `mission.export.result` / `mission.import.result`）以及这些请求产生的 `mission.error` 帧
> （含 `internal` 计算异常）的顶层原样回显 `req_id`，用于客户端丢弃过期/乱序答复。
> 请求不带 `req_id` 时应答也不带该字段——向后兼容，旧客户端可省略。

这两条**不读写飞控**：前端把本地草稿 items 发过来，服务端调 `mission::stats` 的纯函数算完，
把结果**定向发回发起的这个客户端**（不广播——别的客户端在编辑自己的草稿）。
算法、单测在 [crates/mission/src/stats.rs](../crates/mission/src/stats.rs)。

`mission.stats` 请求（速度/电量由前端从飞控参数读出，0 = 未知）：
```jsonc
{ "type": "mission.stats",
  "items": [ /* upload 同款元素 */ ],
  "home": { "lat": 47.3977, "lon": 8.5456 },   // 可为 null
  "cruise_mps": 12, "climb_mps": 5, "descend_mps": 3,
  "capacity_mah": 5000, "cruise_a": 10 }
```
答复 `mission.stats.result`：
```jsonc
{ "type": "mission.stats.result",
  "waypoints": 8, "distance_m": 1234.5, "max_home_m": 980.2,
  "climb_m": 120, "descend_m": 120,
  "time_s": 210.5, "energy_mah": 584.7, "batteries": 0.12,
  "note": "巡航速度未知，按 12 m/s 估算" }
```
`null` 的字段表示**未知**（没给电量参数、没 home），前端显示"—"并给出原因，不拿默认值冒充真值。

`mission.transform` 请求（`op` 四选一；`center` 缺省用 home，再缺省用带坐标航点的质心）：
```jsonc
{ "type": "mission.transform", "items": [ ... ],
  "op": { "kind": "translate", "north_m": 10, "east_m": 20 } }
{ "type": "mission.transform", "items": [ ... ],
  "op": { "kind": "rotate", "deg": 90 }, "center": { "lat": 47.0, "lon": 8.0 } }
{ "type": "mission.transform", "items": [ ... ],
  "op": { "kind": "scale", "factor": 1.5 } }
{ "type": "mission.transform", "items": [ ... ],
  "op": { "kind": "altitude", "mode": "set", "value": 80 } }   // mode: set | offset
```
答复 `mission.transform.result`：`{"type":"mission.transform.result","items":[ /* 变换后的同款元素 */ ]}`。
无坐标的动作（DO_ 系 / RTL / LAND / JUMP / TAKEOFF）坐标不动——它们在飞控里本就不读经纬度。

### 地形跟随重算 `mission.follow_terrain`（纯计算帧）

按地形剖面查询到的地面高程，把普通航点（`MAV_CMD_NAV_WAYPOINT`=16）的高度重算成
「地面 + 目标离地高度 AGL + 安全余量」。前端把 `/tiles/profile` 答复里的 `samples` / `ground`
**原样回传**——服务端不重查地形，保证「看到的剖面」与「重算用的高程」是同一份数据。
`ground[i]` 是 `samples[i]` 处的地面海拔（米，null = 该点缺高程）。

```jsonc
{ "type": "mission.follow_terrain", "items": [ /* upload 同款元素 */ ],
  "samples": [ /* Profile.samples 原样：{lat,lon,distance,altitude,waypoint} */ ],
  "ground": [ 95.5, 120.0, null ],   // 与 samples 等长，null = 缺高程
  "home_alt": 90.0,                  // home 海拔（米）；baked + 相对高度基准时必需
  "agl": 30.0,                       // 目标离地高度，1..500 米
  "margin": 5.0,                     // 安全余量，0..200 米
  "mode": "baked",                   // baked | terrain_frame
  "req_id": 7 }
```

`mode` 两种：

| 模式 | 行为 | 高度换算 |
|---|---|---|
| `baked` | 保持原 frame，把航点海拔抬到「地面 + AGL + 余量」 | frame 0/5：`alt = 目标海拔`；frame 3/6：`alt = 目标海拔 - home_alt`；其它 frame 跳过 |
| `terrain_frame` | 改成地形高度基准，飞控实时跟随地形 | frame 改 10（INT 输入改 11），`alt = AGL + 余量` |

服务端只处理 `samples[i].waypoint` 指向的普通航点；动作项（ROI/DO_ 系/降落等）保持原高度。
缺高程的航点**保持原高度**并计入 `missing`，不估算。答复：

```jsonc
{ "type": "mission.follow_terrain.result", "items": [ /* 重算后的同款元素 */ ],
  "changed": 4, "missing": 1, "note": "baked 模式：重算 4 条航点，1 条因缺高程保持原高度…",
  "req_id": 7 }
```

边界：`baked` 只保证**采样点处**离地（采样间隔约 90 m），段间凸起不保证；
严格地形跟随请用 `terrain_frame`（需飞控加载地形数据，非所有固件/机型支持）。
两种模式都不生成飞行安全结论，仍需人工核对地形与障碍物。

### 任务文件、KML 与 QGC / Mission Planner 互通（纯计算帧）

四种格式的职责不同：

| format | 写什么 | 文件 / 用途 |
|---|---|---|
| `json` | RGCS 原生任务文件：全部字段（command / frame / params / DO_ 动作） | `.json`，存盘再打开逐字段无损 |
| `kml` | 只有带坐标的航点几何 | `.kml`，给 Google Earth 等看几何；DO_ 动作无法表达 |
| `qgc_plan` | QGC SimpleItem 任务项（7 参数、doJumpId、autocontinue） | QGroundControl `.plan`：fileType=Plan、version=1、mission.version=2 |
| `mp_waypoints` | MP 任务项 + 第 0 行 home | Mission Planner `.waypoints`：QGC WPL 110，12 列文本 |

导出请求：
```jsonc
{ "type": "mission.export", "format": "json",        "items": [ /* upload 同款元素 */ ] }
{ "type": "mission.export", "format": "kml",         "items": [ /* ... */ ] }
{ "type": "mission.export", "format": "qgc_plan",    "items": [ /* ... */ ],
  "home": { "lat": 47.39, "lon": 8.54, "alt": 488.0 } }          // home 可省 / 可 null；alt 可省（默认 0）
{ "type": "mission.export", "format": "mp_waypoints", "items": [ /* ... */ ], "home": { /* 同上 */ } }
```
答复：
```jsonc
{ "type": "mission.export.result", "format": "qgc_plan", "text": "{\"fileType\":\"Plan\",...}" }
{ "type": "mission.export.result", "format": "mp_waypoints", "text": "QGC WPL 110\n..." }
```
home 只在 qgc_plan / mp_waypoints 中使用：前端会传已下载任务的 remoteHome；缺省或 null 时服务端用**首个带非零坐标的任务项位置占位**，高度写 0（不把相对高度误当 AMSL），界面提示这是占位。围栏、集结点与 QGC ComplexItem 不进入导出。

导入请求：
```jsonc
{ "type": "mission.import", "format": "json",         "text": "{...}" }
{ "type": "mission.import", "format": "kml",          "text": "<kml>...</kml>" }
{ "type": "mission.import", "format": "qgc_plan",     "text": "{\"fileType\":\"Plan\",...}" }
{ "type": "mission.import", "format": "mp_waypoints", "text": "QGC WPL 110\n..." }
```
答复：
```jsonc
{ "type": "mission.import.result", "format": "qgc_plan",
  "items": [ /* 同 upload 元素，seq 已重编成 0..N-1 */ ],
  "note": "从 QGC .plan 导入 4 个 SimpleItem；planned home 不进入草稿" }
```
限制与语义：

* 文件文本上限 **10 MB**，条目上限 **10000**；越界回 `mission.error / bad_request`。
* `format` 只认 `json / kml / qgc_plan / mp_waypoints`，缺省或未知一律报错（不静默猜）；答复的 `format` 与请求不一致时前端丢弃。
* JSON 只接受 `format = "rgcs-mission"`、`version = 1`；经纬度越界、NaN/Inf 一律拒绝。
* KML 支持 Placemark `<Point>`、`<LineString>`、`<gx:Track>`；有 Placemark 时忽略 LineString（避免自己导出的「点 + 航线」被读成两份）。
* **QGC .plan 导出**：每条任务项为 SimpleItem；`params` 固定 7 项 `[p1,p2,p3,p4,lat,lon,alt]`；`doJumpId` 从 1 连续编号；坐标帧换算为 QGC 认的 0/3/10（5→0、6→3、11→10，2 等动作帧保持）；`plannedHomePosition` 来自 home 或占位；`firmwareType / vehicleType` 写 GENERIC(0)、`cruiseSpeed=15`、`hoverSpeed=5`，由 QGC 打开后按载具适配。
* **QGC .plan 导入**：只接受 `fileType=Plan`、`version=1`、`mission.version=2` 的任务文件；`params` 必须 7 项，null 对 p1..p4 按 0；带坐标/高度的命令 16/17/18/19/22/82/201 若 p5..p7 为 null 直接拒绝（不生成 (0,0) 航点）；survey 和 CorridorScan 展开 TransectStyleComplexItem.Items 中已保存的 SimpleItem，保留动作与顺序，提示不保留原测绘对象；缺少已生成指令、嵌套复杂项、StructureScan 等明确报错；帧 0/3/10 换算成 RGCS 内部 INT 组 5/6/11；`doJumpId` 映射到本地草稿 seq，DO_JUMP 的 param1 随之改写并校验目标存在；Altitude / AltitudeMode 等 UI 元数据忽略，`params[6]` 为准；围栏、集结点、planned home 不进入草稿，note 说明忽略数量。
* **Mission Planner .waypoints 导出**：QGC WPL 110；第 0 行固定为 home：index=0、current=1、frame=0、command=16、p1..p4=0、lat/lon/alt 来自 home 或占位、autocontinue=1；任务项 index=1..N、current=0，12 列依次是 index / current / frame / command / p1..p4 / lat / lon / alt / autocontinue，帧同样换算为 0/3/10。
* **Mission Planner .waypoints 导入**：只接受 QGC WPL 110；每行 12 个空白分隔列，index 必须从 0 连续；第一行必须是 home（index=0、current=1、command=16）并跳过，不进入草稿；任务项重编为 0..N-1；param / lat / lon / alt 必须有限、lat∈[-90,90]、lon∈[-180,180]；DO_JUMP 目标必须在 1..N（不能指向 home 0）；只有 home 行、坏列数、断号等一律 bad_request。
* 导入只改本地草稿，**不碰飞控**；要生效仍需 `mission.upload`。QGC/MP 格式保存任务命令与参数，不保存 RGCS 的 home 占位、围栏 / 集结点和界面机型筛选。

`items[]` 的元素（与 `proto/frames.md` 的字段命名一致，单位见 §1）：
```jsonc
{ "seq": 0, "command": 16, "frame": 6,
  "lat": 47.3977419, "lon": 8.5455939, "alt": 50.0,
  "param1": 0, "param2": 0, "param3": 0, "param4": 0,
  "current": false, "autocontinue": true }
```
**lat/lon 是浮点度**（不是 int32）。转换在服务端做（`deg_to_int32`，向零截断），
前端不需要关心 —— 但也**不要**在前端自己做 ×1e7，两处换算必然会有一处错。

### 服务端 → 客户端

### `mission.progress`
```json
{ "type": "mission.progress", "dir": "download|upload",
  "received": 3, "total": 12, "stage": "idle|running|done|failed", "error": "可选" }
```

### `mission.items`（下载完成或 `mission.current` 的答复）
```json
{ "type": "mission.items", "items": [ /* 同 upload 的元素 */ ] }
```

> **没有 `home` 字段**（2026-12-06 修正）。契约原来写了 `home`，但实现只发 `items`，
> 前端也从 `items[0]` 里取 home。多写一个字段的坏处是：照着契约写探针的人会一直等它。
>
> `items[0]`（seq=0）就是 home —— 见 PITFALLS A7：飞控会静默丢弃对它的写入但仍回 ACCEPTED，
> 所以上传时由后端在 seq=0 插占位，UI 上要画成 home 并从 1 开始编号。

### `mission.error`
```json
{ "type": "mission.error", "code": "not_supported|busy|timeout|rejected|bad_request", "message": "..." }
```

## 7. 规则

1. **同一时刻只允许一个任务传输**（下载/上传互斥）：`busy` 是正常返回，不是异常。
2. **上传前必须先下载比对**：前端要先把飞控现有任务拉下来 diff，避免覆盖别人的编辑。
   服务端不强制，但 UI 必须提示。
3. **写入是危险操作**：上传会在飞控端**整体替换**任务，不是增量。UI 必须二次确认。
4. 回放模式下 `mission.*` 一律回 `not_supported`（没有飞控可写）。

## 多边形测绘预览

`POST /mission/survey` 仅做几何计算，不发送飞控命令。请求为 JSON，polygon 为按边界顺序排列的 WGS84 [纬度, 经度] 数组，不重复首点。高度相对 Home，角度由正北顺时针计。尺寸为毫米，重叠率为百分数。

```json
{"polygon":[[47,8],[47,8.001],[47.001,8.001],[47.001,8]],"altitude":50,"angle":0,"focal_mm":8.8,"sensor_width_mm":13.2,"sensor_height_mm":8.8,"front_overlap":75,"side_overlap":70,"trigger":false}
```

返回 items（序号从 0 开始）、area（平方米）、distance（米，不含起降、进场或返航）、passes（扫描段数）、spacing（行距米）、interval（拍照间隔米）、photos（估算照片数）。按平地垂直摄影估算，边界转折不考虑机体转弯半径。设置 trigger 后每段首尾各附加一条 MAV_CMD 206。边界自交、参数超限或超过 500 条时返回 400。
