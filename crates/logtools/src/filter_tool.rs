//! filter_tool — ArduPilot 陀螺低通/谐波陷波 Bode 与速率 PID 频响估算。
//!
//! 原生 Rust 重写，对标 ArduPilot WebTools 的 FilterTool（不内嵌其页面/JS/资源）。
//!
//! ## 来源与许可
//!
//! - 上游：GPL-3.0-only，https://github.com/ArduPilot/WebTools ，commit
//!   6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49（2026-12-03）。
//! - 主要参考：FilterTool/filters.js（sha256
//!   e478d03b3296d91411ac3e446e44550a140b12901864a609f48d5e51262d0ae4）、
//!   FilterTool/index.html（默认值/表单顺序）、Libraries/Param_Helpers.js
//!   （param_to_string 的 f32 往返格式）、Libraries/Array_Math.js（复数与频率网格）。
//! - 修改说明：只改写算法为 Rust；不复制页面/Plotly/资源。RGCS 侧重新组织了
//!   参数解析（对象/.param 文本/URL query/日志参数）、校验、JSON 输出与导出，
//!   并按“正确性优先”修正了 WebTools 的若干未定义/静默行为（见下）。
//!
//! ## 算法要点（与 filters.js 逐式对应）
//!
//! - 采样/频率网格：array_from_range(start, end, step) 长度 =
//!   floor((end - start)/step) + 1；Bode 默认 step 0.1 Hz、上限 GyroSampleRate/2
//!   （2000 Hz → 10000 点）；PID 默认 step 0.05 Hz、上限 SCHED_LOOP_RATE/2
//!   （400 Hz → 3999 点）。RGCS 输出上限 2000 点/序列：超出时按索引均匀抽稀并保留首尾。
//! - 陀螺低通 INS_GYRO_FILTER（DigitalBiquadFilter）：二阶 Butterworth 双线性变换，
//!   ohm = tan(pi*cutoff/sr)、c = 1 + 2cos(pi/4)ohm + ohm^2、
//!   b0 = ohm^2/c, b1 = 2b0, b2 = b0, a1 = 2(ohm^2-1)/c, a2 = (1-2cos(pi/4)ohm+ohm^2)/c；
//!   H(z) = (b0 + b1 z^-1 + b2 z^-2)/(1 + a1 z^-1 + a2 z^-2)。cutoff<=0 为直通。
//! - 谐波陷波（INS_HNTCH_* / INS_HNTC2_*，HarmonicNotchFilter）：
//!   A = 10^(-ATT/40)；octaves = 2 log2(fc/(fc - BW/2))，Q = sqrt(2^octaves)/(2^octaves - 1)；
//!   alpha = sin(2 pi fc/sr)/(2Q)，b0 = 1 + alpha A^2, b1 = -2cos(w), b2 = 1 - alpha A^2,
//!   a0 = 1 + alpha, a1 = b1, a2 = 1 - alpha。中心频率处 |H| = A^2 → 衰减 ATT dB。
//!   跟踪模式：MODE 0 固定；1 Throttle：freq * max(FM_RAT, sqrt(max(0,Throttle)/REF))；
//!   2 RPM1：max(RPM1/60, FREQ) * REF；5 RPM2：max(RPM2/60, FREQ) * REF；
//!   3 ESC：max(ESC_RPM/60, FREQ) * REF，OPTS bit1 时按 NUM_MOTORS 链式复制；
//!   4（Dynamic FFT）无静态公式，按固定频率（与 WebTools 一致，附 warning）。
//!   谐波：HMNCS bit n → fmul=n+1（1..8 次），中心 freq*fmul、带宽 BW*fmul；
//!   夹紧 center = min(max(center, 0.52*bandwidth), 0.48*sr)，仅当 center < 0.48*sr 才生成；
//!   OPTS bit0 → 双陷波（two notches，BW/2，中心 center*(1±spread)，
//!   spread = bandwidth/(32*center)）；OPTS bit4 → 三陷波（BW/3，同样 ±spread）；bit0 优先。
//! - 相位：atan2(im, re) 转度；默认按 WebTools 的偏置 unwrap（跳变 >315° 减 360，
//!   < -45° 加 360）；unwrap_phase:false 时输出 ±180° 卷绕值。
//! - 速率 PID（PID）：频率轴取 SCHED_LOOP_RATE/2。E=LPF1P(FLTE)，
//!   Df=LPF1P(FLTD)，D_term=(1-z^-1)*E*Df*D*sr，I_term=(z/(z-1))*E*I/sr，
//!   P_term=E*P，合计 = P+I+D。LPF1P：alpha = dt/(dt+1/(2 pi fc))，
//!   H = alpha/(1 - (1-alpha) z^-1)，cutoff<=0 为直通（注意 D 项同时乘 FLTE 与 FLTD，
//!   与 WebTools 完全一致）。filtering:post 时再串入陀螺低通+两路陷波；
//!   pre 仅 PID。组件曲线始终输出（不依赖 show_components）。
//!
//! ## 输入（params JSON 对象，全部可选）
//!
//! 参数名（大小写不敏感，可用 {params:{...}} 或顶层平铺；数值或数字字符串）：
//! GyroSampleRate(2000)、INS_GYRO_FILTER(20)、INS_HNTCH_ENABLE/MODE/FREQ/BW/ATT/REF/FM_RAT/HMNCS/OPTS、
//! INS_HNTC2_*、Throttle(0.3)、NUM_MOTORS(1)、ESC_RPM(2500)、RPM1(2500)、RPM2(2500)、
//! SCHED_LOOP_RATE(400)、ATC_RAT_{RLL,PIT,YAW}_{P,I,D,FLTE,FLTD}。默认值同 index.html。
//! 其他来源：param_text（ArduPilot .param 文本；支持 NAME,VALUE / 空白 / = / Tab，
//! 忽略未知参数，Q_A_RAT_* 旧前缀自动映射为 ATC_RAT_*）；query（WebTools 分享链接的
//! query 字符串，键/值大小写不敏感）；use_log_params:true 从当前打开的 DataFlash 日志
//! log.params 取参数；若传了日志且未给任何显式参数来源，也自动读取日志参数。
//! 层叠顺序：默认值 → 日志参数 → query → param_text → params 对象 → 顶层平铺参数。
//! params 与 param_text 不能同时给出（BadParams）。
//!
//! 选项（顶层）：
//! - axis: roll(默认) / pitch / yaw
//! - filtering: pre(默认) / post
//! - unwrap_phase: bool，默认 true
//! - show_components: bool，默认 false（只影响分享链接里的 WebTools 复选框字段；组件曲线始终输出）
//! - max_points: 2..=2000，默认 2000（每序列最大点数）
//! - freq_step_hz(0.1)、freq_max_hz(GyroSampleRate/2)：滤波 Bode 网格
//! - pid_freq_step_hz(0.05)、pid_freq_max_hz(SCHED_LOOP_RATE/2)：PID 网格
//! - freqs_hz / pid_freqs_hz：显式频率数组（>0 且不超过各自 Nyquist；长度 ≤ max_points；
//!   不抽稀、按给定顺序求值）
//! - use_log_params: bool
//!
//! ## 结果 JSON schema（schema=1, kind="filter_tool"）
//!
//! - inputs: {sources:[...], from_log, sample_rate_hz, params:{全部 41 项规范参数}, options:{axis, filtering,
//!   unwrap_phase, show_components, max_points, freq_grid:{mode,step_hz,max_hz,nyquist_hz,
//!   points_before_decimation,points,decimated}, pid_freq_grid:{...}, use_log_params}}
//! - freq_hz: 滤波 Bode 频率网格（Hz，>0）；filters: 顺序固定为 Notch 1 / Notch 2 / Gyro low pass。
//!   每项：{name, id("notch1"|"notch2"|"gyro_lpf"), kind("harmonic_notch"|"lowpass_biquad"), enabled,
//!   frequency_hz(有效基频), configured_freq_hz, bandwidth_hz, attenuation_db, mode, mode_name,
//!   harmonics:[倍频], opts, composite_notches, chained, notches:[{center_hz, bandwidth_hz,
//!   attenuation_db, q, a}], skipped_notches, cutoff_hz(仅低通), order(仅低通), sample_rate_hz,
//!   freq_hz, magnitude_db:[dB, 20log10|H|], phase_deg:[deg]}。
//!   disabled 滤波器输出显式 0 dB / 0° 直通曲线（WebTools 此时组件数组为 undefined）。
//! - combined: {name:"Combined", freq_hz, magnitude_db, phase_deg}（三路滤波器总响应）。
//! - pid_response: {axis, filtering, rate_hz, freq_hz, magnitude_db, phase_deg,
//!   components:{proportional:{magnitude_db,phase_deg}, integral:{...}, derivative:{...},
//!   gyro_filters:{...}|null}, pid_params:{P,I,D,FLTE,FLTD}, harmonic_notches_included}；
//!   gyro_filters 仅 filtering=="post" 时非 null；组件 P/I/D 不含陀螺滤波（同 WebTools 图例）。
//! - export: {param_file_name:"filter.param", param_text, params:[{name,value}],
//!   share_query, native_share_query, native_share_hash}。param_text 与 WebTools Save Parameters
//!   逐字节一致（INS_*，inputs 先、ENABLE/MODE 的 select 后，f32 7/8/9 位往返格式）；
//!   share_query 与 WebTools Get Link 的 query 一致（不含 axis）；native_share_query
//!   追加 &axis=...，可直接喂回本工具的 query 参数；native_share_hash = "#"+native_share_query。
//! - nonfinite_series: 含非有限 dB（|H|=0 → WebTools 为 -Infinity）的序列路径列表；
//!   这些位置在 magnitude_db 中为 null（例如 D=0 时 derivative 全 null），并附 warning。
//! - warnings: 字符串数组（中文）；无则为 []。
//!
//! ## 校验与已知差异（正确性优先）
//!
//! - GyroSampleRate>0；INS_GYRO_FILTER ∈ [0, Nyquist)（WebTools 对 >=Nyquist 会算出
//!   非物理/不稳定双二阶，RGCS 返回 BadParams）；SCHED_LOOP_RATE>0。
//! - 陷波参数非负；MODE 必须为 0..=5 的整数（非整数/越界 → BadParams）；HMNCS/OPTS 非负整数；
//!   ENABLE 非负整数；启用且 HMNCS 有有效位时 BW 必须 >0；MODE=1 时 REF 必须 >0；
//!   MODE=3 且 OPTS bit1 时 NUM_MOTORS 必须为 1..=32 的整数。WebTools 对这些输入会得到
//!   Infinity/NaN 或退化传递函数，RGCS 直接拒绝。
//! - 中心频率 <= BW/2 或 >= Nyquist 的陷波器：与 WebTools 一样为直通，但 RGCS 记录到
//!   skipped_notches 并给出 warning（WebTools 静默丢弃）；谐波因 0.48×采样率上限被跳过同样告警。
//! - HMNCS 高位（bit≥8）、OPTS 未知位、MODE=4 按固定频率、MODE 同时置位 bit0/bit4 等给 warning。
//! - 未实现：WebTools 的 cookie 记忆、Plotly 绘图、UI 表单禁用逻辑、剪贴板写；这些由 RGCS 前端/
//!   调用方负责。FMT/单位换算不含（纯参数计算）。MODE=4 Dynamic FFT 不跟踪实时 FFT。
//! - .param 解析比 WebTools 严格：已知参数值必须是完整有限数字（WebTools 把字符串塞进 input，
//!   由 parseFloat 截前缀，可能静默取错值）；未知参数仍静默忽略。
//!
//! 黄金参考：tests/fixtures/filter_tool/golden.json（真实 WebTools 6a1e594 页面在 Edge 无头中
//! 运行所得；提取脚本与元数据见 .tmp/webtools/filtertool-ref/extract.mjs）。

use std::collections::BTreeMap;
use std::f64::consts::PI;

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

/// 对标的上游 WebTools commit。
pub const UPSTREAM_COMMIT: &str = "6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49";
/// 结果 schema 版本。
pub const SCHEMA: u64 = 1;

/// 全部已知参数（规范名，默认值见 default_params），顺序 = index.html 表单顺序。
const PARAM_NAMES: &[&str] = &[
    "GyroSampleRate",
    "INS_GYRO_FILTER",
    "INS_HNTCH_ENABLE",
    "INS_HNTCH_MODE",
    "INS_HNTCH_FREQ",
    "INS_HNTCH_BW",
    "INS_HNTCH_ATT",
    "INS_HNTCH_REF",
    "INS_HNTCH_FM_RAT",
    "INS_HNTCH_HMNCS",
    "INS_HNTCH_OPTS",
    "INS_HNTC2_ENABLE",
    "INS_HNTC2_MODE",
    "INS_HNTC2_FREQ",
    "INS_HNTC2_BW",
    "INS_HNTC2_ATT",
    "INS_HNTC2_REF",
    "INS_HNTC2_FM_RAT",
    "INS_HNTC2_HMNCS",
    "INS_HNTC2_OPTS",
    "Throttle",
    "NUM_MOTORS",
    "ESC_RPM",
    "RPM1",
    "RPM2",
    "SCHED_LOOP_RATE",
    "ATC_RAT_RLL_P",
    "ATC_RAT_RLL_I",
    "ATC_RAT_RLL_D",
    "ATC_RAT_RLL_FLTE",
    "ATC_RAT_RLL_FLTD",
    "ATC_RAT_PIT_P",
    "ATC_RAT_PIT_I",
    "ATC_RAT_PIT_D",
    "ATC_RAT_PIT_FLTE",
    "ATC_RAT_PIT_FLTD",
    "ATC_RAT_YAW_P",
    "ATC_RAT_YAW_I",
    "ATC_RAT_YAW_D",
    "ATC_RAT_YAW_FLTE",
    "ATC_RAT_YAW_FLTD",
];

/// 已知但只用于显示选项、对本工具计算无影响的顶层键（忽略不告警）。
const KNOWN_IGNORED_TOP_KEYS: &[&str] = &[
    "scale",
    "phase_scale",
    "feq_scale",
    "feq_unit",
    "pid_scale",
    "pid_phase_scale",
    "pid_feq_scale",
    "pid_feq_unit",
];

