//! kinematic_tool — ArduPilot 姿态控制输入整形（Attitude Control Input Shaping）运动学仿真与对比。
//!
//! 原生 Rust 重写，对标 ArduPilot WebTools 的 KinematicTool（不内嵌其页面/JS/WASM/资源）。
//! 网页端本质：同一组姿态指令下，比较 ArduPilot 的三条单轴角运动学响应曲线：
//! 1. **Sqrt (pre 4.7)**：旧版 sqrt-controller 输入整形（倾斜角误差 → 角速率，角加速度直接限幅）；
//! 2. **SCurve (4.7+)**：ArduPilot 4.7+ 的 input shaping（shape_angle_vel_accel），按 jerk/accel/vel 限制整形；
//! 3. **minimum time**：Ruckig 1-DoF 时间最优、jerk 受限轨迹规划（仅作为理论下界对照）。
//!
//! ## 对标来源与许可
//!
//! - 上游：ArduPilot WebTools，commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49，GPL-3.0；
//!   参考文件：KinematicTool/KinematicTool.js、KinematicTool/index.html、KinematicTool/params.json、
//!   KinematicTool/ardupilot/control.js|control.wasm、KinematicTool/Ruckig/ruckig.js|ruckig.wasm、
//!   KinematicTool/plane/（Plane 变体，未单列）、Libraries/Array_Math.js。
//! - ArduPilot control.wasm 的 C++ 来源（submodule commit f3836cfae71dd57a998e539b1ee6a6cd647a9227）：
//!   libraries/AP_Math/control.cpp 的 sqrt_controller / sqrt_controller_accel / shape_accel /
//!   shape_pos_vel_accel / shape_angle_vel_accel，以及 AP_Math.h 的 is_positive / is_negative /
//!   constrain_float / safe_sqrt / wrap_PI。本文件按这些函数逐式用 f32 复现（WASM 内部为 f32），
//!   状态积分按 JS 侧的 f64 运算复现。
//! - Ruckig：v0.15.3（MIT，Copyright (c) 2021 Lars Berscheid）。见 kinematic_tool/ruckig.rs 的来源与修改说明。
//! - 本模块是 Rust 重写：只移植数值算法与页面默认值/循环语义，不复制其页面、JS 运行时或 WASM。
//!   本 crate 许可 GPL-3.0-or-later，与上游兼容。修改说明：
//!   1. 不复刻 WebTools 的 Plotly 绘图与「Sqrt jerk」留空；改为结构化 JSON（三条 timeseries + 指标 + warnings）。
//!   2. Ruckig 用 1-DoF 时间最优 UDDU 闭式求解重写（见 ruckig.rs）；对 WebTools 典型/随机参数与 ruckig.wasm
//!      时长/轨迹一致到 ~1e-10（rad 单位）；无限 jerk/无限速度的极限处理见 ruckig.rs 与下。
//!   3. WebTools 对 ATC_ACC_*_MAX=0 / 负值、初值/目标速率超出 ATC_RATE_*_MAX 时：SCurve 内部回落
//!      1800 deg/s²、Ruckig 返回错误（网页之后因 ruckigState.jerk 未定义抛 TypeError）。RGCS 统一在入参
//!      校验阶段报 BadParams（中文原因），不复刻崩溃；accel_max 必须 > 0。
//!   4. WebTools 的「angle+rate」模式把 desired_pos 当作固定目标角、desired_vel 当作前馈角速率；两者
//!      不一致时角度误差不会收敛（Sqrt/SCurve 会绕圈，done 判据可能永远不满足，直到 20 s max_time）。
//!      RGCS 保留该控制器语义（与 ArduPilot attitude_command_model 一致），在 warnings 中明确提示并完全
//!      复刻 20 s 截断；输出序列按 ≤2000 点抽稀。
//!   5. end_time 按页面 input 的 min/max 校验为 [0.1, 10] s；页面本身不强制，直接改 DOM 可绕过。
//!   6. 支持可选从日志参数读取（use_log_params），以及 .param 文本 / params 对象；没有日志时纯参数运行。
//!   7. 数值：输出序列每个通道最多 2000 点（均匀抽稀保留首尾）；指标在抽稀前的全分辨率序列上计算；
//!      所有输出拒绝 NaN/Infinity（转 null 并写 warnings）。
//!
//! ## 算法要点（逐步对齐 KinematicTool.js 的 run_attitude）
//!
//! - 固定步长 dt = 1/400 s；max_time = 20 s；pos_tol = vel_tol = radians(0.1 deg)。
//! - 输入角：desired.pos = wrap_PI(rad(desired_pos))；desired.vel = rad(desired_vel)；
//!   initial.pos = wrap_PI(rad(initial_pos))；initial.vel = rad(initial_vel)。
//! - config：vel_limit = rad(ATC_RATE_<axis>_MAX)（0 表示不限速，见 is_positive 判断）；
//!   accel_limit = rad(ATC_ACC_<axis>_MAX)；input_tc = ATC_INPUT_TC；rate_tc = ACRO_RP_RATE_TC（R/P）
//!   或 PILOT_Y_RATE_TC（Y）。
//! - mode：angle → use_pos=true, use_vel=false；rate → use_pos=false, use_vel=true；
//!   angle+rate → use_pos=true, use_vel=true。
//! - **Sqrt**：pos 模式 input_shaping_angle：desired_ang_vel = feedforward(0 或 desired.vel) +
//!   sqrt_controller(wrap_PI(pos_error), p=1/max(input_tc,0.01), accel_limit, dt)（WASM f32 返回），
//!   限幅 ±vel_limit（若 >0），再 input_shaping_ang_vel（此处 tc=0：直接限 ±accel_limit*dt）；
//!   rate 模式 input_shaping_ang_vel(prev_vel, desired.vel, accel_limit, dt, rate_tc)：
//!   tc>0 时 sqrt_controller(error_rate, 1/max(tc,0.01), 0, dt) + 限 ±accel_limit*dt，再限 ±vel_limit。
//!   更新：vel[i]=vel_target；pos[i]=wrap_PI(pos[i-1]+(vel[i-1]+vel_target)*dt/2)；accel[i]=(vel[i]-vel[i-1])/dt。
//! - **SCurve**：attitude_command_model 调用 shape_angle_vel_accel（WASM f32）：
//!   - pos 模式：error_angle=wrap_PI(desired.pos - state.pos[i-1])，desired_ang_vel=feedforward，
//!     target_ang_vel=state.vel[i-1]，target_ang_accel=state.accel[i-1]，max_ang_vel=vel_limit，
//!     accel_max=accel_limit（<=0 时页面内部回落 1800 deg/s²），input_tc<=0 时内部取 10*dt，
//!     jerk=accel_max/input_tc；limit_total=true；返回角加速度。
//!   - rate 模式：error_angle=0，desired_ang_vel=desired.vel，max_ang_vel=0（不限速），input_tc=rate_tc。
//!   - 更新：delta_pos = vel*dt + accel*0.5*dt²；pos=wrap_PI(pos+delta_pos)；vel += accel*dt；accel=accel。
//!   - 页面 jerk 曲线 = (accel[i+1]-accel[i])/dt，x 轴 = time[i]+dt/2（Sqrt 不输出 jerk）。
//! - **循环/完成判据**（完全照搬）：
//!   i=1; 每步先更新 Sqrt 与 SCurve，time[i]=i*dt；
//!   若尚未 done：pos 模式看 |wrap_PI(desired.pos - sqrt.pos[i])| < pos_tol 且 SCurve 同条件；
//!   rate 模式看 |desired.vel - sqrt.vel[i]| < vel_tol 且 SCurve 同条件；满足则记 done_time=time[i]。
//!   已 done 时：若 time[i] > max(done_time+0.5, end_time) 则 break；无论如何 time[i] >= 20.0 时 break。
//!   注意 pos 判据对 angle+rate 也只用角度误差（页面如此）。
//! - **Ruckig**：按 mode 选 Position/Velocity 接口；初始 (pos,vel,accel=0)，目标 (desired.pos / desired.vel /
//!   accel=0)；max_vel = vel_limit>0 ? vel_limit : ∞；max_acc = accel_limit；
//!   max_jerk = pos 模式 ? (input_tc>0 ? accel/input_tc : ∞) : (rate_tc>0 ? accel/rate_tc : ∞)。
//!   采样：t=0, dt, 2dt, ... 共 floor(duration/dt)+1 点（页面 array_from_range）；jerk 为剖面 jerk
//!   （无限 jerk 时页面返回 0，RGCS 同）；位置/速度/加速度为对应时刻状态。
//! - **抽稀**：n>2000 时按 idx=round(k*(n-1)/1999) 取 2000 点（保留首尾）；所有通道同一组索引。
//!
//! ## 输入参数（params JSON 对象；全部可选；未知键忽略）
//!
//! 选择器：
//! - axis："R"|"P"|"Y" 或 "roll"|"pitch"|"yaw"（默认 "R"）。
//! - mode："angle"（默认）| "rate" | "angle+rate"。
//! - use_log_params：bool（默认 false）。true 时从当前日志 log.params 读取下列 ArduPilot 参数（需要日志；
//!   没有日志 → BadParams）。仅支持 DataFlash/ULog 里有 PARM/P 记录的日志。
//! - param_text：ArduPilot .param 文本（可选；仅识别下列参数名与友好数值键；无法解析的行忽略）。
//! - params：可选嵌套对象，键可为 ArduPilot 参数名或下方友好数值键（层叠：默认值 → 日志 → param_text →
//!   params → 顶层）。
//!
//! 友好数值键（与顶层同名键等价）：
//! - desired_pos_deg（别名 desired_pos，默认 30）：目标角（deg，内部 wrap 到 (-180,180]）；
//! - desired_vel_dps（别名 desired_vel，默认 0）：目标/前馈角速率（deg/s）；
//! - initial_pos_deg（别名 initial_pos，默认 0）：初始角（deg）；
//! - initial_vel_dps（别名 initial_vel，默认 0）：初始角速率（deg/s）；
//! - end_time_s（别名 end_time，默认 1）：最小仿真时长（s，校验 0.1..=10）；
//! - rate_max_dps（别名 rate_max，默认取所选轴 ATC_RATE_*_MAX）：角速率上限（deg/s；0=不限）；
//! - accel_max_dps2（别名 accel_max，默认取所选轴 ATC_ACC_*_MAX）：角加速度上限（deg/s²，必须 >0）；
//! - input_tc_s（别名 input_tc，默认 ATC_INPUT_TC=0.15）：pos 模式输入整形时间常数（s，>=0；0→Ruckig 无限 jerk）；
//! - rate_tc_s（别名 rate_tc，默认所选轴 rate tc）：rate 模式时间常数（s，>=0；0→Ruckig 无限 jerk）。
//!
//! ArduPilot 参数名（deg / deg/s / deg/s² / s；与 params.json 一致）：
//! ATC_RATE_R_MAX(0)、ATC_RATE_P_MAX(0)、ATC_RATE_Y_MAX(0)，ATC_ACC_R_MAX(1100)、ATC_ACC_P_MAX(1100)、
//! ATC_ACC_Y_MAX(270)，ACRO_RP_RATE_TC(0，R/P)、PILOT_Y_RATE_TC(0，Y)，ATC_INPUT_TC(0.15)。
//!
//! 非法：非对象 params、数值非有限/类型错、axis/mode 未知、end_time 越界、accel_max<=0、速率上限<0、
//! time constant<0 或 >100、|initial_vel| 或 |desired_vel| 超出有限 rate_max、use_log_params 无日志
//! → ToolError::BadParams（中文原因）。日志仅用于可选参数读取；缺数据不影响仿真。
//!
//! ## 输出 schema（schema=1；角度 deg，角速率 deg/s，角加速度 deg/s²，jerk deg/s³，时间 s）
//!
//! {
//!   "schema": 1, "tool": "kinematic_tool", "title": "姿态控制输入整形（KinematicTool）",
//!   "axis": "R", "axis_label": "Roll", "mode": "angle",
//!   "inputs": { "desired_pos_deg", "desired_vel_dps", "initial_pos_deg", "initial_vel_dps", "end_time_s",
//!               "rate_max_dps", "accel_max_dps2", "input_tc_s", "rate_tc_s", "dt_s": 0.0025,
//!               "max_time_s": 20.0, "pos_tol_deg": 0.1, "vel_tol_deg": 0.1, "use_pos": bool, "use_vel": bool },
//!   "params": { "ATC_RATE_R_MAX", "ATC_ACC_R_MAX", "ATC_RATE_P_MAX", "ATC_ACC_P_MAX", "ATC_RATE_Y_MAX",
//!               "ATC_ACC_Y_MAX", "ACRO_RP_RATE_TC", "PILOT_Y_RATE_TC", "ATC_INPUT_TC" },
//!   "target": { "pos_deg": 30.0, "vel_dps": 0.0, "use_pos": bool, "use_vel": bool },
//!   "series": {
//!     "sqrt":  { "label": "Sqrt (pre 4.7)", "time_s": [..], "pos_deg": [..], "vel_dps": [..], "accel_dps2": [..], "jerk_time_s": [] },
//!     "scurve":{ "label": "SCurve (4.7+)", "time_s": [..], "pos_deg": [..], "vel_dps": [..], "accel_dps2": [..],
//!                "jerk_time_s": [..], "jerk_dps3": [..] },
//!     "ruckig":{ "label": "Minimum time", "valid": bool, "trajectory_duration_s": f64,
//!                "time_s": [..], "pos_deg": [..], "vel_dps": [..], "accel_dps2": [..], "jerk_dps3": [..] }
//!   },
//!   "metrics": { "sqrt": { ... }, "scurve": { ... }, "ruckig": { ... } },
//!   "warnings": [ "..." ],
//!   "source": { "webtools_commit": "6a1e594...", "ardupilot_math_commit": "f3836cf...", "ruckig": "v0.15.3" }
//! }
//!
//! 每个 metrics 对象（角度模式下 error 用 wrap_PI 后的最短角误差；rate 模式为速率误差）：
//! - n_samples：抽稀前样本数；duration_s：序列最后时刻；trajectory_duration_s：运动总时长（Ruckig 为精确
//!   duration，Sqrt/SCurve 等于 duration_s）；
//! - end_pos_deg / end_vel_dps / end_accel_dps2：末样本值；
//! - peak_abs_vel_dps / peak_abs_accel_dps2 / peak_abs_jerk_dps3（Sqrt 无 jerk → null）；
//! - command_step_deg 或 command_step_dps：指令阶跃幅度（目标-初值，角度按最短角差）；
//!   另有 initial_error_deg / initial_error_dps 同值；
//! - overshoot_deg 或 overshoot_dps：沿指令方向越过目标的最大量（无超调=0）；
//! - overshoot_pct：overshoot / |command_step| × 100（阶跃≈0 时为 null）；
//! - steady_state_error_deg 或 steady_state_error_dps：|目标 - 末值|；
//! - tracking_rmse_deg 或 tracking_rmse_dps：全段误差均方根（沿最短角差/直接差）；
//! - delay_10pct_s：到指令 10% 的延迟；rise_time_s：10%→90% 上升时间；均线性插值；
//! - settling_time_s：最后一次超出「±max(2%, 0.05 单位)」带之后的时刻（带内起始=0；未进入则 null）；
//! - settling_band：settling 带宽度（deg 或 deg/s）；
//! - overshoot / rise_time 等“未发生”时用 null。
//!
//! ## 已知未实现 / 差异
//!
//! - 不实现 Plane 专用页面（KinematicTool/plane/，另一套参数默认值/单位）；只做 Copter 主页面语义。
//! - 不复刻 Plotly 图表、Tooltip、参数元数据加载；前端直接消费 series/metrics。
//! - Ruckig 仅实现 a0=af=0、对称限幅、UDDU 1-DoF 时间最优（WebTools 实际调用范围）；不实现 UDUD/同步/
//!   中间点/离散时长；随机 300 组有限 jerk + 150 组无限 jerk 的开发期对照与 ruckig.wasm 一致。
//! - 无限 jerk（input_tc=0 或 rate_tc=0）用 J=1e9 近似；最大 1e-4 deg 级差异（见 golden 容差）。
//! - 不做 WebTools 的「时间轴联动/缩放」等 UI 状态。
//! - 边界差异（正确性优先）：当初始状态与目标状态完全一致且目标速度非零（angle+rate 下 desired_pos==initial_pos
//!   且 desired_vel==initial_vel≠0）时，Ruckig v0.15.3 会返回一个非零时长的绕行轨迹（实测 0→10 deg/s、
//!   位移 0 时 duration≈0.208893 s）；RGCS 按时间最优取 duration=0（ruckig 仅 1 个采样点）。其他场景与 Ruckig 一致。
//!
//! - 指标里的 null 是正常语义（未发生/无定义）：Sqrt 的 peak_abs_jerk_dps3 恒为 null；阶跃为 0 时
//!   overshoot_pct/rise_time 可能为 null；未进入调节带时 settling_time 为 null。不为此写 warnings。
//! - angle_90_wrap 这类恰好 180° 的阶跃，最短角差方向由 wrap_PI 决定（+180°），step=+180、overshoot=0。
//!
//! ## 测试
//!
//! 黄金：tests/kinematic_tool_golden.rs + tests/fixtures/kinematic_tool/golden.json（真实 WebTools 页面在
//! Edge headless + CDP 中运行得到；元数据/输入/期望/容差在 fixture 中）。另有 ruckig.rs 的 6 个数值单测。
//!
//! 运行：cargo test -p logtools --test kinematic_tool_golden -- --nocapture
//! （8 个集成测试：11 场景逐点对照、默认指标、20 s 截断/抽稀、日志参数、参数层叠/别名、非法入参、取消）。
//!
//! 真实参考覆盖与实测最大差（11 场景、每条序列全部通道、6 位小数舍入后）：
//!
//! | 方法 | pos (deg) | vel (deg/s) | accel (deg/s²) | jerk (deg/s³) |
//! |---|---|---|---|---|
//! | Sqrt (pre 4.7) | 0 | 0 | 0 | —（页面留空） |
//! | SCurve (4.7+) | 1e-6 | 2e-6 | 6.83e-4 | 2.8e-1（accel 差分放大 f32 舍入） |
//! | Ruckig minimum time | 1.6e-5 | 9.9e-5 | 0 | 0 |
//!
//! 容差：time 1e-9 s；sqrt pos/vel 2e-4，accel 1e-3；scurve pos/vel 2e-4，accel 2e-3，jerk 0.5；
//! ruckig pos 1e-4，vel 3e-4，accel 1e-2，jerk 1e-2，精确 duration 1e-6 s。
//! Ruckig 精确 duration 来自同一 ruckig.wasm 的 Trajectory.get_duration()。
//!
//! 默认场景真实参考（30° roll 阶跃，A=1100，TC=0.15）关键值：
//! - Sqrt：692 点至 1.7275 s；末角 29.999591°；峰值角速率 140.393746 deg/s；峰值角加速度 1100；
//!   rise(10–90%) 0.341067 s；settling(±0.6°) 0.6525 s；无超调；tracking RMSE 8.595789°。
//! - SCurve：692 点至 1.7275 s；末角 29.994986°；峰值角速率 80.673153 deg/s；峰值角加速度 768.315631；
//!   峰值 jerk 7333.333689；rise 0.486298 s；settling 0.9125 s；无超调；RMSE 11.103643°。
//! - Ruckig：204 点（0..0.5075 s），精确 duration 0.507757798 s；末角 30.0°；峰值采样角速率 118.161967 deg/s、
//!   峰值采样角加速度 926.778594 deg/s²、峰值 jerk 7333.333333；rise 0.237941 s；settling 0.43 s；RMSE 18.964317°。
//! - 其他场景真实值（ruckig duration / 末角等）见 golden.json 的 expected 与 tests 断言。

