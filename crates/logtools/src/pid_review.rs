//! pid_review — PID / RATE 时域、频域与闭环阶跃响应回顾（对标 ArduPilot WebTools PIDReview）。
//!
//! ## 来源与许可
//!
//! 算法移植/改写自 ArduPilot WebTools（GPL-3.0，https://github.com/ArduPilot/WebTools ，
//! 上游 commit `6a1e594`，2026-12-15 审计快照）：
//!
//! - `PIDReview/PIDReview.js`：参数变化分段（`load` / `get_PID_param_names`）、批次切分
//!   （`split_into_batches`）、FFT 平均（`run_batch_fft`）、阶跃响应统计（`get_step_stats`）、
//!   维纳滤波阶跃估计（`redraw_step`）、参数表头/轴定义；
//! - `PIDReview/index.html`：默认参数（FFT window 512、dB 幅值、Hz 频率）；
//! - `Libraries/fft.js`：`hanning`、`window_correction_factors`、`rfft_freq`、`run_fft`、
//!   `to_double_sided`、`to_fft_format`、`fft_amplitude_scale`；
//! - `modules/fft.js/dist/fft.js`（indutny/fft.js，MIT）：仅用其接口语义，Rust 侧自写 radix-2 FFT。
//!
//! 本文件是独立的 Rust 重写，不复制 WebTools 的页面/JS 资源。相对上游的修改：
//! 用 Rust + serde_json 输出结构化结果；补齐缺字段降级、非法参数校验、取消检查点、
//! 曲线抽稀（每序列 ≤2000 点）、JSON 中 NaN/Infinity 转 null；额外给出目标→响应的
//! H1 频响（幅值/相位/相干，WebTools 图上未直接画出，仅用于阶跃估计）与各段统计量。
//!
//! ## 算法要点
//!
//! 1. 机型与轴：Copter（PIDR/PIDP/PIDY 与 RATE 的 R/P/Y）、Plane（PIDR/PIDP/PIDY、
//!    PIQR/PIQP/PIQY 与 RATE 的 R/P/Y）、Rover（PIDS/PIDA）；按参数前缀自动识别机型。
//! 2. 参数分段：扫描日志里该轴 PID 参数的每一次变化；相邻变化间隔 ≤1 s 视为同一批修改
//!    （合并进同一段，段起点取最后一次变化时间），否则切出新 Test；第一段 start=0，
//!    最后一段 end=null（开放）。参数集合：KP/KI/KD/KFF/KDFF/IMAX/FLTT/NTF/FLTE/NEF/FLTD/SMAX
//!    对应参数 <prefix>P/I/D/FF/D_FF/IMAX/FLTT/NTF/FLTE/NEF/FLTD/SMAX。
//! 3. 批次切分：与 `split_into_batches` 一致——从第一段起点开始，按“瞬时采样间隔 >
//!    目前平均间隔的 5 倍”或到达参数段末尾/日志末尾切批，每批至少 64 点；
//!    每批采样率 = (n-1)/(t_last - t_first)。
//! 4. 频谱：Hanning 窗（分母 N-1）、50% 重叠；每批按 `run_fft` 缩放（DC/Nyquist 1/N，
//!    其余 2/N）；窗口中心时间用**全局平均采样率**换算（`center*sample_time + t0`，
//!    这是 WebTools 原口径，多采样率批次下窗口时间会漂移，本项目保持对齐）；
//!    平均幅值 = mean(|X_k|)·线性窗校正；dB = 20 log10；PSD = mean(|X_k|²)·energy²·0.5/res，
//!    PSD dB = 10 log10。时间窗选取沿用 `find_start_index`/`find_end_index` 语义：
//!    取“最后一个 < start 的窗口”到“最后一个 ≤ end 的窗口”再向后多含一个窗口。
//! 5. 阶跃响应：每个 Test 内重跑 FFT（窗长同 FFT，重叠 window/16），仅保留目标窗内
//!    绝对值最大值 ≥20 的窗口；对每个窗口做双边长谱的维纳滤波
//!    H = Y·conj(X) / (|X|² + sn)，sn 为 25 Hz 高斯累积正则项的倒数（见 `step_regularization`），
//!    逆 FFT 后累加得到阶跃响应，再对窗口取均值。统计窗口 0–0.4 s，终值取 0.2–0.4 s 均值；
//!    终值不在 [0.5,1.5] 时只返回 {final, unreliable:true}。上升时间 10–90%、
//!    峰值/峰值时间、超调（末段仍上升则记 0）、5% 稳态时间，以及“末段仍上升”判定均逐条照搬。
//! 6. 时域：目标/响应/输出/误差等原始曲线按时间窗过滤（样本取批次内、时间闭区间），
//!    并提供 min/max/mean/rms、RMSE、最大绝对误差、Pearson 相关。
//!
//! ## 已知差异 / 未实现
//!
//! - WebTools 的 UI 默认轴是“第一个有数据的轴”（Copter 为 PIDR）；RGCS 默认 `source=auto`
//!   优先选 RATE（原始目标 + 直接输出），`source:"pid"` 可复现 WebTools 的 PID 视图。
//! - WebTools 在平均采样率 ≤50 Hz 且阶跃使能时，25 Hz 截止频率超出 Nyquist，`findIndex`
//!   返回 -1 导致正则项退化为常数 1e8、阶跃幅度被压到近 0（上游 quirk）；本实现保留该行为
//!   以对齐参考数值，并在 warnings 里明确提示。默认 FFT 窗 512 下多数 10–50 Hz 日志都会
//!   触发；只有 `fft_window` 足够大、使 avg_rate>50 时才有正常量纲的阶跃估计。
//! - WebTools 的 `redraw_step` 对每 Test 画全部单窗估计并叠加均值；本实现只输出均值曲线与
//!   估计数量（`estimate_count`），不输出逐窗曲线（体积考虑）。
//! - WebTools 没有导出；本实现额外输出 H1 频响与分段统计，属 RGCS 扩展，不参与黄金对照。
//! - 阶跃指标没有“延迟/稳态误差”独立字段：延迟未由上游定义；稳态以 5% 带内时间
//!   （settling_time_s）与终值（final）表达。`settled=false` 表示 0.4 s 内未进入 5% 带。
//! - PID 消息缺某个 P/I/D/FF 字段时按 0 处理并给出 warning（WebTools 会直接得到 NaN/报错）；
//!   RATE 缺 Out 字段时省略输出曲线；缺 Err 的 PID 用 target-response 计算误差。
//! - 未支持：WebTools 的频域 RPM 轴/对数坐标/线性幅值切换（数据里保留线性幅值，
//!   RPM = Hz×60 由前端换算）、PID Spectrogram 的完整时频图（本实现输出每窗口 FFT 的
//!   平均结果，不输出二维谱图矩阵）、交互式缩放（由前端调用时传时间窗即可）。
//!
//! ## 参数（params）
//!
//! - `axis`: 可选。`"roll"|"pitch"|"yaw"|"steer"|"speed"`，或消息名 `"RATE_R"`、`"PIDR"` 等；
//!   省略时自动选（`source=auto` 优先 RATE，否则 PID；顺序 roll→pitch→yaw）。
//! - `source`: `"auto"`（默认）| `"rate"` | `"pid"`。
//! - `vehicle`: `"auto"`（默认）| `"copter"` | `"plane"` | `"rover"`。
//! - `time_start_s`, `time_end_s`: 可选秒；缺省为 floor(轴数据起点)/ceil(轴数据终点)。
//!   非法（非有限、start<0、end<=start）→ `bad_params`。
//! - `fft_window`: 2 的幂，默认 512；允许 32..=32768。
//! - `include_step`: bool，默认 true；false 时跳过阶跃估计（`step_response.available=false`）。
//!
//! ## 结果 JSON（data）
//!
//! 顶层：`schema`(=1)、`kind`(="pid_review")、`vehicle`、`axis`、`source`、`id`（消息/轴 id，
//! 如 `RATE_R`）、`message`、`units`、`param_prefix`、`selected_axis`、`channels`
//! （如 `["target","response","output","error"]`）、`time_window`、`time_domain`、
//! `segments`、`frequency`、`step_response`、`axes`（当前仅含选中轴的完整对象，字段同下）、
//! `stats`、`warnings`（字符串数组）。`segments/frequency/step_response/time_domain` 顶层
//! 是选中轴的镜像；`axes[i]` 含同一份数据（便于前端按轴遍历）。
//!
//! - `time_window`: `{start_s,end_s,fft_window,sample_count,downsampled}`；`sample_count` 为
//!   时间窗内参与时域输出的样本数（来自批次，不含被批次切分丢弃的末点）。
//! - `segments[i]`: `{index,start_s,end_s(null=开放),effective_end_s,params:{KP,KI,KD,FF,
//!   D_FF,I_max,Target_filter,Notch_target,Error_filter,Notch_error,D_filter,Slew_max},
//!   param_names:{短名→完整参数名},sample_count,batches:[{start_s,end_s,samples,
//!   sample_rate_hz}],stats}`。`stats` 为该段内 target/response/output/error 的
//!   min/max/mean/rms 及 rmse/max_abs_error/correlation；空段为 null。
//! - `time_domain`: `{units,sample_count,downsampled(>2000 时抽稀),series:{time_s,target,
//!   response,output?,error,p?,i?,d?,ff?,dff?},segment_index,stats}`。单位同 `units`
//!   （Copter/Plane PID 为 deg/s，RATE 为 deg/s，Plane 固定翼 PID 亦 deg/s，Rover PIDA 为 m/s）。
//!   抽稀按等步长取点并强制保留首尾，≤2000 点/序列。
//! - `frequency`: `{available,reason?,fft_window,average_sample_rate_hz,
//!   frequency_resolution_hz,window_correction:{linear,energy},freq_hz,downsampled,
//!   bins_total,segments:[{segment,window_count,window_start_s,window_end_s,
//!   keys:{target|response|output|error|p|i|d|ff|dff:{amplitude_db,amplitude,psd_db}},
//!   transfer:{magnitude,magnitude_db,phase_deg,coherence}}]}`。
//!   `freq_hz` 与每个数组同索引、同抽稀；`amplitude_db`=20log10(线性幅值)，
//!   `amplitude`=线性幅值（与输入同单位），`psd_db`=10log10(PSD)（单位²/Hz，dB/Hz）；
//!   `transfer` 为 RGCS 扩展：H1=Σ(Y·conj(X))/Σ|X|²，单位（响应/目标），
//!   phase_deg 为度，coherence∈[0,1]；非有限/零功率位置为 null。
//! - `step_response`: `{available,window_size,sample_rate_hz,min_target,time_s,response,
//!   stats,tests:[{segment,estimate_count,time_s,response,stats,unreliable}]}`。
//!   `time_s`（秒，从 0 起，步长 1/平均采样率）与 `response`（无量纲/归一化阶跃，
//!   目标为 1）为均值曲线；`stats` 字段：`final`（终值，0.2–0.4 s 均值）、`unreliable`
//!   （终值不在 [0.5,1.5]）、`rise_time_s`（10–90%）、`peak`、`peak_time_s`、
//!   `overshoot_pct`（相对终值 %）、`settling_time_s`（最后一次离开 5% 带后回到带内的时间，
//!   null 表示 0.4 s 内未稳定）、`settled`。顶层 `stats` 取首个有统计的 Test；
//!   `time_s/response` 取首个有估计的 Test；各 Test 明细在 `tests`。
//! - `warnings`: 数据缺失/不可靠/低采样率退化/时间窗内无窗口等提示。

