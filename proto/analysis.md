# 原生分析作业协议（`log.analyze.*`）

> 状态：与 `docs/NATIVE-ANALYSIS.md` 配套。v1 只实现 `log.analyze` / `.cancel` 与 progress/result/error 四类帧；全部只读分析，不写飞控。
>
> **实现状态（2026-12-15）**：一期 6 个 + 二期 8 个共 14 个工具已上线（`crates/logtools`）：一期 `magfit`、`filter_review`、`pid_review`、`filter_tool`、`hardware_report`、`log_finder`；二期 `stream_stats`、`rotation_check`、`scurve_tool`、`kinematic_tool`、`airspeed_fit`、`geofence_generator`、`thrust_expo`、`analytic_tune`；v0.4.0 后新增 PX4 ULog 原生的 `px4_review`（仅 `.ulg`，见 §3.2）。各工具 `data` 的精确 schema/参数见对应模块头注释与 `crates/logtools/tests/fixtures/<tool>/` 的参考元数据；这里只约定信封与工具 id。`hardware_report` 也可由前端读 `.param` 文本后用 `params.param_text` 传入；`log_finder` 忽略当前日志快照、由 server 扫描 `--log-dir`（不接受客户端路径）。DFU 见 `proto/firmware.md` §8；OSD 见 `proto/osd.md`。

## 0. 范围

- 服务于「日志分析」面板的「分析工具」页签（18 个工具：17 个 ArduPilot WebTools 对标 + 1 个 PX4 飞行回顾）。
- 需要先通过 WS 鉴权（与 `log.open` 相同）；`domain-logtools` 关闭的发行版回 `log.error`（`not_supported`）。
- 分析在已打开日志的**快照**上运行；切换日志不会把结果串到新日志上。
- 只支持 ArduPilot DataFlash `.bin` 的深度分析在 `data.kind` 中返回 `bin`；对 `.tlog`/`.ulg` 请求返回 `code: "not_bin"`。仅支持 PX4 ULog 的 `px4_review` 对非 `.ulg` 返回 `code: "not_ulog"`。

## 1. 命令

### 1.1 `log.analyze`

```json
{"type":"log.analyze","req_id":"magfit-1","tool":"magfit","params":{"time_start_s":0,"time_end_s":120}}
```

- `req_id`：客户端生成、在同一连接内唯一（字符串；数字也接受，回包按字符串归一化）。
- `tool`：见 §3 工具 id；未知/未实现回 `log.analyze.error` `code:"unsupported"`。
- `params`：工具专属 JSON 对象；缺省字段取工具默认值；非法值回 `code:"bad_params"`（不要静默纠正）。
- 同连接可同时运行多个作业；每完成一个回一条 result/error。

### 1.2 `log.analyze.cancel`

```json
{"type":"log.analyze.cancel","req_id":"magfit-1"}
```

- 置取消标志；工具在可中断点检查后返回 `log.analyze.error` `code:"cancelled"`。
- 未找到的 req_id（已完成/已取消）静默忽略；重复取消幂等。
- 断开连接时该连接上的作业随取消标志/通道回收；迟到的结果被丢弃。

## 2. 响应帧

| type | 字段 | 说明 |
|---|---|---|
| `log.analyze.progress` | `req_id, tool, stage, pct` | 非必需；`pct` 0–100 的粗粒度进度，`stage` 是短文本（中文）。同一作业可发多条；不保证严格单调。 |
| `log.analyze.result` | `req_id, tool, data, elapsed_ms` | 成功；`data` 为工具专属对象（含 `schema`/`kind` 等）。 |
| `log.analyze.error` | `req_id, tool, code, message` | 失败/取消；`message` 给用户看。 |

错误 code：

| code | 含义 |
|---|---|
| `no_log` | 还没有打开日志（需要日志的工具） |
| `not_bin` | 当前日志不是 DataFlash `.bin`，而该工具只对标 `.bin` |
| `not_ulog` | 当前日志不是 PX4 ULog `.ulg`（`px4_review` 仅支持 `.ulg`） |
| `unsupported` | 未知工具 / 该发行版未实现 |
| `bad_params` | 参数缺失或越界（message 指明字段） |
| `cancelled` | 用户取消 |
| `internal` | 解析/线程/IO 异常 |