mod ruckig;

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

const DT: f64 = 1.0 / 400.0;
const MAX_TIME: f64 = 20.0;
const POS_TOL_DEG: f64 = 0.1;
const VEL_TOL_DEG: f64 = 0.1;
const MAX_POINTS: usize = 2000;
const J_INF_EFF: f64 = ruckig::J_INF_EFF;
const J_INF_EPS: f64 = 1e-7;

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Roll,
    Pitch,
    Yaw,
}

impl Axis {
    fn key(self) -> &'static str {
        match self {
            Axis::Roll => "R",
            Axis::Pitch => "P",
            Axis::Yaw => "Y",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Axis::Roll => "Roll",
            Axis::Pitch => "Pitch",
            Axis::Yaw => "Yaw",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "r" | "roll" => Some(Axis::Roll),
            "p" | "pitch" => Some(Axis::Pitch),
            "y" | "yaw" => Some(Axis::Yaw),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Angle,
    Rate,
    AngleRate,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Mode::Angle => "angle",
            Mode::Rate => "rate",
            Mode::AngleRate => "angle+rate",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "angle" | "pos" | "position" => Some(Mode::Angle),
            "rate" | "vel" | "velocity" => Some(Mode::Rate),
            "angle+rate" | "angle_rate" | "pos+rate" | "angle-rate" => Some(Mode::AngleRate),
            _ => None,
        }
    }
    fn use_pos(self) -> bool {
        matches!(self, Mode::Angle | Mode::AngleRate)
    }
    fn use_vel(self) -> bool {
        matches!(self, Mode::Rate | Mode::AngleRate)
    }
}

