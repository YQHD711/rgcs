//! FilterReview — 陀螺噪声频谱、滤波配置解读与候选滤波预测（原生 Rust 重写）。
//!
//! ## 对标来源（GPL-3.0-only）
//!
//! 上游 ArduPilot WebTools，固定 commit `6a1e594`（见 docs/NATIVE-ANALYSIS.md）：
//!
//! - `FilterReview/FilterReview.js`：FFT 统计窗口、低通/谐波陷波传递函数、后滤波预测、
//!   Bode 平均、`save_parameters()` 导出顺序与数值格式化。
//! - `FilterReview/tracking/*.js`：Static / Throttle / RPM / ESC / FFT / Logged 跟踪源。
//! - `Libraries/fft.js`：Hann 窗、单边幅值缩放（2/N，DC 与 Nyquist 为 1/N）、窗校正系数、
//!   dB / PSD 标度（PSD = 10·log10(mean(|X|²)·(energy²·0.5/resolution) / 窗口数)）。
//! - `Libraries/Array_Math.js`：linear_interp、array_from_range（Bode 频率栅格）。
//! - `Libraries/Param_Helpers.js`：param_to_string（f32 最短往返表示）。
//! - `FilterReview/index.html` 与 `FilterReview/params.json`：缺省值来自 `reset()`（FREQ=80、
//!   BW=40、ATT=40、HMNCS=3、MODE=1、FM_RAT=1，其余 0；INS_GYRO_FILTER=20、SCHED_LOOP_RATE=400）。
//!
//! 本文件是独立 Rust 重写，不含上游 JS/页面/资源；相对上游的修改与差异见文末「已知未实现 / 差异」。
//! 算法 GPL 来源与修改说明保留于此文件头。
//!
//! ## 算法要点
//!
//! 1. **数据源**：原始 `GYR`（按 `I` 实例分组，用 `SampleUS` 作为采样时间；按「5×平均间隔或
//!    单步 >45 ms」切 batch，每段至少 64 点；`INS_RAW_LOG_OPT` bit2=仅后滤波、bit3=前后滤波
//!    同时记录，前半实例为滤波前、后半实例为滤波后）或 batch `ISBH/ISBD`（type=1 陀螺、
//!    每 32 点一个 ISBD、`mul` 还原缩放；`INS_LOG_BAT_OPT` bit0/1/2 与上游相同）。
//! 2. **频谱**：Hann 窗、50% 重叠、窗长 2 的幂（raw 用 `window_size`，默认 1024；batch 按
//!    `windows_per_batch` 从 batch 采样数反推）；每段 FFT 取单边幅值，再对落在
//!    `[time_start_s, time_end_s]` 内的窗口（索引边界严格照抄上游 `find_start_index` /
//!    `find_end_index`，含其末端多纳入 1 个窗口的行为）求平均。
//! 3. **PSD**：`PSD(f) = mean_w(|X_w(f)|²) · ((1/mean(w²))·0.5/Δf) / N_win`，单位 (rad/s)²/Hz；
//!    `psd_db = 10·log10(PSD)`（0 dB = 1 (rad/s)²/Hz）。同时给出线性幅值谱 dB
//!    （`20·log10(mean_w|X_w|·linear_correction)`，对标 WebTools 默认的 "dB" 视图）。
//! 4. **滤波器**（上游 `DigitalBiquadFilter` / `NotchFilter` / `MultiNotch` /
//!    `HarmonicNotchFilter`）：
//!    - 低通：二阶 Butterworth biquad（双线性变换 + 频率预畸变），Hz 取自 `INS_GYRO_FILTER`。
//!    - 谐波陷波：最多 4 个槽（`INS_HNTCH_`、`INS_HNTC2_`、`INS_HNTC3_`、`INS_HNTC4_`），
//!      16 个谐波位；A=10^(-ATT/40)；带宽按谐波缩放；按 `FM_RAT`/`OPTS` 做最低频率限制、
//!      衰减回退、`OPTS` bit0/4/6 的 2/3/5 重 composite notch、bit5 的 min_freq×harmonic。
//!    - 跟踪：mode 0 Static；mode 1 Throttle（`RATE.AOut`，缺失时 `CTUN.ThO`；按
//!      `sqrt(max(0,thrust)/REF)` 缩放）；mode 4 FFT 在 `REF=0` 时等价固定频率、`REF!=0`
//!      且非 dynamic 时用 `FTN1.PkAvg` 插值。RPM/ESC/mode5 以及 dynamic FFT 未实现，
//!      预测中该槽按未启用处理并在 warnings 说明（原始参数仍输出，effective_enabled=false）。
//! 5. **预测**：`predicted = mean_w((( |X_w| - q_w )·|H_w(f)| + q_w)²)·window_corr/N_win`；
//!    raw 的量化噪声 q=0；batch 的 `q = 1/(sqrt(3)·2^15.5)·(1/sqrt(PSD窗口校正))`（同上游）。
//!    候选与当前都走同一函数，`delta = 20·log10(rms_candidate/rms_current_est)`。
//! 6. **Bode**：0..Nyquist、步长 0.05 Hz（同 `array_from_range`）；对时间窗内每个窗口的 H
//!    取 |H| 均值与按上游 `get_phase` 规则（±45°/315° 阈值）解卷绕后的相位均值；静态滤波
//!    只算一次（数学上等价）；输出抽稀到 ≤1000 点。幅度为 `20·log10(|H|)` dB。
//!
//! ## 参数（`params` JSON 对象）
//!
//! - `time_start_s` / `time_end_s`：分析时间窗（秒）；缺省按上游：数据范围取整，再用
//!   `RATE.AOut>0` 首末时刻各内缩 1 s（`ceil(first)+1 .. floor(last)-1`）。
//! - `sample_source`：`"auto"`（默认，有 GYR 用 raw，否则 batch）/ `"raw"` / `"batch"`。
//! - `window_size`：raw 的 FFT 窗长，默认 1024，必须为 2 的幂（16..=65536）。
//! - `windows_per_batch`：batch 每段窗口数，默认 1；窗长 = floor(num_points/(1+(wpb-1)·0.5))。
//! - `filter_version`：1..=4；缺省取 `VER.FV`，无则 4（同上游）。
//! - `sensor`：仅分析指定陀螺实例 0..=2；缺省输出全部有数据的传感器。
//! - `bode`：是否输出 Bode（默认 true）。
//! - `band_start_hz` / `band_end_hz`：噪声频段，缺省 20 .. min(1000, Nyquist)。
//! - `candidates`：候选数组；每项 `{ "name": "lowpass_20", "overrides": {"INS_GYRO_FILTER": 20} }`
//!   （也接受把覆盖项直接平铺在对象里）。覆盖键限 `INS_GYRO_FILTER`、`SCHED_LOOP_RATE` 及
//!   `{INS_HNTCH_,INS_HNTC2_,INS_HNTC3_,INS_HNTC4_}` × `{ENABLE,MODE,FREQ,BW,ATT,REF,FM_RAT,
//!   HMNCS,OPTS,ESCMSK}`；未知键、非有限数字、越界值、重复候选名一律 `BadParams`。
//!
//! ## 结果 JSON（`data`）
//!
//! - `schema`: 1；`kind`: "filter_review"。
//! - `source`: 实际数据源（raw/batch、window_size、average_sample_rate_hz、
//!   frequency_resolution_hz、window_overlap、windowing、window_correction{linear,energy}、
//!   quantization_noise、batches_total、windows_total、gyro_rate_hz）。
//! - `time_window`: `{start_s,end_s,data_start_s,data_end_s,windows_used,windows_total}`。
//! - `noise_band_hz`: `[lo,hi]`；`rms` 定义：sqrt(Σ_{lo≤f≤hi} PSD(f)·Δf)，Δf=fs/window_size。
//! - `channels[]`: 每个有滤波前数据的传感器一个：
//!   - `sensor`, `sample_rate_hz`（FFT 平均采样率）, `gyro_rate_hz`, `window_size`,
//!     `frequency_resolution_hz`, `windows_used`, `psd_units`="(rad/s)^2/Hz"。
//!   - `axes[]`（x,y,z）：`frequency_hz`、`post_frequency_hz`（无后滤波数据为 null）、
//!     `psd{pre,post_logged,estimated_current}`（线性 PSD，抽稀 ≤2000 点）、
//!     `psd_db{...}`（10·log10 PSD，非有限写 null 并标记）、
//!     `amplitude_db{pre,post_logged,estimated_current}`（20·log10 幅值）、
//!     `rms{pre,post_logged,estimated_current}`（频段 RMS，rad/s）、
//!     `peak_in_band{pre,post_logged,estimated_current}`（{hz,psd_db}，频段内最大 PSD 点；无则 null）。
//!     `post_logged` 可能为 null（无后滤波数据）；`estimated_current` 为用当前参数对滤波前
//!     数据应用 H 的预测。
//! - `current_filters`: `{filter_version, lowpass{param,hz,enabled,order,type},
//!   notches[4]{slot,prefix,enabled,effective_enabled,mode,mode_name,tracking,params{ENABLE..},
//!   harmonics[],num_composite_notches,biquads[{harmonic,center_hz,bandwidth_hz,
//!   attenuation_db,A,Q}], target_hz{min,max,mean}, warnings[]},
//!   raw_params{ArduPilot 名→值}, sensors[], bode（同下）, attenuation_at_hz[]}`。
//! - `comparisons[]`: 每个候选：`name`, `overrides`, `valid`, `warnings`, `filters`（同
//!   current_filters 的 lowpass/notches 结构）, `bode{sensor,freq_hz,magnitude_db,phase_deg}`,
//!   `attenuation_at_hz[{hz,db}]`, `overall{band_rms_dps,delta_db_vs_current,peak_psd_db,peak_hz}`,
//!   `channels[{sensor,axes[{axis,frequency_hz,predicted_psd,predicted_psd_db,band_rms_dps,
//!   delta_db_vs_current,peak_in_band}]}]`, `param_text`（候选的 .param 文本）。
//! - `recommendations[]`: 候选按 overall band RMS 升序（`{name,band_rms_dps,
//!   delta_db_vs_current}`）；`recommended`: 最优候选名（无候选时为 "current"）。
//! - 推荐口径（RGCS 辅助选择，WebTools 本身无自动推荐）：`recommended` = overall band RMS 最低的
//!   候选；无候选时为 "current"。它只按给定候选的频段噪声排序，不替代工程判断。
//! - `param_export`: `{format:"ArduPilot .param (NAME,VALUE lines)", current, candidates[
//!   {name,text}], suggested{name,text}}`；`current` 与上游 Save Parameters 的 41 行逐字节
//!   同序同格式（已在黄金测试断言）。
//! - `warnings[]`: 字符串数组（数据缺失/降级、未实现跟踪、非有限值等）。
//!
//! ## 已知未实现 / 差异
//!
//! - RPM / ESC / mode5 跟踪、mode4+REF!=0 的 dynamic 多峰跟踪未移植：这些槽在预测与
//!   Bode 中按未启用处理（`effective_enabled=false`），warnings 中说明；不静默当成固定频率。
//! - `OPTS` bit1（多源 throttle/ESC）与 aliasing 折叠（WebTools 的 Aliasing 选项）、Spectrogram、
//!   Logged notch 叠加、FilterTool 跳转未实现；始终等价于 WebTools「Aliasing: none」。
//! - batch 数据路径按上游 JS + ArduPilot LogStructure（ISBH "QHBBfHHQ" / ISBD "QHHaaa"）实现，
//!   本机样本日志无 ISBH/ISBD，未做真实日志黄金对照，仅有合成数据单测（见 tests）。
//! - 数值保护：上游在异常参数下可能产生 NaN；这里对 0/非有限频谱的 dB 值写 `null`、在对应轴
//!   设置 `non_finite_values: true` 并给 warnings（低通 biquad 在 Nyquist 的零点使估计谱恰为 0，
//!   属正常现象），不返回 NaN/Infinity。
//! - Bode 相位默认不卷绕（等价上游 ScaleWrap 未勾选）；PSD 模式下上游 Bode 幅度误用 10·log10(|H|)
//!   （少一半 dB），本实现始终按正确的 20·log10(|H|) 输出（黄金对照在 dB 模式下读取）。
//! - 带窗平均用的窗口范围照抄上游，末端可能多包含一个窗口（黄金参考一致）；这不是本实现新引入的。
//! - 自动时间窗：上游用 `findIndex` 的返回值做 `if (first_index)`，首个正油门恰在索引 0 时会误判为
//!   无油门；本实现按正确语义始终用首末正油门内缩 1 s（显式传入 `time_start_s`/`time_end_s` 时不影响）。
//! - `gyro_rate_hz`：raw 取各 batch 采样率平均值（同上游 load_from_raw_log），batch 取最大 smp_rate，
//!   再与 IMU.GHz 实例平均取 max；与黄金参考 2114.514034181837 Hz 一致。

use std::collections::BTreeMap;
use std::f64::consts::PI;

use logparse::{FieldKind, LogFile, Message};
use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

/// 结果 schema 版本。
pub const FILTER_REVIEW_SCHEMA: u32 = 1;
/// 频谱曲线每序列最多点数（超出时等距抽稀）。
const MAX_PSD_POINTS: usize = 2000;
/// Bode 曲线每序列最多点数。
const MAX_BODE_POINTS: usize = 1000;
const AXIS_NAMES: [&str; 3] = ["x", "y", "z"];
const NOTCH_PREFIXES: [&str; 4] = ["INS_HNTCH_", "INS_HNTC2_", "INS_HNTC3_", "INS_HNTC4_"];
const NOTCH_SUFFIXES: [&str; 10] = [
    "ENABLE", "MODE", "FREQ", "BW", "ATT", "REF", "FM_RAT", "HMNCS", "OPTS", "ESCMSK",
];
const MODE_NAMES: [&str; 6] = [
    "Fixed",
    "Throttle",
    "RPM Sensor",
    "ESC Telemetry",
    "Dynamic FFT",
    "Second RPM Sensor",
];

// ---------------------------------------------------------------------------------------------
// 复数与 FFT（手写 radix-2；不引第三方依赖）
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct C {
    re: f64,
    im: f64,
}

impl C {
    const ZERO: Self = Self { re: 0.0, im: 0.0 };
    const ONE: Self = Self { re: 1.0, im: 0.0 };

    #[inline]
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }
    #[inline]
    fn mul(self, o: Self) -> Self {
        Self::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
    #[inline]
    fn div(self, o: Self) -> Self {
        let d = o.re * o.re + o.im * o.im;
        if d == 0.0 || !d.is_finite() {
            return Self::ZERO;
        }
        Self::new(
            (self.re * o.re + self.im * o.im) / d,
            (self.im * o.re - self.re * o.im) / d,
        )
    }
    #[inline]
    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }
    #[inline]
    fn arg_deg(self) -> f64 {
        self.im.atan2(self.re) * 180.0 / PI
    }
}

