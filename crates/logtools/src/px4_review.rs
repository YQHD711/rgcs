//! px4_review — PX4 ULog 飞行回顾（原生 Rust 实现；只读分析，不上传、不修改原日志）。
//!
//! ## 来源与参考
//!
//! - 输入：logparse 解析后的 PX4 ULog（lf.kind == FileKind::Ulog；非 .ulg 由 lib.rs 的 require_ulog 拦截）。
//! - 口径参考 PX4 ULog 话题语义与 Flight Review 的常用定义（仅参考语义/阈值思路，不复制其代码，不联网）。
//! - 独立黄金参考：本机 pyulog（Flight Review 同款解析库，1.2.4）脚本 .tmp/px4_reference.py
//!   （副本见 tests/fixtures/px4_review/reference.py）重算 summary / modes / charts 采样；
//!   golden.json 记录日志 SHA-256、输入、期望值、容差。差异与对齐说明见 fixtures/px4_review/README.md。
//! - 算法/阈值属 RGCS 启发式，不替代试飞与厂商判据。
//!
//! ## 输入参数（params；非对象/非法值 -> BadParams；未知键忽略）
//!
//! - time_start_s / time_end_s：可选数字（ULog 原始秒 = time_us/1e6；与 LogPanel 时间轴一致）。
//!   缺省为整段；只给一端时另一端取日志端点；先夹到 [log.start_s, log.end_s]（秒先量化到微秒：
//!   round(x*1e6)），无重叠 / start>=end -> BadParams("中文原因")；非数字（字符串/布尔/对象）-> BadParams。
//!   JSON 不能表达 NaN/Infinity；若上游以非有限 f64 传入则同样 BadParams。null 视为缺省。
//! - max_points：可选，默认 1600，clamp 到 200..=2000；非数字 -> BadParams；四舍五入后 clamp。
//!
//! ## 输出 JSON（data；schema=1；kind="px4_review"；model="rgcs-native-px4-review-rust"）
//!
//! 顶层：schema, kind, model,
//!   log: { kind:"ulog", start_s, end_s, duration_s, info:{...}, records, topics, param_count,
//!          parse:{resync_bytes,unknown_type,truncated,malformed_fmt,length_mismatch} },
//!   window: { start_s, end_s, duration_s, whole, requested_start_s|null, requested_end_s|null, clipped },
//!   summary: { duration_s, armed_s|null, flight_s|null, mode_count,
//!              max_altitude_m|null, min_altitude_m|null, max_horizontal_speed_mps|null,
//!              max_climb_mps|null, max_sink_mps|null, distance_m|null,
//!              altitude_source:"vehicle_local_position"|null,
//!              battery|null: { min_voltage_v, max_voltage_v, min_cell_voltage_v, cells,
//!                              max_cell_delta_v, max_current_a, mean_current_a, max_power_w,
//!                              consumed_mah, remaining_start_pct, remaining_min_pct, sample_count },
//!              actuators|null: { source, unit:"normalized"|"pwm_us", channels,
//!                                max_pct, mean_pct, min_channel_mean_pct, max_channel_mean_pct,
//!                                imbalance_pct, saturation_time_pct, sample_count },
//!              vibration|null: { source, accel_clip_total, gyro_clip_total,
//!                                accel_vibration_metric_max, gyro_vibration_metric_max, vibe_max,
//!                                accel_rms_mps2, accel_max_mps2, gyro_max_rads },
//!              ekf|null: { source, ratios:{pos,vel,hgt,hdg,mag,tas,hagl,beta}, max_ratio,
//!                          max_ratio_field, over_one_fields:[...], non_finite_samples },
//!              gps|null: { source, min_sats, max_sats, mean_sats, max_eph_m, max_epv_m,
//!                          fix_types:[...], has_3d_fix, sample_count },
//!              rc|null: { source, channel_count, rssi_min, rssi_max, rc_lost_any, sample_count },
//!              cpu|null: { max_load_pct, mean_load_pct, max_ram_pct, sample_count },
//!              events: { text_total, text_errors, text_warnings, failsafe_triggered:bool|null } },
//!   modes: [ { name, code, start_s, end_s, duration_s } ... ],
//!   checks: [ { id, title, severity:"ok"|"info"|"warn"|"error", message, detail } ... ] 固定 12 条/顺序见下,
//!   events: { text: [ { t_s, level:"info"|"warn"|"error", message } ... ] }（窗口内，最多 50 条，按时间升序）,
//!   charts: { attitude, altitude, velocity, battery, actuators, vibration, ekf, gps, rc, cpu }（各为对象或 null；见下）,
//!   warnings: [ 中文短句 ... ].
//!
//! 可空数值：summary 中上述带 |null 的字段在缺字段/无有限值时为 null；battery 内各数值在缺字段时也可为 null。
//! 整块 null 表示该 topic 在窗口内无样本（或仅 sensor_combined 也无可算量）；actuator 通道全零时为 null。
//!
//! ## 时间与口径（与 pyulog 参考对齐）
//!
//! - 时间基准：ULog 原始 time_us/1e6 秒（= logparse Message.time_us/1e6）；log.start_s/end_s = lf.time_range_us()/1e6
//!   （忽略 time_us==0；sample.ulg 因 commander_state 时间戳 2.07s 而起于 2.07s，不是 pyulog 的 start_timestamp）。
//! - 窗口：所有样本按整数微秒 time_us ∈ [win_start_us, win_end_us] 闭区间筛选；window 秒 = µs/1e6；
//!   whole = (win_start_us==log_start_us && win_end_us==log_end_us)；clipped = 请求值（量化到 µs 后）超出日志端点。
//! - summary/checks/modes 用窗口内抽稀前全分辨率样本；charts 各自以其锚点 topic 的窗口内样本为基准抽稀。
//! - 抽稀：n <= max_points 取全部；否则 idx_i = i*(n-1)/(max_points-1)（整数 floor 除法，保留首末、严格递增）。
//!   同一 chart 的所有数组使用同一组下标；设定值按锚点采样时间最近邻对齐（|Δt|<=0.25s，等距取较早样本）。
//! - ZOH：只取窗口内样本；每个 active 采样持续到下一个窗口内采样时间（最后一个持续到 window.end_us），并集裁到窗口。
//!   armed 优先 actuator_armed.armed（非零），否则 vehicle_status.arming_state==2；无则 null。
//!   flight = vehicle_land_detected.landed==0（ZOH 并集）；无则 null。
//! - 高度/速度（vehicle_local_position 优先，X 或 X_0）：alt_m=-z；max_alt/min_alt 取有限 -z；max_climb=max(-vz)；
//!   max_sink=max(vz)；max_horizontal_speed=max(hypot(vx,vy))；distance=相邻有限 (x,y) 样本间 hypot(Δx,Δy) 之和。
//! - battery（battery_status 优先）：remaining_pct=remaining*100；remaining_start_pct=窗口内首个有限 remaining*100；
//!   consumed_mah=max(discharged_mah)-min(discharged_mah)；max_power=max(voltage_v*current_a)（两者都有限）；
//!   cells=voltage_cell_v[i] 字段中 max>0.5 的个数（字段存在但全零 -> 0；无字段 -> null）；
//!   min_cell_voltage_v=这些有效 cell 的有限最小值（无有效 cell -> null）；max_cell_delta_v=max(max_cell_voltage_delta)。
//! - actuators：actuator_motors 优先（control[i] 有任意有限 |v|>0.001 的通道为有效通道，channels=有效数，通常 4；
//!   unit=normalized，pct=v*100）。否则 actuator_outputs（X/_0）：窗口内所有 output[i] 的有限最大值 >2 -> PWM µs，
//!   pct=clamp((v-1000)/10,0,100)，unit=pwm_us；否则 pct=v*100，unit=normalized；channels 优先 noutputs 首个有限值
//!   （clamp 到 output 字段数），无则按非零 output 通道计数。统计只对选中的通道：max_pct/mean_pct 为所有通道样本极值/均值，
//!   min/max_channel_mean_pct 先按通道求有限均值再取极值，imbalance_pct=每采样(max-min)（该采样至少 1 个有限通道）的均值，
//!   saturation_time_pct=任一通道 pct>=95 的采样数/总窗口样本数*100。actuator_motors 有效通道为 0 时：summary.actuators
//!   仍返回对象（channels=0，max/mean/imbalance/saturation=0，channel mean=null），charts.actuators=null，check 给 info。
//! - vibration：source 选择：窗口内有 vehicle_imu_status_0（单实例日志 logparse 名为 vehicle_imu_status）优先；
//!   否则 estimator_status（仅当存在 vibe[*] 字段）；否则 sensor_combined（有 accel/gyro 可算量）。source 为实际 topic 名。
//!   imu 源：accel_clip_total=Σ_axis max(accel_clipping[axis])（只有存在该轴字段才计入；全缺 -> null；全 0 -> 0）；
//!   gyro_clip_total 同理（缺 gyro_clipping 字段 -> null，如 px4-log11）；*_vibration_metric_max 为对应字段有限 max。
//!   vibe_max：只要 estimator_status（X/_0）存在 vibe[*] 字段就独立取所有 vibe 字段的有限 max（否则 null）。
//!   sensor_combined 的 accel_rms_mps2=sqrt(mean(三轴模²))、accel_max_mps2=max(三轴模)、gyro_max_rads=max(三轴模)，
//!   只要 sensor_combined 的对应三轴字段齐全就独立计算（即使 source 是 imu/estimator）；缺则 null。
//! - ekf：estimator_status 优先，否则 estimator_status_0。8 个 ratio 各取窗口内有限 max（缺字段/全非有限 -> null）；
//!   max_ratio=各有限 max 的最大者（并列取字段序第一个），max_ratio_field 为对应短名；
//!   over_one_fields=短名按 pos,vel,hgt,hdg,mag,tas,hagl,beta 顺序列出 max>1.0 的字段；
//!   non_finite_samples=窗口内样本中任一"存在"的 ratio 字段为 NaN/Inf 的样本数（缺失字段不计）。
//! - gps：vehicle_gps_position（X/_0）。satellites_used min/max/mean（无有限值 -> null）；max_eph_m/max_epv_m；
//!   fix_types=sorted unique i64（有限 fix_type 截断取整）；has_3d_fix=任一 fix_type>=3（无 fix_type -> false）。
//! - rc：输入 rc（input_rc/X_0）窗口内有样本则 source=其名；channel_count=max(channel_count)（缺字段 -> values[i] 字段数）；
//!   rssi_min/max 取 rssi 有限 min/max；rc_lost_any=任一 rc_lost 或 rc_failsafe 非零；否则 manual_control_setpoint
//!   （X/_0）存在 -> source=其名，channel_count=4，rssi null，rc_lost_any=false；两者都无 -> null。
//! - cpu：cpuload：load/ram_usage 0..1 -> ×100；max/mean load、max ram；无有限 load -> 对应 null。
//! - events：窗口内 lf.text（含 logparse 把 ULog O/Dropout 转成的 warn 文本）；text_total/errors/warnings 为全部计数。
//!   events.text：优先级 error>warn>info，同级按时间（稳定），取前 50 条，再按时间升序输出。
//! - failsafe_triggered（lead 确认口径，优先 vehicle_status.failsafe）：
//!   若窗口内 vehicle_status 有 failsafe 字段：仅 failsafe 或 failsafe_and_user_took_over（若有）任一非零 -> true，否则 false；
//!   仅当 vehicle_status.failsafe 字段/主题缺失时回退 failsafe_flags：对除 timestamp、mode_req_*、auto_mission_missing、
//!   offboard_control_signal_lost、global_position_invalid(_relaxed)、home_position_invalid(_relaxed) 之外的字段取 OR
//!   （这些位是模式需求或常真标志，不代表失效保护触发）；两者都无 -> null。
//! - modes（lead 确认分源分表）：
//!   commander_state.main_state 有窗口内样本 -> commander 表：
//!   0 MANUAL,1 ALTCTL,2 POSCTL,3 MISSION,4 LOITER,5 RTL,6 ACRO,7 OFFBOARD,8 STAB,9 RATTITUDE,
//!   10 AUTO_TAKEOFF,11 AUTO_LAND,12 FOLLOW,13 PRECLAND,14 ORBIT,15 VTOL_TAKEOFF；未知 "mode N"。
//!   否则 vehicle_status.nav_state：format 含 nav_state_timestamp（PX4 v1.14+）-> 新表：
//!   0 MANUAL,1 ALTCTL,2 POSCTL,3 AUTO_MISSION,4 AUTO_LOITER,5 AUTO_RTL,6 POSITION_SLOW,10 ACRO,12 DESCEND,
//!   13 TERMINATION,14 OFFBOARD,15 STAB,17 AUTO_TAKEOFF,18 AUTO_LAND,19 AUTO_FOLLOW_TARGET,20 AUTO_PRECLAND,
//!   21 ORBIT,22 AUTO_VTOL_TAKEOFF,23..30 EXTERNAL1..8；未知 "mode N"。
//!   否则旧表：0 MANUAL,1 ALTCTL,2 POSCTL,3 AUTO_MISSION,4 AUTO_LOITER,5 AUTO_RTL,6 ACRO,7 DESCEND,8 TERMINATION,
//!   9 OFFBOARD,10 STAB,11 AUTO_TAKEOFF,12 AUTO_LAND,13 AUTO_FOLLOW_TARGET,14 AUTO_PRECLAND,15 ORBIT,
//!   16 AUTO_VTOL_TAKEOFF,17..24 EXTERNAL1..8；未知 "mode N"。
//!   分段：窗口内样本按时间顺序，code 变化即切段（合并连续同码）；首段起点=窗口内首个有效模式采样时间
//!   （不是 window.start_s）；段末=下一变化时刻或 window.end_us；零长度段丢弃；duration_s=end-start。
//!
//! ## charts（对象或 null；t_s 与各"存在"数组等长 = 抽稀后锚点数；可选序列缺失时整列为 null；非有限值写 null）
//!
//! - attitude：锚点 vehicle_attitude 窗口样本；q[0..3]=(w,x,y,z) -> 321 欧拉角（deg）：
//!   roll=atan2(2(wx+yz),1-2(x²+y²))，pitch=asin(clamp(2(wy-zx),-1,1))，yaw=atan2(2(wz+xy),1-2(y²+z²))。
//!   设定：vehicle_attitude_setpoint 有 q_d[0..3] 用四元数同式；否则有 roll_body/pitch_body/yaw_body 用其（rad->deg）。
//!   {t_s,roll_deg,pitch_deg,yaw_deg,roll_sp_deg,pitch_sp_deg,yaw_sp_deg}；无设定时 *_sp_deg=null（整列）。
//! - altitude：锚点 vehicle_local_position；alt_m=-z，vz_mps=-vz；设定取 vehicle_local_position_setpoint 的
//!   z/vz（也接受 z_sp/vz_sp 别名）：alt_sp_m=-z_sp，vz_sp_mps=-vz_sp（最近邻 ≤0.25s，无则 null 列）；
//!   {t_s,alt_m,alt_sp_m,vz_mps,vz_sp_mps}。
//! - velocity：锚点 local_position；vx_mps=vx，vy_mps=vy，speed_mps=hypot(vx,vy)；
//!   speed_sp_mps=hypot(vx_sp,vy_sp)（设定取 vx/vy 或 vx_sp/vy_sp，最近邻）；{t_s,speed_mps,vx_mps,vy_mps,speed_sp_mps}。
//! - battery：锚点 battery_status；{t_s,voltage_v,current_a,remaining_pct|null,consumed_mah,power_w}；
//!   remaining_pct=remaining*100；power_w=voltage_v*current_a；缺字段的固定列输出 null 数组，remaining_pct 缺字段 -> null。
//! - actuators：{t_s,labels:["M1",...],channels:[[...],...],unit}；channels 每通道一维 pct（同 summary 口径）；
//!   无有效通道时整个 chart=null。
//! - vibration：锚点 sensor_combined；{t_s,accel_x_mps2,accel_y_mps2,accel_z_mps2,gyro_x_rads,gyro_y_rads,gyro_z_rads}；
//!   缺 gyro_rad 三轴字段 -> gyro_* 整列 null；sensor_combined 缺失 -> chart=null。
//! - ekf：锚点 estimator_status；{t_s,ratios:{pos,vel,hgt,hdg,mag,tas,hagl,beta},over_one}；字段缺失 -> 该短名 null，
//!   存在 -> 数值数组（非有限->null）；over_one=每样本任一有限 ratio>1 的 0/1（全部 ratio 字段缺失 -> null）。
//! - gps：锚点 vehicle_gps_position；{t_s,sats,eph_m,epv_m|null,fix_type}；epv 字段缺失 -> epv_m=null；
//!   固定列（sats/eph_m/fix_type）缺字段时输出 null 数组。
//! - rc：input_rc -> {t_s,labels:["CH1"..],channels:[[values[0]..values[n-1]]...],rssi|null}，
//!   n=min(channel_count, 8, values 字段数)；rssi 缺字段 -> null；manual_control_setpoint ->
//!   labels=[Roll,Pitch,Yaw,Throttle]，channels=[roll,pitch,yaw,throttle]，rssi=null。
//! - cpu：{t_s,load_pct,ram_pct}（load/ram_usage ×100；缺字段 -> null 数组）。
//!
//! ## checks（固定 12 条/顺序；每条含 id/title/severity/message/detail，detail 恒为字符串可为空）
//!
//! 1. log_integrity：parse 五项全 0 -> ok；否则 info（detail 列计数）。
//! 2. arming：armed_s null -> info；<0.5s -> info（可能地面测试）；否则 ok。
//! 3. attitude_tracking：需 >=10 对 attitude/setpoint 有效配对；若 armed 区间非空且 armed 配对数 >=10 用 armed 配对，否则用窗口内全部配对。
//!    e_roll/e_pitch（deg）= wrap180(实测-设定)；rms=sqrt(mean((e_roll²+e_pitch²)/2))；max=max(|e_roll|,|e_pitch|)。
//!    ok: rms<=2 且 max<=10；warn: rms<=5 且 max<=25；否则 error；无足够配对 -> info。
//! 4. battery：无 battery -> info；min_cell：cells>0 且有 min_cell_voltage_v -> 实测值；否则按 min_voltage_v /
//!    clamp(round(max_voltage_v/4.2),1,14) 估算。error: min_cell<3.2 或 remaining_min<10；warn: min_cell<3.5 或 remaining_min<20；
//!    否则 ok（LiPo 风格启发式；电压/剩余字段都缺 -> info）。
//! 5. vibration：无 -> info；accel_clip_total>0 或 gyro_clip_total>0 -> warn；accel_vibration_metric_max>30 或 vibe_max>30 -> warn；否则 ok。
//! 6. actuators：无 -> info；channels==0 -> info；saturation_time_pct>=20 或 imbalance_pct>=30 -> error；
//!    >=5 或 >=15 -> warn；否则 ok。
//! 7. ekf_innovation：无/null max_ratio -> info；max_ratio>5 -> error；>1 -> warn；否则 ok；detail 附 over_one_fields 与非有限样本数。
//! 8. gps：无 -> info；has_3d_fix=false 或 min_sats<6 或 max_eph_m>5 -> warn；否则 ok。
//! 9. cpu：无/无 load -> info；max_load_pct>=95 -> error；>=80 -> warn；否则 ok。
//! 10. text_events：text_total==0 -> info；text_errors>0 -> warn；text_warnings>0 -> info；否则 ok。
//! 11. failsafe：failsafe_triggered null -> info；true -> warn；false -> ok。
//! 12. modes：mode_count==0 -> info；否则 info "共 N 段模式：A → B → …"（最多列 8 段，超出用 …）。
//!
//! ## 与共享规格的差异 / 补充（均经 lead 确认或在本模块头声明）
//!
//! 1. modes 不再"同一套编号"：commander_state.main_state 用 commander 表；vehicle_status.nav_state 按
//!    nav_state_timestamp 字段判定新/旧 nav 表（见上；lead 已确认）。sample.ulg 的 commander_state 全为 main_state=0
//!    且时间戳均为 2.07s -> 单段 MANUAL [2.07, window.end]；log40/log11 无 commander_state 走新 nav 表（log40: 14=OFFBOARD）。
//! 2. failsafe_triggered 不再对 failsafe_flags 全部字段取 OR：优先且仅以 vehicle_status.failsafe（+ failsafe_and_user_took_over）
//!    为准；仅在其缺失时回退 failsafe_flags 并排除 mode_req_* 与常真位（见上；lead 已确认）。
//! 3. log.topics = 去重后的逻辑 topic 数（多实例后缀 _N 归并；log40=76 而非 101 个订阅，sample=15）；
//!    log.records = lf.record_count() = 数据消息 + FMT 记录（与 log.opened.records 一致；不含 L/O 文本记录）；
//!    log.info 保留 lf.info 全部键（含 logparse 合成的 ulog_version、ulog_start_timestamp）。
//! 4. voltage_cell_v[i] 字段存在但全 0 时 cells=0、min_cell_voltage_v=null（不把 0V 当电芯）；battery 检查回退到估算串数。
//!    px4-log40/log11 的 voltage_cell_v[*] 全为 0（cell_count=4）-> 估算 4S，log40 min_voltage 13.72/4=3.43V。
//! 5. 设定值字段名：vehicle_local_position_setpoint 实际字段为 z/vz/vx/vy（不是 z_sp 等）；本实现两者都接受。
//! 6. events.text 采用"error>warn>info 优先取 50 条再按时间升序"（规格允许优先 warn/error 或按时间）。
//! 7. 多实例别名：所有候选同时覆盖 X 与 X_0；estimator_status 优先 base（单实例名），多实例取 _0；
//!    vehicle_imu_status 优先 _0（多实例名），单实例退 base；使用 _0 别名时写 warning。
//! 8. 当某 topic 在日志中存在但窗口内无样本：对应 summary 块为 null / chart 为 null，并在 warnings 写"窗口内无…样本"。
//! 9. 未实现（首版范围外）：Flight Review 的 GPS 地图/航迹、FFT 频谱、热力图、参数对比、上传/分享、多个时间窗；
//!    仅支持单窗口。旧固件字段缺失时保守降级为 null/info，不猜值。
//!
//! ## 内部实现备注
//!
//! - 所有 JSON 数值经 jnum/jarr 过滤：非有限 f64 一律写 null（不输出 NaN/Infinity）；统计前跳过非有限值并写一条 warning。
//! - 取消：参数校验后、topic 扫描每 8192 条、各阶段与长循环内调用 ctl.checkpoint()；进度 ctl.report() 若干次。

use crate::{Ctl, ToolError};
use logparse::{EventLevel, LogFile, Message};
use serde_json::{Map, Value, json};