/// Save Parameters 的输入顺序（select 之前的 INS_* number 输入）。
const EXPORT_INPUT_ORDER: &[&str] = &[
    "INS_GYRO_FILTER",
    "INS_HNTCH_FREQ",
    "INS_HNTCH_BW",
    "INS_HNTCH_ATT",
    "INS_HNTCH_REF",
    "INS_HNTCH_FM_RAT",
    "INS_HNTCH_HMNCS",
    "INS_HNTCH_OPTS",
    "INS_HNTC2_FREQ",
    "INS_HNTC2_BW",
    "INS_HNTC2_ATT",
    "INS_HNTC2_REF",
    "INS_HNTC2_FM_RAT",
    "INS_HNTC2_HMNCS",
    "INS_HNTC2_OPTS",
];
/// Save Parameters 的 select 顺序（load_param_inputs 把 ENABLE/MODE 换成 select，追加在 inputs 之后）。
const EXPORT_SELECT_ORDER: &[&str] = &[
    "INS_HNTCH_ENABLE",
    "INS_HNTCH_MODE",
    "INS_HNTC2_ENABLE",
    "INS_HNTC2_MODE",
];
/// Get Link 里参数的排列顺序（同 WebTools form DOM 顺序）。
const LINK_PARAM_ORDER: &[&str] = &[
    "INS_GYRO_FILTER",
    "INS_HNTCH_ENABLE",
    "INS_HNTCH_MODE",
    "INS_HNTCH_FREQ",
    "INS_HNTCH_BW",
    "INS_HNTCH_ATT",
    "INS_HNTCH_REF",
    "INS_HNTCH_FM_RAT",
    "INS_HNTCH_HMNCS",
    "INS_HNTCH_OPTS",
    "INS_HNTC2_ENABLE",
    "INS_HNTC2_MODE",
    "INS_HNTC2_FREQ",
    "INS_HNTC2_BW",
    "INS_HNTC2_ATT",
    "INS_HNTC2_REF",
    "INS_HNTC2_FM_RAT",
    "INS_HNTC2_HMNCS",
    "INS_HNTC2_OPTS",
    "Throttle",
    "NUM_MOTORS",
    "ESC_RPM",
    "RPM1",
    "RPM2",
    "SCHED_LOOP_RATE",
    "ATC_RAT_RLL_P",
    "ATC_RAT_RLL_I",
    "ATC_RAT_RLL_D",
    "ATC_RAT_RLL_FLTE",
    "ATC_RAT_RLL_FLTD",
    "ATC_RAT_PIT_P",
    "ATC_RAT_PIT_I",
    "ATC_RAT_PIT_D",
    "ATC_RAT_PIT_FLTE",
    "ATC_RAT_PIT_FLTD",
    "ATC_RAT_YAW_P",
    "ATC_RAT_YAW_I",
    "ATC_RAT_YAW_D",
    "ATC_RAT_YAW_FLTE",
    "ATC_RAT_YAW_FLTD",
];

/// 上游默认值（FilterTool/index.html + filters.js 中读取的表单值）。
fn default_params() -> BTreeMap<&'static str, f64> {
    let mut m = BTreeMap::new();
    let defaults: &[(&'static str, f64)] = &[
        ("GyroSampleRate", 2000.0),
        ("INS_GYRO_FILTER", 20.0),
        ("Throttle", 0.3),
        ("NUM_MOTORS", 1.0),
        ("ESC_RPM", 2500.0),
        ("RPM1", 2500.0),
        ("RPM2", 2500.0),
        ("SCHED_LOOP_RATE", 400.0),
        ("ATC_RAT_RLL_P", 0.135),
        ("ATC_RAT_RLL_I", 0.135),
        ("ATC_RAT_RLL_D", 0.0036),
        ("ATC_RAT_RLL_FLTE", 0.0),
        ("ATC_RAT_RLL_FLTD", 20.0),
        ("ATC_RAT_PIT_P", 0.135),
        ("ATC_RAT_PIT_I", 0.135),
        ("ATC_RAT_PIT_D", 0.0036),
        ("ATC_RAT_PIT_FLTE", 0.0),
        ("ATC_RAT_PIT_FLTD", 20.0),
        ("ATC_RAT_YAW_P", 0.09),
        ("ATC_RAT_YAW_I", 0.009),
        ("ATC_RAT_YAW_D", 0.0),
        ("ATC_RAT_YAW_FLTE", 2.5),
        ("ATC_RAT_YAW_FLTD", 0.0),
    ];
    for name in PARAM_NAMES {
        let v = defaults
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0.0, |(_, v)| *v);
        m.insert(*name, v);
    }
    m
}

fn canonical_param(name: &str) -> Option<&'static str> {
    PARAM_NAMES
        .iter()
        .copied()
        .find(|n| n.eq_ignore_ascii_case(name.trim()))
}

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

// ---------------------------------------------------------------------------
// 选项解析
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Roll,
    Pitch,
    Yaw,
}

impl Axis {
    fn as_str(self) -> &'static str {
        match self {
            Self::Roll => "roll",
            Self::Pitch => "pitch",
            Self::Yaw => "yaw",
        }
    }
    fn parse(s: &str) -> Result<Self, ToolError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "roll" | "rll" => Ok(Self::Roll),
            "pitch" | "pit" => Ok(Self::Pitch),
            "yaw" => Ok(Self::Yaw),
            other => Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.axis_invalid",
                "value" => format!("{other:?}")
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filtering {
    Pre,
    Post,
}

impl Filtering {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Post => "post",
        }
    }
    fn parse(s: &str) -> Result<Self, ToolError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pre" => Ok(Self::Pre),
            "post" => Ok(Self::Post),
            other => Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.filtering_invalid",
                "value" => format!("{other:?}")
            ))),
        }
    }
}

#[derive(Default)]
struct RawOptions {
    axis: Option<Axis>,
    filtering: Option<Filtering>,
    unwrap_phase: Option<bool>,
    show_components: Option<bool>,
    max_points: Option<usize>,
    freq_step_hz: Option<f64>,
    freq_max_hz: Option<f64>,
    pid_freq_step_hz: Option<f64>,
    pid_freq_max_hz: Option<f64>,
    freqs_hz: Option<Vec<f64>>,
    pid_freqs_hz: Option<Vec<f64>>,
    use_log_params: Option<bool>,
}

fn parse_bool_value(v: &Value, name: &str) -> Result<bool, ToolError> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            other => Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.bool_invalid_value",
                "name" => name,
                "value" => format!("{other:?}")
            ))),
        },
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => Ok(false),
            Some(1.0) => Ok(true),
            _ => Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.bool_invalid_value",
                "name" => name,
                "value" => v
            ))),
        },
        _ => Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.bool_required",
            "name" => name
        ))),
    }
}

fn parse_num_value(v: &Value, name: &str) -> Result<f64, ToolError> {
    let x = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| {
            bad(i18n::tr!("be.lt_filter.filter_tool.number_not_representable", "name" => name))
        })?,
        Value::String(s) => s.trim().parse::<f64>().map_err(|_| {
            bad(i18n::tr!(
                "be.lt_filter.filter_tool.value_not_number",
                "name" => name,
                "value" => format!("{s:?}")
            ))
        })?,
        _ => {
            return Err(bad(
                i18n::tr!("be.lt_filter.filter_tool.number_or_numeric_string_required", "name" => name),
            ));
        }
    };
    if !x.is_finite() {
        return Err(bad(
            i18n::tr!("be.lt_filter.filter_tool.finite_number_required", "name" => name),
        ));
    }
    Ok(x)
}

fn parse_usize_value(v: &Value, name: &str) -> Result<usize, ToolError> {
    let x = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| {
            bad(i18n::tr!("be.lt_filter.filter_tool.integer_not_representable", "name" => name))
        })?,
        Value::String(s) => s.trim().parse::<f64>().map_err(|_| {
            bad(i18n::tr!(
                "be.lt_filter.filter_tool.value_not_integer",
                "name" => name,
                "value" => format!("{s:?}")
            ))
        })?,
        _ => {
            return Err(bad(
                i18n::tr!("be.lt_filter.filter_tool.integer_required", "name" => name),
            ));
        }
    };
    if !x.is_finite() || x.fract() != 0.0 || x < 0.0 || x > 1_000_000.0 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.non_negative_integer_required",
            "name" => name,
            "value" => x
        )));
    }
    Ok(x as usize)
}

fn parse_freqs_value(v: &Value, name: &str) -> Result<Vec<f64>, ToolError> {
    let arr = v.as_array().ok_or_else(|| {
        bad(i18n::tr!("be.lt_filter.filter_tool.frequency_array_required", "name" => name))
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let x = match item {
            Value::Number(n) => n.as_f64().ok_or_else(|| {
                bad(i18n::tr!(
                    "be.lt_filter.filter_tool.element_not_representable",
                    "name" => name,
                    "index" => i
                ))
            })?,
            Value::String(s) => s.trim().parse::<f64>().map_err(|_| {
                bad(i18n::tr!(
                    "be.lt_filter.filter_tool.element_value_not_number",
                    "name" => name,
                    "index" => i,
                    "value" => format!("{s:?}")
                ))
            })?,
            _ => {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.element_number_required",
                    "name" => name,
                    "index" => i
                )));
            }
        };
        if !x.is_finite() {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.element_finite_number_required",
                "name" => name,
                "index" => i
            )));
        }
        out.push(x);
    }
    Ok(out)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let h = (bytes[i + 1] as char).to_digit(16);
                let l = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解析 WebTools 风格 query（键/值大小写不敏感，同 get_link 产出的 query）。
fn apply_query(
    query: &str,
    map: &mut BTreeMap<&'static str, f64>,
    raw: &mut RawOptions,
) -> Result<(), ToolError> {
    let q = query.trim().trim_start_matches('?').trim_start_matches('#');
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(k).trim().to_ascii_lowercase();
        let val = percent_decode(v).trim().to_ascii_lowercase();
        if key == "axis" {
            raw.axis = Some(Axis::parse(&val)?);
            continue;
        }
        if key == "filtering" {
            raw.filtering = Some(Filtering::parse(&val)?);
            continue;
        }
        if key == "phasescale" || key == "unwrap_phase" {
            raw.unwrap_phase = Some(match val.as_str() {
                "unwrap" | "true" | "1" => true,
                "wrap" | "false" | "0" => false,
                _ => {
                    return Err(bad(i18n::tr!(
                        "be.lt_filter.filter_tool.unwrap_phase_invalid",
                        "value" => format!("{val:?}")
                    )));
                }
            });
            continue;
        }
        if key == "showcomponents" || key == "show_components" || key == "pid_showcomponents" {
            raw.show_components = Some(matches!(val.as_str(), "true" | "1"));
            continue;
        }
        if key == "use_log_params" {
            raw.use_log_params = Some(matches!(val.as_str(), "true" | "1"));
            continue;
        }
        if matches!(
            key.as_str(),
            "freq_step_hz" | "freq_max_hz" | "pid_freq_step_hz" | "pid_freq_max_hz" | "max_points"
        ) {
            let Ok(x) = val.parse::<f64>() else { continue };
            if !x.is_finite() {
                continue;
            }
            match key.as_str() {
                "freq_step_hz" => raw.freq_step_hz = Some(x),
                "freq_max_hz" => raw.freq_max_hz = Some(x),
                "pid_freq_step_hz" => raw.pid_freq_step_hz = Some(x),
                "pid_freq_max_hz" => raw.pid_freq_max_hz = Some(x),
                "max_points" if x.fract() == 0.0 && (0.0..=1_000_000.0).contains(&x) => {
                    raw.max_points = Some(x as usize)
                }
                _ => {}
            }
            continue;
        }
        if let Some(canon) = canonical_param(&key) {
            // 同 WebTools：query 里非数字的参数值被忽略（parseFloat 为 NaN 时不写入）。
            if let Some(x) = val.parse::<f64>().ok().filter(|x| x.is_finite()) {
                map.insert(canon, x);
            }
        }
        // 其余（Scale/feq_scale/PID_* 等纯显示选项）忽略。
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// .param 文本 / 参数对象
// ---------------------------------------------------------------------------

fn apply_param_text(
    text: &str,
    map: &mut BTreeMap<&'static str, f64>,
    warnings: &mut Vec<String>,
) -> Result<usize, ToolError> {
    let mut applied = 0usize;
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.replace("Q_A_RAT_", "ATC_RAT_");
        let tokens: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || c == ',' || c == '=')
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.len() < 2 {
            continue;
        }
        let name = tokens[0];
        let val = tokens[1];
        let Some(canon) = canonical_param(name) else {
            // 未知/无关参数静默忽略（与 WebTools parameter_set_value 返回 false 一致）。
            continue;
        };
        let x = val.parse::<f64>().map_err(|_| {
            bad(i18n::tr!(
                "be.lt_filter.filter_tool.param_text_line_not_number",
                "line" => idx + 1,
                "param" => canon,
                "value" => format!("{val:?}")
            ))
        })?;
        if !x.is_finite() {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.param_text_line_not_finite",
                "line" => idx + 1,
                "param" => canon,
                "value" => format!("{val:?}")
            )));
        }
        map.insert(canon, x);
        applied += 1;
    }
    if applied == 0 {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.param_text_no_known_params"
        ));
    }
    Ok(applied)
}

fn apply_params_object(
    obj: &Map<String, Value>,
    map: &mut BTreeMap<&'static str, f64>,
    warnings: &mut Vec<String>,
) -> Result<usize, ToolError> {
    let mut applied = 0usize;
    let mut unknown: Vec<String> = Vec::new();
    for (k, v) in obj {
        let Some(canon) = canonical_param(k) else {
            unknown.push(k.clone());
            continue;
        };
        map.insert(canon, parse_num_value(v, canon)?);
        applied += 1;
    }
    if !unknown.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.params_unknown_keys_ignored",
            "keys" => unknown.join(", ")
        ));
    }
    Ok(applied)
}

fn apply_log_params(log: &logparse::LogFile, map: &mut BTreeMap<&'static str, f64>) -> usize {
    let mut applied = 0usize;
    for (name, value) in &log.params {
        if let Some(canon) = canonical_param(name).filter(|_| value.is_finite()) {
            map.insert(canon, *value);
            applied += 1;
        }
    }
    applied
}

// ---------------------------------------------------------------------------
// 校验后的模型
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct NotchCfg {
    enable: bool,
    mode: u32,
    freq: f64,
    bw: f64,
    att: f64,
    ref_: f64,
    fm_rat: f64,
    hmncs: u32,
    opts: u32,
}

#[derive(Clone, Debug)]
struct PidGains {
    p: f64,
    i: f64,
    d: f64,
    flte: f64,
    fltd: f64,
}

#[derive(Clone, Debug)]
struct Tracker {
    throttle: f64,
    num_motors: f64,
    esc_rpm: f64,
    rpm1: f64,
    rpm2: f64,
}

struct Model {
    sample_rate: f64,
    gyro_filter: f64,
    hntch: NotchCfg,
    hntc2: NotchCfg,
    loop_rate: f64,
    roll: PidGains,
    pitch: PidGains,
    yaw: PidGains,
    tracker: Tracker,
}

impl Model {
    fn gains(&self, axis: Axis) -> &PidGains {
        match axis {
            Axis::Roll => &self.roll,
            Axis::Pitch => &self.pitch,
            Axis::Yaw => &self.yaw,
        }
    }
}

fn nonneg_int(name: &str, v: f64) -> Result<u32, ToolError> {
    if !v.is_finite() || v.fract() != 0.0 || v < 0.0 || v > f64::from(u32::MAX) {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.non_negative_integer_required",
            "name" => name,
            "value" => v
        )));
    }
    Ok(v as u32)
}