#[derive(Clone, Debug)]
struct ParamSet {
    atc_rate_r_max: f64,
    atc_rate_p_max: f64,
    atc_rate_y_max: f64,
    atc_acc_r_max: f64,
    atc_acc_p_max: f64,
    atc_acc_y_max: f64,
    acro_rp_rate_tc: f64,
    pilot_y_rate_tc: f64,
    atc_input_tc: f64,
}

impl Default for ParamSet {
    fn default() -> Self {
        Self {
            atc_rate_r_max: 0.0,
            atc_rate_p_max: 0.0,
            atc_rate_y_max: 0.0,
            atc_acc_r_max: 1100.0,
            atc_acc_p_max: 1100.0,
            atc_acc_y_max: 270.0,
            acro_rp_rate_tc: 0.0,
            pilot_y_rate_tc: 0.0,
            atc_input_tc: 0.15,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Friendly {
    desired_pos_deg: Option<f64>,
    desired_vel_dps: Option<f64>,
    initial_pos_deg: Option<f64>,
    initial_vel_dps: Option<f64>,
    end_time_s: Option<f64>,
    generic: HashMap<String, f64>,
}

fn type_err(key: &str) -> ToolError {
    ToolError::BadParams(i18n::tr!(
        "be.lt_kin.kin.param_must_be_finite_number",
        "key" => key
    ))
}

/// 把 Value 解析为 f64（接受数值或数字字符串）；非有限/其他类型 → BadParams。
fn value_to_f64(key: &str, v: &Value) -> Result<f64, ToolError> {
    let x = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| type_err(key))?,
        Value::String(s) => s.trim().parse::<f64>().map_err(|_| type_err(key))?,
        _ => return Err(type_err(key)),
    };
    if !x.is_finite() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.param_must_be_finite_not_nan_inf",
            "key" => key
        )));
    }
    Ok(x)
}

fn apply_param_key(ps: &mut ParamSet, friendly: &mut Friendly, key: &str, x: f64) -> bool {
    let k = key.trim().to_ascii_lowercase();
    match k.as_str() {
        "atc_rate_r_max" => ps.atc_rate_r_max = x,
        "atc_rate_p_max" => ps.atc_rate_p_max = x,
        "atc_rate_y_max" => ps.atc_rate_y_max = x,
        "atc_acc_r_max" => ps.atc_acc_r_max = x,
        "atc_acc_p_max" => ps.atc_acc_p_max = x,
        "atc_acc_y_max" => ps.atc_acc_y_max = x,
        "acro_rp_rate_tc" => ps.acro_rp_rate_tc = x,
        "pilot_y_rate_tc" => ps.pilot_y_rate_tc = x,
        "atc_input_tc" => ps.atc_input_tc = x,
        "desired_pos_deg" | "desired_pos" => friendly.desired_pos_deg = Some(x),
        "desired_vel_dps" | "desired_vel" => friendly.desired_vel_dps = Some(x),
        "initial_pos_deg" | "initial_pos" => friendly.initial_pos_deg = Some(x),
        "initial_vel_dps" | "initial_vel" => friendly.initial_vel_dps = Some(x),
        "end_time_s" | "end_time" => friendly.end_time_s = Some(x),
        "rate_max_dps" | "rate_max" => {
            friendly.generic.insert("rate_max".into(), x);
        }
        "accel_max_dps2" | "accel_max" => {
            friendly.generic.insert("accel_max".into(), x);
        }
        "input_tc_s" | "input_tc" => {
            friendly.generic.insert("input_tc".into(), x);
        }
        "rate_tc_s" | "rate_tc" => {
            friendly.generic.insert("rate_tc".into(), x);
        }
        _ => return false,
    }
    true
}

fn parse_axis_mode(obj: &Map<String, Value>) -> Result<(Option<Axis>, Option<Mode>), ToolError> {
    let mut axis = None;
    let mut mode = None;
    if let Some(v) = obj.get("axis") {
        let s = v
            .as_str()
            .ok_or_else(|| ToolError::BadParams(i18n::tr!("be.lt_kin.kin.axis_must_be_string")))?;
        axis = Some(Axis::parse(s).ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.axis_invalid",
                "value" => format!("{s:?}")
            ))
        })?);
    }
    if let Some(v) = obj.get("mode") {
        let s = v
            .as_str()
            .ok_or_else(|| ToolError::BadParams(i18n::tr!("be.lt_kin.kin.mode_must_be_string")))?;
        mode = Some(Mode::parse(s).ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.mode_invalid",
                "value" => format!("{s:?}")
            ))
        })?);
    }
    Ok((axis, mode))
}

