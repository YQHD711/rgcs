# NMEA 0183 输出协议

> GAP 5.7（对标 Mission Planner Ctrl-G）。把本机 GPS 位置编成标准 NMEA 0183 句子，
> 经 UDP 发给外部设备（天线跟踪器 / 图传 / 第二地面站）。
> 实现：`crates/server/src/nmea.rs`（纯生成 + 后台任务）、`crates/server/src/lib.rs`（WS 命令）、
> `web/src/studio/nmeaFeed.ts`、`web/src/lib/decode.ts`、`web/src/studio/panels/NmeaPanel.svelte`。

## 1. 数据来源与口径

| NMEA 内容 | 遥测字段（优先 → 回落） | 来源消息 | 单位 |
|---|---|---|---|
| 纬度 / 经度 | `gps_lat/gps_lon`(31/32) → `lat/lon`(7/8) | GPS_RAW_INT → GLOBAL_POSITION_INT | 度 |
| 海拔 MSL | `gps_alt`(33) → `alt_msl`(9) | GPS_RAW_INT → GLOBAL_POSITION_INT | m |
| fix 质量 / 星数 | `gps_fix`(27) / `gps_sats`(28) | GPS_RAW_INT | 枚举 / 个 |
| 地速 / 航向 | `gps_vel`(34) / `gps_cog`(35) | GPS_RAW_INT | m/s / 度 |

- 优先 GPS 接收机原值（GPS_RAW_INT），GLOBAL_POSITION_INT 的 EKF 融合值只在前者缺席时回落。
- **时间用本机 UTC 墙上时钟**：遥测快照没有 UTC 日历时间，`time_boot_ms` 也不是日历时间。
  MP 的 Ctrl-G 同样用地面站本机时钟打 NMEA 时间。
- **无有效定位时不发包**：`fix_type < 2`、经纬度为 0、超范围或非有限值时，`nmea::frame()`
  返回空串，后台任务跳过本次发送（宁可不发，也不向外部设备发一个假的几内亚湾坐标）。

## 2. 生成的句子

每个输出时刻生成两行（GGA + RMC），每行以 `$` 开头、`*HH` 校验和结尾、`\r\n` 结束。
校验和是 `$` 之后到 `*` 之前所有字节的 XOR，大写两位十六进制。

### 2.1 GGA（Global Positioning System Fix Data）

```
$GPGGA,073302.00,3707.4074,N,11405.9259,W,1,12,,531.5,M,,M,,*CS
```

| 段 | 示例 | 说明 |
|---|---|---|
| time | `073302.00` | UTC 时分秒（本机时钟） |
| lat / NS | `3707.4074,N` | 度分格式 `ddmm.mmmm` + 半球 |
| lon / EW | `11405.9259,W` | 度分格式 `dddmm.mmmm` + 半球 |
| quality | `1` | 1=2D/3D、2=DGPS、4=RTK 固定、5=RTK 浮点（由 fix_type 映射） |
| sats | `12` | 可见卫星数 |
| HDOP | 空 | 不臆造：遥测的 `gps_eph` 是米不是 HDOP，NMEA 允许留空 |
| alt / M | `531.5,M` | MSL 海拔 |
| geoid / M | 空 | 无大地水准面模型数据 |
| age / station | 空 | 非差分场景 |

fix_type → quality 映射：`6`(RTK fixed)→`4`、`5`(RTK float)→`5`、`4`(DGPS)→`2`、`2/3`(2D/3D)→`1`。

### 2.2 RMC（Recommended Minimum Navigation Information）

```
$GPRMC,073302.00,A,3707.4074,N,11405.9259,W,29.2,271.5,211226,,,A*CS
```

| 段 | 示例 | 说明 |
|---|---|---|
| time | `073302.00` | UTC 时分秒 |
| status | `A` | `A`=有效定位（fix_type≥2）、`V`=导航接收机告警 |
| lat / lon | 同 GGA | 度分格式 + 半球 |
| speed | `29.2` | 地速（节，m/s × 1.9438445） |
| cog | `271.5` | 地面航向（度，0..360） |
| date | `211226` | UTC 日月年 `ddmmyy` |
| mode | `A` | 自主模式（不臆造 DGPS/RTK 指示） |

