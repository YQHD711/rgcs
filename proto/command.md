# 命令通道 v1（控制面）

> 阶段 3 的「控制动作」：把 `COMMAND_LONG` 包成通用能力，而不是给每个动作写一遍。
>
> 只有 Lead 能改这个文件。

---

## 1. 为什么是通用的

ArduPilot 有几百个 `MAV_CMD`，我们只关心其中一小部分（电机测试、校准、起飞/降落、
设置家、模式切换）。但**给每个动作写一条 WS 帧是把 DSL 的错再犯一次**——
所以只做一个 `command.send`，参数由前端填。

代价是：**服务端必须做白名单**。不能让人从浏览器发任意 `MAV_CMD`——
有些命令会立刻让飞机掉下来。

## 2. 客户端 → 服务端

### `command.send`
```jsonc
{ "type": "command.send", "command": 209, "param1": 1, "param2": 0, "param3": 0,
  "param4": 0, "param5": 0, "param6": 0, "param7": 0.05 }
```
- 缺省的 param 一律按 0
- 服务端**必须**在下面的白名单里查到 `command`，否则 `forbidden`

### 允许的命令（白名单）

| MAV_CMD | 名称 | 用途 |
|---|---|---|
| 21 | `NAV_LAND` | 降落 |
| 22 | `NAV_TAKEOFF` | 起飞 |
| 34 | `DO_ORBIT` | 引导动作：围绕圆心盘旋（见 §2.7） |
| 176 | `DO_SET_MODE` | 切模式 |
| 179 | `DO_SET_HOME` | 设置 home（见 §2.5） |
| 193 | `DO_PAUSE_CONTINUE` | 暂停 / 继续任务（见 §2.6） |
| 181 | `DO_SET_RELAY` | 继电器通断（执行器测试） |
| 183 | `DO_SET_SERVO` | 舵机 PWM（执行器测试，800..2200） |
| 195 | `DO_SET_ROI_LOCATION` | 相机/云台指向指定经纬高（见 §2.9） |
| 203 | `DO_DIGICAM_CONTROL` | 相机快门（203，**不是 200**；200 是录像） |
| 205 | `DO_MOUNT_CONTROL` | 云台角度（param7 只允许 2，legacy 云台） |
| 206 | `DO_SET_CAM_TRIGG_DIST` | 按距离自动拍照（见 §2.9） |
| 209 | `DO_MOTOR_TEST` | 电机测试（拆桨后） |
| 1000 | `DO_GIMBAL_MANAGER_PITCHYAW` | 云台 v2 角度（见 §2.9） |
| 241 | `PREFLIGHT_CALIBRATION` | 校准（参数位见 §2.1） |
| 246 | `PREFLIGHT_REBOOT_SHUTDOWN` | **仅允许 param1 = 0/1/3 且 param2..4 = 0**（3 = 重启并停在 bootloader，刷固件用） |
| 300 | `MISSION_START` | 开始任务 |
| 311 | `CONFIGURE_ACTUATOR` | PX4 DShot 电调蜂鸣 / 旋向 / 3D（仅未解锁；见 §2.4） |
| 400 | `COMPONENT_ARM_DISARM` | 解锁/上锁 |
| 511 | `SET_MESSAGE_INTERVAL` | 按条设置消息频率（1..400 Hz，-1 停发，见 §2.8） |
| 512 | `REQUEST_MESSAGE` | 让飞控立刻发一条指定消息 |
| 42424 | `DO_START_MAG_CAL` | 罗盘校准（ArduPilot，见 §2.2） |
| 42426 | `DO_CANCEL_MAG_CAL` | 取消罗盘校准（ArduPilot） |
| 42429 | `ACCELCAL_VEHICLE_POS` | 加速度计逐面确认（见 §2.3） |

**不在表里的一律拒绝**，包括看起来无害的。

### 2.1 `PREFLIGHT_CALIBRATION`(241) 的合法参数位

**参数位就是命令本体**，发错一位是另一件完全不同的事。下表逐行照抄 QGC 的
`Vehicle::startCalibration()`（`src/Vehicle/Vehicle.cc`）：