use std::f64::consts::PI;

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

const MAX_POINTS: usize = 2000;
const STEP_MIN_TARGET: f64 = 20.0;
const STEP_END_TIME: f64 = 0.4;
const STEP_FINAL_START: f64 = 0.2;
const STEP_FINAL_MIN: f64 = 0.5;
const STEP_FINAL_MAX: f64 = 1.5;
const STEP_RISING_TIME: f64 = 0.05;
const STEP_SETTLE_BAND: f64 = 0.05;
const CUTOFF_HZ: f64 = 25.0;
const MIN_BATCH_SAMPLES: usize = 64;
const RAD2DEG: f64 = 180.0 / PI;

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

fn internal(msg: impl Into<String>) -> ToolError {
    ToolError::Internal(msg.into())
}

/// WebTools 参数表：短键 → 参数后缀；顺序即 WebTools `get_PID_param_names` 的顺序。
const PARAM_KEYS: [(&str, &str); 12] = [
    ("KP", "P"),
    ("KI", "I"),
    ("KD", "D"),
    ("FF", "FF"),
    ("D_FF", "D_FF"),
    ("I_max", "IMAX"),
    ("Target_filter", "FLTT"),
    ("Notch_target", "NTF"),
    ("Error_filter", "FLTE"),
    ("Notch_error", "NEF"),
    ("D_filter", "FLTD"),
    ("Slew_max", "SMAX"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Vehicle {
    Copter,
    Plane,
    Rover,
}

impl Vehicle {
    fn as_str(self) -> &'static str {
        match self {
            Self::Copter => "copter",
            Self::Plane => "plane",
            Self::Rover => "rover",
        }
    }
}

#[derive(Clone, Copy)]
struct AxisDef {
    id: &'static str,
    canonical: &'static str,
    source: &'static str,
    msg: &'static str,
    rate_axis: Option<&'static str>,
    prefixes: &'static [&'static str],
    unit_scale: f64,
    units: &'static str,
}

const COPTER_AXES: &[AxisDef] = &[
    AxisDef {
        id: "RATE_R",
        canonical: "roll",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("R"),
        prefixes: &["ATC_RAT_RLL_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "RATE_P",
        canonical: "pitch",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("P"),
        prefixes: &["ATC_RAT_PIT_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "RATE_Y",
        canonical: "yaw",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("Y"),
        prefixes: &["ATC_RAT_YAW_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDR",
        canonical: "roll",
        source: "pid",
        msg: "PIDR",
        rate_axis: None,
        prefixes: &["ATC_RAT_RLL_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDP",
        canonical: "pitch",
        source: "pid",
        msg: "PIDP",
        rate_axis: None,
        prefixes: &["ATC_RAT_PIT_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDY",
        canonical: "yaw",
        source: "pid",
        msg: "PIDY",
        rate_axis: None,
        prefixes: &["ATC_RAT_YAW_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
];

const PLANE_AXES: &[AxisDef] = &[
    AxisDef {
        id: "RATE_R",
        canonical: "roll",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("R"),
        prefixes: &["Q_A_RAT_RLL_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "RATE_P",
        canonical: "pitch",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("P"),
        prefixes: &["Q_A_RAT_PIT_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "RATE_Y",
        canonical: "yaw",
        source: "rate",
        msg: "RATE",
        rate_axis: Some("Y"),
        prefixes: &["Q_A_RAT_YAW_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDR",
        canonical: "roll",
        source: "pid",
        msg: "PIDR",
        rate_axis: None,
        prefixes: &["RLL_RATE_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDP",
        canonical: "pitch",
        source: "pid",
        msg: "PIDP",
        rate_axis: None,
        prefixes: &["PTCH_RATE_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDY",
        canonical: "yaw",
        source: "pid",
        msg: "PIDY",
        rate_axis: None,
        prefixes: &["YAW_RATE_"],
        unit_scale: 1.0,
        units: "deg /s",
    },
    AxisDef {
        id: "PIQR",
        canonical: "roll",
        source: "pid",
        msg: "PIQR",
        rate_axis: None,
        prefixes: &["Q_A_RAT_RLL_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIQP",
        canonical: "pitch",
        source: "pid",
        msg: "PIQP",
        rate_axis: None,
        prefixes: &["Q_A_RAT_PIT_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIQY",
        canonical: "yaw",
        source: "pid",
        msg: "PIQY",
        rate_axis: None,
        prefixes: &["Q_A_RAT_YAW_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
];

const ROVER_AXES: &[AxisDef] = &[
    AxisDef {
        id: "PIDS",
        canonical: "steer",
        source: "pid",
        msg: "PIDS",
        rate_axis: None,
        prefixes: &["ATC_STR_RAT_"],
        unit_scale: RAD2DEG,
        units: "deg /s",
    },
    AxisDef {
        id: "PIDA",
        canonical: "speed",
        source: "pid",
        msg: "PIDA",
        rate_axis: None,
        prefixes: &["ATC_SPEED_"],
        unit_scale: 1.0,
        units: "m / s",
    },
];

fn defs_for(v: Vehicle) -> &'static [AxisDef] {
    match v {
        Vehicle::Copter => COPTER_AXES,
        Vehicle::Plane => PLANE_AXES,
        Vehicle::Rover => ROVER_AXES,
    }
}

struct Settings {
    axis: Option<String>,
    source: String,
    vehicle: Option<String>,
    time_start: Option<f64>,
    time_end: Option<f64>,
    fft_window: usize,
    include_step: bool,
}

fn opt_f64(params: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let v = n.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                bad(i18n::tr!(
                    "be.lt_review.err.must_be_finite_number",
                    "key" => key
                ))
            })?;
            Ok(Some(v))
        }
        Some(_) => Err(bad(i18n::tr!(
            "be.lt_review.err.must_be_number",
            "key" => key
        ))),
    }
}

fn opt_str(params: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad(i18n::tr!(
            "be.lt_review.err.must_be_string",
            "key" => key
        ))),
    }
}

fn parse_settings(params: &Value) -> Result<Settings, ToolError> {
    let axis = opt_str(params, "axis")?
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let source = opt_str(params, "source")?
        .unwrap_or_else(|| "auto".into())
        .trim()
        .to_ascii_lowercase();
    if !matches!(source.as_str(), "auto" | "rate" | "pid") {
        return Err(bad(i18n::tr!(
            "be.lt_review.pid_review.err_bad_source",
            "value" => format!("{source:?}")
        )));
    }
    let vehicle = opt_str(params, "vehicle")?
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "auto");
    if let Some(v) = &vehicle {
        if !matches!(v.as_str(), "copter" | "plane" | "rover") {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_bad_vehicle",
                "value" => format!("{v:?}")
            )));
        }
    }
    let time_start = opt_f64(params, "time_start_s")?;
    let time_end = opt_f64(params, "time_end_s")?;
    if let Some(t) = time_start {
        if t < 0.0 {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_time_start_negative"
            )));
        }
    }
    if let (Some(a), Some(b)) = (time_start, time_end) {
        if b <= a {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_time_end_le_start"
            )));
        }
    }
    let fft_window = match opt_f64(params, "fft_window")? {
        None => 512usize,
        Some(v) => {
            if v.fract() != 0.0 || v < 32.0 || v > 32768.0 || !(v as usize).is_power_of_two() {
                return Err(bad(i18n::tr!(
                    "be.lt_review.pid_review.err_fft_window_invalid",
                    "value" => v
                )));
            }
            v as usize
        }
    };
    let include_step = match params.get("include_step") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_include_step_bool"
            )));
        }
    };
    Ok(Settings {
        axis,
        source,
        vehicle,
        time_start,
        time_end,
        fft_window,
        include_step,
    })
}

fn detect_vehicle(log: &logparse::LogFile, forced: Option<&str>) -> Result<Vehicle, ToolError> {
    if let Some(v) = forced {
        return match v {
            "copter" => Ok(Vehicle::Copter),
            "plane" => Ok(Vehicle::Plane),
            "rover" => Ok(Vehicle::Rover),
            other => Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_unsupported_vehicle",
                "value" => other
            ))),
        };
    }
    let has = |p: &str| log.params.iter().any(|(n, _)| n.starts_with(p));
    if has("ATC_RAT_") {
        return Ok(Vehicle::Copter);
    }
    if has("RLL_RATE_") || has("PTCH_RATE_") || has("YAW_RATE_") || has("Q_A_RAT_") {
        return Ok(Vehicle::Plane);
    }
    if has("ATC_STR_RAT_") || has("ATC_SPEED_") {
        return Ok(Vehicle::Rover);
    }
    let mut banner = String::new();
    for t in &log.text {
        banner.push_str(&t.text.to_ascii_lowercase());
        banner.push(' ');
    }
    if banner.contains("arducopter") || banner.contains("copter") {
        return Ok(Vehicle::Copter);
    }
    if banner.contains("arduplane") || banner.contains("plane") {
        return Ok(Vehicle::Plane);
    }
    if banner.contains("ardurover") || banner.contains("rover") {
        return Ok(Vehicle::Rover);
    }
    Err(bad(i18n::tr!(
        "be.lt_review.pid_review.err_vehicle_unknown"
    )))
}

fn axis_available(log: &logparse::LogFile, def: &AxisDef) -> bool {
    log.format_by_name(def.msg).is_some()
        && log.count_of(def.msg) > 0
        && log
            .params
            .iter()
            .any(|(n, _)| def.prefixes.iter().any(|p| n.starts_with(p)))
}

