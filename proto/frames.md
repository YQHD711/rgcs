# 帧协议 v1（前后端唯一契约）

> **只有 Lead 能改这个文件。** 任何改动必须升版本号并同步 `crates/server/src/protocol.rs` 与 `web/src/lib/decode.ts`。
> 决策依据见 `docs/DECISIONS.md` D-002。

WebSocket 上跑**两类帧**，用途完全分开：

| 类型 | WebSocket 帧类型 | 方向 | 频率 |
|---|---|---|---|
| **数据帧** | Binary | server → client | 20–50 Hz |
| **控制帧** | Text (JSON) | 双向 | < 1 Hz |

---

## 1. 数据帧（二进制，定长布局，零分配）

```
偏移  类型   字段          说明
 0    u8    MAGIC  = 0x4E  'N'
 1    u8    KIND   = 0x01  1 = TELEMETRY
 2    u16   count          entry 个数（小端）
 4    u32   seq            服务器递增帧序号（小端）
 8    f32   t              服务器单调时钟秒（小端，f32 精度足够 20Hz 用 1 小时）
12    ...   entries
```

每个 entry 6 字节：

```
 0    u16   field_id      见 §3
 2    f32   value         已按 §3 的单位归一
```

帧总长 = `12 + 6 * count`。

**规则**

1. 只推**自上次推送以来发生变化**的字段（脏字段）。首帧推全部已知字段（count = N）作为快照。
2. 不做字段压缩、不做差分编码——定长读入 `Float32Array[field_id]` 即完成。
3. 客户端必须能处理 count 变小的帧（早期字段少，后期补齐）。
4. 未知 field_id 直接忽略（向前兼容）。

前端解码（`web/src/lib/decode.ts`）：

```ts
const MAGIC = 0x4e, KIND_TELEMETRY = 0x01;
export function decodeTelemetry(buf: ArrayBuffer, out: Float32Array, dirty: Uint8Array) {
  const v = new DataView(buf);
  if (v.getUint8(0) !== MAGIC || v.getUint8(1) !== KIND_TELEMETRY) return null;
  const count = v.getUint16(2, true);
  const seq   = v.getUint32(4, true);
  const t     = v.getFloat32(8, true);
  let o = 12;
  for (let i = 0; i < count; i++, o += 6) {
    const id = v.getUint16(o, true);
    const val = v.getFloat32(o + 2, true);
    if (id < out.length) { out[id] = val; }
  }
  return { seq, t, count };
}
```

---

## 2. 控制帧（JSON 文本）

所有控制帧都是 JSON 对象，带 `"type"` 字段。

### 2.1 server → client

#### `hello`（连接后立即发一次）
```json
{ "type": "hello", "proto": 1, "server": "gcsd/0.1.0", "fields": [ {"id":1,"name":"roll","unit":"rad"}, ... ] }
```
`fields` 是**字段字典**，客户端用它把 id 映射成名字与单位。不在字典里的 id 客户端忽略。

#### `status`（链路状态变化时）
```json
{ "type": "status", "link": "connected" | "disconnected" | "reconnecting",
  "endpoint": "tcp:127.0.0.1:5760", "mavlink_version": 2, "sysid": 1, "compid": 1 }
```

#### `link.status`（1 Hz 常推 + 阶段变化时立即发）
```json
{ "type": "link.status", "phase": "connected", "endpoint": "serial:COM14:115200",
  "since_s": 12.3, "hb_age_s": 0.4, "vehicle": true, "error": "", "error_code": "", "error_params": {},
  "source": "auto", "retry_attempt": 0, "retry_in_s": null, "retry_interval_s": 3,
  "probe_done": null, "probe_total": null,
  "last_ok": "serial:COM14:115200", "recent": ["serial:COM14:115200", "tcp:127.0.0.1:5760"],
  "candidates": ["serial:COM14:115200", "udpin:0.0.0.0:14550"] }
```