示例：

```json
{"type":"log.analyze.progress","req_id":"m1","tool":"magfit","stage":"拟合罗盘 0","pct":40}
{"type":"log.analyze.result","req_id":"m1","tool":"magfit","data":{"schema":1,"kind":"bin","log":"sample.bin","compasses":[...]},"elapsed_ms":123}
{"type":"log.analyze.error","req_id":"m1","tool":"magfit","code":"bad_params","message":"time_end_s 必须大于 time_start_s"}
```

## 3. 工具 id 与 `data`

| tool | 输入 | 输出（`data` 顶层，示意；实际字段由工具模块与 golden 定义） |
|---|---|---|
| `magfit` | `.bin`；`time_start_s?`, `time_end_s?`, `lat?`, `lon?`, `fits?`（`offsets`/`scale`/`iron`），`motor?`（`none`/`current`/`throttle`） | `log`, `log_sha256?`, `compasses:[{index, present, params, fits:[{name, values, residual, plot...}], orientation...}]`, `warnings` |
| `filter_review` | `.bin`；时间窗、胞/滤波选项 | 工具模块定义（频谱/滤波前后/预计噪声/参数建议） |
| `pid_review` | `.bin`；轴/时间窗/参数变更分段 | 工具模块定义（时域/频域/阶跃/分段） |
| `filter_tool` | 无日志；手填参数或 `.param` 文本 | 工具模块定义（Bode 幅相、PID 响应） |
| `hardware_report` | `.bin` 或 `.param`（由服务端当前日志/或文本参数） | 工具模块定义（硬件/固件/参数集/传感器偏移） |
| `log_finder` | 日志目录（服务端 log-dir，不接受客户端路径；无需当前日志） | `{directory, groups:[{hardware_id,logs,param_changes,total_param_diff}], other_files, summary, warnings}` |
| `dfu`（非 WS；固件面板 REST 流程，见 `proto/firmware.md` 扩展） | `.bin/.hex` + USB DFU 设备 | 进度/结果帧在 firmware.* 族内扩展 |
| `osd` | 走 RGCS 参数/链路命令（`osd.get`/`osd.set` 可后续定义为 params.* 的包装） | 见 `proto/params.md` 扩展与 OSD 面板文档 |
| `px4_review` | `.ulg`（PX4 ULog）；`time_start_s?`, `time_end_s?`（原始日志秒）, `max_points?` | `log`, `window`, `summary`, `modes`, `checks`, `events`, `charts`, `warnings`（见 §3.2 与模块头） |

> 说明：OSD 与 DFU 属于硬件写路径，不走只读 `log.analyze`：OSD 用 `osd.*`（`proto/osd.md`），DFU 用 `firmware.dfu.*` REST/`firmware.*` 状态帧（`proto/firmware.md` §8）。

### 3.1 二期工具（2026-12-15 已实现）

| tool | 是否需要日志 | `data` 摘要 |
|---|---|---|
| `stream_stats` | `.bin` | `summary/rows/composition/rate`（窗口/单位/时间窗/min_hz/含曲线；见模块头） |
| `rotation_check` | 可选（默认取日志 AHRS） | `rotation/catalog/matrix/euler_deg/axis_mapping/standard_match/checks/log_context/visualization` |
| `scurve_tool` | 可选（纯参数；当前不读日志） | `inputs/kinematics/legs[]/trajectory/metrics/warnings` |
| `kinematic_tool` | 可选（`use_log_params`） | `inputs/params/target/series.{sqrt,scurve,ruckig}/metrics` |
| `airspeed_fit` | `.bin` | `status/time_window/temperature/velocity_source/sensors[]/fit/param_export/flight_data` |
| `geofence_generator` | 可选（`log_track`/日志定位） | `valid/inputs/geometries[]/summary/export{waypoints_text,rgcs_polygon,param_text}/warnings` |
| `thrust_expo` | 可选（`use_log_params`/`.param`） | `inputs/fit/suggested/hover/curves/measured/export/warnings` |
| `analytic_tune` | `.bin`（SIDD/SIDP） | `vehicle/axis/time_window/fft/freq_hz/measured/predicted/open_loop/coherence/metrics/params/candidates/recommendation/warnings` |