fn resolve_axis(
    log: &logparse::LogFile,
    vehicle: Vehicle,
    s: &Settings,
) -> Result<&'static AxisDef, ToolError> {
    let defs = defs_for(vehicle);
    let available: Vec<&'static AxisDef> = defs.iter().filter(|d| axis_available(log, d)).collect();
    if let Some(requested) = &s.axis {
        let req = requested.as_str();
        let mut candidates: Vec<&'static AxisDef> = Vec::new();
        if let Some(d) = defs.iter().find(|d| d.id.eq_ignore_ascii_case(req)) {
            candidates.push(d);
        } else {
            for d in defs {
                let canonical = match req {
                    "rate_roll" => "roll",
                    "rate_pitch" => "pitch",
                    "rate_yaw" => "yaw",
                    other => other,
                };
                let source_ok = match req {
                    "rate_roll" | "rate_pitch" | "rate_yaw" => d.source == "rate",
                    _ => s.source == "auto" || d.source == s.source,
                };
                if d.canonical == canonical && source_ok {
                    candidates.push(d);
                }
            }
        }
        if candidates.is_empty() {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_axis_unsupported",
                "requested" => format!("{requested:?}"),
                "vehicle" => vehicle.as_str(),
                "axes" => available
                    .iter()
                    .map(|d| d.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if let Some(d) = candidates.iter().find(|d| axis_available(log, d)) {
            return Ok(d);
        }
        return Err(bad(i18n::tr!(
            "be.lt_review.pid_review.err_axis_no_data",
            "requested" => format!("{requested:?}"),
            "axes" => available
                .iter()
                .map(|d| d.id)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let prefer: &[&str] = match s.source.as_str() {
        "rate" => &["rate"],
        "pid" => &["pid"],
        _ => &["rate", "pid"],
    };
    for src in prefer {
        if let Some(d) = defs
            .iter()
            .find(|d| d.source == *src && axis_available(log, d))
        {
            return Ok(d);
        }
    }
    Err(bad(i18n::tr!(
        "be.lt_review.pid_review.err_no_pid_data",
        "vehicle" => vehicle.as_str()
    )))
}

// ---------------------------------------------------------------------------
// 基础数学：统计、抽稀、FFT
// ---------------------------------------------------------------------------

fn finite_json(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

fn opt_json(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(x),
        _ => Value::Null,
    }
}

/// 抽稀索引：n≤max 时全取；否则按等步长取点并强制保留首尾，保证 ≤max 点。
fn downsample_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    if n <= max_points || max_points < 3 {
        return (0..n).collect();
    }
    let stride = ((n - 1) as f64 / (max_points - 1) as f64).ceil().max(1.0) as usize;
    let mut v: Vec<usize> = (0..n).step_by(stride).collect();
    if *v.last().unwrap_or(&0) != n - 1 {
        v.push(n - 1);
    }
    v
}

fn basic_stats(v: &[f64]) -> Value {
    let mut n = 0usize;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut sum = 0.0;
    let mut sq = 0.0;
    for &x in v {
        if x.is_finite() {
            n += 1;
            min = min.min(x);
            max = max.max(x);
            sum += x;
            sq += x * x;
        }
    }
    if n == 0 {
        return Value::Null;
    }
    let mean = sum / n as f64;
    json!({"min": min, "max": max, "mean": mean, "rms": (sq / n as f64).sqrt()})
}

fn pair_stats(x: &[f64], y: &[f64]) -> Map<String, Value> {
    let n = x.len().min(y.len());
    let mut cnt = 0usize;
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut sxx = 0.0;
    let mut syy = 0.0;
    let mut sxy = 0.0;
    let mut se = 0.0;
    let mut sae = 0.0;
    let mut maxe = 0.0f64;
    for i in 0..n {
        let (a, b) = (x[i], y[i]);
        if !(a.is_finite() && b.is_finite()) {
            continue;
        }
        cnt += 1;
        sx += a;
        sy += b;
        sxx += a * a;
        syy += b * b;
        sxy += a * b;
        let e = a - b;
        se += e * e;
        sae += e.abs();
        maxe = maxe.max(e.abs());
    }
    let mut m = Map::new();
    m.insert("sample_count".into(), json!(cnt));
    if cnt == 0 {
        for k in ["rmse", "mae", "max_abs_error", "correlation"] {
            m.insert(k.into(), Value::Null);
        }
        return m;
    }
    let rmse = (se / cnt as f64).sqrt();
    let mx = sx / cnt as f64;
    let my = sy / cnt as f64;
    let vx = sxx / cnt as f64 - mx * mx;
    let vy = syy / cnt as f64 - my * my;
    let cov = sxy / cnt as f64 - mx * my;
    let corr = if vx > 1e-18 && vy > 1e-18 {
        Some(cov / (vx * vy).sqrt())
    } else {
        None
    };
    m.insert("rmse".into(), finite_json(rmse));
    m.insert("mae".into(), finite_json(sae / cnt as f64));
    m.insert("max_abs_error".into(), finite_json(maxe));
    m.insert("correlation".into(), opt_json(corr));
    m
}

fn hanning(n: usize) -> Vec<f64> {
    let mut w = vec![0.0; n];
    if n <= 1 {
        return w;
    }
    let scale = 2.0 * PI / (n - 1) as f64;
    for (i, wi) in w.iter_mut().enumerate() {
        *wi = 0.5 - 0.5 * (scale * i as f64).cos();
    }
    w
}

fn window_corrections(w: &[f64]) -> (f64, f64) {
    if w.is_empty() {
        return (1.0, 1.0);
    }
    let mean: f64 = w.iter().sum::<f64>() / w.len() as f64;
    let mean_sq: f64 = w.iter().map(|x| x * x).sum::<f64>() / w.len() as f64;
    let linear = if mean > 0.0 { 1.0 / mean } else { 1.0 };
    let energy = if mean_sq > 0.0 {
        1.0 / mean_sq.sqrt()
    } else {
        1.0
    };
    (linear, energy)
}

/// 原地 radix-2 FFT；`inverse` 时使用正号并除以 n（与 fft.js inverseTransform 一致）。
fn fft_in_place(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if n <= 1 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    let sign = if inverse { 1.0 } else { -1.0 };
    while len <= n {
        let ang = sign * 2.0 * PI / len as f64;
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let half = len / 2;
        let mut i = 0usize;
        while i < n {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let a = i + k;
                let b = a + half;
                let u_re = re[a];
                let u_im = im[a];
                let v_re = re[b] * w_re - im[b] * w_im;
                let v_im = re[b] * w_im + im[b] * w_re;
                re[a] = u_re + v_re;
                im[a] = u_im + v_im;
                re[b] = u_re - v_re;
                im[b] = u_im - v_im;
                let nw_re = w_re * wlen_re - w_im * wlen_im;
                let nw_im = w_re * wlen_im + w_im * wlen_re;
                w_re = nw_re;
                w_im = nw_im;
            }
            i += len;
        }
        len <<= 1;
    }
    if inverse {
        let inv = 1.0 / n as f64;
        for i in 0..n {
            re[i] *= inv;
            im[i] *= inv;
        }
    }
}

/// 一个加窗段的实信号 FFT（单边），按 WebTools `run_fft` 缩放；返回 (re, im, 窗内绝对值最大)。
fn windowed_rfft(values: &[f64], start: usize, win: &[f64]) -> (Vec<f64>, Vec<f64>, f64) {
    let n = win.len();
    let mut re = vec![0.0f64; n];
    let mut im = vec![0.0f64; n];
    let mut tmax = 0.0f64;
    for i in 0..n {
        let v = values[start + i] * win[i];
        re[i] = v;
        let a = v.abs();
        if a > tmax {
            tmax = a;
        }
    }
    fft_in_place(&mut re, &mut im, false);
    let real_len = n / 2 + 1;
    let end_scale = 1.0 / n as f64;
    let mid_scale = 2.0 / n as f64;
    let mut out_re = vec![0.0f64; real_len];
    let mut out_im = vec![0.0f64; real_len];
    for j in 0..real_len {
        let s = if j == 0 || j == real_len - 1 {
            end_scale
        } else {
            mid_scale
        };
        out_re[j] = re[j] * s;
        out_im[j] = im[j] * s;
    }
    (out_re, out_im, tmax)
}

/// 单边谱 → 双边全长谱（去缩放），对应 WebTools `to_double_sided`。
fn to_double_sided(x_re: &[f64], x_im: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let real_len = x_re.len();
    let full_len = (real_len - 1) * 2;
    let mut re = vec![0.0f64; full_len];
    let mut im = vec![0.0f64; full_len];
    if real_len == 0 {
        return (re, im);
    }
    re[0] = x_re[0];
    im[0] = x_im[0];
    re[real_len - 1] = x_re[real_len - 1];
    im[real_len - 1] = x_im[real_len - 1];
    for i in 1..real_len - 1 {
        re[i] = x_re[i] * 0.5;
        im[i] = x_im[i] * 0.5;
        let rhs = full_len - i;
        re[rhs] = x_re[i] * 0.5;
        im[rhs] = x_im[i] * -0.5;
    }
    (re, im)
}

use std::ops::Range;

/// WebTools 的时间窗→窗口下标：`find_start_index` / `find_end_index` 原语义。
fn window_range(times: &[f64], start: f64, end: f64) -> Option<Range<usize>> {
    let n = times.len();
    if n == 0 {
        return None;
    }
    let mut lo = 0usize;
    for (j, &t) in times.iter().enumerate() {
        if t < start {
            lo = j;
        }
    }
    let mut ei = 0usize;
    for (j, &t) in times.iter().enumerate().take(n.saturating_sub(1)) {
        if t <= end {
            ei = j + 1;
        }
    }
    let hi = (ei + 1).min(n);
    if lo < hi { Some(lo..hi) } else { None }
}

// ---------------------------------------------------------------------------
// 参数分段 / 批次
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ParamSet {
    start_s: f64,
    end_s: Option<f64>,
    values: Vec<Option<f64>>,
}

#[derive(Clone, Copy, Debug)]
struct Batch {
    param_set: usize,
    sample_rate: f64,
    start: usize,
    end: usize,
}

/// 参数分段构建结果：(各 Test 的参数集, 短键→完整参数名)。
type ParamSetBuild = (Vec<ParamSet>, Vec<(String, String)>);

fn build_param_sets(
    history: &[logparse::ParamSample],
    prefixes: &[&'static str],
) -> Option<ParamSetBuild> {
    for prefix in prefixes {
        let full: Vec<String> = PARAM_KEYS
            .iter()
            .map(|(_, suf)| format!("{prefix}{suf}"))
            .collect();
        let mut cur: Vec<Option<f64>> = vec![None; PARAM_KEYS.len()];
        let mut start_time = 0.0f64;
        let mut last_set_end: Option<f64> = None;
        let mut sets: Vec<ParamSet> = Vec::new();
        let mut found = false;
        for sample in history {
            let Some(k) = full.iter().position(|n| *n == sample.name) else {
                continue;
            };
            found = true;
            let time = sample.time_us as f64 * 1e-6;
            let value = sample.value;
            if let Some(prev) = cur[k]
                && prev != value
            {
                let push = match last_set_end {
                    None => true,
                    Some(last) => time - last > 1.0,
                };
                if push {
                    last_set_end = Some(time);
                    sets.push(ParamSet {
                        start_s: start_time,
                        end_s: Some(time),
                        values: cur.clone(),
                    });
                    start_time = time;
                } else {
                    cur[k] = Some(value);
                    start_time = time;
                }
            }
            cur[k] = Some(value);
        }
        if found {
            sets.push(ParamSet {
                start_s: start_time,
                end_s: None,
                values: cur,
            });
            let names = PARAM_KEYS
                .iter()
                .zip(full)
                .map(|((short, _), full)| (short.to_string(), full))
                .collect();
            return Some((sets, names));
        }
    }
    None
}

fn split_into_batches(times: &[f64], sets: &[ParamSet]) -> Vec<Batch> {
    let mut ret: Vec<Batch> = Vec::new();
    let n = times.len();
    if n == 0 || sets.is_empty() {
        return ret;
    }
    let mut param_set = 0usize;
    let mut set_start = sets[0].start_s;
    let mut set_end = sets[0].end_s.unwrap_or(f64::INFINITY);
    let mut batch_start = 0usize;
    let mut count = 0usize;
    for j in 1..n {
        if times[j] < set_start {
            continue;
        }
        count += 1;
        let past_set_end = times[j] > set_end;
        let gap = (times[j] - times[j - 1]) * count as f64 > (times[j] - times[batch_start]) * 5.0;
        if gap || j == n - 1 || past_set_end {
            if count >= MIN_BATCH_SAMPLES {
                let dt = times[j - 1] - times[batch_start];
                if dt > 0.0 {
                    let sample_rate = (j - 1 - batch_start) as f64 / dt;
                    ret.push(Batch {
                        param_set,
                        sample_rate,
                        start: batch_start,
                        end: j,
                    });
                }
            }
            if past_set_end {
                param_set += 1;
                if param_set >= sets.len() {
                    break;
                }
                set_start = sets[param_set].start_s;
                set_end = sets[param_set].end_s.unwrap_or(f64::INFINITY);
            }
            batch_start = j;
            count = 0;
        }
    }
    ret
}

/// 平均采样率（run_batch_fft 口径）：只统计长度 ≥ window_size 的批次，按批次等权平均。
fn average_sample_rate(batches: &[Batch], window_size: usize) -> Option<f64> {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for b in batches {
        if b.end - b.start >= window_size && b.sample_rate.is_finite() && b.sample_rate > 0.0 {
            sum += b.sample_rate;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(sum / count as f64)
    }
}

// ---------------------------------------------------------------------------
// 阶跃响应
// ---------------------------------------------------------------------------

/// 25 Hz 高斯累积正则项的倒数（WebTools `redraw_step` 的 `sn`）；逐行对齐上游，包括
/// 平均采样率 ≤50 Hz 时 `findIndex` 返回 -1 导致 sn 退化为 1e8 的 quirk。
fn step_regularization(window_size: usize, bins: &[f64]) -> Vec<f64> {
    let real_len = window_size / 2 + 1;
    let cut = bins.iter().position(|&x| x > CUTOFF_HZ);
    let len_lpf: i64 = match cut {
        Some(idx) => idx as i64 * 2 - 2,
        None => -4,
    };
    let mut sn: Vec<f64> = vec![1.0; real_len];
    if len_lpf > 0 {
        let len_lpf = len_lpf as usize;
        let radius = (len_lpf as f64 * 0.5).ceil();
        let sigma = len_lpf as f64 / 6.0;
        if sn.len() < len_lpf {
            sn.resize(len_lpf, 1.0);
        }
        let mut last = 0.0f64;
        for (j, slot) in sn.iter_mut().enumerate().take(len_lpf) {
            let d = j as f64 - radius;
            last += (-0.5 / (sigma * sigma) * d * d).exp();
            *slot = last;
        }
        for v in sn.iter_mut().take(len_lpf) {
            *v /= last;
        }
    }
    // 逐字对齐 JS：JS 的 sn 数组在 len_lpf > real_len 时被写长到 len_lpf，然后
    // sn = [...sn, ...sn.slice(1, real_len-1).reverse()]；array_add(Pxx, sn) 只取前
    // window_size 项。因此高半谱不是对称反射，而是延长的累积高斯（对 >50 Hz 采样率的
    // 长窗（如 4096）这点会让阶跃幅度差 2 倍）。这里完全复刻该取值顺序。
    let base: Vec<f64> = sn;
    let reflected: Vec<f64> = base[1..real_len - 1].iter().rev().copied().collect();
    let mut full: Vec<f64> = base;
    full.extend(reflected);
    full.truncate(window_size);
    for v in &mut full {
        *v = 1.0 / ((1.0 - *v + 1e-9) * 10.0);
    }
    full
}

#[derive(Debug, Clone)]
struct StepStats {
    final_value: f64,
    unreliable: bool,
    rise_time: Option<f64>,
    peak: Option<f64>,
    peak_time: Option<f64>,
    overshoot_pct: Option<f64>,
    settling_time: Option<f64>,
    settled: bool,
}

/// 逐行对齐 WebTools `get_step_stats`（0–0.4 s 窗、终值 0.2–0.4 s、[0.5,1.5] 合理性、
/// 末段 0.05 s 仍上升判据、5% 带）。
fn step_stats(time: &[f64], response: &[f64]) -> Option<StepStats> {
    let end_index = time.iter().position(|&t| t > STEP_END_TIME)?;
    let len = end_index;
    let final_start = time.iter().position(|&t| t >= STEP_FINAL_START)?;
    if len < 20 || final_start >= len.saturating_sub(1) {
        return None;
    }
    let final_value: f64 =
        response[final_start..len].iter().sum::<f64>() / (len - final_start) as f64;
    if !(STEP_FINAL_MIN..=STEP_FINAL_MAX).contains(&final_value) {
        return Some(StepStats {
            final_value,
            unreliable: true,
            rise_time: None,
            peak: None,
            peak_time: None,
            overshoot_pct: None,
            settling_time: None,
            settled: false,
        });
    }
    let i10 = response.iter().position(|&y| y >= 0.1 * final_value);
    let i90 = response.iter().position(|&y| y >= 0.9 * final_value);
    let rise_time = match (i10, i90) {
        (Some(a), Some(b)) if b < len => Some(time[b] - time[a]),
        _ => None,
    };
    let mut peak_index = 0usize;
    for i in 1..len {
        if response[i] > response[peak_index] {
            peak_index = i;
        }
    }
    let peak = response[peak_index];
    let rising_start = time
        .iter()
        .position(|&t| t >= time[len - 1] - STEP_RISING_TIME)
        .unwrap_or(0);
    let rising = peak_index >= rising_start
        && response[len - 1] > response[rising_start]
        && (peak - response[len - 1]) <= STEP_SETTLE_BAND * final_value;
    let overshoot_pct = if rising {
        0.0
    } else {
        ((peak - final_value) / final_value).max(0.0) * 100.0
    };
    let mut settling_index = 0usize;
    for i in (0..len).rev() {
        if (response[i] - final_value).abs() > STEP_SETTLE_BAND * final_value {
            settling_index = i + 1;
            break;
        }
    }
    let settling_time = if settling_index < len {
        Some(time[settling_index])
    } else {
        None
    };
    Some(StepStats {
        final_value,
        unreliable: false,
        rise_time,
        peak: Some(peak),
        peak_time: Some(time[peak_index]),
        overshoot_pct: Some(overshoot_pct),
        settling_time,
        settled: settling_time.is_some(),
    })
}

fn step_stats_json(s: &StepStats) -> Value {
    json!({
        "final": finite_json(s.final_value),
        "unreliable": s.unreliable,
        "rise_time_s": opt_json(s.rise_time),
        "peak": opt_json(s.peak),
        "peak_time_s": opt_json(s.peak_time),
        "overshoot_pct": opt_json(s.overshoot_pct),
        "settling_time_s": opt_json(s.settling_time),
        "settled": s.settled,
    })
}

// ---------------------------------------------------------------------------
// 数据读取
// ---------------------------------------------------------------------------

struct RawAxis {
    def: &'static AxisDef,
    times: Vec<f64>,
    target: Vec<f64>,
    response: Vec<f64>,
    output: Option<Vec<f64>>,
    error: Vec<f64>,
    terms: Vec<(&'static str, Vec<f64>)>,
    param_sets: Vec<ParamSet>,
    param_names: Vec<(String, String)>,
    param_prefix: &'static str,
}

fn times_of(log: &logparse::LogFile, msg: &str) -> Result<Vec<f64>, ToolError> {
    let mut s = log.series(msg, "TimeUS");
    if s.is_empty() {
        s = log.series(msg, "TimeMS");
        if !s.is_empty() {
            for x in &mut s {
                x.1 *= 1000.0;
            }
        }
    }
    if s.is_empty() {
        return Err(bad(i18n::tr!(
            "be.lt_review.pid_review.err_missing_time_field",
            "msg" => msg
        )));
    }
    Ok(s.into_iter().map(|(_, v)| v * 1e-6).collect())
}

fn field_of(log: &logparse::LogFile, msg: &str, field: &str) -> Option<Vec<f64>> {
    let s = log.series(msg, field);
    if s.is_empty() {
        None
    } else {
        Some(s.into_iter().map(|(_, v)| v).collect())
    }
}

fn check_len(msg: &str, field: &str, want: usize, got: usize) -> Result<(), ToolError> {
    if want != got {
        return Err(internal(i18n::tr!(
            "be.lt_review.pid_review.err_field_len_mismatch",
            "msg" => msg,
            "field" => field,
            "got" => got,
            "want" => want
        )));
    }
    Ok(())
}

fn read_axis(log: &logparse::LogFile, def: &'static AxisDef) -> Result<RawAxis, ToolError> {
    let msg = def.msg;
    let times = times_of(log, msg)?;
    let n = times.len();
    let target;
    let response;
    let mut output: Option<Vec<f64>> = None;
    let error: Vec<f64>;
    let mut terms: Vec<(&'static str, Vec<f64>)> = Vec::new();
    if def.source == "rate" {
        let axis = def
            .rate_axis
            .ok_or_else(|| internal(i18n::tr!("be.lt_review.pid_review.err_rate_axis_missing")))?;
        let tar_field = format!("{axis}Des");
        let act_field = axis.to_string();
        let out_field = format!("{axis}Out");
        let t = field_of(log, msg, &tar_field).ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_review.pid_review.err_missing_rate_target",
                "msg" => msg,
                "field" => tar_field
            ))
        })?;
        check_len(msg, &tar_field, n, t.len())?;
        let r = field_of(log, msg, &act_field).ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_review.pid_review.err_missing_field",
                "msg" => msg,
                "field" => act_field
            ))
        })?;
        check_len(msg, &act_field, n, r.len())?;
        target = t;
        response = r;
        if let Some(o) = field_of(log, msg, &out_field) {
            check_len(msg, &out_field, n, o.len())?;
            output = Some(o);
        }
        error = target
            .iter()
            .zip(response.iter())
            .map(|(a, b)| a - b)
            .collect();
    } else {
        let t_raw = field_of(log, msg, "Tar").ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_review.pid_review.err_missing_field",
                "msg" => msg,
                "field" => "Tar"
            ))
        })?;
        check_len(msg, "Tar", n, t_raw.len())?;
        let a_raw = field_of(log, msg, "Act").ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_review.pid_review.err_missing_field",
                "msg" => msg,
                "field" => "Act"
            ))
        })?;
        check_len(msg, "Act", n, a_raw.len())?;
        let s = def.unit_scale;
        target = t_raw.into_iter().map(|v| v * s).collect();
        response = a_raw.into_iter().map(|v| v * s).collect();
        let err_raw = field_of(log, msg, "Err");
        if let Some(e) = &err_raw {
            check_len(msg, "Err", n, e.len())?;
        }
        for key in ["P", "I", "D", "FF", "DFF"] {
            if let Some(v) = field_of(log, msg, key) {
                check_len(msg, key, n, v.len())?;
                terms.push((key, v));
            }
        }
        if terms.is_empty() {
            return Err(bad(i18n::tr!(
                "be.lt_review.pid_review.err_missing_pid_terms",
                "msg" => msg
            )));
        }
        let mut sum = vec![0.0f64; n];
        for (_, v) in &terms {
            for (acc, x) in sum.iter_mut().zip(v.iter()) {
                *acc += x;
            }
        }
        output = Some(sum);
        error = match err_raw {
            Some(e) => e.into_iter().map(|v| v * s).collect(),
            None => target
                .iter()
                .zip(response.iter())
                .map(|(a, b)| a - b)
                .collect(),
        };
    }
    let (param_sets, param_names) =
        build_param_sets(&log.param_history, def.prefixes).ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_review.pid_review.err_no_pid_params",
                "prefixes" => def.prefixes.join("/")
            ))
        })?;
    let mut param_prefix: &'static str = def.prefixes[0];
    for p in def.prefixes {
        if log.params.iter().any(|(nm, _)| nm.starts_with(p)) {
            param_prefix = p;
            break;
        }
    }
    Ok(RawAxis {
        def,
        times,
        target,
        response,
        output,
        error,
        terms,
        param_sets,
        param_names,
        param_prefix,
    })
}