这是**界面「连接状态」的唯一真值**，与上面的 `status` 并存；统一连接管理器（D-026）是唯一写入者。

| 字段 | 含义 |
|---|---|
| `phase` | `idle`（未连接 / 用户停止 / 连接失败后停在 idle，见 `error`）/ `connecting`（正在建链或 auto 探测）/ `connected`（字节流通了）/ `disconnected`（掉线或失败后等待下一次重试，`retry_in_s` 倒计时） |
| `endpoint` | 当前目标端点；`auto` 命中后展开成真正连上的那个。用户断开时为空串；失败后停在 idle 时保留当时尝试的目标（`auto` 或具体端点） |
| `since_s` | 进入当前阶段多久 |
| `hb_age_s` | 距上一条 HEARTBEAT 的秒数；`null` = 这条链路一条心跳都没收到 |
| `vehicle` | `hb_age_s < 3` 的派生量（后端算，前端不重复算） |
| `error` | 最近一次失败原因的**英文回退文案**（兼容旧前端 / 日志）；建链成功后清空；放进状态而不是只发一次，刷新页面也能看到。新前端优先用 `error_code` + `error_params` 查词典，见下 |
| `error_code` | 稳定错误码（`link.*`；空串 = 无错误）。新增字段（D-029），旧后端缺省 `""` |
| `error_params` | 错误码参数（JSON 对象；无参数时 `{}`）。新增字段（D-029），旧后端缺省 `{}` |
| `source` | 当前目标的来源：`auto`（自动探测命中）/ `manual`（手动指定或启动参数）/ `""`（无，如用户断开后） |
| `retry_attempt` | 掉线/失败后的重连序列计数：`0` = 不在重连；`1` = 第 1 次重试（等待中或进行中），再失败递增。成功建链或任何新的 `link.connect` / `link.disconnect` 都复位为 0 |
| `retry_in_s` | 距下一次重试的秒数；仅 `phase=disconnected` 且正在等待时非 null；1 Hz 刷新（`ceil` 前是浮点） |
| `retry_interval_s` | 当前生效的失败重试间隔（秒）。来源 `settings.link_retry_s`，未设（null）时跟启动参数 `--reconnect-delay`（默认 3）；`0` = 只试一轮、不自动重试 |
| `probe_done` / `probe_total` | auto 探测进度：已完成的候选组数 / 本轮候选组总数；非 auto 探测阶段均为 `null`（`candidates.len() == probe_total`） |
| `last_ok` | 上次成功建链的端点（持久化到 `data/link-state.json`；空串 = 无） |
| `recent` | 最近使用过的端点（最多 20 条，最近在前；用户显式 `link.connect` 指定端点时记入，成功建链也置顶；持久化） |
| `candidates` | 本轮 auto 目标的实际候选端点（去重后按优先级扁平，每项一个候选组；多波特率组用 `→` 连接）；非 auto 为空数组。已连接时保留最近一轮 auto 候选供界面展示 |

**自动探测 / 重试 / 停止的语义**见 `link.connect` 的 `auto` 说明与 `link.disconnect`。

**连接错误码（D-029）**：前端用 `errors.<error_code>` 查 `web/src/locales/{en,zh-CN}.json`，`{name}` 由 `error_params` 填。`error` 只作英文回退（旧后端 / 词典未收录的新码），前端不会把裸 key 显示出来。成功建链、收到 `phase=connected` 时 `error` / `error_code` / `error_params` 一起清空。