pub const SCHEMA_VERSION: u64 = 1;
const MODEL: &str = "rgcs-native-px4-review-rust";
const DEFAULT_MAX_POINTS: usize = 1600;
const MIN_MAX_POINTS: usize = 200;
const MAX_MAX_POINTS: usize = 2000;
/// 设定值最近邻对齐容差（微秒）。
const ALIGN_TOL_US: u64 = 250_000;

const C_ATT: &[&str] = &["vehicle_attitude", "vehicle_attitude_0"];
const C_ATT_SP: &[&str] = &["vehicle_attitude_setpoint", "vehicle_attitude_setpoint_0"];
const C_LP: &[&str] = &["vehicle_local_position", "vehicle_local_position_0"];
const C_LP_SP: &[&str] = &[
    "vehicle_local_position_setpoint",
    "vehicle_local_position_setpoint_0",
];
const C_BATT: &[&str] = &["battery_status", "battery_status_0"];
const C_MOTORS: &[&str] = &["actuator_motors", "actuator_motors_0"];
const C_OUTPUTS: &[&str] = &["actuator_outputs", "actuator_outputs_0"];
const C_IMU: &[&str] = &["vehicle_imu_status_0", "vehicle_imu_status"];
const C_EST: &[&str] = &["estimator_status", "estimator_status_0"];
const C_SENSOR: &[&str] = &["sensor_combined", "sensor_combined_0"];
const C_GPS: &[&str] = &["vehicle_gps_position", "vehicle_gps_position_0"];
const C_RC: &[&str] = &["input_rc", "input_rc_0"];
const C_MANUAL: &[&str] = &["manual_control_setpoint", "manual_control_setpoint_0"];
const C_CPU: &[&str] = &["cpuload", "cpuload_0"];
const C_ARMED: &[&str] = &["actuator_armed", "actuator_armed_0"];
const C_LAND: &[&str] = &["vehicle_land_detected", "vehicle_land_detected_0"];
const C_STATUS: &[&str] = &["vehicle_status", "vehicle_status_0"];
const C_COMMANDER: &[&str] = &["commander_state", "commander_state_0"];
const C_FFLAGS: &[&str] = &["failsafe_flags", "failsafe_flags_0"];

/// EKF test ratio 字段（输出短名, ULog 字段名）；顺序同时决定 max_ratio 并列取舍与 over_one_fields 顺序。
const EKF_FIELDS: [(&str, &str); 8] = [
    ("pos", "pos_test_ratio"),
    ("vel", "vel_test_ratio"),
    ("hgt", "hgt_test_ratio"),
    ("hdg", "hdg_test_ratio"),
    ("mag", "mag_test_ratio"),
    ("tas", "tas_test_ratio"),
    ("hagl", "hagl_test_ratio"),
    ("beta", "beta_test_ratio"),
];

/// 12 条检查的固定 id 顺序。
pub const CHECK_IDS: [&str; 12] = [
    "log_integrity",
    "arming",
    "attitude_tracking",
    "battery",
    "vibration",
    "actuators",
    "ekf_innovation",
    "gps",
    "cpu",
    "text_events",
    "failsafe",
    "modes",
];

// ---------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------

/// 抽稀前的可选数值列（None = 该样本非有限/缺失 -> 输出 null）。
type OptVec = Vec<Option<f64>>;
/// 三轴列（如姿态设定/陀螺三轴）。
type Triple = (OptVec, OptVec, OptVec);

fn jnum(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(x),
        _ => Value::Null,
    }
}

fn jint_opt(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(x.round() as i64),
        _ => Value::Null,
    }
}

fn jarr_full(v: &[Option<f64>], pick: &[usize]) -> Value {
    Value::Array(
        pick.iter()
            .map(|&i| jnum(v.get(i).copied().flatten()))
            .collect(),
    )
}

fn jarr_direct(v: &[Option<f64>]) -> Value {
    Value::Array(v.iter().map(|x| jnum(*x)).collect())
}

fn jtimes(times: &[u64], pick: &[usize]) -> Value {
    Value::Array(
        pick.iter()
            .filter_map(|&i| times.get(i))
            .map(|&t| json!(t as f64 / 1e6))
            .collect(),
    )
}

fn opt_col(raw: &Option<Vec<f64>>, n: usize) -> Vec<Option<f64>> {
    match raw {
        Some(v) => (0..n)
            .map(|i| v.get(i).copied().filter(|x| x.is_finite()))
            .collect(),
        None => vec![None; n],
    }
}

fn first_finite(v: &[f64]) -> Option<f64> {
    v.iter().copied().find(|x| x.is_finite())
}

fn max_f(v: &[f64]) -> Option<f64> {
    v.iter().copied().filter(|x| x.is_finite()).reduce(f64::max)
}

fn min_f(v: &[f64]) -> Option<f64> {
    v.iter().copied().filter(|x| x.is_finite()).reduce(f64::min)
}

fn mean_f(v: &[f64]) -> Option<f64> {
    let mut s = 0.0f64;
    let mut n = 0usize;
    for &x in v {
        if x.is_finite() {
            s += x;
            n += 1;
        }
    }
    if n == 0 { None } else { Some(s / n as f64) }
}

fn wrap180(x: f64) -> f64 {
    let mut r = (x + 180.0).rem_euclid(360.0) - 180.0;
    if r == -180.0 {
        r = 180.0;
    }
    r
}

fn quat_to_euler_deg(w: f64, x: f64, y: f64, z: f64) -> Option<[f64; 3]> {
    if ![w, x, y, z].iter().all(|v| v.is_finite()) {
        return None;
    }
    let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let sinp = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0);
    let pitch = sinp.asin();
    let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
    let out = [roll.to_degrees(), pitch.to_degrees(), yaw.to_degrees()];
    if out.iter().all(|v| v.is_finite()) {
        Some(out)
    } else {
        None
    }
}

/// 均匀抽稀下标：n>m 时 idx_i = i*(n-1)/(m-1)（整数 floor），保留首末、严格递增。
fn pick_indices(n: usize, m: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    if n <= m {
        return (0..n).collect();
    }
    let denom = m.saturating_sub(1).max(1);
    (0..m).map(|i| i * (n - 1) / denom).collect()
}

/// 最近邻（|Δt|<=tol_us）；等距取较早样本。
fn nearest_idx(times: &[u64], t: u64, tol_us: u64) -> Option<usize> {
    if times.is_empty() {
        return None;
    }
    let pos = times.partition_point(|&x| x < t);
    let mut best: Option<usize> = None;
    if pos < times.len() {
        best = Some(pos);
    }
    if pos > 0 {
        let i = pos - 1;
        match best {
            Some(b) if times[b].abs_diff(t) < times[i].abs_diff(t) => {}
            _ => best = Some(i),
        }
    }
    let b = best?;
    if times[b].abs_diff(t) <= tol_us {
        Some(b)
    } else {
        None
    }
}

/// 零阶保持区间（输入为窗口内、按时间升序的采样时间；最后一个 active 持续到 win_end）；相邻/重叠区间合并。
fn zoh_intervals(times: &[u64], active: &[bool], win_end: u64) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    let n = times.len().min(active.len());
    for i in 0..n {
        if !active[i] {
            continue;
        }
        let s = times[i];
        let e = if i + 1 < times.len() {
            times[i + 1]
        } else {
            win_end
        }
        .min(win_end);
        if e <= s {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        out.push((s, e));
    }
    out
}

fn intervals_us(iv: &[(u64, u64)]) -> u64 {
    iv.iter().map(|(s, e)| e.saturating_sub(*s)).sum()
}

fn in_intervals(iv: &[(u64, u64)], t: u64) -> bool {
    iv.iter().any(|&(s, e)| t >= s && t < e)
}

fn has_topic(lf: &LogFile, cands: &[&'static str]) -> bool {
    cands.iter().any(|c| {
        lf.format_by_name(c)
            .map(|f| lf.count_of_type(f.type_id) > 0)
            .unwrap_or(false)
    })
}

/// 逻辑 topic 数：多实例的 _N 后缀归并（logparse 仅对多实例加后缀）。
fn logical_topic_count(lf: &LogFile) -> usize {
    let mut set = std::collections::BTreeSet::new();
    for (name, _) in lf.message_counts() {
        // logparse 只对多实例 topic 追加 _<multi_id>；PX4 真实 topic 名里带数字后缀的已知只有
        // actuator_controls_0..3（旧固件 uORB 名字本身），不能被当成实例后缀归并。
        let real_numbered = name.starts_with("actuator_controls_");
        let base = if real_numbered {
            name.as_str()
        } else {
            match name.rsplit_once('_') {
                Some((b, suf)) if !suf.is_empty() && suf.chars().all(|c| c.is_ascii_digit()) => b,
                _ => name.as_str(),
            }
        };
        set.insert(base.to_string());
    }
    set.len()
}

// ---------------------------------------------------------------------------
// 参数 / 窗口
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Win {
    start_us: u64,
    end_us: u64,
}

#[derive(Debug)]
struct WindowInfo {
    filter: Win,
    report_start_s: f64,
    report_end_s: f64,
    requested_start: Option<f64>,
    requested_end: Option<f64>,
    clipped: bool,
    whole: bool,
}

fn to_us(sec: f64) -> u64 {
    let us = (sec * 1e6).round();
    if !us.is_finite() || us <= 0.0 {
        0
    } else if us >= u64::MAX as f64 {
        u64::MAX
    } else {
        us as u64
    }
}

fn parse_time_param(params: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let v = n.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_review.px4_review.err_key_finite_seconds",
                    "key" => key
                ))
            })?;
            Ok(Some(v))
        }
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.px4_review.err_key_number_ulog_seconds",
            "key" => key
        ))),
    }
}

fn parse_max_points(params: &Value) -> Result<usize, ToolError> {
    match params.get("max_points") {
        None | Some(Value::Null) => Ok(DEFAULT_MAX_POINTS),
        Some(Value::Number(n)) => {
            let v = n.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_review.px4_review.err_max_points_finite"))
            })?;
            if !v.is_finite() {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_review.px4_review.err_max_points_finite"
                )));
            }
            let r = v.round();
            let r = if r <= MIN_MAX_POINTS as f64 {
                MIN_MAX_POINTS
            } else if r >= MAX_MAX_POINTS as f64 {
                MAX_MAX_POINTS
            } else {
                r as usize
            };
            Ok(r)
        }
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.px4_review.err_max_points_number"
        ))),
    }
}

fn resolve_window(lf: &LogFile, params: &Value) -> Result<WindowInfo, ToolError> {
    let req_start = parse_time_param(params, "time_start_s")?;
    let req_end = parse_time_param(params, "time_end_s")?;
    if let (Some(s), Some(e)) = (req_start, req_end) {
        if s >= e {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_review.px4_review.err_time_range_order",
                "start" => s,
                "end" => e
            )));
        }
    }
    let Some((ls, le)) = lf.time_range_us() else {
        if req_start.is_some() || req_end.is_some() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_review.px4_review.err_no_timestamps"
            )));
        }
        return Ok(WindowInfo {
            filter: Win {
                start_us: 1,
                end_us: 0,
            },
            report_start_s: 0.0,
            report_end_s: 0.0,
            requested_start: None,
            requested_end: None,
            clipped: false,
            whole: true,
        });
    };
    let log_start_s = ls as f64 / 1e6;
    let log_end_s = le as f64 / 1e6;
    let s_raw = req_start.unwrap_or(log_start_s);
    let e_raw = req_end.unwrap_or(log_end_s);
    if s_raw >= e_raw {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.px4_review.err_range_no_overlap_or_empty",
            "log_start" => format!("{log_start_s:.3}"),
            "log_end" => format!("{log_end_s:.3}")
        )));
    }
    let s_us = to_us(s_raw);
    let e_us = to_us(e_raw);
    if s_us >= e_us {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.px4_review.err_range_too_narrow",
            "start_us" => s_us,
            "end_us" => e_us
        )));
    }
    let cs = s_us.max(ls);
    let ce = e_us.min(le);
    if cs >= ce {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.px4_review.err_range_no_overlap",
            "start" => format!("{s_raw:.3}"),
            "end" => format!("{e_raw:.3}"),
            "log_start" => format!("{log_start_s:.3}"),
            "log_end" => format!("{log_end_s:.3}")
        )));
    }
    let clipped = s_us < ls || e_us > le;
    let whole = cs == ls && ce == le;
    Ok(WindowInfo {
        filter: Win {
            start_us: cs,
            end_us: ce,
        },
        report_start_s: cs as f64 / 1e6,
        report_end_s: ce as f64 / 1e6,
        requested_start: req_start,
        requested_end: req_end,
        clipped,
        whole,
    })
}

// ---------------------------------------------------------------------------
// topic 采集
// ---------------------------------------------------------------------------

struct TopicData<'a> {
    name: &'a str,
    fmt: &'a logparse::Format,
    msgs: Vec<Message>,
}

impl<'a> TopicData<'a> {
    fn len(&self) -> usize {
        self.msgs.len()
    }

    fn times(&self) -> Vec<u64> {
        self.msgs.iter().map(|m| m.time_us).collect()
    }

    fn has(&self, field: &str) -> bool {
        self.fmt.field_index(field).is_some()
    }

    /// 整列原始值（缺失/不可解析为 f64 -> NaN）；字段不存在 -> None。
    fn raw(&self, lf: &LogFile, field: &str) -> Option<Vec<f64>> {
        if !self.has(field) {
            return None;
        }
        Some(
            self.msgs
                .iter()
                .map(|m| {
                    lf.field(m, field)
                        .and_then(|v| v.as_f64())
                        .unwrap_or(f64::NAN)
                })
                .collect(),
        )
    }
}

struct Topics<'a> {
    att: Option<TopicData<'a>>,
    att_sp: Option<TopicData<'a>>,
    lp: Option<TopicData<'a>>,
    lp_sp: Option<TopicData<'a>>,
    batt: Option<TopicData<'a>>,
    motors: Option<TopicData<'a>>,
    outputs: Option<TopicData<'a>>,
    imu: Option<TopicData<'a>>,
    est: Option<TopicData<'a>>,
    sensor: Option<TopicData<'a>>,
    gps: Option<TopicData<'a>>,
    rc: Option<TopicData<'a>>,
    manual: Option<TopicData<'a>>,
    cpu: Option<TopicData<'a>>,
    armed: Option<TopicData<'a>>,
    land: Option<TopicData<'a>>,
    status: Option<TopicData<'a>>,
    commander: Option<TopicData<'a>>,
    fflags: Option<TopicData<'a>>,
}

fn collect_topic<'a>(
    lf: &'a LogFile,
    cands: &[&'static str],
    win: Win,
    ctl: &mut Ctl<'_>,
) -> Result<Option<TopicData<'a>>, ToolError> {
    if win.start_us > win.end_us {
        return Ok(None);
    }
    let mut chosen: Option<(&'a str, &'a logparse::Format)> = None;
    for cand in cands {
        if let Some(fmt) = lf.format_by_name(cand) {
            if lf.count_of_type(fmt.type_id) > 0 {
                chosen = Some((cand, fmt));
                break;
            }
        }
    }
    let Some((name, fmt)) = chosen else {
        return Ok(None);
    };
    let mut msgs = Vec::new();
    for (i, m) in lf.messages.iter().enumerate() {
        if (i & 0x1FFF) == 0 {
            ctl.checkpoint()?;
        }
        if m.type_id == fmt.type_id && m.time_us >= win.start_us && m.time_us <= win.end_us {
            msgs.push(*m);
        }
    }
    if msgs.is_empty() {
        return Ok(None);
    }
    Ok(Some(TopicData { name, fmt, msgs }))
}

impl<'a> Topics<'a> {
    fn collect(lf: &'a LogFile, win: Win, ctl: &mut Ctl<'_>) -> Result<Self, ToolError> {
        let att = collect_topic(lf, C_ATT, win, ctl)?;
        let att_sp = collect_topic(lf, C_ATT_SP, win, ctl)?;
        let lp = collect_topic(lf, C_LP, win, ctl)?;
        let lp_sp = collect_topic(lf, C_LP_SP, win, ctl)?;
        let batt = collect_topic(lf, C_BATT, win, ctl)?;
        let motors = collect_topic(lf, C_MOTORS, win, ctl)?;
        let outputs = collect_topic(lf, C_OUTPUTS, win, ctl)?;
        let imu = collect_topic(lf, C_IMU, win, ctl)?;
        let est = collect_topic(lf, C_EST, win, ctl)?;
        let sensor = collect_topic(lf, C_SENSOR, win, ctl)?;
        let gps = collect_topic(lf, C_GPS, win, ctl)?;
        let rc = collect_topic(lf, C_RC, win, ctl)?;
        let manual = collect_topic(lf, C_MANUAL, win, ctl)?;
        let cpu = collect_topic(lf, C_CPU, win, ctl)?;
        let armed = collect_topic(lf, C_ARMED, win, ctl)?;
        let land = collect_topic(lf, C_LAND, win, ctl)?;
        let status = collect_topic(lf, C_STATUS, win, ctl)?;
        let commander = collect_topic(lf, C_COMMANDER, win, ctl)?;
        let fflags = collect_topic(lf, C_FFLAGS, win, ctl)?;
        Ok(Self {
            att,
            att_sp,
            lp,
            lp_sp,
            batt,
            motors,
            outputs,
            imu,
            est,
            sensor,
            gps,
            rc,
            manual,
            cpu,
            armed,
            land,
            status,
            commander,
            fflags,
        })
    }
}

/// 整列读取并记录是否出现非有限值（用于统一 warning）。
fn raw_checked(lf: &LogFile, td: &TopicData, field: &str, nf: &mut bool) -> Option<Vec<f64>> {
    let v = td.raw(lf, field)?;
    if v.iter().any(|x| !x.is_finite()) {
        *nf = true;
    }
    Some(v)
}

/// 设定值字段别名读取：按名字顺序试第一个存在的字段。
fn sp_raw(lf: &LogFile, td: &TopicData, names: &[&str], nf: &mut bool) -> Option<Vec<f64>> {
    for n in names {
        if td.has(n) {
            return raw_checked(lf, td, n, nf);
        }
    }
    None
}

/// 按字段名中的数字下标排序（如 control[0], control[1], ...）。
fn indexed_fields(fmt: &logparse::Format, prefix: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    for f in &fmt.fields {
        if let Some(rest) = f.name.strip_prefix(prefix) {
            if let Some(idx) = rest.strip_suffix(']').and_then(|s| s.parse::<usize>().ok()) {
                out.push((idx, f.name.clone()));
            }
        }
    }
    out.sort_by_key(|(i, _)| *i);
    out
}

// ---------------------------------------------------------------------------
// 执行器
// ---------------------------------------------------------------------------

struct ActuatorData {
    source: String,
    unit: &'static str,
    labels: Vec<String>,
    t: Vec<u64>,
    chans: Vec<Vec<Option<f64>>>,
    sample_count: usize,
    max_pct: f64,
    mean_pct: f64,
    min_channel_mean_pct: Option<f64>,
    max_channel_mean_pct: Option<f64>,
    imbalance_pct: f64,
    saturation_time_pct: f64,
}

fn actuator_stats(
    source: &str,
    unit: &'static str,
    labels: Vec<String>,
    t: Vec<u64>,
    chans: Vec<Vec<Option<f64>>>,
    n: usize,
) -> ActuatorData {
    if chans.is_empty() {
        return ActuatorData {
            source: source.to_string(),
            unit,
            labels,
            t,
            chans,
            sample_count: n,
            max_pct: 0.0,
            mean_pct: 0.0,
            min_channel_mean_pct: None,
            max_channel_mean_pct: None,
            imbalance_pct: 0.0,
            saturation_time_pct: 0.0,
        };
    }
    let mut max_pct = f64::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut cnt = 0usize;
    let mut ch_means: Vec<f64> = Vec::new();
    for ch in &chans {
        let mut s = 0.0f64;
        let mut c = 0usize;
        for v in ch.iter().flatten() {
            if v.is_finite() {
                s += *v;
                c += 1;
                if *v > max_pct {
                    max_pct = *v;
                }
            }
        }
        sum += s;
        cnt += c;
        if c > 0 {
            ch_means.push(s / c as f64);
        }
    }
    let max_pct_out = if max_pct.is_finite() { max_pct } else { 0.0 };
    let mean_pct = if cnt > 0 { sum / cnt as f64 } else { 0.0 };
    let min_cm = ch_means.iter().copied().reduce(f64::min);
    let max_cm = ch_means.iter().copied().reduce(f64::max);
    let mut ib_sum = 0.0f64;
    let mut ib_n = 0usize;
    let mut sat = 0usize;
    for i in 0..n {
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        let mut has = false;
        let mut is_sat = false;
        for ch in &chans {
            if let Some(Some(v)) = ch.get(i) {
                if v.is_finite() {
                    has = true;
                    if *v < mn {
                        mn = *v;
                    }
                    if *v > mx {
                        mx = *v;
                    }
                    if *v >= 95.0 {
                        is_sat = true;
                    }
                }
            }
        }
        if has {
            ib_sum += mx - mn;
            ib_n += 1;
        }
        if is_sat {
            sat += 1;
        }
    }
    ActuatorData {
        source: source.to_string(),
        unit,
        labels,
        t,
        chans,
        sample_count: n,
        max_pct: max_pct_out,
        mean_pct,
        min_channel_mean_pct: min_cm,
        max_channel_mean_pct: max_cm,
        imbalance_pct: if ib_n > 0 { ib_sum / ib_n as f64 } else { 0.0 },
        saturation_time_pct: if n > 0 {
            sat as f64 / n as f64 * 100.0
        } else {
            0.0
        },
    }
}