fn apply_object(
    obj: &Map<String, Value>,
    ps: &mut ParamSet,
    friendly: &mut Friendly,
    allow_selectors: bool,
    axis: &mut Option<Axis>,
    mode: &mut Option<Mode>,
) -> Result<(), ToolError> {
    for (k, v) in obj {
        if allow_selectors && k == "axis" {
            let s = v.as_str().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.kin.axis_must_be_string"))
            })?;
            *axis = Some(Axis::parse(s).ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.kin.axis_invalid",
                    "value" => format!("{s:?}")
                ))
            })?);
            continue;
        }
        if allow_selectors && k == "mode" {
            let s = v.as_str().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.kin.mode_must_be_string"))
            })?;
            *mode = Some(Mode::parse(s).ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.kin.mode_invalid",
                    "value" => format!("{s:?}")
                ))
            })?);
            continue;
        }
        if !allow_selectors && (k == "axis" || k == "mode") {
            continue;
        }
        if k == "use_log_params" || k == "param_text" || k == "params" || k == "axis" || k == "mode"
        {
            continue;
        }
        let kk = k.trim().to_ascii_lowercase();
        let known = matches!(
            kk.as_str(),
            "atc_rate_r_max"
                | "atc_rate_p_max"
                | "atc_rate_y_max"
                | "atc_acc_r_max"
                | "atc_acc_p_max"
                | "atc_acc_y_max"
                | "acro_rp_rate_tc"
                | "pilot_y_rate_tc"
                | "atc_input_tc"
                | "desired_pos_deg"
                | "desired_pos"
                | "desired_vel_dps"
                | "desired_vel"
                | "initial_pos_deg"
                | "initial_pos"
                | "initial_vel_dps"
                | "initial_vel"
                | "end_time_s"
                | "end_time"
                | "rate_max_dps"
                | "rate_max"
                | "accel_max_dps2"
                | "accel_max"
                | "input_tc_s"
                | "input_tc"
                | "rate_tc_s"
                | "rate_tc"
        );
        if !known {
            continue;
        }
        let x = value_to_f64(k, v)?;
        apply_param_key(ps, friendly, k, x);
    }
    Ok(())
}

fn apply_param_text(text: &str, ps: &mut ParamSet, friendly: &mut Friendly) {
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line
            .split(|c: char| c == ',' || c == '=' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() < 2 {
            continue;
        }
        let x = match parts[1].trim().parse::<f64>() {
            Ok(v) if v.is_finite() => v,
            _ => continue,
        };
        apply_param_key(ps, friendly, parts[0], x);
    }
}

fn apply_log_params(log: &logparse::LogFile, ps: &mut ParamSet, friendly: &mut Friendly) -> usize {
    let mut applied = 0usize;
    for (name, value) in &log.params {
        if !value.is_finite() {
            continue;
        }
        if apply_param_key(ps, friendly, name, *value) {
            applied += 1;
        }
    }
    applied
}

#[derive(Clone, Debug)]
struct Inputs {
    axis: Axis,
    mode: Mode,
    desired_pos_deg: f64,
    desired_vel_dps: f64,
    initial_pos_deg: f64,
    initial_vel_dps: f64,
    end_time_s: f64,
    rate_max_dps: f64,
    accel_max_dps2: f64,
    input_tc_s: f64,
    rate_tc_s: f64,
    ps: ParamSet,
}

fn parse_inputs(
    log: Option<&logparse::LogFile>,
    params: &Value,
    warnings: &mut Vec<String>,
) -> Result<Inputs, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.params_must_be_json_object"
        )));
    }
    let empty = Map::new();
    let obj = params.as_object().unwrap_or(&empty);
    let (mut axis_opt, mut mode_opt) = parse_axis_mode(obj)?;

    let mut ps = ParamSet::default();
    let mut friendly = Friendly::default();

    let use_log_params = match obj.get("use_log_params") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.use_log_params_must_be_bool"
            )));
        }
    };
    if use_log_params {
        let lf = log.ok_or_else(|| {
            ToolError::BadParams(i18n::tr!("be.lt_kin.kin.use_log_params_requires_log"))
        })?;
        let n = apply_log_params(lf, &mut ps, &mut friendly);
        if n == 0 {
            warnings.push(i18n::tr!("be.lt_kin.kin.log_params_not_found"));
        }
    }

    if let Some(v) = obj.get("param_text") {
        if !v.is_null() {
            let text = v.as_str().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.kin.param_text_must_be_string"))
            })?;
            apply_param_text(text, &mut ps, &mut friendly);
        }
    }

    if let Some(v) = obj.get("params") {
        if !v.is_null() {
            let nested = v.as_object().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.kin.nested_params_must_be_json_object"))
            })?;
            apply_object(
                nested,
                &mut ps,
                &mut friendly,
                false,
                &mut axis_opt,
                &mut mode_opt,
            )?;
        }
    }

    apply_object(
        obj,
        &mut ps,
        &mut friendly,
        true,
        &mut axis_opt,
        &mut mode_opt,
    )?;

    let axis = axis_opt.unwrap_or(Axis::Roll);
    let mode = mode_opt.unwrap_or(Mode::Angle);
    let (mut rate_max_dps, mut accel_max_dps2, mut rate_tc_s) = match axis {
        Axis::Roll => (ps.atc_rate_r_max, ps.atc_acc_r_max, ps.acro_rp_rate_tc),
        Axis::Pitch => (ps.atc_rate_p_max, ps.atc_acc_p_max, ps.acro_rp_rate_tc),
        Axis::Yaw => (ps.atc_rate_y_max, ps.atc_acc_y_max, ps.pilot_y_rate_tc),
    };
    let mut input_tc_s = ps.atc_input_tc;
    if let Some(v) = friendly.generic.get("rate_max") {
        rate_max_dps = *v;
    }
    if let Some(v) = friendly.generic.get("accel_max") {
        accel_max_dps2 = *v;
    }
    if let Some(v) = friendly.generic.get("input_tc") {
        input_tc_s = *v;
    }
    if let Some(v) = friendly.generic.get("rate_tc") {
        rate_tc_s = *v;
    }

    let desired_pos_deg = friendly.desired_pos_deg.unwrap_or(30.0);
    let desired_vel_dps = friendly.desired_vel_dps.unwrap_or(0.0);
    let initial_pos_deg = friendly.initial_pos_deg.unwrap_or(0.0);
    let initial_vel_dps = friendly.initial_vel_dps.unwrap_or(0.0);
    let end_time_s = friendly.end_time_s.unwrap_or(1.0);

    for (name, v) in [
        ("desired_pos_deg", desired_pos_deg),
        ("desired_vel_dps", desired_vel_dps),
        ("initial_pos_deg", initial_pos_deg),
        ("initial_vel_dps", initial_vel_dps),
        ("end_time_s", end_time_s),
        ("rate_max_dps", rate_max_dps),
        ("accel_max_dps2", accel_max_dps2),
        ("input_tc_s", input_tc_s),
        ("rate_tc_s", rate_tc_s),
    ] {
        if !v.is_finite() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.param_must_be_finite_number",
                "key" => name
            )));
        }
    }
    if !(0.1..=10.0).contains(&end_time_s) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.end_time_out_of_range",
            "value" => end_time_s
        )));
    }
    if accel_max_dps2 <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.accel_max_must_be_positive",
            "value" => accel_max_dps2
        )));
    }
    if accel_max_dps2 > 1.0e6 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.accel_max_too_large",
            "value" => accel_max_dps2
        )));
    }
    if rate_max_dps < 0.0 || rate_max_dps > 1.0e6 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.rate_max_out_of_range",
            "value" => rate_max_dps
        )));
    }
    if input_tc_s < 0.0 || input_tc_s > 100.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.input_tc_out_of_range",
            "value" => input_tc_s
        )));
    }
    if rate_tc_s < 0.0 || rate_tc_s > 100.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.kin.rate_tc_out_of_range",
            "value" => rate_tc_s
        )));
    }
    if rate_max_dps > 0.0 {
        if initial_vel_dps.abs() > rate_max_dps + 1e-9 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.initial_vel_exceeds_rate_max",
                "initial_vel" => initial_vel_dps,
                "rate_max" => rate_max_dps
            )));
        }
        if mode.use_vel() && desired_vel_dps.abs() > rate_max_dps + 1e-9 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.kin.desired_vel_exceeds_rate_max",
                "desired_vel" => desired_vel_dps,
                "rate_max" => rate_max_dps
            )));
        }
    }
    if mode == Mode::Angle && desired_vel_dps != 0.0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.kin.angle_ignores_desired_vel",
            "value" => desired_vel_dps
        ));
    }
    if mode == Mode::AngleRate && desired_vel_dps != 0.0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.kin.angle_rate_nonzero_desired_vel_warning",
            "value" => desired_vel_dps
        ));
    }

    Ok(Inputs {
        axis,
        mode,
        desired_pos_deg,
        desired_vel_dps,
        initial_pos_deg,
        initial_vel_dps,
        end_time_s,
        rate_max_dps,
        accel_max_dps2,
        input_tc_s,
        rate_tc_s,
        ps,
    })
}

// ---------------------------------------------------------------------------
// 角度/数学辅助
// ---------------------------------------------------------------------------

#[inline]
fn rad(deg: f64) -> f64 {
    deg * (std::f64::consts::PI / 180.0)
}
#[inline]
fn deg(rad: f64) -> f64 {
    rad * (180.0 / std::f64::consts::PI)
}

fn wrap_pi_f64(x: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut r = x % two_pi;
    if r < 0.0 {
        r += two_pi;
    }
    if r > std::f64::consts::PI {
        r -= two_pi;
    }
    r
}