| `error_code` | `error_params` | 何时 |
|---|---|---|
| `link.autoprobe_failed` | `{ groups }` | auto 一轮全候选探测后没找到飞控 |
| `link.serial_access_denied` | `{ endpoint }` | 串口拒绝访问 / 被占用 |
| `link.serial_not_found` | `{ endpoint }` | 串口不存在（设备掉线 / 口名变了） |
| `link.serial_open_failed` | `{ endpoint, detail }` | 其它串口打开错误（`detail` 为底层原文） |
| `link.tcp_refused` | `{ endpoint }` | TCP 连接被拒绝（无服务监听 / SITL 5760 被占） |
| `link.tcp_timeout` | `{ endpoint }` | TCP 超时（地址不可达） |
| `link.port_busy` | `{ endpoint }` | 端口被其它程序占用 |
| `link.open_failed` | `{ endpoint, detail }` | 其它打开错误（`detail` 为底层原文） |
| `link.interrupted` | `{}` | 已建链后心跳超时或对端关闭 |
| `link.interrupted_detail` | `{ detail }` | 已建链后消息泵返回错误 |
| `link.bad_endpoint` | `{ detail }` | `link.connect` 端点无法解析（同时发 `link.error` code=`bad_endpoint`） |

#### `signing.status`（MAVLink v2 消息签名状态，变化时广播；详见 [signing.md](signing.md)）
```json
{ "type": "signing.status", "enabled": true, "link_id": 0, "allow_unsigned": false, "key_set": true,
  "rx_signed": 120, "rx_unsigned": 0, "rx_bad": 0, "rx_rejected": 0, "tx_signed": 35, "state": "signed" }
```
`hello` 也额外携带同名快照字段 `signing`（永不含密钥）。`state` 取值：`disabled` / `signed` / `unsigned` / `rejected` / `waiting`。

#### `signing.verify.result` / `signing.error`（离线帧验签答复，详见 [signing.md](signing.md)）
`signing.verify.result` 回给请求者单条原始 MAVLink v2 帧的验签结果（`signed`/`valid`/sysid/compid/msgid/sequence/payload_len/flags/link_id/timestamp/signature/computed_signature），无 session 状态变更；`signing.error`（`code: bad_request`）用于坏输入/坏帧。两者都原样回显可选 `req_id`，永不含密钥。

#### `stats`（1 Hz）
```json
{ "type": "stats", "rx_msgs": 1234, "rx_bytes": 45678, "drop_frames": 0,
  "clients": 2, "uptime_s": 42.5,
  "rx_bytes_per_s": 9864, "rx_frames_per_s": 246,
  "tx_bytes_per_s": 17, "tx_frames_per_s": 1 }
```

`rx_*_per_s` / `tx_*_per_s`（可选，旧 gcsd 可缺）是**最近 1 秒**的 MAVLink 流量与发帧频率：
`rx` = 飞控→地面（下行），`tx` = 地面→飞控（上行）。统计**全部 MAVLink 帧**（心跳、参数、命令、遥测），
只算成功读/写出的帧；`bytes` 是线缆字节（v1/v2 真实帧长，含 header/CRC/签名），不是 payload，
也不含 BLE/串口底层开销。gcsd 每 1 秒从 `Counters` 冻结同一窗口；断链时清零。

#### `error` —— 连接级错误
```json
{ "type": "error", "code": "auth_failed", "message": "需要先发送 auth 帧" }
```

目前只会因为**未鉴权就先发别的帧**而出现（`crates/server/src/lib.rs` 里几处前置检查都回这个）。

| `code` | 何时 |
|---|---|
| `auth_failed` | 服务端要求 token，而客户端在 `auth` 之前发了业务帧 |

> 这份文档之前写的是 `code: "bad_frame"`，但代码里 grep 不到这个字符串——
> 那是早期设计稿里的名字，实现时改成了 `auth_failed` 没同步过来。已改。
> 帧级的解析失败走的是各业务自己的 `xxx.error`（如 `params.error`），不是这个。

### 2.2 client → server

#### `auth`（仅在 server 启用了 token 时，必须作为第一条消息）
```json
{ "type": "auth", "token": "xxxx" }
```

#### `ping` / server 回 `pong`
```json
{ "type": "ping", "t": 12345.6 }
{ "type": "pong", "t": 12345.6, "server_t": 12345.7 }
```

#### `snapshot`（请求完整快照，server 回一帧 count=N 的数据帧）
```json
{ "type": "snapshot" }
```