完整 schema、参数、单位、差异均在各模块头注释与 fixtures README；`docs/NATIVE-ANALYSIS.md` §7.3 记录黄金数值。`rotation_check`/`geofence_generator` 可完全无日志使用；`scurve_tool`/`kinematic_tool`/`thrust_expo` 为参数型，无日志也可运行。

### 3.2 PX4 飞行回顾 `px4_review`（仅 `.ulg`，v0.4.0 后新增）

- 输入：当前打开的 PX4 ULog 快照（`require_ulog`；非 `.ulg` → `not_ulog`）；`params.time_start_s/time_end_s` 为 ULog 原始时间秒（与曲线/时间区间同坐标，可省略任一端），`max_points` 200..=2000。
- 输出 `data`（schema=1, kind=`px4_review`）：`log{kind,start_s,end_s,duration_s,info,records,topics,param_count,parse}`、`window`、`summary{duration_s,armed_s,flight_s,mode_count,max_altitude_m,min_altitude_m,max_horizontal_speed_mps,max_climb_mps,max_sink_mps,distance_m,battery,actuators,vibration,ekf,gps,rc,cpu,events}`、`modes[]`、`checks[]`（固定 id：`log_integrity, arming, attitude_tracking, battery, vibration, actuators, ekf_innovation, gps, cpu, text_events, failsafe, modes`；severity ok/info/warn/error）、`events.text[]`、`charts{attitude,altitude,velocity,battery,actuators,vibration,ekf,gps,rc,cpu}`（每组可为 null；每序列/channels 同长度 ≤ max_points）、`warnings[]`。
- 口径：高度 `-vehicle_local_position.z`（相对 EKF 原点，向上为正）、`vz=-vz`；`armed_s` 取 `actuator_armed.armed` 或 `arming_state==2`，`flight_s` 取 `land_detected.landed==0`（零阶保持并集）；振动/削波取 `vehicle_imu_status_0` 优先、回退 `estimator_status*.vibe`、加速度/陀螺取 `sensor_combined`；EKF 取 `estimator_status*` 的 `*_test_ratio`；模式按来源分表（`commander_state.main_state` 旧表；`vehicle_status.nav_state` 有 `nav_state_timestamp` 用 PX4 1.14+ 新表，否则旧表）；failsafe 优先 `vehicle_status.failsafe`，仅缺失时回退 `failsafe_flags`（排除 `mode_req_*` 等常驻位）。完整字段/阈值/差异见 `crates/logtools/src/px4_review.rs` 模块头与 `crates/logtools/tests/fixtures/px4_review/README.md`。
- 原生实现，不调用/代理 logs.px4.io；参考口径为 Flight Review 的公开绘图/字段与 pyulog 独立重算（详见 `docs/NATIVE-ANALYSIS.md` §7.6）。

## 4. 前端处理约定

- `analysisFeed.ts` 维护 `Map<req_id, {tool, state, pct, stage, result?, error?}>`；新请求生成 `req_id`（`<tool>-<n>`）。
- 组件卸载/切工具时自动 `log.analyze.cancel`（若仍在运行）。
- 成功后清空该工具的旧结果再展示新结果；失败保留旧结果但显示错误。

## 5. 兼容性

- 不修改既有 `log.*` 帧语义；新增帧只追加。
- 新增工具 = 新增 `tool` 值与 `logtools` 模块；`unsupported` 行为对旧服务端友好（旧 gcsd 可能不回该命令，前端要有超时/无响应提示）。
## 三轴角速度跟踪诊断 `rate_tracking`

由复盘页经 `log.analyze` 按需调用，可选绝对时间窗 `time_start_s` 和 `time_end_s`。DataFlash 取 RATE 的 R/P/Y 与相应 Des 字段，ULog 取 vehicle_rates_setpoint 和 vehicle_angular_velocity，统一为 °/s。

`rows` 按 roll、pitch、yaw 返回目标条数 targets、反馈条数 samples、配对数 paired。以反馈时间为准，使用不晚于该点的最近目标，限两倍目标采样间隔中位数，排除目标序列范围外的点。bias 为实测减目标的均值，rmse 为均方根误差。