/// 原地 radix-2 FFT（长度必须为 2 的幂；否则原样返回）。
fn fft_in_place(a: &mut [C]) {
    let n = a.len();
    if n < 2 || !n.is_power_of_two() {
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
            a.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / (len as f64);
        let wlen = C::new(ang.cos(), ang.sin());
        let half = len / 2;
        let mut i = 0usize;
        while i < n {
            let mut w = C::ONE;
            for k in 0..half {
                let u = a[i + k];
                let v = a[i + k + half].mul(w);
                a[i + k] = u.add(v);
                a[i + k + half] = u.sub(v);
                w = w.mul(wlen);
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Hann 窗，严格按上游 `hanning(len)`：0.5 - 0.5·cos(2π·i/(len-1))。
fn hanning(len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let scale = 2.0 * PI / ((len - 1) as f64);
    (0..len)
        .map(|i| 0.5 - 0.5 * (scale * i as f64).cos())
        .collect()
}

/// 对一窗信号做 FFT，返回单边幅值谱（DC 与 Nyquist 用 1/N，其余 2/N）。
fn fft_amplitudes(signal: &[f64], window: &[f64]) -> Vec<f64> {
    let n = signal.len();
    if n < 2 || !n.is_power_of_two() || window.len() != n {
        return Vec::new();
    }
    let mut a: Vec<C> = signal
        .iter()
        .zip(window.iter())
        .map(|(x, w)| C::new(x * w, 0.0))
        .collect();
    fft_in_place(&mut a);
    let real_len = n / 2 + 1;
    let end_scale = 1.0 / n as f64;
    let mid_scale = 2.0 / n as f64;
    (0..real_len)
        .map(|k| {
            let scale = if k == 0 || k == real_len - 1 {
                end_scale
            } else {
                mid_scale
            };
            a[k].abs() * scale
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------------------------

fn push_unique(warnings: &mut Vec<String>, msg: impl Into<String>) {
    let msg = msg.into();
    if !warnings.contains(&msg) {
        warnings.push(msg);
    }
}

fn json_num_or_null(v: f64) -> Value {
    if v.is_finite() {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

fn db10(v: f64) -> Option<f64> {
    if v.is_finite() && v > 0.0 {
        Some(10.0 * v.log10())
    } else {
        None
    }
}

fn db20(v: f64) -> Option<f64> {
    if v.is_finite() && v > 0.0 {
        Some(20.0 * v.log10())
    } else {
        None
    }
}

fn opt_num_to_json(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json_num_or_null(x),
        _ => Value::Null,
    }
}

/// 等距抽稀索引（包含首尾；n<=max 时返回 0..n）。
fn decimate_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n <= max_points || max_points < 2 {
        return (0..n).collect();
    }
    let mut out = Vec::with_capacity(max_points);
    for i in 0..max_points {
        let idx = ((i as f64) * ((n - 1) as f64) / ((max_points - 1) as f64)).round() as usize;
        if out.last().copied() != Some(idx) {
            out.push(idx);
        }
    }
    out
}

fn get_opt_f64(params: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => match n.as_f64() {
            Some(x) if x.is_finite() => Ok(Some(x)),
            _ => Err(ToolError::BadParams(
                i18n::tr!("be.lt_filter.filter_review.req_finite_number", "key" => key),
            )),
        },
        Value::String(s) => {
            let t = s.trim();
            t.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .map(Some)
                .ok_or_else(|| {
                    ToolError::BadParams(i18n::tr!(
                        "be.lt_filter.filter_review.req_valid_number",
                        "key" => key,
                        "s" => format!("{s:?}")
                    ))
                })
        }
        _ => Err(ToolError::BadParams(
            i18n::tr!("be.lt_filter.filter_review.req_number", "key" => key),
        )),
    }
}

fn get_opt_bool(params: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    match v {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => Ok(Some(false)),
            Some(1.0) => Ok(Some(true)),
            _ => Err(ToolError::BadParams(
                i18n::tr!("be.lt_filter.filter_review.req_bool", "key" => key),
            )),
        },
        _ => Err(ToolError::BadParams(
            i18n::tr!("be.lt_filter.filter_review.req_bool", "key" => key),
        )),
    }
}

fn get_opt_integer(params: &Value, key: &str) -> Result<Option<i64>, ToolError> {
    let Some(x) = get_opt_f64(params, key)? else {
        return Ok(None);
    };
    if x.fract() != 0.0 {
        return Err(ToolError::BadParams(
            i18n::tr!("be.lt_filter.filter_review.req_integer", "key" => key, "x" => x),
        ));
    }
    if x.abs() > 9.0e15 {
        return Err(ToolError::BadParams(
            i18n::tr!("be.lt_filter.filter_review.req_out_of_range", "key" => key, "x" => x),
        ));
    }
    Ok(Some(x as i64))
}

fn log_param(log: &LogFile, name: &str) -> Option<f64> {
    match log.params.binary_search_by(|(k, _)| k.as_str().cmp(name)) {
        Ok(i) => Some(log.params[i].1),
        Err(_) => log
            .params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v),
    }
}

fn log_param_bits(log: &LogFile, name: &str) -> u32 {
    let v = log_param(log, name).unwrap_or(0.0);
    if !v.is_finite() || v < 0.0 {
        return 0;
    }
    (v.round() as i64) as u32
}

fn log_param_i64(log: &LogFile, name: &str) -> Option<i64> {
    log_param(log, name)
        .filter(|v| v.is_finite())
        .map(|v| v.round() as i64)
}

fn filter_param_defaults() -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    m.insert("INS_GYRO_FILTER".to_string(), 20.0);
    m.insert("SCHED_LOOP_RATE".to_string(), 400.0);
    for prefix in NOTCH_PREFIXES {
        for suffix in NOTCH_SUFFIXES {
            let default = match suffix {
                "FREQ" => 80.0,
                "BW" => 40.0,
                "ATT" => 40.0,
                "HMNCS" => 3.0,
                "MODE" => 1.0,
                "FM_RAT" => 1.0,
                _ => 0.0,
            };
            m.insert(format!("{prefix}{suffix}"), default);
        }
    }
    m
}

fn is_filter_param_key(key: &str) -> bool {
    if key == "INS_GYRO_FILTER" || key == "SCHED_LOOP_RATE" {
        return true;
    }
    NOTCH_PREFIXES.iter().any(|p| {
        key.strip_prefix(p)
            .map(|s| NOTCH_SUFFIXES.contains(&s))
            .unwrap_or(false)
    })
}

/// 与上游 `param_to_string` 一致：f32 最短往返十进制（Rust 的 f32 Display 即最短往返）。
fn param_to_string(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let f = v as f32;
    if f == 0.0 {
        return "0".to_string();
    }
    format!("{f}")
}

/// 上游 Save Parameters 的 41 行导出（输入元素顺序：GYRO_FILTER、4 槽的 FREQ..ESCMSK、4 槽的 ENABLE/MODE）。
fn export_param_text(map: &BTreeMap<String, f64>) -> String {
    let mut s = String::new();
    let get = |k: &str| map.get(k).copied().unwrap_or(0.0);
    s.push_str(&format!(
        "INS_GYRO_FILTER,{}\n",
        param_to_string(get("INS_GYRO_FILTER"))
    ));
    for prefix in NOTCH_PREFIXES {
        for suffix in [
            "FREQ", "BW", "ATT", "REF", "FM_RAT", "HMNCS", "OPTS", "ESCMSK",
        ] {
            let key = format!("{prefix}{suffix}");
            s.push_str(&format!("{key},{}\n", param_to_string(get(&key))));
        }
    }
    for prefix in NOTCH_PREFIXES {
        for suffix in ["ENABLE", "MODE"] {
            let key = format!("{prefix}{suffix}");
            s.push_str(&format!("{key},{}\n", param_to_string(get(&key))));
        }
    }
    s
}

fn effective_filter_params(log: &LogFile) -> BTreeMap<String, f64> {
    let mut m = filter_param_defaults();
    let keys: Vec<String> = m.keys().cloned().collect();
    for key in keys {
        if let Some(v) = log_param(log, &key) {
            m.insert(key, v);
        }
    }
    m
}

// ---------------------------------------------------------------------------------------------
// 陀螺采样读取（raw GYR / batch ISBH+ISBD）
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Batch {
    sample_time: f64,
    sample_rate: f64,
    x: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
}

#[derive(Clone, Debug)]
struct GyroData {
    sensor_num: usize,
    post_filter: bool,
    batches: Vec<Batch>,
}

#[derive(Clone, Copy, Debug)]
struct FieldSpec {
    msg_type: u16,
    offset: usize,
    kind: FieldKind,
}

fn field_spec(log: &LogFile, msg_name: &str, field: &str) -> Option<FieldSpec> {
    let fmt = log.format_by_name(msg_name)?;
    let idx = fmt.field_index(field)?;
    let l = &fmt.fields[idx];
    Some(FieldSpec {
        msg_type: fmt.type_id,
        offset: l.offset as usize,
        kind: l.kind,
    })
}

fn read_spec_f64(log: &LogFile, msg: &Message, spec: &FieldSpec) -> Option<f64> {
    if msg.type_id != spec.msg_type {
        return None;
    }
    let rec = log.payload(msg);
    let end = spec.offset.checked_add(spec.kind.size() as usize)?;
    if end > rec.len() {
        return None;
    }
    logparse::parse_value(spec.kind, &rec[spec.offset..end]).as_f64()
}

fn read_spec_bytes<'a>(log: &'a LogFile, msg: &Message, spec: &FieldSpec) -> Option<&'a [u8]> {
    if msg.type_id != spec.msg_type {
        return None;
    }
    let rec = log.payload(msg);
    let end = spec.offset.checked_add(spec.kind.size() as usize)?;
    if end > rec.len() {
        return None;
    }
    Some(&rec[spec.offset..end])
}

fn count_gyro_ids(log: &LogFile) -> usize {
    let mut n = 0usize;
    for i in 0..3 {
        let name = if i == 0 {
            "INS_GYR_ID".to_string()
        } else {
            format!("INS_GYR{}_ID", i + 1)
        };
        if log_param_i64(log, &name).unwrap_or(0) > 0 {
            n += 1;
        }
    }
    n
}

/// 读取 raw GYR，按上游 `load_from_raw_log` 分组、切 batch 并判定滤波前/后。
fn load_raw_gyro(
    log: &LogFile,
    num_gyro: usize,
    raw_opt: u32,
    ctl: &mut Ctl<'_>,
    warnings: &mut Vec<String>,
) -> Result<Vec<GyroData>, ToolError> {
    let Some(fmt) = log.format_by_name("GYR") else {
        return Ok(Vec::new());
    };
    let type_id = fmt.type_id;
    let spec_i = field_spec(log, "GYR", "I");
    let spec_sus = field_spec(log, "GYR", "SampleUS");
    let Some(spec_x) = field_spec(log, "GYR", "GyrX") else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.gyr_missing_field",
            "field" => "GyrX"
        )));
    };
    let Some(spec_y) = field_spec(log, "GYR", "GyrY") else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.gyr_missing_field",
            "field" => "GyrY"
        )));
    };
    let Some(spec_z) = field_spec(log, "GYR", "GyrZ") else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.gyr_missing_field",
            "field" => "GyrZ"
        )));
    };

    struct RawInst {
        t_us: Vec<f64>,
        x: Vec<f64>,
        y: Vec<f64>,
        z: Vec<f64>,
    }
    let mut map: BTreeMap<i64, RawInst> = BTreeMap::new();
    let mut missing_sample_us = false;
    let mut non_finite = 0usize;
    for (n, msg) in log.messages.iter().enumerate() {
        if msg.type_id != type_id {
            continue;
        }
        if n % 4096 == 0 {
            ctl.checkpoint()?;
        }
        let inst = spec_i
            .as_ref()
            .and_then(|s| read_spec_f64(log, msg, s))
            .unwrap_or(0.0);
        let inst = if inst.is_finite() {
            inst.round() as i64
        } else {
            0
        };
        let sample_us = match spec_sus.as_ref().and_then(|s| read_spec_f64(log, msg, s)) {
            Some(v) if v.is_finite() => v,
            _ => {
                missing_sample_us = true;
                msg.time_us as f64
            }
        };
        let (Some(x), Some(y), Some(z)) = (
            read_spec_f64(log, msg, &spec_x),
            read_spec_f64(log, msg, &spec_y),
            read_spec_f64(log, msg, &spec_z),
        ) else {
            continue;
        };
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            non_finite += 1;
            continue;
        }
        let e = map.entry(inst).or_insert_with(|| RawInst {
            t_us: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            z: Vec::new(),
        });
        e.t_us.push(sample_us);
        e.x.push(x);
        e.y.push(y);
        e.z.push(z);
    }
    if missing_sample_us {
        push_unique(
            warnings,
            i18n::tr!("be.lt_filter.filter_review.gyr_missing_sample_us"),
        );
    }
    if non_finite > 0 {
        push_unique(
            warnings,
            i18n::tr!("be.lt_filter.filter_review.gyr_non_finite_samples", "count" => non_finite),
        );
    }

    // 切 batch（严格照抄上游 load_from_raw_log 的循环与阈值）
    const RAW_MAX_DT: f64 = 0.045;
    let mut by_instance: Vec<(usize, Vec<Batch>)> = Vec::new();
    for (inst, raw) in map {
        let inst_u = if inst < 0 { usize::MAX } else { inst as usize };
        let len = raw.t_us.len();
        let mut batches: Vec<Batch> = Vec::new();
        let mut batch_start = 0usize;
        let mut count = 0usize;
        for j in 1..len {
            count += 1;
            let gap = raw.t_us[j] - raw.t_us[j - 1];
            let time_j = raw.t_us[j];
            let time_bs = raw.t_us[batch_start];
            if (gap * count as f64 > (time_j - time_bs) * 5.0)
                || (gap * 1e-6 > RAW_MAX_DT)
                || (j == len - 1)
            {
                if count >= 64 {
                    let dt = (raw.t_us[j - 1] - time_bs) / count as f64;
                    if dt > 0.0 && dt.is_finite() {
                        batches.push(Batch {
                            sample_time: time_bs * 1e-6,
                            sample_rate: 1_000_000.0 / dt,
                            x: raw.x[batch_start..j].to_vec(),
                            y: raw.y[batch_start..j].to_vec(),
                            z: raw.z[batch_start..j].to_vec(),
                        });
                    }
                }
                batch_start = j;
                count = 0;
            }
        }
        by_instance.push((inst_u, batches));
    }

    // 判定 pre/post（与上游一致）
    let post_only = (raw_opt & 4) != 0;
    let pre_post = (raw_opt & 8) != 0;
    let mut post_filter = post_only;
    if post_filter && pre_post {
        push_unique(
            warnings,
            i18n::tr!("be.lt_filter.filter_review.raw_log_opt_both_pre_post"),
        );
        post_filter = false;
    }
    let mut out = Vec::new();
    for (inst, batches) in by_instance {
        if batches.is_empty() {
            continue;
        }
        let (sensor_num, post) = if pre_post && inst >= num_gyro {
            (inst - num_gyro, true)
        } else {
            (inst, post_filter)
        };
        if sensor_num >= 3 {
            continue;
        }
        out.push(GyroData {
            sensor_num,
            post_filter: post,
            batches,
        });
    }
    out.sort_by_key(|d| (d.sensor_num, d.post_filter));
    Ok(out)
}

fn isbd_array(log: &LogFile, msg: &Message, spec: &FieldSpec) -> Option<Vec<f64>> {
    let bytes = read_spec_bytes(log, msg, spec)?;
    if bytes.len() == 64 {
        let mut v = Vec::with_capacity(32);
        for c in bytes.chunks_exact(2) {
            v.push(i16::from_le_bytes([c[0], c[1]]) as f64);
        }
        Some(v)
    } else if bytes.len() == 128 {
        let mut v = Vec::with_capacity(32);
        for c in bytes.chunks_exact(4) {
            v.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64);
        }
        Some(v)
    } else {
        None
    }
}

/// 读取 batch ISBH/ISBD（与上游 `load_from_batch` 同逻辑）。
fn load_batch_gyro(
    log: &LogFile,
    num_gyro: usize,
    bat_opt: u32,
    ctl: &mut Ctl<'_>,
    warnings: &mut Vec<String>,
) -> Result<Vec<GyroData>, ToolError> {
    let Some(isbh_fmt) = log.format_by_name("ISBH") else {
        return Ok(Vec::new());
    };
    let Some(isbd_fmt) = log.format_by_name("ISBD") else {
        return Ok(Vec::new());
    };
    let isbh_type = isbh_fmt.type_id;
    let isbd_type = isbd_fmt.type_id;

    let req = |name: &str| -> Result<FieldSpec, ToolError> {
        field_spec(log, "ISBH", name).ok_or_else(|| {
            ToolError::Internal(i18n::tr!(
                "be.lt_filter.filter_review.isbh_missing_field",
                "name" => name
            ))
        })
    };
    let s_n = req("N")?;
    let s_type = req("type")?;
    let s_instance = req("instance")?;
    let s_mul = req("mul")?;
    let s_smp_cnt = req("smp_cnt")?;
    let s_smp_rate = req("smp_rate")?;
    let s_sus = req("SampleUS")?;
    let s_seq = field_spec(log, "ISBD", "seqno").ok_or_else(|| {
        ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.isbd_missing_field",
            "name" => "seqno"
        ))
    })?;
    let s_bn = field_spec(log, "ISBD", "N").ok_or_else(|| {
        ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.isbd_missing_field",
            "name" => "N"
        ))
    })?;
    let s_x = field_spec(log, "ISBD", "x").ok_or_else(|| {
        ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.isbd_missing_field_unsupported_fmt",
            "name" => "x"
        ))
    })?;
    let s_y = field_spec(log, "ISBD", "y").ok_or_else(|| {
        ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.isbd_missing_field_unsupported_fmt",
            "name" => "y"
        ))
    })?;
    let s_z = field_spec(log, "ISBD", "z").ok_or_else(|| {
        ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.isbd_missing_field_unsupported_fmt",
            "name" => "z"
        ))
    })?;

    struct Hdr {
        n: i64,
        kind: i64,
        instance: usize,
        mul: f64,
        smp_cnt: usize,
        smp_rate: f64,
        sample_us: f64,
    }
    struct DataMsg {
        n: i64,
        seqno: i64,
        x: Vec<f64>,
        y: Vec<f64>,
        z: Vec<f64>,
    }
    let mut headers: Vec<Hdr> = Vec::new();
    let mut data: Vec<DataMsg> = Vec::new();
    for (idx, msg) in log.messages.iter().enumerate() {
        if msg.type_id == isbh_type {
            if idx % 2048 == 0 {
                ctl.checkpoint()?;
            }
            let Some(n) = read_spec_f64(log, msg, &s_n) else {
                continue;
            };
            let Some(kind) = read_spec_f64(log, msg, &s_type) else {
                continue;
            };
            let Some(inst) = read_spec_f64(log, msg, &s_instance) else {
                continue;
            };
            let Some(mul) = read_spec_f64(log, msg, &s_mul) else {
                continue;
            };
            let Some(cnt) = read_spec_f64(log, msg, &s_smp_cnt) else {
                continue;
            };
            let Some(rate) = read_spec_f64(log, msg, &s_smp_rate) else {
                continue;
            };
            let Some(sus) = read_spec_f64(log, msg, &s_sus) else {
                continue;
            };
            headers.push(Hdr {
                n: n.round() as i64,
                kind: kind.round() as i64,
                instance: if inst.is_finite() && inst >= 0.0 {
                    inst.round() as usize
                } else {
                    0
                },
                mul,
                smp_cnt: if cnt.is_finite() && cnt > 0.0 {
                    cnt.round() as usize
                } else {
                    0
                },
                smp_rate: rate,
                sample_us: sus,
            });
        } else if msg.type_id == isbd_type {
            if idx % 2048 == 0 {
                ctl.checkpoint()?;
            }
            let Some(n) = read_spec_f64(log, msg, &s_bn) else {
                continue;
            };
            let Some(seq) = read_spec_f64(log, msg, &s_seq) else {
                continue;
            };
            let (Some(x), Some(y), Some(z)) = (
                isbd_array(log, msg, &s_x),
                isbd_array(log, msg, &s_y),
                isbd_array(log, msg, &s_z),
            ) else {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_filter.filter_review.isbd_array_layout_unsupported"
                )));
            };
            data.push(DataMsg {
                n: n.round() as i64,
                seqno: seq.round() as i64,
                x,
                y,
                z,
            });
        }
    }
    if headers.is_empty() || data.is_empty() {
        return Ok(Vec::new());
    }

    let mut inst_map: BTreeMap<usize, Vec<Batch>> = BTreeMap::new();
    let mut max_instance = 0usize;
    let mut data_index = 0usize;
    'headers: for h in &headers {
        if h.kind != 1 {
            continue; // 只关心陀螺
        }
        max_instance = max_instance.max(h.instance);
        let seq = h.n;
        while data_index < data.len() && data[data_index].n != seq {
            data_index += 1;
        }
        if data_index >= data.len() {
            push_unique(
                warnings,
                i18n::tr!("be.lt_filter.filter_review.isbd_data_ends_early", "seq" => seq),
            );
            break 'headers;
        }
        let num_samples = h.smp_cnt;
        let num_data_msg = num_samples.div_ceil(32);
        let mut x = Vec::with_capacity(num_data_msg * 32);
        let mut y = Vec::with_capacity(num_data_msg * 32);
        let mut z = Vec::with_capacity(num_data_msg * 32);
        let mut complete = true;
        for j in 0..num_data_msg {
            if data_index >= data.len()
                || data[data_index].n != seq
                || data[data_index].seqno != j as i64
            {
                complete = false;
                break;
            }
            x.extend_from_slice(&data[data_index].x);
            y.extend_from_slice(&data[data_index].y);
            z.extend_from_slice(&data[data_index].z);
            data_index += 1;
        }
        if !complete || x.len() < num_samples {
            push_unique(
                warnings,
                i18n::tr!("be.lt_filter.filter_review.isbd_incomplete", "seq" => seq),
            );
            break 'headers;
        }
        x.truncate(num_samples);
        y.truncate(num_samples);
        z.truncate(num_samples);
        let mul = if h.mul.is_finite() && h.mul != 0.0 {
            1.0 / h.mul
        } else {
            1.0
        };
        for v in &mut x {
            *v *= mul;
        }
        for v in &mut y {
            *v *= mul;
        }
        for v in &mut z {
            *v *= mul;
        }
        inst_map.entry(h.instance).or_default().push(Batch {
            sample_time: h.sample_us * 1e-6,
            sample_rate: h.smp_rate,
            x,
            y,
            z,
        });
    }
    if inst_map.is_empty() {
        return Ok(Vec::new());
    }

    let doing_rate = (bat_opt & 1) != 0;
    let doing_post = (bat_opt & 2) != 0;
    let pre_post = (bat_opt & 4) != 0;
    let mut use_instance_offset = pre_post || (doing_post && doing_rate);
    if !use_instance_offset && max_instance >= num_gyro {
        push_unique(
            warnings,
            i18n::tr!("be.lt_filter.filter_review.batch_pre_post_assumed"),
        );
        use_instance_offset = true;
    }
    let mut out = Vec::new();
    for (instance, batches) in inst_map {
        let (sensor, post) = if use_instance_offset && instance >= num_gyro {
            (instance - num_gyro, true)
        } else {
            (instance, doing_post && !pre_post)
        };
        if sensor >= 3 {
            continue;
        }
        out.push(GyroData {
            sensor_num: sensor,
            post_filter: post,
            batches,
        });
    }
    out.sort_by_key(|d| (d.sensor_num, d.post_filter));
    Ok(out)
}