#### `signing.get`（查询当前 MAVLink 签名状态；详见 [signing.md](signing.md)）
```json
{ "type": "signing.get" }
```
只回给请求者一条当前 `signing.status` 快照（不广播、不触发链路动作）。前端收到 `hello` 后请求一次。

#### `signing.verify`（离线验证一条 MAVLink v2 原始帧的签名；详见 [signing.md](signing.md)）
```json
{ "type": "signing.verify", "frame_hex": "fd1c...", "key_hex": "<64 位十六进制>", "req_id": 17 }
```
纯计算，不改会话、不写飞控；仅验证 SHA-256/48 是否匹配，不检查 CRC-16/重放。密钥只用于本次计算，不回显。

#### `link.connect` —— 运行期切换数据源
```json
{ "type": "link.connect", "source": "tcp:192.168.1.10:5760" }
```
客户端请求把后端接到另一个数据源。服务端**先回一帧 `link.switching`**（表示已接受、正在切），
成功与否随后体现在 `link.status` 帧上（见 §2.3）。

`source` 支持的写法：

| 写法 | 含义 |
|---|---|
| `tcp:HOST:PORT` | 主动连（SITL 5760 / MAVProxy 5763 / 本机转发） |
| `udpin:HOST:PORT` | 监听，等飞控先发包（QGC 约定 14550） |
| `udpout:HOST:PORT` | 主动发 |
| `serial:PORT:BAUD` | 串口；Windows 蓝牙 SPP 配对后也是一个 COM 口 |
| `btle:NAME` | 低功耗蓝牙透传（Nordic NUS / HM-10），NAME 是广播名或 BD 地址 |
| `auto` | 自动连接：见下方说明 |

`auto` 是**一条命令而不是一种端点**：后端探测到具体端点后会写回状态，
`link.status.endpoint` 显示的就是真正连上的那个（例如 `serial:COM14:115200`）。

自动连接的探测规则（统一连接管理 D-026 / D-027，对齐 Mission Planner 的 AutoConnect 但全候选并发执行）：

1. **候选计划**：用户候选 `settings.auto_connect`（按填写顺序）→ 上次成功端点 `last_ok` → 内置默认枚举
   （`transport::auto_groups`：TCP 5760/5763/5762、本机串口 115200/57600、UDP 14550）。同一物理端点
   （串口按端口名不看波特率、网络按地址）整份计划只试一次；同一串口的多个波特率合进同一组**串行**尝试
   （Windows 串口独占，不能并发打开同一个口）。解析不了或写成 `auto` 的用户候选被忽略并记日志。
2. **全候选同时并发**：`preferred`（用户候选 + `last_ok`）与 `fallback`（默认枚举）合并后一次交给
   `transport::autoconnect_tracked`，`buffer_unordered` 上限 32 组同时开跑；**首个收到完整有效 MAVLink 帧的候选胜出**，
   其余 future 立即被 drop（串口句柄 / UDP 端口当场释放）。preferred 只决定 `link.status.candidates` 的展示顺序
   （排前先入队），不再单独等一轮——过期的 `last_ok` 不会阻塞真机命中。`probe_done/probe_total` 按候选组计数。
   全并发下「用户候选优先」不是硬保证：谁先给出有效帧谁赢（真机串口约 20 ms，冷启动 SITL 约 1 s）。
   开发机插着真飞控又想让 gcsd 只探 SITL 时用 `--no-serial`（auto 默认枚举跳过本机串口，只保留下方 TCP + UDP；
   显式 `settings.auto_connect` 里的串口不受影响）。
3. **命中判据**：窗口内收到**至少一帧结构完整且 CRC 正确（含 CRC_EXTRA）的 MAVLink 帧**（v1 或 v2；v2 签名帧
   要求 13 字节签名也到齐，只校验结构与 CRC，探测阶段不验签）；任意 `0xFD`/`0xFE` 字节不再算命中（噪声、
   GPS NMEA、其它串口设备会被排除）。前导噪声会被跳过；已从流里读走的字节（含噪声/命中帧/同批后续字节）
   通过 `Prefixed` 原样还给上层，不丢字节。未知 msgid / 取不到 CRC_EXTRA 视为无效。