fn actuator_analysis(
    lf: &LogFile,
    topics: &Topics,
    nf: &mut bool,
    ctl: &mut Ctl<'_>,
) -> Result<Option<ActuatorData>, ToolError> {
    // 1) actuator_motors（归一化控制量）
    if let Some(motors) = &topics.motors {
        let fields = indexed_fields(motors.fmt, "control[");
        if !fields.is_empty() {
            let n = motors.len();
            let mut cols: Vec<Vec<f64>> = Vec::with_capacity(fields.len());
            for (_, fname) in &fields {
                let col = match raw_checked(lf, motors, fname, nf) {
                    Some(v) => v,
                    None => vec![f64::NAN; n],
                };
                cols.push(col);
            }
            let active: Vec<usize> = (0..fields.len())
                .filter(|&c| cols[c].iter().any(|x| x.is_finite() && x.abs() > 0.001))
                .collect();
            let mut chans: Vec<Vec<Option<f64>>> = Vec::with_capacity(active.len());
            for &c in &active {
                ctl.checkpoint()?;
                let ch: Vec<Option<f64>> = cols[c]
                    .iter()
                    .map(|&x| {
                        if x.is_finite() {
                            let p = x * 100.0;
                            if p.is_finite() { Some(p) } else { None }
                        } else {
                            None
                        }
                    })
                    .collect();
                chans.push(ch);
            }
            let labels: Vec<String> = (1..=chans.len()).map(|i| format!("M{i}")).collect();
            let d = actuator_stats(motors.name, "normalized", labels, motors.times(), chans, n);
            return Ok(Some(d));
        }
    }
    // 2) actuator_outputs（PWM µs 或归一化回退）
    if let Some(out) = &topics.outputs {
        let fields = indexed_fields(out.fmt, "output[");
        if !fields.is_empty() {
            let n = out.len();
            let mut cols: Vec<Vec<f64>> = Vec::with_capacity(fields.len());
            let mut max_raw = f64::NEG_INFINITY;
            for (_, fname) in &fields {
                let col = match raw_checked(lf, out, fname, nf) {
                    Some(v) => v,
                    None => vec![f64::NAN; n],
                };
                for &x in &col {
                    if x.is_finite() && x > max_raw {
                        max_raw = x;
                    }
                }
                cols.push(col);
            }
            if !max_raw.is_finite() {
                return Ok(None);
            }
            let pwm = max_raw > 2.0;
            let noutputs = raw_checked(lf, out, "noutputs", nf);
            let channels = match noutputs.as_ref().and_then(|v| first_finite(v)) {
                Some(x) => {
                    let r = x.round() as i64;
                    r.clamp(0, fields.len() as i64) as usize
                }
                None => (0..fields.len())
                    .filter(|&c| cols[c].iter().any(|x| x.is_finite() && x.abs() > 0.001))
                    .count(),
            };
            let mut chans: Vec<Vec<Option<f64>>> = Vec::with_capacity(channels);
            for col in cols.iter().take(channels) {
                ctl.checkpoint()?;
                let ch: Vec<Option<f64>> = col
                    .iter()
                    .map(|&x| {
                        if !x.is_finite() {
                            return None;
                        }
                        let p = if pwm {
                            ((x - 1000.0) / 10.0).clamp(0.0, 100.0)
                        } else {
                            x * 100.0
                        };
                        if p.is_finite() { Some(p) } else { None }
                    })
                    .collect();
                chans.push(ch);
            }
            let labels: Vec<String> = (1..=channels).map(|i| format!("M{i}")).collect();
            let d = actuator_stats(
                out.name,
                if pwm { "pwm_us" } else { "normalized" },
                labels,
                out.times(),
                chans,
                n,
            );
            return Ok(Some(d));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// 检查严重度（纯函数，便于单测边界）
// ---------------------------------------------------------------------------

fn attitude_severity(rms_deg: f64, max_deg: f64) -> &'static str {
    if rms_deg <= 2.0 && max_deg <= 10.0 {
        "ok"
    } else if rms_deg <= 5.0 && max_deg <= 25.0 {
        "warn"
    } else {
        "error"
    }
}

fn battery_severity(min_cell: Option<f64>, remaining_min: Option<f64>) -> &'static str {
    let mut sev = 0u8;
    if let Some(v) = min_cell {
        if v < 3.2 {
            sev = sev.max(2);
        } else if v < 3.5 {
            sev = sev.max(1);
        }
    }
    if let Some(r) = remaining_min {
        if r < 10.0 {
            sev = sev.max(2);
        } else if r < 20.0 {
            sev = sev.max(1);
        }
    }
    match sev {
        0 => "ok",
        1 => "warn",
        _ => "error",
    }
}

fn vibration_severity(
    accel_clip: Option<f64>,
    gyro_clip: Option<f64>,
    accel_metric: Option<f64>,
    vibe: Option<f64>,
) -> &'static str {
    if accel_clip.unwrap_or(0.0) > 0.0 || gyro_clip.unwrap_or(0.0) > 0.0 {
        return "warn";
    }
    if accel_metric.is_some_and(|x| x > 30.0) || vibe.is_some_and(|x| x > 30.0) {
        return "warn";
    }
    "ok"
}

fn actuator_severity(saturation_time_pct: f64, imbalance_pct: f64) -> &'static str {
    if saturation_time_pct >= 20.0 || imbalance_pct >= 30.0 {
        "error"
    } else if saturation_time_pct >= 5.0 || imbalance_pct >= 15.0 {
        "warn"
    } else {
        "ok"
    }
}

fn ekf_severity(max_ratio: Option<f64>) -> &'static str {
    match max_ratio {
        Some(m) if m > 5.0 => "error",
        Some(m) if m > 1.0 => "warn",
        _ => "ok",
    }
}

fn gps_severity(has_3d_fix: bool, min_sats: Option<f64>, max_eph_m: Option<f64>) -> &'static str {
    if !has_3d_fix || min_sats.is_some_and(|x| x < 6.0) || max_eph_m.is_some_and(|x| x > 5.0) {
        "warn"
    } else {
        "ok"
    }
}

fn cpu_severity(max_load_pct: Option<f64>) -> &'static str {
    match max_load_pct {
        Some(m) if m >= 95.0 => "error",
        Some(m) if m >= 80.0 => "warn",
        _ => "ok",
    }
}

fn text_event_severity(text_total: u64, errors: u64, warnings: u64) -> &'static str {
    if text_total == 0 {
        "info"
    } else if errors > 0 {
        "warn"
    } else if warnings > 0 {
        "info"
    } else {
        "ok"
    }
}

// ---------------------------------------------------------------------------
// 模式
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModeKind {
    Commander,
    NavNew,
    NavOld,
}

fn mode_name(kind: ModeKind, code: i64) -> String {
    let name = match kind {
        ModeKind::Commander => match code {
            0 => "MANUAL",
            1 => "ALTCTL",
            2 => "POSCTL",
            3 => "MISSION",
            4 => "LOITER",
            5 => "RTL",
            6 => "ACRO",
            7 => "OFFBOARD",
            8 => "STAB",
            9 => "RATTITUDE",
            10 => "AUTO_TAKEOFF",
            11 => "AUTO_LAND",
            12 => "FOLLOW",
            13 => "PRECLAND",
            14 => "ORBIT",
            15 => "VTOL_TAKEOFF",
            _ => return format!("mode {code}"),
        },
        ModeKind::NavNew => match code {
            0 => "MANUAL",
            1 => "ALTCTL",
            2 => "POSCTL",
            3 => "AUTO_MISSION",
            4 => "AUTO_LOITER",
            5 => "AUTO_RTL",
            6 => "POSITION_SLOW",
            10 => "ACRO",
            12 => "DESCEND",
            13 => "TERMINATION",
            14 => "OFFBOARD",
            15 => "STAB",
            17 => "AUTO_TAKEOFF",
            18 => "AUTO_LAND",
            19 => "AUTO_FOLLOW_TARGET",
            20 => "AUTO_PRECLAND",
            21 => "ORBIT",
            22 => "AUTO_VTOL_TAKEOFF",
            23..=30 => return format!("EXTERNAL{}", code - 22),
            _ => return format!("mode {code}"),
        },
        ModeKind::NavOld => match code {
            0 => "MANUAL",
            1 => "ALTCTL",
            2 => "POSCTL",
            3 => "AUTO_MISSION",
            4 => "AUTO_LOITER",
            5 => "AUTO_RTL",
            6 => "ACRO",
            7 => "DESCEND",
            8 => "TERMINATION",
            9 => "OFFBOARD",
            10 => "STAB",
            11 => "AUTO_TAKEOFF",
            12 => "AUTO_LAND",
            13 => "AUTO_FOLLOW_TARGET",
            14 => "AUTO_PRECLAND",
            15 => "ORBIT",
            16 => "AUTO_VTOL_TAKEOFF",
            17..=24 => return format!("EXTERNAL{}", code - 16),
            _ => return format!("mode {code}"),
        },
    };
    name.to_string()
}

#[derive(Debug)]
struct AttitudeSummary {
    rms: f64,
    max: f64,
    pairs: usize,
    armed: bool,
}

fn fopt(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

fn ostr(v: Option<f64>, prec: usize) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:.prec$}"),
        _ => "—".to_string(),
    }
}