斜率 slope 与 r2 描述实测对目标的带截距线性回归。配对不足 32、配对率低于 80%、目标记录不足 8、配对目标标准差低于 1 °/s 或反馈不变时不返回拟合值。上述限制仅用于初筛，不代表可辨识性或稳定性判定，不生成写入参数。

每轴另含 `dynamics`。取两路较低的中位采样率（支持 10–2000 Hz），以 2.5 倍各自采样周期为断档边界，在最多 12 秒的连续窗中选目标方差最大的片段。至少 32 点、1 秒且目标标准差超过 1 °/s。片段独立于整段回归，未按飞行模式自动分割。

- `start/end/hz` 标明片段和采样率。互相关在 0–250 ms 内搜索，峰值需大于 0.6 且不在上边界。滞后包含闭环动态，分辨率为一个采样周期。
- `step` 取首个指令跳变至少 20 °/s、前 150 ms 和后 500 ms 平台稳定且响应达到 90% 的阶跃，给出 10–90% 上升时间与相对指令的超调百分比。
- `bins` 为 [Hz, dB, 度, 相干性]。H1 估计至少平均 8 段，剔除直流和低于峰值功率万分之一的频点。相干性低于 0.6 的点不用于裕度。仅在至少 5 个合格频点且穿越相位合理时报告等效开环估计。由 T/(1−T) 推算要求单位负反馈结构，不能将含独立前馈的日志结果用于稳定性判定。

### 三轴角速度离线模型

每轴 dynamics.model 使用 RATE 的 ROut/POut/YOut 或 vehicle_torque_setpoint.xyz，控制量按最近过去样本保持。要求至少 50 Hz、4 秒，前 70% 拟合带截距的一阶离散模型，搜索 1 个采样周期至约 100 ms 的延迟。最后 30% 只用输入和初始状态递推验证。t 为日志秒，actual、predicted 为 °/s，gain 为 rad/s 每单位输入，tau_ms 和 delay_ms 为毫秒。

非扫描的整段分析在模型存在时另附 `arx` 对照（scan 窗口不计算）：`baseline` 为一阶基线 `{na:1,nb:1,delay,delay_ms,r2}`；`models` 为 na=1..3、nb=1..3 各一个候选，延迟固定沿用基线的 delay，每项含 `bic`（训练段残差）、`train_r2` 与留出 `r2`，按训练段 BIC 升序；`selected` 是 BIC 最小者。高阶从一阶解加零项起，训练段做自由递推（输出误差）LM 细化，选阶不看验证段。该对照在 folds 通过前只作诊断，不改变一阶模型或 PID 仿真候选；四折门槛通过后才启用下面的 optimization。 单段连续窗口（训练 0..cut + 验证 cut..n 覆盖全部样本，且样本数/4 ≥ 128）另附 folds 多折复验：按时间切成 K=4 个等长块，每折用其余三块重新训练一阶基线（并做相同的 OE 细化）与 H1 对照，以该块留出。folds[k] 含 fold、start_s/end_s、baseline_r2、arx_r2、na、nb，失败时带 error；汇总为 valid、baseline_median、arx_median、improved（H1>基线的折数）、fold_passed 与 cross_log_required；这些汇总只用同一折基线与 H1 都有数值的配对折，中位数在偶数样本时取中间两值的平均。fold_passed 需 valid≥3、中位 R²≥0.80、相对基线提升≥0.05 且至少 3/4 折同向；它仍不是最终的模型优化准入，必须再做跨日志固定模型验证（cross_log_required=true）。短脉冲/分段选区没有 folds。models/selected 每项另带 `coeff` = [c,a1..a_na,b0..b_{nb−1}]（y[k]=c+Σa_i y[k−i]+Σb_j u[k−delay−j]）。仅 folds.fold_passed=true 且日志增益完整时，rate 行的 arx.optimization 给出多阶模型的闭环仿真：与一阶 simulation 相同的 2 秒 10°/s 阶跃、代价、单项 P/I/D 步幅和约束，但被控对象用 selected 的 ARX 模型（与一阶仿真一致忽略截距）。有 candidate 才有数值；否则给 reason。它仍只是四折门槛通过，cross_log_required=true。

角速度 scan=true 的 scan.top 列出按 model.r2 降序的前 12 个合格窗口 {start,end,r2}（仅用于找候选窗口，不代表已通过 folds）。