不生成 GSA/GSV：遥测没有卫星星空（各卫星 PRN / 信噪比）数据，不臆造。

## 3. 控制帧契约

### 3.1 客户端 → 服务端：`nmea.configure`

需要已鉴权。三个字段都是可选，但至少要给一个：

```json
{"type":"nmea.configure","enabled":true,"target":"127.0.0.1:14560","rateHz":2}
```

| 字段 | 类型 | 约束 | 说明 |
|---|---|---|---|
| `enabled` | bool | — | 开/关输出；不给则保持原值 |
| `target` | string | `host:port`，单播，端口 1..65535 | UDP 目标；不给则保持原值 |
| `rateHz` | u8 | 1..10 | 输出频率，默认 2 Hz |

- 只给 `target` 而未给 `enabled` 时，若已有目标则**自动开启**（"填完就能用"的直觉）。
- 若最终 `enabled=true` 但没有目标，回 `nmea.error`（拒绝启用，不发包）。
- 目标必须是单播地址：拒绝组播、未指定地址（`0.0.0.0`）与端口 0。

### 3.2 客户端 → 服务端：`nmea.get`

```json
{"type":"nmea.get"}
```

需要已鉴权。只回给请求者，不广播。前端在 WS 连接后调用一次，用于刷新页面/重连后恢复状态。

### 3.3 服务端 → 客户端：`nmea.state`（应答）

`nmea.configure` 成功与 `nmea.get` 都回同一形状：

```json
{
  "type": "nmea.state",
  "enabled": true,
  "target": "127.0.0.1:14560",
  "rateHz": 2,
  "sentFrames": 42,
  "lastSentAgeMs": 180,
  "lastError": null
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `enabled` | bool | 输出是否开启 |
| `target` | string \| null | 当前 UDP 目标；未配置为 null |
| `rateHz` | u8 | 当前频率 |
| `sentFrames` | u64 | 进程启动以来累计发送帧数（一次 GGA+RMC 算一帧） |
| `lastSentAgeMs` | u64 \| null | 最近一次成功发送的距今毫秒；从未发送为 null |
| `lastError` | string \| null | 最近一次 UDP 绑定/发送错误；正常为 null |

### 3.4 服务端 → 客户端：`nmea.error`（配置失败）

```json
{"type":"nmea.error","code":"bad_request","message":"启用 NMEA 前必须先配置 target"}
```

## 4. 安全与边界

- **默认关闭**：`NmeaState::default()` 为 `enabled=false`、`target=None`；后台任务空转，
  不创建任何出站 UDP 包。用户显式配置目标并启用后才开始发。
- **不读飞控链路**：NMEA 输出只依赖页面↔gcsd 的 WS，回放模式同样可配置（只是无遥测源不发）。
- **目标校验**：拒绝组播/未指定地址与端口 0，避免误向网络广播位置。地址字符串按 `host:port`
  解析（IP 字面量），不做 DNS 解析（避免阻塞与不可控的外部域名）。
- **无定位不发**：见 §1。`(0,0)` 视为未定位（真实飞机在几内亚湾的概率远低于 GPS 默认值）。
- **发送失败不致命**：socket 绑定/发送失败只记入 `lastError` 并广播状态，不影响地面站其它功能。
- **未做**：串口（COM/tty）直出（浏览器无直接串口权限，走 UDP 由外部串口服务器转接）、
  音频、NMEA 输入解析、GSA/GSV 星空、多目标同时输出。

## 5. 验证

- Rust 单测（`cargo test -p server --lib nmea`）：校验和、度分转换与半球、UTC 日历拆分
  （含闰日）、GGA/RMC 字段、fix 质量映射、无定位/零坐标拒绝、目标地址校验。
- 前端单测（`web/scripts/test-nmea.mjs`）：状态帧摄入与防御式降级、错误帧、配置/查询
  经 transport 转发与断连拒绝。
- 契约脚本：`check-proto-types.mjs` 校验 `nmea.state` / `nmea.error` 帧在代码中存在。
- **未真机验证**：本机无天线跟踪器/串口服务器实物；未在实际 UDP 链路上验证外部设备解析。