4. **窗口与取消**：TCP 整窗 1.2 s（SITL 冷启动首帧实测约 1.0 s，800 ms 会漏并让 SITL 退出）、UDP 监听 3 s、
   其它端点 1.2 s；**串口组 3 s 总窗口内循环重试**：每轮 open → `probe_mavlink(min(1.2 s, remaining))`，
   打不开/失败则换同组下一个波特率或下一轮重开，轮间 120 ms 可取消间隔；到 deadline 仍未命中才失败。
   并发上限 32 组（必须 ≥ 候选组数）。命中后其余探测立刻取消（future 被 drop，串口句柄与 UDP 端口当场释放）。
   探测期间收到任何 `link.connect` / `link.disconnect` 都立刻打断当前探测；被新命令打断时不报错、不重试，
   直接处理新命令。
5. **失败与重试**：由 `settings.link_retry_s` 控制（`null` = 跟启动参数 `--reconnect-delay`，默认 3 秒；
   `0` = 只试一轮，失败即停在 `idle` 并保留 `error`；`0.5–120` = 固定间隔重试，直到成功或用户停止）。每轮
   重新读设置，改完下一轮生效。手动指定端点失败也遵循同一规则；**已连接过的链路掉线**同样按该间隔重连，
   重试期间 `retry_attempt` 递增、`retry_in_s` 倒计时。成功建链或任何新命令都会复位 `retry_attempt`。
6. **停止**：`link.disconnect` 在 `connecting`（含 auto 探测）与 `disconnected`（等待重试）阶段同样有效：
   置取消开关、停止重试并立即回到 `idle`；即使对端恢复也不会自动重连，直到下一条 `link.connect`。
7. **持久化**：`last_ok` 与 `recent` 由后端写 `data/link-state.json`（同目录临时文件 + `sync_all` + rename 原子替换）；
   `data/link-state.json` 不存在时兼容读取旧 `data/last-link.txt` 作为 `last_ok`（不再写旧文件）。

失败时回：
```json
{ "type": "link.error", "code": "bad_endpoint", "message": "Cannot parse endpoint: ..." }
```
`code` 有四种：`bad_endpoint`（端点格式不对）、`bad_request`（缺 `source`）、
`busy`（上一条链路命令还没处理完）、`not_switchable`（回放模式）。
`message` 自 D-029 起为**英文回退文案**（不再返回中文整句）；前端用 `errors.link.command_bad_request` / `errors.link.command_busy` / `errors.link.command_not_switchable` 渲染 `bad_request` / `busy` / `not_switchable`，`bad_endpoint` 的详细原因看随后 `link.status.error`（`error_code=link.bad_endpoint`、`error_params={detail}`）。

#### `link.disconnect` —— 主动断开
```json
{ "type": "link.disconnect" }
```
断开当前链路，并且**不再自动重连**，直到下一条 `link.connect`。
这一点与「掉线」不同：掉线后后端仍按 `retry_interval_s` 重连（`link_retry_s: 0` 时除外）。
在 `connecting`（含 auto 探测）/ `disconnected`（等待重试）阶段同样有效：立即取消探测/停止重试并回到 `idle`，
`retry_attempt` 归零、`source` 清空；这是连接面板「停止」按钮发送的同一个命令。服务端回广播帧 `link.disconnected`。

#### `link.status` —— 查询链路状态
```json
{ "type": "link.status" }
```
服务端回一帧 `link.status`（见 §2.3）。页面刚连上时问一次，之后靠推送。