留出 r2 ≥ 0.80 且日志增益完整、恒定时才生成 simulation。按日志采样率模拟两秒 10 °/s 阶跃，微分作用于反馈，保持 K 与 FF。每次仅改变 P、I、D 中的一项。PX4 测试 +5%、+10%、+20%、+25%、+30%，另测经验回退 10%。ArduPilot 横滚和俯仰的 P、D 测试 +50%、−10%、−25%，I 和偏航采用经验值 ±10%。这些数值仅用于离线比较，不能代替手册中各步骤的前提。代价为归一化绝对误差与 0.1 倍绝对控制量的积分，加 0.5 倍相对超调。仅返回代价降低超过 2% 且超调不增加的候选。reason 表示停止原因。闭环日志可能存在辨识偏差，同一窗口的时间留出不代表跨飞行验证。

#### 混合采样与跨日志复核

rate_tracking 的每轴 atun 按时间窗返回飞控 ATUN 原始时间及 TuneStep、Targ、Min、Max、RP、RD、SP。窗口含 ATUN 时暂停 PID 候选。连续频谱无可用窗口时，同步目标与反馈按 2.5 个采样间隔切段，至少 32 点、80 ms。段内标准差超过 1 °/s 或段首相对前 150 ms 内最近指令变化至少 10 °/s 时计入 bursts。trace 只绘制一个真实脉冲，active_s 不计空档。脉冲与 ATUN 汇总记录独立计数。

DataFlash 的自动试调另按时间匹配 ATDE 与 ATUN：把 ATDE 相邻样本间隔不超过 50 ms 的连续段作为一段，配到其后 20 ms 内最近的一条 ATUN 汇总，不按序号。每轴 atun 项的 detail（无匹配为 null）含 start（ATDE 段起点，日志秒）、count（原始点数）、duration（ms）、ratePeak / anglePeak（该段 Rate / Angle 最大值）、peakMs（Rate 峰值距段起点的 ms）、trace（[相对 ms, Angle, Rate]，抽稀至最多 64 点，峰值取原始样本）。没有汇总的 ATDE 段不并入任何一次试调：atde.total / unmatched / samples 分别给出段数、未匹配段数和计入的原始点数。试调区间由 MSG 的 AutoTune: Started / Stopped 划定并据此从 scan 的连续段中剔除；缺少会话标记时保守地把 ATDE / ATUN 首尾各扩 2 秒当作试调区间。

atun 项的 stage / kind 来自 TuneStep（按 ArduPilot Copter / QuadPlane AC_AutoTune 的 TuneType 枚举）：0 RATE_D_UP、1 RATE_D_DOWN、2 RATE_P_UP、3 RATE_FF_UP 的 kind 为 rate，Targ / Min / Max 是角速度（°/s）；4 ANGLE_P_DOWN、5 ANGLE_P_UP 的 kind 为 angle，Targ / Min / Max 是角度（°）；6 MAX_GAINS、7 TUNE_CHECK、8 TUNE_COMPLETE 的 kind 为 other。其他数值不返回 stage / kind。匹配到 detail 的 rate / angle 阶段另给 responsePeak（该通道的 ATDE 最大值）和 targetPct = |responsePeak| / |Targ| × 100；other 阶段不计算。Targ、Min、Max 是飞控记录的目标及实测最小 / 最大目标，不是通过阈值；峰值 / 目标只描述该次试调。

合格脉冲至少三段，按时间顺序整段留出。最大训练延迟限制在最短训练段的四分之一以内。各验证段独立初始化，R² 分母按段内离差平方和累加。参考模型通过 reference 传入 prefix、hz、coeff（a,b,c,delay），按当前日志验证段直接预测得到 cross_r2。仅对同参数前缀且频率相差不超过 2% 的数据复核。文件名用于区分日志，机体与配置一致性需人工核实。

#### 外环跟踪与参数复核

rate_tracking 可传 layer=angle、velocity、position，缺省为 rate。沿用 time_start_s 和 time_end_s。返回 layer、px4 和三轴 rows。姿态用度，偏航误差取最短角差。速度、位置按北东下坐标系分别使用 m/s、m。DataFlash 取 ATT 与 PSCN、PSCE、PSCD 中的目标和实测，ULog 取姿态四元数和 vehicle_local_position_setpoint，缺目标时尝试 trajectory_setpoint 并显示来源。后者可能是上游轨迹指令。

