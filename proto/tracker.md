# 天线跟踪器（指向解算）

> 实现：`crates/server/src/tracker.rs`（纯测地数学 + 后台任务 + 状态）、
> `crates/server/src/lib.rs`（`tracker.configure` / `tracker.get` 控制帧）、
> `web/src/studio/trackerFeed.ts`、`web/src/studio/trackerView.ts`、
> `web/src/studio/panels/TrackerPanel.svelte`。
> 对标 Mission Planner Antenna Tracker。**标准版 / 拓展版**可用（core 不含）。

## 1. 职责边界

本模块只做**指向解算**：给定天线安装点（地面站固定坐标）与飞行器实时位置，算出
「天线应该指向哪里」——方位角、俯仰角、地面距离、斜距，经 `tracker.state` 广播给 UI。
**不驱动任何舵机/硬件**：真正的天线转动由外部跟踪器固件/硬件执行；要把飞行器位置
发给外部跟踪器，请配合「NMEA 输出」面板（`proto/nmea.md`）经 UDP 转发。

## 2. 数据来源与口径

| 输入 | 来源 | 说明 |
|---|---|---|
| 天线安装点 | 用户在面板配置（lat/lon/alt） | WGS84 经纬度（度）+ 海拔 MSL（米）；`(0,0)` 视为未配置 |
| 飞行器位置 | `telemetry::Aggregator` | 优先 GPS_RAW_INT 的 `gps_lat/gps_lon/gps_alt`（字段 31/32/33），回落 GLOBAL_POSITION_INT 的 `lat/lon/alt_msl`（7/8/9） |

坐标无效（非定位、`(0,0)`、超出 ±90/±180、NaN）时不产出指向，宁可不发也不发假数据。

## 3. 解算方法

* **地面距离**：Haversine 大圆距离，地球半径 `R = 6_371_008.8 m`（WGS84 平均值）。
* **方位角**：球面初始方位角 `atan2(sin Δλ·cos φ₂, cos φ₁·sin φ₂ − sin φ₁·cos φ₂·cos Δλ)`，
  真北 0..360°（0=北，90=东）。
* **俯仰角**：`atan2(Δh − d²/(2R), d)`，其中 `Δh = 飞行器海拔 − 天线海拔`，
  `d²/(2R)` 为地球曲率下坠修正——使「同高度的水平目标」读数为 ~0° 而非随距离虚高。
* **斜距**：`hypot(d, Δh − d²/(2R))`。

以上均为纯函数，单测覆盖正北/东/南/西、1° 纬度 ≈ 111.2 km、高低仰角、无效坐标拒绝。

## 4. 控制面（复用主 `/ws` JSON 帧）

| 方向 | 帧 | 说明 |
|---|---|---|
| 客户端 → 服务端 | `{"type":"tracker.configure","enabled":true,"lat":30.0,"lon":110.0,"alt":50}` | 字段可只给部分；`enabled/lat/lon/alt` 至少一个，否则 `tracker.error`。经纬度非法时保留配置但标 `lastError`、不清空已有解算。 |
| 客户端 → 服务端 | `{"type":"tracker.get"}` | 请求当前状态（回一条 `tracker.state`）。 |
| 服务端 → 客户端 | `tracker.state` | 配置应答、`tracker.get` 应答，以及后台任务每 200 ms 广播一次（启用 + 配置有效 + 有飞行器定位时）。 |
| 服务端 → 客户端 | `tracker.error` | 配置请求字段不足等错误。 |

两条指令都需已鉴权（与其它控制帧相同：未鉴权时走统一 `auth_failed` 前置检查）。
状态只改内存、不落盘（与 NMEA 一致）：重启后默认关闭。

### 4.1 `tracker.state` 形状

```json
{
  "type": "tracker.state",
  "data": {
    "enabled": true,
    "configured": true,
    "lat": 30.0, "lon": 110.0, "alt": 50.0,
    "available": true,
    "azimuthDeg": 92.5, "elevationDeg": 12.3,
    "groundM": 1500.0, "slantM": 1534.0,
    "solvedAt": 1700000000,
    "lastError": null
  }
}
```

| 字段 | 含义 |
|---|---|
| `enabled` | 是否启用解算/广播。 |
| `configured` | 天线坐标是否有效（经纬度非 0、在范围内）。 |
| `available` | 是否有可用指向（需要飞行器有效定位）。 |
| `azimuthDeg` / `elevationDeg` | 方位角（真北 0..360）/ 俯仰角（-90..90）；无解算时为 `null`。 |
| `groundM` / `slantM` | 地面距离 / 斜距（米）；无解算时为 `null`。 |
| `solvedAt` | 最近一次解算的 Unix 秒；从未解算为 `null`。 |
| `lastError` | 配置阶段错误说明（如坐标非法）；正常为 `null`。 |

## 5. 降级与纪律

* 默认关闭：不配置坐标、不点启用就不广播指向、不占 CPU。
* 无飞行器定位（fix < 2 或字段未收到）时 `available=false`，前端显示「等待 GPS 定位」。
* 数据过期：前端按 `solvedAt` 超过 3 秒显示「数据过期」提示。
* 只展示目标角度，不输出任何控制飞控/舵机的命令，不构成避让或跟踪安全结论。
* 未接真实天线跟踪器硬件验证：物理安装点坐标精度、云台/舵机响应需在真机确认。