#### `bt.scan` —— 扫 BLE 设备
```json
{ "type": "bt.scan", "secs": 3 }
```
3 秒左右后广播 `bt.devices`：
```json
{ "type": "bt.devices", "devices": [{ "name": "SpeedyBee", "addr": "AA:BB:CC:DD:EE:FF", "rssi": -62 }] }
```
没有蓝牙适配器时回 `{ "type": "bt.error", "code": "ble", "message": "BLE scan failed: ...", "error_code": "bt.scan_failed", "error_params": { "detail": "..." } }`。`message` 为英文回退；`error_code`/`error_params` 同 `link.status` 的约定（D-029，旧后端缺省 `""`/`{}`）。

#### `serial.list` —— 枚举本机串口
```json
{ "type": "serial.list" }
```
回：
```json
{ "type": "serial.ports", "ports": [{ "name": "COM14", "desc": "USB 3185:0038", "kind": "usb" }] }
```
`kind` 取 `usb` / `bluetooth` / `pci` / `unknown`。界面靠它把「蓝牙 SPP 口」单独分组——
现场最常见的卡点就是找不到配对后冒出来的那个 COM 口。

> **这组帧之前完全没有写在这份文档里**（`crates/` 里有，`proto/` 里 grep 不到）。
> 前端做数据源切换时只能去读代码——补上。

---

### 2.5 其他会主动推送的帧（之前漏记的）

| 帧 | 何时发 |
|---|---|
| `link.switching` | 收到 `link.connect` 后立刻发，表示开始切 |
| `link.status` | 1 Hz 常推 + 阶段变化时立即发（见下） |
| `link.disconnected` | 收到 `link.disconnect` 后 |
| `command.queued` | `command.send` 入队成功，带后端分配的 `id` |
| `raw.unsubscribed` | 收到 `raw.unsubscribe` 后的确认 |
| `log.closed` | 日志文件关闭（切换文件或结束时） |

这几个都是**服务端主动发、前端必须能处理**的帧，缺了会让前端在做状态机时卡住。

---

## 3. 字段字典（field_id → 名称 / 单位 / 来源消息）

> **单位铁律**：内部一律 SI。角度 rad、距离 m、速度 m/s、电压 V、电流 A。
> 原始消息单位写在 `source` 列的括号里，转换在 `telemetry` crate 内完成。