每轴 source 表示字段来源，peak 为最大绝对误差。trace 为按桶保留最大误差点的 [秒,目标,实测]，统计使用抽稀前的配对样本。低覆盖率或目标变化过小时只显示误差。水平两轴共享增益。

角速度 simulation 带 ff、k 和变化百分比 step。候选发送后仅保存在本页内存，需在 PID 面板重新核对。回滚仅涵盖当前连接最近一批已回读一致的项目，断线或刷新页面后失效。

#### 外环 P 增益离线比较

每轴 gain.items 提供原始参数 name、日志原值 before 和复核值 value。仅 gain.step 存在时首项为候选，其他项保持不变用于写前核对。缺参数时 before 为空。无候选时显示 reason。只有 P 参加比较。rate_tracking 的 gain_mode 取 empirical（默认）时只试 ±10% 经验步幅；取 model 时在同样的变化率模型和候选门槛下搜索 P 的 −50%…+100%（不含 0）：先以 5% 步距粗扫，再对最优邻域做 4 轮 41 等分局部加密（最终步长约 3e-5%），沿用同一门槛并按验证段预测改善选最优；多轴共享参数时按组内改善之和选同一个步长。gain.search.resolved_step_pct 给出最终细分步距。缺省或未知的 gain_mode 行为：缺省为 empirical，其他值返回 bad_params。结果 gain.method 为 empirical 或 model，model 模式另带 gain.search{min_pct,max_pct,step_pct}；gain.step 是相对日志原值的变化百分比（如 75 表示 4.5→7.875）。该步长搜索是旧外环变化率模型的外推候选，不是辨识模型闭环优化，也不是稳定性证明。

配对目标、反馈与下一层角速度、加速度或速度指令，在最长连续段内比较完整区间及 20 秒滑窗，按训练和验证两部分中较小的目标方差选段（至少 100 点、8 秒）。前 70% 拟合带延迟的指令与反馈变化率关系，末 30% 验证。gain.r2 为变化率预测决定系数，至少 0.80。假定前馈、I、D 和外部扰动不变，递推预测 P 变化导致的轨迹偏移。gain.improvement 为留出段估计 RMSE 降幅。要求降幅至少 2%、峰值误差不增、指令 RMS 增幅不超过 10%。水平增益必须同一步幅在北东两轴均通过。该模型不模拟限幅、姿态耦合或完整固件控制器，不能作为稳定性证明。

角速度行 sampling 为目标、实测、控制输出的中位采样频率，original 记录 P/I/D 日志原值。高频连续窗按训练和验证两段中较小的目标方差排序，不按验证误差挑窗。连续模型在训练段内固定初选延迟，按递推误差细化极点、增益与偏置。PX4 力矩采样不足 50 Hz 时不比较增益。外环 gain.window 标明实际拟合起止秒数，跟踪统计仍使用原分析区间。

角速度 scan=true 时，先在选区内剔除 AutoTune 试调区间并切成连续段，再在每段内按 12 秒推进扫描，最多 120 窗，尾段不足 4 秒跳过。每个窗口都要求目标、反馈、控制输出的中位采样频率同时至少 50 Hz 才计入 scan.eligible 并尝试模型；scan.count 为已检查的窗口数（含采样不合格者），scan.limited 表示 120 窗上限截断，scan.excluded 表示选区与试调区间相交。选区含 AutoTune 时 dynamics.model 的固定 PID 仿真仍停用；scan.windows 的局部候选只来自剔除试调区间后的窗口，不能视为整航次结论。每个窗口沿用训练留出规则及候选门槛，多窗口筛选后仍需要其他航次验证。

DataFlash 在角速度与姿态行返回 native。按分析选区内的 MSG 分轴识别 AutoTune 完成消息，只关联同轴完成后两秒内、停止前的 Rate 和 Angle P。原始试调值、飞控完成消息、已保存参数是三种不同证据。禁止用最后一条 ATUN 代替完成消息。sigma 与 floor 表示配对后的目标标准差与跟踪拟合门槛，和模型的控制输出标准差门槛独立。短脉冲 filter 按首个不通过条件统计过滤原因。