#[inline]
fn constrain_f64(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

#[inline]
fn num_or_null(x: f64) -> Value {
    if x.is_finite() {
        json!(round6(x))
    } else {
        Value::Null
    }
}

// --- ArduPilot AP_Math/control.cpp 的 f32 复现（WASM 内部为 f32） ---

#[inline]
fn is_positive_f32(x: f32) -> bool {
    x >= f32::EPSILON
}
#[inline]
fn is_negative_f32(x: f32) -> bool {
    x <= -f32::EPSILON
}
#[inline]
fn is_zero_f32(x: f32) -> bool {
    x.abs() < f32::EPSILON
}
#[inline]
fn constrain_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}
#[inline]
fn safe_sqrt_f32(v: f32) -> f32 {
    if v >= 0.0 { v.sqrt() } else { 0.0 }
}
fn wrap_pi_f32(x: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let mut r = x % two_pi;
    if r < 0.0 {
        r += two_pi;
    }
    if r > std::f32::consts::PI {
        r -= two_pi;
    }
    r
}

/// AP_Math/control.cpp sqrt_controller（f32）逐式复现；返回 WASM wrapper 的 f32 结果。
fn sqrt_controller_f32(error: f32, p: f32, second_ord_lim: f32, dt: f32) -> f32 {
    let correction_rate: f32;
    if is_negative_f32(second_ord_lim) || is_zero_f32(second_ord_lim) {
        correction_rate = error * p;
    } else if is_zero_f32(p) {
        if is_positive_f32(error) {
            correction_rate = safe_sqrt_f32(2.0 * second_ord_lim * error);
        } else if is_negative_f32(error) {
            correction_rate = -safe_sqrt_f32(2.0 * second_ord_lim * (-error));
        } else {
            correction_rate = 0.0;
        }
    } else {
        let linear_dist = second_ord_lim / (p * p);
        if error > linear_dist {
            correction_rate = safe_sqrt_f32(2.0 * second_ord_lim * (error - linear_dist / 2.0));
        } else if error < -linear_dist {
            correction_rate = -safe_sqrt_f32(2.0 * second_ord_lim * (-error - linear_dist / 2.0));
        } else {
            correction_rate = error * p;
        }
    }
    if is_positive_f32(dt) {
        constrain_f32(correction_rate, -error.abs() / dt, error.abs() / dt)
    } else {
        correction_rate
    }
}

/// AP_Math/control.cpp sqrt_controller_accel（f32）逐式复现。
fn sqrt_controller_accel_f32(
    error: f32,
    rate_cmd: f32,
    rate_state: f32,
    p: f32,
    second_ord_lim: f32,
) -> f32 {
    if !is_positive_f32(rate_cmd * rate_state) {
        return 0.0;
    }
    if !is_positive_f32(second_ord_lim) {
        return -p * rate_state;
    }
    if !is_positive_f32(p) {
        if is_zero_f32(rate_cmd) {
            return 0.0;
        }
        return -(second_ord_lim / rate_cmd.abs()) * rate_state;
    }
    let linear_dist = second_ord_lim / (p * p);
    if error.abs() <= linear_dist {
        return -p * rate_state;
    }
    if is_zero_f32(rate_cmd) {
        return 0.0;
    }
    -(second_ord_lim / rate_cmd.abs()) * rate_state
}

/// AP_Math/control.cpp shape_pos_vel_accel（f32）逐式复现，返回更新后的 accel。
#[allow(clippy::too_many_arguments)]
fn shape_pos_vel_accel_f32(
    pos_desired: f32,
    vel_desired: f32,
    accel_desired: f32,
    pos: f32,
    vel: f32,
    accel: f32,
    vel_min: f32,
    vel_max: f32,
    accel_min: f32,
    accel_max: f32,
    jerk_max: f32,
    dt: f32,
    limit_total: bool,
) -> f32 {
    if is_positive_f32(vel_min)
        || is_negative_f32(vel_max)
        || !is_negative_f32(accel_min)
        || !is_positive_f32(accel_max)
        || !is_positive_f32(jerk_max)
    {
        return accel;
    }
    let pos_error = pos_desired - pos;
    let (accel_lim, k_v) = if is_positive_f32(pos_error) {
        let al = -accel_min;
        (al, jerk_max / al)
    } else {
        (accel_max, jerk_max / accel_max)
    };
    let vel_corr = vel - vel_desired;
    let mut vel_corr_cmd = sqrt_controller_f32(pos_error, k_v, accel_lim, dt);
    let accel_corr_cmd =
        sqrt_controller_accel_f32(pos_error, vel_corr_cmd, vel_corr, k_v, accel_lim);
    vel_corr_cmd += accel_corr_cmd / k_v;
    if is_negative_f32(vel_min) {
        vel_corr_cmd = vel_corr_cmd.max(vel_min);
    }
    if is_positive_f32(vel_max) {
        vel_corr_cmd = vel_corr_cmd.min(vel_max);
    }
    let mut vel_target = vel_desired + vel_corr_cmd;
    if limit_total {
        if is_negative_f32(vel_min) {
            vel_target = vel_target.max(vel_min);
        }
        if is_positive_f32(vel_max) {
            vel_target = vel_target.min(vel_max);
        }
    }
    let mut accel_target = (vel_target - vel) * k_v;
    accel_target = constrain_f32(accel_target, accel_min, accel_max);
    accel_target += accel_desired;
    if limit_total {
        accel_target = constrain_f32(accel_target, accel_min, accel_max);
    }
    let mut a = accel;
    if is_positive_f32(dt) {
        let mut delta = accel_target - a;
        delta = constrain_f32(delta, -jerk_max * dt, jerk_max * dt);
        a += delta;
    }
    a
}

/// AP_Math/control.cpp shape_angle_vel_accel（f32）逐式复现，返回更新后的 accel。
#[allow(clippy::too_many_arguments)]
fn shape_angle_vel_accel_f32(
    angle_desired: f32,
    angle_vel_desired: f32,
    angle_accel_desired: f32,
    angle: f32,
    angle_vel: f32,
    angle_accel: f32,
    angle_vel_min: f32,
    angle_vel_max: f32,
    angle_accel_max: f32,
    angle_jerk_max: f32,
    dt: f32,
    limit_total: bool,
) -> f32 {
    let angle_desired_wrapped = angle + wrap_pi_f32(angle_desired - angle);
    shape_pos_vel_accel_f32(
        angle_desired_wrapped,
        angle_vel_desired,
        angle_accel_desired,
        angle,
        angle_vel,
        angle_accel,
        angle_vel_min,
        angle_vel_max,
        -angle_accel_max,
        angle_accel_max,
        angle_jerk_max,
        dt,
        limit_total,
    )
}

// ---------------------------------------------------------------------------
// 三条轨迹的仿真（状态在 JS 侧为 f64；控制律经 WASM f32）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RadSeries {
    time: Vec<f64>,
    pos: Vec<f64>,
    vel: Vec<f64>,
    accel: Vec<f64>,
}

struct SqrtState {
    pos: Vec<f64>,
    vel: Vec<f64>,
    accel: Vec<f64>,
}

struct SCurveState {
    pos: Vec<f64>,
    vel: Vec<f64>,
    accel: Vec<f64>,
}

#[allow(clippy::too_many_arguments)]
fn input_shaping_ang_vel_f64(
    target_ang_vel: f64,
    desired_ang_vel: f64,
    accel_max: f64,
    dt: f64,
    input_tc: f64,
) -> f64 {
    let mut desired = desired_ang_vel;
    if input_tc > 0.0 {
        let error_rate = desired - target_ang_vel;
        let desired_ang_accel = sqrt_controller_f32(
            error_rate as f32,
            (1.0 / input_tc.max(0.01)) as f32,
            0.0f32,
            dt as f32,
        ) as f64;
        desired = target_ang_vel + desired_ang_accel * dt;
    }
    if accel_max > 0.0 {
        let delta = accel_max * dt;
        constrain_f64(desired, target_ang_vel - delta, target_ang_vel + delta)
    } else {
        desired
    }
}

#[allow(clippy::too_many_arguments)]
fn input_shaping_angle_f64(
    error_angle: f64,
    input_tc: f64,
    accel_max: f64,
    target_ang_vel: f64,
    desired_ang_vel: f64,
    max_ang_vel: f64,
    dt: f64,
) -> f64 {
    let mut desired = desired_ang_vel
        + sqrt_controller_f32(
            error_angle as f32,
            (1.0 / input_tc.max(0.01)) as f32,
            accel_max as f32,
            dt as f32,
        ) as f64;
    if max_ang_vel > 0.0 {
        desired = constrain_f64(desired, -max_ang_vel, max_ang_vel);
    }
    input_shaping_ang_vel_f64(target_ang_vel, desired, accel_max, dt, 0.0)
}