/// 某传感器在 IMU 消息里记录的平均陀螺采样率（GHz）。
fn mean_imu_gyro_rate(log: &LogFile, sensor: usize) -> Option<f64> {
    let fmt = log.format_by_name("IMU")?;
    let spec_i = field_spec(log, "IMU", "I");
    let spec_ghz = field_spec(log, "IMU", "GHz")?;
    let mut sum = 0.0;
    let mut n = 0usize;
    for msg in &log.messages {
        if msg.type_id != fmt.type_id {
            continue;
        }
        let inst = spec_i
            .as_ref()
            .and_then(|s| read_spec_f64(log, msg, s))
            .unwrap_or(0.0);
        let inst = if inst.is_finite() {
            inst.round() as i64
        } else {
            0
        };
        if inst != sensor as i64 {
            continue;
        }
        if let Some(v) = read_spec_f64(log, msg, &spec_ghz) {
            if v.is_finite() {
                sum += v;
                n += 1;
            }
        }
    }
    if n > 0 { Some(sum / n as f64) } else { None }
}

// ---------------------------------------------------------------------------------------------
// 单数据集 FFT（一次性算全部窗口；等价上游 run_batch_fft）
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FftResult {
    bins: Vec<f64>,
    time: Vec<f64>,
    avg_fs: f64,
    window_size: usize,
    resolution: f64,
    corr_linear: f64,
    corr_energy: f64,
    psd_window_correction: f64,
    quant_noise: f64,
    /// frames[window][axis][bin] = 单边幅值（2/N，DC/Nyquist 为 1/N）
    frames: Vec<[Vec<f64>; 3]>,
}

fn build_fft(
    data: &GyroData,
    is_batch: bool,
    window_size_param: usize,
    windows_per_batch: i64,
    ctl: &mut Ctl<'_>,
) -> Result<Option<FftResult>, ToolError> {
    let Some(first) = data.batches.first() else {
        return Ok(None);
    };
    let window_size: usize = if is_batch {
        let num_points = first.x.len();
        if num_points == 0 {
            return Ok(None);
        }
        let denom = 1.0 + ((windows_per_batch - 1) as f64) * 0.5;
        let ws = (num_points as f64 / denom).floor();
        if ws < 16.0 || ws > 1_048_576.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.batch_fft_window_derivation_failed",
                "num_points" => num_points,
                "windows_per_batch" => windows_per_batch,
                "ws" => ws
            )));
        }
        let ws = ws as usize;
        if !ws.is_power_of_two() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.batch_fft_window_not_power_of_two",
                "ws" => ws,
                "num_points" => num_points,
                "windows_per_batch" => windows_per_batch
            )));
        }
        ws
    } else {
        if !window_size_param.is_power_of_two() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.window_size_power_of_two",
                "value" => window_size_param
            )));
        }
        window_size_param
    };

    // 平均采样时间：与上游一致，对每个有效 batch 都累加 data_set[0].sample_rate
    let mut sample_rate_sum = 0.0f64;
    let mut sample_rate_count = 0usize;
    for b in &data.batches {
        if b.x.len() < window_size {
            continue;
        }
        sample_rate_count += 1;
        sample_rate_sum += first.sample_rate;
    }
    if sample_rate_count == 0 || sample_rate_sum <= 0.0 || !sample_rate_sum.is_finite() {
        return Ok(None);
    }
    let sample_time = sample_rate_count as f64 / sample_rate_sum;
    let avg_fs = 1.0 / sample_time;
    let resolution = avg_fs / window_size as f64;
    let real_len = window_size / 2 + 1;
    let bins: Vec<f64> = (0..real_len)
        .map(|i| i as f64 / (window_size as f64 * sample_time))
        .collect();

    let win = hanning(window_size);
    let win_mean = win.iter().sum::<f64>() / window_size as f64;
    let win_ms = win.iter().map(|w| w * w).sum::<f64>() / window_size as f64;
    let corr_linear = if win_mean > 0.0 { 1.0 / win_mean } else { 1.0 };
    let corr_energy = if win_ms > 0.0 {
        1.0 / win_ms.sqrt()
    } else {
        1.0
    };
    let psd_window_correction = (corr_energy * corr_energy * 0.5) / resolution;
    let quant_noise = if is_batch {
        1.0 / (3.0f64.sqrt() * 2.0f64.powf(15.5))
    } else {
        0.0
    };

    let window_spacing = ((window_size as f64) * 0.5).round() as usize;
    let window_spacing = window_spacing.max(1);
    let mut frames: Vec<[Vec<f64>; 3]> = Vec::new();
    let mut times: Vec<f64> = Vec::new();
    for (bi, b) in data.batches.iter().enumerate() {
        if b.x.len() < window_size {
            continue;
        }
        ctl.checkpoint()?;
        let num_windows = (b.x.len() - window_size) / window_spacing + 1;
        for w in 0..num_windows {
            let start = w * window_spacing;
            let end = start + window_size;
            let ax = fft_amplitudes(&b.x[start..end], &win);
            let ay = fft_amplitudes(&b.y[start..end], &win);
            let az = fft_amplitudes(&b.z[start..end], &win);
            if ax.len() != real_len || ay.len() != real_len || az.len() != real_len {
                continue;
            }
            let center = start as f64 + window_size as f64 * 0.5;
            times.push(center * sample_time + b.sample_time);
            frames.push([ax, ay, az]);
        }
        let _ = bi;
    }
    if frames.is_empty() {
        return Ok(None);
    }
    Ok(Some(FftResult {
        bins,
        time: times,
        avg_fs,
        window_size,
        resolution,
        corr_linear,
        corr_energy,
        psd_window_correction,
        quant_noise,
        frames,
    }))
}

/// 上游 `find_start_index` / `find_end_index` + redraw 的 +1；返回 [start, end_exclusive)。
fn window_range(time: &[f64], start_s: f64, end_s: f64) -> (usize, usize) {
    let n = time.len();
    if n == 0 {
        return (0, 0);
    }
    let mut start_index = 0usize;
    for (j, t) in time.iter().enumerate() {
        if *t < start_s {
            start_index = j;
        }
    }
    let mut end_index = 0usize;
    for (j, t) in time.iter().enumerate().take(n.saturating_sub(1)) {
        if *t <= end_s {
            end_index = j + 1;
        }
    }
    let end_excl = (end_index + 1).min(n);
    (start_index.min(n), end_excl)
}

// ---------------------------------------------------------------------------------------------
// 滤波器：低通 biquad、谐波陷波（含 MultiNotch）、跟踪源
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a0: f64,
    a1: f64,
    a2: f64,
    center_hz: f64,
    bandwidth_hz: f64,
    attenuation_db: f64,
    a_factor: f64,
    q: f64,
    harmonic: usize,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a0: 1.0,
            a1: 0.0,
            a2: 0.0,
            center_hz: 0.0,
            bandwidth_hz: 0.0,
            attenuation_db: 0.0,
            a_factor: 1.0,
            q: 0.0,
            harmonic: 0,
        }
    }
    /// H(z) = (b0 + b1 z^-1 + b2 z^-2) / (a0 + a1 z^-1 + a2 z^-2)，z^-1 由调用方给出。
    #[inline]
    fn eval_z(&self, z1: C) -> C {
        if self.a0 == 0.0 {
            return C::ONE;
        }
        let z2 = z1.mul(z1);
        let num = C::new(self.b0, 0.0)
            .add(C::new(self.b1, 0.0).mul(z1))
            .add(C::new(self.b2, 0.0).mul(z2));
        let den = C::new(self.a0, 0.0)
            .add(C::new(self.a1, 0.0).mul(z1))
            .add(C::new(self.a2, 0.0).mul(z2));
        num.div(den)
    }
}

/// 上游 `DigitalBiquadFilter(freq)`：二阶 Butterworth 低通。
fn lowpass_biquad(hz: f64, fs: f64) -> Biquad {
    if !hz.is_finite() || hz <= 0.0 || !fs.is_finite() || fs <= 2.0 * hz {
        return Biquad::identity();
    }
    let fr = fs / hz;
    let ohm = (PI / fr).tan();
    let c = 1.0 + 2.0 * (PI / 4.0).cos() * ohm + ohm * ohm;
    let b0 = ohm * ohm / c;
    let b1 = 2.0 * b0;
    let b2 = b0;
    let a1 = 2.0 * (ohm * ohm - 1.0) / c;
    let a2 = (1.0 - 2.0 * (PI / 4.0).cos() * ohm + ohm * ohm) / c;
    Biquad {
        b0,
        b1,
        b2,
        a0: 1.0,
        a1,
        a2,
        center_hz: hz,
        bandwidth_hz: 0.0,
        attenuation_db: 0.0,
        a_factor: 1.0,
        q: 0.0,
        harmonic: 0,
    }
}

/// 上游 `NotchFilter.transfer` 的单只 biquad；None 表示该只被跳过（无衰减）。
#[allow(clippy::too_many_arguments)]
fn notch_biquad(
    base_center: f64,
    harmonic: usize,
    att_db: f64,
    bandwidth_hz: f64,
    min_freq: f64,
    spread_mul: f64,
    fs: f64,
) -> Option<Biquad> {
    let harmonic_mul = harmonic as f64;
    let mut center_freq_hz = base_center * harmonic_mul;
    if center_freq_hz <= 0.5 * bandwidth_hz || center_freq_hz >= 0.5 * fs {
        return None;
    }
    let a0 = 10.0f64.powf(-att_db / 40.0);
    let mut a = a0;
    if center_freq_hz < min_freq {
        let disable_freq = min_freq * 0.25;
        if center_freq_hz < disable_freq {
            return None;
        }
        let ratio = (center_freq_hz - disable_freq) / (min_freq - disable_freq);
        a = 1.0 + (a - 1.0) * ratio;
    }
    center_freq_hz = center_freq_hz.max(min_freq) * spread_mul;
    // 上游在此处不做保护；这里对会算出 NaN 的退化情形按「不衰减」处理。
    if !center_freq_hz.is_finite()
        || center_freq_hz <= 0.5 * bandwidth_hz
        || center_freq_hz >= 0.5 * fs
    {
        return None;
    }
    let octaves = (center_freq_hz / (center_freq_hz - bandwidth_hz * 0.5)).log2() * 2.0;
    let two_oct = octaves.exp2();
    if !two_oct.is_finite() || two_oct <= 1.0 {
        return None;
    }
    let q = two_oct.sqrt() / (two_oct - 1.0);
    let a_sq = a * a;
    let omega = 2.0 * PI * center_freq_hz / fs;
    let alpha = omega.sin() / (2.0 * q);
    let b0 = 1.0 + alpha * a_sq;
    let b1 = -2.0 * omega.cos();
    let b2 = 1.0 - alpha * a_sq;
    let a0c = 1.0 + alpha;
    let a1 = b1;
    let a2 = 1.0 - alpha;
    Some(Biquad {
        b0,
        b1,
        b2,
        a0: a0c,
        a1,
        a2,
        center_hz: center_freq_hz,
        bandwidth_hz,
        attenuation_db: if a > 0.0 { -40.0 * a.log10() } else { 0.0 },
        a_factor: a,
        q,
        harmonic,
    })
}

#[derive(Clone, Debug, PartialEq)]
enum TrackingKind {
    Disabled,
    Static,
    Throttle,
    FftFixed,
    FftPk,
    Unsupported,
}

#[derive(Clone, Debug)]
struct NotchModel {
    slot: usize,
    prefix: &'static str,
    enabled: bool,
    effective_enabled: bool,
    mode: u32,
    freq: f64,
    bw: f64,
    att: f64,
    min_ratio: f64,
    harmonics_mask: u32,
    opts: u32,
    esc_mask: u32,
    version: u32,
    num_composite: u32,
    tracking: TrackingKind,
    tracking_label: String,
    /// 每个 FFT 窗口的有效基频（中心频率 = target × harmonic_mul）。
    target_centers: Vec<f64>,
    warnings: Vec<String>,
}