fn check_obj(id: &str, title: &str, severity: &str, message: String, detail: String) -> Value {
    json!({
        "id": id,
        "title": title,
        "severity": severity,
        "message": message,
        "detail": detail,
    })
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.err.params_must_be_object"
        )));
    }
    let empty = json!({});
    let params = if params.is_null() { &empty } else { params };

    ctl.report(
        &i18n::tr!("be.lt_review.px4_review.stage_validate_params_window"),
        2.0,
    );
    ctl.checkpoint()?;
    let winfo = resolve_window(log, params)?;
    let max_points = parse_max_points(params)?;
    let ws = winfo.filter.start_us;
    let we = winfo.filter.end_us;
    let report_start_s = winfo.report_start_s;
    let report_end_s = winfo.report_end_s;
    let duration_s = (report_end_s - report_start_s).max(0.0);

    ctl.report(&i18n::tr!("be.lt_review.px4_review.stage_read_window"), 8.0);
    ctl.checkpoint()?;
    let topics = Topics::collect(log, winfo.filter, ctl)?;

    ctl.report(
        &i18n::tr!("be.lt_review.px4_review.stage_summarize_stats"),
        22.0,
    );
    ctl.checkpoint()?;

    let mut nf = false; // 是否遇到非有限值（统一 warning）
    let mut warnings: Vec<String> = Vec::new();

    // ---------------- armed / flight（ZOH） ----------------
    let mut armed_intervals: Vec<(u64, u64)> = Vec::new();
    let mut armed_s: Option<f64> = None;
    let mut armed_src = "";
    if let Some(td) = &topics.armed {
        if let Some(v) = raw_checked(log, td, "armed", &mut nf) {
            let active: Vec<bool> = v.iter().map(|x| x.is_finite() && *x != 0.0).collect();
            armed_intervals = zoh_intervals(&td.times(), &active, we);
            armed_s = Some(intervals_us(&armed_intervals) as f64 / 1e6);
            armed_src = "actuator_armed.armed";
        }
    }
    if armed_s.is_none() {
        if let Some(td) = &topics.status {
            if let Some(v) = raw_checked(log, td, "arming_state", &mut nf) {
                let active: Vec<bool> = v
                    .iter()
                    .map(|x| x.is_finite() && (*x - 2.0).abs() < 0.5)
                    .collect();
                armed_intervals = zoh_intervals(&td.times(), &active, we);
                armed_s = Some(intervals_us(&armed_intervals) as f64 / 1e6);
                armed_src = "vehicle_status.arming_state";
            }
        }
    }
    let mut flight_s: Option<f64> = None;
    if let Some(td) = &topics.land {
        if let Some(v) = raw_checked(log, td, "landed", &mut nf) {
            let active: Vec<bool> = v.iter().map(|x| x.is_finite() && *x < 0.5).collect();
            let iv = zoh_intervals(&td.times(), &active, we);
            flight_s = Some(intervals_us(&iv) as f64 / 1e6);
        }
    }

    // ---------------- 位置/高度/速度 ----------------
    let mut altitude_source: Option<&str> = None;
    let mut max_alt: Option<f64> = None;
    let mut min_alt: Option<f64> = None;
    let mut max_climb: Option<f64> = None;
    let mut max_sink: Option<f64> = None;
    let mut max_hspeed: Option<f64> = None;
    let mut distance: Option<f64> = None;
    if let Some(lp) = &topics.lp {
        altitude_source = Some("vehicle_local_position");
        let z = raw_checked(log, lp, "z", &mut nf);
        if let Some(z) = &z {
            let alt: Vec<f64> = z.iter().map(|x| -x).collect();
            max_alt = max_f(&alt);
            min_alt = min_f(&alt);
        }
        let vz = raw_checked(log, lp, "vz", &mut nf);
        if let Some(vz) = &vz {
            let climb: Vec<f64> = vz.iter().map(|x| -x).collect();
            max_climb = max_f(&climb);
            max_sink = max_f(vz);
        }
        let vx = raw_checked(log, lp, "vx", &mut nf);
        let vy = raw_checked(log, lp, "vy", &mut nf);
        if let (Some(vx), Some(vy)) = (&vx, &vy) {
            let mut sp: Vec<f64> = Vec::with_capacity(lp.len());
            for i in 0..lp.len() {
                sp.push(if vx[i].is_finite() && vy[i].is_finite() {
                    (vx[i] * vx[i] + vy[i] * vy[i]).sqrt()
                } else {
                    f64::NAN
                });
            }
            max_hspeed = max_f(&sp);
        }
        let x = raw_checked(log, lp, "x", &mut nf);
        let y = raw_checked(log, lp, "y", &mut nf);
        if let (Some(x), Some(y)) = (&x, &y) {
            let mut prev: Option<(f64, f64)> = None;
            let mut d = 0.0f64;
            let mut any = false;
            for i in 0..lp.len() {
                if x[i].is_finite() && y[i].is_finite() {
                    if let Some((px, py)) = prev {
                        d += (x[i] - px).hypot(y[i] - py);
                    }
                    prev = Some((x[i], y[i]));
                    any = true;
                }
            }
            if any && d.is_finite() {
                distance = Some(d);
            }
        }
    }

    // ---------------- 姿态欧拉角与设定 ----------------
    let mut att_e: Option<Vec<Option<[f64; 3]>>> = None;
    if let Some(att) = &topics.att {
        let names = [
            String::from("q[0]"),
            String::from("q[1]"),
            String::from("q[2]"),
            String::from("q[3]"),
        ];
        let cols: Vec<Option<Vec<f64>>> = names.iter().map(|n| att.raw(log, n)).collect();
        let mut out: Vec<Option<[f64; 3]>> = Vec::with_capacity(att.len());
        for i in 0..att.len() {
            let mut q = [0.0f64; 4];
            let mut ok = true;
            for k in 0..4 {
                match cols[k].as_ref().and_then(|c| c.get(i)).copied() {
                    Some(x) if x.is_finite() => q[k] = x,
                    Some(_) => {
                        nf = true;
                        ok = false;
                        break;
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            out.push(if ok {
                quat_to_euler_deg(q[0], q[1], q[2], q[3])
            } else {
                None
            });
        }
        att_e = Some(out);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SpMode {
        Quat,
        Euler,
    }
    let mut sp_mode: Option<SpMode> = None;
    let mut sp_e: Option<Vec<Option<[f64; 3]>>> = None;
    if let Some(sp) = &topics.att_sp {
        let qnames = [
            String::from("q_d[0]"),
            String::from("q_d[1]"),
            String::from("q_d[2]"),
            String::from("q_d[3]"),
        ];
        if qnames.iter().all(|n| sp.has(n)) {
            sp_mode = Some(SpMode::Quat);
            let cols: Vec<Option<Vec<f64>>> = qnames.iter().map(|n| sp.raw(log, n)).collect();
            let mut out: Vec<Option<[f64; 3]>> = Vec::with_capacity(sp.len());
            for i in 0..sp.len() {
                let mut q = [0.0f64; 4];
                let mut ok = true;
                for k in 0..4 {
                    match cols[k].as_ref().and_then(|c| c.get(i)).copied() {
                        Some(x) if x.is_finite() => q[k] = x,
                        Some(_) => {
                            nf = true;
                            ok = false;
                            break;
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                out.push(if ok {
                    quat_to_euler_deg(q[0], q[1], q[2], q[3])
                } else {
                    None
                });
            }
            sp_e = Some(out);
        } else if sp.has("roll_body") && sp.has("pitch_body") && sp.has("yaw_body") {
            sp_mode = Some(SpMode::Euler);
            let r = raw_checked(log, sp, "roll_body", &mut nf);
            let p = raw_checked(log, sp, "pitch_body", &mut nf);
            let y = raw_checked(log, sp, "yaw_body", &mut nf);
            if let (Some(r), Some(p), Some(y)) = (&r, &p, &y) {
                let mut out: Vec<Option<[f64; 3]>> = Vec::with_capacity(sp.len());
                for i in 0..sp.len() {
                    if r[i].is_finite() && p[i].is_finite() && y[i].is_finite() {
                        out.push(Some([
                            r[i].to_degrees(),
                            p[i].to_degrees(),
                            y[i].to_degrees(),
                        ]));
                    } else {
                        out.push(None);
                    }
                }
                sp_e = Some(out);
            }
        }
    }

    // ---------------- 姿态跟踪（检查用全分辨率配对） ----------------
    let mut att_check: Option<AttitudeSummary> = None;
    let mut att_pairs_total: usize = 0;
    if let (Some(att), Some(sp), Some(ae), Some(se)) = (&topics.att, &topics.att_sp, &att_e, &sp_e)
    {
        let att_times = att.times();
        let sp_times = sp.times();
        let mut all: Vec<(usize, f64, f64)> = Vec::new();
        for (i, ev) in ae.iter().enumerate() {
            let Some(e) = ev else { continue };
            let Some(j) = nearest_idx(&sp_times, att_times[i], ALIGN_TOL_US) else {
                continue;
            };
            let Some(s) = se.get(j).copied().flatten() else {
                continue;
            };
            all.push((i, wrap180(e[0] - s[0]), wrap180(e[1] - s[1])));
        }
        att_pairs_total = all.len();
        let armed_pairs: Vec<(f64, f64)> = all
            .iter()
            .filter(|(i, _, _)| in_intervals(&armed_intervals, att_times[*i]))
            .map(|(_, r, p)| (*r, *p))
            .collect();
        let use_armed = !armed_intervals.is_empty() && armed_pairs.len() >= 10;
        let chosen: Vec<(f64, f64)> = if use_armed {
            armed_pairs
        } else {
            all.iter().map(|(_, r, p)| (*r, *p)).collect()
        };
        if chosen.len() >= 10 {
            let n = chosen.len() as f64;
            let ms: f64 = chosen
                .iter()
                .map(|(r, p)| (r * r + p * p) / 2.0)
                .sum::<f64>()
                / n;
            let rms = ms.sqrt();
            let mx = chosen
                .iter()
                .map(|(r, p)| r.abs().max(p.abs()))
                .fold(0.0f64, f64::max);
            if rms.is_finite() && mx.is_finite() {
                att_check = Some(AttitudeSummary {
                    rms,
                    max: mx,
                    pairs: chosen.len(),
                    armed: use_armed,
                });
            }
        }
    }

    // ---------------- battery ----------------
    let mut battery_json = Value::Null;
    let mut batt_cells_zero = false;
    if let Some(b) = &topics.batt {
        let n = b.len();
        let v = raw_checked(log, b, "voltage_v", &mut nf);
        let c = raw_checked(log, b, "current_a", &mut nf);
        let min_v = v.as_ref().and_then(|x| min_f(x));
        let max_v = v.as_ref().and_then(|x| max_f(x));
        let max_c = c.as_ref().and_then(|x| max_f(x));
        let mean_c = c.as_ref().and_then(|x| mean_f(x));
        let max_power = match (&v, &c) {
            (Some(vv), Some(cc)) => {
                let mut m: Option<f64> = None;
                for i in 0..n {
                    let (a, b2) = (vv[i], cc[i]);
                    if a.is_finite() && b2.is_finite() {
                        let p = a * b2;
                        if p.is_finite() && m.is_none_or(|cur| p > cur) {
                            m = Some(p);
                        }
                    }
                }
                m
            }
            _ => None,
        };
        let discharged = raw_checked(log, b, "discharged_mah", &mut nf);
        let consumed = discharged
            .as_ref()
            .and_then(|d| match (min_f(d), max_f(d)) {
                (Some(lo), Some(hi)) => Some(hi - lo),
                _ => None,
            });
        let remaining = raw_checked(log, b, "remaining", &mut nf);
        let rem_vals: Option<Vec<f64>> = remaining
            .as_ref()
            .map(|r| r.iter().map(|x| x * 100.0).collect());
        let rem_start = rem_vals
            .as_ref()
            .and_then(|r| r.iter().copied().find(|x| x.is_finite()));
        let rem_min = rem_vals.as_ref().and_then(|r| min_f(r));
        let cell_fields: Vec<String> = b
            .fmt
            .fields
            .iter()
            .map(|f| f.name.clone())
            .filter(|nm| nm.starts_with("voltage_cell_v["))
            .collect();
        let (cells, min_cell_v): (Option<u64>, Option<f64>) = if cell_fields.is_empty() {
            (None, None)
        } else {
            let mut active_cells = 0u64;
            let mut mn: Option<f64> = None;
            for f in &cell_fields {
                if let Some(col) = raw_checked(log, b, f, &mut nf) {
                    if let Some(mx) = max_f(&col) {
                        if mx > 0.5 {
                            active_cells += 1;
                            if let Some(lo) = min_f(&col) {
                                mn = Some(mn.map_or(lo, |cur| cur.min(lo)));
                            }
                        }
                    }
                }
            }
            (Some(active_cells), mn)
        };
        if cells == Some(0) {
            batt_cells_zero = true;
        }
        let delta = raw_checked(log, b, "max_cell_voltage_delta", &mut nf).and_then(|d| max_f(&d));
        battery_json = json!({
            "min_voltage_v": jnum(min_v),
            "max_voltage_v": jnum(max_v),
            "min_cell_voltage_v": jnum(min_cell_v),
            "cells": cells,
            "max_cell_delta_v": jnum(delta),
            "max_current_a": jnum(max_c),
            "mean_current_a": jnum(mean_c),
            "max_power_w": jnum(max_power),
            "consumed_mah": jnum(consumed),
            "remaining_start_pct": jnum(rem_start),
            "remaining_min_pct": jnum(rem_min),
            "sample_count": n,
        });
    }

    // ---------------- actuators ----------------
    let actuator = actuator_analysis(log, &topics, &mut nf, ctl)?;
    let actuator_json = match &actuator {
        Some(d) => json!({
            "source": d.source,
            "unit": d.unit,
            "channels": d.chans.len(),
            "max_pct": jnum(Some(d.max_pct)),
            "mean_pct": jnum(Some(d.mean_pct)),
            "min_channel_mean_pct": jnum(d.min_channel_mean_pct),
            "max_channel_mean_pct": jnum(d.max_channel_mean_pct),
            "imbalance_pct": jnum(Some(d.imbalance_pct)),
            "saturation_time_pct": jnum(Some(d.saturation_time_pct)),
            "sample_count": d.sample_count,
        }),
        None => Value::Null,
    };

    // ---------------- vibration ----------------
    let imu_present = topics.imu.is_some();
    let sensor_present = topics.sensor.is_some();
    let est_has_vibe = topics
        .est
        .as_ref()
        .is_some_and(|e| e.fmt.fields.iter().any(|f| f.name.starts_with("vibe[")));
    let mut accel_clip_total: Option<f64> = None;
    let mut gyro_clip_total: Option<f64> = None;
    let mut accel_vm: Option<f64> = None;
    let mut gyro_vm: Option<f64> = None;
    if let Some(imu) = &topics.imu {
        let mut sum = 0.0f64;
        let mut present = false;
        for ax in 0..3 {
            let f = format!("accel_clipping[{ax}]");
            if imu.has(&f) {
                present = true;
                if let Some(m) = raw_checked(log, imu, &f, &mut nf).and_then(|v| max_f(&v)) {
                    sum += m;
                }
            }
        }
        if present {
            accel_clip_total = Some(sum);
        }
        let mut sum = 0.0f64;
        let mut present = false;
        for ax in 0..3 {
            let f = format!("gyro_clipping[{ax}]");
            if imu.has(&f) {
                present = true;
                if let Some(m) = raw_checked(log, imu, &f, &mut nf).and_then(|v| max_f(&v)) {
                    sum += m;
                }
            }
        }
        if present {
            gyro_clip_total = Some(sum);
        }
        accel_vm = raw_checked(log, imu, "accel_vibration_metric", &mut nf).and_then(|v| max_f(&v));
        gyro_vm = raw_checked(log, imu, "gyro_vibration_metric", &mut nf).and_then(|v| max_f(&v));
    }
    let vibe_max: Option<f64> = topics.est.as_ref().and_then(|est| {
        let fields: Vec<String> = est
            .fmt
            .fields
            .iter()
            .map(|f| f.name.clone())
            .filter(|n| n.starts_with("vibe["))
            .collect();
        if fields.is_empty() {
            return None;
        }
        let mut m: Option<f64> = None;
        for f in &fields {
            if let Some(x) = raw_checked(log, est, f, &mut nf).and_then(|v| max_f(&v)) {
                m = Some(m.map_or(x, |cur: f64| cur.max(x)));
            }
        }
        m
    });
    let mut accel_rms: Option<f64> = None;
    let mut accel_max: Option<f64> = None;
    let mut gyro_max: Option<f64> = None;
    if let Some(sc) = &topics.sensor {
        let ax = raw_checked(log, sc, "accelerometer_m_s2[0]", &mut nf);
        let ay = raw_checked(log, sc, "accelerometer_m_s2[1]", &mut nf);
        let az = raw_checked(log, sc, "accelerometer_m_s2[2]", &mut nf);
        if let (Some(ax), Some(ay), Some(az)) = (&ax, &ay, &az) {
            let mut s2 = 0.0f64;
            let mut cnt = 0usize;
            let mut mx = 0.0f64;
            let mut any = false;
            for i in 0..sc.len() {
                let (x, y, z) = (ax[i], ay[i], az[i]);
                if x.is_finite() && y.is_finite() && z.is_finite() {
                    let mag = (x * x + y * y + z * z).sqrt();
                    if mag.is_finite() {
                        s2 += mag * mag;
                        cnt += 1;
                        if !any || mag > mx {
                            mx = mag;
                            any = true;
                        }
                    }
                }
            }
            if cnt > 0 {
                let r = (s2 / cnt as f64).sqrt();
                if r.is_finite() {
                    accel_rms = Some(r);
                }
                accel_max = Some(mx);
            }
        }
        let gx = raw_checked(log, sc, "gyro_rad[0]", &mut nf);
        let gy = raw_checked(log, sc, "gyro_rad[1]", &mut nf);
        let gz = raw_checked(log, sc, "gyro_rad[2]", &mut nf);
        if let (Some(gx), Some(gy), Some(gz)) = (&gx, &gy, &gz) {
            let mut mx = 0.0f64;
            let mut any = false;
            for i in 0..sc.len() {
                let (x, y, z) = (gx[i], gy[i], gz[i]);
                if x.is_finite() && y.is_finite() && z.is_finite() {
                    let mag = (x * x + y * y + z * z).sqrt();
                    if mag.is_finite() && (!any || mag > mx) {
                        mx = mag;
                        any = true;
                    }
                }
            }
            if any {
                gyro_max = Some(mx);
            }
        }
    }
    let vib_src: Option<&str> = if let Some(imu) = &topics.imu {
        Some(imu.name)
    } else if est_has_vibe {
        topics.est.as_ref().map(|e| e.name)
    } else if accel_rms.is_some() || accel_max.is_some() || gyro_max.is_some() {
        topics.sensor.as_ref().map(|s| s.name)
    } else {
        None
    };
    let mut vibration_json = Value::Null;
    if let Some(src) = vib_src {
        let imu_based = topics.imu.as_ref().is_some_and(|i| i.name == src);
        let has_clip = accel_clip_total.is_some() || gyro_clip_total.is_some();
        vibration_json = json!({
            "source": src,
            "accel_clip_total": if imu_based { jint_opt(accel_clip_total) } else { Value::Null },
            "gyro_clip_total": if imu_based { jint_opt(gyro_clip_total) } else { Value::Null },
            "accel_vibration_metric_max": if imu_based { jnum(accel_vm) } else { Value::Null },
            "gyro_vibration_metric_max": if imu_based { jnum(gyro_vm) } else { Value::Null },
            "vibe_max": jnum(vibe_max),
            "accel_rms_mps2": jnum(accel_rms),
            "accel_max_mps2": jnum(accel_max),
            "gyro_max_rads": jnum(gyro_max),
        });
        let _ = has_clip;
    }

    // ---------------- EKF ----------------
    let mut ekf_json = Value::Null;
    if let Some(est) = &topics.est {
        let mut ratios = Map::new();
        let mut max_ratio: Option<f64> = None;
        let mut max_field: Option<&'static str> = None;
        let mut over: Vec<String> = Vec::new();
        let cols: Vec<Option<Vec<f64>>> = EKF_FIELDS
            .iter()
            .map(|(_, f)| raw_checked(log, est, f, &mut nf))
            .collect();
        for (k, (short, _)) in EKF_FIELDS.iter().enumerate() {
            if let Some(col) = &cols[k] {
                if let Some(m) = max_f(col) {
                    ratios.insert((*short).to_string(), jnum(Some(m)));
                    if max_ratio.is_none_or(|cur| m > cur) {
                        max_ratio = Some(m);
                        max_field = Some(*short);
                    }
                    if m > 1.0 {
                        over.push((*short).to_string());
                    }
                } else {
                    ratios.insert((*short).to_string(), Value::Null);
                }
            } else {
                ratios.insert((*short).to_string(), Value::Null);
            }
        }
        let mut nonfinite_samples = 0usize;
        for i in 0..est.len() {
            let mut bad = false;
            for col in cols.iter().flatten() {
                if col.get(i).is_some_and(|x| !x.is_finite()) {
                    bad = true;
                    break;
                }
            }
            if bad {
                nonfinite_samples += 1;
            }
        }
        ekf_json = json!({
            "source": est.name,
            "ratios": Value::Object(ratios),
            "max_ratio": jnum(max_ratio),
            "max_ratio_field": max_field,
            "over_one_fields": over,
            "non_finite_samples": nonfinite_samples,
        });
    }

    // ---------------- GPS ----------------
    let mut gps_json = Value::Null;
    if let Some(gps) = &topics.gps {
        let sats = raw_checked(log, gps, "satellites_used", &mut nf);
        let min_sats = sats.as_ref().and_then(|v| min_f(v));
        let max_sats = sats.as_ref().and_then(|v| max_f(v));
        let mean_sats = sats.as_ref().and_then(|v| mean_f(v));
        let eph = raw_checked(log, gps, "eph", &mut nf);
        let max_eph = eph.as_ref().and_then(|v| max_f(v));
        let epv = raw_checked(log, gps, "epv", &mut nf);
        let max_epv = epv.as_ref().and_then(|v| max_f(v));
        let ft = raw_checked(log, gps, "fix_type", &mut nf);
        let fix_types: Vec<i64> = ft
            .as_ref()
            .map(|v| {
                let mut s: Vec<i64> = v
                    .iter()
                    .filter(|x| x.is_finite())
                    .map(|x| *x as i64)
                    .collect();
                s.sort_unstable();
                s.dedup();
                s
            })
            .unwrap_or_default();
        let has_3d = fix_types.iter().any(|&x| x >= 3);
        gps_json = json!({
            "source": gps.name,
            "min_sats": jnum(min_sats),
            "max_sats": jnum(max_sats),
            "mean_sats": jnum(mean_sats),
            "max_eph_m": jnum(max_eph),
            "max_epv_m": jnum(max_epv),
            "fix_types": fix_types,
            "has_3d_fix": has_3d,
            "sample_count": gps.len(),
        });
    }

    // ---------------- RC ----------------
    let mut rc_json = Value::Null;
    let rc_value_count = topics
        .rc
        .as_ref()
        .map(|rc| indexed_fields(rc.fmt, "values[").len())
        .unwrap_or(0);
    if let Some(rc) = &topics.rc {
        let cc_raw = raw_checked(log, rc, "channel_count", &mut nf);
        let channel_count: usize = match cc_raw.as_ref().and_then(|v| max_f(v)) {
            Some(x) => x.round().max(0.0) as usize,
            None => rc_value_count,
        };
        let rssi = raw_checked(log, rc, "rssi", &mut nf);
        let rssi_min = rssi.as_ref().and_then(|v| min_f(v));
        let rssi_max = rssi.as_ref().and_then(|v| max_f(v));
        let mut lost = false;
        for f in ["rc_lost", "rc_failsafe"] {
            if let Some(v) = raw_checked(log, rc, f, &mut nf) {
                if v.iter().any(|x| x.is_finite() && *x != 0.0) {
                    lost = true;
                }
            }
        }
        rc_json = json!({
            "source": rc.name,
            "channel_count": channel_count,
            "rssi_min": jnum(rssi_min),
            "rssi_max": jnum(rssi_max),
            "rc_lost_any": lost,
            "sample_count": rc.len(),
        });
    } else if let Some(mc) = &topics.manual {
        rc_json = json!({
            "source": mc.name,
            "channel_count": 4,
            "rssi_min": Value::Null,
            "rssi_max": Value::Null,
            "rc_lost_any": false,
            "sample_count": mc.len(),
        });
    }

    // ---------------- CPU ----------------
    let mut cpu_json = Value::Null;
    if let Some(cpu) = &topics.cpu {
        let load = raw_checked(log, cpu, "load", &mut nf);
        let ram = raw_checked(log, cpu, "ram_usage", &mut nf);
        let max_load = load.as_ref().and_then(|v| max_f(v)).map(|x| x * 100.0);
        let mean_load = load.as_ref().and_then(|v| mean_f(v)).map(|x| x * 100.0);
        let max_ram = ram.as_ref().and_then(|v| max_f(v)).map(|x| x * 100.0);
        cpu_json = json!({
            "max_load_pct": jnum(max_load),
            "mean_load_pct": jnum(mean_load),
            "max_ram_pct": jnum(max_ram),
            "sample_count": cpu.len(),
        });
    }

    // ---------------- events（文本 + failsafe） ----------------
    let win_text: Vec<&logparse::TextEvent> = if ws <= we {
        log.text
            .iter()
            .filter(|e| e.time_us >= ws && e.time_us <= we)
            .collect()
    } else {
        Vec::new()
    };
    let text_total = win_text.len();
    let text_errors = win_text
        .iter()
        .filter(|e| e.level == EventLevel::Error)
        .count();
    let text_warnings = win_text
        .iter()
        .filter(|e| e.level == EventLevel::Warn)
        .count();

    let mut fs_value: Option<bool> = None;
    let mut fs_time_us: Option<u64> = None;
    let first_active = |topic: &TopicData<'_>, values: &[f64]| {
        topic
            .msgs
            .iter()
            .zip(values)
            .filter(|(msg, value)| msg.time_us > 0 && value.is_finite() && **value != 0.0)
            .map(|(msg, _)| msg.time_us)
            .min()
    };
    let mut fs_detail = i18n::tr!("be.lt_review.px4_review.failsafe_no_data");
    if let Some(st) = &topics.status {
        if let Some(v) = raw_checked(log, st, "failsafe", &mut nf) {
            let mut any = v.iter().any(|x| x.is_finite() && *x != 0.0);
            fs_time_us = first_active(st, &v);
            if st.has("failsafe_and_user_took_over") {
                if let Some(t) = raw_checked(log, st, "failsafe_and_user_took_over", &mut nf) {
                    fs_time_us = fs_time_us.into_iter().chain(first_active(st, &t)).min();
                    if t.iter().any(|x| x.is_finite() && *x != 0.0) {
                        any = true;
                    }
                }
            }
            fs_value = Some(any);
            fs_detail = if any {
                i18n::tr!("be.lt_review.px4_review.failsafe_nonzero_samples")
            } else {
                i18n::tr!("be.lt_review.px4_review.failsafe_all_zero")
            };
        }
    }
    if fs_value.is_none() {
        if let Some(ff) = &topics.fflags {
            const FS_SKIP: [&str; 6] = [
                "auto_mission_missing",
                "offboard_control_signal_lost",
                "global_position_invalid",
                "global_position_invalid_relaxed",
                "home_position_invalid",
                "home_position_invalid_relaxed",
            ];
            let mut names: Vec<String> = Vec::new();
            for f in &ff.fmt.fields {
                let nm = &f.name;
                if nm == "timestamp"
                    || nm.starts_with("mode_req_")
                    || FS_SKIP.contains(&nm.as_str())
                {
                    continue;
                }
                names.push(nm.clone());
            }
            let mut triggered: Vec<String> = Vec::new();
            for nm in &names {
                if let Some(v) = raw_checked(log, ff, nm, &mut nf) {
                    if v.iter().any(|x| x.is_finite() && *x != 0.0) {
                        triggered.push(nm.clone());
                        fs_time_us = fs_time_us.into_iter().chain(first_active(ff, &v)).min();
                    }
                }
            }
            fs_value = Some(!triggered.is_empty());
            fs_detail = if triggered.is_empty() {
                i18n::tr!("be.lt_review.px4_review.failsafe_fallback_none")
            } else {
                i18n::tr!(
                    "be.lt_review.px4_review.failsafe_fallback_triggered",
                    "fields" => triggered.join(", ")
                )
            };
        }
    }

    let events_summary = json!({
        "text_total": text_total,
        "text_errors": text_errors,
        "text_warnings": text_warnings,
        "failsafe_triggered": fs_value,
    });

    // events.text：error>warn>info 优先取 50，再按时间升序
    let mut ranked: Vec<(u8, usize)> = win_text
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let p = match e.level {
                EventLevel::Error => 0u8,
                EventLevel::Warn => 1,
                EventLevel::Info => 2,
            };
            (p, i)
        })
        .collect();
    ranked.sort_by_key(|&(p, i)| (p, i));
    let mut chosen_text: Vec<usize> = ranked.into_iter().take(50).map(|(_, i)| i).collect();
    chosen_text.sort_unstable_by_key(|&i| (win_text[i].time_us, i));
    let events_text: Vec<Value> = chosen_text
        .iter()
        .map(|&i| {
            let e = win_text[i];
            json!({
                "t_s": e.time_us as f64 / 1e6,
                "level": e.level.as_str(),
                "message": e.text,
            })
        })
        .collect();
    let events_json = json!({ "text": events_text, "failsafe_time_us": fs_time_us });

    // ---------------- modes ----------------
    let mut mode_kind: Option<ModeKind> = None;
    let mut mode_times: Vec<u64> = Vec::new();
    let mut mode_codes: Vec<f64> = Vec::new();
    let mut mode_from_commander = false;
    if let Some(cmd) = &topics.commander {
        if let Some(v) = raw_checked(log, cmd, "main_state", &mut nf) {
            mode_times = cmd.times();
            mode_codes = v;
            mode_kind = Some(ModeKind::Commander);
            mode_from_commander = true;
        }
    }
    if mode_kind.is_none() {
        if let Some(st) = &topics.status {
            if let Some(v) = raw_checked(log, st, "nav_state", &mut nf) {
                mode_times = st.times();
                mode_codes = v;
                mode_kind = Some(if st.has("nav_state_timestamp") {
                    ModeKind::NavNew
                } else {
                    ModeKind::NavOld
                });
            }
        }
    }
    let mut modes: Vec<Value> = Vec::new();
    let mut mode_names: Vec<String> = Vec::new();
    if let Some(kind) = mode_kind {
        let mut segs: Vec<(i64, u64, u64)> = Vec::new();
        let mut cur: Option<(i64, u64)> = None;
        for i in 0..mode_codes.len() {
            let c = mode_codes[i];
            if !c.is_finite() {
                continue;
            }
            let code = c.trunc() as i64;
            let t = mode_times[i];
            if let Some((cc, s)) = cur {
                if cc != code {
                    if t > s {
                        segs.push((cc, s, t));
                    }
                    cur = Some((code, t));
                }
            } else {
                cur = Some((code, t));
            }
        }
        if let Some((cc, s)) = cur {
            if we > s {
                segs.push((cc, s, we));
            }
        }
        for (code, s, e) in segs {
            let nm = mode_name(kind, code);
            modes.push(json!({
                "name": nm.clone(),
                "code": code,
                "start_s": s as f64 / 1e6,
                "end_s": e as f64 / 1e6,
                "duration_s": (e - s) as f64 / 1e6,
            }));
            mode_names.push(nm);
        }
    }
    let mode_count = modes.len();

    // ---------------- summary ----------------
    let summary = json!({
        "duration_s": duration_s,
        "armed_s": jnum(armed_s),
        "flight_s": jnum(flight_s),
        "mode_count": mode_count,
        "max_altitude_m": jnum(max_alt),
        "min_altitude_m": jnum(min_alt),
        "max_horizontal_speed_mps": jnum(max_hspeed),
        "max_climb_mps": jnum(max_climb),
        "max_sink_mps": jnum(max_sink),
        "distance_m": jnum(distance),
        "altitude_source": altitude_source,
        "battery": battery_json,
        "actuators": actuator_json,
        "vibration": vibration_json,
        "ekf": ekf_json,
        "gps": gps_json,
        "rc": rc_json,
        "cpu": cpu_json,
        "events": events_summary,
    });

    ctl.report(
        &i18n::tr!("be.lt_review.px4_review.stage_compute_checks"),
        42.0,
    );
    ctl.checkpoint()?;

    // ---------------- checks ----------------
    let p = &log.stats;
    let clean = p.resync_bytes == 0
        && p.unknown_type == 0
        && p.truncated == 0
        && p.malformed_fmt == 0
        && p.length_mismatch == 0;
    let c_log = check_obj(
        "log_integrity",
        &i18n::tr!("be.lt_review.px4_review.check.log_integrity.title"),
        if clean { "ok" } else { "info" },
        if clean {
            i18n::tr!(
                "be.lt_review.px4_review.check.log_integrity.ok",
                "count" => log.record_count()
            )
        } else {
            i18n::tr!(
                "be.lt_review.px4_review.check.log_integrity.warn",
                "resync" => p.resync_bytes,
                "unknown" => p.unknown_type,
                "truncated" => p.truncated,
                "malformed" => p.malformed_fmt,
                "length_mismatch" => p.length_mismatch
            )
        },
        format!(
            "resync_bytes={} unknown_type={} truncated={} malformed_fmt={} length_mismatch={}",
            p.resync_bytes, p.unknown_type, p.truncated, p.malformed_fmt, p.length_mismatch
        ),
    );

    let c_arming = match armed_s {
        None => check_obj(
            "arming",
            &i18n::tr!("be.lt_review.px4_review.check.arming.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.arming.no_data"),
            String::new(),
        ),
        Some(v) if v < 0.5 => check_obj(
            "arming",
            &i18n::tr!("be.lt_review.px4_review.check.arming.title"),
            "info",
            i18n::tr!(
                "be.lt_review.px4_review.check.arming.not_armed",
                "duration" => format!("{v:.2}")
            ),
            i18n::tr!(
                "be.lt_review.px4_review.check.arming.detail_not_armed",
                "source" => armed_src,
                "duration" => format!("{duration_s:.2}")
            ),
        ),
        Some(v) => check_obj(
            "arming",
            &i18n::tr!("be.lt_review.px4_review.check.arming.title"),
            "ok",
            i18n::tr!(
                "be.lt_review.px4_review.check.arming.armed",
                "duration" => format!("{v:.1}"),
                "window" => format!("{duration_s:.1}")
            ),
            i18n::tr!(
                "be.lt_review.px4_review.check.arming.detail_armed",
                "source" => armed_src
            ),
        ),
    };

    let c_att = match &att_check {
        None => check_obj(
            "attitude_tracking",
            &i18n::tr!("be.lt_review.px4_review.check.attitude.title"),
            "info",
            i18n::tr!(
                "be.lt_review.px4_review.check.attitude.insufficient_pairs",
                "pairs" => att_pairs_total
            ),
            String::new(),
        ),
        Some(a) => {
            let sev = attitude_severity(a.rms, a.max);
            let scope = if a.armed {
                i18n::tr!("be.lt_review.px4_review.check.attitude.scope_armed")
            } else {
                i18n::tr!("be.lt_review.px4_review.check.attitude.scope_window")
            };
            check_obj(
                "attitude_tracking",
                &i18n::tr!("be.lt_review.px4_review.check.attitude.title"),
                sev,
                i18n::tr!(
                    "be.lt_review.px4_review.check.attitude.msg",
                    "rms" => format!("{:.2}", a.rms),
                    "max" => format!("{:.2}", a.max),
                    "scope" => scope,
                    "pairs" => a.pairs
                ),
                i18n::tr!("be.lt_review.px4_review.check.attitude.threshold"),
            )
        }
    };

    let bjson = &summary["battery"];
    let c_battery = if bjson.is_null() {
        check_obj(
            "battery",
            &i18n::tr!("be.lt_review.px4_review.check.battery.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.battery.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.battery.threshold"),
        )
    } else {
        let min_cell_reported = fopt(&bjson["min_cell_voltage_v"]);
        let cells = bjson["cells"].as_u64();
        let min_v = fopt(&bjson["min_voltage_v"]);
        let max_v = fopt(&bjson["max_voltage_v"]);
        let (min_cell, est_cells, basis) = match (cells, min_cell_reported) {
            (Some(c), Some(mc)) if c > 0 => (
                Some(mc),
                None,
                i18n::tr!(
                    "be.lt_review.px4_review.check.battery.basis_measured_cells",
                    "cells" => c
                ),
            ),
            _ => {
                let est = max_v.map(|mv| ((mv / 4.2).round() as i64).clamp(1, 14));
                let mc = match (min_v, est) {
                    (Some(mv), Some(e)) if e > 0 => Some(mv / e as f64),
                    _ => None,
                };
                let basis = match est {
                    Some(e) => i18n::tr!(
                        "be.lt_review.px4_review.check.battery.basis_estimated_cells",
                        "cells" => e
                    ),
                    None => i18n::tr!("be.lt_review.px4_review.check.battery.basis_no_voltage"),
                };
                (mc, est, basis)
            }
        };
        let rem = fopt(&bjson["remaining_min_pct"]);
        let sev = battery_severity(min_cell, rem);
        let msg = if min_cell.is_none() && rem.is_none() {
            i18n::tr!("be.lt_review.px4_review.check.battery.missing_fields")
        } else {
            let head = match sev {
                "error" => i18n::tr!("be.lt_review.px4_review.check.battery.head_critical"),
                "warn" => i18n::tr!("be.lt_review.px4_review.check.battery.head_low"),
                _ => i18n::tr!("be.lt_review.px4_review.check.battery.head_ok"),
            };
            let cell_part = match min_cell {
                Some(v) => i18n::tr!(
                    "be.lt_review.px4_review.check.battery.min_cell",
                    "voltage" => format!("{v:.2}"),
                    "basis" => basis
                ),
                None => i18n::tr!("be.lt_review.px4_review.check.battery.min_cell_none"),
            };
            let rem_part = match rem {
                Some(v) => i18n::tr!(
                    "be.lt_review.px4_review.check.battery.min_remaining",
                    "value" => format!("{v:.1}")
                ),
                None => i18n::tr!("be.lt_review.px4_review.check.battery.min_remaining_none"),
            };
            i18n::tr!(
                "be.lt_review.px4_review.check.battery.msg",
                "head" => head,
                "cell_part" => cell_part,
                "rem_part" => rem_part
            )
        };
        let sev_out = if min_cell.is_none() && rem.is_none() {
            "info"
        } else {
            sev
        };
        let mut detail = i18n::tr!("be.lt_review.px4_review.check.battery.threshold");
        detail.push_str(&i18n::tr!(
            "be.lt_review.px4_review.check.battery.detail_stats",
            "cells" => cells.map(|c| c.to_string()).unwrap_or_else(|| "—".into()),
            "est_cells" => est_cells
                .map(|e| e.to_string())
                .unwrap_or_else(|| "—".into()),
            "min_voltage" => ostr(min_v, 2),
            "max_voltage" => ostr(max_v, 2)
        ));
        check_obj(
            "battery",
            &i18n::tr!("be.lt_review.px4_review.check.battery.title"),
            sev_out,
            msg,
            detail,
        )
    };

    let vjson = &summary["vibration"];
    let c_vibration = if vjson.is_null() {
        check_obj(
            "vibration",
            &i18n::tr!("be.lt_review.px4_review.check.vibration.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.vibration.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.vibration.threshold_no_data"),
        )
    } else {
        let aclip = fopt(&vjson["accel_clip_total"]);
        let gclip = fopt(&vjson["gyro_clip_total"]);
        let avm = fopt(&vjson["accel_vibration_metric_max"]);
        let gvm = fopt(&vjson["gyro_vibration_metric_max"]);
        let vibe = fopt(&vjson["vibe_max"]);
        let sev = vibration_severity(aclip, gclip, avm, vibe);
        let clip_any = aclip.unwrap_or(0.0) > 0.0 || gclip.unwrap_or(0.0) > 0.0;
        let msg = if clip_any {
            i18n::tr!(
                "be.lt_review.px4_review.check.vibration.msg_clipping",
                "accel_clip" => ostr(aclip, 0),
                "gyro_clip" => ostr(gclip, 0),
                "accel_metric" => ostr(avm, 2),
                "vibe" => ostr(vibe, 2)
            )
        } else if sev == "warn" {
            i18n::tr!(
                "be.lt_review.px4_review.check.vibration.msg_high",
                "accel_metric" => ostr(avm, 2),
                "vibe" => ostr(vibe, 2)
            )
        } else {
            i18n::tr!(
                "be.lt_review.px4_review.check.vibration.msg_ok",
                "accel_metric" => ostr(avm, 2),
                "gyro_metric" => ostr(gvm, 2),
                "vibe" => ostr(vibe, 2)
            )
        };
        check_obj(
            "vibration",
            &i18n::tr!("be.lt_review.px4_review.check.vibration.title"),
            sev,
            msg,
            i18n::tr!("be.lt_review.px4_review.check.vibration.threshold"),
        )
    };

    let ajson = &summary["actuators"];
    let c_actuators = if ajson.is_null() {
        check_obj(
            "actuators",
            &i18n::tr!("be.lt_review.px4_review.check.actuators.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.actuators.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.actuators.threshold_no_data"),
        )
    } else if ajson["channels"].as_u64().unwrap_or(0) == 0 {
        check_obj(
            "actuators",
            &i18n::tr!("be.lt_review.px4_review.check.actuators.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.actuators.no_output"),
            String::new(),
        )
    } else {
        let sat = fopt(&ajson["saturation_time_pct"]).unwrap_or(0.0);
        let imb = fopt(&ajson["imbalance_pct"]).unwrap_or(0.0);
        let sev = actuator_severity(sat, imb);
        let ch = ajson["channels"].as_u64().unwrap_or(0);
        let unit = ajson["unit"].as_str().unwrap_or("—");
        check_obj(
            "actuators",
            &i18n::tr!("be.lt_review.px4_review.check.actuators.title"),
            sev,
            i18n::tr!(
                "be.lt_review.px4_review.check.actuators.msg",
                "sat" => format!("{sat:.1}"),
                "imb" => format!("{imb:.1}"),
                "channels" => ch,
                "unit" => unit
            ),
            i18n::tr!("be.lt_review.px4_review.check.actuators.threshold"),
        )
    };

    let ejson = &summary["ekf"];
    let c_ekf = if ejson.is_null() {
        check_obj(
            "ekf_innovation",
            &i18n::tr!("be.lt_review.px4_review.check.ekf.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.ekf.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.ekf.threshold_no_data"),
        )
    } else {
        let mr = fopt(&ejson["max_ratio"]);
        match mr {
            None => check_obj(
                "ekf_innovation",
                &i18n::tr!("be.lt_review.px4_review.check.ekf.title"),
                "info",
                i18n::tr!("be.lt_review.px4_review.check.ekf.no_valid_ratio"),
                format!(
                    "non_finite_samples={}",
                    ejson["non_finite_samples"].as_u64().unwrap_or(0)
                ),
            ),
            Some(m) => {
                let sev = ekf_severity(Some(m));
                let field = ejson["max_ratio_field"].as_str().unwrap_or("—");
                let over: Vec<&str> = ejson["over_one_fields"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                let nfens = ejson["non_finite_samples"].as_u64().unwrap_or(0);
                check_obj(
                    "ekf_innovation",
                    &i18n::tr!("be.lt_review.px4_review.check.ekf.title"),
                    sev,
                    i18n::tr!(
                        "be.lt_review.px4_review.check.ekf.msg",
                        "max" => format!("{m:.2}"),
                        "field" => field
                    ),
                    i18n::tr!(
                        "be.lt_review.px4_review.check.ekf.detail",
                        "over" => if over.is_empty() {
                            i18n::tr!("be.lt_review.px4_review.check.ekf.over_none")
                        } else {
                            over.join(", ")
                        },
                        "non_finite" => nfens
                    ),
                )
            }
        }
    };

    let gjson = &summary["gps"];
    let c_gps = if gjson.is_null() {
        check_obj(
            "gps",
            &i18n::tr!("be.lt_review.px4_review.check.gps.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.gps.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.gps.threshold_no_data"),
        )
    } else {
        let has3d = gjson["has_3d_fix"].as_bool().unwrap_or(false);
        let mins = fopt(&gjson["min_sats"]);
        let maxs = fopt(&gjson["max_sats"]);
        let eph = fopt(&gjson["max_eph_m"]);
        let sev = gps_severity(has3d, mins, eph);
        let fixes: Vec<String> = gjson["fix_types"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_i64())
                    .map(|x| x.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let fix_str = if fixes.is_empty() {
            "—".to_string()
        } else {
            fixes.join(",")
        };
        let mut reasons: Vec<String> = Vec::new();
        if !has3d {
            reasons.push(i18n::tr!("be.lt_review.px4_review.check.gps.reason_no_3d"));
        }
        if mins.is_some_and(|x| x < 6.0) {
            reasons.push(i18n::tr!(
                "be.lt_review.px4_review.check.gps.reason_low_sats"
            ));
        }
        if eph.is_some_and(|x| x > 5.0) {
            reasons.push(i18n::tr!(
                "be.lt_review.px4_review.check.gps.reason_high_eph"
            ));
        }
        let msg = if reasons.is_empty() {
            i18n::tr!(
                "be.lt_review.px4_review.check.gps.msg_ok",
                "min_sats" => ostr(mins, 1),
                "max_sats" => ostr(maxs, 1),
                "eph" => ostr(eph, 1),
                "fix_types" => fix_str
            )
        } else {
            i18n::tr!(
                "be.lt_review.px4_review.check.gps.msg_warn",
                "reasons" => reasons.join(&i18n::tr!(
                    "be.lt_review.px4_review.check.gps.reason_separator"
                )),
                "min_sats" => ostr(mins, 1),
                "max_sats" => ostr(maxs, 1),
                "eph" => ostr(eph, 1),
                "fix_types" => fix_str
            )
        };
        check_obj(
            "gps",
            &i18n::tr!("be.lt_review.px4_review.check.gps.title"),
            sev,
            msg,
            i18n::tr!("be.lt_review.px4_review.check.gps.threshold"),
        )
    };

    let cjson = &summary["cpu"];
    let c_cpu = if cjson.is_null() {
        check_obj(
            "cpu",
            &i18n::tr!("be.lt_review.px4_review.check.cpu.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.cpu.no_data"),
            i18n::tr!("be.lt_review.px4_review.check.cpu.threshold"),
        )
    } else {
        let mx = fopt(&cjson["max_load_pct"]);
        let mean = fopt(&cjson["mean_load_pct"]);
        let ram = fopt(&cjson["max_ram_pct"]);
        match mx {
            None => check_obj(
                "cpu",
                &i18n::tr!("be.lt_review.px4_review.check.cpu.title"),
                "info",
                i18n::tr!("be.lt_review.px4_review.check.cpu.no_valid_load"),
                String::new(),
            ),
            Some(m) => check_obj(
                "cpu",
                &i18n::tr!("be.lt_review.px4_review.check.cpu.title"),
                cpu_severity(Some(m)),
                i18n::tr!(
                    "be.lt_review.px4_review.check.cpu.msg",
                    "max" => format!("{m:.1}"),
                    "mean" => ostr(mean, 1),
                    "ram" => ostr(ram, 1)
                ),
                i18n::tr!("be.lt_review.px4_review.check.cpu.threshold"),
            ),
        }
    };

    let evjson = &summary["events"];
    let c_text = {
        let sev = text_event_severity(text_total as u64, text_errors as u64, text_warnings as u64);
        let msg = if text_total == 0 {
            i18n::tr!("be.lt_review.px4_review.check.text_events.none")
        } else if text_errors > 0 {
            i18n::tr!(
                "be.lt_review.px4_review.check.text_events.with_errors",
                "total" => text_total,
                "errors" => text_errors,
                "warnings" => text_warnings
            )
        } else if text_warnings > 0 {
            i18n::tr!(
                "be.lt_review.px4_review.check.text_events.no_errors",
                "total" => text_total,
                "warnings" => text_warnings
            )
        } else {
            i18n::tr!(
                "be.lt_review.px4_review.check.text_events.info_only",
                "total" => text_total
            )
        };
        check_obj(
            "text_events",
            &i18n::tr!("be.lt_review.px4_review.check.text_events.title"),
            sev,
            msg,
            i18n::tr!("be.lt_review.px4_review.check.text_events.threshold"),
        )
    };

    let c_failsafe = match evjson["failsafe_triggered"].as_bool() {
        None => check_obj(
            "failsafe",
            &i18n::tr!("be.lt_review.px4_review.check.failsafe.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.failsafe.no_data"),
            fs_detail,
        ),
        Some(true) => check_obj(
            "failsafe",
            &i18n::tr!("be.lt_review.px4_review.check.failsafe.title"),
            "warn",
            i18n::tr!("be.lt_review.px4_review.check.failsafe.triggered"),
            fs_detail,
        ),
        Some(false) => check_obj(
            "failsafe",
            &i18n::tr!("be.lt_review.px4_review.check.failsafe.title"),
            "ok",
            i18n::tr!("be.lt_review.px4_review.check.failsafe.not_triggered"),
            fs_detail,
        ),
    };

    let c_modes = if mode_count == 0 {
        check_obj(
            "modes",
            &i18n::tr!("be.lt_review.px4_review.check.modes.title"),
            "info",
            i18n::tr!("be.lt_review.px4_review.check.modes.no_data"),
            String::new(),
        )
    } else {
        let shown: Vec<&str> = mode_names.iter().take(8).map(|s| s.as_str()).collect();
        let mut chain = shown.join(" → ");
        if mode_names.len() > 8 {
            chain.push_str(" → …");
        }
        check_obj(
            "modes",
            &i18n::tr!("be.lt_review.px4_review.check.modes.title"),
            "info",
            i18n::tr!(
                "be.lt_review.px4_review.check.modes.msg",
                "count" => mode_count,
                "chain" => chain
            ),
            if mode_from_commander {
                i18n::tr!("be.lt_review.px4_review.check.modes.source_commander")
            } else {
                match mode_kind {
                    Some(ModeKind::NavNew) => {
                        i18n::tr!("be.lt_review.px4_review.check.modes.source_nav_new")
                    }
                    Some(ModeKind::NavOld) => {
                        i18n::tr!("be.lt_review.px4_review.check.modes.source_nav_old")
                    }
                    _ => String::new(),
                }
            },
        )
    };

    let checks = json!([
        c_log,
        c_arming,
        c_att,
        c_battery,
        c_vibration,
        c_actuators,
        c_ekf,
        c_gps,
        c_cpu,
        c_text,
        c_failsafe,
        c_modes,
    ]);

    // ---------------- charts ----------------
    ctl.report(
        &i18n::tr!("be.lt_review.px4_review.stage_generate_charts"),
        65.0,
    );
    ctl.checkpoint()?;

    // attitude
    let attitude_chart = if let (Some(att), Some(ae)) = (&topics.att, &att_e) {
        let times = att.times();
        let n = att.len();
        let idx = pick_indices(n, max_points);
        let mut roll: Vec<Option<f64>> = Vec::with_capacity(n);
        let mut pitch: Vec<Option<f64>> = Vec::with_capacity(n);
        let mut yaw: Vec<Option<f64>> = Vec::with_capacity(n);
        for e in ae.iter().take(n) {
            ctl.checkpoint()?;
            match *e {
                Some(e) => {
                    roll.push(Some(e[0]));
                    pitch.push(Some(e[1]));
                    yaw.push(Some(e[2]));
                }
                None => {
                    roll.push(None);
                    pitch.push(None);
                    yaw.push(None);
                }
            }
        }
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "roll_deg": jarr_full(&roll, &idx),
            "pitch_deg": jarr_full(&pitch, &idx),
            "yaw_deg": jarr_full(&yaw, &idx),
        });
        let mut sp_cols: Option<Triple> = None;
        if let (Some(sp), Some(se)) = (&topics.att_sp, &sp_e) {
            let sp_times = sp.times();
            let mut r: Vec<Option<f64>> = Vec::with_capacity(idx.len());
            let mut p: Vec<Option<f64>> = Vec::with_capacity(idx.len());
            let mut y: Vec<Option<f64>> = Vec::with_capacity(idx.len());
            for &i in &idx {
                let v = nearest_idx(&sp_times, times[i], ALIGN_TOL_US)
                    .and_then(|j| se.get(j).copied().flatten());
                r.push(v.map(|e| e[0]));
                p.push(v.map(|e| e[1]));
                y.push(v.map(|e| e[2]));
            }
            sp_cols = Some((r, p, y));
        }
        match sp_cols {
            Some((r, p, y)) => {
                obj["roll_sp_deg"] = jarr_direct(&r);
                obj["pitch_sp_deg"] = jarr_direct(&p);
                obj["yaw_sp_deg"] = jarr_direct(&y);
            }
            None => {
                obj["roll_sp_deg"] = Value::Null;
                obj["pitch_sp_deg"] = Value::Null;
                obj["yaw_sp_deg"] = Value::Null;
            }
        }
        obj
    } else {
        Value::Null
    };

    // altitude
    let altitude_chart = if let Some(lp) = &topics.lp {
        let times = lp.times();
        let n = lp.len();
        let idx = pick_indices(n, max_points);
        let z = raw_checked(log, lp, "z", &mut nf);
        let vz = raw_checked(log, lp, "vz", &mut nf);
        let mut alt: Vec<Option<f64>> = Vec::with_capacity(n);
        let mut vzm: Vec<Option<f64>> = Vec::with_capacity(n);
        for i in 0..n {
            ctl.checkpoint()?;
            alt.push(
                z.as_ref()
                    .and_then(|c| c.get(i))
                    .copied()
                    .filter(|x| x.is_finite())
                    .map(|x| -x)
                    .filter(|x| x.is_finite()),
            );
            vzm.push(
                vz.as_ref()
                    .and_then(|c| c.get(i))
                    .copied()
                    .filter(|x| x.is_finite())
                    .map(|x| -x)
                    .filter(|x| x.is_finite()),
            );
        }
        let (alt_sp, vz_sp): (Option<OptVec>, Option<OptVec>) = if let Some(sp) = &topics.lp_sp {
            let st = sp.times();
            let zs = sp_raw(log, sp, &["z_sp", "z"], &mut nf);
            let vzs = sp_raw(log, sp, &["vz_sp", "vz"], &mut nf);
            let a = zs.as_ref().map(|col| {
                idx.iter()
                    .map(|&i| {
                        nearest_idx(&st, times[i], ALIGN_TOL_US).and_then(|j| {
                            let x = *col.get(j)?;
                            if x.is_finite() {
                                let y = -x;
                                if y.is_finite() { Some(y) } else { None }
                            } else {
                                None
                            }
                        })
                    })
                    .collect::<Vec<Option<f64>>>()
            });
            let v = vzs.as_ref().map(|col| {
                idx.iter()
                    .map(|&i| {
                        nearest_idx(&st, times[i], ALIGN_TOL_US).and_then(|j| {
                            let x = *col.get(j)?;
                            if x.is_finite() {
                                let y = -x;
                                if y.is_finite() { Some(y) } else { None }
                            } else {
                                None
                            }
                        })
                    })
                    .collect::<Vec<Option<f64>>>()
            });
            (a, v)
        } else {
            (None, None)
        };
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "alt_m": jarr_full(&alt, &idx),
            "vz_mps": jarr_full(&vzm, &idx),
        });
        obj["alt_sp_m"] = match &alt_sp {
            Some(v) => jarr_direct(v),
            None => Value::Null,
        };
        obj["vz_sp_mps"] = match &vz_sp {
            Some(v) => jarr_direct(v),
            None => Value::Null,
        };
        obj
    } else {
        Value::Null
    };

    // velocity
    let velocity_chart = if let Some(lp) = &topics.lp {
        let times = lp.times();
        let n = lp.len();
        let idx = pick_indices(n, max_points);
        let vx = raw_checked(log, lp, "vx", &mut nf);
        let vy = raw_checked(log, lp, "vy", &mut nf);
        let vx_o = opt_col(&vx, n);
        let vy_o = opt_col(&vy, n);
        let mut speed: Vec<Option<f64>> = Vec::with_capacity(n);
        for i in 0..n {
            ctl.checkpoint()?;
            speed.push(match (vx_o[i], vy_o[i]) {
                (Some(a), Some(b)) => {
                    let s = (a * a + b * b).sqrt();
                    if s.is_finite() { Some(s) } else { None }
                }
                _ => None,
            });
        }
        let speed_sp: Option<Vec<Option<f64>>> = if let Some(sp) = &topics.lp_sp {
            let st = sp.times();
            let sx = sp_raw(log, sp, &["vx_sp", "vx"], &mut nf);
            let sy = sp_raw(log, sp, &["vy_sp", "vy"], &mut nf);
            match (&sx, &sy) {
                (Some(sx), Some(sy)) => Some(
                    idx.iter()
                        .map(|&i| {
                            nearest_idx(&st, times[i], ALIGN_TOL_US).and_then(|j| {
                                let a = *sx.get(j)?;
                                let b = *sy.get(j)?;
                                if a.is_finite() && b.is_finite() {
                                    let s = (a * a + b * b).sqrt();
                                    if s.is_finite() { Some(s) } else { None }
                                } else {
                                    None
                                }
                            })
                        })
                        .collect(),
                ),
                _ => None,
            }
        } else {
            None
        };
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "speed_mps": jarr_full(&speed, &idx),
            "vx_mps": jarr_full(&vx_o, &idx),
            "vy_mps": jarr_full(&vy_o, &idx),
        });
        obj["speed_sp_mps"] = match &speed_sp {
            Some(v) => jarr_direct(v),
            None => Value::Null,
        };
        obj
    } else {
        Value::Null
    };

    // battery
    let battery_chart = if let Some(b) = &topics.batt {
        let times = b.times();
        let n = b.len();
        let idx = pick_indices(n, max_points);
        let v = raw_checked(log, b, "voltage_v", &mut nf);
        let c = raw_checked(log, b, "current_a", &mut nf);
        let dis = raw_checked(log, b, "discharged_mah", &mut nf);
        let rem = raw_checked(log, b, "remaining", &mut nf);
        let v_o = opt_col(&v, n);
        let c_o = opt_col(&c, n);
        let d_o = opt_col(&dis, n);
        let mut p_o: Vec<Option<f64>> = Vec::with_capacity(n);
        for i in 0..n {
            ctl.checkpoint()?;
            p_o.push(match (v_o[i], c_o[i]) {
                (Some(a), Some(b2)) => {
                    let p = a * b2;
                    if p.is_finite() { Some(p) } else { None }
                }
                _ => None,
            });
        }
        let rem_o: Option<Vec<Option<f64>>> = rem.as_ref().map(|r| {
            r.iter()
                .map(|x| {
                    if x.is_finite() {
                        let y = x * 100.0;
                        if y.is_finite() { Some(y) } else { None }
                    } else {
                        None
                    }
                })
                .collect()
        });
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "voltage_v": jarr_full(&v_o, &idx),
            "current_a": jarr_full(&c_o, &idx),
            "consumed_mah": jarr_full(&d_o, &idx),
            "power_w": jarr_full(&p_o, &idx),
        });
        obj["remaining_pct"] = match &rem_o {
            Some(r) => jarr_full(r, &idx),
            None => Value::Null,
        };
        obj
    } else {
        Value::Null
    };

    // actuators
    let actuators_chart = match &actuator {
        Some(d) if !d.chans.is_empty() => {
            let idx = pick_indices(d.sample_count, max_points);
            json!({
                "t_s": jtimes(&d.t, &idx),
                "labels": d.labels,
                "channels": Value::Array(d.chans.iter().map(|ch| jarr_full(ch, &idx)).collect()),
                "unit": d.unit,
            })
        }
        _ => Value::Null,
    };

    // vibration
    let vibration_chart = if let Some(sc) = &topics.sensor {
        let times = sc.times();
        let n = sc.len();
        let idx = pick_indices(n, max_points);
        let ax = opt_col(&raw_checked(log, sc, "accelerometer_m_s2[0]", &mut nf), n);
        let ay = opt_col(&raw_checked(log, sc, "accelerometer_m_s2[1]", &mut nf), n);
        let az = opt_col(&raw_checked(log, sc, "accelerometer_m_s2[2]", &mut nf), n);
        let gx_r = raw_checked(log, sc, "gyro_rad[0]", &mut nf);
        let gy_r = raw_checked(log, sc, "gyro_rad[1]", &mut nf);
        let gz_r = raw_checked(log, sc, "gyro_rad[2]", &mut nf);
        let gyro_cols: Option<Triple> = match (&gx_r, &gy_r, &gz_r) {
            (Some(_), Some(_), Some(_)) => {
                Some((opt_col(&gx_r, n), opt_col(&gy_r, n), opt_col(&gz_r, n)))
            }
            _ => None,
        };
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "accel_x_mps2": jarr_full(&ax, &idx),
            "accel_y_mps2": jarr_full(&ay, &idx),
            "accel_z_mps2": jarr_full(&az, &idx),
        });
        match gyro_cols {
            Some((gx, gy, gz)) => {
                obj["gyro_x_rads"] = jarr_full(&gx, &idx);
                obj["gyro_y_rads"] = jarr_full(&gy, &idx);
                obj["gyro_z_rads"] = jarr_full(&gz, &idx);
            }
            None => {
                obj["gyro_x_rads"] = Value::Null;
                obj["gyro_y_rads"] = Value::Null;
                obj["gyro_z_rads"] = Value::Null;
            }
        }
        obj
    } else {
        Value::Null
    };

    // ekf
    let ekf_chart = if let Some(est) = &topics.est {
        let times = est.times();
        let n = est.len();
        let idx = pick_indices(n, max_points);
        let mut ratios = Map::new();
        let mut any_field = false;
        let mut over_full: Vec<i64> = vec![0; n];
        let mut any_ratio_col = false;
        for (short, field) in EKF_FIELDS.iter() {
            match raw_checked(log, est, field, &mut nf) {
                Some(v) => {
                    any_field = true;
                    any_ratio_col = true;
                    let opts: Vec<Option<f64>> = v
                        .iter()
                        .map(|x| if x.is_finite() { Some(*x) } else { None })
                        .collect();
                    for i in 0..n {
                        ctl.checkpoint()?;
                        if let Some(x) = opts[i] {
                            if x > 1.0 {
                                over_full[i] = 1;
                            }
                        }
                    }
                    ratios.insert((*short).to_string(), jarr_full(&opts, &idx));
                }
                None => {
                    ratios.insert((*short).to_string(), Value::Null);
                }
            }
        }
        let over_one = if any_ratio_col {
            Value::Array(
                idx.iter()
                    .map(|&i| json!(over_full.get(i).copied().unwrap_or(0)))
                    .collect(),
            )
        } else {
            Value::Null
        };
        let _ = any_field;
        json!({
            "t_s": jtimes(&times, &idx),
            "ratios": Value::Object(ratios),
            "over_one": over_one,
        })
    } else {
        Value::Null
    };

    // gps
    let gps_chart = if let Some(gps) = &topics.gps {
        let times = gps.times();
        let n = gps.len();
        let idx = pick_indices(n, max_points);
        let sats = opt_col(&raw_checked(log, gps, "satellites_used", &mut nf), n);
        let eph = opt_col(&raw_checked(log, gps, "eph", &mut nf), n);
        let epv_raw = raw_checked(log, gps, "epv", &mut nf);
        let epv = epv_raw.as_ref().map(|_| opt_col(&epv_raw, n));
        let ft = opt_col(&raw_checked(log, gps, "fix_type", &mut nf), n);
        let mut obj = json!({
            "t_s": jtimes(&times, &idx),
            "sats": jarr_full(&sats, &idx),
            "eph_m": jarr_full(&eph, &idx),
            "fix_type": jarr_full(&ft, &idx),
        });
        obj["epv_m"] = match &epv {
            Some(v) => jarr_full(v, &idx),
            None => Value::Null,
        };
        obj
    } else {
        Value::Null
    };

    // rc
    let rc_chart = if let Some(rc) = &topics.rc {
        let times = rc.times();
        let n = rc.len();
        let idx = pick_indices(n, max_points);
        let cc_raw = raw_checked(log, rc, "channel_count", &mut nf);
        let cc = cc_raw
            .as_ref()
            .and_then(|v| max_f(v))
            .map(|x| x.round().max(0.0) as usize)
            .unwrap_or(rc_value_count);
        let value_fields = indexed_fields(rc.fmt, "values[");
        let nch = cc.min(8).min(value_fields.len());
        let mut chans: Vec<Value> = Vec::with_capacity(nch);
        for (_, fname) in value_fields.iter().take(nch) {
            let opts = opt_col(&raw_checked(log, rc, fname, &mut nf), n);
            chans.push(jarr_full(&opts, &idx));
        }
        let rssi = raw_checked(log, rc, "rssi", &mut nf);
        let rssi_val = match &rssi {
            Some(v) => {
                let opts: Vec<Option<f64>> = v
                    .iter()
                    .map(|x| if x.is_finite() { Some(*x) } else { None })
                    .collect();
                jarr_full(&opts, &idx)
            }
            None => Value::Null,
        };
        let labels: Vec<String> = (1..=nch).map(|i| format!("CH{i}")).collect();
        json!({
            "t_s": jtimes(&times, &idx),
            "labels": labels,
            "channels": chans,
            "rssi": rssi_val,
        })
    } else if let Some(mc) = &topics.manual {
        let times = mc.times();
        let n = mc.len();
        let idx = pick_indices(n, max_points);
        let mut chans: Vec<Value> = Vec::with_capacity(4);
        for f in ["roll", "pitch", "yaw", "throttle"] {
            let opts = opt_col(&raw_checked(log, mc, f, &mut nf), n);
            chans.push(jarr_full(&opts, &idx));
        }
        json!({
            "t_s": jtimes(&times, &idx),
            "labels": ["Roll", "Pitch", "Yaw", "Throttle"],
            "channels": chans,
            "rssi": Value::Null,
        })
    } else {
        Value::Null
    };

    // cpu
    let cpu_chart = if let Some(cpu) = &topics.cpu {
        let times = cpu.times();
        let n = cpu.len();
        let idx = pick_indices(n, max_points);
        let load = opt_col(&raw_checked(log, cpu, "load", &mut nf), n)
            .into_iter()
            .map(|x| x.map(|v| v * 100.0).filter(|v| v.is_finite()))
            .collect::<Vec<Option<f64>>>();
        let ram = opt_col(&raw_checked(log, cpu, "ram_usage", &mut nf), n)
            .into_iter()
            .map(|x| x.map(|v| v * 100.0).filter(|v| v.is_finite()))
            .collect::<Vec<Option<f64>>>();
        json!({
            "t_s": jtimes(&times, &idx),
            "load_pct": jarr_full(&load, &idx),
            "ram_pct": jarr_full(&ram, &idx),
        })
    } else {
        Value::Null
    };

    let charts = json!({
        "attitude": attitude_chart,
        "altitude": altitude_chart,
        "velocity": velocity_chart,
        "battery": battery_chart,
        "actuators": actuators_chart,
        "vibration": vibration_chart,
        "ekf": ekf_chart,
        "gps": gps_chart,
        "rc": rc_chart,
        "cpu": cpu_chart,
    });

    // ---------------- warnings ----------------
    let push_warn = |w: &mut Vec<String>, s: String| {
        if !s.is_empty() && !w.contains(&s) {
            w.push(s);
        }
    };
    if armed_s.is_none() {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_armed_unknown"),
        );
    } else if armed_src == "vehicle_status.arming_state" {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_armed_from_state"),
        );
    }
    let mut absent: Vec<String> = Vec::new();
    let mut empty: Vec<String> = Vec::new();
    let key_topics: [(String, &[&'static str], bool); 9] = [
        (
            i18n::tr!("be.lt_review.px4_review.topic.attitude"),
            C_ATT,
            topics.att.is_some(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.local_position"),
            C_LP,
            topics.lp.is_some(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.battery"),
            C_BATT,
            topics.batt.is_some(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.gps"),
            C_GPS,
            topics.gps.is_some(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.vibration"),
            &[
                "vehicle_imu_status",
                "vehicle_imu_status_0",
                "estimator_status",
                "estimator_status_0",
                "sensor_combined",
                "sensor_combined_0",
            ],
            !vibration_json.is_null(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.ekf"),
            C_EST,
            !ekf_json.is_null(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.actuators"),
            &[
                "actuator_motors",
                "actuator_motors_0",
                "actuator_outputs",
                "actuator_outputs_0",
            ],
            !actuator_json.is_null(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.rc_manual"),
            &[
                "input_rc",
                "input_rc_0",
                "manual_control_setpoint",
                "manual_control_setpoint_0",
            ],
            !rc_json.is_null(),
        ),
        (
            i18n::tr!("be.lt_review.px4_review.topic.cpu"),
            C_CPU,
            !cpu_json.is_null(),
        ),
    ];
    for (label, cands, present) in &key_topics {
        if *present {
            continue;
        }
        if has_topic(log, cands) {
            empty.push(label.clone());
        } else {
            absent.push(label.clone());
        }
    }
    if !absent.is_empty() {
        push_warn(
            &mut warnings,
            i18n::tr!(
                "be.lt_review.px4_review.warn_topics_absent",
                "items" => absent.join(&i18n::tr!(
                    "be.lt_review.px4_review.list_separator"
                ))
            ),
        );
    }
    if !empty.is_empty() {
        push_warn(
            &mut warnings,
            i18n::tr!(
                "be.lt_review.px4_review.warn_topics_empty",
                "items" => empty.join(&i18n::tr!(
                    "be.lt_review.px4_review.list_separator"
                ))
            ),
        );
    }
    if topics.att.is_some() {
        if topics.att_sp.is_none() {
            if has_topic(log, C_ATT_SP) {
                push_warn(
                    &mut warnings,
                    i18n::tr!("be.lt_review.px4_review.warn_att_sp_no_samples"),
                );
            } else {
                push_warn(
                    &mut warnings,
                    i18n::tr!("be.lt_review.px4_review.warn_att_sp_missing"),
                );
            }
        } else if sp_mode.is_none() {
            push_warn(
                &mut warnings,
                i18n::tr!("be.lt_review.px4_review.warn_att_sp_no_fields"),
            );
        }
    }
    if topics.lp.is_some() && topics.lp_sp.is_none() {
        if has_topic(log, C_LP_SP) {
            push_warn(
                &mut warnings,
                i18n::tr!("be.lt_review.px4_review.warn_pos_sp_no_samples"),
            );
        } else {
            push_warn(
                &mut warnings,
                i18n::tr!("be.lt_review.px4_review.warn_pos_sp_missing"),
            );
        }
    }
    if !mode_from_commander && mode_kind.is_some() {
        let which = match mode_kind {
            Some(ModeKind::NavNew) => {
                i18n::tr!("be.lt_review.px4_review.warn_mode_which_new")
            }
            Some(ModeKind::NavOld) => {
                i18n::tr!("be.lt_review.px4_review.warn_mode_which_old")
            }
            _ => "nav_state".to_string(),
        };
        push_warn(
            &mut warnings,
            i18n::tr!(
                "be.lt_review.px4_review.warn_mode_source_nav",
                "which" => which
            ),
        );
    }
    if let Some(est) = &topics.est {
        if est.name.ends_with("_0") {
            push_warn(
                &mut warnings,
                i18n::tr!(
                    "be.lt_review.px4_review.warn_ekf_first_instance",
                    "name" => est.name
                ),
            );
        }
    }
    if let Some(imu) = &topics.imu {
        if imu.name.ends_with("_0") {
            push_warn(
                &mut warnings,
                i18n::tr!(
                    "be.lt_review.px4_review.warn_vibration_first_instance",
                    "name" => imu.name
                ),
            );
        }
    }
    if !imu_present && est_has_vibe {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_vibration_old_firmware"),
        );
    } else if !imu_present && !est_has_vibe && sensor_present && !vibration_json.is_null() {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_vibration_sensor_only"),
        );
    }
    if let Some(d) = &actuator {
        if d.source == "actuator_outputs" || d.source == "actuator_outputs_0" {
            if d.unit == "pwm_us" {
                push_warn(
                    &mut warnings,
                    i18n::tr!("be.lt_review.px4_review.warn_actuators_pwm"),
                );
            } else {
                push_warn(
                    &mut warnings,
                    i18n::tr!("be.lt_review.px4_review.warn_actuators_normalized"),
                );
            }
        }
        if d.chans.is_empty() {
            push_warn(
                &mut warnings,
                i18n::tr!("be.lt_review.px4_review.warn_actuators_no_channels"),
            );
        }
    }
    if batt_cells_zero {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_battery_cells_zero"),
        );
    }
    if nf {
        push_warn(
            &mut warnings,
            i18n::tr!("be.lt_review.px4_review.warn_non_finite_samples"),
        );
    }
    push_warn(
        &mut warnings,
        i18n::tr!("be.lt_review.px4_review.warn_heuristic_thresholds"),
    );

    // ---------------- log / window JSON ----------------
    let (log_start_s, log_end_s, log_duration_s) = match log.time_range_us() {
        Some((a, b)) => (a as f64 / 1e6, b as f64 / 1e6, (b - a) as f64 / 1e6),
        None => (0.0, 0.0, 0.0),
    };
    let mut info = Map::new();
    for (k, v) in &log.info {
        info.insert(k.clone(), Value::String(v.clone()));
    }
    let log_json = json!({
        "kind": "ulog",
        "start_s": log_start_s,
        "end_s": log_end_s,
        "duration_s": log_duration_s,
        "info": Value::Object(info),
        "records": log.record_count(),
        "topics": logical_topic_count(log),
        "param_count": log.params.len(),
        "parse": {
            "resync_bytes": p.resync_bytes,
            "unknown_type": p.unknown_type,
            "truncated": p.truncated,
            "malformed_fmt": p.malformed_fmt,
            "length_mismatch": p.length_mismatch,
        },
    });
    let window_json = json!({
        "start_s": report_start_s,
        "end_s": report_end_s,
        "duration_s": duration_s,
        "whole": winfo.whole,
        "requested_start_s": jnum(winfo.requested_start),
        "requested_end_s": jnum(winfo.requested_end),
        "clipped": winfo.clipped,
    });

    ctl.report(&i18n::tr!("be.lt_review.stage.done"), 100.0);
    ctl.checkpoint()?;

    Ok(json!({
        "schema": SCHEMA_VERSION,
        "kind": "px4_review",
        "model": MODEL,
        "log": log_json,
        "window": window_json,
        "summary": summary,
        "modes": modes,
        "checks": checks,
        "events": events_json,
        "charts": charts,
        "warnings": warnings,
    }))
}

// ---------------------------------------------------------------------------
// 模块内单测（合成 ULog LogFile；真实日志黄金见 tests/px4_review_golden.rs）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use logparse::{FieldKind, FieldLayout, FileKind, Format, LogFile};
    use serde_json::{Value, json};
    use std::sync::atomic::AtomicBool;

    /// 合成 LogFile 的最小构造器：字段全部 F64（8 字节），offset 从 0 连续；time 走 push_record 的 time_us。
    struct B {
        lf: LogFile,
        next: u16,
    }

    impl B {
        fn new() -> Self {
            Self {
                lf: LogFile::with_kind(FileKind::Ulog),
                next: 1,
            }
        }

        fn topic(&mut self, name: &str, fields: &[&str]) -> u16 {
            let id = self.next;
            self.next += 1;
            let mut layouts = Vec::new();
            for (i, n) in fields.iter().enumerate() {
                layouts.push(FieldLayout {
                    name: (*n).to_string(),
                    kind: FieldKind::F64,
                    offset: (i * 8) as u16,
                });
            }
            let columns: Vec<String> = fields.iter().map(|s| (*s).to_string()).collect();
            let len = (fields.len() * 8) as u16;
            self.lf.upsert_format(Format {
                type_id: id,
                length: len,
                name: name.to_string(),
                format: String::new(),
                columns,
                fields: layouts,
                computed_length: len,
                unsupported: None,
                time_field: None,
                time_scale: 1,
            });
            id
        }

        fn push(&mut self, id: u16, t_us: u64, vals: &[f64]) {
            let mut rec = Vec::with_capacity(vals.len() * 8);
            for v in vals {
                rec.extend_from_slice(&v.to_le_bytes());
            }
            self.lf.push_record(id, t_us, &rec);
        }

        /// cpuload 锚点：让日志时间范围 / 窗口有定义（load/ram 均为 0.1/0.2，CPU 检查 ok）。
        fn anchor(&mut self, t0_us: u64, t1_us: u64) {
            let id = self.topic("cpuload", &["load", "ram_usage"]);
            self.push(id, t0_us, &[0.1, 0.2]);
            if t1_us != t0_us {
                self.push(id, t1_us, &[0.1, 0.2]);
            }
        }

        fn build(self) -> LogFile {
            self.lf
        }
    }

    fn us(s: f64) -> u64 {
        (s * 1e6).round() as u64
    }

    fn run_syn(lf: &LogFile, params: Value) -> Result<Value, ToolError> {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        run(lf, &params, &mut ctl)
    }

    fn ok(lf: &LogFile, params: Value) -> Value {
        run_syn(lf, params).expect("px4_review synthetic case should succeed")
    }

    fn sev(out: &Value, id: &str) -> String {
        out["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["severity"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn check_detail(out: &Value, id: &str) -> String {
        out["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["detail"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn check_msg(out: &Value, id: &str) -> String {
        out["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["message"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn pure_helpers_and_thresholds() {
        use std::f64::consts::FRAC_1_SQRT_2;

        // 均匀抽稀：保留首末、严格递增；n<=m 全取
        assert_eq!(pick_indices(10, 5), vec![0, 2, 4, 6, 9]);
        assert_eq!(pick_indices(3, 5), vec![0, 1, 2]);
        assert!(pick_indices(0, 10).is_empty());
        let big = pick_indices(2001, 2000);
        assert_eq!(big.len(), 2000);
        assert_eq!(big[0], 0);
        assert_eq!(*big.last().unwrap(), 2000);
        assert!(big.windows(2).all(|w| w[0] < w[1]));

        // 最近邻：≤0.25s；等距取较早样本；超出容差 None
        let ts = [1000u64, 2000, 3000];
        assert_eq!(
            nearest_idx(&ts, 1400, 500),
            Some(0),
            "ties pick the earlier sample"
        );
        assert_eq!(
            nearest_idx(&ts, 1500, 500),
            Some(0),
            "ties pick the earlier sample"
        );
        assert_eq!(nearest_idx(&ts, 1600, 500), Some(1));
        assert_eq!(
            nearest_idx(&ts, 3250, 250),
            Some(2),
            "250us boundary is inclusive"
        );
        assert_eq!(nearest_idx(&ts, 3251, 250), None, "beyond 250us -> None");
        assert_eq!(nearest_idx(&[], 10, 250_000), None);
        assert_eq!(
            nearest_idx(&ts, 1500, ALIGN_TOL_US),
            Some(0),
            "default 0.25s tolerance"
        );

        // 角度 wrap 到 (-180, 180]
        assert!((wrap180(190.0) + 170.0).abs() < 1e-12);
        assert!((wrap180(-190.0) - 170.0).abs() < 1e-12);
        assert_eq!(wrap180(-180.0), 180.0);
        assert_eq!(wrap180(180.0), 180.0);
        assert!(wrap180(360.0).abs() < 1e-12);

        // 四元数 (w,x,y,z) -> 321 欧拉角（deg）
        let y90 = quat_to_euler_deg(FRAC_1_SQRT_2, 0.0, 0.0, FRAC_1_SQRT_2).unwrap();
        assert!((y90[2] - 90.0).abs() < 1e-9 && y90[0].abs() < 1e-9 && y90[1].abs() < 1e-9);
        let r90 = quat_to_euler_deg(FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 0.0).unwrap();
        assert!((r90[0] - 90.0).abs() < 1e-9);
        let p90 = quat_to_euler_deg(FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2, 0.0).unwrap();
        assert!((p90[1] - 90.0).abs() < 1e-9);
        assert!(quat_to_euler_deg(f64::NAN, 0.0, 0.0, 0.0).is_none());

        // ZOH：区间合并、裁到 win_end、零长度丢弃
        let iv = zoh_intervals(
            &[100, 200, 300, 500, 700, 900],
            &[true, false, true, true, false, true],
            1000,
        );
        assert_eq!(
            iv,
            vec![(100, 200), (300, 700), (900, 1000)],
            "300..500 and 500..700 are adjacent -> merged into 300..700"
        );
        assert_eq!(intervals_us(&iv), 600);
        assert!(in_intervals(&iv, 100));
        assert!(!in_intervals(&iv, 200));
        assert!(!in_intervals(&iv, 1000));
        assert!(
            zoh_intervals(&[100, 500], &[false, true], 500).is_empty(),
            "a zero-length trailing active interval at window end is dropped"
        );

        // 检查阈值边界（与模块头一致）
        assert_eq!(attitude_severity(2.0, 10.0), "ok");
        assert_eq!(attitude_severity(2.01, 1.0), "warn");
        assert_eq!(attitude_severity(1.0, 10.01), "warn");
        assert_eq!(attitude_severity(5.0, 25.0), "warn");
        assert_eq!(attitude_severity(5.01, 1.0), "error");
        assert_eq!(attitude_severity(1.0, 25.01), "error");
        assert_eq!(battery_severity(Some(3.5), None), "ok");
        assert_eq!(battery_severity(Some(3.49), None), "warn");
        assert_eq!(battery_severity(Some(3.2), None), "warn");
        assert_eq!(battery_severity(Some(3.19), None), "error");
        assert_eq!(battery_severity(None, Some(20.0)), "ok");
        assert_eq!(battery_severity(None, Some(19.99)), "warn");
        assert_eq!(battery_severity(None, Some(10.0)), "warn");
        assert_eq!(battery_severity(None, Some(9.99)), "error");
        assert_eq!(battery_severity(Some(3.4), Some(9.0)), "error");
        assert_eq!(battery_severity(None, None), "ok");
        assert_eq!(
            vibration_severity(Some(0.0), Some(0.0), Some(30.0), Some(30.0)),
            "ok"
        );
        assert_eq!(vibration_severity(Some(1.0), Some(0.0), None, None), "warn");
        assert_eq!(vibration_severity(None, Some(2.0), None, None), "warn");
        assert_eq!(vibration_severity(None, None, Some(30.01), None), "warn");
        assert_eq!(vibration_severity(None, None, None, Some(31.0)), "warn");
        assert_eq!(actuator_severity(4.99, 14.99), "ok");
        assert_eq!(actuator_severity(5.0, 0.0), "warn");
        assert_eq!(actuator_severity(0.0, 15.0), "warn");
        assert_eq!(actuator_severity(20.0, 0.0), "error");
        assert_eq!(actuator_severity(0.0, 30.0), "error");
        assert_eq!(ekf_severity(None), "ok");
        assert_eq!(ekf_severity(Some(1.0)), "ok");
        assert_eq!(ekf_severity(Some(1.0001)), "warn");
        assert_eq!(ekf_severity(Some(5.0)), "warn");
        assert_eq!(ekf_severity(Some(5.0001)), "error");
        assert_eq!(gps_severity(true, Some(6.0), Some(5.0)), "ok");
        assert_eq!(gps_severity(true, Some(5.99), Some(1.0)), "warn");
        assert_eq!(gps_severity(true, Some(10.0), Some(5.01)), "warn");
        assert_eq!(gps_severity(false, Some(10.0), Some(1.0)), "warn");
        assert_eq!(cpu_severity(Some(79.99)), "ok");
        assert_eq!(cpu_severity(Some(80.0)), "warn");
        assert_eq!(cpu_severity(Some(94.99)), "warn");
        assert_eq!(cpu_severity(Some(95.0)), "error");
        assert_eq!(cpu_severity(None), "ok");
        assert_eq!(text_event_severity(0, 0, 0), "info");
        assert_eq!(text_event_severity(3, 1, 0), "warn");
        assert_eq!(text_event_severity(3, 0, 1), "info");
        assert_eq!(text_event_severity(3, 0, 0), "ok");

        // 模式名表：按来源分表（lead 确认）
        assert_eq!(mode_name(ModeKind::Commander, 7), "OFFBOARD");
        assert_eq!(mode_name(ModeKind::Commander, 9), "RATTITUDE");
        assert_eq!(mode_name(ModeKind::Commander, 10), "AUTO_TAKEOFF");
        assert_eq!(mode_name(ModeKind::Commander, 11), "AUTO_LAND");
        assert_eq!(mode_name(ModeKind::Commander, 12), "FOLLOW");
        assert_eq!(mode_name(ModeKind::Commander, 13), "PRECLAND");
        assert_eq!(mode_name(ModeKind::Commander, 14), "ORBIT");
        assert_eq!(mode_name(ModeKind::Commander, 15), "VTOL_TAKEOFF");
        assert_eq!(mode_name(ModeKind::Commander, 16), "mode 16");
        assert_eq!(mode_name(ModeKind::NavNew, 6), "POSITION_SLOW");
        assert_eq!(mode_name(ModeKind::NavNew, 10), "ACRO");
        assert_eq!(mode_name(ModeKind::NavNew, 12), "DESCEND");
        assert_eq!(mode_name(ModeKind::NavNew, 14), "OFFBOARD");
        assert_eq!(mode_name(ModeKind::NavNew, 18), "AUTO_LAND");
        assert_eq!(mode_name(ModeKind::NavNew, 20), "AUTO_PRECLAND");
        assert_eq!(mode_name(ModeKind::NavNew, 23), "EXTERNAL1");
        assert_eq!(mode_name(ModeKind::NavNew, 30), "EXTERNAL8");
        assert_eq!(mode_name(ModeKind::NavNew, 31), "mode 31");
        assert_eq!(mode_name(ModeKind::NavNew, 7), "mode 7");
        assert_eq!(mode_name(ModeKind::NavOld, 7), "DESCEND");
        assert_eq!(mode_name(ModeKind::NavOld, 9), "OFFBOARD");
        assert_eq!(mode_name(ModeKind::NavOld, 14), "AUTO_PRECLAND");
        assert_eq!(mode_name(ModeKind::NavOld, 17), "EXTERNAL1");
        assert_eq!(mode_name(ModeKind::NavOld, 24), "EXTERNAL8");
        assert_eq!(mode_name(ModeKind::NavOld, 25), "mode 25");
    }

    #[test]
    fn window_resolution_bad_params_and_empty_window_synthetic() {
        let mut b = B::new();
        b.anchor(us(10.0), us(20.0));
        let lf = b.build();

        let full = ok(&lf, json!({}));
        assert_eq!(full["log"]["start_s"], 10.0);
        assert_eq!(full["log"]["end_s"], 20.0);
        assert_eq!(full["window"]["start_s"], 10.0);
        assert_eq!(full["window"]["end_s"], 20.0);
        assert_eq!(full["window"]["duration_s"], 10.0);
        assert_eq!(full["window"]["whole"], true);
        assert_eq!(full["window"]["clipped"], false);
        assert!(full["window"]["requested_start_s"].is_null());
        assert!(full["window"]["requested_end_s"].is_null());

        // 只给起点：终点取日志端点；请求值回显
        let w = ok(&lf, json!({"time_start_s": 12.0}));
        assert_eq!(w["window"]["start_s"], 12.0);
        assert_eq!(w["window"]["end_s"], 20.0);
        assert_eq!(w["window"]["duration_s"], 8.0);
        assert_eq!(w["window"]["whole"], false);
        assert_eq!(w["window"]["clipped"], false);
        assert_eq!(w["window"]["requested_start_s"], 12.0);
        assert!(w["window"]["requested_end_s"].is_null());
        // 只给终点：起点取日志起点
        let w = ok(&lf, json!({"time_end_s": 18.0}));
        assert_eq!(w["window"]["start_s"], 10.0);
        assert_eq!(w["window"]["end_s"], 18.0);
        assert!(w["window"]["requested_start_s"].is_null());
        assert_eq!(w["window"]["requested_end_s"], 18.0);
        // 请求值越界被夹取 -> clipped=true
        let w = ok(&lf, json!({"time_start_s": 0.0, "time_end_s": 15.0}));
        assert_eq!(w["window"]["start_s"], 10.0);
        assert_eq!(w["window"]["end_s"], 15.0);
        assert_eq!(w["window"]["clipped"], true);
        assert_eq!(w["window"]["whole"], false);
        assert_eq!(w["window"]["requested_start_s"], 0.0);
        // 请求值正好等于端点 -> whole=true, clipped=false
        let w = ok(&lf, json!({"time_start_s": 10.0, "time_end_s": 20.0}));
        assert_eq!(w["window"]["whole"], true);
        assert_eq!(w["window"]["clipped"], false);
        assert_eq!(w["window"]["requested_start_s"], 10.0);

        // 窗口内无样本：合法窗口但所有数据块 null / charts null / warning 说明
        let e = ok(&lf, json!({"time_start_s": 11.0, "time_end_s": 14.0}));
        assert_eq!(e["window"]["start_s"], 11.0);
        assert_eq!(e["window"]["end_s"], 14.0);
        assert!(e["summary"]["cpu"].is_null());
        for k in [
            "attitude",
            "altitude",
            "velocity",
            "battery",
            "actuators",
            "vibration",
            "ekf",
            "gps",
            "rc",
            "cpu",
        ] {
            assert!(
                e["charts"][k].is_null(),
                "charts.{k} should be null when there are no samples in the window"
            );
        }
        let warns = e["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let empty_prefix = i18n::tr!(
            "be.lt_review.px4_review.warn_topics_empty",
            "items" => "__items__"
        );
        let empty_prefix = empty_prefix.split("__items__").next().unwrap();
        assert!(
            warns.contains(empty_prefix) && warns.contains("CPU"),
            "warning: {warns}"
        );
        assert_eq!(sev(&e, "cpu"), "info");
        assert_eq!(sev(&e, "log_integrity"), "ok");

        // 坏参数 -> BadParams（中文原因）
        for bad in [
            json!({"time_start_s": "x"}),
            json!({"time_end_s": true}),
            json!({"time_start_s": [1.0]}),
            json!({"max_points": "500"}),
            json!({"time_start_s": 15.0, "time_end_s": 15.0}),
            json!({"time_start_s": 18.0, "time_end_s": 12.0}),
            json!({"time_start_s": 25.0, "time_end_s": 30.0}),
            json!({"time_end_s": 5.0}),
            json!({"time_start_s": 20.0}),
            json!({"time_start_s": 0.0, "time_end_s": 0.00000001}),
        ] {
            let err = run_syn(&lf, bad.clone()).expect_err(&format!("{bad} should be BadParams"));
            assert_eq!(err.code(), "bad_params", "{bad}: {err:?}");
            assert!(
                err.to_string().chars().any(|c| c as u32 > 127),
                "the reason should be localized: {err}"
            );
        }
        assert_eq!(
            run_syn(&lf, json!([1, 2])).unwrap_err().code(),
            "bad_params",
            "top level is not an object"
        );

        // max_points 解析：四舍五入后 clamp 200..=2000
        assert_eq!(parse_max_points(&json!({})).unwrap(), 1600);
        assert_eq!(
            parse_max_points(&json!({"max_points": 333.4})).unwrap(),
            333
        );
        assert_eq!(
            parse_max_points(&json!({"max_points": 199.6})).unwrap(),
            200
        );
        assert_eq!(parse_max_points(&json!({"max_points": 100})).unwrap(), 200);
        assert_eq!(
            parse_max_points(&json!({"max_points": 5000})).unwrap(),
            2000
        );
        assert_eq!(parse_max_points(&json!({"max_points": -5})).unwrap(), 200);
        assert!(parse_max_points(&json!({"max_points": "x"})).is_err());
    }

    #[test]
    fn modes_zoh_and_source_tables_synthetic() {
        // commander_state：POSCTL -> AUTO_MISSION -> POSCTL；armed/flight 用 ZOH
        let mut b = B::new();
        b.anchor(us(0.0), us(6.0));
        let cmd = b.topic("commander_state", &["main_state"]);
        for (t, c) in [(1.0, 2.0), (2.0, 2.0), (3.0, 3.0), (4.0, 3.0), (5.0, 2.0)] {
            b.push(cmd, us(t), &[c]);
        }
        let arm = b.topic("actuator_armed", &["armed"]);
        for (t, a) in [(0.0, 1.0), (2.0, 0.0), (3.0, 1.0), (5.0, 0.0)] {
            b.push(arm, us(t), &[a]);
        }
        let land = b.topic("vehicle_land_detected", &["landed"]);
        for (t, l) in [(0.5, 1.0), (1.0, 0.0), (4.5, 1.0)] {
            b.push(land, us(t), &[l]);
        }
        let lf = b.build();
        let out = ok(&lf, json!({}));
        let names: Vec<&str> = out["modes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["POSCTL", "MISSION", "POSCTL"],
            "commander table: 3=MISSION"
        );
        assert_eq!(out["modes"][0]["start_s"], 1.0);
        assert_eq!(out["modes"][0]["end_s"], 3.0);
        assert_eq!(out["modes"][1]["start_s"], 3.0);
        assert_eq!(out["modes"][1]["end_s"], 5.0);
        assert_eq!(out["modes"][2]["start_s"], 5.0);
        assert_eq!(
            out["modes"][2]["end_s"], 6.0,
            "the last segment ends at window.end_s"
        );
        assert_eq!(out["modes"][0]["duration_s"], 2.0);
        assert_eq!(out["summary"]["mode_count"], 3);
        // 窗口起点 = min 非零时间戳 = 0.5s（t=0 的 armed 样本在窗口外）-> armed 只剩 [3,5]=2.0
        assert_eq!(
            out["summary"]["armed_s"], 2.0,
            "[3,5] (the t=0 sample is outside time_range)"
        );
        assert_eq!(out["summary"]["flight_s"], 3.5, "[1,4.5]");
        assert_eq!(sev(&out, "arming"), "ok");
        assert!(check_msg(&out, "modes").contains(&i18n::tr!(
            "be.lt_review.px4_review.check.modes.msg",
            "count" => 3,
            "chain" => "POSCTL → MISSION → POSCTL"
        )));

        // 时间窗裁剪 ZOH（窗口 [1.0, 4.6]）：armed 只剩 [3,4.6]=1.6；flight [1,4.5]=3.5；模式从窗口内首个采样时间起
        let w = ok(&lf, json!({"time_start_s": 1.0, "time_end_s": 4.6}));
        assert!(
            (w["summary"]["armed_s"].as_f64().unwrap() - 1.6).abs() < 1e-9,
            "armed={}",
            w["summary"]["armed_s"]
        );
        assert!(
            (w["summary"]["flight_s"].as_f64().unwrap() - 3.5).abs() < 1e-9,
            "flight={}",
            w["summary"]["flight_s"]
        );
        let wn: Vec<&str> = w["modes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(wn, vec!["POSCTL", "MISSION"]);
        assert_eq!(w["modes"][0]["start_s"], 1.0);
        assert_eq!(w["modes"][1]["end_s"], 4.6);

        // 同一时刻连续不同码：首段零长度丢弃，合并到最后一个码
        let mut b = B::new();
        b.anchor(us(1.0), us(3.0));
        let cmd = b.topic("commander_state", &["main_state"]);
        b.push(cmd, us(1.0), &[0.0]);
        b.push(cmd, us(1.0), &[2.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["modes"].as_array().unwrap().len(), 1);
        assert_eq!(out["modes"][0]["name"], "POSCTL");
        assert_eq!(out["modes"][0]["start_s"], 1.0);
        assert_eq!(out["modes"][0]["end_s"], 3.0);
        assert!(out["modes"][0]["duration_s"].as_f64().unwrap() > 0.0);

        // 无 commander_state：vehicle_status.nav_state 旧表（无 nav_state_timestamp 字段）
        // 注意：t=0 的样本不参与 time_range（窗口起点取 0.5s），所以首个状态样本放在 0.6s。
        let mut b = B::new();
        b.anchor(us(0.5), us(4.0));
        let st = b.topic("vehicle_status", &["nav_state", "arming_state"]);
        b.push(st, us(0.6), &[7.0, 0.0]);
        b.push(st, us(2.0), &[9.0, 0.0]);
        let out = ok(&b.build(), json!({}));
        let names: Vec<&str> = out["modes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["DESCEND", "OFFBOARD"],
            "old nav table: 7=DESCEND, 9=OFFBOARD"
        );
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            warns.contains(&i18n::tr!(
                "be.lt_review.px4_review.warn_mode_source_nav",
                "which" => i18n::tr!("be.lt_review.px4_review.warn_mode_which_old")
            )),
            "warning: {warns}"
        );
        assert_eq!(out["summary"]["armed_s"], 0.0);

        // 含 nav_state_timestamp -> 新表：14=OFFBOARD, 18=AUTO_LAND
        let mut b = B::new();
        b.anchor(us(0.5), us(4.0));
        let st = b.topic("vehicle_status", &["nav_state", "nav_state_timestamp"]);
        b.push(st, us(0.6), &[14.0, 0.0]);
        b.push(st, us(2.0), &[18.0, 0.0]);
        let out = ok(&b.build(), json!({}));
        let names: Vec<&str> = out["modes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["OFFBOARD", "AUTO_LAND"],
            "new nav table: 14=OFFBOARD, 18=AUTO_LAND"
        );
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            warns.contains(&i18n::tr!(
                "be.lt_review.px4_review.warn_mode_source_nav",
                "which" => i18n::tr!("be.lt_review.px4_review.warn_mode_which_new")
            )),
            "warning: {warns}"
        );

        // 无任何模式来源 -> 空模式、info
        let mut b = B::new();
        b.anchor(us(1.0), us(2.0));
        let out = ok(&b.build(), json!({}));
        assert!(out["modes"].as_array().unwrap().is_empty());
        assert_eq!(out["summary"]["mode_count"], 0);
        assert_eq!(sev(&out, "modes"), "info");
    }

    #[test]
    fn failsafe_priority_and_fallback_synthetic() {
        // 1) vehicle_status.failsafe=0 + failsafe_flags 的 mode_req_*/常真位 -> false（不误报）
        let mut b = B::new();
        b.anchor(us(0.0), us(4.0));
        let st = b.topic("vehicle_status", &["failsafe"]);
        b.push(st, us(1.0), &[0.0]);
        let ff = b.topic(
            "failsafe_flags",
            &[
                "mode_req_manual_control",
                "auto_mission_missing",
                "offboard_control_signal_lost",
                "global_position_invalid",
                "global_position_invalid_relaxed",
                "home_position_invalid",
                "home_position_invalid_relaxed",
                "battery_warning",
            ],
        );
        b.push(ff, us(1.0), &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["failsafe_triggered"], false);
        assert_eq!(sev(&out, "failsafe"), "ok");
        assert!(check_detail(&out, "failsafe").contains("vehicle_status.failsafe"));

        // 2) 无 vehicle_status.failsafe 字段 -> 回退 failsafe_flags；battery_warning 触发 -> true/warn
        let mut b = B::new();
        b.anchor(us(0.0), us(4.0));
        let ff = b.topic(
            "failsafe_flags",
            &[
                "mode_req_manual_control",
                "battery_warning",
                "auto_mission_missing",
            ],
        );
        b.push(ff, us(1.0), &[1.0, 1.0, 1.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["failsafe_triggered"], true);
        assert_eq!(sev(&out, "failsafe"), "warn");
        assert!(check_detail(&out, "failsafe").contains("battery_warning"));

        // 3) 回退时只有 mode_req_*/常真位 -> false
        let mut b = B::new();
        b.anchor(us(0.0), us(4.0));
        let ff = b.topic(
            "failsafe_flags",
            &[
                "mode_req_manual_control",
                "auto_mission_missing",
                "global_position_invalid",
            ],
        );
        b.push(ff, us(1.0), &[1.0, 1.0, 1.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["failsafe_triggered"], false);

        // 4) vehicle_status.failsafe 非零 -> true/warn（即使 failsafe_flags 全 0）
        let mut b = B::new();
        b.anchor(us(0.0), us(4.0));
        let st = b.topic("vehicle_status", &["failsafe"]);
        b.push(st, us(1.0), &[0.0]);
        b.push(st, us(2.0), &[1.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["failsafe_triggered"], true);
        assert_eq!(sev(&out, "failsafe"), "warn");

        // 5) failsafe=0 但 failsafe_and_user_took_over=1 -> true
        let mut b = B::new();
        b.anchor(us(0.0), us(4.0));
        let st = b.topic(
            "vehicle_status",
            &["failsafe", "failsafe_and_user_took_over"],
        );
        b.push(st, us(1.0), &[0.0, 1.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["failsafe_triggered"], true);

        // 6) 两者都无 -> null -> info
        let mut b = B::new();
        b.anchor(us(1.0), us(4.0));
        let out = ok(&b.build(), json!({}));
        assert!(out["summary"]["events"]["failsafe_triggered"].is_null());
        assert_eq!(sev(&out, "failsafe"), "info");
    }

    #[test]
    fn battery_summary_and_check_synthetic() {
        // 实测电芯：仅 cell0/1 >0.5 -> cells=2；min_cell=3.55；其余统计
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let bt = b.topic(
            "battery_status",
            &[
                "voltage_v",
                "current_a",
                "discharged_mah",
                "remaining",
                "voltage_cell_v[0]",
                "voltage_cell_v[1]",
                "voltage_cell_v[2]",
                "voltage_cell_v[3]",
                "max_cell_voltage_delta",
            ],
        );
        b.push(
            bt,
            us(0.5),
            &[7.3, 10.0, 100.0, 0.80, 3.70, 3.60, 0.0, 0.0, 0.05],
        );
        b.push(
            bt,
            us(1.0),
            &[7.2, 20.0, 150.0, 0.38, 3.65, 3.55, 0.0, 0.0, 0.08],
        );
        let out = ok(&b.build(), json!({}));
        let btj = &out["summary"]["battery"];
        assert_eq!(btj["cells"], 2);
        assert_eq!(btj["min_cell_voltage_v"], 3.55);
        assert_eq!(btj["min_voltage_v"], 7.2);
        assert_eq!(btj["max_voltage_v"], 7.3);
        assert_eq!(btj["max_current_a"], 20.0);
        assert_eq!(btj["mean_current_a"], 15.0);
        assert_eq!(btj["consumed_mah"], 50.0);
        assert_eq!(btj["remaining_start_pct"], 80.0);
        assert_eq!(btj["remaining_min_pct"], 38.0);
        assert_eq!(btj["max_cell_delta_v"], 0.08);
        assert_eq!(btj["max_power_w"], 7.2 * 20.0);
        assert_eq!(btj["sample_count"], 2);
        assert_eq!(
            sev(&out, "battery"),
            "ok",
            "3.55V does not trigger the <3.5 warning"
        );
        assert!(check_msg(&out, "battery").contains("3.55"));
        // chart 与 summary 同口径
        let bc = &out["charts"]["battery"];
        assert_eq!(bc["voltage_v"], json!([7.3, 7.2]));
        assert_eq!(bc["remaining_pct"], json!([80.0, 38.0]));
        assert_eq!(bc["power_w"], json!([73.0, 7.2 * 20.0]));
        assert_eq!(bc["consumed_mah"], json!([100.0, 150.0]));

        // 电芯字段存在但全 0 -> cells=0、min_cell null；估算 3 串：13/3=4.33；remaining 10% -> warn
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let bt = b.topic(
            "battery_status",
            &[
                "voltage_v",
                "remaining",
                "voltage_cell_v[0]",
                "voltage_cell_v[1]",
            ],
        );
        b.push(bt, us(0.5), &[13.0, 0.10, 0.0, 0.0]);
        b.push(bt, us(1.0), &[14.0, 0.10, 0.0, 0.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["battery"]["cells"], 0);
        assert!(out["summary"]["battery"]["min_cell_voltage_v"].is_null());
        assert_eq!(sev(&out, "battery"), "warn");
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            warns.contains(&i18n::tr!(
                "be.lt_review.px4_review.warn_battery_cells_zero"
            )),
            "warning: {warns}"
        );

        // 实测低电芯 3.1V -> error
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let bt = b.topic(
            "battery_status",
            &["voltage_v", "remaining", "voltage_cell_v[0]"],
        );
        b.push(bt, us(0.5), &[3.1, 0.5, 3.1]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["battery"]["cells"], 1);
        assert_eq!(out["summary"]["battery"]["min_cell_voltage_v"], 3.1);
        assert_eq!(sev(&out, "battery"), "error");
        assert!(check_msg(&out, "battery").contains("3.10"));
    }

    #[test]
    fn actuator_semantics_synthetic() {
        // motors：NaN 通道不计；3 个有效通道；饱和/不均衡/均值
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let m = b.topic(
            "actuator_motors",
            &["control[0]", "control[1]", "control[2]", "control[3]"],
        );
        b.push(m, us(1.0), &[0.5, 0.1, 0.95, f64::NAN]);
        b.push(m, us(1.5), &[0.2, 0.3, 0.4, f64::NAN]);
        let out = ok(&b.build(), json!({}));
        let a = &out["summary"]["actuators"];
        assert_eq!(a["source"], "actuator_motors");
        assert_eq!(a["unit"], "normalized");
        assert_eq!(
            a["channels"], 3,
            "control[3] all NaN is not counted in channels"
        );
        assert_eq!(a["sample_count"], 2);
        assert!((a["max_pct"].as_f64().unwrap() - 95.0).abs() < 1e-9);
        assert!((a["mean_pct"].as_f64().unwrap() - 245.0 / 6.0).abs() < 1e-9);
        assert!((a["min_channel_mean_pct"].as_f64().unwrap() - 20.0).abs() < 1e-9);
        assert!((a["max_channel_mean_pct"].as_f64().unwrap() - 67.5).abs() < 1e-9);
        assert!((a["imbalance_pct"].as_f64().unwrap() - 52.5).abs() < 1e-9);
        assert!((a["saturation_time_pct"].as_f64().unwrap() - 50.0).abs() < 1e-9);
        assert_eq!(sev(&out, "actuators"), "error", "saturation 50% >= 20%");
        assert_eq!(
            out["charts"]["actuators"]["labels"],
            json!(["M1", "M2", "M3"])
        );
        assert_eq!(out["charts"]["actuators"]["channels"][0][0], 50.0);
        assert_eq!(out["charts"]["actuators"]["unit"], "normalized");

        // PWM outputs：noutputs=8，pct=clamp((v-1000)/10,0,100)
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let names: Vec<String> = (0..8).map(|i| format!("output[{i}]")).collect();
        let mut fields: Vec<&str> = vec!["noutputs"];
        for n in &names {
            fields.push(n.as_str());
        }
        let o = b.topic("actuator_outputs", &fields);
        b.push(
            o,
            us(1.0),
            &[8.0, 900.0, 1000.0, 1500.0, 1950.0, 0.0, 0.0, 0.0, 0.0],
        );
        let out = ok(&b.build(), json!({}));
        let a = &out["summary"]["actuators"];
        assert_eq!(a["source"], "actuator_outputs");
        assert_eq!(a["unit"], "pwm_us");
        assert_eq!(a["channels"], 8);
        assert_eq!(a["max_pct"], 95.0);
        assert_eq!(a["saturation_time_pct"], 100.0);
        assert_eq!(a["min_channel_mean_pct"], 0.0);
        assert_eq!(a["max_channel_mean_pct"], 95.0);
        assert_eq!(sev(&out, "actuators"), "error");
        let chs = out["charts"]["actuators"]["channels"].as_array().unwrap();
        assert_eq!(chs.len(), 8);
        assert_eq!(chs[0][0], 0.0, "900us -> clamp 0");
        assert_eq!(chs[1][0], 0.0, "1000us -> 0");
        assert_eq!(chs[2][0], 50.0);
        assert_eq!(chs[3][0], 95.0);
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            warns.contains(&i18n::tr!("be.lt_review.px4_review.warn_actuators_pwm")),
            "warning: {warns}"
        );

        // 归一化 outputs 回退（max<=2 -> v*100）
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let o = b.topic(
            "actuator_outputs",
            &["noutputs", "output[0]", "output[1]", "output[2]"],
        );
        b.push(o, us(1.0), &[3.0, 0.1, 0.2, 0.3]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["actuators"]["unit"], "normalized");
        assert_eq!(out["summary"]["actuators"]["channels"], 3);
        assert_eq!(out["summary"]["actuators"]["max_pct"], 30.0);
        assert_eq!(out["summary"]["actuators"]["imbalance_pct"], 20.0);

        // motors 全零 -> channels=0，summary 对象保留、chart=null、check info
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let m = b.topic("actuator_motors", &["control[0]", "control[1]"]);
        b.push(m, us(1.0), &[0.0, 0.0]);
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["actuators"]["channels"], 0);
        assert!(out["charts"]["actuators"].is_null());
        assert_eq!(sev(&out, "actuators"), "info");
    }

    #[test]
    fn attitude_tracking_synthetic() {
        fn build(err_roll_deg: f64, sp_times: &[f64], armed: Option<(f64, f64)>) -> LogFile {
            let mut b = B::new();
            let end = 24.0f64.max(13.0);
            b.anchor(us(1.0), us(end));
            let att = b.topic("vehicle_attitude", &["q[0]", "q[1]", "q[2]", "q[3]"]);
            let sp = b.topic(
                "vehicle_attitude_setpoint",
                &["q_d[0]", "q_d[1]", "q_d[2]", "q_d[3]"],
            );
            let a = err_roll_deg.to_radians();
            let (sw, sx) = ((a / 2.0).cos(), (a / 2.0).sin());
            let n = if armed.is_some() { 22 } else { 12 };
            for k in 0..n {
                let t = 1.0 + k as f64;
                let deg = match armed {
                    Some((arm_t, _)) => {
                        if t < arm_t {
                            10.0
                        } else {
                            1.0
                        }
                    }
                    None => err_roll_deg,
                };
                let a2 = deg.to_radians();
                b.push(att, us(t), &[(a2 / 2.0).cos(), (a2 / 2.0).sin(), 0.0, 0.0]);
            }
            let _ = (sw, sx);
            for &t in sp_times {
                b.push(sp, us(t), &[1.0, 0.0, 0.0, 0.0]);
            }
            if let Some((arm_t, disarm_t)) = armed {
                let arm = b.topic("actuator_armed", &["armed"]);
                b.push(arm, us(arm_t), &[1.0]);
                b.push(arm, us(disarm_t), &[0.0]);
            }
            b.build()
        }
        let all: Vec<f64> = (0..12).map(|k| 1.0 + k as f64).collect();

        // 2° roll 误差：rms=2/sqrt2=1.414, max=2 -> ok
        let out = ok(&build(2.0, &all, None), json!({}));
        assert_eq!(sev(&out, "attitude_tracking"), "ok");
        let m = check_msg(&out, "attitude_tracking");
        assert!(
            m.contains(&i18n::tr!(
                "be.lt_review.px4_review.check.attitude.msg",
                "rms" => "1.41",
                "max" => "2.00",
                "scope" => i18n::tr!("be.lt_review.px4_review.check.attitude.scope_window"),
                "pairs" => 12
            )),
            "message: {m}"
        );
        assert!((out["charts"]["attitude"]["roll_deg"][0].as_f64().unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(out["charts"]["attitude"]["pitch_deg"][0], 0.0);
        assert_eq!(out["charts"]["attitude"]["roll_sp_deg"][0], 0.0);

        // 4° 误差：rms=2.828, max=4 -> warn
        let out = ok(&build(4.0, &all, None), json!({}));
        assert_eq!(sev(&out, "attitude_tracking"), "warn");
        assert!(check_msg(&out, "attitude_tracking").contains("RMS 2.83"));
        // 8° 误差：rms=5.657, max=8 -> error（rms>5）
        let out = ok(&build(8.0, &all, None), json!({}));
        assert_eq!(sev(&out, "attitude_tracking"), "error");
        assert!(check_msg(&out, "attitude_tracking").contains("RMS 5.66"));

        // 设定样本不足（只有 1 对）-> info；超 0.25s 的设定点写 null
        let out = ok(&build(2.0, &[1.0], None), json!({}));
        assert_eq!(sev(&out, "attitude_tracking"), "info");
        assert_eq!(out["charts"]["attitude"]["roll_sp_deg"][0], 0.0);
        assert!(
            out["charts"]["attitude"]["roll_sp_deg"][2].is_null(),
            "1s away from the setpoint > 0.25s -> null"
        );

        // armed 优先：解锁段（11..22s）误差 1°（12 对 >=10）-> 使用 armed 配对 -> ok；否则全量会 error
        let all22: Vec<f64> = (0..22).map(|k| 1.0 + k as f64).collect();
        let out = ok(&build(10.0, &all22, Some((11.0, 25.0))), json!({}));
        assert_eq!(sev(&out, "attitude_tracking"), "ok");
        let m = check_msg(&out, "attitude_tracking");
        assert!(
            m.contains(&i18n::tr!(
                "be.lt_review.px4_review.check.attitude.msg",
                "rms" => "0.71",
                "max" => "1.00",
                "scope" => i18n::tr!("be.lt_review.px4_review.check.attitude.scope_armed"),
                "pairs" => 12
            )),
            "message: {m}"
        );
        assert!(m.contains("RMS 0.71"), "message: {m}");
    }

    #[test]
    fn nonfinite_and_empty_log_synthetic() {
        // 空 ULog（无记录）：不 panic、全 null、12 条检查仍在
        let lf = LogFile::with_kind(FileKind::Ulog);
        let out = ok(&lf, json!({}));
        assert_eq!(out["schema"], 1);
        assert_eq!(out["log"]["start_s"], 0.0);
        assert_eq!(out["window"]["whole"], true);
        assert_eq!(out["window"]["duration_s"], 0.0);
        assert!(out["summary"]["battery"].is_null());
        assert!(out["modes"].as_array().unwrap().is_empty());
        assert_eq!(out["checks"].as_array().unwrap().len(), 12);
        for k in [
            "attitude",
            "altitude",
            "velocity",
            "battery",
            "actuators",
            "vibration",
            "ekf",
            "gps",
            "rc",
            "cpu",
        ] {
            assert!(
                out["charts"][k].is_null(),
                "empty log: charts.{k} should be null"
            );
        }
        assert!(!out["warnings"].as_array().unwrap().is_empty());
        assert_eq!(sev(&out, "log_integrity"), "ok");
        assert_eq!(sev(&out, "arming"), "info");
        // 空日志带时间窗参数 -> BadParams（没有可用时间戳）
        assert_eq!(
            run_syn(&lf, json!({"time_start_s": 1.0}))
                .unwrap_err()
                .code(),
            "bad_params"
        );

        // EKF 含 NaN/Inf：统计跳过、max 取有限值、non_finite_samples 计数、曲线写 null、over_one 0/1
        let mut b = B::new();
        b.anchor(us(0.0), us(3.0));
        let est = b.topic("estimator_status", &["pos_test_ratio", "hdg_test_ratio"]);
        b.push(est, us(1.0), &[0.5, f64::INFINITY]);
        b.push(est, us(2.0), &[f64::NAN, 2.5]);
        let out = ok(&b.build(), json!({}));
        let e = &out["summary"]["ekf"];
        assert_eq!(e["source"], "estimator_status");
        assert_eq!(e["max_ratio"], 2.5);
        assert_eq!(e["max_ratio_field"], "hdg");
        assert_eq!(e["ratios"]["pos"], 0.5);
        assert_eq!(e["ratios"]["hdg"], 2.5);
        assert!(e["ratios"]["vel"].is_null());
        assert_eq!(e["over_one_fields"], json!(["hdg"]));
        assert_eq!(e["non_finite_samples"], 2);
        assert_eq!(sev(&out, "ekf_innovation"), "warn");
        let ec = &out["charts"]["ekf"];
        assert_eq!(ec["ratios"]["pos"], json!([0.5, null]));
        assert_eq!(ec["ratios"]["hdg"], json!([null, 2.5]));
        assert!(ec["ratios"]["vel"].is_null());
        assert_eq!(ec["over_one"], json!([0, 1]));
        let s = serde_json::to_string(&out).unwrap();
        assert!(
            serde_json::from_str::<Value>(&s).is_ok(),
            "JSON contains no bare NaN/Infinity"
        );
        assert!(!s.contains(":NaN") && !s.contains(":inf") && !s.contains(":infinity"));
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(warns.contains("NaN/Inf"), "warning: {warns}");
    }

    #[test]
    fn events_text_selection_synthetic() {
        let mut b = B::new();
        b.anchor(us(0.5), us(100.0));
        let mut lf = b.build();
        lf.text.clear();
        // 60 条：前 30 info、接着 15 warn、最后 15 error（按时间）；应优先选全部 error+warn(30) + 最早 20 info
        for i in 0..60u64 {
            let t = us(1.0 + i as f64 * 0.5);
            let (level, txt) = if i < 30 {
                (EventLevel::Info, format!("info {i}"))
            } else if i < 45 {
                (EventLevel::Warn, format!("warn {i}"))
            } else {
                (EventLevel::Error, format!("err {i}"))
            };
            lf.text.push(logparse::TextEvent {
                time_us: t,
                level,
                text: txt,
            });
        }
        let out = ok(&lf, json!({}));
        assert_eq!(out["summary"]["events"]["text_total"], 60);
        assert_eq!(out["summary"]["events"]["text_errors"], 15);
        assert_eq!(out["summary"]["events"]["text_warnings"], 15);
        let texts = out["events"]["text"].as_array().unwrap();
        assert_eq!(texts.len(), 50, "at most 50 entries");
        let levels: Vec<&str> = texts.iter().map(|e| e["level"].as_str().unwrap()).collect();
        assert_eq!(levels.iter().filter(|l| **l == "error").count(), 15);
        assert_eq!(levels.iter().filter(|l| **l == "warn").count(), 15);
        assert_eq!(levels.iter().filter(|l| **l == "info").count(), 20);
        // 输出按时间升序；入选 info 为最早的 20 条
        let mut prev = f64::NEG_INFINITY;
        for e in texts {
            let t = e["t_s"].as_f64().unwrap();
            assert!(t >= prev, "events.text is not sorted ascending by time");
            prev = t;
        }
        let infos: Vec<&str> = texts
            .iter()
            .filter(|e| e["level"] == "info")
            .map(|e| e["message"].as_str().unwrap())
            .collect();
        assert_eq!(infos[0], "info 0");
        assert_eq!(infos[19], "info 19");
        assert_eq!(sev(&out, "text_events"), "warn");

        // 窗口外文本不计入
        let w = ok(&lf, json!({"time_start_s": 1.0, "time_end_s": 5.0}));
        assert_eq!(
            w["summary"]["events"]["text_total"], 9,
            "1.0..5.0s has 9 points at 0.5s spacing"
        );
        assert_eq!(w["summary"]["events"]["text_errors"], 0);
        assert_eq!(sev(&w, "text_events"), "ok");

        // 无文本事件 -> info
        let mut b = B::new();
        b.anchor(us(0.5), us(2.0));
        let out = ok(&b.build(), json!({}));
        assert_eq!(out["summary"]["events"]["text_total"], 0);
        assert_eq!(sev(&out, "text_events"), "info");
    }

    #[test]
    fn rc_manual_fallback_and_logical_topics() {
        // manual_control_setpoint 回退（无 input_rc）
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let mc = b.topic(
            "manual_control_setpoint",
            &["roll", "pitch", "yaw", "throttle"],
        );
        b.push(mc, us(0.5), &[0.1, -0.2, 0.3, -0.5]);
        b.push(mc, us(1.0), &[0.2, -0.1, 0.4, -0.6]);
        let out = ok(&b.build(), json!({}));
        let r = &out["summary"]["rc"];
        assert_eq!(r["source"], "manual_control_setpoint");
        assert_eq!(r["channel_count"], 4);
        assert!(r["rssi_min"].is_null() && r["rssi_max"].is_null());
        assert_eq!(r["rc_lost_any"], false);
        assert_eq!(r["sample_count"], 2);
        let rc = &out["charts"]["rc"];
        assert_eq!(rc["labels"], json!(["Roll", "Pitch", "Yaw", "Throttle"]));
        assert!(rc["rssi"].is_null());
        assert_eq!(rc["channels"].as_array().unwrap().len(), 4);
        assert_eq!(rc["channels"][0], json!([0.1, 0.2]));
        assert_eq!(rc["channels"][3], json!([-0.5, -0.6]));

        // input_rc：channel_count=16 但 values 字段仅 2 个 -> chart 2 通道；rc_lost 任一为真；rssi
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let rc = b.topic(
            "input_rc",
            &[
                "channel_count",
                "values[0]",
                "values[1]",
                "rc_lost",
                "rc_failsafe",
                "rssi",
            ],
        );
        b.push(rc, us(0.5), &[16.0, 1500.0, 1600.0, 0.0, 0.0, 45.0]);
        b.push(rc, us(1.0), &[16.0, 1400.0, 1700.0, 1.0, 0.0, 46.0]);
        let out = ok(&b.build(), json!({}));
        let r = &out["summary"]["rc"];
        assert_eq!(r["source"], "input_rc");
        assert_eq!(r["channel_count"], 16);
        assert_eq!(r["rc_lost_any"], true);
        assert_eq!(r["rssi_min"], 45.0);
        assert_eq!(r["rssi_max"], 46.0);
        let ch = &out["charts"]["rc"];
        assert_eq!(ch["labels"], json!(["CH1", "CH2"]));
        assert_eq!(ch["channels"][1], json!([1600.0, 1700.0]));
        assert_eq!(ch["rssi"], json!([45.0, 46.0]));

        // logical_topic_count：多实例后缀归并；真实数字后缀 actuator_controls_0/_3 不归并
        let mut b = B::new();
        for n in [
            "estimator_status_0",
            "estimator_status_1",
            "vehicle_imu_status_0",
            "vehicle_imu_status_1",
            "actuator_outputs_0",
            "actuator_outputs_2",
            "actuator_controls_0",
            "actuator_controls_3",
            "vehicle_attitude",
        ] {
            let id = b.topic(n, &["timestamp"]);
            b.push(id, us(1.0), &[1.0]);
        }
        let lf = b.build();
        assert_eq!(
            logical_topic_count(&lf),
            6,
            "estimator_status/vehicle_imu_status/actuator_outputs are merged; actuator_controls_0/_3 are kept"
        );
    }

    #[test]
    fn vibration_sources_and_priority_synthetic() {
        fn add_sensor(b: &mut B) {
            let sc = b.topic(
                "sensor_combined",
                &[
                    "accelerometer_m_s2[0]",
                    "accelerometer_m_s2[1]",
                    "accelerometer_m_s2[2]",
                    "gyro_rad[0]",
                    "gyro_rad[1]",
                    "gyro_rad[2]",
                ],
            );
            b.push(sc, us(0.5), &[0.0, 0.0, 9.81, 0.0, 0.0, 0.5]);
            b.push(sc, us(1.0), &[0.0, 0.0, 9.81, 0.0, 0.0, 0.5]);
        }
        // 仅 sensor_combined -> source=sensor_combined；accel rms/max、gyro max 可算；clip/vibe null
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        add_sensor(&mut b);
        let out = ok(&b.build(), json!({}));
        let v = &out["summary"]["vibration"];
        assert_eq!(v["source"], "sensor_combined");
        assert!(v["vibe_max"].is_null());
        assert!(v["accel_clip_total"].is_null() && v["gyro_clip_total"].is_null());
        assert!((v["accel_rms_mps2"].as_f64().unwrap() - 9.81).abs() < 1e-9);
        assert!((v["accel_max_mps2"].as_f64().unwrap() - 9.81).abs() < 1e-9);
        assert!((v["gyro_max_rads"].as_f64().unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(sev(&out, "vibration"), "ok");

        // 加 estimator_status.vibe -> source=estimator_status；vibe_max=35 -> warn；sensor 指标仍独立计算
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        add_sensor(&mut b);
        let est = b.topic("estimator_status", &["vibe[0]", "vibe[1]", "vibe[2]"]);
        b.push(est, us(0.5), &[35.0, 2.0, f64::NAN]);
        b.push(est, us(1.0), &[1.0, 1.0, 1.0]);
        let out = ok(&b.build(), json!({}));
        let v = &out["summary"]["vibration"];
        assert_eq!(v["source"], "estimator_status");
        assert_eq!(v["vibe_max"], 35.0);
        assert!(v["accel_clip_total"].is_null());
        assert!(
            v["accel_rms_mps2"].as_f64().is_some(),
            "sensor metrics are computed independently"
        );
        assert_eq!(sev(&out, "vibration"), "warn");
        let warns = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            warns.contains(&i18n::tr!(
                "be.lt_review.px4_review.warn_vibration_old_firmware"
            )),
            "warning: {warns}"
        );

        // 加 vehicle_imu_status（单实例名）-> source=vehicle_imu_status；clip=max 之和；指标；无 gyro_clipping -> null
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        add_sensor(&mut b);
        let imu = b.topic(
            "vehicle_imu_status",
            &[
                "accel_clipping[0]",
                "accel_clipping[1]",
                "accel_clipping[2]",
                "accel_vibration_metric",
                "gyro_vibration_metric",
            ],
        );
        b.push(imu, us(0.5), &[1.0, 0.0, 2.0, 12.5, 0.4]);
        b.push(imu, us(1.0), &[0.0, 1.0, 0.0, 8.0, 0.2]);
        let out = ok(&b.build(), json!({}));
        let v = &out["summary"]["vibration"];
        assert_eq!(v["source"], "vehicle_imu_status");
        assert_eq!(v["accel_clip_total"], 4, "per-axis max: 1+1+2");
        assert!(
            v["gyro_clip_total"].is_null(),
            "no gyro_clipping field -> null"
        );
        assert_eq!(v["accel_vibration_metric_max"], 12.5);
        assert_eq!(v["gyro_vibration_metric_max"], 0.4);
        assert_eq!(sev(&out, "vibration"), "warn", "clip>0 -> warn");

        // 振动 chart：gyro 三轴字段齐全 -> 数组；否则 null；sensor 缺失 -> chart null
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        add_sensor(&mut b);
        let out = ok(&b.build(), json!({}));
        assert_eq!(
            out["charts"]["vibration"]["accel_z_mps2"],
            json!([9.81, 9.81])
        );
        assert_eq!(out["charts"]["vibration"]["gyro_z_rads"], json!([0.5, 0.5]));
        let mut b = B::new();
        b.anchor(us(0.0), us(2.0));
        let sc = b.topic(
            "sensor_combined",
            &[
                "accelerometer_m_s2[0]",
                "accelerometer_m_s2[1]",
                "accelerometer_m_s2[2]",
            ],
        );
        b.push(sc, us(1.0), &[1.0, 2.0, 3.0]);
        let out = ok(&b.build(), json!({}));
        assert!(out["charts"]["vibration"]["gyro_x_rads"].is_null());
        assert!(out["charts"]["vibration"]["accel_x_mps2"].is_array());
        assert!(out["summary"]["vibration"]["gyro_max_rads"].is_null());
    }
}