fn channel_values<'a>(raw: &'a RawAxis, key: &str) -> Option<&'a [f64]> {
    match key {
        "Tar" => Some(&raw.target),
        "Act" => Some(&raw.response),
        "Out" => raw.output.as_deref(),
        "Err" => Some(&raw.error),
        "P" | "I" | "D" | "FF" | "DFF" => raw
            .terms
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_slice()),
        _ => None,
    }
}

fn channel_name(key: &str) -> &'static str {
    match key {
        "Tar" => "target",
        "Act" => "response",
        "Out" => "output",
        "Err" => "error",
        "P" => "p",
        "I" => "i",
        "D" => "d",
        "FF" => "ff",
        "DFF" => "dff",
        _ => "unknown",
    }
}

// ---------------------------------------------------------------------------
// 分析主体
// ---------------------------------------------------------------------------

/// time_domain 返回：(时域 Value, 各 Test 统计, 时间窗内样本数, 通道名列表)。
type TimeDomainOut = (
    Value,
    Vec<Option<Map<String, Value>>>,
    usize,
    Vec<&'static str>,
);

struct Analysis<'a> {
    raw: &'a RawAxis,
    batches: &'a [Batch],
    window: usize,
    avg_rate: Option<f64>,
    start: f64,
    end: f64,
}