#[allow(clippy::too_many_arguments)]
fn update_sqrt(
    use_pos: bool,
    use_vel: bool,
    desired_pos: f64,
    desired_vel: f64,
    input_tc: f64,
    rate_tc: f64,
    accel_limit: f64,
    vel_limit: f64,
    dt: f64,
    st: &mut SqrtState,
) {
    let i = st.pos.len();
    let prev_pos = st.pos[i - 1];
    let prev_vel = st.vel[i - 1];
    let mut vel_target = if use_pos {
        let desired_ang_vel = if use_vel { desired_vel } else { 0.0 };
        let pos_error = wrap_pi_f64(desired_pos - prev_pos);
        input_shaping_angle_f64(
            pos_error,
            input_tc,
            accel_limit,
            prev_vel,
            desired_ang_vel,
            vel_limit,
            dt,
        )
    } else {
        input_shaping_ang_vel_f64(prev_vel, desired_vel, accel_limit, dt, rate_tc)
    };
    if vel_limit > 0.0 {
        vel_target = constrain_f64(vel_target, -vel_limit, vel_limit);
    }
    st.vel.push(vel_target);
    st.pos
        .push(wrap_pi_f64(prev_pos + (prev_vel + vel_target) * dt * 0.5));
    st.accel.push((vel_target - prev_vel) / dt);
}

#[allow(clippy::too_many_arguments)]
fn attitude_command_model_f64(
    error_angle: f64,
    desired_ang_vel: f64,
    target_ang_vel: f64,
    target_ang_accel: f64,
    max_ang_vel: f64,
    accel_max_in: f64,
    input_tc_in: f64,
    dt: f64,
) -> f64 {
    if dt <= 0.0 {
        return 0.0;
    }
    let mut accel_max = accel_max_in;
    if accel_max <= 0.0 {
        accel_max = rad(1800.0);
    }
    let mut input_tc = input_tc_in;
    if input_tc <= 0.0 {
        input_tc = dt * 10.0;
    }
    shape_angle_vel_accel_f32(
        error_angle as f32,
        desired_ang_vel as f32,
        0.0,
        0.0,
        target_ang_vel as f32,
        target_ang_accel as f32,
        (-max_ang_vel) as f32,
        max_ang_vel as f32,
        accel_max as f32,
        (accel_max / input_tc) as f32,
        dt as f32,
        true,
    ) as f64
}

#[allow(clippy::too_many_arguments)]
fn update_scurve(
    use_pos: bool,
    use_vel: bool,
    desired_pos: f64,
    desired_vel: f64,
    input_tc: f64,
    rate_tc: f64,
    accel_limit: f64,
    vel_limit: f64,
    dt: f64,
    st: &mut SCurveState,
) {
    let i = st.pos.len();
    let prev_pos = st.pos[i - 1];
    let prev_vel = st.vel[i - 1];
    let prev_accel = st.accel[i - 1];
    let accel = if use_pos {
        let desired_ang_vel = if use_vel { desired_vel } else { 0.0 };
        attitude_command_model_f64(
            wrap_pi_f64(desired_pos - prev_pos),
            desired_ang_vel,
            prev_vel,
            prev_accel,
            vel_limit,
            accel_limit,
            input_tc,
            dt,
        )
    } else {
        attitude_command_model_f64(
            0.0,
            desired_vel,
            prev_vel,
            prev_accel,
            0.0,
            accel_limit,
            rate_tc,
            dt,
        )
    };
    let delta_pos = prev_vel * dt + accel * 0.5 * dt * dt;
    st.pos.push(wrap_pi_f64(prev_pos + delta_pos));
    st.vel.push(prev_vel + accel * dt);
    st.accel.push(accel);
}

/// 复刻 run_attitude 的 Sqrt/SCurve 循环。返回两条弧度序列与是否触及 20 s 上限。
fn simulate(inp: &Inputs, ctl: &mut Ctl<'_>) -> Result<(RadSeries, RadSeries, bool), ToolError> {
    let use_pos = inp.mode.use_pos();
    let use_vel = inp.mode.use_vel();
    let desired_pos = wrap_pi_f64(rad(inp.desired_pos_deg));
    let desired_vel = rad(inp.desired_vel_dps);
    let initial_pos = wrap_pi_f64(rad(inp.initial_pos_deg));
    let initial_vel = rad(inp.initial_vel_dps);
    let vel_limit = rad(inp.rate_max_dps);
    let accel_limit = rad(inp.accel_max_dps2);
    let input_tc = inp.input_tc_s;
    let rate_tc = inp.rate_tc_s;

    let mut sqrt = SqrtState {
        pos: vec![initial_pos],
        vel: vec![initial_vel],
        accel: vec![0.0],
    };
    let mut scurve = SCurveState {
        pos: vec![initial_pos],
        vel: vec![initial_vel],
        accel: vec![0.0],
    };
    let mut time: Vec<f64> = vec![0.0];

    let pos_tol = rad(POS_TOL_DEG);
    let vel_tol = rad(VEL_TOL_DEG);
    let mut done_time: Option<f64> = None;
    let mut i: usize = 1;
    let mut hit_max = false;
    loop {
        if i % 256 == 0 {
            ctl.checkpoint()?;
            ctl.report(
                &i18n::tr!("be.lt_kin.kin.stage_sqrt_scurve_sim"),
                5.0 + 40.0 * ((i as f64 * DT) / MAX_TIME) as f32,
            );
        }
        update_sqrt(
            use_pos,
            use_vel,
            desired_pos,
            desired_vel,
            input_tc,
            rate_tc,
            accel_limit,
            vel_limit,
            DT,
            &mut sqrt,
        );
        update_scurve(
            use_pos,
            use_vel,
            desired_pos,
            desired_vel,
            input_tc,
            rate_tc,
            accel_limit,
            vel_limit,
            DT,
            &mut scurve,
        );
        let t = i as f64 * DT;
        time.push(t);
        if done_time.is_none() {
            let done = if use_pos {
                wrap_pi_f64(desired_pos - sqrt.pos[i]).abs() < pos_tol
                    && wrap_pi_f64(desired_pos - scurve.pos[i]).abs() < pos_tol
            } else {
                (desired_vel - sqrt.vel[i]).abs() < vel_tol
                    && (desired_vel - scurve.vel[i]).abs() < vel_tol
            };
            if done {
                done_time = Some(t);
            }
        } else {
            let limit = (done_time.unwrap_or(0.0) + 0.5).max(inp.end_time_s);
            if t > limit {
                break;
            }
        }
        if t >= MAX_TIME {
            hit_max = true;
            break;
        }
        i += 1;
        if i > 100_000 {
            return Err(ToolError::Internal(i18n::tr!(
                "be.lt_kin.kin.sqrt_scurve_sim_loop_limit"
            )));
        }
    }
    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_sqrt_scurve_sim"), 45.0);
    let rs = RadSeries {
        time: time.clone(),
        pos: sqrt.pos,
        vel: sqrt.vel,
        accel: sqrt.accel,
    };
    let cs = RadSeries {
        time,
        pos: scurve.pos,
        vel: scurve.vel,
        accel: scurve.accel,
    };
    Ok((rs, cs, hit_max))
}

// ---------------------------------------------------------------------------
// Ruckig 最小时间轨迹采样
// ---------------------------------------------------------------------------

struct RuckigOut {
    time: Vec<f64>,
    pos: Vec<f64>,
    vel: Vec<f64>,
    accel: Vec<f64>,
    jerk: Vec<f64>,
    duration: f64,
    valid: bool,
}

fn simulate_ruckig(inp: &Inputs, ctl: &mut Ctl<'_>) -> Result<RuckigOut, ToolError> {
    let use_pos = inp.mode.use_pos();
    let desired_pos = wrap_pi_f64(rad(inp.desired_pos_deg));
    let desired_vel = rad(inp.desired_vel_dps);
    let initial_pos = wrap_pi_f64(rad(inp.initial_pos_deg));
    let initial_vel = rad(inp.initial_vel_dps);
    let vel_limit = rad(inp.rate_max_dps);
    let v_max = if vel_limit > 0.0 {
        vel_limit
    } else {
        f64::INFINITY
    };
    let a_max = rad(inp.accel_max_dps2);
    let tc = if use_pos {
        inp.input_tc_s
    } else {
        inp.rate_tc_s
    };
    let jerk_infinite = tc <= 0.0;
    let j_max = if jerk_infinite { J_INF_EFF } else { a_max / tc };
    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_ruckig_trajectory"), 50.0);

    let traj = if use_pos {
        ruckig::solve_position(
            initial_pos,
            initial_vel,
            desired_pos,
            desired_vel,
            a_max,
            v_max,
            j_max,
        )
    } else {
        ruckig::solve_velocity(initial_pos, initial_vel, desired_vel, a_max, v_max, j_max)
    };
    let Some(traj) = traj else {
        return Ok(RuckigOut {
            time: vec![0.0],
            pos: vec![initial_pos],
            vel: vec![initial_vel],
            accel: vec![0.0],
            jerk: vec![0.0],
            duration: 0.0,
            valid: false,
        });
    };
    let duration = traj.duration;
    let n = if duration > 0.0 {
        (duration / DT).floor() as usize + 1
    } else {
        1
    };
    let n = n.min(200_000);
    let mut time = Vec::with_capacity(n);
    let mut pos = Vec::with_capacity(n);
    let mut vel = Vec::with_capacity(n);
    let mut accel = Vec::with_capacity(n);
    let mut jerk = Vec::with_capacity(n);
    let mut t = 0.0f64;
    for k in 0..n {
        if k % 512 == 0 {
            ctl.checkpoint()?;
        }
        time.push(t);
        let te = if jerk_infinite { t + J_INF_EPS } else { t };
        let st = traj.at_time(te);
        pos.push(if st.p.is_finite() { st.p } else { desired_pos });
        vel.push(if st.v.is_finite() { st.v } else { desired_vel });
        accel.push(if st.a.is_finite() { st.a } else { 0.0 });
        jerk.push(if jerk_infinite { 0.0 } else { st.j });
        t += DT;
    }
    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_ruckig_trajectory"), 65.0);
    Ok(RuckigOut {
        time,
        pos,
        vel,
        accel,
        jerk,
        duration,
        valid: true,
    })
}