| 用途 | 参数 | 飞控 |
|---|---|---|
| 陀螺 | `param1=1` | 两边 |
| 罗盘 | `param2=1` | PX4（ArduPilot 用 42424） |
| 气压 / 空速 | `param3=1` | 两边 |
| 遥控 | `param4=1` | 两边 |
| 复制配平 | `param4=2` | 两边 |
| 加速度计六面 | `param5=1` | **两边** |
| 水平（板子偏移） | `param5=2` | 两边 |
| 加速度计（简单） | `param5=4` | ArduPilot |
| 空速 | `param6=2` | PX4 |
| 取消正在进行的校准 | **全 0** | PX4 |

`param6=1`（ArduPilot 的「罗盘电机干扰校准」）**故意不放行**：它要求把油门推到
50~75% 让桨转起来，本地面站不提供这个功能。

**`param7=1` 是 ESC 电调校准**，不在本通道允许的组合里（它会让电机转起来）。
服务端 `command_cmd.rs` 的 `check_extra` 逐位校验，不在上表的组合一律拒绝。

### 2.2 `DO_START_MAG_CAL`(42424) / `DO_CANCEL_MAG_CAL`(42426)

ArduPilot 的罗盘校准（QGC 用的就是这两条）：

```jsonc
{ "type": "command.send", "command": 42424,
  "param1": 1,   // 罗盘位掩码：bit0=罗盘1 … bit2=罗盘3，1..7
  "param2": 0,   // 失败重试次数
  "param3": 1,   // 完成后保存
  "param4": 0,   // 延迟启动
  "param5": 0 }  // 完成后自动重启
```

取消用 42426（无需参数）。

### 2.3 `ACCELCAL_VEHICLE_POS`(42429)

ArduPilot 六面加速度计的**逐面确认**。`param1` 是面编号：

| 1 | 2 | 3 | 4 | 5 | 6 |
|---|---|---|---|---|---|
| LEVEL | LEFT | RIGHT | NOSEDOWN | NOSEUP | BACK |

注意 `5 NOSEUP` 是「机尾朝下」，`6 BACK` 是倒扣。

飞控自己也用这条命令**反向**通知地面站「现在该摆哪一面」，
并用 `param1 = 16777215`（SUCCESS）/ `16777216`（FAILED）收尾（见 §3.1）。

### 2.4 `CONFIGURE_ACTUATOR`(311)（PX4 DShot 电调）

PX4 `dshot` 驱动直接处理（QGC 的 Actuators「Set Spin Direction」/ 蜂鸣走同一条），
对应旧版 PX4（≤ 1.17）DShot 文档里的 `dshot beep1 / reverse / normal`（改旋向 / 3D 后驱动自动发 SAVE_SETTINGS；
PX4 v1.18 起 dshot 模块已移除这些 nsh 子命令，只保留 311 这条通道）：

| 字段 | 含义 |
|---|---|
| `param1` | `ACTUATOR_CONFIGURATION`：1=BEEP 蜂鸣、2=3D 开、3=3D 关、4=旋向 1（正常）、5=旋向 2（反转） |
| `param5` | `ACTUATOR_OUTPUT_FUNCTION`：1..16（Motor1..16）或 PX4 内部 101..112（Motor1..12，执行器面板传 1..8） |
| 其余 | 必须为 0 |

服务端额外约束：已解锁时拒绝（`code=armed`）——解锁中下发蜂鸣/旋向/3D 没有意义且可能扰动电调状态。

### 2.5 `DO_SET_HOME`(179)（设置返航点）

参数语义来自 MAVLink `common.xml`：

| 字段 | 含义 |
|---|---|
| `param1` | `1` = 用飞控当前位置（其余参数忽略）；`0` = 用指定位置 |
| `param5` | 指定位置的纬度（度，-90..90） |
| `param6` | 指定位置的经度（度，-180..180） |
| `param7` | 指定位置的海拔 MSL（米，-500..9000） |

`param1=0` 时必须给合法坐标，否则服务端 `bad_request`——否则会把 home 静默设到 (0,0,0)，
RTL 时飞机飞向几内亚湾。**飞行中改 home** 会让 RTL 落到错误地点：UI 在已解锁时应禁用或二次确认，
服务端不替用户判断飞行意图（与 `DO_SET_HOME` 的 MAVLink 语义一致）。