impl NotchModel {
    fn target_at(&self, j: usize) -> f64 {
        self.target_centers
            .get(j)
            .copied()
            .or_else(|| self.target_centers.last().copied())
            .unwrap_or(self.freq)
    }
    fn min_freq(&self, harmonic: usize) -> f64 {
        if self.version == 1 {
            return 0.0;
        }
        let m = self.freq * self.min_ratio;
        if self.opts & 32 != 0 {
            m * harmonic as f64
        } else {
            m
        }
    }
    /// 所有有效 biquad（按 harmonic / composite 顺序）在给定基频与采样率下。
    fn biquads(&self, fs: f64, base_center: f64) -> Vec<Biquad> {
        let mut out = Vec::new();
        for bit in 0..16usize {
            if self.harmonics_mask & (1u32 << bit) == 0 {
                continue;
            }
            let harmonic = bit + 1;
            let min_freq = self.min_freq(harmonic);
            if self.num_composite <= 1 {
                if let Some(b) = notch_biquad(
                    base_center,
                    harmonic,
                    self.att,
                    self.bw * harmonic as f64,
                    min_freq,
                    1.0,
                    fs,
                ) {
                    out.push(b);
                }
            } else {
                let notch_spread = if self.freq != 0.0 {
                    self.bw / (32.0 * self.freq)
                } else {
                    0.0
                };
                let bw_scaled = self.bw * harmonic as f64 / self.num_composite as f64;
                let mut spreads: Vec<f64> = vec![1.0 - notch_spread, 1.0 + notch_spread];
                if self.num_composite >= 3 {
                    spreads.push(1.0);
                }
                if self.num_composite == 5 {
                    spreads.push(1.0 - 2.0 * notch_spread);
                    spreads.push(1.0 + 2.0 * notch_spread);
                }
                for sp in spreads {
                    if let Some(b) =
                        notch_biquad(base_center, harmonic, self.att, bw_scaled, min_freq, sp, fs)
                    {
                        out.push(b);
                    }
                }
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
struct FilterModel {
    version: u32,
    lowpass_hz: f64,
    fs: f64,
    notches: Vec<NotchModel>,
    warnings: Vec<String>,
}

impl FilterModel {
    fn is_dynamic(&self) -> bool {
        for n in &self.notches {
            if !n.effective_enabled || n.target_centers.len() < 2 {
                continue;
            }
            let first = n.target_centers[0];
            if n.target_centers.iter().any(|t| (t - first).abs() > 1e-9) {
                return true;
            }
        }
        false
    }
}

struct TimeSeries {
    t: Vec<f64>,
    v: Vec<f64>,
}

fn series_seconds(log: &LogFile, msg: &str, field: &str) -> Option<TimeSeries> {
    let s = log.series(msg, field);
    if s.is_empty() {
        return None;
    }
    Some(TimeSeries {
        t: s.iter().map(|(t, _)| *t as f64 * 1e-6).collect(),
        v: s.iter().map(|(_, v)| *v).collect(),
    })
}

/// 与上游 `linear_interp` 相同：两端钳制、之间线性插值。
fn interp_at(ts: &TimeSeries, query: &[f64]) -> Vec<f64> {
    if ts.t.is_empty() {
        return vec![0.0; query.len()];
    }
    let last = ts.t.len() - 1;
    let mut out = Vec::with_capacity(query.len());
    for &q in query {
        if q <= ts.t[0] {
            out.push(ts.v[0]);
        } else if q >= ts.t[last] {
            out.push(ts.v[last]);
        } else {
            let mut lo = 0usize;
            let mut hi = last;
            while hi - lo > 1 {
                let mid = (lo + hi) / 2;
                if ts.t[mid] <= q {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let ratio = (q - ts.t[lo]) / (ts.t[hi] - ts.t[lo]);
            out.push(ts.v[lo] + (ts.v[hi] - ts.v[lo]) * ratio);
        }
    }
    out
}

fn static_target(freq: f64, version: u32) -> f64 {
    if version >= 2 { freq.abs() } else { freq }
}

fn throttle_target(freq: f64, reference: f64, min_ratio: f64, version: u32, thrust: f64) -> f64 {
    if reference == 0.0 {
        return freq;
    }
    let motors_throttle = thrust.max(0.0);
    let throttle_norm = (motors_throttle / reference).sqrt();
    if version >= 2 {
        (freq * throttle_norm).abs()
    } else {
        freq * throttle_norm.max(min_ratio)
    }
}

fn fft_target(freq: f64, reference: f64, version: u32, tracked: f64) -> f64 {
    if reference == 0.0 {
        return freq;
    }
    if version >= 2 {
        tracked.abs()
    } else {
        tracked.max(freq)
    }
}

/// 构建一个槽的模型。返回 NotchModel 与需要向顶层/模型传播的警告。
fn build_notch(
    slot: usize,
    prefix: &'static str,
    params: &BTreeMap<String, f64>,
    version: u32,
    window_times: &[f64],
    log: &LogFile,
) -> NotchModel {
    let get = |suffix: &str| {
        params
            .get(&format!("{prefix}{suffix}"))
            .copied()
            .unwrap_or(0.0)
    };
    let enabled = get("ENABLE") > 0.0;
    let mode_raw = get("MODE");
    let mode = if mode_raw.is_finite() && (0.0..=5.0).contains(&mode_raw) {
        mode_raw.round() as u32
    } else {
        0
    };
    let freq = get("FREQ");
    let bw = get("BW");
    let att = get("ATT");
    let reference = get("REF");
    let min_ratio = get("FM_RAT");
    let harmonics_mask = if get("HMNCS") > 0.0 {
        get("HMNCS").round() as u32
    } else {
        0
    };
    let opts = if get("OPTS") > 0.0 {
        get("OPTS").round() as u32
    } else {
        0
    };
    let esc_mask = if get("ESCMSK") > 0.0 {
        get("ESCMSK").round() as u32
    } else {
        0
    };
    let num_composite = if opts & 1 != 0 {
        2
    } else if opts & 16 != 0 {
        3
    } else if opts & 64 != 0 {
        if version >= 4 { 5 } else { 1 }
    } else {
        1
    };
    let nwin = window_times.len().max(1);
    let fallback = static_target(freq, version);
    let mut warnings: Vec<String> = Vec::new();
    let mut effective = enabled;
    let mut tracking = TrackingKind::Disabled;
    let mut tracking_label = i18n::tr!("be.lt_filter.filter_review.tracking_disabled");
    let mut targets = vec![fallback; nwin];

    if enabled {
        if num_composite == 1 && opts & 64 != 0 && version < 4 {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_review.opts_bit6_quintuple_notch_v4_only"
            ));
        }
        match mode {
            0 => {
                tracking = TrackingKind::Static;
                tracking_label = i18n::tr!(
                    "be.lt_filter.filter_review.tracking_static",
                    "hz" => format!("{fallback:.6}")
                );
                targets = vec![fallback; nwin];
            }
            1 => {
                let source = if let Some(ts) = series_seconds(log, "RATE", "AOut") {
                    Some(("RATE.AOut", ts))
                } else {
                    series_seconds(log, "CTUN", "ThO").map(|ts| ("CTUN.ThO", ts))
                };
                match source {
                    Some((name, ts)) => {
                        let interp = interp_at(&ts, window_times);
                        if window_times.is_empty() {
                            targets = vec![throttle_target(
                                freq, reference, min_ratio, version, ts.v[0],
                            )];
                        } else {
                            targets = interp
                                .iter()
                                .map(|&u| throttle_target(freq, reference, min_ratio, version, u))
                                .collect();
                        }
                        tracking = TrackingKind::Throttle;
                        tracking_label = i18n::tr!(
                            "be.lt_filter.filter_review.tracking_throttle",
                            "source" => name,
                            "reference" => reference,
                            "fm_rat" => min_ratio
                        );
                    }
                    None => {
                        tracking = TrackingKind::Unsupported;
                        tracking_label =
                            i18n::tr!("be.lt_filter.filter_review.tracking_throttle_missing_data");
                        effective = false;
                        warnings.push(i18n::tr!(
                            "be.lt_filter.filter_review.mode1_throttle_missing_data_warning",
                            "prefix" => prefix
                        ));
                    }
                }
            }
            4 => {
                let dynamic = opts & 2 != 0;
                let ftn1 = series_seconds(log, "FTN1", "PkAvg");
                let ftn2_present = log.format_by_name("FTN2").is_some() && log.count_of("FTN2") > 0;
                if dynamic {
                    if !ftn2_present {
                        tracking = TrackingKind::Unsupported;
                        tracking_label = i18n::tr!(
                            "be.lt_filter.filter_review.tracking_fft_multi_peak_missing_ftn2"
                        );
                        effective = false;
                        warnings.push(i18n::tr!(
                            "be.lt_filter.filter_review.mode4_dynamic_multi_peak_missing_ftn2",
                            "prefix" => prefix
                        ));
                    } else {
                        tracking = TrackingKind::Unsupported;
                        tracking_label = i18n::tr!(
                            "be.lt_filter.filter_review.tracking_fft_dynamic_multi_peak_unimplemented"
                        );
                        effective = false;
                        warnings.push(i18n::tr!(
                            "be.lt_filter.filter_review.mode4_dynamic_multi_peak_not_portable",
                            "prefix" => prefix
                        ));
                    }
                } else if let Some(ts) = ftn1 {
                    if reference == 0.0 {
                        tracking = TrackingKind::FftFixed;
                        tracking_label = i18n::tr!(
                            "be.lt_filter.filter_review.tracking_fft_fixed",
                            "hz" => format!("{fallback:.6}")
                        );
                        targets = vec![fallback; nwin];
                    } else {
                        let interp = interp_at(&ts, window_times);
                        if window_times.is_empty() {
                            targets = vec![fft_target(freq, reference, version, ts.v[0])];
                        } else {
                            targets = interp
                                .iter()
                                .map(|&v| fft_target(freq, reference, version, v))
                                .collect();
                        }
                        tracking = TrackingKind::FftPk;
                        tracking_label = i18n::tr!(
                            "be.lt_filter.filter_review.tracking_fft_interpolated",
                            "reference" => reference
                        );
                    }
                } else {
                    tracking = TrackingKind::Unsupported;
                    tracking_label =
                        i18n::tr!("be.lt_filter.filter_review.tracking_fft_missing_ftn1");
                    effective = false;
                    warnings.push(i18n::tr!(
                        "be.lt_filter.filter_review.mode4_fft_missing_ftn1",
                        "prefix" => prefix
                    ));
                }
            }
            2 | 5 => {
                tracking = TrackingKind::Unsupported;
                tracking_label = i18n::tr!(
                    "be.lt_filter.filter_review.tracking_rpm_unimplemented",
                    "mode" => mode
                );
                effective = false;
                warnings.push(i18n::tr!(
                    "be.lt_filter.filter_review.mode_rpm_not_portable",
                    "prefix" => prefix,
                    "mode" => mode
                ));
            }
            3 => {
                tracking = TrackingKind::Unsupported;
                tracking_label = i18n::tr!("be.lt_filter.filter_review.tracking_esc_unimplemented");
                effective = false;
                warnings.push(i18n::tr!(
                    "be.lt_filter.filter_review.mode3_esc_not_portable",
                    "prefix" => prefix
                ));
            }
            _ => {
                tracking = TrackingKind::Unsupported;
                tracking_label = i18n::tr!("be.lt_filter.filter_review.tracking_unknown_mode");
                effective = false;
                warnings.push(i18n::tr!(
                    "be.lt_filter.filter_review.mode_invalid",
                    "prefix" => prefix,
                    "mode" => mode_raw
                ));
            }
        }
        if effective && (!freq.is_finite() || freq <= 0.0 || !bw.is_finite() || bw <= 0.0) {
            warnings.push(i18n::tr!(
                "be.lt_filter.filter_review.notch_invalid_freq_bw",
                "prefix" => prefix,
                "freq" => freq,
                "bw" => bw
            ));
            effective = false;
        }
    }

    NotchModel {
        slot,
        prefix,
        enabled,
        effective_enabled: effective,
        mode,
        freq,
        bw,
        att,
        min_ratio,
        harmonics_mask,
        opts,
        esc_mask,
        version,
        num_composite,
        tracking,
        tracking_label,
        target_centers: targets,
        warnings,
    }
}

fn build_filter_model(
    params: &BTreeMap<String, f64>,
    version: u32,
    fs: f64,
    window_times: &[f64],
    log: &LogFile,
) -> FilterModel {
    let mut warnings = Vec::new();
    let lp_raw = params.get("INS_GYRO_FILTER").copied().unwrap_or(0.0);
    let lowpass_hz = if lp_raw > 0.0 && lp_raw < fs * 0.5 {
        lp_raw
    } else if lp_raw > 0.0 {
        warnings.push(i18n::tr!(
            "be.lt_filter.filter_review.lowpass_not_below_nyquist",
            "value" => lp_raw,
            "nyquist" => format!("{:.3}", fs * 0.5)
        ));
        0.0
    } else {
        0.0
    };
    let mut notches = Vec::with_capacity(4);
    for (slot, prefix) in NOTCH_PREFIXES.iter().enumerate() {
        let n = build_notch(slot, prefix, params, version, window_times, log);
        for w in &n.warnings {
            warnings.push(format!("[{prefix}] {w}"));
        }
        notches.push(n);
    }
    FilterModel {
        version,
        lowpass_hz,
        fs,
        notches,
        warnings,
    }
}

struct PreparedFilter {
    lowpass: Option<Biquad>,
    /// per_window[window] = 该窗口下所有启用陷波的 biquad（固定顺序）。
    per_window: Vec<Vec<Biquad>>,
}

fn prepare_filter(model: &FilterModel) -> PreparedFilter {
    let nwin = model
        .notches
        .iter()
        .map(|n| n.target_centers.len())
        .max()
        .unwrap_or(1)
        .max(1);
    let lowpass = if model.lowpass_hz > 0.0 {
        Some(lowpass_biquad(model.lowpass_hz, model.fs))
    } else {
        None
    };
    let mut per_window = Vec::with_capacity(nwin);
    for j in 0..nwin {
        let mut v = Vec::new();
        for n in &model.notches {
            if n.effective_enabled {
                v.extend(n.biquads(model.fs, n.target_at(j)));
            }
        }
        per_window.push(v);
    }
    PreparedFilter {
        lowpass,
        per_window,
    }
}

#[inline]
fn prepared_gain(prep: &PreparedFilter, z1: C, window_idx: usize) -> C {
    let mut h = C::ONE;
    if let Some(lp) = &prep.lowpass {
        h = h.mul(lp.eval_z(z1));
    }
    if !prep.per_window.is_empty() {
        let idx = window_idx.min(prep.per_window.len() - 1);
        for b in &prep.per_window[idx] {
            h = h.mul(b.eval_z(z1));
        }
    }
    h
}

// ---------------------------------------------------------------------------------------------
// Bode（与上游 calculate_transfer_function/redraw_post_estimate_and_bode 同口径）
// ---------------------------------------------------------------------------------------------

fn bode_grid(max_freq: f64) -> Vec<f64> {
    if !max_freq.is_finite() || max_freq <= 0.0 {
        return vec![0.0];
    }
    let step = 0.05;
    let len = ((max_freq - 0.0) / step).floor() as usize + 1;
    let mut out = Vec::with_capacity(len);
    let mut val = 0.0;
    for _ in 0..len {
        out.push(val);
        val += step;
    }
    out
}

/// 返回 (mean |H|, mean unwrapped phase deg)，长度均为 freq_grid.len()。
fn compute_bode_means(
    model: &FilterModel,
    prep: &PreparedFilter,
    freq_grid: &[f64],
    used: (usize, usize),
    ctl: &mut Ctl<'_>,
) -> Result<(Vec<f64>, Vec<f64>), ToolError> {
    let n = freq_grid.len();
    if n == 0 || used.1 <= used.0 {
        return Ok((Vec::new(), Vec::new()));
    }
    let z: Vec<C> = freq_grid
        .iter()
        .map(|&f| {
            let w = 2.0 * PI * f / model.fs;
            C::new(w.cos(), -w.sin())
        })
        .collect();
    let dynamic = model.is_dynamic();
    let windows: Vec<usize> = if dynamic {
        (used.0..used.1).collect()
    } else {
        vec![used.0]
    };
    let mut amp_sum = vec![0.0f64; n];
    let mut phase_sum = vec![0.0f64; n];
    for (wi, &j) in windows.iter().enumerate() {
        if wi % 4 == 0 {
            ctl.checkpoint()?;
        }
        // 逐频点 H 与相位解卷绕（get_phase 的 ±45° / 315° 规则）
        let mut prev_raw = 0.0f64;
        let mut unwrapped = 0.0f64;
        for k in 0..n {
            let h = prepared_gain(prep, z[k], j);
            amp_sum[k] += h.abs();
            let raw_phase = h.arg_deg();
            if k == 0 {
                unwrapped = raw_phase;
            } else {
                let mut diff = raw_phase - prev_raw;
                if diff >= 315.0 {
                    diff -= 360.0;
                } else if diff <= -45.0 {
                    diff += 360.0;
                }
                unwrapped += diff;
            }
            phase_sum[k] += unwrapped;
            prev_raw = raw_phase;
        }
    }
    let count = windows.len() as f64;
    let amp = amp_sum.iter().map(|s| s / count).collect();
    let phase = phase_sum.iter().map(|s| s / count).collect();
    Ok((amp, phase))
}

/// 在给定频率上计算（对时间窗内窗口平均的）幅值 dB 与相位；用于 attenuation_at_hz / 调试。
fn gain_db_at(model: &FilterModel, prep: &PreparedFilter, used: (usize, usize), hz: f64) -> f64 {
    let w = 2.0 * PI * hz / model.fs;
    let z1 = C::new(w.cos(), -w.sin());
    let dynamic = model.is_dynamic();
    let mut sum = 0.0;
    let mut count = 0usize;
    if dynamic {
        for j in used.0..used.1 {
            sum += prepared_gain(prep, z1, j).abs();
            count += 1;
        }
    } else {
        sum = prepared_gain(prep, z1, used.0).abs();
        count = 1;
    }
    if count == 0 || sum <= 0.0 {
        return f64::NAN;
    }
    20.0 * (sum / count as f64).log10()
}

// ---------------------------------------------------------------------------------------------
// PSD / 幅值平均 / 频段指标
// ---------------------------------------------------------------------------------------------

fn psd_from_frames(f: &FftResult, range: (usize, usize), axis: usize) -> Vec<f64> {
    let real = f.bins.len();
    let mut sum = vec![0.0f64; real];
    for frame in f
        .frames
        .iter()
        .take(range.1.min(f.frames.len()))
        .skip(range.0)
    {
        if let Some(vals) = frame.get(axis) {
            for (k, a) in vals.iter().enumerate().take(real) {
                let a = if a.is_finite() { *a } else { 0.0 };
                sum[k] += a * a;
            }
        }
    }
    let count = (range.1.saturating_sub(range.0)).max(1) as f64;
    sum.iter()
        .map(|s| s * f.psd_window_correction / count)
        .collect()
}

fn amp_from_frames(f: &FftResult, range: (usize, usize), axis: usize) -> Vec<f64> {
    let real = f.bins.len();
    let mut sum = vec![0.0f64; real];
    for frame in f
        .frames
        .iter()
        .take(range.1.min(f.frames.len()))
        .skip(range.0)
    {
        if let Some(vals) = frame.get(axis) {
            for (k, a) in vals.iter().enumerate().take(real) {
                let a = if a.is_finite() { *a } else { 0.0 };
                sum[k] += a;
            }
        }
    }
    let count = (range.1.saturating_sub(range.0)).max(1) as f64;
    sum.iter().map(|s| s * f.corr_linear / count).collect()
}

/// 每个窗口、每个 FFT bin 上的 |H|（仅使用 window_range 内的窗口）。
fn attenuation_matrix(
    prep: &PreparedFilter,
    bins: &[f64],
    fs: f64,
    range: (usize, usize),
) -> Vec<Vec<f64>> {
    let z: Vec<C> = bins
        .iter()
        .map(|&f| {
            let w = 2.0 * PI * f / fs;
            C::new(w.cos(), -w.sin())
        })
        .collect();
    let mut out = Vec::with_capacity(range.1.saturating_sub(range.0));
    for j in range.0..range.1 {
        let row: Vec<f64> = z
            .iter()
            .map(|&z1| prepared_gain(prep, z1, j).abs())
            .collect();
        out.push(row);
    }
    out
}

/// 上游后滤波预测（PSD 域）：(x - q)·|H| + q，再平方平均并乘窗校正。
fn estimated_psd(
    f: &FftResult,
    range: (usize, usize),
    att: &[Vec<f64>],
    axis: usize,
    quant_correction: f64,
) -> Vec<f64> {
    let real = f.bins.len();
    let mut sum = vec![0.0f64; real];
    for (u, j) in (range.0..range.1.min(f.frames.len())).enumerate() {
        let Some(row) = att.get(u) else { continue };
        if let Some(frame) = f.frames[j].get(axis) {
            for k in 0..real.min(row.len()).min(frame.len()) {
                let x = if frame[k].is_finite() { frame[k] } else { 0.0 };
                let filtered = (x - quant_correction) * row[k] + quant_correction;
                sum[k] += filtered * filtered;
            }
        }
    }
    let count = (range.1.saturating_sub(range.0)).max(1) as f64;
    sum.iter()
        .map(|s| s * f.psd_window_correction / count)
        .collect()
}

fn estimated_amp(
    f: &FftResult,
    range: (usize, usize),
    att: &[Vec<f64>],
    axis: usize,
    quant_correction: f64,
) -> Vec<f64> {
    let real = f.bins.len();
    let mut sum = vec![0.0f64; real];
    for (u, j) in (range.0..range.1.min(f.frames.len())).enumerate() {
        let Some(row) = att.get(u) else { continue };
        if let Some(frame) = f.frames[j].get(axis) {
            for k in 0..real.min(row.len()).min(frame.len()) {
                let x = if frame[k].is_finite() { frame[k] } else { 0.0 };
                let filtered = (x - quant_correction) * row[k] + quant_correction;
                sum[k] += filtered;
            }
        }
    }
    let count = (range.1.saturating_sub(range.0)).max(1) as f64;
    sum.iter().map(|s| s * f.corr_linear / count).collect()
}

/// sqrt(Σ_{lo≤f≤hi} PSD(f)·Δf)；Δf 取相邻 bin 间隔（= fs/window_size）。
fn band_rms(psd: &[f64], bins: &[f64], lo: f64, hi: f64) -> f64 {
    if bins.len() < 2 {
        return 0.0;
    }
    let df = bins[1] - bins[0];
    let mut sum = 0.0;
    for (k, &f) in bins.iter().enumerate() {
        if f >= lo && f <= hi {
            if let Some(v) = psd.get(k) {
                if v.is_finite() && *v > 0.0 {
                    sum += *v;
                }
            }
        }
    }
    (sum * df).max(0.0).sqrt()
}

fn peak_in_band(psd: &[f64], bins: &[f64], band: (f64, f64)) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    for (k, &f) in bins.iter().enumerate() {
        if f < band.0 || f > band.1 {
            continue;
        }
        let Some(&p) = psd.get(k) else { continue };
        if !p.is_finite() || p < 0.0 {
            continue;
        }
        if best.map(|(_, bp)| p > bp).unwrap_or(true) {
            best = Some((f, p));
        }
    }
    best
}

fn peak_json(psd: &[f64], bins: &[f64], band: (f64, f64)) -> Value {
    match peak_in_band(psd, bins, band) {
        Some((f, p)) => json!({
            "hz": f,
            "psd_db": opt_num_to_json(db10(p)),
        }),
        None => Value::Null,
    }
}

fn rms_json(v: f64) -> Value {
    if v.is_finite() {
        json_num_or_null(v)
    } else {
        Value::Null
    }
}

#[derive(Clone)]
struct PreparedDataset {
    sensor: usize,
    post_filter: bool,
    gyro_rate: f64,
    fft: FftResult,
}

struct ChannelBase {
    sensor: usize,
    pre_idx: usize,
    post_idx: Option<usize>,
    pre_range: (usize, usize),
    post_range: Option<(usize, usize)>,
    gyro_rate: f64,
    model: FilterModel,
    pre_psd: [Vec<f64>; 3],
    post_psd: [Option<Vec<f64>>; 3],
    est_psd: [Vec<f64>; 3],
    amp_pre: [Vec<f64>; 3],
    amp_post: [Option<Vec<f64>>; 3],
    amp_est: [Vec<f64>; 3],
}

#[allow(clippy::too_many_arguments)]
fn build_channel_base(
    sensor: usize,
    pre_idx: usize,
    post_idx: Option<usize>,
    ffts: &[PreparedDataset],
    log: &LogFile,
    params: &BTreeMap<String, f64>,
    version: u32,
    start_s: f64,
    end_s: f64,
    warnings: &mut Vec<String>,
) -> Option<ChannelBase> {
    let pre = &ffts[pre_idx].fft;
    let pre_range = window_range(&pre.time, start_s, end_s);
    if pre_range.1 <= pre_range.0 {
        push_unique(
            warnings,
            i18n::tr!(
                "be.lt_filter.filter_review.pre_no_fft_windows_in_time_window",
                "sensor" => sensor,
                "start" => start_s,
                "end" => end_s,
                "window_size" => pre.window_size,
                "duration" => format!("{:.3}", pre.window_size as f64 / pre.avg_fs)
            ),
        );
        return None;
    }
    let mut post_range = None;
    let mut post_ok = None;
    if let Some(pi) = post_idx {
        let post = &ffts[pi].fft;
        let pr = window_range(&post.time, start_s, end_s);
        if pr.1 > pr.0 {
            post_range = Some(pr);
            post_ok = Some(pi);
        } else {
            push_unique(
                warnings,
                i18n::tr!(
                    "be.lt_filter.filter_review.post_no_fft_windows_post_logged_omitted",
                    "sensor" => sensor
                ),
            );
        }
    }
    let model = build_filter_model(params, version, pre.avg_fs, &pre.time, log);
    for w in &model.warnings {
        push_unique(warnings, w.clone());
    }
    let prep = prepare_filter(&model);
    let att = attenuation_matrix(&prep, &pre.bins, pre.avg_fs, pre_range);
    let q_psd = if pre.psd_window_correction > 0.0 {
        pre.quant_noise / pre.psd_window_correction.sqrt()
    } else {
        0.0
    };
    let q_amp = if pre.corr_linear > 0.0 {
        pre.quant_noise / pre.corr_linear
    } else {
        0.0
    };
    let mut pre_psd: [Vec<f64>; 3] = Default::default();
    let mut post_psd: [Option<Vec<f64>>; 3] = Default::default();
    let mut est_psd: [Vec<f64>; 3] = Default::default();
    let mut amp_pre: [Vec<f64>; 3] = Default::default();
    let mut amp_post: [Option<Vec<f64>>; 3] = Default::default();
    let mut amp_est: [Vec<f64>; 3] = Default::default();
    for a in 0..3 {
        pre_psd[a] = psd_from_frames(pre, pre_range, a);
        amp_pre[a] = amp_from_frames(pre, pre_range, a);
        est_psd[a] = estimated_psd(pre, pre_range, &att, a, q_psd);
        amp_est[a] = estimated_amp(pre, pre_range, &att, a, q_amp);
        if let (Some(pi), Some(pr)) = (post_ok, post_range) {
            let post = &ffts[pi].fft;
            post_psd[a] = Some(psd_from_frames(post, pr, a));
            amp_post[a] = Some(amp_from_frames(post, pr, a));
        }
    }
    Some(ChannelBase {
        sensor,
        pre_idx,
        post_idx: post_ok,
        pre_range,
        post_range,
        gyro_rate: ffts[pre_idx].gyro_rate,
        model,
        pre_psd,
        post_psd,
        est_psd,
        amp_pre,
        amp_post,
        amp_est,
    })
}

// ---------------------------------------------------------------------------------------------
// JSON 组装
// ---------------------------------------------------------------------------------------------

fn tracking_kind_str(k: &TrackingKind) -> &'static str {
    match k {
        TrackingKind::Disabled => "disabled",
        TrackingKind::Static => "static",
        TrackingKind::Throttle => "throttle",
        TrackingKind::FftFixed => "fft_fixed",
        TrackingKind::FftPk => "fft_pk",
        TrackingKind::Unsupported => "unsupported",
    }
}

fn notch_json(n: &NotchModel, params: &BTreeMap<String, f64>, fs: f64) -> Value {
    let mut p = Map::new();
    for suffix in NOTCH_SUFFIXES {
        let key = format!("{}{}", n.prefix, suffix);
        p.insert(
            suffix.to_string(),
            json_num_or_null(params.get(&key).copied().unwrap_or(0.0)),
        );
    }
    let harmonics: Vec<u32> = (0..16u32)
        .filter(|b| n.harmonics_mask & (1u32 << b) != 0)
        .map(|b| b + 1)
        .collect();
    let mut target_min = f64::INFINITY;
    let mut target_max = f64::NEG_INFINITY;
    let mut target_sum = 0.0;
    let mut targets_used = 0usize;
    if n.effective_enabled {
        for t in &n.target_centers {
            if t.is_finite() {
                target_min = target_min.min(*t);
                target_max = target_max.max(*t);
                target_sum += *t;
                targets_used += 1;
            }
        }
    }
    let target_hz = if targets_used > 0 {
        json!({
            "min": target_min,
            "max": target_max,
            "mean": target_sum / targets_used as f64,
            "windows": targets_used,
        })
    } else {
        Value::Null
    };
    let biquads: Vec<Value> = if n.effective_enabled {
        let base = n.target_at(0);
        n.biquads(fs, base)
            .into_iter()
            .map(|b| {
                json!({
                    "harmonic": b.harmonic,
                    "center_hz": b.center_hz,
                    "bandwidth_hz": b.bandwidth_hz,
                    "attenuation_db": b.attenuation_db,
                    "A": b.a_factor,
                    "Q": b.q,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    json!({
        "slot": n.slot + 1,
        "prefix": n.prefix,
        "enabled": n.enabled,
        "effective_enabled": n.effective_enabled,
        "mode": n.mode,
        "mode_name": MODE_NAMES.get(n.mode as usize).copied().unwrap_or("Unknown"),
        "tracking": n.tracking_label,
        "tracking_kind": tracking_kind_str(&n.tracking),
        "params": Value::Object(p),
        "harmonics": harmonics,
        "harmonics_mask": n.harmonics_mask,
        "num_composite_notches": n.num_composite,
        "opts": n.opts,
        "esc_mask": n.esc_mask,
        "target_hz": target_hz,
        "biquads": biquads,
        "warnings": n.warnings,
    })
}

fn describe_model(model: &FilterModel, params: &BTreeMap<String, f64>) -> Value {
    let configured_lp = params.get("INS_GYRO_FILTER").copied().unwrap_or(0.0);
    let notches: Vec<Value> = model
        .notches
        .iter()
        .map(|n| notch_json(n, params, model.fs))
        .collect();
    json!({
        "filter_version": model.version,
        "lowpass": {
            "param": "INS_GYRO_FILTER",
            "hz": model.lowpass_hz,
            "configured_hz": configured_lp,
            "enabled": model.lowpass_hz > 0.0,
            "order": 2,
            "type": "2nd-order Butterworth biquad (bilinear, prewarped)",
            "note": i18n::tr!("be.lt_filter.filter_review.lowpass_note"),
        },
        "notches": notches,
        "warnings": model.warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn axis_json(
    axis: &str,
    pre_bins: &[f64],
    pre_dec: &[usize],
    post_bins: Option<&[f64]>,
    post_dec: Option<&[usize]>,
    base: &ChannelBase,
    a: usize,
    band: (f64, f64),
) -> Value {
    let mut non_finite = false;
    let linear = |vals: &[f64], dec: &[usize], flag: &mut bool| -> Vec<Value> {
        dec.iter()
            .map(|&i| {
                let v = vals.get(i).copied().unwrap_or(f64::NAN);
                if !v.is_finite() {
                    *flag = true;
                    Value::Null
                } else {
                    json_num_or_null(v)
                }
            })
            .collect()
    };
    let db_series = |vals: &[f64], dec: &[usize], kind: u8, flag: &mut bool| -> Vec<Value> {
        dec.iter()
            .map(|&i| {
                let v = vals.get(i).copied().unwrap_or(f64::NAN);
                let d = if kind == 10 { db10(v) } else { db20(v) };
                match d {
                    Some(x) if x.is_finite() => json_num_or_null(x),
                    _ => {
                        *flag = true;
                        Value::Null
                    }
                }
            })
            .collect()
    };

    let psd_pre = linear(&base.pre_psd[a], pre_dec, &mut non_finite);
    let psd_est = linear(&base.est_psd[a], pre_dec, &mut non_finite);
    let psd_db_pre = db_series(&base.pre_psd[a], pre_dec, 10, &mut non_finite);
    let psd_db_est = db_series(&base.est_psd[a], pre_dec, 10, &mut non_finite);
    let amp_db_pre = db_series(&base.amp_pre[a], pre_dec, 20, &mut non_finite);
    let amp_db_est = db_series(&base.amp_est[a], pre_dec, 20, &mut non_finite);

    let (psd_post, psd_db_post, amp_db_post, post_freq, post_rms, post_peak) =
        if let (Some(pb), Some(pd), Some(psd)) = (post_bins, post_dec, base.post_psd[a].as_ref()) {
            let lin = linear(psd, pd, &mut non_finite);
            let dbv = db_series(psd, pd, 10, &mut non_finite);
            let ampv = {
                let mut flag = false;
                let v = match base.amp_post[a].as_ref() {
                    Some(ap) => db_series(ap, pd, 20, &mut flag),
                    None => vec![Value::Null; pd.len()],
                };
                if flag {
                    non_finite = true;
                }
                v
            };
            let fq: Vec<Value> = pd.iter().map(|&i| json_num_or_null(pb[i])).collect();
            let rms = band_rms(psd, pb, band.0, band.1);
            let peak = peak_json(psd, pb, band);
            (lin, dbv, ampv, fq, rms, peak)
        } else {
            (
                Vec::<Value>::new(),
                Vec::<Value>::new(),
                Vec::<Value>::new(),
                Vec::<Value>::new(),
                0.0,
                Value::Null,
            )
        };
    let has_post = base.post_psd[a].is_some() && !psd_post.is_empty();

    let rms_pre = band_rms(&base.pre_psd[a], pre_bins, band.0, band.1);
    let rms_est = band_rms(&base.est_psd[a], pre_bins, band.0, band.1);
    let pre_freq: Vec<Value> = pre_dec
        .iter()
        .map(|&i| json_num_or_null(pre_bins[i]))
        .collect();

    json!({
        "axis": axis,
        "frequency_hz": pre_freq,
        "post_frequency_hz": if has_post { Value::Array(post_freq) } else { Value::Null },
        "psd": {
            "pre": psd_pre,
            "post_logged": if has_post { Value::Array(psd_post) } else { Value::Null },
            "estimated_current": psd_est,
        },
        "psd_db": {
            "pre": psd_db_pre,
            "post_logged": if has_post { Value::Array(psd_db_post) } else { Value::Null },
            "estimated_current": psd_db_est,
        },
        "amplitude_db": {
            "pre": amp_db_pre,
            "post_logged": if has_post { Value::Array(amp_db_post) } else { Value::Null },
            "estimated_current": amp_db_est,
        },
        "rms": {
            "pre": rms_json(rms_pre),
            "post_logged": if has_post { rms_json(post_rms) } else { Value::Null },
            "estimated_current": rms_json(rms_est),
        },
        "peak_in_band": {
            "pre": peak_json(&base.pre_psd[a], pre_bins, band),
            "post_logged": if has_post { post_peak } else { Value::Null },
            "estimated_current": peak_json(&base.est_psd[a], pre_bins, band),
        },
        "non_finite_values": non_finite,
        "psd_units": "(rad/s)^2/Hz",
        "psd_db_units": "dB/Hz (10*log10(PSD); 0 dB = 1 (rad/s)^2/Hz)",
    })
}

/// 输出序列抽稀；返回 (频率数组, dB 数组, 最大可表示点数是否截断)。
fn decimated_psd_json(
    psd: &[f64],
    bins: &[f64],
    dec: &[usize],
    non_finite: &mut bool,
) -> (Vec<Value>, Vec<Value>) {
    let freq: Vec<Value> = dec.iter().map(|&i| json_num_or_null(bins[i])).collect();
    let db: Vec<Value> = dec
        .iter()
        .map(|&i| match db10(psd.get(i).copied().unwrap_or(f64::NAN)) {
            Some(x) if x.is_finite() => json_num_or_null(x),
            _ => {
                *non_finite = true;
                Value::Null
            }
        })
        .collect();
    (freq, db)
}

fn bode_json(
    model: &FilterModel,
    prep: &PreparedFilter,
    used: (usize, usize),
    bins: &[f64],
    sensor: usize,
    ctl: &mut Ctl<'_>,
    warnings: &mut Vec<String>,
) -> Result<Value, ToolError> {
    let max_freq = bins.last().copied().unwrap_or(0.0);
    let grid = bode_grid(max_freq);
    let (amp, phase) = compute_bode_means(model, prep, &grid, used, ctl)?;
    let dec = decimate_indices(grid.len(), MAX_BODE_POINTS);
    let mut non_finite = false;
    let freq: Vec<Value> = dec.iter().map(|&i| json_num_or_null(grid[i])).collect();
    let amp_db: Vec<Value> = dec
        .iter()
        .map(|&i| match db20(amp.get(i).copied().unwrap_or(f64::NAN)) {
            Some(x) if x.is_finite() => json_num_or_null(x),
            _ => {
                non_finite = true;
                Value::Null
            }
        })
        .collect();
    let phase_deg: Vec<Value> = dec
        .iter()
        .map(|&i| {
            let v = phase.get(i).copied().unwrap_or(f64::NAN);
            if v.is_finite() {
                json_num_or_null(v)
            } else {
                non_finite = true;
                Value::Null
            }
        })
        .collect();
    if non_finite {
        push_unique(
            warnings,
            i18n::tr!("be.lt_filter.filter_review.bode_non_finite_values"),
        );
    }
    Ok(json!({
        "sensor": sensor,
        "freq_hz": freq,
        "magnitude_db": amp_db,
        "phase_deg": phase_deg,
        "decimated": {
            "original_points": grid.len(),
            "returned_points": dec.len(),
            "max_points": MAX_BODE_POINTS,
        },
    }))
}

const ATTENUATION_PROBES_HZ: [f64; 14] = [
    10.0, 20.0, 32.0, 40.0, 60.0, 80.0, 100.0, 120.0, 160.0, 200.0, 300.0, 500.0, 800.0, 1000.0,
];

fn attenuation_probes(
    model: &FilterModel,
    prep: &PreparedFilter,
    used: (usize, usize),
) -> Vec<Value> {
    let nyquist = model.fs * 0.5;
    ATTENUATION_PROBES_HZ
        .iter()
        .filter(|&&hz| hz < nyquist)
        .map(|&hz| {
            let db = gain_db_at(model, prep, used, hz);
            json!({
                "hz": hz,
                "db": if db.is_finite() { json_num_or_null(db) } else { Value::Null },
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 候选参数解析 / 校验
// ---------------------------------------------------------------------------------------------

struct CandidateSpec {
    name: String,
    overrides: BTreeMap<String, f64>,
}

fn parse_candidates(params: &Value) -> Result<Vec<CandidateSpec>, ToolError> {
    let Some(v) = params.get("candidates") else {
        return Ok(Vec::new());
    };
    if v.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = v.as_array() else {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.candidates_must_be_array"
        )));
    };
    let mut out: Vec<CandidateSpec> = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.candidate_must_be_object",
                "idx" => idx
            )));
        };
        let name = match obj.get("name") {
            None | Some(Value::Null) => format!("candidate_{}", idx + 1),
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_filter.filter_review.candidate_name_empty",
                        "idx" => idx
                    )));
                }
                t.to_string()
            }
            Some(_) => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.candidate_name_must_be_string",
                    "idx" => idx
                )));
            }
        };
        if out.iter().any(|c| c.name == name) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.candidate_duplicate_name",
                "name" => format!("{name:?}")
            )));
        }
        let ov_value: Map<String, Value> = if let Some(ov) = obj.get("overrides") {
            for k in obj.keys() {
                if k != "name" && k != "overrides" {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_filter.filter_review.candidate_unknown_field",
                        "idx" => idx,
                        "name" => name,
                        "field" => format!("{k:?}")
                    )));
                }
            }
            let Some(m) = ov.as_object() else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.candidate_overrides_must_be_object",
                    "idx" => idx,
                    "name" => name
                )));
            };
            m.clone()
        } else {
            let mut m = Map::new();
            for (k, val) in obj {
                if k != "name" {
                    m.insert(k.clone(), val.clone());
                }
            }
            m
        };
        if ov_value.is_empty() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.candidate_no_overrides",
                "name" => format!("{name:?}")
            )));
        }
        let mut overrides = BTreeMap::new();
        for (k, val) in ov_value {
            if !is_filter_param_key(&k) {
                let mut allowed: Vec<String> =
                    vec!["INS_GYRO_FILTER".into(), "SCHED_LOOP_RATE".into()];
                for prefix in NOTCH_PREFIXES {
                    for suffix in NOTCH_SUFFIXES {
                        allowed.push(format!("{prefix}{suffix}"));
                    }
                }
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.candidate_unsupported_override",
                    "name" => format!("{name:?}"),
                    "key" => format!("{k:?}"),
                    "allowed" => allowed.join(", ")
                )));
            }
            let num = match &val {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            match num {
                Some(x) if x.is_finite() => {
                    overrides.insert(k, x);
                }
                _ => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_filter.filter_review.candidate_override_not_number",
                        "name" => format!("{name:?}"),
                        "key" => k,
                        "value" => val
                    )));
                }
            }
        }
        out.push(CandidateSpec { name, overrides });
    }
    Ok(out)
}