// ---------------------------------------------------------------------------
// 指标
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn series_metrics(
    time: &[f64],
    pos_deg: &[f64],
    vel_dps: &[f64],
    accel_dps2: &[f64],
    jerk_dps3: Option<&[f64]>,
    use_pos: bool,
    desired_pos_deg: f64,
    desired_vel_dps: f64,
    trajectory_duration_s: f64,
) -> Value {
    let n = time.len();
    if n == 0 {
        return json!({});
    }
    let err: Vec<f64> = if use_pos {
        pos_deg
            .iter()
            .map(|p| {
                let mut e = desired_pos_deg - p;
                while e > 180.0 {
                    e -= 360.0;
                }
                while e <= -180.0 {
                    e += 360.0;
                }
                e
            })
            .collect()
    } else {
        vel_dps.iter().map(|v| desired_vel_dps - v).collect()
    };
    let step = err[0];
    let command_abs = step.abs();
    let dir = if command_abs > 1e-12 {
        step.signum()
    } else if use_pos && vel_dps[0].abs() > 1e-12 {
        vel_dps[0].signum()
    } else {
        0.0
    };
    let progress: Vec<f64> = if command_abs > 1e-12 {
        err.iter().map(|e| 1.0 - (dir * e) / command_abs).collect()
    } else {
        vec![1.0; n]
    };
    let overshoot = if dir != 0.0 {
        err.iter()
            .map(|e| (-dir * e).max(0.0))
            .fold(0.0f64, f64::max)
    } else {
        0.0
    };
    let overshoot_pct = if command_abs > 1e-12 {
        Some(overshoot / command_abs * 100.0)
    } else {
        None
    };
    let steady = err[n - 1].abs();
    let tracking_rmse = (err.iter().map(|e| e * e).sum::<f64>() / n as f64).sqrt();

    let cross_time = |target: f64| -> Option<f64> {
        if command_abs <= 1e-12 {
            return Some(0.0);
        }
        if progress[0] >= target {
            return Some(time[0]);
        }
        for i in 1..n {
            if progress[i] >= target {
                let p0 = progress[i - 1];
                let p1 = progress[i];
                let frac = if (p1 - p0).abs() > 1e-15 {
                    (target - p0) / (p1 - p0)
                } else {
                    0.0
                };
                let frac = frac.clamp(0.0, 1.0);
                return Some(time[i - 1] + (time[i] - time[i - 1]) * frac);
            }
        }
        None
    };
    let t10 = cross_time(0.1);
    let t90 = cross_time(0.9);
    let rise_time = match (t10, t90) {
        (Some(a), Some(b)) => Some((b - a).max(0.0)),
        _ => None,
    };
    let band = (0.02 * command_abs).max(0.05);
    let mut last_out: Option<usize> = None;
    for (i, e) in err.iter().enumerate() {
        if e.abs() > band {
            last_out = Some(i);
        }
    }
    let settling = match last_out {
        None => Some(0.0),
        Some(i) if i + 1 < n => Some(time[i + 1]),
        Some(_) => None,
    };

    let peak_abs = |xs: &[f64]| xs.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    let unit_deg = if use_pos { "deg" } else { "dps" };
    let mut m = Map::new();
    m.insert("n_samples".into(), json!(n));
    m.insert(
        "duration_s".into(),
        num_or_null(*time.last().unwrap_or(&0.0)),
    );
    m.insert(
        "trajectory_duration_s".into(),
        num_or_null(trajectory_duration_s),
    );
    m.insert(
        "end_pos_deg".into(),
        num_or_null(*pos_deg.last().unwrap_or(&0.0)),
    );
    m.insert(
        "end_vel_dps".into(),
        num_or_null(*vel_dps.last().unwrap_or(&0.0)),
    );
    m.insert(
        "end_accel_dps2".into(),
        num_or_null(*accel_dps2.last().unwrap_or(&0.0)),
    );
    m.insert("peak_abs_vel_dps".into(), num_or_null(peak_abs(vel_dps)));
    m.insert(
        "peak_abs_accel_dps2".into(),
        num_or_null(peak_abs(accel_dps2)),
    );
    m.insert(
        "peak_abs_jerk_dps3".into(),
        match jerk_dps3 {
            Some(j) => num_or_null(peak_abs(j)),
            None => Value::Null,
        },
    );
    m.insert(format!("command_step_{unit_deg}"), num_or_null(step));
    m.insert(format!("initial_error_{unit_deg}"), num_or_null(step.abs()));
    if use_pos {
        m.insert("overshoot_deg".into(), num_or_null(overshoot));
        m.insert("steady_state_error_deg".into(), num_or_null(steady));
        m.insert("tracking_rmse_deg".into(), num_or_null(tracking_rmse));
        m.insert("settling_band_deg".into(), num_or_null(band));
    } else {
        m.insert("overshoot_dps".into(), num_or_null(overshoot));
        m.insert("steady_state_error_dps".into(), num_or_null(steady));
        m.insert("tracking_rmse_dps".into(), num_or_null(tracking_rmse));
        m.insert("settling_band_dps".into(), num_or_null(band));
    }
    m.insert(
        "overshoot_pct".into(),
        match overshoot_pct {
            Some(x) => num_or_null(x),
            None => Value::Null,
        },
    );
    m.insert(
        "delay_10pct_s".into(),
        match t10 {
            Some(x) => num_or_null(x),
            None => Value::Null,
        },
    );
    m.insert(
        "rise_time_s".into(),
        match rise_time {
            Some(x) => num_or_null(x),
            None => Value::Null,
        },
    );
    m.insert(
        "settling_time_s".into(),
        match settling {
            Some(x) => num_or_null(x),
            None => Value::Null,
        },
    );
    Value::Object(m)
}

// ---------------------------------------------------------------------------
// 抽稀与序列输出
// ---------------------------------------------------------------------------

fn decimate_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n <= max_points || max_points < 2 {
        return (0..n).collect();
    }
    let m = max_points;
    let mut idx: Vec<usize> = Vec::with_capacity(m);
    for k in 0..m {
        let i = ((k as f64) * ((n - 1) as f64) / ((m - 1) as f64)).round() as usize;
        let i = i.min(n - 1);
        if idx.last() != Some(&i) {
            idx.push(i);
        }
    }
    if idx.last() != Some(&(n - 1)) {
        idx.push(n - 1);
    }
    idx
}

fn take_f64(xs: &[f64], idx: &[usize], scale: f64) -> Vec<Value> {
    idx.iter().map(|&i| json!(round6(xs[i] * scale))).collect()
}