struct StepTestOut {
    segment: usize,
    estimate_count: usize,
    stats: Option<StepStats>,
    full_time: Vec<f64>,
    full_response: Vec<f64>,
}

struct FrequencyOut {
    value: Value,
    warnings: Vec<String>,
}

/// 一组 (re, im) 频点；Spectra 为一个 Test 的全部窗口单边谱。
type Spectra = Vec<Vec<(f64, f64)>>;
/// spectra_for 返回：(窗口中心时间, 各窗口单边谱, 各窗口窗内最大绝对值)。
type SpectraBundle = (Vec<f64>, Spectra, Vec<f64>);

impl<'a> Analysis<'a> {
    fn bins(&self, avg_rate: f64) -> Vec<f64> {
        let rl = self.window / 2 + 1;
        (0..rl)
            .map(|j| j as f64 * avg_rate / self.window as f64)
            .collect()
    }

    fn frequency(&self, ctl: &mut Ctl<'_>) -> Result<FrequencyOut, ToolError> {
        let n = self.window;
        let real_len = n / 2 + 1;
        let win = hanning(n);
        let (wc_lin, wc_energy) = window_corrections(&win);
        let Some(avg_rate) = self.avg_rate else {
            return Ok(FrequencyOut {
                value: json!({
                    "available": false,
                    "reason": i18n::tr!(
                        "be.lt_review.pid_review.reason_no_contiguous_batches_fft"
                    ),
                    "fft_window": n,
                    "average_sample_rate_hz": null,
                    "frequency_resolution_hz": null,
                    "window_correction": {"linear": wc_lin, "energy": wc_energy},
                    "freq_hz": [],
                    "downsampled": false,
                    "bins_total": real_len,
                    "segments": [],
                }),
                warnings: vec![],
            });
        };
        let sample_time = 1.0 / avg_rate;
        let spacing = n / 2;
        let bins = self.bins(avg_rate);
        let resolution = avg_rate / n as f64;
        let wc_psd = wc_energy * wc_energy * 0.5 / resolution;
        let idx = downsample_indices(real_len, MAX_POINTS);
        let freq_hz: Vec<f64> = idx.iter().map(|&b| bins[b]).collect();

        let mut key_specs: Vec<&'static str> = vec!["Tar", "Act"];
        if self.raw.def.source == "pid" {
            key_specs.push("Err");
            for (k, _) in &self.raw.terms {
                key_specs.push(k);
            }
        }
        if self.raw.output.is_some() {
            key_specs.push("Out");
        }
        let mut seen: Vec<&'static str> = Vec::new();
        key_specs.retain(|k| {
            if seen.contains(k) {
                false
            } else {
                seen.push(k);
                true
            }
        });

        let mut segments: Vec<Value> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        for s in 0..self.raw.param_sets.len() {
            let set_batches: Vec<&Batch> = self
                .batches
                .iter()
                .filter(|b| b.param_set == s && b.end - b.start >= n)
                .collect();
            if set_batches.is_empty() {
                continue;
            }
            let (wtimes, tar_specs, _tar_max) = self.spectra_for(
                &set_batches,
                &self.raw.target,
                &win,
                spacing,
                sample_time,
                true,
            );
            let Some(range) = window_range(&wtimes, self.start, self.end) else {
                continue;
            };
            let (lo, hi) = (range.start, range.end);
            let count = hi - lo;
            let mut keys = Map::new();
            let act_specs = self
                .spectra_for(
                    &set_batches,
                    &self.raw.response,
                    &win,
                    spacing,
                    sample_time,
                    false,
                )
                .1;
            for key in &key_specs {
                ctl.checkpoint()?;
                let specs: Spectra = match *key {
                    "Tar" => tar_specs.clone(),
                    "Act" => act_specs.clone(),
                    other => match channel_values(self.raw, other) {
                        Some(vals) => {
                            self.spectra_for(&set_batches, vals, &win, spacing, sample_time, false)
                                .1
                        }
                        None => continue,
                    },
                };
                let mut amp_db: Vec<Value> = Vec::with_capacity(idx.len());
                let mut amp_lin: Vec<Value> = Vec::with_capacity(idx.len());
                let mut psd_db: Vec<Value> = Vec::with_capacity(idx.len());
                for &b in &idx {
                    let mut sa = 0.0f64;
                    let mut sp = 0.0f64;
                    for spec in specs.iter().take(hi).skip(lo) {
                        let (re, im) = spec[b];
                        let a = (re * re + im * im).sqrt();
                        sa += a;
                        sp += a * a;
                    }
                    let amp = sa / count as f64 * wc_lin;
                    let pw = sp / count as f64 * wc_psd;
                    amp_db.push(if amp > 0.0 && amp.is_finite() {
                        finite_json(20.0 * amp.log10())
                    } else {
                        Value::Null
                    });
                    amp_lin.push(if amp.is_finite() {
                        finite_json(amp)
                    } else {
                        Value::Null
                    });
                    psd_db.push(if pw > 0.0 && pw.is_finite() {
                        finite_json(10.0 * pw.log10())
                    } else {
                        Value::Null
                    });
                }
                keys.insert(
                    channel_name(key).to_string(),
                    json!({"amplitude_db": amp_db, "amplitude": amp_lin, "psd_db": psd_db}),
                );
            }
            let transfer = transfer_h1(&tar_specs, &act_specs, lo..hi, &idx);
            segments.push(json!({
                "segment": s,
                "window_count": count,
                "window_start_s": wtimes[lo],
                "window_end_s": wtimes[hi - 1],
                "keys": keys,
                "transfer": transfer,
            }));
        }
        let available = !segments.is_empty();
        if !available {
            warnings.push(i18n::tr!(
                "be.lt_review.pid_review.warn_no_fft_windows",
                "start" => format!("{:.2}", self.start),
                "end" => format!("{:.2}", self.end),
                "rate" => format!("{:.2}", avg_rate)
            ));
        }
        Ok(FrequencyOut {
            value: json!({
                "available": available,
                "fft_window": n,
                "average_sample_rate_hz": avg_rate,
                "frequency_resolution_hz": resolution,
                "window_correction": {"linear": wc_lin, "energy": wc_energy},
                "freq_hz": freq_hz,
                "downsampled": idx.len() < real_len,
                "bins_total": real_len,
                "segments": segments,
            }),
            warnings,
        })
    }

    /// 对给定批次集合计算某序列的全部窗口单边谱与窗口中心时间。
    fn spectra_for(
        &self,
        set_batches: &[&Batch],
        values: &[f64],
        win: &[f64],
        spacing: usize,
        sample_time: f64,
        with_max: bool,
    ) -> SpectraBundle {
        let n = win.len();
        let mut wtimes: Vec<f64> = Vec::new();
        let mut specs: Spectra = Vec::new();
        let mut maxes: Vec<f64> = Vec::new();
        for b in set_batches {
            let len = b.end - b.start;
            if len < n {
                continue;
            }
            let num_windows = (len - n) / spacing + 1;
            for w in 0..num_windows {
                let start = b.start + w * spacing;
                let (re, im, tmax) = windowed_rfft(values, start, win);
                let center = (w * spacing) as f64 + n as f64 * 0.5;
                wtimes.push(center * sample_time + self.raw.times[b.start]);
                let pairs: Vec<(f64, f64)> = re.into_iter().zip(im).collect();
                specs.push(pairs);
                if with_max {
                    maxes.push(tmax);
                }
            }
        }
        (wtimes, specs, maxes)
    }