fn validate_effective_params(
    name: &str,
    map: &BTreeMap<String, f64>,
    nyquist: f64,
) -> Result<(), ToolError> {
    let err = |msg: String| {
        ToolError::BadParams(i18n::tr!(
            "be.lt_filter.common.candidate_prefix",
            "name" => format!("{name:?}"),
            "msg" => msg
        ))
    };
    let get = |k: &str| map.get(k).copied().unwrap_or(0.0);
    let lp = get("INS_GYRO_FILTER");
    if !(lp >= 0.0 && lp < nyquist) {
        return Err(err(i18n::tr!(
            "be.lt_filter.filter_review.validation_gyro_filter_out_of_range",
            "value" => lp,
            "nyquist" => format!("{nyquist:.3}")
        )));
    }
    let sched = get("SCHED_LOOP_RATE");
    if !(25.0..=2000.0).contains(&sched) {
        return Err(err(i18n::tr!(
            "be.lt_filter.filter_review.validation_sched_loop_rate_out_of_range",
            "value" => sched
        )));
    }
    for prefix in NOTCH_PREFIXES {
        let g = |suffix: &str| get(&format!("{prefix}{suffix}"));
        let label = prefix.trim_end_matches('_');
        let enable = g("ENABLE");
        if enable != 0.0 && enable != 1.0 {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_enable_invalid",
                "label" => label,
                "value" => enable
            )));
        }
        let mode = g("MODE");
        if mode.fract() != 0.0 || !(0.0..=5.0).contains(&mode) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_mode_invalid",
                "label" => label,
                "value" => mode
            )));
        }
        let freq = g("FREQ");
        if !(freq >= 0.0 && freq < nyquist) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_freq_out_of_range",
                "label" => label,
                "value" => freq,
                "nyquist" => format!("{nyquist:.3}")
            )));
        }
        let bw = g("BW");
        if !(bw >= 0.0 && bw < nyquist) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_bw_out_of_range",
                "label" => label,
                "value" => bw,
                "nyquist" => format!("{nyquist:.3}")
            )));
        }
        let att = g("ATT");
        if !(0.0..=120.0).contains(&att) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_att_out_of_range",
                "label" => label,
                "value" => att
            )));
        }
        let reference = g("REF");
        if !(0.0..=2.0).contains(&reference) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_ref_out_of_range",
                "label" => label,
                "value" => reference
            )));
        }
        let fm_rat = g("FM_RAT");
        if !(0.1..=1.0).contains(&fm_rat) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_fm_rat_out_of_range",
                "label" => label,
                "value" => fm_rat
            )));
        }
        let hmncs = g("HMNCS");
        if hmncs.fract() != 0.0 || !(0.0..=65535.0).contains(&hmncs) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_hmncs_invalid",
                "label" => label,
                "value" => hmncs
            )));
        }
        let opts = g("OPTS");
        if opts.fract() != 0.0 || !(0.0..=127.0).contains(&opts) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_opts_invalid",
                "label" => label,
                "value" => opts
            )));
        }
        let escmsk = g("ESCMSK");
        if escmsk.fract() != 0.0 || !(0.0..=63.0).contains(&escmsk) {
            return Err(err(i18n::tr!(
                "be.lt_filter.filter_review.validation_escmsk_invalid",
                "label" => label,
                "value" => escmsk
            )));
        }
        if enable == 1.0 {
            if !freq.is_finite() || freq <= 0.0 {
                return Err(err(i18n::tr!(
                    "be.lt_filter.filter_review.validation_enabled_requires_freq",
                    "label" => label,
                    "value" => freq
                )));
            }
            if !bw.is_finite() || bw <= 0.0 {
                return Err(err(i18n::tr!(
                    "be.lt_filter.filter_review.validation_enabled_requires_bw",
                    "label" => label,
                    "value" => bw
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------------------------

/// 分析入口（见文件头 schema 与参数说明）。
pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    ctl.checkpoint()?;
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.common.params_must_be_object"
        )));
    }
    let empty = json!({});
    let params = if params.is_null() { &empty } else { params };
    let mut warnings: Vec<String> = Vec::new();
    ctl.report(&i18n::tr!("be.lt_filter.common.stage_parse"), 2.0);

    // ---- 顶层参数 ----
    let source_param = match params.get("sample_source") {
        None | Some(Value::Null) => "auto".to_string(),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            if !["auto", "raw", "batch"].contains(&t.as_str()) {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.sample_source_invalid",
                    "value" => format!("{s:?}")
                )));
            }
            t
        }
        Some(_) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.sample_source_must_be_string"
            )));
        }
    };
    let window_size_param = match get_opt_integer(params, "window_size")? {
        None => 1024i64,
        Some(v) => {
            if !(16..=65536).contains(&v) || !(v as usize).is_power_of_two() {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.window_size_invalid",
                    "value" => v
                )));
            }
            v
        }
    };
    let windows_per_batch = match get_opt_integer(params, "windows_per_batch")? {
        None => 1i64,
        Some(v) => {
            if !(1..=64).contains(&v) {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.windows_per_batch_out_of_range",
                    "value" => v
                )));
            }
            v
        }
    };
    let version_param = get_opt_integer(params, "filter_version")?;
    if let Some(v) = version_param {
        if !(1..=4).contains(&v) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.filter_version_invalid",
                "value" => v
            )));
        }
    }
    let sensor_param = get_opt_integer(params, "sensor")?;
    if let Some(s) = sensor_param {
        if !(0..=2).contains(&s) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.sensor_out_of_range",
                "value" => s
            )));
        }
    }
    let bode_enabled = get_opt_bool(params, "bode")?.unwrap_or(true);
    let time_start_param = get_opt_f64(params, "time_start_s")?;
    let time_end_param = get_opt_f64(params, "time_end_s")?;
    let band_start_param = get_opt_f64(params, "band_start_hz")?;
    let band_end_param = get_opt_f64(params, "band_end_hz")?;
    let candidates_spec = parse_candidates(params)?;

    let current_params = effective_filter_params(log);
    let version: u32 = if let Some(v) = version_param {
        v as u32
    } else {
        match log.series("VER", "FV").first().map(|(_, v)| *v) {
            Some(v) if v.is_finite() && v.fract() == 0.0 && (1.0..=4.0).contains(&v) => v as u32,
            _ => 4,
        }
    };

    // ---- 读取陀螺采样 ----
    ctl.report(
        &i18n::tr!("be.lt_filter.filter_review.stage_read_gyro_samples"),
        8.0,
    );
    let num_gyro = count_gyro_ids(log);
    let has_raw = log.count_of("GYR") > 0;
    let has_batch = log.count_of("ISBH") > 0 && log.count_of("ISBD") > 0;
    let use_batch = match source_param.as_str() {
        "raw" => {
            if !has_raw {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.raw_source_no_gyr"
                )));
            }
            false
        }
        "batch" => {
            if !has_batch {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_filter.filter_review.batch_source_no_isbh_isbd"
                )));
            }
            true
        }
        _ => {
            if has_raw && has_batch {
                push_unique(
                    &mut warnings,
                    i18n::tr!("be.lt_filter.filter_review.both_raw_and_batch_use_raw"),
                );
                false
            } else if has_raw {
                false
            } else if has_batch {
                true
            } else {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_filter.filter_review.no_gyro_samples_available"
                )));
            }
        }
    };
    let datasets = if use_batch {
        let opt = log_param_bits(log, "INS_LOG_BAT_OPT");
        load_batch_gyro(log, num_gyro, opt, ctl, &mut warnings)?
    } else {
        let opt = log_param_bits(log, "INS_RAW_LOG_OPT");
        load_raw_gyro(log, num_gyro, opt, ctl, &mut warnings)?
    };
    if datasets.is_empty() {
        return Err(ToolError::Internal(if use_batch {
            i18n::tr!("be.lt_filter.filter_review.no_valid_batch_gyro_data")
        } else {
            i18n::tr!("be.lt_filter.filter_review.no_valid_raw_gyro_data")
        }));
    }
    let data_start = datasets
        .iter()
        .flat_map(|d| d.batches.iter())
        .map(|b| b.sample_time)
        .fold(f64::INFINITY, f64::min);
    let data_end = datasets
        .iter()
        .flat_map(|d| d.batches.iter())
        .map(|b| {
            if use_batch {
                b.sample_time
            } else {
                b.sample_time + b.x.len() as f64 / b.sample_rate.max(f64::MIN_POSITIVE)
            }
        })
        .fold(f64::NEG_INFINITY, f64::max);
    if !(data_start.is_finite() && data_end.is_finite() && data_end > data_start) {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.invalid_gyro_time_range"
        )));
    }

    // 自动时间窗（同 WebTools 默认：数据范围取整，按 RATE.AOut>0 首末时刻内缩 1 s）
    let base_start = data_start.floor();
    let base_end = data_end.ceil();
    let mut auto_start = base_start;
    let mut auto_end = base_end;
    let aout = log.series("RATE", "AOut");
    let first_pos = aout.iter().find(|(_, v)| *v > 0.0);
    let last_pos = aout.iter().rev().find(|(_, v)| *v > 0.0);
    if let (Some((ft, _)), Some((lt, _))) = (first_pos, last_pos) {
        let s = base_start.max(((*ft as f64) * 1e-6).ceil() + 1.0);
        let e = base_end.min(((*lt as f64) * 1e-6).floor() - 1.0);
        if s < e {
            auto_start = s;
            auto_end = e;
        }
    }
    let start_s = time_start_param.unwrap_or(auto_start);
    let end_s = time_end_param.unwrap_or(auto_end);
    if !(start_s.is_finite() && end_s.is_finite()) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.time_bounds_must_be_finite"
        )));
    }
    if end_s <= start_s {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.time_end_after_start",
            "end" => end_s,
            "start" => start_s
        )));
    }
    if end_s <= data_start || start_s >= data_end {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.time_window_no_overlap",
            "start" => start_s,
            "end" => end_s,
            "data_start" => format!("{data_start:.3}"),
            "data_end" => format!("{data_end:.3}")
        )));
    }

    // ---- 每个数据集的 FFT ----
    ctl.report(
        &i18n::tr!("be.lt_filter.filter_review.stage_compute_fft_psd"),
        18.0,
    );
    let mut ffts: Vec<PreparedDataset> = Vec::new();
    for d in &datasets {
        ctl.checkpoint()?;
        let fft = build_fft(
            d,
            use_batch,
            window_size_param as usize,
            windows_per_batch,
            ctl,
        )?;
        if let Some(fft) = fft {
            // raw：gyro_rate = 各 batch 采样率的平均（上游 load_from_raw_log）；batch：最大 smp_rate
            // （上游 load_from_batch）；两者再与 IMU.GHz 平均取 max。
            let mut gyro_rate = if use_batch {
                d.batches
                    .iter()
                    .map(|b| b.sample_rate)
                    .fold(0.0f64, f64::max)
            } else {
                let sum: f64 = d.batches.iter().map(|b| b.sample_rate).sum();
                sum / d.batches.len().max(1) as f64
            };
            if let Some(imu) = mean_imu_gyro_rate(log, d.sensor_num) {
                gyro_rate = gyro_rate.max(imu);
            }
            ffts.push(PreparedDataset {
                sensor: d.sensor_num,
                post_filter: d.post_filter,
                gyro_rate,
                fft,
            });
        } else {
            push_unique(
                &mut warnings,
                i18n::tr!(
                    "be.lt_filter.filter_review.sensor_insufficient_fft_window",
                    "sensor" => d.sensor_num,
                    "stage" => if d.post_filter {
                        i18n::tr!("be.lt_filter.filter_review.data_post_filtered")
                    } else {
                        i18n::tr!("be.lt_filter.filter_review.data_pre_filtered")
                    },
                    "window_size" => window_size_param
                ),
            );
        }
    }
    if ffts.is_empty() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.no_contiguous_gyro_for_fft",
            "window_size" => window_size_param,
            "data_start" => format!("{data_start:.3}"),
            "data_end" => format!("{data_end:.3}")
        )));
    }

    // ---- 组装传感器列表与通道基数据 ----
    let mut sensors: Vec<usize> = ffts
        .iter()
        .filter(|p| !p.post_filter)
        .map(|p| p.sensor)
        .collect();
    sensors.sort_unstable();
    sensors.dedup();
    if let Some(req) = sensor_param {
        let req_u = req as usize;
        if !ffts.iter().any(|p| p.sensor == req_u) {
            let avail: Vec<String> = sensors.iter().map(|s| s.to_string()).collect();
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.sensor_no_data",
                "sensor" => req_u,
                "available" => if avail.is_empty() {
                    i18n::tr!("be.lt_filter.filter_review.none_available")
                } else {
                    avail.join(", ")
                }
            )));
        }
        if !sensors.contains(&req_u) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_filter.filter_review.sensor_no_pre_fft_data",
                "sensor" => req_u
            )));
        }
        sensors = vec![req_u];
    }
    if sensors.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_filter.filter_review.only_post_filtered_gyro_data"
        )));
    }

    let mut channels: Vec<ChannelBase> = Vec::new();
    for &sensor in &sensors {
        ctl.checkpoint()?;
        let pre_idx = ffts
            .iter()
            .position(|p| p.sensor == sensor && !p.post_filter);
        let post_idx = ffts
            .iter()
            .position(|p| p.sensor == sensor && p.post_filter);
        let Some(pre_idx) = pre_idx else { continue };
        if let Some(ch) = build_channel_base(
            sensor,
            pre_idx,
            post_idx,
            &ffts,
            log,
            &current_params,
            version,
            start_s,
            end_s,
            &mut warnings,
        ) {
            channels.push(ch);
        }
    }
    if channels.is_empty() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.no_fft_windows_in_time_window",
            "start" => start_s,
            "end" => end_s,
            "window_size" => ffts[0].fft.window_size
        )));
    }

    // ---- 噪声频段 ----
    let first_pre = &ffts[channels[0].pre_idx].fft;
    let nyquist = first_pre.avg_fs * 0.5;
    let band_lo = band_start_param.unwrap_or(20.0);
    let band_hi_default = 1000.0f64.min(nyquist);
    let band_hi = band_end_param.unwrap_or(band_hi_default);
    if !(band_lo >= 0.0 && band_lo.is_finite()) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.band_start_invalid",
            "value" => band_lo
        )));
    }
    if band_hi <= band_lo {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.band_end_after_start",
            "end" => band_hi,
            "start" => band_lo
        )));
    }
    if band_hi > nyquist + 1e-9 || band_lo >= nyquist {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_filter.filter_review.noise_band_exceeds_nyquist",
            "lo" => band_lo,
            "hi" => band_hi,
            "nyquist" => format!("{nyquist:.3}")
        )));
    }
    let band = (band_lo, band_hi);

    // ---- 当前滤波配置 / Bode ----
    ctl.report(
        &i18n::tr!("be.lt_filter.filter_review.stage_compute_current_filter_response"),
        40.0,
    );
    let first_ch = &channels[0];
    let current_model = first_ch.model.clone();
    let current_prep = prepare_filter(&current_model);
    let first_pre_bins = &ffts[first_ch.pre_idx].fft.bins;
    let current_bode = if bode_enabled {
        bode_json(
            &current_model,
            &current_prep,
            first_ch.pre_range,
            first_pre_bins,
            first_ch.sensor,
            ctl,
            &mut warnings,
        )?
    } else {
        Value::Null
    };
    let current_attenuation = attenuation_probes(&current_model, &current_prep, first_ch.pre_range);

    let mut current_filters = describe_model(&current_model, &current_params);
    if let Some(obj) = current_filters.as_object_mut() {
        let raw_params: Map<String, Value> = current_params
            .iter()
            .map(|(k, v)| (k.clone(), json_num_or_null(*v)))
            .collect();
        obj.insert("raw_params".into(), Value::Object(raw_params));
        let sensors_json: Vec<Value> = channels
            .iter()
            .map(|ch| {
                json!({
                    "sensor": ch.sensor,
                    "gyro_rate_hz": ch.gyro_rate,
                    "has_pre": true,
                    "has_post_logged": ch.post_idx.is_some(),
                    "pre_windows_used": ch.pre_range.1 - ch.pre_range.0,
                    "post_windows_used": ch.post_range.map(|r| r.1 - r.0),
                    "batches_pre": datasets.iter().filter(|d| d.sensor_num == ch.sensor && !d.post_filter).map(|d| d.batches.len()).sum::<usize>(),
                    "batches_post": datasets.iter().filter(|d| d.sensor_num == ch.sensor && d.post_filter).map(|d| d.batches.len()).sum::<usize>(),
                })
            })
            .collect();
        obj.insert("sensors".into(), Value::Array(sensors_json));
        obj.insert("bode".into(), current_bode.clone());
        obj.insert(
            "attenuation_at_hz".into(),
            Value::Array(current_attenuation),
        );
    }

    // ---- channels JSON ----
    let mut channels_json: Vec<Value> = Vec::new();
    let mut any_non_finite = false;
    for ch in &channels {
        let pre = &ffts[ch.pre_idx].fft;
        let pre_dec = decimate_indices(pre.bins.len(), MAX_PSD_POINTS);
        let post = ch.post_idx.map(|i| &ffts[i].fft);
        let post_dec = post.map(|p| decimate_indices(p.bins.len(), MAX_PSD_POINTS));
        let mut axes = Vec::new();
        for (a, axis_name) in AXIS_NAMES.iter().enumerate() {
            let aj = axis_json(
                axis_name,
                &pre.bins,
                &pre_dec,
                post.map(|p| p.bins.as_slice()),
                post_dec.as_deref(),
                ch,
                a,
                band,
            );
            if aj
                .get("non_finite_values")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                any_non_finite = true;
            }
            axes.push(aj);
        }
        channels_json.push(json!({
            "sensor": ch.sensor,
            "sample_rate_hz": pre.avg_fs,
            "gyro_rate_hz": ch.gyro_rate,
            "window_size": pre.window_size,
            "frequency_resolution_hz": pre.resolution,
            "window_duration_s": pre.window_size as f64 / pre.avg_fs,
            "windows_used": ch.pre_range.1 - ch.pre_range.0,
            "windows_total": pre.time.len(),
            "post_windows_used": ch.post_range.map(|r| r.1 - r.0),
            "post_logged_available": ch.post_idx.is_some(),
            "psd_units": "(rad/s)^2/Hz",
            "psd_db_units": "dB/Hz (10*log10(PSD); 0 dB = 1 (rad/s)^2/Hz)",
            "decimated": {
                "original_points": pre.bins.len(),
                "returned_points": pre_dec.len(),
                "max_points": MAX_PSD_POINTS,
            },
            "axes": axes,
        }));
    }

    // 当前估计的整体频段 RMS（用于候选 delta）
    let overall_from = |get_rms: &dyn Fn(&ChannelBase, usize) -> f64| -> f64 {
        let mut sum_sq = 0.0;
        let mut n = 0usize;
        for ch in &channels {
            let pre = &ffts[ch.pre_idx].fft;
            for a in 0..3 {
                let r = get_rms(ch, a);
                if r.is_finite() {
                    sum_sq += r * r;
                    n += 1;
                }
            }
            let _ = pre;
        }
        if n == 0 {
            f64::NAN
        } else {
            (sum_sq / n as f64).sqrt()
        }
    };
    let current_overall_rms =
        overall_from(&|ch, a| band_rms(&ch.est_psd[a], &ffts[ch.pre_idx].fft.bins, band.0, band.1));

    // ---- 候选 ----
    let mut comparisons: Vec<Value> = Vec::new();
    let mut rec_rows: Vec<(String, f64, Option<f64>)> = Vec::new();
    let mut candidate_texts: Vec<(String, String)> = Vec::new();
    let total_candidates = candidates_spec.len();
    for (ci, cand) in candidates_spec.iter().enumerate() {
        ctl.checkpoint()?;
        ctl.report(
            &i18n::tr!(
                "be.lt_filter.filter_review.stage_evaluating_candidate",
                "name" => cand.name
            ),
            45.0 + 40.0 * (ci as f32) / (total_candidates.max(1) as f32),
        );
        let mut merged = current_params.clone();
        for (k, v) in &cand.overrides {
            merged.insert(k.clone(), *v);
        }
        validate_effective_params(&cand.name, &merged, nyquist)?;
        let mut cand_warnings: Vec<String> = Vec::new();
        let mut cand_channels: Vec<Value> = Vec::new();
        let mut rms_list: Vec<f64> = Vec::new();
        let mut best_peak: Option<(f64, f64)> = None;
        let mut first_model: Option<FilterModel> = None;
        let mut first_prep: Option<PreparedFilter> = None;
        let mut first_used: (usize, usize) = (0, 0);
        for ch in &channels {
            let pre = &ffts[ch.pre_idx].fft;
            let model = build_filter_model(&merged, version, pre.avg_fs, &pre.time, log);
            for w in &model.warnings {
                push_unique(&mut cand_warnings, w.clone());
            }
            let prep = prepare_filter(&model);
            let att = attenuation_matrix(&prep, &pre.bins, pre.avg_fs, ch.pre_range);
            let q_psd = if pre.psd_window_correction > 0.0 {
                pre.quant_noise / pre.psd_window_correction.sqrt()
            } else {
                0.0
            };
            let pre_dec = decimate_indices(pre.bins.len(), MAX_PSD_POINTS);
            let mut axes_json = Vec::new();
            let mut ch_rms: Vec<f64> = Vec::new();
            for (a, axis_name) in AXIS_NAMES.iter().enumerate() {
                let predicted = estimated_psd(pre, ch.pre_range, &att, a, q_psd);
                let pred_rms = band_rms(&predicted, &pre.bins, band.0, band.1);
                let cur_rms = band_rms(&ch.est_psd[a], &pre.bins, band.0, band.1);
                rms_list.push(pred_rms);
                ch_rms.push(pred_rms);
                let delta = if pred_rms > 0.0 && cur_rms > 0.0 {
                    Some(20.0 * (pred_rms / cur_rms).log10())
                } else {
                    None
                };
                let mut non_finite = false;
                let (freq, db) =
                    decimated_psd_json(&predicted, &pre.bins, &pre_dec, &mut non_finite);
                let lin: Vec<Value> = pre_dec
                    .iter()
                    .map(|&i| {
                        let v = predicted.get(i).copied().unwrap_or(f64::NAN);
                        if v.is_finite() {
                            json_num_or_null(v)
                        } else {
                            non_finite = true;
                            Value::Null
                        }
                    })
                    .collect();
                let peak = peak_json(&predicted, &pre.bins, band);
                if let Some((pf, pp)) = peak_in_band(&predicted, &pre.bins, band) {
                    if best_peak.map(|(_, bp)| pp > bp).unwrap_or(true) {
                        best_peak = Some((pf, pp));
                    }
                }
                if non_finite {
                    push_unique(
                        &mut cand_warnings,
                        i18n::tr!(
                            "be.lt_filter.filter_review.candidate_prediction_non_finite",
                            "name" => cand.name,
                            "sensor" => ch.sensor,
                            "axis" => axis_name
                        ),
                    );
                }
                axes_json.push(json!({
                    "axis": axis_name,
                    "frequency_hz": freq,
                    "predicted_psd": lin,
                    "predicted_psd_db": db,
                    "band_rms_dps": rms_json(pred_rms),
                    "delta_db_vs_current": opt_num_to_json(delta),
                    "peak_in_band": peak,
                }));
            }
            if first_model.is_none() {
                first_model = Some(model.clone());
                first_prep = Some(prep);
                first_used = ch.pre_range;
            }
            cand_channels.push(json!({
                "sensor": ch.sensor,
                "axes": axes_json,
            }));
        }
        let cand_overall = if rms_list.is_empty() {
            f64::NAN
        } else {
            (rms_list.iter().map(|r| r * r).sum::<f64>() / rms_list.len() as f64).sqrt()
        };
        let delta_overall =
            if cand_overall > 0.0 && current_overall_rms > 0.0 && current_overall_rms.is_finite() {
                Some(20.0 * (cand_overall / current_overall_rms).log10())
            } else {
                None
            };
        let model0 =
            first_model.expect("with non-empty channels a first candidate model must exist");
        let prep0 = first_prep
            .expect("with non-empty channels a first candidate precomputation must exist");
        let bode = if bode_enabled {
            let first_ch_bins = &ffts[channels[0].pre_idx].fft.bins;
            bode_json(
                &model0,
                &prep0,
                first_used,
                first_ch_bins,
                channels[0].sensor,
                ctl,
                &mut cand_warnings,
            )?
        } else {
            Value::Null
        };
        let atten = attenuation_probes(&model0, &prep0, first_used);
        let param_text = export_param_text(&merged);
        candidate_texts.push((cand.name.clone(), param_text.clone()));
        if cand_overall.is_finite() {
            rec_rows.push((cand.name.clone(), cand_overall, delta_overall));
        }
        let overrides_json: Map<String, Value> = cand
            .overrides
            .iter()
            .map(|(k, v)| (k.clone(), json_num_or_null(*v)))
            .collect();
        comparisons.push(json!({
            "name": cand.name,
            "overrides": Value::Object(overrides_json),
            "valid": true,
            "warnings": cand_warnings,
            "filters": describe_model(&model0, &merged),
            "bode": bode,
            "attenuation_at_hz": Value::Array(atten),
            "overall": {
                "band_rms_dps": rms_json(cand_overall),
                "delta_db_vs_current": opt_num_to_json(delta_overall),
                "peak_psd_db": best_peak.and_then(|(_, p)| db10(p)).map(json_num_or_null).unwrap_or(Value::Null),
                "peak_hz": best_peak.map(|(f, _)| json_num_or_null(f)).unwrap_or(Value::Null),
            },
            "channels": cand_channels,
            "param_text": param_text,
        }));
    }
    rec_rows.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let recommendations: Vec<Value> = rec_rows
        .iter()
        .map(|(name, rms, delta)| {
            json!({
                "name": name,
                "band_rms_dps": rms_json(*rms),
                "delta_db_vs_current": opt_num_to_json(*delta),
            })
        })
        .collect();
    let recommended_name = rec_rows
        .first()
        .map(|(n, _, _)| n.clone())
        .unwrap_or_else(|| "current".to_string());
    let current_text = export_param_text(&current_params);
    let suggested_text = if recommended_name == "current" {
        current_text.clone()
    } else {
        candidate_texts
            .iter()
            .find(|(n, _)| *n == recommended_name)
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| current_text.clone())
    };
    let param_export = json!({
        "format": "ArduPilot .param (NAME,VALUE lines)",
        "current": current_text,
        "candidates": candidate_texts.iter().map(|(n, t)| json!({"name": n, "text": t})).collect::<Vec<_>>(),
        "suggested": {"name": recommended_name, "text": suggested_text},
    });

    if any_non_finite {
        push_unique(
            &mut warnings,
            i18n::tr!("be.lt_filter.filter_review.some_spectra_non_finite"),
        );
    }

    let source_json = json!({
        "sample_source": if use_batch { "batch" } else { "raw" },
        "window_size": first_pre.window_size,
        "average_sample_rate_hz": first_pre.avg_fs,
        "frequency_resolution_hz": first_pre.resolution,
        "window_overlap": 0.5,
        "windowing": "hann",
        "window_correction": {"linear": first_pre.corr_linear, "energy": first_pre.corr_energy},
        "psd_window_correction": first_pre.psd_window_correction,
        "quantization_noise": first_pre.quant_noise,
        "gyro_rate_hz": first_ch.gyro_rate,
        "batches_total": datasets.iter().map(|d| d.batches.len()).sum::<usize>(),
        "windows_total": first_pre.time.len(),
    });
    let time_window = json!({
        "start_s": start_s,
        "end_s": end_s,
        "data_start_s": data_start,
        "data_end_s": data_end,
        "windows_used": first_ch.pre_range.1 - first_ch.pre_range.0,
        "windows_total": first_pre.time.len(),
        "window_size": first_pre.window_size,
        "window_duration_s": first_pre.window_size as f64 / first_pre.avg_fs,
        "throttle_auto_window": time_start_param.is_none() && time_end_param.is_none(),
    });
    let result = json!({
        "schema": FILTER_REVIEW_SCHEMA,
        "kind": "filter_review",
        "source": source_json,
        "time_window": time_window,
        "noise_band_hz": [band_lo, band_hi],
        "channels": channels_json,
        "current_filters": current_filters,
        "comparisons": comparisons,
        "recommendations": recommendations,
        "recommended": recommended_name,
        "param_export": param_export,
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_filter.common.stage_complete"), 100.0);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use logparse::{FileKind, Format};

    fn z_of(f: f64, fs: f64) -> C {
        let w = 2.0 * PI * f / fs;
        C::new(w.cos(), -w.sin())
    }

    #[test]
    fn fft_amplitude_of_hann_windowed_sine() {
        let n = 64usize;
        let win = hanning(n);
        // 窗均值 0.5、能量均值 0.375（Hann 的解析值）
        // 上游 Hann 窗用 N-1 作分母，所以窗均值 = 0.5 - 0.5/N（不是精确 0.5）
        let wm = win.iter().sum::<f64>() / n as f64;
        assert!((wm - (0.5 - 0.5 / n as f64)).abs() < 1e-12, "wm={wm}");
        let w2 = win.iter().map(|w| w * w).sum::<f64>() / n as f64;
        assert!((w2 - (0.375 - 0.25 / n as f64)).abs() < 0.01, "w2={w2}");
        let sig: Vec<f64> = (0..n)
            .map(|i| (2.0 * PI * 5.0 * i as f64 / n as f64).sin())
            .collect();
        // 矩形窗：FFT 缩放与单边幅值应精确（A=1 正弦落在 bin 5 → 幅值 1.0）
        let rect = vec![1.0f64; n];
        let amp = fft_amplitudes(&sig, &rect);
        assert_eq!(amp.len(), n / 2 + 1);
        assert!((amp[5] - 1.0).abs() < 1e-9, "amp[5]={}", amp[5]);
        for (k, a) in amp.iter().enumerate() {
            if k != 5 {
                assert!(*a < 1e-9, "leakage at bin {k}: {a}");
            }
        }
        // Hann 窗：相干增益 = 0.5 - 0.5/N；主瓣能量应集中在 bin 5 附近
        let amp_h = fft_amplitudes(&sig, &win);
        assert!(
            (amp_h[5] - wm).abs() < 0.01,
            "hann amp[5]={} wm={wm}",
            amp_h[5]
        );
        // Hann 主瓣：相邻 bin 幅值 ≈ 0.25（bin 居中正弦），±2 bin ≈ 0
        assert!((amp_h[4] - 0.25).abs() < 0.01, "hann amp[4]={}", amp_h[4]);
        assert!((amp_h[6] - 0.25).abs() < 0.01, "hann amp[6]={}", amp_h[6]);
        assert!(
            amp_h[3] < 0.005 && amp_h[7] < 0.005,
            "hann amp[3]/[7] = {}/{}",
            amp_h[3],
            amp_h[7]
        );
    }

    #[test]
    fn lowpass_biquad_is_butterworth_with_dc_gain_one() {
        let fs = 2_077.009_106_886_085;
        let b = lowpass_biquad(32.0, fs);
        let dc = b.eval_z(C::ONE).abs();
        assert!((dc - 1.0).abs() < 1e-12, "DC gain {dc}");
        let fc = b.eval_z(z_of(32.0, fs)).abs();
        let fc_db = 20.0 * fc.log10();
        assert!(
            (fc_db + 3.010_299_956_639_8).abs() < 1e-6,
            "gain at fc = {fc_db} dB"
        );
        let hi = b.eval_z(z_of(200.0, fs)).abs();
        assert!(
            20.0 * hi.log10() < -30.0,
            "200 Hz should be attenuated: {hi}"
        );
        // hz<=0 或 >=Nyquist → 直通
        let id = lowpass_biquad(0.0, fs);
        assert!((id.eval_z(z_of(100.0, fs)).abs() - 1.0).abs() < 1e-15);
        let id2 = lowpass_biquad(fs * 0.5, fs);
        assert!((id2.eval_z(z_of(100.0, fs)).abs() - 1.0).abs() < 1e-15);
    }

    #[test]
    fn notch_biquad_gives_exact_center_attenuation() {
        let fs = 2_077.009_106_886_085;
        for harmonic in [1usize, 2] {
            let center = 80.0 * harmonic as f64;
            let b = notch_biquad(80.0, harmonic, 40.0, 40.0 * harmonic as f64, 80.0, 1.0, fs)
                .expect("biquad");
            let mag = b.eval_z(z_of(center, fs)).abs();
            let db = 20.0 * mag.log10();
            assert!(
                (db + 40.0).abs() < 1e-6,
                "harmonic {harmonic}: {db} dB at {center} Hz"
            );
            assert!((b.attenuation_db - 40.0).abs() < 1e-9);
            assert!((b.center_hz - center).abs() < 1e-9);
            // 远离中心（10 Hz）时接近直通
            let far = 20.0 * b.eval_z(z_of(10.0, fs)).abs().log10();
            assert!(far > -1.0, "10 Hz gain {far} dB");
        }
        // 中心低于 0.5*BW 或高于 Nyquist：跳过（None）
        assert!(notch_biquad(5.0, 1, 40.0, 20.0, 5.0, 1.0, fs).is_none());
        assert!(notch_biquad(1100.0, 1, 40.0, 40.0, 80.0, 1.0, fs).is_none());
        // 低于 min_freq 但高于 min_freq/4：按比例降低衰减
        let b = notch_biquad(80.0, 1, 40.0, 40.0, 100.0, 1.0, fs).unwrap();
        assert!(b.a_factor > 0.1 && b.a_factor < 1.0, "A={}", b.a_factor);
        // 低于 min_freq/4：禁用
        assert!(notch_biquad(80.0, 1, 40.0, 40.0, 400.0, 1.0, fs).is_none());
    }

    #[test]
    fn static_harmonic_notch_matches_reference_bode_points() {
        // 与真实 WebTools 参考（golden.json current.bode / probes）同一参数：
        // INS_GYRO_FILTER=32, HNTCH ENABLE=1 MODE=4 REF=0 FREQ=80 BW=40 ATT=40 HMNCS=3, FV=3。
        // REF=0 时 FFT 跟踪等价 Static，不需要日志数据。
        let log = LogFile::with_kind(FileKind::DataFlash);
        let mut params = filter_param_defaults();
        params.insert("INS_GYRO_FILTER".into(), 32.0);
        params.insert("INS_HNTCH_ENABLE".into(), 1.0);
        params.insert("INS_HNTCH_MODE".into(), 0.0);
        params.insert("INS_HNTCH_FREQ".into(), 80.0);
        params.insert("INS_HNTCH_BW".into(), 40.0);
        params.insert("INS_HNTCH_ATT".into(), 40.0);
        params.insert("INS_HNTCH_REF".into(), 0.0);
        params.insert("INS_HNTCH_FM_RAT".into(), 1.0);
        params.insert("INS_HNTCH_HMNCS".into(), 3.0);
        params.insert("INS_HNTCH_OPTS".into(), 0.0);
        let fs = 2_077.009_106_886_085;
        let model = build_filter_model(&params, 3, fs, &[142.0, 142.5], &log);
        assert!(model.warnings.is_empty(), "warnings={:?}", model.warnings);
        assert!(!model.is_dynamic());
        let n1 = &model.notches[0];
        assert!(n1.effective_enabled);
        assert_eq!(n1.tracking, TrackingKind::Static);
        assert_eq!(n1.biquads(fs, n1.target_at(0)).len(), 2);
        let prep = prepare_filter(&model);
        // 参考（WebTools Bode, dB 模式）：20/32/80/160 Hz
        for (hz, expected_db, tol) in [
            (20.0, -0.741_239_454_693_479_8, 1e-5),
            (32.0, -3.390_675_537_118_288_4, 1e-5),
            (80.0, -56.681_175_769_496_34, 1e-5),
            (160.0, -68.879_581_779_671_62, 1e-5),
        ] {
            let got = gain_db_at(&model, &prep, (0, 1), hz);
            assert!(
                (got - expected_db).abs() <= tol,
                "{hz} Hz: got {got} expected {expected_db}"
            );
        }
    }

    #[test]
    fn multi_notch_biquad_counts_and_min_freq_rules() {
        let log = LogFile::with_kind(FileKind::DataFlash);
        let mut params = filter_param_defaults();
        params.insert("INS_HNTCH_ENABLE".into(), 1.0);
        params.insert("INS_HNTCH_MODE".into(), 0.0);
        params.insert("INS_HNTCH_FREQ".into(), 80.0);
        params.insert("INS_HNTCH_BW".into(), 40.0);
        params.insert("INS_HNTCH_ATT".into(), 40.0);
        params.insert("INS_HNTCH_FM_RAT".into(), 1.0);
        params.insert("INS_HNTCH_HMNCS".into(), 3.0);
        // double (OPTS bit0) → 2 composite per harmonic, 2 harmonics → 4 biquads
        params.insert("INS_HNTCH_OPTS".into(), 1.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert_eq!(n.num_composite, 2);
        assert_eq!(n.biquads(2077.0, 80.0).len(), 4);
        // triple (bit4) → 3 per harmonic
        params.insert("INS_HNTCH_OPTS".into(), 16.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert_eq!(n.num_composite, 3);
        assert_eq!(n.biquads(2077.0, 80.0).len(), 6);
        // quintuple (bit6)：v4 生效 5 个/谐波，v3 忽略（1 个/谐波）并告警
        params.insert("INS_HNTCH_OPTS".into(), 64.0);
        let n3 = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert_eq!(n3.num_composite, 1);
        assert_eq!(n3.biquads(2077.0, 80.0).len(), 2);
        assert!(
            n3.warnings.iter().any(|w| w.contains("OPTS bit6")),
            "{:?}",
            n3.warnings
        );
        let n4 = build_notch(0, "INS_HNTCH_", &params, 4, &[142.0], &log);
        assert_eq!(n4.num_composite, 5);
        assert_eq!(n4.biquads(2077.0, 80.0).len(), 10);
        // min_freq / treat_low_freq_as_min（bit5）/ v1
        params.insert("INS_HNTCH_OPTS".into(), 0.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert_eq!(n.min_freq(1), 80.0);
        assert_eq!(n.min_freq(2), 80.0);
        params.insert("INS_HNTCH_OPTS".into(), 32.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert_eq!(n.min_freq(2), 160.0);
        let n1 = build_notch(0, "INS_HNTCH_", &params, 1, &[142.0], &log);
        assert_eq!(n1.min_freq(2), 0.0);
        // v1 的 Static 目标不做 abs
        let mut p2 = params.clone();
        p2.insert("INS_HNTCH_FREQ".into(), -80.0);
        p2.insert("INS_HNTCH_OPTS".into(), 0.0);
        let nv1 = build_notch(0, "INS_HNTCH_", &p2, 1, &[142.0], &log);
        assert_eq!(nv1.target_at(0), -80.0);
        let nv2 = build_notch(0, "INS_HNTCH_", &p2, 2, &[142.0], &log);
        assert_eq!(nv2.target_at(0), 80.0);
    }

    #[test]
    fn fft_tracking_without_ftn_data_is_disabled_with_warning() {
        let log = LogFile::with_kind(FileKind::DataFlash);
        let mut params = filter_param_defaults();
        params.insert("INS_HNTCH_ENABLE".into(), 1.0);
        params.insert("INS_HNTCH_MODE".into(), 4.0);
        params.insert("INS_HNTCH_FREQ".into(), 80.0);
        params.insert("INS_HNTCH_BW".into(), 40.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert!(
            !n.effective_enabled,
            "without FTN1/FTN2 it must be disabled like upstream"
        );
        assert!(n.enabled);
        assert!(
            n.warnings.iter().any(|w| w.contains("FTN1")),
            "{:?}",
            n.warnings
        );
        // Throttle 模式无 RATE/CTUN 数据同样降级并告警
        params.insert("INS_HNTCH_MODE".into(), 1.0);
        let n = build_notch(0, "INS_HNTCH_", &params, 3, &[142.0], &log);
        assert!(!n.effective_enabled);
        assert!(
            n.warnings.iter().any(|w| w.contains("RATE.AOut")),
            "{:?}",
            n.warnings
        );
    }

    fn sine_batch(fs: f64, n: usize, f: f64, amp: f64, sample_time: f64) -> GyroData {
        let x: Vec<f64> = (0..n)
            .map(|i| amp * (2.0 * PI * f * i as f64 / fs).sin())
            .collect();
        let y: Vec<f64> = (0..n)
            .map(|i| 0.5 * amp * (2.0 * PI * (f * 2.0) * i as f64 / fs + 0.3).sin())
            .collect();
        let z: Vec<f64> = (0..n).map(|i| 0.01 * (i as f64 * 0.013).sin()).collect();
        GyroData {
            sensor_num: 0,
            post_filter: false,
            batches: vec![Batch {
                sample_time,
                sample_rate: fs,
                x,
                y,
                z,
            }],
        }
    }

    #[test]
    fn synthetic_sine_psd_peak_band_rms_and_estimate() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let fs = 2048.0;
        let data = sine_batch(fs, 2048, 100.0, 1.0, 10.0);
        let fft = build_fft(&data, false, 1024, 1, &mut ctl)
            .expect("build_fft")
            .expect("some fft");
        assert_eq!(fft.window_size, 1024);
        assert_eq!(fft.frames.len(), 3);
        assert_eq!(fft.bins.len(), 513);
        assert!((fft.avg_fs - fs).abs() < 1e-9, "avg_fs={}", fft.avg_fs);
        assert!((fft.bins[1] - fs / 1024.0).abs() < 1e-12);
        assert_eq!(fft.quant_noise, 0.0);
        let range = (0, 3);
        let pre = psd_from_frames(&fft, range, 0);
        // 峰值在 100 Hz（bin 50）
        let (pf, pp) = peak_in_band(&pre, &fft.bins, (20.0, 1000.0)).expect("peak");
        assert!((pf - 100.0).abs() < 1e-9, "peak hz {pf}");
        assert!(pp > 0.0);
        // 频段 RMS ≈ A/sqrt(2) = 0.7071（Hann 窗 + 50% 重叠、整数周期；误差 < 2%）
        let rms = band_rms(&pre, &fft.bins, 20.0, 1000.0);
        assert!((rms - 0.707_106_781_186_547_5).abs() < 0.02, "rms={rms}");
        // y 轴 200 Hz 幅值 0.5 → rms ≈ 0.35355
        let pre_y = psd_from_frames(&fft, range, 1);
        let rms_y = band_rms(&pre_y, &fft.bins, 20.0, 1000.0);
        assert!(
            (rms_y - 0.353_553_390_593_273_8).abs() < 0.01,
            "rms_y={rms_y}"
        );
        // 已知常数衰减：est = pre * |H|²（q=0）
        let att = vec![vec![0.5f64; fft.bins.len()]; 3];
        let est = estimated_psd(&fft, range, &att, 0, 0.0);
        for k in 0..fft.bins.len() {
            assert!(
                (est[k] - pre[k] * 0.25).abs() <= 1e-12 * pre[k].max(1.0),
                "bin {k}: est={} pre={}",
                est[k],
                pre[k]
            );
        }
        // 幅值谱 dB 与 PSD dB 的关系：PSD = (单边幅值)² 经窗校正；估计幅值同样线性缩放
        let amp = amp_from_frames(&fft, range, 0);
        let amp_est = estimated_amp(&fft, range, &att, 0, 0.0);
        for k in 0..fft.bins.len() {
            assert!((amp_est[k] - amp[k] * 0.5).abs() <= 1e-12 * amp[k].max(1.0));
        }
    }

    #[test]
    fn batch_fft_derives_window_size_and_quantization_noise() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let fs = 1024.0;
        let data = sine_batch(fs, 1024, 64.0, 1.0, 5.0);
        // batch 模式：window_size=floor(1024/(1+0))=1024（2 的幂）
        let fft = build_fft(&data, true, 1024, 1, &mut ctl)
            .expect("build_fft batch")
            .expect("some fft");
        assert_eq!(fft.window_size, 1024);
        assert_eq!(fft.frames.len(), 1);
        let expected_q = 1.0 / (3.0f64.sqrt() * 2.0f64.powf(15.5));
        assert!(
            (fft.quant_noise - expected_q).abs() < 1e-18,
            "q={}",
            fft.quant_noise
        );
        // 量化噪声在预测中会把 Nyquist 零点抬到 q²（不再为 0）
        let att = vec![vec![0.0f64; fft.bins.len()]; 1];
        let est = estimated_psd(&fft, (0, 1), &att, 0, expected_q);
        let q_psd = expected_q / fft.psd_window_correction.sqrt();
        assert!(est[0] > 0.0 && est[0].is_finite(), "est[0]={}", est[0]);
        let _ = q_psd;
        // windows_per_batch=2 → 1024/1.5=682 非 2 的幂 → BadParams
        let err = build_fft(&data, true, 1024, 2, &mut ctl).unwrap_err();
        assert_eq!(err.code(), "bad_params");
        let expected = i18n::tr!(
            "be.lt_filter.filter_review.batch_fft_window_not_power_of_two",
            "ws" => 682u32,
            "num_points" => 1024u32,
            "windows_per_batch" => 2u32
        );
        assert!(err.to_string().contains(&expected), "err={err}");
    }

    fn fmt_payload(type_id: u8, name: &str, format: &str, labels: &str, length: u8) -> Vec<u8> {
        let mut p = vec![0u8; 86];
        p[0] = type_id;
        p[1] = length;
        p[2..2 + name.len()].copy_from_slice(name.as_bytes());
        p[6..6 + format.len()].copy_from_slice(format.as_bytes());
        p[22..22 + labels.len()].copy_from_slice(labels.as_bytes());
        p
    }

    fn fmt_from(type_id: u8, name: &str, format: &str, labels: &str, length: u8) -> Format {
        Format::from_fmt_payload(&fmt_payload(type_id, name, format, labels, length)).expect("fmt")
    }

    #[allow(clippy::too_many_arguments)]
    fn push_isbh(
        log: &mut LogFile,
        type_id: u8,
        seq: u16,
        kind: u8,
        inst: u8,
        mul: f32,
        cnt: u16,
        rate: u16,
        sample_us: u64,
    ) {
        let mut r = vec![0u8; 31];
        r[0] = 0xA3;
        r[1] = 0x95;
        r[2] = type_id;
        r[3..11].copy_from_slice(&sample_us.to_le_bytes()); // TimeUS
        r[11..13].copy_from_slice(&seq.to_le_bytes()); // N
        r[13] = kind;
        r[14] = inst;
        r[15..19].copy_from_slice(&mul.to_le_bytes());
        r[19..21].copy_from_slice(&cnt.to_le_bytes());
        r[21..23].copy_from_slice(&rate.to_le_bytes());
        r[23..31].copy_from_slice(&sample_us.to_le_bytes()); // SampleUS
        log.push_record(type_id as u16, sample_us, &r);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_isbd(
        log: &mut LogFile,
        type_id: u8,
        seq: u16,
        seqno: u16,
        x: &[i16; 32],
        y: &[i16; 32],
        z: &[i16; 32],
        time_us: u64,
    ) {
        let mut r = vec![0u8; 207];
        r[0] = 0xA3;
        r[1] = 0x95;
        r[2] = type_id;
        r[3..11].copy_from_slice(&time_us.to_le_bytes());
        r[11..13].copy_from_slice(&seq.to_le_bytes());
        r[13..15].copy_from_slice(&seqno.to_le_bytes());
        for (i, v) in x.iter().enumerate() {
            r[15 + i * 2..17 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in y.iter().enumerate() {
            r[79 + i * 2..81 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in z.iter().enumerate() {
            r[143 + i * 2..145 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        log.push_record(type_id as u16, time_us, &r);
    }

    #[test]
    fn synthetic_batch_isbh_isbd_loader() {
        // 合成 DataFlash batch 日志（ISBH "QHBBfHHQ" / ISBD "QHHaaa"，x/y/z 为 int16[32]）
        let mut log = LogFile::with_kind(FileKind::DataFlash);
        log.upsert_format(fmt_from(
            200,
            "ISBH",
            "QHBBfHHQ",
            "TimeUS,N,type,instance,mul,smp_cnt,smp_rate,SampleUS",
            31,
        ));
        log.upsert_format(fmt_from(201, "ISBD", "QHHaaa", "TimeUS,N,seqno,x,y,z", 207));
        let raw = |i: i16| i - 16;
        let x: [i16; 32] = std::array::from_fn(|i| raw(i as i16));
        let y: [i16; 32] = std::array::from_fn(|i| raw(i as i16) + 100);
        let z: [i16; 32] = std::array::from_fn(|i| raw(i as i16) - 100);
        // 两个 gyro batch：instance 0 (pre) 和 instance 1 (post)；一个 accel batch 应被忽略
        push_isbh(&mut log, 200, 10, 1, 0, 0.5, 64, 2000, 5_000_000);
        push_isbd(&mut log, 201, 10, 0, &x, &y, &z, 5_000_000);
        push_isbd(&mut log, 201, 10, 1, &x, &y, &z, 5_000_000);
        push_isbh(&mut log, 200, 11, 2, 0, 1.0, 32, 1000, 6_000_000); // accel → skip
        push_isbd(&mut log, 201, 11, 0, &x, &y, &z, 6_000_000);
        push_isbh(&mut log, 200, 12, 1, 1, 0.25, 32, 2000, 7_000_000);
        push_isbd(&mut log, 201, 12, 0, &x, &y, &z, 7_000_000);

        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let mut warnings = Vec::new();
        // INS_LOG_BAT_OPT bit2 = pre+post；num_gyro=1 → instance 0 = pre sensor0，instance 1 = post sensor0
        let ds = load_batch_gyro(&log, 1, 4, &mut ctl, &mut warnings).expect("load batch");
        assert!(warnings.is_empty(), "warnings={warnings:?}");
        assert_eq!(ds.len(), 2);
        let pre = ds.iter().find(|d| !d.post_filter).expect("pre");
        let post = ds.iter().find(|d| d.post_filter).expect("post");
        assert_eq!((pre.sensor_num, post.sensor_num), (0, 0));
        assert_eq!(pre.batches.len(), 1);
        assert_eq!(pre.batches[0].x.len(), 64);
        assert!((pre.batches[0].sample_time - 5.0).abs() < 1e-12);
        assert!((pre.batches[0].sample_rate - 2000.0).abs() < 1e-12);
        // mul=0.5 → x = raw / 0.5 = 2*raw
        assert_eq!(pre.batches[0].x[0], 2.0 * (-16.0));
        assert_eq!(pre.batches[0].x[16], 0.0);
        assert_eq!(pre.batches[0].x[31], 2.0 * 15.0);
        assert_eq!(pre.batches[0].y[0], 2.0 * 84.0);
        assert_eq!(pre.batches[0].z[31], 2.0 * (-85.0));
        assert_eq!(post.batches.len(), 1);
        assert_eq!(post.batches[0].x.len(), 32);
        assert_eq!(post.batches[0].x[0], 4.0 * (-16.0)); // mul=0.25 → 4*raw
        // accel batch (type=2) 不应生成任何批次
        assert!(
            ds.iter()
                .all(|d| d.batches.iter().all(|b| b.x.len() != 32 || d.post_filter))
        );
    }

    #[test]
    fn batch_loader_without_pre_post_opt_uses_sensor_rate_flag() {
        let mut log = LogFile::with_kind(FileKind::DataFlash);
        log.upsert_format(fmt_from(
            200,
            "ISBH",
            "QHBBfHHQ",
            "TimeUS,N,type,instance,mul,smp_cnt,smp_rate,SampleUS",
            31,
        ));
        log.upsert_format(fmt_from(201, "ISBD", "QHHaaa", "TimeUS,N,seqno,x,y,z", 207));
        let x = [1i16; 32];
        let y = [2i16; 32];
        let z = [3i16; 32];
        push_isbh(&mut log, 200, 20, 1, 0, 1.0, 32, 1000, 1_000_000);
        push_isbd(&mut log, 201, 20, 0, &x, &y, &z, 1_000_000);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let mut warnings = Vec::new();
        // bit1 = post only（无 pre+post、无 sensor-rate）→ 唯一实例标记为 post，sensor 0
        let ds = load_batch_gyro(&log, 2, 2, &mut ctl, &mut warnings).expect("load batch");
        assert_eq!(ds.len(), 1);
        assert_eq!((ds[0].sensor_num, ds[0].post_filter), (0, true));
        assert_eq!(ds[0].batches[0].x.len(), 32);
        assert_eq!(ds[0].batches[0].x[0], 1.0);
        // 不完整序列：第二个 header 找不到 ISBD → 跳过并 warning，不 panic
        push_isbh(&mut log, 200, 21, 1, 1, 1.0, 32, 1000, 2_000_000);
        let ds = load_batch_gyro(&log, 2, 0, &mut ctl, &mut warnings).expect("load batch partial");
        assert_eq!(ds.len(), 1);
        assert!(
            warnings.iter().any(|w| w.contains(
                &i18n::tr!("be.lt_filter.filter_review.isbd_data_ends_early", "seq" => 21u32)
            )),
            "{warnings:?}"
        );
    }

    #[test]
    fn window_range_matches_upstream_index_logic() {
        let time = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        // start=1.5 → start_index=1（最后一个 <1.5）；end=3.5 → find_end=4 → +1=5（末端多纳入 4.0 一个窗口）
        assert_eq!(window_range(&time, 1.5, 3.5), (1, 5));
        assert_eq!(window_range(&time, -1.0, 10.0), (0, 6));
        // start 超过全部时间：start_index=last, end 也超过 → (last, len)
        assert_eq!(window_range(&time, 9.0, 10.0), (5, 6));
        // end 小于全部时间：find_end=0 → +1=1（至少含首窗）
        assert_eq!(window_range(&time, -1.0, -0.5), (0, 1));
        assert_eq!(window_range(&[], 0.0, 1.0), (0, 0));
    }

    #[test]
    fn decimation_bounds_and_endpoints() {
        assert_eq!(
            decimate_indices(513, MAX_PSD_POINTS),
            (0..513).collect::<Vec<_>>()
        );
        let d = decimate_indices(20771, MAX_BODE_POINTS);
        assert_eq!(d.len(), MAX_BODE_POINTS);
        assert_eq!(d[0], 0);
        assert_eq!(*d.last().unwrap(), 20770);
        assert!(
            d.windows(2).all(|w| w[0] < w[1]),
            "indices must be strictly increasing"
        );
        let d2 = decimate_indices(2049, MAX_PSD_POINTS);
        assert_eq!(d2.len(), MAX_PSD_POINTS);
        assert_eq!(d2[0], 0);
        assert_eq!(*d2.last().unwrap(), 2048);
        assert!(d2.iter().all(|&i| i < 2049));
    }

    #[test]
    fn param_strings_and_export_order_match_webtools() {
        assert_eq!(param_to_string(32.0), "32");
        assert_eq!(param_to_string(80.0), "80");
        assert_eq!(param_to_string(40.0), "40");
        assert_eq!(param_to_string(1.0), "1");
        assert_eq!(param_to_string(0.0), "0");
        assert_eq!(param_to_string(-0.0), "0");
        assert_eq!(param_to_string(0.24), "0.24");
        assert_eq!(param_to_string(0.649_999_976_158_142_1), "0.65");
        let text = export_param_text(&filter_param_defaults());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 41);
        assert_eq!(lines[0], "INS_GYRO_FILTER,20");
        assert_eq!(lines[1], "INS_HNTCH_FREQ,80");
        assert_eq!(lines[8], "INS_HNTCH_ESCMSK,0");
        assert_eq!(lines[9], "INS_HNTC2_FREQ,80");
        assert_eq!(lines[32], "INS_HNTC4_ESCMSK,0");
        assert_eq!(lines[33], "INS_HNTCH_ENABLE,0");
        assert_eq!(lines[34], "INS_HNTCH_MODE,1");
        assert_eq!(lines[39], "INS_HNTC4_ENABLE,0");
        assert_eq!(lines[40], "INS_HNTC4_MODE,1");
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn candidate_parsing_accepts_flat_and_nested_and_rejects_duplicates() {
        let c = parse_candidates(&json!({
            "candidates": [
                {"INS_GYRO_FILTER": 20},
                {"name": "n2", "overrides": {"INS_HNTCH_ENABLE": "0", "INS_HNTCH_FREQ": 60.5}}
            ]
        }))
        .expect("parse");
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "candidate_1");
        assert_eq!(c[0].overrides.get("INS_GYRO_FILTER"), Some(&20.0));
        assert_eq!(c[1].name, "n2");
        assert_eq!(c[1].overrides.len(), 2);
        assert_eq!(c[1].overrides.get("INS_HNTCH_FREQ"), Some(&60.5));
        assert!(parse_candidates(&json!({"candidates": [{"name": "a", "overrides": {"INS_GYRO_FILTER": 20}}, {"name": "a", "overrides": {"INS_GYRO_FILTER": 16}}]})).is_err());
        assert!(
            parse_candidates(
                &json!({"candidates": [{"name": "", "overrides": {"INS_GYRO_FILTER": 20}}]})
            )
            .is_err()
        );
        assert!(
            parse_candidates(
                &json!({"candidates": [{"name": 3, "overrides": {"INS_GYRO_FILTER": 20}}]})
            )
            .is_err()
        );
    }

    #[test]
    fn band_rms_and_peak_in_band() {
        let bins = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let psd = [10.0, 4.0, 1.0, 0.0, 0.0, 0.0];
        // 1..=3 → (4+1+0)*1 = 5 → sqrt(5)
        let r = band_rms(&psd, &bins, 1.0, 3.0);
        assert!((r - 5.0f64.sqrt()).abs() < 1e-12);
        let (p, v) = peak_in_band(&psd, &bins, (1.0, 3.0)).unwrap();
        assert_eq!(p, 1.0);
        assert_eq!(v, 4.0);
        assert!(peak_in_band(&psd, &bins, (9.0, 10.0)).is_none());
        assert!(band_rms(&psd, &bins, 9.0, 10.0).abs() < 1e-12);
    }
}