fn series_json(
    label: &str,
    time: &[f64],
    pos_rad: &[f64],
    vel_rad: &[f64],
    accel_rad: &[f64],
    jerk_rad: Option<&[f64]>,
    idx: &[usize],
) -> Value {
    let mut m = Map::new();
    m.insert("label".into(), json!(label));
    m.insert("time_s".into(), json!(take_f64(time, idx, 1.0)));
    m.insert(
        "pos_deg".into(),
        json!(take_f64(pos_rad, idx, 180.0 / std::f64::consts::PI)),
    );
    m.insert(
        "vel_dps".into(),
        json!(take_f64(vel_rad, idx, 180.0 / std::f64::consts::PI)),
    );
    m.insert(
        "accel_dps2".into(),
        json!(take_f64(accel_rad, idx, 180.0 / std::f64::consts::PI)),
    );
    if let Some(j) = jerk_rad {
        m.insert(
            "jerk_dps3".into(),
            json!(take_f64(j, idx, 180.0 / std::f64::consts::PI)),
        );
    }
    Value::Object(m)
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 运行 KinematicTool 运动学输入整形仿真。详见模块头注释（输入参数 / 输出 schema / 已知差异）。
///
/// # Errors
/// - BadParams：参数类型/范围非法、未知 axis/mode、初值或目标速率超出有限 rate_max、use_log_params 无日志；
/// - Cancelled：ctl.checkpoint() 检测到取消；
/// - Internal：内部循环安全上限（不应发生）。
pub fn run(
    log: Option<&logparse::LogFile>,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
    ctl.checkpoint()?;
    let mut warnings: Vec<String> = Vec::new();
    let inp = parse_inputs(log, params, &mut warnings)?;
    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_parse_params"), 2.0);

    let use_pos = inp.mode.use_pos();
    let use_vel = inp.mode.use_vel();
    let desired_pos_wrapped_deg = deg(wrap_pi_f64(rad(inp.desired_pos_deg)));
    let desired_vel_dps = if use_vel { inp.desired_vel_dps } else { 0.0 };

    let (sqrt_rs, scurve_rs, hit_max) = simulate(&inp, ctl)?;
    if hit_max {
        if inp.mode == Mode::AngleRate && inp.desired_vel_dps != 0.0 {
            warnings.push(i18n::tr!(
                "be.lt_kin.kin.sqrt_scurve_hit_max_time_angle_rate"
            ));
        } else {
            warnings.push(i18n::tr!("be.lt_kin.kin.sqrt_scurve_hit_max_time"));
        }
    }
    let n_sqrt = sqrt_rs.time.len();

    let scurve_jerk_rad: Vec<f64> = (0..n_sqrt.saturating_sub(1))
        .map(|i| (scurve_rs.accel[i + 1] - scurve_rs.accel[i]) / DT)
        .collect();
    let scurve_jerk_time: Vec<f64> = (0..scurve_jerk_rad.len())
        .map(|i| scurve_rs.time[i] + DT * 0.5)
        .collect();

    let rk = simulate_ruckig(&inp, ctl)?;
    if !rk.valid {
        warnings.push(i18n::tr!("be.lt_kin.kin.ruckig_solve_failed"));
    }
    let n_rk = rk.time.len();

    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_compute_metrics"), 75.0);
    let to_deg = 180.0 / std::f64::consts::PI;
    let sqrt_pos_deg: Vec<f64> = sqrt_rs.pos.iter().map(|x| x * to_deg).collect();
    let sqrt_vel_dps: Vec<f64> = sqrt_rs.vel.iter().map(|x| x * to_deg).collect();
    let sqrt_accel: Vec<f64> = sqrt_rs.accel.iter().map(|x| x * to_deg).collect();
    let scurve_pos_deg: Vec<f64> = scurve_rs.pos.iter().map(|x| x * to_deg).collect();
    let scurve_vel_dps: Vec<f64> = scurve_rs.vel.iter().map(|x| x * to_deg).collect();
    let scurve_accel: Vec<f64> = scurve_rs.accel.iter().map(|x| x * to_deg).collect();
    let scurve_jerk_dps: Vec<f64> = scurve_jerk_rad.iter().map(|x| x * to_deg).collect();
    let rk_pos_deg: Vec<f64> = rk.pos.iter().map(|x| x * to_deg).collect();
    let rk_vel_dps: Vec<f64> = rk.vel.iter().map(|x| x * to_deg).collect();
    let rk_accel: Vec<f64> = rk.accel.iter().map(|x| x * to_deg).collect();
    let rk_jerk: Vec<f64> = rk.jerk.iter().map(|x| x * to_deg).collect();

    let m_sqrt = series_metrics(
        &sqrt_rs.time,
        &sqrt_pos_deg,
        &sqrt_vel_dps,
        &sqrt_accel,
        None,
        use_pos,
        desired_pos_wrapped_deg,
        desired_vel_dps,
        *sqrt_rs.time.last().unwrap_or(&0.0),
    );
    let m_scurve = series_metrics(
        &scurve_rs.time,
        &scurve_pos_deg,
        &scurve_vel_dps,
        &scurve_accel,
        Some(&scurve_jerk_dps),
        use_pos,
        desired_pos_wrapped_deg,
        desired_vel_dps,
        *scurve_rs.time.last().unwrap_or(&0.0),
    );
    let m_ruckig = series_metrics(
        &rk.time,
        &rk_pos_deg,
        &rk_vel_dps,
        &rk_accel,
        Some(&rk_jerk),
        use_pos,
        desired_pos_wrapped_deg,
        desired_vel_dps,
        rk.duration,
    );

    ctl.report(&i18n::tr!("be.lt_kin.kin.stage_assemble_result"), 90.0);
    let idx_sqrt = decimate_indices(n_sqrt, MAX_POINTS);
    let idx_jerk = decimate_indices(scurve_jerk_time.len(), MAX_POINTS);
    let idx_rk = decimate_indices(n_rk, MAX_POINTS);
    let mut sqrt_obj = series_json(
        "Sqrt (pre 4.7)",
        &sqrt_rs.time,
        &sqrt_rs.pos,
        &sqrt_rs.vel,
        &sqrt_rs.accel,
        None,
        &idx_sqrt,
    );
    if let Some(o) = sqrt_obj.as_object_mut() {
        o.insert("jerk_time_s".into(), json!([]));
        o.insert("jerk_dps3".into(), json!([]));
    }
    let mut scurve_obj = series_json(
        "SCurve (4.7+)",
        &scurve_rs.time,
        &scurve_rs.pos,
        &scurve_rs.vel,
        &scurve_rs.accel,
        None,
        &idx_sqrt,
    );
    if let Some(o) = scurve_obj.as_object_mut() {
        o.insert(
            "jerk_time_s".into(),
            json!(take_f64(&scurve_jerk_time, &idx_jerk, 1.0)),
        );
        o.insert(
            "jerk_dps3".into(),
            json!(take_f64(&scurve_jerk_rad, &idx_jerk, to_deg)),
        );
    }
    let mut rk_obj = series_json(
        "Minimum time",
        &rk.time,
        &rk.pos,
        &rk.vel,
        &rk.accel,
        Some(&rk.jerk),
        &idx_rk,
    );
    if let Some(o) = rk_obj.as_object_mut() {
        o.insert("valid".into(), json!(rk.valid));
        o.insert("trajectory_duration_s".into(), num_or_null(rk.duration));
        o.insert(
            "jerk_dps3".into(),
            json!(take_f64(&rk.jerk, &idx_rk, to_deg)),
        );
    }

    // 数值卫生：任何非有限值都不允许进入 JSON（序列/指标会落成 null 或省略）；若真的出现则写 warning。
    let nonfinite = [
        &sqrt_pos_deg,
        &sqrt_vel_dps,
        &sqrt_accel,
        &scurve_pos_deg,
        &scurve_vel_dps,
        &scurve_accel,
        &scurve_jerk_dps,
        &rk_pos_deg,
        &rk_vel_dps,
        &rk_accel,
        &rk_jerk,
    ]
    .iter()
    .any(|xs| xs.iter().any(|x| !x.is_finite()));
    if nonfinite {
        warnings.push(i18n::tr!("be.lt_kin.kin.nonfinite_values_warning"));
    }

    let params_out = json!({
        "ATC_RATE_R_MAX": inp.ps.atc_rate_r_max,
        "ATC_RATE_P_MAX": inp.ps.atc_rate_p_max,
        "ATC_RATE_Y_MAX": inp.ps.atc_rate_y_max,
        "ATC_ACC_R_MAX": inp.ps.atc_acc_r_max,
        "ATC_ACC_P_MAX": inp.ps.atc_acc_p_max,
        "ATC_ACC_Y_MAX": inp.ps.atc_acc_y_max,
        "ACRO_RP_RATE_TC": inp.ps.acro_rp_rate_tc,
        "PILOT_Y_RATE_TC": inp.ps.pilot_y_rate_tc,
        "ATC_INPUT_TC": inp.ps.atc_input_tc,
    });

    let out = json!({
        "schema": 1,
        "tool": "kinematic_tool",
        "title": i18n::tr!("be.lt_kin.kin.title"),
        "axis": inp.axis.key(),
        "axis_label": inp.axis.label(),
        "mode": inp.mode.key(),
        "inputs": {
            "desired_pos_deg": inp.desired_pos_deg,
            "desired_vel_dps": inp.desired_vel_dps,
            "initial_pos_deg": inp.initial_pos_deg,
            "initial_vel_dps": inp.initial_vel_dps,
            "end_time_s": inp.end_time_s,
            "rate_max_dps": inp.rate_max_dps,
            "accel_max_dps2": inp.accel_max_dps2,
            "input_tc_s": inp.input_tc_s,
            "rate_tc_s": inp.rate_tc_s,
            "dt_s": DT,
            "max_time_s": MAX_TIME,
            "pos_tol_deg": POS_TOL_DEG,
            "vel_tol_deg": VEL_TOL_DEG,
            "use_pos": use_pos,
            "use_vel": use_vel,
        },
        "params": params_out,
        "target": {
            "pos_deg": round6(desired_pos_wrapped_deg),
            "vel_dps": round6(desired_vel_dps),
            "use_pos": use_pos,
            "use_vel": use_vel,
        },
        "series": {
            "sqrt": sqrt_obj,
            "scurve": scurve_obj,
            "ruckig": rk_obj,
        },
        "metrics": {
            "sqrt": m_sqrt,
            "scurve": m_scurve,
            "ruckig": m_ruckig,
        },
        "warnings": warnings,
        "source": {
            "webtools_commit": "6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49",
            "ardupilot_math_commit": "f3836cfae71dd57a998e539b1ee6a6cd647a9227",
            "ruckig": "v0.15.3 (MIT)",
        },
    });
    ctl.report(&i18n::tr!("be.lt_kin.common.stage_done"), 100.0);
    Ok(out)
}