    fn step(&self, ctl: &mut Ctl<'_>) -> Result<(Value, Vec<String>), ToolError> {
        let n = self.window;
        let mut warnings: Vec<String> = Vec::new();
        let Some(avg_rate) = self.avg_rate else {
            return Ok((
                json!({
                    "available": false,
                    "reason": i18n::tr!(
                        "be.lt_review.pid_review.reason_no_contiguous_batches_step"
                    ),
                    "window_size": n,
                    "sample_rate_hz": null,
                    "min_target": STEP_MIN_TARGET,
                    "time_s": [],
                    "response": [],
                    "stats": null,
                    "tests": [],
                }),
                warnings,
            ));
        };
        let sample_time = 1.0 / avg_rate;
        let step_end_index = ((0.5 / sample_time).ceil() as usize).min(n);
        let time: Vec<f64> = (0..step_end_index)
            .map(|j| j as f64 * sample_time)
            .collect();
        let bins = self.bins(avg_rate);
        let sn = step_regularization(n, &bins);
        let win = hanning(n);
        let spacing = ((n as f64) / 16.0).round().max(1.0) as usize;
        if avg_rate <= 50.0 {
            warnings.push(i18n::tr!(
                "be.lt_review.pid_review.warn_low_sample_rate_step",
                "rate" => format!("{avg_rate:.2}")
            ));
        }
        let mut tests: Vec<StepTestOut> = Vec::new();
        let mut have_steps = false;
        for s in 0..self.raw.param_sets.len() {
            ctl.checkpoint()?;
            ctl.report(
                &i18n::tr!("be.lt_review.stage.estimate_step_response"),
                80.0 + 15.0 * s as f32 / self.raw.param_sets.len().max(1) as f32,
            );
            let mut mean = vec![0.0f64; step_end_index];
            let mut mean_count = 0usize;
            for b in self
                .batches
                .iter()
                .filter(|b| b.param_set == s && b.end - b.start >= n)
            {
                let set_batches = [b];
                let (wtimes, tar_specs, tar_max) = self.spectra_for(
                    &set_batches,
                    &self.raw.target,
                    &win,
                    spacing,
                    sample_time,
                    true,
                );
                let act_specs = self
                    .spectra_for(
                        &set_batches,
                        &self.raw.response,
                        &win,
                        spacing,
                        sample_time,
                        false,
                    )
                    .1;
                let Some(range) = window_range(&wtimes, self.start, self.end) else {
                    continue;
                };
                for k in range {
                    ctl.checkpoint()?;
                    if tar_max[k] < STEP_MIN_TARGET {
                        continue;
                    }
                    let tar_re: Vec<f64> = tar_specs[k].iter().map(|p| p.0).collect();
                    let tar_im: Vec<f64> = tar_specs[k].iter().map(|p| p.1).collect();
                    let act_re: Vec<f64> = act_specs[k].iter().map(|p| p.0).collect();
                    let act_im: Vec<f64> = act_specs[k].iter().map(|p| p.1).collect();
                    let (xr, xi) = to_double_sided(&tar_re, &tar_im);
                    let (yr, yi) = to_double_sided(&act_re, &act_im);
                    let mut hre = vec![0.0f64; n];
                    let mut him = vec![0.0f64; n];
                    for f in 0..n {
                        let xr_f = xr[f];
                        let xi_f = xi[f];
                        let yr_f = yr[f];
                        let yi_f = yi[f];
                        let pyx_re = yr_f * xr_f + yi_f * xi_f;
                        let pyx_im = yi_f * xr_f - yr_f * xi_f;
                        let pxx = xr_f * xr_f + xi_f * xi_f + sn[f];
                        let denom = pxx * pxx;
                        if denom > 0.0 {
                            hre[f] = (pyx_re * pxx) / denom;
                            him[f] = (pyx_im * pxx) / denom;
                        }
                    }
                    fft_in_place(&mut hre, &mut him, true);
                    let mut acc = hre[0];
                    mean[0] += acc;
                    for l in 1..step_end_index {
                        acc += hre[l];
                        mean[l] += acc;
                    }
                    mean_count += 1;
                }
            }
            if mean_count > 0 {
                have_steps = true;
                let mean: Vec<f64> = mean.iter().map(|v| v / mean_count as f64).collect();
                let stats = step_stats(&time, &mean);
                tests.push(StepTestOut {
                    segment: s,
                    estimate_count: mean_count,
                    stats,
                    full_time: time.clone(),
                    full_response: mean,
                });
            } else {
                tests.push(StepTestOut {
                    segment: s,
                    estimate_count: 0,
                    stats: None,
                    full_time: Vec::new(),
                    full_response: Vec::new(),
                });
            }
        }
        for t in &tests {
            if t.estimate_count == 0 {
                warnings.push(i18n::tr!(
                    "be.lt_review.pid_review.warn_test_no_step",
                    "index" => t.segment + 1
                ));
            } else if let Some(st) = &t.stats {
                if st.unreliable {
                    warnings.push(i18n::tr!(
                        "be.lt_review.pid_review.warn_test_unreliable",
                        "index" => t.segment + 1,
                        "final_value" => format!("{:.4}", st.final_value),
                        "min" => STEP_FINAL_MIN,
                        "max" => STEP_FINAL_MAX
                    ));
                }
            } else {
                warnings.push(i18n::tr!(
                    "be.lt_review.pid_review.warn_test_insufficient_samples",
                    "index" => t.segment + 1,
                    "windows" => t.estimate_count,
                    "rate" => format!("{:.2}", avg_rate)
                ));
            }
        }
        let primary = tests.iter().find(|t| t.estimate_count > 0);
        let primary_stats = tests.iter().find_map(|t| t.stats.as_ref());
        let ds_step = downsample_indices(step_end_index, MAX_POINTS);
        let (primary_time, primary_resp): (Vec<Value>, Vec<Value>) = match primary {
            Some(t) => (
                ds_step
                    .iter()
                    .map(|&i| finite_json(t.full_time[i]))
                    .collect(),
                ds_step
                    .iter()
                    .map(|&i| finite_json(t.full_response[i]))
                    .collect(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let tests_json: Vec<Value> = tests
            .iter()
            .map(|t| {
                let (ts, rs): (Vec<Value>, Vec<Value>) = if t.estimate_count > 0 {
                    (
                        ds_step
                            .iter()
                            .map(|&i| finite_json(t.full_time[i]))
                            .collect(),
                        ds_step
                            .iter()
                            .map(|&i| finite_json(t.full_response[i]))
                            .collect(),
                    )
                } else {
                    (Vec::new(), Vec::new())
                };
                json!({
                    "segment": t.segment,
                    "estimate_count": t.estimate_count,
                    "time_s": ts,
                    "response": rs,
                    "stats": t.stats.as_ref().map(step_stats_json),
                    "unreliable": t.stats.as_ref().map(|s| s.unreliable).unwrap_or(false),
                })
            })
            .collect();
        let value = json!({
            "available": have_steps,
            "window_size": n,
            "sample_rate_hz": avg_rate,
            "min_target": STEP_MIN_TARGET,
            "time_s": primary_time,
            "response": primary_resp,
            "stats": primary_stats.map(step_stats_json),
            "tests": tests_json,
        });
        Ok((value, warnings))
    }

    /// 时域：按批次收集时间窗内样本，输出抽稀曲线、整体统计与各 Test 统计。
    fn time_domain(&self) -> TimeDomainOut {
        let mut channel_keys: Vec<(&'static str, Vec<f64>)> = vec![
            ("target", self.raw.target.clone()),
            ("response", self.raw.response.clone()),
        ];
        if let Some(o) = &self.raw.output {
            channel_keys.push(("output", o.clone()));
        }
        channel_keys.push(("error", self.raw.error.clone()));
        for (k, v) in &self.raw.terms {
            channel_keys.push((channel_name(k), v.clone()));
        }
        let mut time_all: Vec<f64> = Vec::new();
        let mut seg_all: Vec<usize> = Vec::new();
        let mut vals: Vec<Vec<f64>> = vec![Vec::new(); channel_keys.len()];
        let mut seg_vals: Vec<Vec<Vec<f64>>> =
            vec![vec![Vec::new(); channel_keys.len()]; self.raw.param_sets.len()];
        let mut seg_time: Vec<Vec<f64>> = vec![Vec::new(); self.raw.param_sets.len()];
        for b in self.batches {
            for i in b.start..b.end {
                let t = self.raw.times[i];
                if t < self.start || t > self.end {
                    continue;
                }
                time_all.push(t);
                seg_all.push(b.param_set);
                if let Some(sv) = seg_vals.get_mut(b.param_set) {
                    seg_time[b.param_set].push(t);
                    for (c, (_, src)) in channel_keys.iter().enumerate() {
                        sv[c].push(src[i]);
                    }
                }
                for (c, (_, src)) in channel_keys.iter().enumerate() {
                    vals[c].push(src[i]);
                }
            }
        }
        let total = time_all.len();
        let idx = downsample_indices(total, MAX_POINTS);
        let mut series = Map::new();
        series.insert(
            "time_s".into(),
            Value::Array(idx.iter().map(|&i| finite_json(time_all[i])).collect()),
        );
        for (c, (name, _)) in channel_keys.iter().enumerate() {
            series.insert(
                (*name).to_string(),
                Value::Array(idx.iter().map(|&i| finite_json(vals[c][i])).collect()),
            );
        }
        let mut overall = Map::new();
        for (c, (name, _)) in channel_keys.iter().enumerate() {
            overall.insert((*name).to_string(), basic_stats(&vals[c]));
        }
        let ti = channel_keys.iter().position(|(n, _)| *n == "target");
        let ri = channel_keys.iter().position(|(n, _)| *n == "response");
        if let (Some(ti), Some(ri)) = (ti, ri) {
            for (k, v) in pair_stats(&vals[ti], &vals[ri]) {
                overall.insert(k, v);
            }
        }
        let mut segment_stats: Vec<Option<Map<String, Value>>> = Vec::new();
        for s in 0..self.raw.param_sets.len() {
            if seg_time[s].is_empty() {
                segment_stats.push(None);
                continue;
            }
            let mut m = Map::new();
            for (c, (name, _)) in channel_keys.iter().enumerate() {
                m.insert((*name).to_string(), basic_stats(&seg_vals[s][c]));
            }
            if let (Some(ti), Some(ri)) = (ti, ri) {
                for (k, v) in pair_stats(&seg_vals[s][ti], &seg_vals[s][ri]) {
                    m.insert(k, v);
                }
            }
            segment_stats.push(Some(m));
        }
        let channels: Vec<&'static str> = channel_keys.iter().map(|(n, _)| *n).collect();
        let value = json!({
            "units": self.raw.def.units,
            "sample_count": total,
            "downsampled": idx.len() < total,
            "series": Value::Object(series),
            "segment_index": Value::Array(idx.iter().map(|&i| json!(seg_all[i])).collect()),
            "stats": Value::Object(overall),
        });
        (value, segment_stats, total, channels)
    }
}

/// H1 频响（RGCS 扩展）：H = Σ(Y·conj(X)) / Σ|X|²，逐频点累加所选窗口；返回抽稀后的
/// magnitude / magnitude_db / phase_deg / coherence（非有限或零功率为 null）。
fn transfer_h1(
    tar_specs: &[Vec<(f64, f64)>],
    act_specs: &[Vec<(f64, f64)>],
    range: Range<usize>,
    idx: &[usize],
) -> Value {
    let (lo, hi) = (range.start, range.end);
    let mut mag = Vec::with_capacity(idx.len());
    let mut mag_db = Vec::with_capacity(idx.len());
    let mut phase = Vec::with_capacity(idx.len());
    let mut coh = Vec::with_capacity(idx.len());
    for &b in idx {
        let mut sxx = 0.0f64;
        let mut syy = 0.0f64;
        let mut sxy_re = 0.0f64;
        let mut sxy_im = 0.0f64;
        for k in lo..hi {
            let (xr, xi) = tar_specs[k][b];
            let (yr, yi) = act_specs[k][b];
            sxx += xr * xr + xi * xi;
            syy += yr * yr + yi * yi;
            sxy_re += yr * xr + yi * xi;
            sxy_im += yi * xr - yr * xi;
        }
        if sxx > 0.0 && sxx.is_finite() {
            let hre = sxy_re / sxx;
            let him = sxy_im / sxx;
            let m = (hre * hre + him * him).sqrt();
            mag.push(if m.is_finite() {
                finite_json(m)
            } else {
                Value::Null
            });
            mag_db.push(if m > 0.0 && m.is_finite() {
                finite_json(20.0 * m.log10())
            } else {
                Value::Null
            });
            let ph = him.atan2(hre).to_degrees();
            phase.push(if ph.is_finite() {
                finite_json(ph)
            } else {
                Value::Null
            });
            let c = if syy > 0.0 && syy.is_finite() {
                ((sxy_re * sxy_re + sxy_im * sxy_im) / (sxx * syy)).clamp(0.0, 1.0)
            } else {
                f64::NAN
            };
            coh.push(if c.is_finite() {
                finite_json(c)
            } else {
                Value::Null
            });
        } else {
            mag.push(Value::Null);
            mag_db.push(Value::Null);
            phase.push(Value::Null);
            coh.push(Value::Null);
        }
    }
    json!({"magnitude": mag, "magnitude_db": mag_db, "phase_deg": phase, "coherence": coh})
}

fn params_json(raw: &RawAxis, set: &ParamSet) -> (Value, Value) {
    let mut p = Map::new();
    for (i, (short, _)) in PARAM_KEYS.iter().enumerate() {
        let v = set.values.get(i).copied().flatten();
        p.insert(
            (*short).to_string(),
            v.map(finite_json).unwrap_or(Value::Null),
        );
    }
    let mut names = Map::new();
    for (short, full) in &raw.param_names {
        names.insert(short.clone(), json!(full));
    }
    (Value::Object(p), Value::Object(names))
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 运行 PIDReview 分析。输入为已解析的 DataFlash 日志（上层已校验 kind）与参数对象；
/// 返回 `data` JSON（schema/axes/time_window/segments/step_response/frequency/warnings）。
pub fn run(log: &logparse::LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    if !params.is_object() {
        return Err(bad(i18n::tr!("be.lt_review.err.params_must_be_object")));
    }
    let settings = parse_settings(params)?;
    ctl.report(
        &i18n::tr!("be.lt_review.pid_review.stage_detect_vehicle_axis"),
        2.0,
    );
    let vehicle = detect_vehicle(log, settings.vehicle.as_deref())?;
    let def = resolve_axis(log, vehicle, &settings)?;
    ctl.checkpoint()?;
    ctl.report(&i18n::tr!("be.lt_review.pid_review.stage_read_axis"), 8.0);
    let raw = read_axis(log, def)?;
    let n = raw.times.len();
    let axis_start = raw.times[0];
    let axis_end = raw.times[n - 1];
    let start = settings.time_start.unwrap_or_else(|| axis_start.floor());
    let end = settings.time_end.unwrap_or_else(|| axis_end.ceil());
    if end <= start {
        return Err(bad(i18n::tr!(
            "be.lt_review.pid_review.err_invalid_time_window",
            "start" => start,
            "end" => end
        )));
    }

    let mut warnings: Vec<String> = Vec::new();
    ctl.report(
        &i18n::tr!("be.lt_review.pid_review.stage_split_batches"),
        15.0,
    );
    let batches = split_into_batches(&raw.times, &raw.param_sets);
    if raw.output.is_none() {
        warnings.push(i18n::tr!(
            "be.lt_review.pid_review.warn_missing_out_field",
            "msg" => def.msg
        ));
    }
    let avg_rate = average_sample_rate(&batches, settings.fft_window);
    let analysis = Analysis {
        raw: &raw,
        batches: &batches,
        window: settings.fft_window,
        avg_rate,
        start,
        end,
    };

    ctl.report(
        &i18n::tr!("be.lt_review.pid_review.stage_compute_spectrum"),
        25.0,
    );
    let freq_out = analysis.frequency(ctl)?;
    warnings.extend(freq_out.warnings);
    if avg_rate.is_none() {
        warnings.push(i18n::tr!(
            "be.lt_review.pid_review.warn_no_batches",
            "window" => settings.fft_window,
            "batches" => batches.len()
        ));
    }

    ctl.checkpoint()?;
    let (step_value, step_warnings) = if settings.include_step {
        ctl.report(
            &i18n::tr!("be.lt_review.stage.estimate_step_response"),
            75.0,
        );
        analysis.step(ctl)?
    } else {
        (
            json!({
                "available": false,
                "reason": i18n::tr!(
                    "be.lt_review.pid_review.reason_step_skipped"
                ),
                "window_size": settings.fft_window,
                "sample_rate_hz": avg_rate,
                "min_target": STEP_MIN_TARGET,
                "time_s": [],
                "response": [],
                "stats": null,
                "tests": [],
            }),
            vec![],
        )
    };
    warnings.extend(step_warnings);

    ctl.report(
        &i18n::tr!("be.lt_review.pid_review.stage_time_domain_stats"),
        93.0,
    );
    let (time_domain, seg_stats, filtered_count, channels) = analysis.time_domain();
    if filtered_count == 0 {
        warnings.push(i18n::tr!(
            "be.lt_review.pid_review.warn_no_time_domain_samples",
            "start" => format!("{start:.2}"),
            "end" => format!("{end:.2}"),
            "range_start" => format!("{axis_start:.2}"),
            "range_end" => format!("{axis_end:.2}")
        ));
    }
    let mut segments: Vec<Value> = Vec::new();
    for (s, set) in raw.param_sets.iter().enumerate() {
        let (p, names) = params_json(&raw, set);
        let eff_end = match set.end_s {
            Some(e) => e,
            None => raw
                .param_sets
                .get(s + 1)
                .map(|nx| nx.start_s)
                .unwrap_or(axis_end),
        };
        let bs: Vec<Value> = batches
            .iter()
            .filter(|b| b.param_set == s)
            .map(|b| {
                json!({
                    "start_s": raw.times[b.start],
                    "end_s": raw.times[b.end - 1],
                    "samples": b.end - b.start,
                    "sample_rate_hz": b.sample_rate,
                })
            })
            .collect();
        let sample_count: usize = seg_stats
            .get(s)
            .and_then(|o| o.as_ref())
            .and_then(|m| m.get("sample_count"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        segments.push(json!({
            "index": s,
            "start_s": set.start_s,
            "end_s": set.end_s.map(finite_json).unwrap_or(Value::Null),
            "effective_end_s": eff_end,
            "params": p,
            "param_names": names,
            "sample_count": sample_count,
            "batches": bs,
            "stats": seg_stats.get(s).and_then(|o| o.clone()).map(Value::Object).unwrap_or(Value::Null),
        }));
    }

    let axis_obj = json!({
        "axis": def.canonical,
        "source": def.source,
        "id": def.id,
        "message": def.msg,
        "units": def.units,
        "param_prefix": raw.param_prefix,
        "channels": channels,
        "segments": segments,
        "time_domain": time_domain,
        "frequency": freq_out.value,
        "step_response": step_value,
        "stats": time_domain.get("stats").cloned().unwrap_or(Value::Null),
    });
    let overall_stats = time_domain.get("stats").cloned().unwrap_or(Value::Null);
    let result = json!({
        "schema": 1,
        "kind": "pid_review",
        "vehicle": vehicle.as_str(),
        "axis": def.canonical,
        "source": def.source,
        "id": def.id,
        "message": def.msg,
        "units": def.units,
        "param_prefix": raw.param_prefix,
        "selected_axis": def.id,
        "channels": channels,
        "time_window": {
            "start_s": start,
            "end_s": end,
            "fft_window": settings.fft_window,
            "sample_count": filtered_count,
            "downsampled": time_domain.get("downsampled").and_then(|v| v.as_bool()).unwrap_or(false),
        },
        "time_domain": time_domain,
        "segments": axis_obj.get("segments").cloned().unwrap_or(Value::Array(vec![])),
        "frequency": freq_out.value,
        "step_response": step_value,
        "stats": overall_stats,
        "axes": [axis_obj],
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_review.stage.done"), 100.0);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn noop_ctl() -> (AtomicBool, impl FnMut(&str, f32)) {
        (AtomicBool::new(false), |_: &str, _: f32| {})
    }

    #[test]
    fn fft_matches_naive_dft() {
        let n = 64usize;
        let mut re: Vec<f64> = (0..n).map(|i| ((i * 7 % 13) as f64 - 6.0) * 0.1).collect();
        let mut im = vec![0.0; n];
        let orig = re.clone();
        fft_in_place(&mut re, &mut im, false);
        for k in 0..n {
            let mut sr = 0.0;
            let mut si = 0.0;
            for (i, &x) in orig.iter().enumerate() {
                let ang = -2.0 * PI * (k * i) as f64 / n as f64;
                sr += x * ang.cos();
                si += x * ang.sin();
            }
            assert!((re[k] - sr).abs() < 1e-9, "re[{k}] {} vs {sr}", re[k]);
            assert!((im[k] - si).abs() < 1e-9, "im[{k}] {} vs {si}", im[k]);
        }
        // 逆变换回到原信号（含 1/n）
        fft_in_place(&mut re, &mut im, true);
        for i in 0..n {
            assert!((re[i] - orig[i]).abs() < 1e-9);
            assert!(im[i].abs() < 1e-9);
        }
    }

    #[test]
    fn downsample_bounds_and_endpoints() {
        assert_eq!(downsample_indices(0, 2000), Vec::<usize>::new());
        assert_eq!(downsample_indices(10, 2000), (0..10).collect::<Vec<_>>());
        let v = downsample_indices(2049, 2000);
        assert_eq!(v.len(), 1025);
        assert_eq!(v[0], 0);
        assert_eq!(*v.last().unwrap(), 2048);
        assert!(v.windows(2).all(|w| w[1] > w[0]));
        for n in [2001usize, 3000, 5000, 19999] {
            let v = downsample_indices(n, 2000);
            assert!(v.len() <= 2000, "n={n} len={}", v.len());
            assert_eq!(v[0], 0);
            assert_eq!(*v.last().unwrap(), n - 1);
        }
    }

    #[test]
    fn step_stats_first_order() {
        // 一阶阶跃 1-exp(-t/0.05)，50 Hz 采样：上升 10-90% = ln9*tau，5% 稳态 = ln20*tau。
        let tau = 0.05f64;
        let dt = 0.02f64;
        let n = 25usize;
        let time: Vec<f64> = (0..n).map(|i| i as f64 * dt).collect();
        let resp: Vec<f64> = time.iter().map(|t| 1.0 - (-t / tau).exp()).collect();
        let st = step_stats(&time, &resp).expect("stats");
        assert!(!st.unreliable);
        assert!((st.final_value - 1.0).abs() < 0.01);
        let rise = st.rise_time.unwrap();
        assert!((rise - 9f64.ln() * tau).abs() < 0.03, "rise={rise}");
        assert!((st.overshoot_pct.unwrap()).abs() < 1e-6);
        let settle = st.settling_time.unwrap();
        assert!((settle - 20f64.ln() * tau).abs() < 0.03, "settle={settle}");
        assert!(st.settled);
    }

    #[test]
    fn step_stats_unreliable_short_and_rising() {
        let dt = 0.02f64;
        // 终值 0.1 → 不可靠
        let time: Vec<f64> = (0..25).map(|i| i as f64 * dt).collect();
        let resp: Vec<f64> = time.iter().map(|_| 0.1).collect();
        let st = step_stats(&time, &resp).expect("unreliable stats");
        assert!(st.unreliable);
        assert!(st.rise_time.is_none() && st.peak.is_none() && st.settling_time.is_none());
        // 0.4 s 内不足 20 点 → None（对应 10 Hz 日志的 0.4 s = 5 点）
        let time10: Vec<f64> = (0..6).map(|i| i as f64 * 0.1).collect();
        let resp10 = vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5];
        assert!(step_stats(&time10, &resp10).is_none());
        // 末段仍在上升且峰值就在末段 → overshoot 记 0
        let mut r2: Vec<f64> = time.iter().map(|t| (t / 0.4).min(1.0)).collect();
        r2[24] = 1.02;
        let st2 = step_stats(&time, &r2).expect("rising stats");
        assert!(!st2.unreliable);
        assert_eq!(st2.overshoot_pct, Some(0.0));
    }

    struct Synth {
        raw: RawAxis,
        batches: Vec<Batch>,
        avg_rate: Option<f64>,
    }

    /// 合成一阶被控对象：y[n] = a*y[n-1] + (1-a)*x[n]；x 为确定性伪随机 ±40 方波。
    fn synth_first_order(tau: f64, n: usize, fs: f64) -> Synth {
        let dt = 1.0 / fs;
        let times: Vec<f64> = (0..n).map(|i| i as f64 * dt).collect();
        let mut state = 12345u64;
        let mut target = Vec::with_capacity(n);
        let mut response = Vec::with_capacity(n);
        let a = (-dt / tau).exp();
        let mut y = 0.0f64;
        let mut cur = 40.0f64;
        for i in 0..n {
            if i % 20 == 0 {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                cur = if (state >> 33) & 1 == 0 { 40.0 } else { -40.0 };
            }
            let x = cur;
            y = a * y + (1.0 - a) * x;
            target.push(x);
            response.push(y);
        }
        let error: Vec<f64> = target
            .iter()
            .zip(response.iter())
            .map(|(a, b)| a - b)
            .collect();
        let sets = vec![ParamSet {
            start_s: 0.0,
            end_s: None,
            values: vec![None; PARAM_KEYS.len()],
        }];
        let batches = split_into_batches(&times, &sets);
        let avg_rate = average_sample_rate(&batches, 512);
        let raw = RawAxis {
            def: &COPTER_AXES[0],
            times,
            target,
            response,
            output: None,
            error,
            terms: vec![],
            param_sets: sets,
            param_names: vec![],
            param_prefix: "ATC_RAT_RLL_",
        };
        Synth {
            raw,
            batches,
            avg_rate,
        }
    }

    #[test]
    fn step_estimator_recovers_first_order_plant() {
        let s = synth_first_order(0.1, 4096, 100.0);
        let (cancel, mut prog) = noop_ctl();
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let analysis = Analysis {
            raw: &s.raw,
            batches: &s.batches,
            window: 512,
            avg_rate: s.avg_rate,
            start: 0.0,
            end: 100.0,
        };
        let (v, warns) = analysis.step(&mut ctl).expect("step");
        assert!(v["available"].as_bool().unwrap(), "warns={warns:?}");
        let tests = v["tests"].as_array().unwrap();
        let t0 = &tests[0];
        assert!(t0["estimate_count"].as_u64().unwrap() > 3);
        let st = &t0["stats"];
        assert!(st.is_object(), "stats missing: {st}");
        assert!(
            !st["unreliable"].as_bool().unwrap(),
            "unexpected unreliable: {st}"
        );
        let fin = st["final"].as_f64().unwrap();
        // 理论终值 0.2–0.4 s 平均：1 - tau/(0.2) * (e^-2 - e^-4) ≈ 0.9415
        let expected_final = 1.0 - 0.1f64 / 0.2 * ((-2.0f64).exp() - (-4.0f64).exp());
        // WebTools 的 25 Hz 低通正则化 + H1 逐窗比值会给阶跃带来约 8% 的低频衰减
        // （本合成对象上 0.86 vs 理论 0.94），且 0.4 s 内仍略上升 → settling 为 null。
        assert!(
            (fin - expected_final).abs() < 0.12,
            "final={fin} expected≈{expected_final}"
        );
        let rise = st["rise_time_s"].as_f64().unwrap();
        assert!((rise - 9f64.ln() * 0.1).abs() < 0.08, "rise={rise}");
        assert!(
            st["overshoot_pct"].as_f64().unwrap() < 15.0,
            "overshoot={}",
            st["overshoot_pct"]
        );
        if let Some(settle) = st["settling_time_s"].as_f64() {
            assert!(settle >= 0.25, "settle={settle}");
        }
        // 曲线单调上升（一阶对象）
        let resp = t0["response"].as_array().unwrap();
        let last = resp.last().unwrap().as_f64().unwrap();
        assert!(last > 0.75 && last <= 1.0, "last={last}");
    }

    #[test]
    fn transfer_h1_matches_first_order_magnitude() {
        let s = synth_first_order(0.1, 4096, 100.0);
        let (cancel, mut prog) = noop_ctl();
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let analysis = Analysis {
            raw: &s.raw,
            batches: &s.batches,
            window: 512,
            avg_rate: s.avg_rate,
            start: 0.0,
            end: 100.0,
        };
        let f = analysis.frequency(&mut ctl).expect("frequency");
        let seg = &f.value["segments"][0];
        let tr = &seg["transfer"];
        let freq = f.value["freq_hz"].as_array().unwrap();
        let mag = tr["magnitude"].as_array().unwrap();
        let coh = tr["coherence"].as_array().unwrap();
        // 找最接近 1 Hz 的频点（分辨率 0.1953 Hz）
        let mut best = 0usize;
        for (i, x) in freq.iter().enumerate() {
            if (x.as_f64().unwrap() - 1.0).abs() < (freq[best].as_f64().unwrap() - 1.0).abs() {
                best = i;
            }
        }
        let f_hz = freq[best].as_f64().unwrap();
        let expected = 1.0 / (1.0 + (2.0 * PI * f_hz * 0.1).powi(2)).sqrt();
        let got = mag[best].as_f64().unwrap();
        assert!(
            (got - expected).abs() < 0.08,
            "f={f_hz:.3} got={got:.3} expected={expected:.3}"
        );
        assert!(coh[best].as_f64().unwrap() > 0.9, "coherence={}", coh[best]);
        // 幅值谱与 H1 的互验：H1 在低频应接近 1
        assert!((mag[1].as_f64().unwrap() - 1.0).abs() < 0.15);
    }

    #[test]
    fn param_sets_merge_within_one_second_and_split_after() {
        let mk = |t: f64, name: &str, value: f64| logparse::ParamSample {
            time_us: (t * 1e6) as u64,
            name: name.to_string(),
            value,
        };
        let hist = vec![
            mk(0.0, "ATC_RAT_RLL_P", 0.1),
            mk(0.0, "ATC_RAT_RLL_I", 0.2),
            mk(10.0, "ATC_RAT_RLL_P", 0.2), // 第一次变化 → 切段，set0 end=10.0
            mk(10.5, "ATC_RAT_RLL_I", 0.3), // 0.5 s 内 → 合并，start 推到 10.5
            mk(12.0, "ATC_RAT_RLL_P", 0.3), // 距上次变化 2 s → 新段
            mk(20.0, "ATC_RAT_RLL_P", 0.4), // 新段
        ];
        let (sets, names) = build_param_sets(&hist, &["ATC_RAT_RLL_"]).expect("sets");
        assert_eq!(names[0], ("KP".to_string(), "ATC_RAT_RLL_P".to_string()));
        assert_eq!(sets.len(), 4);
        assert_eq!(sets[0].start_s, 0.0);
        assert_eq!(sets[0].end_s, Some(10.0));
        assert_eq!(sets[0].values[0], Some(0.1));
        assert_eq!(sets[1].start_s, 10.5);
        assert_eq!(sets[1].end_s, Some(12.0));
        assert_eq!(sets[1].values[0], Some(0.2));
        assert_eq!(sets[1].values[1], Some(0.3));
        assert_eq!(sets[2].start_s, 12.0);
        assert_eq!(sets[2].end_s, Some(20.0));
        assert_eq!(sets[2].values[0], Some(0.3));
        assert_eq!(sets[3].start_s, 20.0);
        assert_eq!(sets[3].end_s, None);
        assert_eq!(sets[3].values[0], Some(0.4));
    }

    #[test]
    fn split_batches_on_gap_and_excludes_last_sample() {
        let mut times: Vec<f64> = (0..100).map(|i| i as f64 * 0.1).collect();
        times.extend((0..100).map(|i| 14.9 + i as f64 * 0.1));
        let sets = vec![ParamSet {
            start_s: 0.0,
            end_s: None,
            values: vec![None; PARAM_KEYS.len()],
        }];
        let b = split_into_batches(&times, &sets);
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].start, b[0].end), (0, 100));
        assert!((b[0].sample_rate - 10.0).abs() < 1e-9);
        assert_eq!((b[1].start, b[1].end), (100, 199));
        assert!((b[1].sample_rate - 98.0 / 9.8).abs() < 1e-9);
        // 最后一点不进任何批次（与 WebTools split_into_batches 一致）
        assert_eq!(b[1].end, times.len() - 1);
    }

    #[test]
    fn window_range_matches_webtools_quirks() {
        let t = [10.0, 20.0, 30.0, 40.0, 50.0];
        // 起点在 25：取最后一个 <25 的窗口(20) → lo=1
        // 终点在 35：find_end_index=3(30<=35，j=2) → hi=4；[1,4) 含 20,30,40（末尾多含一个窗口）
        assert_eq!(window_range(&t, 25.0, 35.0), Some(1..4));
        // 超出末端：lo=4, hi=min(5, 4+2)=5 → 只含最后窗口 50
        assert_eq!(window_range(&t, 100.0, 200.0), Some(4..5));
        assert_eq!(window_range(&[], 0.0, 1.0), None);
    }
}