fn validate_notch(
    prefix: &'static str,
    map: &BTreeMap<&'static str, f64>,
    warnings: &mut Vec<String>,
) -> Result<NotchCfg, ToolError> {
    let g = |suffix: &str| -> f64 {
        let name = format!("{prefix}_{suffix}");
        map.get(name.as_str()).copied().unwrap_or(0.0)
    };
    let enable_raw = g("ENABLE");
    if !enable_raw.is_finite() || enable_raw < 0.0 || enable_raw.fract() != 0.0 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.enable_must_be_non_negative_int",
            "prefix" => prefix,
            "value" => enable_raw
        )));
    }
    let enable = enable_raw > 0.0;
    if enable_raw > 1.0 {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.enable_not_binary_warning",
            "prefix" => prefix,
            "value" => enable_raw
        ));
    }
    let mode = nonneg_int(&format!("{prefix}_MODE"), g("MODE"))?;
    if mode > 5 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.mode_out_of_range",
            "prefix" => prefix,
            "value" => mode
        )));
    }
    let freq = g("FREQ");
    let bw = g("BW");
    let att = g("ATT");
    let ref_ = g("REF");
    let fm_rat = g("FM_RAT");
    for (suffix, value) in [
        ("FREQ", freq),
        ("BW", bw),
        ("ATT", att),
        ("REF", ref_),
        ("FM_RAT", fm_rat),
    ] {
        if !value.is_finite() || value < 0.0 {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.notch_param_non_negative_finite",
                "prefix" => prefix,
                "suffix" => suffix,
                "value" => value
            )));
        }
    }
    let hmncs_raw = nonneg_int(&format!("{prefix}_HMNCS"), g("HMNCS"))?;
    let opts = nonneg_int(&format!("{prefix}_OPTS"), g("OPTS"))?;
    if hmncs_raw > 0xFF {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.hmncs_above_8_bits_warning",
            "prefix" => prefix,
            "value" => hmncs_raw
        ));
    }
    if opts & !(1 | 2 | 16) != 0 {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.opts_unused_bits_warning",
            "prefix" => prefix,
            "value" => opts
        ));
    }
    if opts & 1 != 0 && opts & 16 != 0 {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.opts_double_and_triple_precedence",
            "prefix" => prefix
        ));
    }
    if enable {
        let effective = hmncs_raw & 0xFF;
        if mode == 4 {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.mode4_dynamic_fft_fixed_frequency_warning",
                "prefix" => prefix
            ));
        }
        if effective != 0 {
            if bw <= 0.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.bw_must_be_positive",
                    "prefix" => prefix,
                    "value" => bw
                )));
            }
            if mode == 1 && ref_ <= 0.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.ref_must_be_positive_for_throttle",
                    "prefix" => prefix,
                    "value" => ref_
                )));
            }
            if mode == 3 && (opts & 2) != 0 {
                let nm = map.get("NUM_MOTORS").copied().unwrap_or(1.0);
                let nm_i = nonneg_int("NUM_MOTORS", nm)?;
                if !(1..=32).contains(&nm_i) {
                    return Err(bad(i18n::tr!(
                        "be.lt_filter.filter_tool.num_motors_invalid_for_chained_notches",
                        "prefix" => prefix,
                        "value" => nm
                    )));
                }
            }
        } else {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.enable_no_valid_harmonics_warning",
                "prefix" => prefix,
                "value" => hmncs_raw
            ));
        }
    }
    Ok(NotchCfg {
        enable,
        mode,
        freq,
        bw,
        att,
        ref_,
        fm_rat,
        hmncs: hmncs_raw,
        opts,
    })
}

fn validate_pid_gains(
    prefix: &str,
    map: &BTreeMap<&'static str, f64>,
) -> Result<PidGains, ToolError> {
    let g = |suffix: &str| -> f64 {
        let name = format!("{prefix}_{suffix}");
        map.get(name.as_str()).copied().unwrap_or(0.0)
    };
    let out = PidGains {
        p: g("P"),
        i: g("I"),
        d: g("D"),
        flte: g("FLTE"),
        fltd: g("FLTD"),
    };
    for (label, value) in [
        ("P", out.p),
        ("I", out.i),
        ("D", out.d),
        ("FLTE", out.flte),
        ("FLTD", out.fltd),
    ] {
        if !value.is_finite() {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.finite_number_required",
                "name" => format!("{prefix}_{label}")
            )));
        }
    }
    Ok(out)
}

impl Model {
    fn from_map(
        map: &BTreeMap<&'static str, f64>,
        warnings: &mut Vec<String>,
    ) -> Result<Self, ToolError> {
        let sample_rate = map.get("GyroSampleRate").copied().unwrap_or(2000.0);
        if !sample_rate.is_finite() || sample_rate < 1.0 {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.gyro_sample_rate_invalid",
                "value" => sample_rate
            )));
        }
        let gyro_filter = map.get("INS_GYRO_FILTER").copied().unwrap_or(20.0);
        if !gyro_filter.is_finite() || gyro_filter < 0.0 {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.gyro_filter_non_negative",
                "value" => gyro_filter
            )));
        }
        let nyquist = sample_rate * 0.5;
        if gyro_filter >= nyquist {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.gyro_filter_must_be_below_nyquist",
                "value" => gyro_filter,
                "nyquist" => nyquist
            )));
        }
        let hntch = validate_notch("INS_HNTCH", map, warnings)?;
        let hntc2 = validate_notch("INS_HNTC2", map, warnings)?;
        let loop_rate = map.get("SCHED_LOOP_RATE").copied().unwrap_or(400.0);
        if !loop_rate.is_finite() || loop_rate < 1.0 {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.sched_loop_rate_invalid",
                "value" => loop_rate
            )));
        }
        for (name, label) in [
            ("Throttle", "Throttle"),
            ("NUM_MOTORS", "NUM_MOTORS"),
            ("ESC_RPM", "ESC_RPM"),
            ("RPM1", "RPM1"),
            ("RPM2", "RPM2"),
        ] {
            let v = map.get(name).copied().unwrap_or(0.0);
            if !v.is_finite() {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.finite_number_required",
                    "name" => label
                )));
            }
            if name != "Throttle" && name != "NUM_MOTORS" && v < 0.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.value_cannot_be_negative",
                    "name" => label,
                    "value" => v
                )));
            }
        }
        let num_motors = map.get("NUM_MOTORS").copied().unwrap_or(1.0);
        nonneg_int("NUM_MOTORS", num_motors)?;
        let tracker = Tracker {
            throttle: map.get("Throttle").copied().unwrap_or(0.3),
            num_motors,
            esc_rpm: map.get("ESC_RPM").copied().unwrap_or(2500.0),
            rpm1: map.get("RPM1").copied().unwrap_or(2500.0),
            rpm2: map.get("RPM2").copied().unwrap_or(2500.0),
        };
        let roll = validate_pid_gains("ATC_RAT_RLL", map)?;
        let pitch = validate_pid_gains("ATC_RAT_PIT", map)?;
        let yaw = validate_pid_gains("ATC_RAT_YAW", map)?;
        Ok(Self {
            sample_rate,
            gyro_filter,
            hntch,
            hntc2,
            loop_rate,
            roll,
            pitch,
            yaw,
            tracker,
        })
    }
}

// ---------------------------------------------------------------------------
// 复数与传递函数
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Cx {
    re: f64,
    im: f64,
}

impl Cx {
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    fn one() -> Self {
        Self { re: 1.0, im: 0.0 }
    }
    fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
    fn add(self, o: Self) -> Self {
        Self {
            re: self.re + o.re,
            im: self.im + o.im,
        }
    }
    fn sub(self, o: Self) -> Self {
        Self {
            re: self.re - o.re,
            im: self.im - o.im,
        }
    }
    fn scale(self, s: f64) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }
    fn div(self, o: Self) -> Self {
        let den = o.re * o.re + o.im * o.im;
        let inv = 1.0 / den;
        Self {
            re: (self.re * o.re + self.im * o.im) * inv,
            im: (self.im * o.re - self.re * o.im) * inv,
        }
    }
    fn abs(self) -> f64 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
    fn arg_deg(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }
}

/// 在频率 f 处的 z^-1、z^-2（与 filters.js 的 Z1=conj(Z)、Z2=conj(Z^2) 相等）。
fn z_powers(freq_hz: f64, sample_rate: f64) -> (Cx, Cx) {
    let w = 2.0 * PI * freq_hz / sample_rate;
    let z1 = Cx::new(w.cos(), -w.sin());
    let z2 = z1.mul(z1);
    (z1, z2)
}

/// LPF_1P：一阶低通（PID 的 FLTE/FLTD）。cutoff<=0 为直通。
fn lpf1p_eval(sample_rate: f64, cutoff: f64, z1: Cx) -> Cx {
    if cutoff <= 0.0 {
        return Cx::one();
    }
    let dt = 1.0 / sample_rate;
    let rc = 1.0 / (2.0 * PI * cutoff);
    let alpha = dt / (dt + rc);
    let den = Cx::one().add(z1.scale(alpha - 1.0));
    Cx::new(alpha, 0.0).div(den)
}

/// DigitalBiquadFilter：二阶 Butterworth 低通（INS_GYRO_FILTER）。
struct Biquad {
    cutoff_hz: f64,
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn new(sample_rate: f64, cutoff_hz: f64) -> Self {
        if cutoff_hz <= 0.0 {
            return Self {
                cutoff_hz,
                b0: 1.0,
                b1: 0.0,
                b2: 0.0,
                a1: 0.0,
                a2: 0.0,
            };
        }
        let fr = sample_rate / cutoff_hz;
        let ohm = (PI / fr).tan();
        let cos_pi4 = (PI / 4.0).cos();
        let c = 1.0 + 2.0 * cos_pi4 * ohm + ohm * ohm;
        let b0 = ohm * ohm / c;
        Self {
            cutoff_hz,
            b0,
            b1: 2.0 * b0,
            b2: b0,
            a1: 2.0 * (ohm * ohm - 1.0) / c,
            a2: (1.0 - 2.0 * cos_pi4 * ohm + ohm * ohm) / c,
        }
    }
    fn eval(&self, z1: Cx, z2: Cx) -> Cx {
        if self.cutoff_hz <= 0.0 {
            return Cx::one();
        }
        let num = Cx::new(
            self.b0 + self.b1 * z1.re + self.b2 * z2.re,
            self.b1 * z1.im + self.b2 * z2.im,
        );
        let den = Cx::new(
            1.0 + self.a1 * z1.re + self.a2 * z2.re,
            self.a1 * z1.im + self.a2 * z2.im,
        );
        num.div(den)
    }
}

/// NotchFilter（单个二阶陷波节）。未初始化时传递函数为 1（直通）。
#[derive(Clone, Debug)]
struct Notch {
    center_hz: f64,
    bandwidth_hz: f64,
    attenuation_db: f64,
    q: f64,
    a: f64,
    initialised: bool,
    b0: f64,
    b1: f64,
    b2: f64,
    a0: f64,
    a1: f64,
    a2: f64,
}

impl Notch {
    fn new(sample_rate: f64, center_hz: f64, bandwidth_hz: f64, attenuation_db: f64) -> Self {
        let mut n = Self {
            center_hz,
            bandwidth_hz,
            attenuation_db,
            q: 0.0,
            a: 1.0,
            initialised: false,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a0: 1.0,
            a1: 0.0,
            a2: 0.0,
        };
        if center_hz > 0.5 * bandwidth_hz && center_hz < 0.5 * sample_rate {
            let a = 10f64.powf(-attenuation_db / 40.0);
            let octaves = (center_hz / (center_hz - bandwidth_hz / 2.0)).log2() * 2.0;
            let p = 2f64.powf(octaves);
            let q = p.sqrt() / (p - 1.0);
            n.a = a;
            n.q = q;
            if center_hz > 0.0 && center_hz < 0.5 * sample_rate && q > 0.0 {
                let omega = 2.0 * PI * center_hz / sample_rate;
                let alpha = omega.sin() / (2.0 * q);
                n.b0 = 1.0 + alpha * (a * a);
                n.b1 = -2.0 * omega.cos();
                n.b2 = 1.0 - alpha * (a * a);
                n.a0 = 1.0 + alpha;
                n.a1 = n.b1;
                n.a2 = 1.0 - alpha;
                n.initialised = true;
            }
        }
        n
    }
    fn eval(&self, z1: Cx, z2: Cx) -> Cx {
        if !self.initialised {
            return Cx::one();
        }
        let num = Cx::new(
            self.b0 + self.b1 * z1.re + self.b2 * z2.re,
            self.b1 * z1.im + self.b2 * z2.im,
        );
        let den = Cx::new(
            self.a0 + self.a1 * z1.re + self.a2 * z2.re,
            self.a1 * z1.im + self.a2 * z2.im,
        );
        num.div(den)
    }
}

fn mode_name(mode: u32) -> &'static str {
    match mode {
        0 => "fixed",
        1 => "throttle",
        2 => "rpm1",
        3 => "esc",
        4 => "dynamic_fft_fixed",
        5 => "rpm2",
        _ => "unknown",
    }
}

struct BuiltNotch {
    name: &'static str,
    id: &'static str,
    cfg: NotchCfg,
    effective_freq_hz: f64,
    harmonics: Vec<u32>,
    composite: u32,
    chained: u32,
    notches: Vec<Notch>,
    skipped: usize,
}

fn push_notch(out: &mut BuiltNotch, sample_rate: f64, center: f64, bw_arg: f64, att: f64) {
    let notch = Notch::new(sample_rate, center, bw_arg, att);
    if notch.initialised {
        out.notches.push(notch);
    } else {
        out.skipped += 1;
    }
}