### 2.6 `DO_PAUSE_CONTINUE`(193)（暂停 / 继续任务）

| 字段 | 含义 |
|---|---|
| `param1` | `0` = 暂停（保持当前位置）；`1` = 继续任务 |
| `param2..7` | 保留，必须为 0 |

暂停的是**当前任务或重定位命令**（MAVLink 原文：hold current position）。
飞控在 GPS 定位模式下才处理它；飞控不支持时回 `MAV_RESULT_UNSUPPORTED`，不是本通道的错误。

### 2.7 `DO_ORBIT`(34)（引导动作：绕圈）

对应 QGC Fly 视图的 "Orbit" 引导动作。参数语义来自 MAVLink `common.xml`：

| 字段 | 含义 | 本通道约束 |
|---|---|---|
| `param1` | 半径（米，正=顺时针、负=逆时针） | ±5..500，**不接收 0 / NaN** |
| `param2` | 切向速度（m/s） | 1..30 |
| `param3` | 偏航行为 `ORBIT_YAW_BEHAVIOUR` | 0..5 整数 |
| `param4` | 圈数（0=无限） | 0..100 |
| `param5` | 圆心纬度（度） | -90..90 |
| `param6` | 圆心经度（度） | -180..180 |
| `param7` | 圆心海拔 MSL（米） | -500..9000 |

**不放行 NaN/0 半径**：MAVLink 允许用 NaN 让飞控取默认半径，但那样地面站与用户都不知道
实际圈半径是多少；半径小于 5 m 会让大多数多旋翼进入自身尾流。前端必须显式给出全部参数。
`ORBIT_YAW_BEHAVIOUR`：`0` 机头朝圆心（默认）、`1` 保持进入时朝向、`2` 不控制偏航、
`3` 机头沿切线、`4` 由遥控器控制、`5` 保持当前行为。

### 2.8 `SET_MESSAGE_INTERVAL`(511) 与 `REQUEST_MESSAGE`(512)

`511` 的 `param1` 是 msgid（1..65535 整数），`param2` 是间隔微秒（2500..10_000_000 = 0.1..400 Hz），
`-1` 表示停发这条消息（MAVLink 规范），`0` 拒绝（固件间语义不一致）。
`512` 的 `param1` 是 msgid，让飞控立即回一条，不改变持续流频率。

### 2.9 相机 / 云台 v2 命令

参数语义来自 MAVLink `common.xml`，三条都为地面站日常作业所需。
服务端对每条都做参数校验（见 `crates/server/src/command_cmd.rs`）。

#### `DO_GIMBAL_MANAGER_PITCHYAW`(1000) —— 云台 v2 角度

| 参数 | 含义 | 约束 |
|---|---|---|
| `param1` | pitch 角度 deg（**正朝上**，v2 约定） | -180..180 |
| `param2` | yaw 角度 deg（正朝右；FOLLOW=相对机体，LOCK=绝对北） | -180..180 |
| `param3`/`param4` | pitch/yaw 角速度 deg/s | **必须为 0**（只放行角度模式） |
| `param5` | `GIMBAL_MANAGER_FLAGS` 位域 | 0..255 整数（FOLLOW=8，LOCK=2\|4=6） |
| `param7` | 云台 device id（0=所有） | 0..255 整数 |

**为什么只放行角度模式**：MAVLink 用 `NaN` 表示"这一轴不设置"，而本通道的 JSON
不传 NaN（`parse()` 只接受有限数、缺省填 0）。若放行速率模式，缺省 0 会被当成
"0 deg/s"突然停转，行为不可预期。角度模式没有这个歧义。

#### `DO_SET_ROI_LOCATION`(195) —— 指向指定经纬高

| 参数 | 含义 | 约束 |
|---|---|---|
| `param1` | 云台 device id（0=所有） | 0..255 整数 |
| `param5`/`param6`/`param7` | 纬度 / 经度 / 海拔 MSL | ±90 / ±180 / -500..9000 |