| id | name | unit | 来源消息（原始单位） |
|---|---|---|---|
| 1 | roll | rad | ATTITUDE.roll (rad) |
| 2 | pitch | rad | ATTITUDE.pitch (rad) |
| 3 | yaw | rad | ATTITUDE.yaw (rad) |
| 4 | rollspeed | rad/s | ATTITUDE.rollspeed |
| 5 | pitchspeed | rad/s | ATTITUDE.pitchspeed |
| 6 | yawspeed | rad/s | ATTITUDE.yawspeed |
| 7 | lat | deg | GLOBAL_POSITION_INT.lat (deg×1e7) |
| 8 | lon | deg | GLOBAL_POSITION_INT.lon (deg×1e7) |
| 9 | alt_msl | m | GLOBAL_POSITION_INT.alt (**mm**) |
| 10 | alt_rel | m | GLOBAL_POSITION_INT.relative_alt (**mm**) |
| 11 | vx | m/s | GLOBAL_POSITION_INT.vx (**cm/s**) |
| 12 | vy | m/s | GLOBAL_POSITION_INT.vy (**cm/s**) |
| 13 | vz | m/s | GLOBAL_POSITION_INT.vz (**cm/s**) |
| 14 | hdg | deg | GLOBAL_POSITION_INT.hdg (**cdeg**) |
| 15 | groundspeed | m/s | VFR_HUD.groundspeed (m/s) |
| 16 | airspeed | m/s | VFR_HUD.airspeed (m/s) |
| 17 | throttle | % | VFR_HUD.throttle (0-100) |
| 18 | climb | m/s | VFR_HUD.climb (m/s) |
| 19 | heading | deg | VFR_HUD.heading (deg) |
| 20 | alt_vfr | m | VFR_HUD.alt (m) |
| 21 | battery_voltage | V | SYS_STATUS.voltage_battery (**mV**) |
| 22 | battery_current | A | SYS_STATUS.current_battery (**cA**, -1 = 未知) |
| 23 | battery_remaining | % | SYS_STATUS.battery_remaining (-1 = 未知) |
| 24 | load | % | SYS_STATUS.load (d%) |
| 25 | voltage_2 | V | SYS_STATUS.voltage_battery_2 (mV) *(ext)* |
| 26 | current_2 | A | SYS_STATUS.current_battery_2 (cA) *(ext)* |
| 27 | gps_fix | - | GPS_RAW_INT.fix_type (enum) |
| 28 | gps_sats | - | GPS_RAW_INT.satellites_visible |
| 29 | gps_eph | m | GPS_RAW_INT.eph (**cm**) |
| 30 | gps_epv | m | GPS_RAW_INT.epv (**cm**) |
| 31 | gps_lat | deg | GPS_RAW_INT.lat (deg×1e7) |
| 32 | gps_lon | deg | GPS_RAW_INT.lon (deg×1e7) |
| 33 | gps_alt | m | GPS_RAW_INT.alt (**mm**) |
| 34 | gps_vel | m/s | GPS_RAW_INT.vel (**cm/s**) |
| 35 | gps_cog | deg | GPS_RAW_INT.cog (**cdeg**) |
| 36 | armed | 0/1 | HEARTBEAT.base_mode & 0x80 |
| 37 | custom_mode | - | HEARTBEAT.custom_mode（ArduPilot 飞行模式编号） |
| 38 | system_status | - | HEARTBEAT.system_status (enum) |
| 39 | autopilot | - | HEARTBEAT.autopilot (enum) |
| 40 | heartbeat_age | s | 本地计算：距上次 HEARTBEAT 秒数 |
| 41 | link_quality | % | 本地计算：最近 1s 收到帧数 / 期望帧数 |
| 42 | attitude_age | s | 本地计算：距上次 ATTITUDE 秒数 |
| 43 | mode_name | - | 保留：字符串无法进 f32 帧，走控制帧 `status` 的 `mode` 字段 |
| 44 | press_abs | hPa | SCALED_PRESSURE.press_abs |
| 45 | press_alt | m | SCALED_PRESSURE.press_abs 反算（**barometric formula，见 telemetry 注释**） |
| 46 | temp | °C | SCALED_PRESSURE.temperature (**cdegC**) |
| 47 | ekf_vel_ratio | - | EKF_STATUS_REPORT 或 LOCAL_POSITION_NED 派生（**TODO(unknown-spec)**） |
| 48 | ekf_pos_horiz | m | EKF_STATUS_REPORT.pos_horiz_variance 派生（TODO） |
| 49 | vibe_x | m/s² | VIBRATION.vibration_x |
| 50 | vibe_y | m/s² | VIBRATION.vibration_y |
| 51 | vibe_z | m/s² | VIBRATION.vibration_z |
| 52 | rc_rssi | % | RC_CHANNELS.rssi |
| 53 | home_dist | m | HOME_POSITION 与 GLOBAL_POSITION_INT 距离（本地计算） |
| 54 | home_alt | m | HOME_POSITION.altitude (**mm**) |
| 55 | wp_dist | m | NAV_CONTROLLER_OUTPUT.wp_dist |
| 56 | wp_index | - | MISSION_CURRENT.seq |
| 57 | sats_visible | - | 同 28（历史别名，保留占位） |
| 58 | ekf_flags | bitmask | EKF_STATUS_REPORT.flags；PX4 无那条消息时取 ESTIMATOR_STATUS.flags（**位定义逐位相同**） |
| 59 | power_status | bitmask | POWER_STATUS.flags |
| 60 | clocksync_offset | s | TIMESYNC 派生（**TODO(unknown-spec)**） |
| 61 | batt_temp | °C | BATTERY_STATUS.temperature (**cdegC**，-1/INT16_MIN/INT16_MAX = 未知) |
| 62 | batt_cell_max | V | BATTERY_STATUS.voltages 最大值（**mV**，u16::MAX = 空槽） |
| 63 | batt_cell_min | V | 同上，最小值 |
| 64 | batt_mah | mAh | BATTERY_STATUS.current_consumed |
| 65 | sens_health | bitmask | SYS_STATUS.onboard_control_sensors_health |
| 66 | drop_rate | % | SYS_STATUS.drop_rate_comm（**c%**） |
| 67 | err1 | - | SYS_STATUS.errors_count1 |
| 68 | err2 | - | SYS_STATUS.errors_count2 |
| 69 | err3 | - | SYS_STATUS.errors_count3 |
| 70 | err4 | - | SYS_STATUS.errors_count4 |
| 71 | sens_present | bitmask | SYS_STATUS.onboard_control_sensors_present |
| 72 | sens_enabled | bitmask | SYS_STATUS.onboard_control_sensors_enabled |
| 73 | landed_state | - | EXTENDED_SYS_STATE.landed_state（0 未知 / 1 地面 / 2 空中 / 3 起飞中 / 4 降落中） |
| 74 | est_pos_vert_ratio | - | ESTIMATOR_STATUS.pos_vert_ratio |
| 75 | est_pos_horiz_acc | m | ESTIMATOR_STATUS.pos_horiz_accuracy（1σ） |
| 76 | est_pos_vert_acc | m | ESTIMATOR_STATUS.pos_vert_accuracy（1σ） |
| 77 | local_dist | m | LOCAL_POSITION_NED 的 (x,y) → hypot，**相对 EKF 原点** |
| 78 | local_up | m | LOCAL_POSITION_NED.z **取反**（相对 EKF 原点，向上为正） |