impl BuiltNotch {
    fn build(
        name: &'static str,
        id: &'static str,
        cfg: &NotchCfg,
        tracker: &Tracker,
        sample_rate: f64,
        warnings: &mut Vec<String>,
    ) -> Self {
        let mut out = Self {
            name,
            id,
            cfg: cfg.clone(),
            effective_freq_hz: cfg.freq,
            harmonics: Vec::new(),
            composite: 1,
            chained: 1,
            notches: Vec::new(),
            skipped: 0,
        };
        if !cfg.enable {
            return out;
        }
        let composite: u32 = if cfg.opts & 1 != 0 {
            2
        } else if cfg.opts & 16 != 0 {
            3
        } else {
            1
        };
        let chained: u32 = if cfg.mode == 3 && (cfg.opts & 2) != 0 {
            let n = tracker.num_motors;
            if n.is_finite() && (1.0..=32.0).contains(&n) {
                n as u32
            } else {
                1
            }
        } else {
            1
        };
        out.composite = composite;
        out.chained = chained;
        let mut base_freq = cfg.freq;
        match cfg.mode {
            1 => {
                let throttle = tracker.throttle.max(0.0);
                let ratio = (throttle / cfg.ref_).sqrt();
                base_freq = cfg.freq * cfg.fm_rat.max(ratio);
            }
            2 => {
                base_freq = (tracker.rpm1 / 60.0).max(cfg.freq) * cfg.ref_;
            }
            3 => {
                base_freq = (tracker.esc_rpm / 60.0).max(cfg.freq) * cfg.ref_;
            }
            5 => {
                base_freq = (tracker.rpm2 / 60.0).max(cfg.freq) * cfg.ref_;
            }
            _ => {}
        }
        out.effective_freq_hz = base_freq;
        let nyquist_limit = sample_rate * 0.48;
        let mut skipped_nyq_harmonics: Vec<u32> = Vec::new();
        for nbit in 0..8u32 {
            if cfg.hmncs & (1 << nbit) == 0 {
                continue;
            }
            let fmul = f64::from(nbit + 1);
            out.harmonics.push(nbit + 1);
            let bandwidth_hz = cfg.bw * fmul;
            let mut harmonic_nyq_skipped = false;
            for _ in 0..chained {
                let bandwidth_limit = bandwidth_hz * 0.52;
                // 注意：notch_spread 在夹紧之前计算（与 filters.js 完全一致）。
                let notch_spread = bandwidth_hz / (32.0 * (base_freq * fmul));
                let center = (base_freq * fmul).max(bandwidth_limit).min(nyquist_limit);
                if composite != 2 {
                    if center < nyquist_limit {
                        push_notch(
                            &mut out,
                            sample_rate,
                            center,
                            bandwidth_hz / f64::from(composite),
                            cfg.att,
                        );
                    } else {
                        harmonic_nyq_skipped = true;
                    }
                }
                if composite > 1 {
                    let c1 = center * (1.0 - notch_spread);
                    if c1 < nyquist_limit {
                        push_notch(
                            &mut out,
                            sample_rate,
                            c1,
                            bandwidth_hz / f64::from(composite),
                            cfg.att,
                        );
                    } else {
                        harmonic_nyq_skipped = true;
                    }
                    let c2 = center * (1.0 + notch_spread);
                    if c2 < nyquist_limit {
                        push_notch(
                            &mut out,
                            sample_rate,
                            c2,
                            bandwidth_hz / f64::from(composite),
                            cfg.att,
                        );
                    } else {
                        harmonic_nyq_skipped = true;
                    }
                }
            }
            if harmonic_nyq_skipped {
                skipped_nyq_harmonics.push(nbit + 1);
            }
        }
        if !skipped_nyq_harmonics.is_empty() {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.notch_harmonics_nyquist_skipped",
                "name" => name,
                "harmonics" => skipped_nyq_harmonics
                    .iter()
                    .map(|h| h.to_string())
                    .collect::<Vec<_>>()
                    .join("/")
            ));
        }
        if out.skipped > 0 {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.notch_skipped_uninitialized",
                "name" => name,
                "count" => out.skipped
            ));
        }
        if base_freq <= 0.0 || !base_freq.is_finite() {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.notch_clamped_base_frequency_warning",
                "name" => name,
                "base_freq" => base_freq
            ));
        }
        if out.notches.is_empty() {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.notch_none_generated",
                "name" => name
            ));
        }
        out
    }

    fn eval(&self, z1: Cx, z2: Cx) -> Cx {
        if !self.cfg.enable {
            return Cx::one();
        }
        let mut h = Cx::one();
        for n in &self.notches {
            h = h.mul(n.eval(z1, z2));
        }
        h
    }

    fn details_json(&self) -> Value {
        let notches: Vec<Value> = self
            .notches
            .iter()
            .map(|n| {
                json!({
                    "center_hz": n.center_hz, "bandwidth_hz": n.bandwidth_hz,
                    "attenuation_db": n.attenuation_db, "q": n.q, "a": n.a,
                })
            })
            .collect();
        json!({
            "name": self.name, "id": self.id, "kind": "harmonic_notch",
            "enabled": self.cfg.enable, "has_notches": !self.notches.is_empty(),
            "frequency_hz": if self.cfg.enable { self.effective_freq_hz } else { self.cfg.freq },
            "configured_freq_hz": self.cfg.freq, "bandwidth_hz": self.cfg.bw,
            "attenuation_db": self.cfg.att, "mode": self.cfg.mode,
            "mode_name": mode_name(self.cfg.mode), "harmonics": self.harmonics,
            "opts": self.cfg.opts, "composite_notches": self.composite,
            "chained": self.chained, "notches": notches, "skipped_notches": self.skipped,
        })
    }
}

/// 陀螺滤波链：Notch 1 → Notch 2 → Gyro low pass（顺序同 get_filters）。
struct GyroBank {
    sample_rate: f64,
    notch1: BuiltNotch,
    notch2: BuiltNotch,
    lowpass: Biquad,
}

impl GyroBank {
    fn build(model: &Model, warnings: &mut Vec<String>) -> Self {
        let notch1 = BuiltNotch::build(
            "Notch 1",
            "notch1",
            &model.hntch,
            &model.tracker,
            model.sample_rate,
            warnings,
        );
        let notch2 = BuiltNotch::build(
            "Notch 2",
            "notch2",
            &model.hntc2,
            &model.tracker,
            model.sample_rate,
            warnings,
        );
        let lowpass = Biquad::new(model.sample_rate, model.gyro_filter);
        Self {
            sample_rate: model.sample_rate,
            notch1,
            notch2,
            lowpass,
        }
    }
    /// 在给定频率上求各滤波器与总响应。
    fn eval(&self, freqs: &[f64]) -> (Vec<Cx>, Vec<Cx>, Vec<Cx>, Vec<Cx>) {
        let mut h1 = Vec::with_capacity(freqs.len());
        let mut h2 = Vec::with_capacity(freqs.len());
        let mut hg = Vec::with_capacity(freqs.len());
        let mut ht = Vec::with_capacity(freqs.len());
        for &f in freqs {
            let (z1, z2) = z_powers(f, self.sample_rate);
            let a = self.notch1.eval(z1, z2);
            let b = self.notch2.eval(z1, z2);
            let c = self.lowpass.eval(z1, z2);
            h1.push(a);
            h2.push(b);
            hg.push(c);
            ht.push(a.mul(b).mul(c));
        }
        (h1, h2, hg, ht)
    }
}

// ---------------------------------------------------------------------------
// 频率网格
// ---------------------------------------------------------------------------

struct FreqGrid {
    freqs: Vec<f64>,
    mode: &'static str,
    step_hz: Option<f64>,
    max_hz: Option<f64>,
    nyquist_hz: f64,
    points_before_decimation: usize,
    decimated: bool,
}

impl FreqGrid {
    fn options_json(&self) -> Value {
        json!({
            "mode": self.mode, "step_hz": self.step_hz, "max_hz": self.max_hz,
            "nyquist_hz": self.nyquist_hz,
            "points_before_decimation": self.points_before_decimation,
            "points": self.freqs.len(), "decimated": self.decimated,
        })
    }
}

fn build_freqs(
    explicit: Option<&[f64]>,
    step: f64,
    max_hz: f64,
    nyquist_hz: f64,
    max_points: usize,
    what: &str,
) -> Result<FreqGrid, ToolError> {
    if let Some(list) = explicit {
        if list.is_empty() {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.freq_list_empty",
                "what" => what
            )));
        }
        if list.len() > max_points {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.freq_list_too_long",
                "what" => what,
                "count" => list.len(),
                "max_points" => max_points
            )));
        }
        for (i, &f) in list.iter().enumerate() {
            if !f.is_finite() || f <= 0.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.freq_point_invalid",
                    "what" => what,
                    "index" => i,
                    "value" => f
                )));
            }
            if f > nyquist_hz + 1e-9 {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.freq_point_above_nyquist",
                    "what" => what,
                    "index" => i,
                    "value" => f,
                    "nyquist" => nyquist_hz
                )));
            }
        }
        return Ok(FreqGrid {
            freqs: list.to_vec(),
            mode: "explicit",
            step_hz: None,
            max_hz: None,
            nyquist_hz,
            points_before_decimation: list.len(),
            decimated: false,
        });
    }
    if !step.is_finite() || step <= 0.0 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.freq_step_invalid",
            "what" => what,
            "value" => step
        )));
    }
    if !max_hz.is_finite() || max_hz <= 0.0 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.freq_max_invalid",
            "what" => what,
            "value" => max_hz
        )));
    }
    if max_hz > nyquist_hz + 1e-9 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.freq_max_above_nyquist",
            "what" => what,
            "value" => max_hz,
            "nyquist" => nyquist_hz
        )));
    }
    if step > max_hz + 1e-12 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.freq_step_exceeds_max",
            "what" => what,
            "step" => step,
            "max_hz" => max_hz
        )));
    }
    // 与 Array_Math.js 的 array_from_range 完全一致：len = floor((end-start)/step) + 1。
    let span = ((max_hz - step) / step).floor();
    if !span.is_finite() || span < 0.0 || span > 100_000_000.0 {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.freq_too_many_points",
            "what" => what,
            "step" => step,
            "max_hz" => max_hz
        )));
    }
    let n = span as usize + 1;
    let decimated = n > max_points;
    let m = n.min(max_points);
    let mut freqs = Vec::with_capacity(m);
    for j in 0..m {
        let idx = if decimated {
            ((j as f64) * ((n - 1) as f64) / ((m - 1) as f64)).round() as usize
        } else {
            j
        };
        // 网格值用 start + idx*step 直接计算（避免逐步累加的浮点漂移；与 JS 累加值差 <1e-12 Hz）。
        freqs.push(step + (idx as f64) * step);
    }
    Ok(FreqGrid {
        freqs,
        mode: "step",
        step_hz: Some(step),
        max_hz: Some(max_hz),
        nyquist_hz,
        points_before_decimation: n,
        decimated,
    })
}

// ---------------------------------------------------------------------------
// 序列（dB / 相位 / unwrap）
// ---------------------------------------------------------------------------

/// WebTools 的偏置相位 unwrap：>315° 减 360；< -45° 加 360。
fn unwrap_phase(phase: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(phase.len());
    let Some(&first) = phase.first() else {
        return out;
    };
    out.push(first);
    for i in 1..phase.len() {
        let mut diff = phase[i] - phase[i - 1];
        if diff > 315.0 {
            diff -= 360.0;
        } else if diff < -45.0 {
            diff += 360.0;
        }
        out.push(out[i - 1] + diff);
    }
    out
}

struct Series {
    mag_db: Vec<Option<f64>>,
    phase_deg: Vec<f64>,
    has_nonfinite: bool,
}

fn series_from_cx(hs: &[Cx], unwrap: bool) -> Series {
    let mut mag_db = Vec::with_capacity(hs.len());
    let mut has_nonfinite = false;
    for h in hs {
        let a = h.abs();
        if a.is_finite() && a > 0.0 {
            mag_db.push(Some(20.0 * a.log10()));
        } else {
            // WebTools 这里是 -Infinity（20*log10(0)）；JSON 无法表示 → null + 标记。
            mag_db.push(None);
            has_nonfinite = true;
        }
    }
    let raw: Vec<f64> = hs.iter().map(|h| h.arg_deg()).collect();
    let phase_deg = if unwrap { unwrap_phase(&raw) } else { raw };
    Series {
        mag_db,
        phase_deg,
        has_nonfinite,
    }
}

fn ser_f64_array(values: &[f64]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|v| if v.is_finite() { json!(v) } else { Value::Null })
            .collect(),
    )
}

fn ser_mag_array(values: &[Option<f64>]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|v| match v {
                Some(x) if x.is_finite() => json!(x),
                _ => Value::Null,
            })
            .collect(),
    )
}

fn series_obj(s: &Series) -> Value {
    json!({ "magnitude_db": ser_mag_array(&s.mag_db), "phase_deg": ser_f64_array(&s.phase_deg) })
}

// ---------------------------------------------------------------------------
// PID 频响
// ---------------------------------------------------------------------------

struct PidEval {
    total: Series,
    proportional: Series,
    integral: Series,
    derivative: Series,
    gyro_filters: Option<Series>,
}

fn eval_pid(
    model: &Model,
    axis: Axis,
    filtering: Filtering,
    bank: &GyroBank,
    freqs: &[f64],
    unwrap: bool,
) -> PidEval {
    let gains = model.gains(axis);
    let rate = model.loop_rate;
    let k_i = gains.i / rate;
    let k_d = gains.d * rate;
    let mut p_arr = Vec::with_capacity(freqs.len());
    let mut i_arr = Vec::with_capacity(freqs.len());
    let mut d_arr = Vec::with_capacity(freqs.len());
    let mut gyro_arr = Vec::with_capacity(freqs.len());
    for &f in freqs {
        let w = 2.0 * PI * f / rate;
        let z = Cx::new(w.cos(), w.sin());
        let z1 = Cx::new(z.re, -z.im);
        let e_trans = lpf1p_eval(rate, gains.flte, z1);
        let d_filter = lpf1p_eval(rate, gains.fltd, z1);
        let d_trans = e_trans.mul(d_filter);
        let z_less_one = z.sub(Cx::one());
        let i_comp = z.div(z_less_one).mul(e_trans);
        let one_less_z1 = Cx::one().sub(z1);
        let d_comp = one_less_z1.mul(d_trans);
        let p_c = e_trans.scale(gains.p);
        let i_c = i_comp.scale(k_i);
        let d_c = d_comp.scale(k_d);
        p_arr.push(p_c);
        i_arr.push(i_c);
        d_arr.push(d_c);
        if filtering == Filtering::Post {
            let (z1g, z2g) = z_powers(f, bank.sample_rate);
            gyro_arr.push(
                bank.notch1
                    .eval(z1g, z2g)
                    .mul(bank.notch2.eval(z1g, z2g))
                    .mul(bank.lowpass.eval(z1g, z2g)),
            );
        }
    }
    let mut total_h: Vec<Cx> = (0..freqs.len())
        .map(|i| p_arr[i].add(i_arr[i]).add(d_arr[i]))
        .collect();
    let gyro_filters = if filtering == Filtering::Post {
        for (i, h) in gyro_arr.iter().enumerate() {
            total_h[i] = total_h[i].mul(*h);
        }
        Some(series_from_cx(&gyro_arr, unwrap))
    } else {
        None
    };
    PidEval {
        total: series_from_cx(&total_h, unwrap),
        proportional: series_from_cx(&p_arr, unwrap),
        integral: series_from_cx(&i_arr, unwrap),
        derivative: series_from_cx(&d_arr, unwrap),
        gyro_filters,
    }
}

// ---------------------------------------------------------------------------
// 导出格式（与 WebTools Param_Helpers.js / filters.js 对齐）
// ---------------------------------------------------------------------------

