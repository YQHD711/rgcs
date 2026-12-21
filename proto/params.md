# 参数通道协议 v1（控制面）

> 参数**不走**数据面的定长二进制帧（`proto/frames.md` §1）——那是给 20–50 Hz 遥测的。
> 参数是低频、大体积、带元数据，走 JSON 控制帧，复用同一条 WebSocket。
>
> 只有 Lead 能改这个文件；改动必须升版本并同步 `crates/server`、`crates/params`、`web/src/panels/params`。

---

## 1. 客户端 → 服务端

### `params.list` —— 请求全量参数（含元数据与当前值）
```json
{ "type": "params.list" }
```

### `params.search` —— 只请求匹配的元数据（大数据量时用）
```json
{ "type": "params.search", "q": "ATC_RAT_", "limit": 200 }
```

### `params.set` —— 写入
```json
{ "type": "params.set", "name": "ATC_RAT_RLL_P", "value": 0.15 }
```

单参数重读使用 `{"type":"params.read","name":"ATC_RAT_RLL_P"}`，从飞控读取当前值。

服务端立刻回一条 `params.ack`（`status=queued`），之后按进度再推
`pending` 和最终结果。**参数请求是串行的**：上一条没回执时，新的请求会立刻
`failed`（`上一条写入（X）还没回执`），不会排队。

---

## 2. 服务端 → 客户端

### `params.progress` —— 拉取进度（1 Hz 或每 100 条）
```json
{ "type": "params.progress", "received": 1234, "total": 1370, "stage": "fetching" }
```
`stage`: `idle` | `fetching` | `retrying` | `done`

> **`total` 的语义**（实测踩过）：飞控在第一条 `PARAM_VALUE` 里才告诉总数。
> 在未知之前**不要**拿 pdef 的条数（5855）冒充，否则前端会先显示 `0/5855` 再跳成 `0/1370`。
> 未知时用 `total: 0` + `stage: "fetching"`。
> （实现里还加了 `idle`：从未开始拉取时用它，别把 idle 映射成 fetching。）

### `params.meta` —— 元数据分页（每页 ≤ 200 个参数，避免单帧过大）
```json
{ "type": "params.meta", "page": 0, "pages": 30, "items": [
  { "name": "ATC_RAT_RLL_P",
    "vehicle": "ArduCopter",
    "human_name": "Roll axis rate controller P gain",
    "documentation": "...",
    "user": "Standard",
    "units": "",
    "range": [0.0, 0.5],
    "increment": 0.005,
    "bitmask": [ { "bit": 0, "text": "Feedback from mid stick" } ],
    "values":  [ { "value": 1.0, "text": "Shallow (45deg)" } ] } ] }
```

**`bitmask` / `values` 的元素结构是契约的一部分**（原版只写了空形态，实现时定的）：
- `bitmask[]` = `{ bit: u8, text: string }`
- `values[]`  = `{ value: f64, text: string }`

前端按这个解析；要改只能改 `crates/server/src/params_ws.rs` 的 `meta_item_json`，并同步升版本。

> **体积实测（重要）**：5855 条元数据 = **30 页 / 2.42 MB JSON**。
> 比设计时的假设（2800 条 / 1.5 MB）大一倍——因为 `apm.pdef.xml` 含 `<libraries>` 段（5762 条），
> 不只是机型参数（93 条）。局域网 418 ms 收完，但**在 iPad 上解析 2.4 MB JSON 是需要警惕的成本**。
> 阶段 1 前端要么按需加载 `documentation`（最长字段），要么接受这个量级。

### `params.values` —— 当前值（分帧推送）
```json
{ "type": "params.values", "chunk": 0, "chunks": 7, "items": [
  { "name": "ATC_RAT_RLL_P", "value": 0.135, "type": 9, "index": 0, "count": 1370 } ] }
```
`type` 是 `MAV_PARAM_TYPE`（9 = REAL32）。值为 **f32**，展示层按 `increment` 决定小数位。

> `chunk` / `chunks` 是实现时补的（契约原版没有），用于让前端知道分了多少帧、是否收齐。
> **向后兼容**：不认识的客户端忽略这两个字段即可。1370 条实测分 7 帧。

### `params.ack` —— 写入进度（阶段 2）
```json
{ "type": "params.ack", "id": 7, "status": "queued|pending|done|read|mismatch|timeout|failed",
  "name": "ATC_RAT_RLL_P", "value": 0.2, "error": "失败、值不一致或超时的说明" }
```
- `id` 由服务端分配，用于把结果对回发起者（多客户端时必需）
- `done` 表示飞控回读与写入值一致；`read` 表示单参数重读成功。两者的 `value` 均为飞控回读值。
- `mismatch` 带飞控实际回读值，前端应保留待处理草稿。 `timeout` 的 `value` 为 `null`，结果未知，可用 `params.read` 核对。
- PX4 INT32 以精确整数通过 JSON 交换，后端按原始 32 位模式编码和解码 MAVLink 参数值。
- 校验失败（超范围 / 未知参数 / 枚举外）会在 `queued` 后紧跟一条 `failed`，
  `error` 里是具体原因（实测文案：`ATC_RAT_RLL_P=9999 超出范围 [0.01, 0.5]`）

### `params.coverage` —— pdef 与飞控参数的匹配度（1 Hz）

```json
{
  "type": "params.coverage",
  "fw_count": 1351,          // 飞控实际报上来的参数条数
  "matched": 1200,           // 其中有 pdef 元数据的
  "missing_meta": 151,       // 飞控有、pdef 没有（-> 裸名字）
  "pdef_total": 4695,        // pdef 里唯一条数
  "pdef_stale": 3495,        // pdef 有、飞控没有（-> 写不进去）
  "ratio": 0.888,            // matched / fw_count
  "missing_samples": ["EKF3_...", ...],   // 最多 5 个，字典序
  "stale_samples":   ["PSC_POSXY_P", ...]
}
```

**为什么单独一帧而不是塞进 `vehicle.info`**：
`vehicle.info` 是 `AUTOPILOT_VERSION` 的**一次性**解码结果，而覆盖率依赖
**异步分批到达的参数流**，每秒都在变。塞进去就得让"身份帧"变成周期广播，
还要让纯解码模块持有参数通道状态。

`params.progress` 也不行——它的语义是"还要不要继续拉"，前后端都按它做判断。

**`fw_count == 0` 时不该报「覆盖率 0%」**：还没拉到不等于覆盖率为零。
客户端看到 `fw_count == 0` 应视为「未知」。

---

### `params.error`
```json
{ "type": "params.error", "code": "forbidden|timeout|bad_request", "message": "..." }
```

---

## 3. 规则

1. **没有元数据的参数也必须列出**（`meta: null` 或字段全空），用通用渲染，只显示名字和值。
   —— PITFALLS D4：元数据里没有的参数不能套用别的参数的范围校验。
2. **单位与范围来自 pdef.xml，不是猜的**；pdef 里没有就留空。
3. 位掩码（`bitmask` 非空）必须按位编辑，不能当普通整数（PITFALLS D2）。
4. 多实例参数（`BATT2_`、`INS3_`）在 UI 上必须带实例号（PITFALLS D3）。
5. 搜索在**服务端**做（索引已建），客户端不要下载全量再本地过滤 —— 实测 5855 条元数据 **2.42 MB**，
   在 iPad 上是明显负担。
6. 阶段 1 服务端对 `params.set` 一律回 `{"code":"forbidden"}`，直到阶段 2 的写通道就绪。