**字段 43 / 47 / 48 / 60 是明确的不确定项**，按 PITFALLS「G. 臆造规格」处理：先占位、注释 `TODO(unknown-spec)`、不填臆测值，前端必须能容忍它们恒为 0。

### 3.1 同一物理量的多来源与取舍

高度（9/10）与速度（11–13）在 PX4 上可能同时来自两条消息，**不能都写**：

| 字段 | 主源 | 备用源（仅当主源从未出现） | 为什么不能同时用 |
|---|---|---|---|
| 9 alt_msl / 10 alt_rel | GLOBAL_POSITION_INT | ALTITUDE | `relative_alt` 相对 **home**，`altitude_relative` 相对 **EKF 原点**，混写会来回跳 |
| 11–13 vx/vy/vz | GLOBAL_POSITION_INT | LOCAL_POSITION_NED | 同上（NED 基准不同） |
| 77/78 local_dist/local_up | LOCAL_POSITION_NED | — | 这条消息**独有**「相对起飞点多远」，GLOBAL_POSITION_INT 给不出来 |

### 3.2 非有限值一律丢弃

PX4 用 **NaN** 表示「这个量现在没有」（`VFR_HUD.airspeed`、`ESTIMATOR_STATUS.*_ratio` 实测如此），
不是省略字段。`Aggregator::set` 丢弃非有限值：字段保持「未收到」，前端显示 `—`。
**不允许**把 NaN 写进快照——`NaN != NaN` 会让该字段每帧都标脏、每帧都推。

---

## 4. 连接与重连语义

| 场景 | 约定 |
|---|---|
| 客户端连上 | server 立即发 `hello` 再发一帧完整快照 |
| 客户端断线 | server 释放订阅，不保留状态 |
| 后端到飞控断线 | server 发 `status: disconnected`，数据帧停止；重连成功后先发 `status: connected` 再发快照 |
| iOS 后台唤醒 | 客户端自动重连 + 主动 `snapshot`，不依赖 server 记住它 |
| 慢客户端 | server 每连接独立队列，**满了丢最旧帧**，绝不阻塞广播（PITFALLS F2） |

---

## 5. 版本

`proto: 1`。字段 id 一经分配**永不复用、永不改语义**；废弃字段只能保留占位或停止发送。