坐标三个字段**必须显式给出**：`parse()` 把缺省填 0，而 (0,0,0) 落在合法范围内，
不查字段存在性就会静默指向几内亚湾（与 §2.5 `DO_SET_HOME` 同一类隐患）。

#### `DO_SET_CAM_TRIGG_DIST`(206) —— 按距离触发拍照

| 参数 | 含义 | 约束 |
|---|---|---|
| `param1` | 触发距离 m（0=停止自动触发） | 0..10000 |
| `param2` | 快门积分时间 ms（-1/0=忽略） | -1..1000 |
| `param3` | 立即触发一次（MAV_BOOL） | 0 或 1 |
| `param4` | 相机 id（0=所有） | 0..255 整数 |

`param3=1` 配合 `param1=0` 实现"不停自动触发、只拍一张"，不依赖快门线参数。

## 3. 校准相关的服务端 → 客户端帧

### 3.1 飞控主动发来的 `command.long`

方向与 `command.send` 相反：飞控发 `COMMAND_LONG`，我们只读不答。

```json
{ "type": "command.long", "command": 42429, "param1": 1,
  "param2": 0, "param3": 0, "param4": 0, "param5": 0, "param6": 0, "param7": 0,
  "sysid": 1, "compid": 1, "t": 1731130000.5 }
```

`param1` 是浮点，比较前先取整。`16777215` / `16777216` 是收尾标记（§2.3）。

### 3.2 `magcal.progress` / `magcal.report`

ArduPilot 罗盘校准的进度与结果（对应 `MAG_CAL_PROGRESS` / `MAG_CAL_REPORT`）。
它们是**引导状态机的输入**，所以与 `statustext` 一样不看 raw 订阅。

```json
{ "type": "magcal.progress", "compass_id": 0, "cal_mask": 1,
  "completion_pct": 42, "cal_status": 0, "t": 1731130000.5 }
{ "type": "magcal.report", "compass_id": 0, "cal_mask": 1, "cal_status": 4,
  "fitness": 12.5, "ofs_x": -13.2, "ofs_y": 27.9, "ofs_z": -51.1,
  "autosaved": 1, "t": 1731130012.0 }
```

`cal_status`：0=ACCEPTED 1=REJECTED 2=FAILED 3=BAD_ORIENTATION 4=SUCCESS 5=BAD_RADIUS。
**判成功只能看 `cal_status == 4`**：进度到 100 但质量差时飞控报的是 FAILED。

## 3bis. PX4 的 `[cal]` 日志

PX4 的校准进度走 `STATUSTEXT`，前缀 `[cal]`：

```
[cal] calibration started: 2 accel
[cal] down orientation detected
[cal] down side done, rotate to a different side
[cal] progress <42>
[cal] calibration done: accel
[cal] calibration cancelled
[cal] calibration failed: <原因>
```

`[cal]` 之前的无前缀文本是失败原因（例如 `motion during calibration`），要一起显示。
**结束语是 `calibration done:`，不是 `calibration successful`** —— PX4 不发后者。

## 4. 命令回执与错误

### `command.ack`
```json
{ "type": "command.ack", "id": 3, "command": 209, "result": 0 }
```
`result` 是 `MAV_RESULT`（0 = ACCEPTED，1 = TEMPORARILY_REJECTED，2 = DENIED，
3 = UNSUPPORTED，4 = FAILED，5 = IN_PROGRESS，6 = CANCELLED）。

**`IN_PROGRESS` 是正常的**：校准类命令会先回 5，完成后再回 0。UI 必须能显示「进行中」。

### `command.error`
```json
{ "type": "command.error", "code": "forbidden|busy|timeout|not_supported", "message": "..." }
```

## 5. 规则

1. **白名单在服务端**，不在前端。前端隐藏按钮不算安全措施。
2. **必须等 `COMMAND_ACK`**：发出去不等于执行了。超时 5 秒判失败。
3. **`IN_PROGRESS` 不结束等待**：校准可能要几十秒，收到 5 继续等，收到 0/其它才收尾。
4. **一次只允许一条命令在途**（与参数写入同理），`busy` 是正常返回。
5. 回放模式下 `not_supported`。