/// 近似 JS Number.prototype.toPrecision(p) 的定点/科学计数格式。
fn js_to_precision(x: f64, p: usize) -> String {
    let p = p.max(1);
    if x == 0.0 {
        return format!("0.{}", "0".repeat(p.saturating_sub(1)));
    }
    let neg = x < 0.0;
    let ax = x.abs();
    let raw = format!("{:.*e}", p - 1, ax);
    let (mant, exp_str) = raw.split_once('e').unwrap_or((raw.as_str(), "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let mut digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    while digits.len() < p {
        digits.push('0');
    }
    digits.truncate(p);
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if exp < -6 || exp >= p as i32 {
        out.push(digits.as_bytes()[0] as char);
        let frac = digits[1..].trim_end_matches('0');
        if !frac.is_empty() {
            out.push('.');
            out.push_str(frac);
        }
        out.push('e');
        if exp >= 0 {
            out.push('+');
        } else {
            out.push('-');
        }
        out.push_str(&exp.abs().to_string());
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        out.push_str(&digits[..int_len.min(digits.len())]);
        let frac = if int_len < digits.len() {
            digits[int_len..].trim_end_matches('0')
        } else {
            ""
        };
        if !frac.is_empty() {
            out.push('.');
            out.push_str(frac);
        }
    } else {
        out.push_str("0.");
        for _ in 0..((-exp - 1) as usize) {
            out.push('0');
        }
        out.push_str(digits.trim_end_matches('0'));
    }
    out
}

/// 近似 JS Number.prototype.toString()（普通范围用 Rust 最短往返十进制；极大/极小用 e 记法）。
fn js_number_to_string(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let ax = x.abs();
    if ax >= 1e21 || ax < 1e-6 {
        let raw = format!("{ax:e}");
        let (mant, exp_str) = raw.split_once('e').unwrap_or((raw.as_str(), "0"));
        let exp: i32 = exp_str.parse().unwrap_or(0);
        let mut s = String::new();
        if x < 0.0 {
            s.push('-');
        }
        s.push_str(mant);
        s.push('e');
        if exp >= 0 {
            s.push('+');
        }
        s.push_str(&exp.to_string());
        s
    } else {
        format!("{x}")
    }
}

/// WebTools param_to_string：f32 往返的最短 7/8/9 位有效数字。
fn param_to_string(value: f64) -> String {
    let f32_val = value as f32;
    for figures in [7usize, 8, 9] {
        let s = js_to_precision(f64::from(f32_val), figures);
        if let Some(number_val) = s.parse::<f64>().ok().filter(|nv| (*nv as f32) == f32_val) {
            return js_number_to_string(number_val);
        }
    }
    js_number_to_string(value)
}

fn build_param_export(map: &BTreeMap<&'static str, f64>) -> (String, Vec<Value>) {
    let mut text = String::new();
    let mut list: Vec<Value> = Vec::new();
    for name in EXPORT_INPUT_ORDER.iter().chain(EXPORT_SELECT_ORDER.iter()) {
        let v = map.get(*name).copied().unwrap_or(0.0);
        let s = param_to_string(v);
        text.push_str(name);
        text.push(',');
        text.push_str(&s);
        text.push('\n');
        list.push(json!({ "name": name, "value": v }));
    }
    (text, list)
}

fn build_share_query(
    map: &BTreeMap<&'static str, f64>,
    axis: Axis,
    filtering: Filtering,
    unwrap_phase: bool,
    show_components: bool,
) -> (String, String) {
    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    pairs.push(("Scale", "Log".into()));
    pairs.push((
        "PhaseScale",
        if unwrap_phase { "unwrap" } else { "wrap" }.into(),
    ));
    pairs.push(("feq_scale", "Log".into()));
    pairs.push(("feq_unit", "Hz".into()));
    pairs.push(("ShowComponents", show_components.to_string()));
    for name in LINK_PARAM_ORDER {
        if *name == "SCHED_LOOP_RATE" {
            // PID 图选项紧挨在 SCHED_LOOP_RATE 之前（同 get_link 的 DOM 顺序）。
            pairs.push(("PID_Scale", "Log".into()));
            pairs.push((
                "PID_PhaseScale",
                if unwrap_phase { "unwrap" } else { "wrap" }.into(),
            ));
            pairs.push(("PID_feq_scale", "Log".into()));
            pairs.push(("PID_feq_unit", "Hz".into()));
            pairs.push((
                "filtering",
                if filtering == Filtering::Post {
                    "Post"
                } else {
                    "Pre"
                }
                .into(),
            ));
            pairs.push(("PID_ShowComponents", show_components.to_string()));
        }
        if *name == "INS_GYRO_FILTER" {
            pairs.push((
                "GyroSampleRate",
                js_number_to_string(map.get("GyroSampleRate").copied().unwrap_or(2000.0)),
            ));
        }
        let v = map.get(*name).copied().unwrap_or(0.0);
        pairs.push((name, js_number_to_string(v)));
    }
    let query = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let native = format!("{query}&axis={}", axis.as_str());
    (query, native)
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

fn is_known_ignored_top_key(key: &str) -> bool {
    KNOWN_IGNORED_TOP_KEYS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(key))
}

/// 计算 ArduPilot 陀螺低通/谐波陷波 Bode 与速率 PID 估计响应。
///
/// 可无日志：log 仅用于可选的“从当前打开的 DataFlash 日志取参数”（use_log_params 或
/// 未给任何显式参数时自动读取 log.params）。详细 schema 见模块头注释。
///
/// # Errors
///
/// - BadParams：选项/参数非法、来源冲突（params+param_text）、越界等；
/// - Cancelled：ctl.checkpoint() 检测到取消（长循环中周期检查）。
pub fn run(
    log: Option<&logparse::LogFile>,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(bad(i18n::tr!("be.lt_filter.common.params_must_be_object")));
    }
    let empty_map = Map::new();
    let obj = params.as_object().unwrap_or(&empty_map);
    ctl.checkpoint()?;
    ctl.report(&i18n::tr!("be.lt_filter.common.stage_parse"), 5.0);

    let mut map = default_params();
    let mut raw = RawOptions::default();
    let mut warnings: Vec<String> = Vec::new();
    let mut sources: Vec<&'static str> = Vec::new();

    // ---- 顶层来源字段类型检查 ----
    let nested_params: Option<&Map<String, Value>> = match obj.get("params") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m),
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.params_field_must_be_object"
            )));
        }
    };
    let param_text: Option<&str> = match obj.get("param_text") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.param_text_must_be_string"
            )));
        }
    };
    if nested_params.is_some() && param_text.is_some() {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.params_and_param_text_conflict"
        )));
    }
    let query: Option<&str> = match obj.get("query") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_filter.filter_tool.query_must_be_string"
            )));
        }
    };
    if let Some(v) = obj.get("use_log_params") {
        raw.use_log_params = Some(parse_bool_value(v, "use_log_params")?);
    }
    // 顶层平铺参数（大小写不敏感）。
    let mut flat_entries: Vec<(&'static str, f64)> = Vec::new();
    for (k, v) in obj {
        if let Some(canon) = canonical_param(k) {
            flat_entries.push((canon, parse_num_value(v, canon)?));
        }
    }
    let has_explicit_source = nested_params.is_some()
        || param_text.is_some()
        || query.is_some()
        || !flat_entries.is_empty();
    let use_log = match raw.use_log_params {
        Some(true) => {
            let Some(lf) = log else {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.use_log_params_no_open_log"
                )));
            };
            if lf.kind != logparse::FileKind::DataFlash {
                return Err(bad(i18n::tr!(
                    "be.lt_filter.filter_tool.use_log_params_requires_dataflash"
                )));
            }
            true
        }
        Some(false) => false,
        None => {
            log.is_some_and(|lf| lf.kind == logparse::FileKind::DataFlash) && !has_explicit_source
        }
    };

    // ---- 按层叠顺序应用 ----
    if let Some(lf) = log.filter(|_| use_log) {
        let n = apply_log_params(lf, &mut map);
        if n > 0 {
            sources.push("log");
        } else {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_tool.open_log_no_known_params"
            ));
        }
    }
    if let Some(q) = query {
        apply_query(q, &mut map, &mut raw)?;
        sources.push("query");
    }
    if let Some(text) = param_text {
        apply_param_text(text, &mut map, &mut warnings)?;
        sources.push("param_text");
    }
    if let Some(m) = nested_params {
        apply_params_object(m, &mut map, &mut warnings)?;
        sources.push("params");
    }
    if !flat_entries.is_empty() {
        for (name, v) in flat_entries {
            map.insert(name, v);
        }
        if !sources.contains(&"params") {
            sources.push("params");
        }
    }
    let from_log = sources.contains(&"log");

    // ---- 顶层选项（覆盖 query 中的同名项） ----
    let mut unknown_top: Vec<String> = Vec::new();
    for (k, v) in obj {
        if matches!(
            k.as_str(),
            "params" | "param_text" | "query" | "use_log_params"
        ) || canonical_param(k).is_some()
            || is_known_ignored_top_key(k)
        {
            continue;
        }
        match k.as_str() {
            "axis" => {
                let s = v.as_str().ok_or_else(|| {
                    bad(i18n::tr!("be.lt_filter.filter_tool.axis_must_be_string"))
                })?;
                raw.axis = Some(Axis::parse(s)?);
            }
            "filtering" => {
                let s = v.as_str().ok_or_else(|| {
                    bad(i18n::tr!(
                        "be.lt_filter.filter_tool.filtering_must_be_string"
                    ))
                })?;
                raw.filtering = Some(Filtering::parse(s)?);
            }
            "unwrap_phase" => raw.unwrap_phase = Some(parse_bool_value(v, "unwrap_phase")?),
            "show_components" => {
                raw.show_components = Some(parse_bool_value(v, "show_components")?)
            }
            "max_points" => raw.max_points = Some(parse_usize_value(v, "max_points")?),
            "freq_step_hz" => raw.freq_step_hz = Some(parse_num_value(v, "freq_step_hz")?),
            "freq_max_hz" => raw.freq_max_hz = Some(parse_num_value(v, "freq_max_hz")?),
            "pid_freq_step_hz" => {
                raw.pid_freq_step_hz = Some(parse_num_value(v, "pid_freq_step_hz")?)
            }
            "pid_freq_max_hz" => raw.pid_freq_max_hz = Some(parse_num_value(v, "pid_freq_max_hz")?),
            "freqs_hz" => raw.freqs_hz = Some(parse_freqs_value(v, "freqs_hz")?),
            "pid_freqs_hz" => raw.pid_freqs_hz = Some(parse_freqs_value(v, "pid_freqs_hz")?),
            other => unknown_top.push(other.to_string()),
        }
    }
    if !unknown_top.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.unknown_top_level_options",
            "options" => unknown_top.join(", ")
        ));
    }

    // ---- 校验并建模型 ----
    let model = Model::from_map(&map, &mut warnings)?;
    let axis = raw.axis.unwrap_or(Axis::Roll);
    let filtering = raw.filtering.unwrap_or(Filtering::Pre);
    let unwrap_phase = raw.unwrap_phase.unwrap_or(true);
    let show_components = raw.show_components.unwrap_or(false);
    let max_points = raw.max_points.unwrap_or(2000);
    if !(2..=2000).contains(&max_points) {
        return Err(bad(i18n::tr!(
            "be.lt_filter.filter_tool.max_points_out_of_range",
            "value" => max_points
        )));
    }

    ctl.checkpoint()?;
    let filter_grid = build_freqs(
        raw.freqs_hz.as_deref(),
        raw.freq_step_hz.unwrap_or(0.1),
        raw.freq_max_hz.unwrap_or(model.sample_rate * 0.5),
        model.sample_rate * 0.5,
        max_points,
        "freq_step_hz/freq_max_hz/freqs_hz",
    )?;
    let pid_grid = build_freqs(
        raw.pid_freqs_hz.as_deref(),
        raw.pid_freq_step_hz.unwrap_or(0.05),
        raw.pid_freq_max_hz.unwrap_or(model.loop_rate * 0.5),
        model.loop_rate * 0.5,
        max_points,
        "pid_freq_step_hz/pid_freq_max_hz/pid_freqs_hz",
    )?;

    // ---- 计算滤波频响 ----
    ctl.report(
        &i18n::tr!("be.lt_filter.filter_tool.stage_compute_gyro_filter_response"),
        30.0,
    );
    ctl.checkpoint()?;
    let bank = GyroBank::build(&model, &mut warnings);
    let (h1, h2, hg, ht) = bank.eval(&filter_grid.freqs);

    ctl.report(
        &i18n::tr!("be.lt_filter.filter_tool.stage_compute_pid_response"),
        65.0,
    );
    ctl.checkpoint()?;
    let pid = eval_pid(
        &model,
        axis,
        filtering,
        &bank,
        &pid_grid.freqs,
        unwrap_phase,
    );

    ctl.report(
        &i18n::tr!("be.lt_filter.filter_tool.stage_assemble_export"),
        90.0,
    );
    ctl.checkpoint()?;

    // ---- 序列化 ----
    let mut nonfinite_series: Vec<String> = Vec::new();
    let s1 = series_from_cx(&h1, unwrap_phase);
    let s2 = series_from_cx(&h2, unwrap_phase);
    let sg = series_from_cx(&hg, unwrap_phase);
    let st = series_from_cx(&ht, unwrap_phase);
    for (i, s) in [&s1, &s2, &sg].iter().enumerate() {
        if s.has_nonfinite {
            nonfinite_series.push(format!("filters[{i}].magnitude_db"));
        }
    }
    if st.has_nonfinite {
        nonfinite_series.push("combined.magnitude_db".into());
    }
    if pid.total.has_nonfinite {
        nonfinite_series.push("pid_response.magnitude_db".into());
    }
    for (key, s) in [
        ("proportional", &pid.proportional),
        ("integral", &pid.integral),
        ("derivative", &pid.derivative),
    ] {
        if s.has_nonfinite {
            nonfinite_series.push(format!("pid_response.components.{key}.magnitude_db"));
        }
    }
    if pid.gyro_filters.as_ref().is_some_and(|gs| gs.has_nonfinite) {
        nonfinite_series.push("pid_response.components.gyro_filters.magnitude_db".into());
    }
    if !nonfinite_series.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_tool.non_finite_series_warning",
            "series" => nonfinite_series.join(", ")
        ));
    }

    let freq_values = ser_f64_array(&filter_grid.freqs);
    let filt_json = |details: Value, s: &Series| -> Value {
        let mut obj = details.as_object().cloned().unwrap_or_default();
        obj.insert("freq_hz".into(), freq_values.clone());
        obj.insert("magnitude_db".into(), ser_mag_array(&s.mag_db));
        obj.insert("phase_deg".into(), ser_f64_array(&s.phase_deg));
        Value::Object(obj)
    };
    let filters = vec![
        filt_json(bank.notch1.details_json(), &s1),
        filt_json(bank.notch2.details_json(), &s2),
        filt_json(
            json!({
                "name": "Gyro low pass", "id": "gyro_lpf", "kind": "lowpass_biquad",
                "enabled": model.gyro_filter > 0.0, "cutoff_hz": model.gyro_filter,
                "order": 2, "sample_rate_hz": model.sample_rate,
            }),
            &sg,
        ),
    ];
    let combined = json!({
        "name": "Combined", "freq_hz": freq_values,
        "magnitude_db": ser_mag_array(&st.mag_db), "phase_deg": ser_f64_array(&st.phase_deg),
    });

    let gains = model.gains(axis);
    let pid_response = json!({
        "axis": axis.as_str(), "filtering": filtering.as_str(), "rate_hz": model.loop_rate,
        "freq_hz": ser_f64_array(&pid_grid.freqs),
        "magnitude_db": ser_mag_array(&pid.total.mag_db),
        "phase_deg": ser_f64_array(&pid.total.phase_deg),
        "components": {
            "proportional": series_obj(&pid.proportional),
            "integral": series_obj(&pid.integral),
            "derivative": series_obj(&pid.derivative),
            "gyro_filters": pid.gyro_filters.as_ref().map(series_obj),
        },
        "pid_params": { "P": gains.p, "I": gains.i, "D": gains.d, "FLTE": gains.flte, "FLTD": gains.fltd },
        "harmonic_notches_included": filtering == Filtering::Post,
    });

    // ---- 导出 ----
    let (param_text_out, export_params) = build_param_export(&map);
    let (share_query, native_share_query) =
        build_share_query(&map, axis, filtering, unwrap_phase, show_components);
    let native_share_hash = format!("#{native_share_query}");
    let export = json!({
        "param_file_name": "filter.param",
        "param_text": param_text_out,
        "params": export_params,
        "share_query": share_query,
        "native_share_query": native_share_query,
        "native_share_hash": native_share_hash,
    });

    // ---- inputs ----
    let mut inputs_params = Map::new();
    for name in PARAM_NAMES {
        let v = map.get(name).copied().unwrap_or(0.0);
        inputs_params.insert((*name).to_string(), json!(v));
    }
    let sources_out: Vec<&str> = if sources.is_empty() {
        vec!["defaults"]
    } else {
        sources
    };
    let inputs = json!({
        "sources": sources_out,
        "from_log": from_log,
        "sample_rate_hz": model.sample_rate,
        "params": inputs_params,
        "options": {
            "axis": axis.as_str(), "filtering": filtering.as_str(),
            "unwrap_phase": unwrap_phase, "show_components": show_components,
            "max_points": max_points,
            "use_log_params": raw.use_log_params.unwrap_or(false),
            "freq_grid": filter_grid.options_json(),
            "pid_freq_grid": pid_grid.options_json(),
        }
    });

    let result = json!({
        "schema": SCHEMA,
        "kind": "filter_tool",
        "inputs": inputs,
        "freq_hz": filter_grid.freqs,
        "filters": filters,
        "combined": combined,
        "pid_response": pid_response,
        "export": export,
        "nonfinite_series": nonfinite_series,
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_filter.common.stage_complete"), 100.0);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn run_json(params: Value) -> Value {
        let cancel = AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        run(None, &params, &mut ctl).expect("run should succeed")
    }

    fn run_err(params: Value) -> ToolError {
        let cancel = AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        run(None, &params, &mut ctl).expect_err("run should fail")
    }

    fn mags(out: &Value, pointer: &str) -> Vec<Option<f64>> {
        out.pointer(pointer)
            .unwrap_or_else(|| panic!("missing {pointer}"))
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64())
            .collect()
    }

    fn phases(out: &Value, pointer: &str) -> Vec<f64> {
        out.pointer(pointer)
            .unwrap_or_else(|| panic!("missing {pointer}"))
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().expect("finite phase"))
            .collect()
    }

    fn close(a: f64, b: f64, tol: f64, label: &str) {
        assert!(
            (a - b).abs() <= tol,
            "{label}: actual={a} expected={b} tol={tol}"
        );
    }

    /// 独立的二阶 Butterworth 双线性系数公式（filters.js DigitalBiquadFilter 的数学定义），
    /// 用于和实现里的 Biquad 结构体对拍。
    fn analytic_biquad(f: f64, sr: f64, cutoff: f64) -> (f64, f64) {
        let ohm = (PI * cutoff / sr).tan();
        let k = 2.0f64.sqrt() / 2.0; // cos(pi/4) = sqrt(2)/2
        let c = 1.0 + 2.0 * k * ohm + ohm * ohm;
        let b0 = ohm * ohm / c;
        let b1 = 2.0 * b0;
        let b2 = b0;
        let a1 = 2.0 * (ohm * ohm - 1.0) / c;
        let a2 = (1.0 - 2.0 * k * ohm + ohm * ohm) / c;
        let w = 2.0 * PI * f / sr;
        let (c1, s1) = (w.cos(), -w.sin());
        let c2 = c1 * c1 - s1 * s1; // z^-2
        let s2 = 2.0 * c1 * s1;
        let num_r = b0 + b1 * c1 + b2 * c2;
        let num_i = b1 * s1 + b2 * s2;
        let den_r = 1.0 + a1 * c1 + a2 * c2;
        let den_i = a1 * s1 + a2 * s2;
        let den = den_r * den_r + den_i * den_i;
        let hr = (num_r * den_r + num_i * den_i) / den;
        let hi = (num_i * den_r - num_r * den_i) / den;
        (
            20.0 * (hr * hr + hi * hi).sqrt().log10(),
            hi.atan2(hr).to_degrees(),
        )
    }

    #[test]
    fn defaults_match_upstream_html() {
        let m = default_params();
        assert_eq!(m.len(), PARAM_NAMES.len());
        assert_eq!(m["GyroSampleRate"], 2000.0);
        assert_eq!(m["INS_GYRO_FILTER"], 20.0);
        assert_eq!(m["INS_HNTCH_ENABLE"], 0.0);
        assert_eq!(m["Throttle"], 0.3);
        assert_eq!(m["NUM_MOTORS"], 1.0);
        assert_eq!(m["ESC_RPM"], 2500.0);
        assert_eq!(m["SCHED_LOOP_RATE"], 400.0);
        assert_eq!(m["ATC_RAT_RLL_P"], 0.135);
        assert_eq!(m["ATC_RAT_RLL_D"], 0.0036);
        assert_eq!(m["ATC_RAT_YAW_FLTE"], 2.5);
        assert_eq!(m["ATC_RAT_YAW_D"], 0.0);
        assert_eq!(PARAM_NAMES.len(), 41);
    }

    #[test]
    fn lowpass_matches_closed_form_and_is_decimated() {
        let out = run_json(json!({}));
        assert_eq!(out["schema"].as_u64(), Some(1));
        assert_eq!(out["kind"].as_str(), Some("filter_tool"));
        assert_eq!(out["inputs"]["sources"], json!(["defaults"]));
        let freqs: Vec<f64> = out["freq_hz"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(
            freqs.len(),
            2000,
            "default 10000 points should be decimated to 2000"
        );
        close(freqs[0], 0.1, 1e-12, "first frequency point");
        close(*freqs.last().unwrap(), 1000.0, 1e-9, "last frequency point");
        assert!(
            freqs.windows(2).all(|w| w[1] > w[0]),
            "frequencies must be strictly increasing"
        );
        assert_eq!(
            out["inputs"]["options"]["freq_grid"]["points_before_decimation"].as_u64(),
            Some(10000)
        );
        assert_eq!(
            out["inputs"]["options"]["freq_grid"]["decimated"].as_bool(),
            Some(true)
        );
        let filters = out["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0]["name"].as_str(), Some("Notch 1"));
        assert_eq!(filters[1]["name"].as_str(), Some("Notch 2"));
        assert_eq!(filters[2]["name"].as_str(), Some("Gyro low pass"));
        // 禁用的陷波器 = 显式直通
        for idx in [0usize, 1] {
            assert_eq!(filters[idx]["enabled"].as_bool(), Some(false));
            assert_eq!(filters[idx]["notches"].as_array().unwrap().len(), 0);
        }
        let notch_mags = mags(&out, "/filters/0/magnitude_db");
        let notch_phases = phases(&out, "/filters/0/phase_deg");
        assert!(notch_mags.iter().all(|x| x == &Some(0.0)));
        assert!(notch_phases.iter().all(|x| x.abs() < 1e-12));

        // 低通与独立写出的二阶 Butterworth 双线性公式对照（与 Biquad 实现互为对拍）
        let cutoff = 20.0;
        let sr = 2000.0;
        let test_f = [0.5, 2.0, 10.0, 20.0, 50.0, 200.0, 800.0];
        // 用 unwrap_phase:false 比较卷绕相位（WebTools 的偏置 unwrap 在 2 阶低通 10→20 Hz 跳变
        // 超过 45° 时会加 360°，这是上游有意行为，另有 unwrap_phase_follows_upstream_bias 测试）。
        let single = run_json(json!({
            "INS_GYRO_FILTER": cutoff,
            "freqs_hz": test_f,
            "pid_freqs_hz": [1.0],
            "unwrap_phase": false,
        }));
        let gm = mags(&single, "/filters/2/magnitude_db");
        let gp = phases(&single, "/filters/2/phase_deg");
        for (i, &f) in test_f.iter().enumerate() {
            let (edb, eph) = analytic_biquad(f, sr, cutoff);
            close(gm[i].unwrap(), edb, 1e-9, &format!("LPF {f} Hz dB"));
            close(gp[i], eph, 1e-9, &format!("LPF {f} Hz phase"));
        }
        // 20 Hz 截止处约为 -3 dB（离散化略偏）
        let at_cut = mags(&single, "/filters/2/magnitude_db")[3].unwrap();
        assert!(
            (at_cut - (-3.0)).abs() < 0.05,
            "should be about -3 dB at cutoff, actual {at_cut}"
        );
        // 直通截止(0) = 0 dB / 0°
        let bypass = run_json(
            json!({ "INS_GYRO_FILTER": 0.0, "freqs_hz": [10.0, 100.0], "pid_freqs_hz": [1.0] }),
        );
        assert_eq!(bypass["filters"][2]["enabled"].as_bool(), Some(false));
        assert!(
            mags(&bypass, "/combined/magnitude_db")
                .iter()
                .all(|x| x.unwrap().abs() < 1e-12)
        );
    }

    #[test]
    fn lowpass_at_nyquist_is_null_and_flagged() {
        let out = run_json(json!({ "freqs_hz": [999.0, 1000.0], "pid_freqs_hz": [1.0] }));
        let m = mags(&out, "/filters/2/magnitude_db");
        assert!(
            m[0].unwrap() < -100.0,
            "already deeply attenuated at 999 Hz: {:?}",
            m[0]
        );
        assert_eq!(
            m[1], None,
            "the second-order low-pass has an exact zero at Nyquist -> -Infinity -> null"
        );
        assert_eq!(mags(&out, "/combined/magnitude_db")[1], None);
        let nf = out["nonfinite_series"].as_array().unwrap();
        assert!(
            nf.iter()
                .any(|v| v.as_str() == Some("filters[2].magnitude_db"))
        );
        assert!(
            nf.iter()
                .any(|v| v.as_str() == Some("combined.magnitude_db"))
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("null"))
        );
        // 不应出现 NaN 字符串或非字符串数字
        let text = serde_json::to_string(&out).unwrap();
        assert!(!text.contains("NaN"), "JSON must not contain NaN");
        assert!(
            serde_json::from_str::<Value>(&text).is_ok(),
            "output must be valid JSON (no Infinity literals)"
        );
    }

    #[test]
    fn unwrap_phase_follows_upstream_bias() {
        assert_eq!(
            unwrap_phase(&[170.0, -170.0, -160.0]),
            vec![170.0, 190.0, 200.0]
        );
        assert_eq!(unwrap_phase(&[-170.0, 170.0]), vec![-170.0, -190.0]);
        assert_eq!(
            unwrap_phase(&[-179.0, 179.0, 178.0]),
            vec![-179.0, -181.0, -182.0]
        );
        assert_eq!(
            unwrap_phase(&[-30.0, 20.0]),
            vec![-30.0, 20.0],
            "jumps smaller than 45 deg are not unwrapped"
        );
        assert!(unwrap_phase(&[]).is_empty());
        // 卷绕 vs 展开：差值应为 360 的整数倍，且卷绕值落在 [-180,180]。
        let params = json!({
            "params": { "INS_GYRO_FILTER": 40.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0,
                "INS_HNTCH_HMNCS": 3.0 },
            "freq_step_hz": 0.5, "pid_freq_step_hz": 5.0,
        });
        let wrapped = run_json({
            let mut p = params.clone();
            p["unwrap_phase"] = json!(false);
            p
        });
        let unwrapped = run_json(params);
        let w = phases(&wrapped, "/combined/phase_deg");
        let u = phases(&unwrapped, "/combined/phase_deg");
        assert!(w.iter().all(|x| (-180.0..=180.0).contains(x)));
        assert!(
            u.iter().any(|x| x.abs() > 180.0),
            "unwrapped phases should contain points outside +-180 deg"
        );
        for (i, (&a, &b)) in w.iter().zip(u.iter()).enumerate() {
            let turns = ((b - a) / 360.0).round();
            close(
                a + turns * 360.0,
                b,
                1e-9,
                &format!("phase[{i}] unwrap difference should be an integer multiple of 360"),
            );
        }
    }

    #[test]
    fn single_notch_depth_and_coefficients() {
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0,
                "INS_HNTCH_HMNCS": 1.0 },
            "freqs_hz": [40.0, 80.0, 120.0], "pid_freqs_hz": [1.0],
        }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["enabled"].as_bool(), Some(true));
        assert_eq!(f1["has_notches"].as_bool(), Some(true));
        assert_eq!(f1["frequency_hz"].as_f64(), Some(80.0));
        assert_eq!(f1["mode_name"].as_str(), Some("fixed"));
        assert_eq!(f1["harmonics"], json!([1]));
        assert_eq!(f1["composite_notches"].as_u64(), Some(1));
        assert_eq!(f1["chained"].as_u64(), Some(1));
        let notch = &f1["notches"][0];
        close(notch["center_hz"].as_f64().unwrap(), 80.0, 1e-12, "center");
        close(notch["bandwidth_hz"].as_f64().unwrap(), 20.0, 1e-12, "bw");
        close(
            notch["attenuation_db"].as_f64().unwrap(),
            40.0,
            1e-12,
            "att",
        );
        let octaves = (80.0f64 / 70.0).log2() * 2.0;
        let exp_q = 2f64.powf(octaves).sqrt() / (2f64.powf(octaves) - 1.0);
        close(notch["q"].as_f64().unwrap(), exp_q, 1e-12, "Q");
        close(notch["a"].as_f64().unwrap(), 0.1, 1e-12, "A=10^(-ATT/40)");
        let m = mags(&out, "/filters/0/magnitude_db");
        let p = phases(&out, "/filters/0/phase_deg");
        close(m[1].unwrap(), -40.0, 1e-9, "center is -ATT dB");
        close(p[1], 0.0, 1e-9, "center phase is 0");
        assert!(m[0].unwrap() > -40.0 && m[2].unwrap() > -40.0);
        // 数字域陷波在 Hz 轴上并不严格对称（频率畸变）：40 Hz 处 -0.13 dB、120 Hz 处 -0.41 dB，
        // 均浅于中心；这里只要求两侧都明显浅于 -ATT 且相等性不做断言（期望值由黄金曲线覆盖）。
        assert!(m[0].unwrap() > -1.0 && m[2].unwrap() > -1.0);
    }

    #[test]
    fn notch_clamped_skipped_and_harmonic_limits() {
        // FREQ=0 → WebTools 把中心夹到 0.52*BW = 10.4 Hz 并生成（有效）陷波器。
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 0.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0,
                "INS_HNTCH_HMNCS": 1.0 },
            "freqs_hz": [10.4], "pid_freqs_hz": [1.0],
        }));
        let f1 = &out["filters"][0];
        close(
            f1["notches"][0]["center_hz"].as_f64().unwrap(),
            10.4,
            1e-12,
            "clamp 0.52*BW",
        );
        assert_eq!(f1["skipped_notches"].as_u64(), Some(0));
        close(
            mags(&out, "/filters/0/magnitude_db")[0].unwrap(),
            -40.0,
            1e-9,
            "clamped center is still -ATT dB",
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("0.52"))
        );

        // 中心 10 Hz、BW 40 Hz：夹紧到 0.52*40 = 20.8 Hz，仍高于 BW/2=20 → 正常初始化（不是直通）。
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 10.0, "INS_HNTCH_BW": 40.0, "INS_HNTCH_ATT": 40.0,
                "INS_HNTCH_HMNCS": 1.0 },
            "freqs_hz": [20.8], "pid_freqs_hz": [1.0],
        }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["skipped_notches"].as_u64(), Some(0));
        assert_eq!(f1["notches"].as_array().unwrap().len(), 1);
        close(
            f1["notches"][0]["center_hz"].as_f64().unwrap(),
            20.8,
            1e-12,
            "BW lower-bound clamp",
        );
        close(
            mags(&out, "/filters/0/magnitude_db")[0].unwrap(),
            -40.0,
            1e-9,
            "center depth after clamping",
        );

        // FREQ=0 + OPTS bit0（双陷波）：notch_spread 在夹紧前按 center=0 算得 Infinity →
        // 两个子陷波中心为 -Inf / +Inf → 均未初始化/越界，全部直通；skipped=1 并告警。
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 0.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0,
                "INS_HNTCH_HMNCS": 1.0, "INS_HNTCH_OPTS": 1.0 },
            "freqs_hz": [10.4], "pid_freqs_hz": [1.0],
        }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["composite_notches"].as_u64(), Some(2));
        assert_eq!(f1["notches"].as_array().unwrap().len(), 0);
        assert_eq!(f1["skipped_notches"].as_u64(), Some(1));
        assert!(
            mags(&out, "/filters/0/magnitude_db")
                .iter()
                .all(|x| x.unwrap().abs() < 1e-12)
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("WebTools"))
        );

        // 高频谐波达到 0.48*sr 上限：采样 1000 Hz → 上限 480 Hz；中心 300 Hz 的 2 次谐波 600 Hz 被跳过。
        let out = run_json(json!({
            "params": { "GyroSampleRate": 1000.0, "INS_GYRO_FILTER": 0.0,
                "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 300.0,
                "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 30.0,
                "INS_HNTCH_HMNCS": 3.0 },
            "freqs_hz": [300.0, 450.0], "pid_freqs_hz": [1.0],
        }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["harmonics"], json!([1, 2]));
        assert_eq!(f1["notches"].as_array().unwrap().len(), 1);
        close(
            f1["notches"][0]["center_hz"].as_f64().unwrap(),
            300.0,
            1e-12,
            "only the fundamental notch is generated",
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("Nyquist"))
        );
    }

    #[test]
    fn composite_and_opt_precedence() {
        let base = json!({ "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
            "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0,
            "INS_HNTCH_HMNCS": 1.0 });
        // OPTS bit0 → double notch: 2 个 notches，每个 BW/2=10，中心 80*(1±20/(32*80))
        let mut p = base.clone();
        p["INS_HNTCH_OPTS"] = json!(1);
        let out = run_json(json!({ "params": p, "freqs_hz": [80.0], "pid_freqs_hz": [1.0] }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["composite_notches"].as_u64(), Some(2));
        let ns = f1["notches"].as_array().unwrap();
        assert_eq!(ns.len(), 2);
        let spread = 20.0 / (32.0 * 80.0);
        close(
            ns[0]["center_hz"].as_f64().unwrap(),
            80.0 * (1.0 - spread),
            1e-12,
            "double - (matches the filters.js loop order)",
        );
        close(
            ns[1]["center_hz"].as_f64().unwrap(),
            80.0 * (1.0 + spread),
            1e-12,
            "double +",
        );
        for n in ns {
            close(
                n["bandwidth_hz"].as_f64().unwrap(),
                10.0,
                1e-12,
                "double BW/2",
            );
        }
        // OPTS bit4 → triple notch: 3 个 notches，每个 BW/3
        let mut p = base.clone();
        p["INS_HNTCH_OPTS"] = json!(16);
        let out = run_json(json!({ "params": p, "freqs_hz": [80.0], "pid_freqs_hz": [1.0] }));
        let f1 = &out["filters"][0];
        assert_eq!(f1["composite_notches"].as_u64(), Some(3));
        let ns = f1["notches"].as_array().unwrap();
        assert_eq!(ns.len(), 3);
        close(
            ns[0]["center_hz"].as_f64().unwrap(),
            80.0,
            1e-12,
            "triple center",
        );
        for n in ns {
            close(
                n["bandwidth_hz"].as_f64().unwrap(),
                20.0 / 3.0,
                1e-12,
                "triple BW/3",
            );
        }
        // bit0 优先于 bit4（同 WebTools）并给 warning
        let mut p = base.clone();
        p["INS_HNTCH_OPTS"] = json!(17);
        let out = run_json(json!({ "params": p, "freqs_hz": [80.0], "pid_freqs_hz": [1.0] }));
        assert_eq!(out["filters"][0]["composite_notches"].as_u64(), Some(2));
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("Double notch"))
        );
    }

    #[test]
    fn tracking_modes_and_chained_notches() {
        let tuning = json!({ "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_BW": 20.0,
            "INS_HNTCH_ATT": 30.0, "INS_HNTCH_HMNCS": 1.0 });
        // MODE 1 Throttle: 70 * max(FM_RAT, sqrt(0.55/0.3))
        let mut p = tuning.clone();
        p["INS_HNTCH_MODE"] = json!(1);
        p["INS_HNTCH_FREQ"] = json!(70.0);
        p["INS_HNTCH_REF"] = json!(0.3);
        p["INS_HNTCH_FM_RAT"] = json!(1.0);
        p["Throttle"] = json!(0.55);
        let exp_f = 70.0 * (0.55f64 / 0.3).sqrt();
        let out =
            run_json(json!({ "params": p.clone(), "freqs_hz": [exp_f], "pid_freqs_hz": [1.0] }));
        close(
            out["filters"][0]["frequency_hz"].as_f64().unwrap(),
            exp_f,
            1e-12,
            "throttle effective frequency",
        );
        close(
            mags(&out, "/filters/0/magnitude_db")[0].unwrap(),
            -30.0,
            1e-9,
            "throttle tracking center depth",
        );
        assert_eq!(out["filters"][0]["mode_name"].as_str(), Some("throttle"));
        // FM_RAT 更大时取 FM_RAT
        p["INS_HNTCH_FM_RAT"] = json!(2.0);
        let out = run_json(json!({ "params": p, "freqs_hz": [140.0], "pid_freqs_hz": [1.0] }));
        close(
            out["filters"][0]["frequency_hz"].as_f64().unwrap(),
            140.0,
            1e-12,
            "FM_RAT lower bound",
        );
        // MODE 2 RPM1: max(RPM1/60, FREQ)*REF = max(120, 100)*1 = 120
        let mut p = tuning.clone();
        p["INS_HNTCH_MODE"] = json!(2);
        p["INS_HNTCH_FREQ"] = json!(100.0);
        p["INS_HNTCH_REF"] = json!(1.0);
        p["RPM1"] = json!(7200.0);
        let out = run_json(json!({ "params": p, "freqs_hz": [120.0], "pid_freqs_hz": [1.0] }));
        close(
            out["filters"][0]["frequency_hz"].as_f64().unwrap(),
            120.0,
            1e-12,
            "RPM1 effective frequency",
        );
        close(
            mags(&out, "/filters/0/magnitude_db")[0].unwrap(),
            -30.0,
            1e-9,
            "RPM1 center depth",
        );
        // MODE 5 RPM2: max(RPM2/60, FREQ)*REF = max(60, 80)*2 = 160
        let mut p = tuning.clone();
        p["INS_HNTCH_MODE"] = json!(5);
        p["INS_HNTCH_FREQ"] = json!(80.0);
        p["INS_HNTCH_REF"] = json!(2.0);
        p["RPM2"] = json!(3600.0);
        let out = run_json(json!({ "params": p, "freqs_hz": [160.0], "pid_freqs_hz": [1.0] }));
        close(
            out["filters"][0]["frequency_hz"].as_f64().unwrap(),
            160.0,
            1e-12,
            "RPM2 effective frequency",
        );
        close(
            mags(&out, "/filters/0/magnitude_db")[0].unwrap(),
            -30.0,
            1e-9,
            "RPM2 center depth",
        );
        // MODE 3 ESC + OPTS bit1 链式：ESC_RPM=3600 → 60 Hz 基频；HMNCS=5 → 1x,3x；NUM_MOTORS=4 → 8 个 notch
        let mut p = tuning.clone();
        p["INS_HNTCH_MODE"] = json!(3);
        p["INS_HNTCH_FREQ"] = json!(50.0);
        p["INS_HNTCH_REF"] = json!(1.0);
        p["INS_HNTCH_OPTS"] = json!(2);
        p["INS_HNTCH_HMNCS"] = json!(5);
        p["ESC_RPM"] = json!(3600.0);
        p["NUM_MOTORS"] = json!(4);
        let out = run_json(json!({ "params": p, "freqs_hz": [60.0], "pid_freqs_hz": [1.0] }));
        let f1 = &out["filters"][0];
        close(
            f1["frequency_hz"].as_f64().unwrap(),
            60.0,
            1e-12,
            "ESC fundamental frequency",
        );
        assert_eq!(f1["chained"].as_u64(), Some(4));
        assert_eq!(f1["harmonics"], json!([1, 3]));
        let ns = f1["notches"].as_array().unwrap();
        assert_eq!(ns.len(), 8);
        for (i, n) in ns.iter().enumerate() {
            let exp_center = if i < 4 { 60.0 } else { 180.0 };
            close(
                n["center_hz"].as_f64().unwrap(),
                exp_center,
                1e-12,
                "ESC chained center",
            );
            close(
                n["bandwidth_hz"].as_f64().unwrap(),
                if i < 4 { 20.0 } else { 60.0 },
                1e-12,
                "ESC chained bandwidth = BW*fmul",
            );
        }
        // 4 个相同滤波器的乘积在中心处为 (-30 dB)*4 = -120 dB（单谐波 60 Hz 附近 3 次谐波影响很小）
        let m60 = mags(&out, "/filters/0/magnitude_db")[0].unwrap();
        assert!(
            m60 < -118.0 && m60 > -122.0,
            "4x chained center attenuation should be about -120 dB, actual {m60}"
        );
    }

    #[test]
    fn pid_analytic_and_zero_gain_components() {
        // P only: gain = P（常数），相位 0
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "ATC_RAT_RLL_P": 0.2, "ATC_RAT_RLL_I": 0.0,
                "ATC_RAT_RLL_D": 0.0, "ATC_RAT_RLL_FLTE": 0.0, "ATC_RAT_RLL_FLTD": 0.0 },
            "freqs_hz": [1.0], "pid_freqs_hz": [1.0, 10.0, 100.0],
        }));
        let pm = mags(&out, "/pid_response/components/proportional/magnitude_db");
        let pp = phases(&out, "/pid_response/components/proportional/phase_deg");
        for i in 0..3 {
            close(pm[i].unwrap(), 20.0 * 0.2f64.log10(), 1e-12, "P gain");
            close(pp[i], 0.0, 1e-12, "P phase");
        }
        let total = mags(&out, "/pid_response/magnitude_db");
        for i in 0..3 {
            close(total[i].unwrap(), pm[i].unwrap(), 1e-12, "P-only total");
        }
        // I=0、D=0 的分量 → -Infinity dB → null，并标记 nonfinite_series。
        assert!(
            mags(&out, "/pid_response/components/integral/magnitude_db")
                .iter()
                .all(|x| x.is_none())
        );
        assert!(
            mags(&out, "/pid_response/components/derivative/magnitude_db")
                .iter()
                .all(|x| x.is_none())
        );
        let nf: Vec<&str> = out["nonfinite_series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(nf.contains(&"pid_response.components.integral.magnitude_db"));
        assert!(nf.contains(&"pid_response.components.derivative.magnitude_db"));
        assert!(!nf.contains(&"pid_response.magnitude_db"));
        // I only：低频率积分器 ≈ I/(2πf)，相位 ≈ -90° + (π f / rate)（离散 z/(z-1) 的半步进）
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "ATC_RAT_RLL_P": 0.0, "ATC_RAT_RLL_I": 0.1,
                "ATC_RAT_RLL_D": 0.0, "ATC_RAT_RLL_FLTE": 0.0, "ATC_RAT_RLL_FLTD": 0.0 },
            "freqs_hz": [1.0], "pid_freqs_hz": [0.1, 1.0],
        }));
        let im = mags(&out, "/pid_response/components/integral/magnitude_db");
        let ip = phases(&out, "/pid_response/components/integral/phase_deg");
        let rate = 400.0;
        close(
            im[0].unwrap(),
            20.0 * (0.1 / (2.0 * PI * 0.1)).log10(),
            1e-3,
            "I low-frequency gain at 0.1 Hz",
        );
        close(
            ip[0],
            -90.0 + (PI * 0.1 / rate).to_degrees(),
            1e-3,
            "I phase at 0.1 Hz",
        );
        close(
            im[1].unwrap(),
            20.0 * (0.1 / (2.0 * PI * 1.0)).log10(),
            2e-3,
            "I low-frequency gain at 1 Hz",
        );
        close(
            ip[1],
            -90.0 + (PI * 1.0 / rate).to_degrees(),
            1e-2,
            "I phase at 1 Hz",
        );
        // D only (FLTE=FLTD=0)：高频微分 ≈ D*2πf，相位 ≈ +90° - πf/rate
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "ATC_RAT_RLL_P": 0.0, "ATC_RAT_RLL_I": 0.0,
                "ATC_RAT_RLL_D": 0.01, "ATC_RAT_RLL_FLTE": 0.0, "ATC_RAT_RLL_FLTD": 0.0 },
            "freqs_hz": [1.0], "pid_freqs_hz": [1.0],
        }));
        let dm = mags(&out, "/pid_response/components/derivative/magnitude_db");
        let dp = phases(&out, "/pid_response/components/derivative/phase_deg");
        close(
            dm[0].unwrap(),
            20.0 * (0.01 * 2.0 * PI * 1.0).log10(),
            0.01,
            "D low-frequency gain at 1 Hz",
        );
        close(
            dp[0],
            90.0 - (PI * 1.0 / rate).to_degrees(),
            0.05,
            "D phase at 1 Hz",
        );
    }

    #[test]
    fn pid_axes_filtering_and_flte_fltd() {
        let p = json!({
            "params": {
                "GyroSampleRate": 2000.0, "INS_GYRO_FILTER": 40.0,
                "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 80.0,
                "INS_HNTCH_BW": 20.0, "INS_HNTCH_ATT": 40.0, "INS_HNTCH_HMNCS": 1.0,
                "ATC_RAT_RLL_P": 0.135, "ATC_RAT_RLL_I": 0.135, "ATC_RAT_RLL_D": 0.0036,
                "ATC_RAT_RLL_FLTE": 0.0, "ATC_RAT_RLL_FLTD": 20.0,
                "ATC_RAT_PIT_P": 0.2, "ATC_RAT_PIT_I": 0.1, "ATC_RAT_PIT_D": 0.005,
                "ATC_RAT_PIT_FLTE": 5.0, "ATC_RAT_PIT_FLTD": 15.0,
                "ATC_RAT_YAW_P": 0.09, "ATC_RAT_YAW_I": 0.009, "ATC_RAT_YAW_D": 0.0,
                "ATC_RAT_YAW_FLTE": 2.5, "ATC_RAT_YAW_FLTD": 0.0,
            },
            "freqs_hz": [80.0], "pid_freqs_hz": [0.5, 10.0, 80.0],
        });
        let roll_pre = run_json(p.clone());
        assert_eq!(roll_pre["pid_response"]["axis"].as_str(), Some("roll"));
        assert_eq!(roll_pre["pid_response"]["filtering"].as_str(), Some("pre"));
        assert!(roll_pre["pid_response"]["components"]["gyro_filters"].is_null());
        assert_eq!(
            roll_pre["pid_response"]["pid_params"]["P"].as_f64(),
            Some(0.135)
        );
        // pre：合并不含陀螺滤波；在 80 Hz 处 P 分量无衰减（FLTE=0）
        close(
            mags(
                &roll_pre,
                "/pid_response/components/proportional/magnitude_db",
            )[2]
            .unwrap(),
            20.0 * 0.135f64.log10(),
            1e-9,
            "roll P has no FLTE filtering at 80 Hz",
        );
        // post：合并在 80 Hz 处 = PID * 陀螺滤波；gyro_filters 非 null 且等于陀螺滤波在 80Hz 的响应
        let mut pp = p.clone();
        pp["filtering"] = json!("post");
        let roll_post = run_json(pp.clone());
        assert_eq!(
            roll_post["pid_response"]["filtering"].as_str(),
            Some("post")
        );
        let g = &roll_post["pid_response"]["components"]["gyro_filters"];
        assert!(g.is_object());
        let gdb = g["magnitude_db"][2].as_f64().unwrap();
        // 与滤波 Bode 在同一频率上的组合响应一致（freqs_hz 均为 [80.0]）
        let bode = roll_post["combined"]["magnitude_db"][0].as_f64().unwrap();
        close(
            gdb,
            bode,
            1e-9,
            "PID post gyro_filters should equal the combined Bode response",
        );
        let pre_total = mags(&roll_pre, "/pid_response/magnitude_db")[2].unwrap();
        let post_total = mags(&roll_post, "/pid_response/magnitude_db")[2].unwrap();
        close(
            post_total,
            pre_total + gdb,
            1e-9,
            "post total = pre dB + gyro dB",
        );
        // 非 roll 轴的 P/I/D 参数应从对应 ATC_RAT_* 读取；Pitch FLTE=5 使 P 分量在 80Hz 衰减。
        let mut pitch = p.clone();
        pitch["axis"] = json!("pitch");
        let pitch_out = run_json(pitch);
        assert_eq!(pitch_out["pid_response"]["axis"].as_str(), Some("pitch"));
        let ppdb = mags(
            &pitch_out,
            "/pid_response/components/proportional/magnitude_db",
        )[2]
        .unwrap();
        assert!(
            ppdb < 20.0 * 0.2f64.log10() - 10.0,
            "pitch FLTE=5 Hz should attenuate significantly at 80 Hz: {ppdb}"
        );
        close(
            pitch_out["pid_response"]["pid_params"]["P"]
                .as_f64()
                .unwrap(),
            0.2,
            1e-12,
            "pitch P",
        );
        close(
            pitch_out["pid_response"]["pid_params"]["FLTE"]
                .as_f64()
                .unwrap(),
            5.0,
            1e-12,
            "pitch FLTE",
        );
        // Yaw 默认 D=0 → derivative 全 null 且被标记。
        let mut yaw = p;
        yaw["axis"] = json!("yaw");
        let yaw_out = run_json(yaw);
        assert!(
            mags(&yaw_out, "/pid_response/components/derivative/magnitude_db")
                .iter()
                .all(|x| x.is_none())
        );
        assert!(
            yaw_out["nonfinite_series"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("pid_response.components.derivative.magnitude_db"))
        );
        assert!(
            mags(&yaw_out, "/pid_response/magnitude_db")
                .iter()
                .all(|x| x.is_some())
        );
    }

    #[test]
    fn explicit_freqs_and_max_points() {
        let out = run_json(json!({ "freqs_hz": [10.0, 5.0, 20.0], "pid_freqs_hz": [2.0, 1.0] }));
        assert_eq!(
            out["freq_hz"],
            json!([10.0, 5.0, 20.0]),
            "explicit frequencies keep their given order and are not decimated"
        );
        assert_eq!(out["pid_response"]["freq_hz"], json!([2.0, 1.0]));
        assert_eq!(
            out["inputs"]["options"]["freq_grid"]["mode"].as_str(),
            Some("explicit")
        );
        assert_eq!(
            out["inputs"]["options"]["freq_grid"]["decimated"].as_bool(),
            Some(false)
        );
        let maxed = run_json(json!({ "max_points": 100 }));
        let freqs = as_f64(&maxed, "/freq_hz");
        assert_eq!(freqs.len(), 100);
        close(freqs[0], 0.1, 1e-12, "max_points=100 first point");
        close(
            *freqs.last().unwrap(),
            1000.0,
            1e-9,
            "max_points=100 last point",
        );
        let pf = as_f64(&maxed, "/pid_response/freq_hz");
        assert_eq!(pf.len(), 100);
        close(
            *pf.last().unwrap(),
            199.95,
            1e-9,
            "PID max_points=100 last point",
        );
        // 超过 2000 的显式频率列表被拒绝
        let err = run_err(json!({ "freqs_hz": vec![1.0; 2001] }));
        assert!(matches!(err, ToolError::BadParams(_)));
    }

    fn as_f64(out: &Value, pointer: &str) -> Vec<f64> {
        out.pointer(pointer)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    }

    #[test]
    fn param_text_export_format_matches_js_helpers() {
        // 与 WebTools Param_Helpers.js 的 param_to_string 对拍（由 node 实测的期望值）。
        let cases: &[(f64, &str)] = &[
            (20.0, "20"),
            (40.0, "40"),
            (0.0, "0"),
            (1.0, "1"),
            (0.135, "0.135"),
            (0.0036, "0.0036"),
            (0.15, "0.15"),
            (2.5, "2.5"),
            (0.09, "0.09"),
            (0.009, "0.009"),
            (0.3, "0.3"),
            (0.55, "0.55"),
            (80.0, "80"),
        ];
        for (v, s) in cases {
            assert_eq!(param_to_string(*v), *s, "param_to_string({v})");
            assert_eq!(param_to_string(*v).parse::<f32>().unwrap(), *v as f32);
        }
        assert_eq!(js_number_to_string(1e-7), "1e-7");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(0.0), "0");
        // 7 位有效数字不能 f32 往返时退到 8/9 位（取一个需要 9 位的 f32 值）
        let tricky = f64::from(1.0000001f32);
        let s = param_to_string(tricky);
        assert_eq!(s.parse::<f32>().unwrap(), tricky as f32);
        // 导出结构：19 行 INS_*，顺序与 WebTools 一致（inputs 先、ENABLE/MODE 的 select 后）。
        let out = run_json(
            json!({ "params": { "INS_GYRO_FILTER": 40.0, "INS_HNTCH_ENABLE": 1.0,
            "INS_HNTCH_MODE": 0.0, "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0,
            "INS_HNTCH_ATT": 40.0, "INS_HNTCH_REF": 1.0, "INS_HNTCH_FM_RAT": 1.0,
            "INS_HNTCH_HMNCS": 3.0, "INS_HNTCH_OPTS": 0.0 } }),
        );
        let text = out["export"]["param_text"].as_str().unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 19);
        let names: Vec<&str> = lines.iter().map(|l| l.split(',').next().unwrap()).collect();
        assert_eq!(names[0], "INS_GYRO_FILTER");
        assert_eq!(names[1], "INS_HNTCH_FREQ");
        assert_eq!(names[8], "INS_HNTC2_FREQ");
        assert_eq!(names[15], "INS_HNTCH_ENABLE");
        assert_eq!(names[16], "INS_HNTCH_MODE");
        assert_eq!(names[17], "INS_HNTC2_ENABLE");
        assert_eq!(names[18], "INS_HNTC2_MODE");
        assert_eq!(out["export"]["params"].as_array().unwrap().len(), 19);
        assert_eq!(out["inputs"]["params"].as_object().unwrap().len(), 41);
        // 导出的 .param 文本可被本工具重新解析，INS_* 保持等价
        let again = run_json(json!({ "param_text": text }));
        for name in names {
            assert_eq!(
                again["inputs"]["params"][name], out["inputs"]["params"][name],
                "round-trip {name}"
            );
        }
        // Q_A_RAT_ 旧前缀映射
        let out = run_json(json!({ "param_text": "Q_A_RAT_RLL_P,0.15\nQ_A_RAT_YAW_I,0.02\n" }));
        close(
            out["inputs"]["params"]["ATC_RAT_RLL_P"].as_f64().unwrap(),
            0.15,
            1e-12,
            "Q_A_RAT_RLL_P",
        );
        close(
            out["inputs"]["params"]["ATC_RAT_YAW_I"].as_f64().unwrap(),
            0.02,
            1e-12,
            "Q_A_RAT_YAW_I",
        );
    }

    #[test]
    fn warnings_and_layer_precedence() {
        // 未知顶层选项 → warning（不报错）
        let out = run_json(json!({ "bogus_option": 1, "axis": "roll" }));
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("bogus_option"))
        );
        // 层叠：query → param_text → 顶层平铺（params 与 param_text 互斥）
        let out = run_json(json!({
            "query": "INS_GYRO_FILTER=30&INS_HNTCH_ENABLE=1&INS_HNTCH_FREQ=70&INS_HNTCH_BW=20&INS_HNTCH_HMNCS=1&axis=pitch&filtering=Post&ignored=1",
            "param_text": "INS_GYRO_FILTER,35\nINS_HNTCH_FREQ,75\n",
            "INS_HNTCH_BW": 25.0,
        }));
        let p = &out["inputs"]["params"];
        assert_eq!(
            p["INS_GYRO_FILTER"].as_f64(),
            Some(35.0),
            "param_text overrides query"
        );
        assert_eq!(
            p["INS_HNTCH_FREQ"].as_f64(),
            Some(75.0),
            "param_text overrides query"
        );
        assert_eq!(
            p["INS_HNTCH_BW"].as_f64(),
            Some(25.0),
            "top-level overrides everything"
        );
        assert_eq!(
            p["INS_HNTCH_HMNCS"].as_f64(),
            Some(1.0),
            "parameter provided only by query"
        );
        assert_eq!(
            out["inputs"]["sources"],
            json!(["query", "param_text", "params"])
        );
        assert_eq!(out["inputs"]["options"]["axis"].as_str(), Some("pitch"));
        assert_eq!(out["inputs"]["options"]["filtering"].as_str(), Some("post"));
        // 层叠：query → params 对象 → 顶层平铺；params 内未知键 → warning
        let out = run_json(json!({
            "query": "INS_GYRO_FILTER=30&INS_HNTCH_FREQ=70&axis=yaw",
            "params": { "INS_GYRO_FILTER": 40.0, "NOT_A_PARAM": 9 },
            "INS_HNTCH_BW": 25.0,
        }));
        let p = &out["inputs"]["params"];
        assert_eq!(
            p["INS_GYRO_FILTER"].as_f64(),
            Some(40.0),
            "params overrides query"
        );
        assert_eq!(
            p["INS_HNTCH_FREQ"].as_f64(),
            Some(70.0),
            "params omitted keeps the query value"
        );
        assert_eq!(
            p["INS_HNTCH_BW"].as_f64(),
            Some(25.0),
            "top-level overrides everything"
        );
        assert_eq!(out["inputs"]["sources"], json!(["query", "params"]));
        assert_eq!(out["inputs"]["options"]["axis"].as_str(), Some("yaw"));
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("NOT_A_PARAM"))
        );
        // query 中非数字的已知参数被忽略（同 WebTools parseFloat→NaN）
        let out = run_json(json!({ "query": "INS_GYRO_FILTER=abc" }));
        assert_eq!(
            out["inputs"]["params"]["INS_GYRO_FILTER"].as_f64(),
            Some(20.0)
        );
        // 空 param_text 给 warning，全默认
        let out = run_json(json!({ "param_text": "# nothing here\n" }));
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("param_text"))
        );
        // MODE=4 按固定频率 + warning
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 4,
                "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_HMNCS": 1.0 },
            "freqs_hz": [80.0], "pid_freqs_hz": [1.0],
        }));
        assert_eq!(out["filters"][0]["frequency_hz"].as_f64(), Some(80.0));
        assert_eq!(
            out["filters"][0]["mode_name"].as_str(),
            Some("dynamic_fft_fixed")
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("Dynamic FFT"))
        );
        // 启用但 HMNCS=0 → 无陷波器 + warning + 直通
        let out = run_json(json!({
            "params": { "INS_GYRO_FILTER": 0.0, "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0,
                "INS_HNTCH_FREQ": 80.0, "INS_HNTCH_BW": 20.0, "INS_HNTCH_HMNCS": 0.0 },
            "freqs_hz": [80.0], "pid_freqs_hz": [1.0],
        }));
        assert_eq!(out["filters"][0]["notches"].as_array().unwrap().len(), 0);
        assert!(out["filters"][0]["enabled"].as_bool().unwrap());
        assert!(
            mags(&out, "/filters/0/magnitude_db")
                .iter()
                .all(|x| x.unwrap().abs() < 1e-12)
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("HMNCS"))
        );
    }

    #[test]
    fn cancellation_and_progress() {
        let cancel = AtomicBool::new(true);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let err = run(None, &json!({}), &mut ctl).expect_err("cancelled run must fail");
        assert!(matches!(err, ToolError::Cancelled));
        assert_eq!(err.code(), "cancelled");

        let cancel = AtomicBool::new(false);
        let mut stages: Vec<(String, f32)> = Vec::new();
        let mut progress = |s: &str, p: f32| stages.push((s.to_string(), p));
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let out = run(None, &json!({}), &mut ctl).expect("normal run");
        assert_eq!(out["schema"].as_u64(), Some(1));
        assert!(!stages.is_empty());
        assert_eq!(stages.last().unwrap().1, 100.0);
        assert!(stages.iter().any(|(s, _)| s.contains("PID")));
        assert!(
            stages.windows(2).all(|w| w[0].1 <= w[1].1),
            "progress should be monotonic: {stages:?}"
        );
    }
}
